//! Only RuntimeWal registers a live, locked data directory. Offline tools,
//! startup/migration, stages and ordinary test directories have no pool.
use super::*;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use std::ops::{Deref, DerefMut};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

type FileId = (u64, u64);
type Shared = Arc<Mutex<Pool>>;
static LIVE: Mutex<BTreeMap<PathBuf, Shared>> = Mutex::new(BTreeMap::new());
const TIMEOUT: Duration = Duration::from_secs(60);

// Ledger writers can borrow a connection without taking a domain commit
// lock. Their gate must outlive draining the pool and also cover a cold pool.
fn writer_gate(path: &Path) -> Arc<RwLock<()>> {
    static GATES: Mutex<BTreeMap<PathBuf, Arc<RwLock<()>>>> = Mutex::new(BTreeMap::new());
    let mut gates = GATES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(gate) = gates.get(path) {
        return gate.clone();
    }
    gates.retain(|_, gate| Arc::strong_count(gate) > 1);
    gates.entry(path.to_owned()).or_default().clone()
}

pub(crate) async fn pause_database_writers(dir: &Path) -> OwnedRwLockWriteGuard<()> {
    writer_gate(&database_path(dir)).write_owned().await
}

fn identity(path: &Path) -> Option<FileId> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.dev(), meta.ino()))
}

#[derive(Default)]
struct Pool {
    idle: Vec<Handle>,
    verified: Option<(Stamp, MigrationMarker)>,
}

#[derive(PartialEq)]
struct Stamp {
    database: FileId,
    marker: FileId,
    len: u64,
    modified: std::time::SystemTime,
    changed: (i64, i64),
}

fn stamp(dir: &Path) -> Option<Stamp> {
    let m = fs::metadata(marker_path(dir)).ok()?;
    Some(Stamp {
        database: identity(&database_path(dir))?,
        marker: (m.dev(), m.ino()),
        len: m.len(),
        modified: m.modified().ok()?,
        changed: (m.ctime(), m.ctime_nsec()),
    })
}

pub(super) fn assert_committed(dir: &Path) -> anyhow::Result<MigrationMarker> {
    let Some(pool) = lookup(&database_path(dir)) else {
        return verify_committed(dir);
    };
    let Some(key) = stamp(dir) else {
        return verify_committed(dir);
    };
    if let Ok(pool) = pool.lock() {
        if let Some((saved, marker)) = &pool.verified {
            if *saved == key {
                return Ok(marker.clone());
            }
        }
    }
    let marker = verify_committed(dir)?;
    if stamp(dir).as_ref() == Some(&key) {
        if let Ok(mut pool) = pool.lock() {
            pool.verified = Some((key, marker.clone()));
        }
    }
    Ok(marker)
}

pub(super) fn enable(path: PathBuf) {
    if let Ok(mut live) = LIVE.lock() {
        live.entry(path).or_default();
    }
}

fn lookup(path: &Path) -> Option<Shared> {
    LIVE.lock().ok()?.get(path).cloned()
}

pub(super) fn drain(path: &Path) {
    // Checked-out handles only hold Weak references. They cannot repopulate
    // this path after a restore, even if it has already been enabled again.
    let old = LIVE.lock().unwrap_or_else(|e| e.into_inner()).remove(path);
    drop(old);
}

impl Pool {
    fn expire(&mut self, file: FileId) -> Vec<Handle> {
        self.idle
            .extract_if(.., |h| h.file != file || h.since.elapsed() >= TIMEOUT)
            .collect()
    }
}

#[derive(Debug)]
struct Handle {
    db: Connection,
    file: FileId,
    read_only: bool,
    since: Instant,
    cache_kib: i32,
    dirty: Arc<AtomicBool>,
}

#[derive(Debug)]
pub(super) struct Database {
    handle: Option<Handle>,
    pool: Weak<Mutex<Pool>>,
    _writer: Option<OwnedRwLockReadGuard<()>>,
}

impl Deref for Database {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.handle.as_ref().unwrap().db
    }
}
impl DerefMut for Database {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.handle.as_mut().unwrap().db
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let Some(pool) = self.pool.upgrade() else {
            return;
        };
        let mut h = self.handle.take().unwrap();
        if h.dirty.load(Ordering::Relaxed) || std::thread::panicking() {
            return;
        }
        // UsageHistory snapshots hold an explicit read transaction until
        // their last Arc drops. Never commit or recycle unfinished writes.
        h.db.progress_handler(0, None::<fn() -> bool>);
        if h.read_only && !h.db.is_autocommit() && h.db.execute_batch("ROLLBACK").is_err() {
            return;
        }
        if !h.db.is_autocommit() || h.db.busy_timeout(SQLITE_BUSY_TIMEOUT).is_err() {
            return;
        }
        let Ok(mut pool) = pool.lock() else { return };
        let expired = pool.expire(h.file);
        let limit = if h.read_only { 4 } else { 2 };
        if pool
            .idle
            .iter()
            .filter(|c| c.read_only == h.read_only)
            .count()
            < limit
        {
            h.since = Instant::now();
            pool.idle.push(h);
        }
        drop(pool);
        drop(expired);
    }
}

pub(super) fn open_database(path: &Path, read_only: bool) -> anyhow::Result<Database> {
    let writer = if read_only {
        None
    } else {
        Some(writer_gate(path).try_read_owned().map_err(|_| {
            rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                Some("backup restore in progress".into()),
            )
        })?)
    };
    let live = lookup(path).and_then(|p| Some((p, identity(path)?)));
    if let Some((pool, file)) = &live {
        let cache_kib = crate::infra::resources::database_cache_kib();
        if let Ok(mut idle) = pool.lock() {
            let expired = idle.expire(*file);
            let found = idle
                .idle
                .iter()
                .rposition(|h| h.read_only == read_only)
                .map(|i| idle.idle.swap_remove(i));
            drop(idle);
            drop(expired);
            if let Some(handle) = found.filter(|h| h.cache_kib == cache_kib) {
                return Ok(Database {
                    handle: Some(handle),
                    pool: Arc::downgrade(pool),
                    _writer: writer,
                });
            }
        }
    }
    let mut db = Database::from(open_unpooled(path, read_only)?);
    db._writer = writer;
    if let Some((live, id)) = live.filter(|(_, id)| identity(path) == Some(*id)) {
        db.pool = Arc::downgrade(&live);
        let h = db.handle.as_mut().unwrap();
        h.file = id;
        h.read_only = read_only;
        // Observe state-changing SQL once at prepare time, including inside
        // transactions. No extra schema queries on the hot return path.
        let changed = h.dirty.clone();
        db.authorizer(Some(move |ctx: AuthContext<'_>| {
            if matches!(
                ctx.action,
                AuthAction::Attach { .. }
                    | AuthAction::CreateTempTable { .. }
                    | AuthAction::CreateTempView { .. }
                    | AuthAction::CreateTempIndex { .. }
                    | AuthAction::CreateTempTrigger { .. }
                    | AuthAction::Pragma {
                        pragma_value: Some(_),
                        ..
                    }
            ) {
                changed.store(true, Ordering::Relaxed);
            }
            Authorization::Allow
        }));
    }
    Ok(db)
}

impl From<Connection> for Database {
    fn from(db: Connection) -> Self {
        Self {
            handle: Some(Handle {
                db,
                file: (0, 0),
                read_only: false,
                since: Instant::now(),
                cache_kib: crate::infra::resources::database_cache_kib(),
                dirty: Arc::new(AtomicBool::new(false)),
            }),
            pool: Weak::new(),
            _writer: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn restore_blocks_even_unpooled_writers_without_recreating_the_database() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir_all(&dir).unwrap();
        let path = database_path(&dir);
        let pause = pause_database_writers(&dir).await;
        let error = open_database(&path, false).unwrap_err();
        assert!(value_quota::is_storage_busy(&error));
        assert!(!path.exists());
        drop(pause);
        let db = open_database(&path, false).unwrap();
        assert!(writer_gate(&path).try_write().is_err());
        drop(db);
        fs::remove_dir_all(dir).unwrap();
    }

    fn fixture() -> anyhow::Result<(PathBuf, RuntimeWal)> {
        let dir = super::super::tests::temp_dir("pool");
        refresh_shadow(
            &dir,
            ShadowImportInput {
                providers: &ProviderStore::default(),
                accounts: &AccountStore::default(),
                shares: &ShareStore::default(),
                usage: &UsageStore::default(),
            },
        )?;
        activate_authority(&dir)?;
        let runtime = RuntimeWal::default();
        runtime.retain(&dir);
        Ok((dir, runtime))
    }

    #[test]
    fn stale_file_and_marker_invalidate_cached_authority() -> anyhow::Result<()> {
        let (dir, runtime) = fixture()?;
        let path = database_path(&dir);
        let mut marker = assert_committed(&dir)?;
        drop(open_database(&path, true)?);
        marker.authority = AuthorityState::Prepared;
        write_marker(&dir, &marker)?;
        assert!(assert_committed(&dir).is_err());
        marker.authority = AuthorityState::Committed;
        write_marker(&dir, &marker)?;
        assert_committed(&dir)?;

        // Simulate an external replacement with no outstanding WAL frames.
        let next = dir.join("replacement");
        open_unpooled(&next, false)?.execute_batch("PRAGMA user_version=987")?;
        fs::rename(next, &path)?;
        assert!(assert_committed(&dir).is_err());
        let version: i64 =
            open_database(&path, true)?.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        assert_eq!(version, 987);
        assert!(runtime.release());
        remove_migrated_test_dir(&dir)
    }

    #[test]
    fn connection_state_is_local_to_the_borrower() -> anyhow::Result<()> {
        let (dir, runtime) = fixture()?;
        let path = database_path(&dir);
        let get = || open_database(&path, false);
        get()?.execute_batch("BEGIN IMMEDIATE; INSERT INTO meta VALUES('unfinished','1')")?;
        get()?.busy_timeout(Duration::ZERO)?;
        let db = get()?;
        assert!(db.is_autocommit());
        assert_eq!(
            db.pragma_query_value(None, "busy_timeout", |r| r.get::<_, u64>(0))?,
            5000
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM meta WHERE key='unfinished'",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            0
        );
        db.execute_batch(
            "CREATE TEMP VIEW t AS SELECT 1; ATTACH ':memory:' AS extra; PRAGMA query_only=ON;",
        )?;
        drop(db);
        let db = get()?;
        assert_eq!(
            db.pragma_query_value(None, "query_only", |r| r.get::<_, i64>(0))?,
            0
        );
        assert!(db.prepare("SELECT * FROM t").is_err());
        assert!(db.prepare("SELECT * FROM extra.sqlite_master").is_err());
        db.progress_handler(1, Some(|| true));
        drop(db);
        get()?.execute_batch("SELECT 1")?;
        open_database(&path, true)?.execute_batch("BEGIN; SELECT * FROM meta")?;
        assert!(open_database(&path, true)?.is_autocommit());
        assert!(runtime.release());
        remove_migrated_test_dir(&dir)
    }

    #[test]
    fn concurrent_borrows_are_bounded_and_drain_fences_returns() -> anyhow::Result<()> {
        let (dir, runtime) = fixture()?;
        let path = database_path(&dir);
        let start = std::sync::Barrier::new(32);
        std::thread::scope(|scope| {
            for index in 0..32 {
                let (path, start) = (&path, &start);
                scope.spawn(move || {
                    start.wait();
                    for _ in 0..3 {
                        let read = index % 2 == 0;
                        let db = open_database(path, read).unwrap();
                        if read {
                            db.execute_batch("SELECT * FROM meta").unwrap();
                        } else {
                            db.execute_batch("BEGIN IMMEDIATE; UPDATE meta SET value=value WHERE key='authority'; COMMIT").unwrap();
                        }
                    }
                });
            }
        });
        let live = lookup(&path).unwrap();
        {
            let pool = live.lock().unwrap();
            assert!((1..=4).contains(&pool.idle.iter().filter(|h| h.read_only).count()));
            assert!((1..=2).contains(&pool.idle.iter().filter(|h| !h.read_only).count()));
        }
        let outstanding = open_database(&path, true)?;
        let weak = Arc::downgrade(&live);
        drop(live);
        assert!(runtime.release());
        assert!(weak.upgrade().is_none());
        drop(outstanding);
        assert!(lookup(&path).is_none());
        remove_migrated_test_dir(&dir)
    }
}
