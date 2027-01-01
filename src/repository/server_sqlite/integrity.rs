//! Weekly verification on the live WAL. Each tick has its own read transaction.
use super::*;
use crate::infra::{resources, storage};

const FILE: &str = "server-store-check.json";
const WEEK: i64 = 7 * 24 * 3600 * 1000;
const PAGE: usize = 64;
const WAL_GROWTH_LIMIT: u64 = 64 * 1024 * 1024;
const HOUR: Duration = Duration::from_secs(3600);

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case", tag = "status")]
enum Check {
    #[default]
    Start,
    Usage {
        after: i64,
        through: i64,
    },
    Core,
    Table {
        next: String,
    },
    Ledger,
    Passed {
        at_ms: i64,
    },
    Failed {
        #[serde(default)]
        at_ms: i64,
    },
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Progress {
    #[serde(flatten)]
    check: Check,
    #[serde(default)]
    interruptions: u32,
    #[serde(default)]
    retry_at_ms: i64,
}

impl Progress {
    fn defer(&mut self, now: i64) -> Duration {
        let delay = (Duration::from_secs(300) * (1 << self.interruptions.min(4))).min(HOUR);
        self.interruptions = self.interruptions.saturating_add(1);
        self.retry_at_ms = now.saturating_add(delay.as_millis() as i64);
        delay
    }

    fn wait(&self, now: i64) -> Option<Duration> {
        match self.check {
            Check::Failed { .. } => Some(HOUR), // sticky until a synchronous check passes
            Check::Passed { at_ms } if (0..WEEK).contains(&now.saturating_sub(at_ms)) => Some(HOUR),
            _ => {
                let remaining = self.retry_at_ms.saturating_sub(now);
                // Don't get stuck after a clock rollback.
                (1..=HOUR.as_millis() as i64)
                    .contains(&remaining)
                    .then(|| Duration::from_millis(remaining as u64))
            }
        }
    }
}

fn read(dir: &Path) -> anyhow::Result<Progress> {
    match fs::read(dir.join(FILE)) {
        // A missing, obsolete or malformed cursor says nothing about the database.
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).unwrap_or_default()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Progress::default()),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn requires_check(dir: &Path) -> anyhow::Result<bool> {
    Ok(matches!(read(dir)?.check, Check::Failed { .. }))
}

pub(crate) fn warning(dir: &Path) -> anyhow::Result<Option<&'static str>> {
    Ok(requires_check(dir)?.then_some(
        "SQLite verification failed; inspect storage and restore a verified backup before restart",
    ))
}

pub(super) fn verified(dir: &Path) -> anyhow::Result<()> {
    storage::write_json_pretty(&dir.join(FILE), &Check::Passed { at_ms: now_ms() })
}

fn usage_page(tx: &Transaction<'_>, last: &Check) -> anyhow::Result<Check> {
    let (mut after, through) = match last {
        Check::Usage { after, through } => (*after, *through),
        _ => (
            i64::MIN,
            tx.query_row(
                "SELECT coalesce(max(rowid),0) FROM usage_records",
                [],
                |r| r.get(0),
            )?,
        ),
    };
    let mut reader = archive::Reader::verifying();
    let mut ledger = quota::Reader::default();
    let mut stmt = tx.prepare(
        "SELECT payload_json,payload_sha256,archive_id,request_id,
        usage_revision,created_at_ms,provider_id,share_id,rowid FROM usage_records
        WHERE rowid>?1 AND rowid<=?2 ORDER BY rowid LIMIT ?3",
    )?;
    let mut rows = stmt.query(params![after, through, PAGE])?;
    let started = Instant::now();
    while let Some(row) = rows.next()? {
        validate_usage_row(tx, row, &mut reader, &mut ledger, true)?;
        after = row.get(8)?;
        if started.elapsed() >= Duration::from_millis(100) || resources::constrained() {
            return Ok(Check::Usage { after, through });
        }
    }
    Ok(
        if after < through
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM usage_records WHERE rowid>? AND rowid<=?)",
                [after, through],
                |r| r.get::<_, bool>(0),
            )?
        {
            Check::Usage { after, through }
        } else {
            Check::Core
        },
    )
}

fn check_table(
    tx: &Transaction<'_>,
    next: &str,
    stop: &impl Fn() -> bool,
) -> anyhow::Result<Option<Check>> {
    // Re-resolve the inclusive cursor in the same read view as both PRAGMAs.
    // sqlite_schema isn't listed in itself. Checking it also covers the freelist.
    let mut stmt = tx.prepare(
        "SELECT name FROM (SELECT name FROM main.sqlite_schema WHERE type='table'
                           UNION ALL SELECT 'sqlite_schema')
         WHERE name >= ?1 ORDER BY name LIMIT 2",
    )?;
    let mut names = stmt.query_map([next], |row| row.get::<_, String>(0))?;
    let Some(table) = names.next().transpose()? else {
        return Ok(Some(Check::Ledger));
    };
    let next = names.next().transpose()?;

    // PRAGMA arguments don't support bind parameters. Only quote catalog names.
    let quoted = table.replace('"', "\"\"");
    let result: String = tx.query_row(
        &format!("PRAGMA main.integrity_check(\"{quoted}\")"),
        [],
        |r| r.get(0),
    )?;
    ensure!(
        result == "ok",
        "SQLite integrity_check failed for {table}: {result}"
    );
    // The native b-tree walk can run for a while within a single VM opcode.
    // Check for a waiting backup before starting another scan.
    if stop() {
        return Ok(None);
    }
    ensure!(
        !tx.prepare(&format!("PRAGMA main.foreign_key_check(\"{quoted}\")"))?
            .exists([])?,
        "SQLite foreign-key graph is invalid for {table}"
    );
    Ok(Some(
        next.map_or(Check::Ledger, |next| Check::Table { next }),
    ))
}

fn step(
    dir: &Path,
    check: &Check,
    marker: &MigrationMarker,
    stop: impl Fn() -> bool + Clone + Send + 'static,
) -> anyhow::Result<Option<Check>> {
    let c = open_unpooled(&database_path(dir), true)?;
    c.busy_timeout(Duration::ZERO)?;
    c.pragma_update(None, "cache_size", -512)?;
    let interrupt = stop.clone();
    c.progress_handler(
        20_000,
        Some(move || {
            std::thread::sleep(Duration::from_millis(2));
            interrupt()
        }),
    );
    if stop() {
        return Ok(None);
    }
    let tx = c.unchecked_transaction()?;
    let next = match check {
        Check::Core => {
            verify_identity(&tx, marker)?;
            validate_core(&tx)?;
            let orphan: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM usage_archive_blocks b WHERE NOT EXISTS(
                    SELECT 1 FROM usage_records WHERE archive_id=b.id))",
                [],
                |r| r.get(0),
            )?;
            ensure!(!orphan, "orphan Usage archive");
            if stop() {
                return Ok(None);
            }
            check_table(&tx, "", &stop)?
        }
        Check::Table { next } => check_table(&tx, next, &stop)?,
        Check::Ledger => {
            // Metadata, revisions and final totals must agree at one WAL end mark.
            quota::validate(&tx)?;
            Some(Check::Passed { at_ms: now_ms() })
        }
        _ => Some(usage_page(&tx, check)?),
    };
    // Short statements may never invoke the VM callback.
    Ok(next.filter(|_| !stop()))
}

fn wal_bytes(wal: &Path) -> std::io::Result<u64> {
    match fs::metadata(wal) {
        Ok(meta) => Ok(meta.len()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e),
    }
}

fn transient(error: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode::*;
    error.downcast_ref::<std::io::Error>().is_some()
        || matches!(
            error
                .downcast_ref::<rusqlite::Error>()
                .and_then(|e| e.sqlite_error_code()),
            Some(
                DatabaseBusy
                    | DatabaseLocked
                    | OperationInterrupted
                    | DiskFull
                    | SystemIoFailure
                    | CannotOpen
                    | OutOfMemory
            )
        )
}

pub(crate) fn tick(
    dir: &Path,
    stop: impl Fn() -> bool + Clone + Send + 'static,
) -> anyhow::Result<Duration> {
    let wal = database_path(dir).with_extension("sqlite3-wal");
    tick_with_wal(
        dir,
        move || stop() || resources::constrained(),
        move || wal_bytes(&wal),
    )
}

fn tick_with_wal(
    dir: &Path,
    stop: impl Fn() -> bool + Clone + Send + 'static,
    wal_size: impl Fn() -> std::io::Result<u64> + Clone + Send + 'static,
) -> anyhow::Result<Duration> {
    let Some(marker) = read_marker(dir)?.filter(|m| m.authority == AuthorityState::Committed)
    else {
        return Ok(HOUR);
    };
    let mut progress = read(dir)?;
    if let Some(wait) = progress.wait(now_ms()) {
        return Ok(wait);
    }
    let initial = wal_size()?;
    let interrupted = move || {
        stop()
            || wal_size().map_or(true, |size| {
                size.saturating_sub(initial) >= WAL_GROWTH_LIMIT
            })
    };
    let next = match step(dir, &progress.check, &marker, interrupted) {
        Ok(next) => next,
        Err(error) if transient(&error) => {
            tracing::debug!(%error, "SQLite verification interrupted");
            None
        }
        Err(error) => {
            tracing::error!(%error, "SQLite verification failed; check storage and restore a verified backup before restart");
            Some(Check::Failed { at_ms: now_ms() })
        }
    };
    let Some(next) = next else {
        let wait = progress.defer(now_ms());
        storage::write_json_pretty(&dir.join(FILE), &progress)?;
        return Ok(wait);
    };
    // Advancing the cursor clears the retry count and deadline together.
    storage::write_json_pretty(&dir.join(FILE), &next)?;
    Ok(match next {
        Check::Passed { .. } | Check::Failed { .. } => HOUR,
        _ => Duration::from_secs(1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_checks_expire_after_one_week() {
        let mut progress = Progress::default();
        assert_eq!(progress.wait(100), None);
        progress.check = Check::Passed { at_ms: 100 };
        assert_eq!(progress.wait(100 + WEEK - 1), Some(HOUR));
        assert_eq!(progress.wait(100 + WEEK), None);
        progress.check = Check::Failed { at_ms: 1 };
        assert_eq!(progress.wait(100 + WEEK), Some(HOUR));
    }

    #[test]
    fn interruptions_back_off_to_one_hour() {
        let mut progress = Progress::default();
        for seconds in [300, 600, 1200, 2400, 3600, 3600] {
            let now = progress.retry_at_ms;
            let delay = Duration::from_secs(seconds);
            assert_eq!(progress.defer(now), delay);
            assert_eq!(progress.wait(now), Some(delay));
            assert_eq!(progress.wait(progress.retry_at_ms), None);
        }
    }

    fn fixture(records: usize) -> anyhow::Result<PathBuf> {
        let dir = super::super::tests::temp_dir("integrity-check");
        let logs = (0..records)
            .map(|sequence| {
                let mut log = super::super::tests::usage_log(sequence);
                // The shared helper's sequence timestamps fall outside detail retention.
                log.created_at_ms = log.started_at_ms;
                log
            })
            .collect();
        let usage = UsageStore::from_authoritative_logs(logs).0;
        refresh_shadow(
            &dir,
            ShadowImportInput {
                providers: &ProviderStore::default(),
                accounts: &AccountStore::default(),
                shares: &ShareStore::default(),
                usage: &usage,
            },
        )?;
        activate_authority(&dir)?;
        assert_eq!(usage_record_count(&dir)?, records);
        Ok(dir)
    }

    fn advance(dir: &Path) -> anyhow::Result<Check> {
        tick_with_wal(dir, || false, || Ok(0))?;
        Ok(read(dir)?.check)
    }

    #[test]
    fn tables_resume_by_name_skip_deleted_cursor_then_check_ledger() -> anyhow::Result<()> {
        let dir = fixture(0)?;
        let db = open_unpooled(&database_path(&dir), false)?;
        db.execute_batch(
            r#"CREATE TABLE AA_d(x);
               CREATE TABLE "AA_c""quoted"(x);
               CREATE TABLE AA_b(x);
               CREATE TABLE AA_a(x);"#,
        )?;
        let table = |name: &str| Check::Table {
            next: name.to_owned(),
        };
        assert_eq!(advance(&dir)?, Check::Core);
        assert_eq!(advance(&dir)?, table("AA_b"));
        db.execute("DROP TABLE AA_b", [])?;
        let mut cursor = advance(&dir)?;
        assert_eq!(cursor, table("AA_d"));
        let mut previous = String::new();
        while let Check::Table { next } = cursor {
            assert!(previous < next);
            previous = next;
            cursor = advance(&dir)?;
        }
        assert_eq!(cursor, Check::Ledger);
        assert!(matches!(advance(&dir)?, Check::Passed { .. }));
        drop(db);
        remove_migrated_test_dir(&dir)
    }

    #[test]
    fn foreign_keys_are_checked_only_on_the_current_table() -> anyhow::Result<()> {
        let dir = fixture(0)?;
        let db = open_unpooled(&database_path(&dir), false)?;
        db.execute_batch(
            "PRAGMA foreign_keys=OFF;
             CREATE TABLE zz_a(id INTEGER PRIMARY KEY);
             CREATE TABLE zz_b(id INTEGER REFERENCES zz_a(id));
             INSERT INTO zz_b VALUES(1);",
        )?;
        drop(db);
        storage::write_json_pretty(
            &dir.join(FILE),
            &Check::Table {
                next: "zz_a".into(),
            },
        )?;
        assert_eq!(
            advance(&dir)?,
            Check::Table {
                next: "zz_b".into()
            }
        );
        assert!(matches!(advance(&dir)?, Check::Failed { .. }));
        remove_migrated_test_dir(&dir)
    }

    #[test]
    fn growing_wal_retries_the_same_table_without_reporting_damage() -> anyhow::Result<()> {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let dir = fixture(0)?;
        let db = open_unpooled(&database_path(&dir), false)?;
        db.execute_batch(
            "CREATE TABLE zz_scan(n INTEGER NOT NULL UNIQUE);
             WITH RECURSIVE numbers(n) AS (
               VALUES(1) UNION ALL SELECT n+1 FROM numbers WHERE n<4096
             ) INSERT INTO zz_scan SELECT n FROM numbers;",
        )?;
        drop(db);
        let table = Check::Table {
            next: "zz_scan".into(),
        };
        storage::write_json_pretty(&dir.join(FILE), &table)?;
        // Use the real SQLite progress callback without writing a 64 MiB WAL.
        let samples = Arc::new(AtomicUsize::new(0));
        let initial = 2 * WAL_GROWTH_LIMIT;
        let wait = tick_with_wal(
            &dir,
            || false,
            move || {
                Ok(initial
                    + match samples.fetch_add(1, Ordering::Relaxed) {
                        0 => 0,
                        1 => WAL_GROWTH_LIMIT - 1,
                        _ => WAL_GROWTH_LIMIT,
                    })
            },
        )?;
        let mut progress = read(&dir)?;
        assert_eq!(wait, Duration::from_secs(300));
        assert_eq!(progress.check, table);
        assert_eq!(progress.interruptions, 1);
        assert!(!requires_check(&dir)?);
        tick_with_wal(&dir, || false, || panic!("must respect saved deadline"))?;
        progress.retry_at_ms = 0;
        storage::write_json_pretty(&dir.join(FILE), &progress)?;
        tick_with_wal(&dir, || false, move || Ok(initial))?;
        let resumed = read(&dir)?;
        assert_eq!(resumed.check, Check::Ledger);
        assert_eq!(resumed.interruptions, 0);
        remove_migrated_test_dir(&dir)
    }

    #[test]
    fn invalid_or_obsolete_progress_restarts_at_the_first_usage_page() -> anyhow::Result<()> {
        let dir = fixture(PAGE + 3)?;
        for contents in [
            r#"{"status":"database"}"#,
            r#"{"status":"quota"}"#,
            r#"{"status":"failed""#,
        ] {
            fs::write(dir.join(FILE), contents)?;
            assert!(!requires_check(&dir)?);
            assert_eq!(warning(&dir)?, None);
            assert_eq!(read(&dir)?.check, Check::Start);
            assert!(matches!(advance(&dir)?, Check::Usage { .. }));
        }
        remove_migrated_test_dir(&dir)
    }

    #[test]
    fn explicit_failure_stays_until_startup_verifies_the_store() -> anyhow::Result<()> {
        let dir = fixture(0)?;
        fs::write(dir.join(FILE), r#"{"status":"failed"}"#)?;
        assert!(requires_check(&dir)?);
        assert!(warning(&dir)?.is_some());
        assert!(matches!(advance(&dir)?, Check::Failed { .. }));
        load_runtime(&dir)?;
        assert!(matches!(read(&dir)?.check, Check::Passed { .. }));
        assert!(!requires_check(&dir)?);
        remove_migrated_test_dir(&dir)
    }

    #[test]
    fn restart_resumes_after_page_and_corruption_forces_sync_check() -> anyhow::Result<()> {
        let dir = fixture(PAGE + 3)?;
        let Check::Usage { after, through } = advance(&dir)? else {
            panic!("expected a continuation")
        };
        assert!(after > 0 && through > after);
        let c = open_unpooled(&database_path(&dir), false)?;
        c.execute(
            "UPDATE usage_records SET payload_sha256='bad' WHERE rowid=?",
            [after + 1],
        )?;
        drop(c);
        advance(&dir)?;
        assert!(requires_check(&dir)?);
        let error = load_runtime(&dir)
            .err()
            .context("must reject damaged store")?;
        assert!(
            error.to_string().contains("payload digest mismatch"),
            "{error:#}"
        );
        assert!(requires_check(&dir)?);
        remove_migrated_test_dir(&dir)?;
        Ok(())
    }
}
