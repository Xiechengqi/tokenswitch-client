use std::fs;
use std::io::{BufReader, Read};
use std::path::Path;
use std::time::Duration;

use anyhow::{ensure, Context};
use rusqlite::{Connection, ErrorCode, TransactionState, MAIN_DB};

/// Avoid SQLite's last-close checkpoint after each short-lived operation.
/// This handle never starts a transaction, serves queries or caches rows.
/// Transactions, automatic checkpoints and backup barriers still belong to
/// the existing connections. Hold the handle only while serving requests.
#[derive(Debug, Default)]
pub(crate) struct RuntimeWal(std::sync::Mutex<Option<LiveWal>>);

#[derive(Debug)]
struct LiveWal {
    path: std::path::PathBuf,
    _wal: rusqlite::Connection,
}

impl Drop for LiveWal {
    fn drop(&mut self) {
        super::pool::drain(&self.path);
    }
}

impl RuntimeWal {
    pub(crate) fn retain(&self, dir: &Path) {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            match Self::open(dir) {
                Ok(handle) => *slot = handle,
                Err(error) => {
                    // This optimization is optional. Never bypass an authority
                    // check or open a missing database with CREATE.
                    tracing::warn!(%error, "using ordinary SQLite last-close checkpoints");
                }
            }
        }
    }

    fn open(dir: &Path) -> anyhow::Result<Option<LiveWal>> {
        if !super::is_committed(dir)? {
            return Ok(None);
        }
        let path = super::database_path(dir);
        let db = super::open_unpooled(&path, true)?;
        db.pragma_update(None, "cache_size", -64)?;
        // Opening the file alone does not attach the WAL. Finish the read
        // before handing control back so a checkpoint can always advance.
        let mode: String = db.query_row("PRAGMA journal_mode", [], |r| r.get(0))?;
        ensure!(mode == "wal", "expected a committed WAL database");
        db.query_row("SELECT 1 FROM meta LIMIT 1", [], |_| Ok(()))?;
        ensure!(db.is_autocommit(), "unexpected read transaction");
        super::pool::enable(path.clone());
        Ok(Some(LiveWal { path, _wal: db }))
    }

    pub(crate) fn release(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .is_some()
    }
}

/// Never pool either handle. The reader must stay in its transaction through
/// publication and pruning, and must be gone before restore can replace files.
pub(crate) struct BackupSnapshot {
    pub(crate) reader: Connection,
    writer: Connection,
    /// The main file alone holds this snapshot and cannot change under it.
    /// Otherwise part of it is still in the WAL: copy it through `reader`.
    pub(crate) main_file_only: bool,
}

impl BackupSnapshot {
    pub(crate) fn acquire(dir: &Path) -> anyhow::Result<Self> {
        super::assert_committed(dir)?;
        let path = super::database_path(dir);
        let writer = super::open_unpooled(&path, false)?;
        writer.busy_timeout(Duration::ZERO)?;
        for attempt in 0..3 {
            if attempt != 0 {
                std::thread::sleep(Duration::from_millis(10));
            }
            if !truncate(&writer)? {
                continue;
            }
            let reader = begin_read(&path)?;
            let mode: String = reader.pragma_query_value(None, "journal_mode", |r| r.get(0))?;
            // SQLite 3.46 walTryBeginRead takes READ_LOCK(0) on an empty WAL.
            // Prove it: TRUNCATE needs slots 1..N exclusively, even when empty.
            // Backfill, in turn, needs slot 0 exclusively (walCheckpoint).
            if mode == "wal"
                && reader.is_readonly(MAIN_DB)?
                && reader.transaction_state(Some(MAIN_DB))? == TransactionState::Read
                && truncate(&writer)?
                && fs::symlink_metadata(path.with_extension("sqlite3-wal"))?.len() == 0
            {
                return Ok(Self {
                    reader,
                    writer,
                    main_file_only: true,
                });
            }
        }
        // A long query keeps the WAL from emptying. Its commits are still
        // part of this read transaction, so writers need not wait either.
        Ok(Self {
            reader: begin_read(&path)?,
            writer,
            main_file_only: false,
        })
    }
}

fn begin_read(path: &Path) -> anyhow::Result<Connection> {
    let reader = super::open_unpooled(path, true)?;
    reader.busy_timeout(Duration::ZERO)?;
    reader.execute_batch("BEGIN")?;
    reader.query_row("SELECT 1 FROM meta LIMIT 1", [], |_| Ok(()))?;
    Ok(reader)
}

impl Drop for BackupSnapshot {
    fn drop(&mut self) {
        // Another reader may still be active. Never wait for it or turn an
        // already published backup into a failure.
        if let Err(error) = self.reader.execute_batch("ROLLBACK") {
            tracing::debug!(%error, "closing backup reader");
        } else if let Err(error) = try_checkpoint(&self.writer) {
            tracing::debug!(%error, "post-backup checkpoint deferred");
        }
    }
}

fn truncate(connection: &Connection) -> rusqlite::Result<bool> {
    match connection.query_row("PRAGMA main.wal_checkpoint(TRUNCATE)", [], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
        ))
    }) {
        Ok(status) => Ok(status == (0, 0, 0)),
        Err(e)
            if matches!(
                e.sqlite_error_code(),
                Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
            ) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

/// End a growing generation before SQLite normally reuses its pages in
/// place. A reader can pin pages, and a transaction can cross either
/// threshold. Keep SQLite's automatic checkpoint as a backstop.
pub(super) fn checkpoint_after_share(
    connection: &rusqlite::Connection,
    dir: &Path,
) -> anyhow::Result<()> {
    let wal = super::database_path(dir).with_extension("sqlite3-wal");
    let size = match fs::metadata(wal) {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    // Leave half of the 1,000-page interval for intervening writers.
    // Skip the page-size query below the smallest legal 500-frame WAL.
    const HALF_INTERVAL: u64 = 500;
    if size < 32 + HALF_INTERVAL * (24 + 512) {
        return Ok(());
    }
    if size < crate::infra::resources::share_wal_target_bytes() {
        let page_size: u64 = connection.pragma_query_value(None, "page_size", |r| r.get(0))?;
        if size < 32 + HALF_INTERVAL * (24 + page_size) {
            return Ok(());
        }
    }
    try_checkpoint(connection)
}

/// Only for finished writers. TRUNCATE with a busy timeout can hold the
/// writer lock while waiting for a long reader. Backup barriers are separate.
pub(super) fn try_checkpoint(connection: &rusqlite::Connection) -> anyhow::Result<()> {
    connection.busy_timeout(Duration::ZERO)?;
    if !truncate(connection)? {
        tracing::debug!("deferring WAL checkpoint while database is busy");
    }
    Ok(())
}

/// SQLite treats an invalid WAL tail as an incomplete crash write and may
/// silently ignore it. At an authority/restore boundary every durable frame is
/// part of the repository, so validate the complete envelope and rolling
/// checksums before allowing SQLite to recover it.
pub(super) fn validate_wal_if_present(database: &Path) -> anyhow::Result<()> {
    let wal_path = database.with_file_name(format!(
        "{}-wal",
        database
            .file_name()
            .and_then(|value| value.to_str())
            .context("SQLite database filename must be UTF-8")?
    ));
    let file = match fs::File::open(&wal_path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(error).with_context(|| format!("open SQLite WAL {}", wal_path.display()))
        }
    };
    let length = file
        .metadata()
        .with_context(|| format!("stat SQLite WAL {}", wal_path.display()))?
        .len();
    if length == 0 {
        return Ok(());
    }
    ensure!(length >= 32, "SQLite WAL is truncated before its header");
    let mut reader = BufReader::new(file);
    let mut header = [0_u8; 32];
    reader
        .read_exact(&mut header)
        .with_context(|| format!("read SQLite WAL header {}", wal_path.display()))?;
    let magic = u32::from_be_bytes(header[0..4].try_into()?);
    let checksum_little_endian = match magic {
        0x377f_0682 => true,
        0x377f_0683 => false,
        _ => anyhow::bail!("SQLite WAL has an invalid magic value"),
    };
    ensure!(
        u32::from_be_bytes(header[4..8].try_into()?) == 3_007_000,
        "SQLite WAL format version is unsupported"
    );
    let encoded_page_size = u32::from_be_bytes(header[8..12].try_into()?);
    let page_size = if encoded_page_size == 1 {
        65_536_u32
    } else {
        encoded_page_size
    };
    ensure!(
        (512..=65_536).contains(&page_size) && page_size.is_power_of_two(),
        "SQLite WAL page size is invalid"
    );
    let frame_size = 24_u64.saturating_add(u64::from(page_size));
    ensure!(
        (length - 32) % frame_size == 0,
        "SQLite WAL ends with a partial frame"
    );

    let mut checksum = wal_checksum(checksum_little_endian, [0, 0], &header[..24])?;
    let expected_header = [
        u32::from_be_bytes(header[24..28].try_into()?),
        u32::from_be_bytes(header[28..32].try_into()?),
    ];
    ensure!(
        checksum == expected_header,
        "SQLite WAL header checksum mismatch"
    );
    let salt = &header[16..24];
    let mut frame = vec![0_u8; usize::try_from(frame_size)?];
    let frame_count = (length - 32) / frame_size;
    for index in 0..frame_count {
        if index > 0 && index.is_multiple_of(256) {
            crate::infra::startup::advance("database_wal", 256);
        }
        reader
            .read_exact(&mut frame)
            .with_context(|| format!("read SQLite WAL frame {}", index + 1))?;
        ensure!(
            frame[8..16] == salt[..],
            "SQLite WAL frame salt mismatch at frame {}",
            index + 1
        );
        checksum = wal_checksum(checksum_little_endian, checksum, &frame[..8])?;
        checksum = wal_checksum(checksum_little_endian, checksum, &frame[24..])?;
        let expected = [
            u32::from_be_bytes(frame[16..20].try_into()?),
            u32::from_be_bytes(frame[20..24].try_into()?),
        ];
        ensure!(
            checksum == expected,
            "SQLite WAL checksum mismatch at frame {}",
            index + 1
        );
    }
    Ok(())
}

fn wal_checksum(
    little_endian: bool,
    mut state: [u32; 2],
    bytes: &[u8],
) -> anyhow::Result<[u32; 2]> {
    ensure!(
        bytes.len().is_multiple_of(8),
        "SQLite WAL checksum input is misaligned"
    );
    for pair in bytes.chunks_exact(8) {
        let first = if little_endian {
            u32::from_le_bytes(pair[..4].try_into()?)
        } else {
            u32::from_be_bytes(pair[..4].try_into()?)
        };
        let second = if little_endian {
            u32::from_le_bytes(pair[4..].try_into()?)
        } else {
            u32::from_be_bytes(pair[4..].try_into()?)
        };
        state[0] = state[0].wrapping_add(first).wrapping_add(state[1]);
        state[1] = state[1].wrapping_add(second).wrapping_add(state[0]);
    }
    Ok(state)
}
