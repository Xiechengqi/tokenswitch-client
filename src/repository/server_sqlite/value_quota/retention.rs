//! Ledger storage maintenance. Financial identities, amounts, checkpoints,
//! conversion facts and capability receipts are permanent. Old detail JSON is
//! compressed losslessly; late settlement and unit conversion use the same reader.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::collections::BTreeSet;
use std::io::Read;

mod terminal;
pub(crate) use terminal::compact_terminal_history;
pub(in crate::repository::server_sqlite) use terminal::resolve_frozen_tariff;
#[cfg(test)]
pub(super) use terminal::{share_tariffs, Work};

pub(crate) const RETENTION_DAYS: i64 = 90;
const DAY_MS: i64 = super::DAY_MS;
const ALIAS_TRIM_CURSOR_KEY: &str = "value_alias_trim_cursor";
const ALIAS_TRIM_DONE: &str = "done";
const PAGE_ROWS: usize = 100;
const KEEP_NEWEST_SNAPSHOTS: usize = 3;
/// A tariff that no attempt used serves nobody. At one or two 3 MB tariffs a
/// day, keeping them for the full retention made idle databases hundreds of MB.
const UNUSED_SNAPSHOT_DAYS: i64 = 7;
/// Freeing a tariff reads all its pages under the write lock.
pub(super) const SNAPSHOTS_PER_PASS: usize = 8;
const META_ARCHIVE_PREFIX: &str = "zstd-v1:";
const MAX_META_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RetentionReport {
    pub shared_tariffs: usize,
    pub archived_attempts: usize,
    pub deleted_snapshots: usize,
    pub trimmed_alias_rows: usize,
}

/// A bounded pass, invoked on the blocking pool without network activity.
pub(crate) fn maintain(dir: &Path, now: i64) -> anyhow::Result<RetentionReport> {
    assert_committed(dir)?;
    let mut conn = open_database(&database_path(dir), false)?;
    let shared_tariffs = terminal::share_tariffs(&mut conn, now)?;
    let trimmed_alias_rows = trim_alias_page(&mut conn)?;
    let cutoff = now.saturating_sub(RETENTION_DAYS * DAY_MS);
    let archived_attempts = archive_meta_page(&mut conn, cutoff)?;
    let last: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key='value_snapshot_gc_at'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let deleted_snapshots = if last
        .and_then(|s| s.parse::<i64>().ok())
        .is_none_or(|at| now.saturating_sub(at) >= DAY_MS)
    {
        let unused = now.saturating_sub(UNUSED_SNAPSHOT_DAYS * DAY_MS);
        let deleted = collect_snapshots(&mut conn, unused)?;
        // A full batch leaves the rest to the next pass instead of tomorrow.
        if deleted < SNAPSHOTS_PER_PASS {
            conn.execute(
                "INSERT INTO meta(key,value) VALUES('value_snapshot_gc_at',?1)
                ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [now.to_string()],
            )?;
        }
        deleted
    } else {
        0
    };
    Ok(RetentionReport {
        shared_tariffs,
        archived_attempts,
        deleted_snapshots,
        trimmed_alias_rows,
    })
}

pub(super) fn decode_meta(raw: &str) -> anyhow::Result<AttemptMeta> {
    let Some(archive) = raw.strip_prefix(META_ARCHIVE_PREFIX) else {
        return serde_json::from_str(raw).context("VALUE_QUOTA_ATTEMPT_METADATA_CORRUPT");
    };
    let (hash, data) = archive
        .split_once(':')
        .context("VALUE_QUOTA_ATTEMPT_METADATA_CORRUPT")?;
    ensure!(
        hash.len() == 64 && data.len() <= MAX_META_BYTES * 2,
        "VALUE_QUOTA_ATTEMPT_METADATA_CORRUPT"
    );
    let compressed = STANDARD
        .decode(data)
        .context("VALUE_QUOTA_ATTEMPT_METADATA_CORRUPT")?;
    let mut decoder = zstd::stream::read::Decoder::new(compressed.as_slice())?;
    decoder.window_log_max(22)?; // Bound decoder memory as well as output to 4 MiB.
    let mut json = Vec::new();
    decoder
        .take((MAX_META_BYTES + 1) as u64)
        .read_to_end(&mut json)?;
    ensure!(
        json.len() <= MAX_META_BYTES && sha256_hex(&json) == hash,
        "VALUE_QUOTA_ATTEMPT_METADATA_CORRUPT"
    );
    serde_json::from_slice(&json).context("VALUE_QUOTA_ATTEMPT_METADATA_CORRUPT")
}

fn encode_archive(raw: &str) -> anyhow::Result<String> {
    ensure!(
        raw.len() <= MAX_META_BYTES,
        "VALUE_QUOTA_ATTEMPT_METADATA_CORRUPT"
    );
    // Decode before archiving: never bury invalid JSON or amplify corruption.
    let _ = decode_meta(raw)?;
    let compressed = zstd::stream::encode_all(raw.as_bytes(), 3)?;
    Ok(format!(
        "{META_ARCHIVE_PREFIX}{}:{}",
        sha256_hex(raw.as_bytes()),
        STANDARD.encode(compressed)
    ))
}

// Resolve rowids and byte counts first, without loading overflow pages. Hold
// the IMMEDIATE transaction through the point lookups and updates, so a rowid
// always identifies the same entry. Never retain a page of full catalogues.
struct MetaEntry<K> {
    rowid: i64,
    bytes: usize,
    key: K,
}

struct MetaPage<K> {
    entries: Vec<MetaEntry<K>>,
    exhausted: bool,
}

fn metadata_page<K>(
    mut rows: rusqlite::Rows<'_>,
    mut budget: usize,
    key: impl Fn(&rusqlite::Row<'_>) -> rusqlite::Result<K>,
) -> rusqlite::Result<MetaPage<K>> {
    let mut entries = Vec::new();
    budget = budget.max(1);
    while entries.len() < PAGE_ROWS && budget > 0 {
        let Some(row) = rows.next()? else {
            return Ok(MetaPage {
                entries,
                exhausted: true,
            });
        };
        let bytes = row.get::<_, usize>(1)?;
        // Always make progress on a large legacy row. A deferred key must
        // stay out of the saved cursor so it is retried on the next pass.
        if !entries.is_empty() && bytes > budget {
            break;
        }
        entries.push(MetaEntry {
            rowid: row.get(0)?,
            bytes,
            key: key(row)?,
        });
        budget = budget.saturating_sub(bytes);
    }
    Ok(MetaPage {
        entries,
        exhausted: false,
    })
}

type AttemptCursor = (i64, String, String);

fn read_cursor(conn: &Connection, key: &str) -> anyhow::Result<AttemptCursor> {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0))
        .optional()?;
    Ok(raw
        .map(|v| serde_json::from_str(&v))
        .transpose()?
        .unwrap_or((-1, String::new(), String::new())))
}

pub(super) fn archive_meta_page(conn: &mut Connection, cutoff: i64) -> anyhow::Result<usize> {
    archive_with_budget(conn, cutoff, crate::infra::resources::history_cache_bytes())
}

pub(super) fn archive_with_budget(
    conn: &mut Connection,
    cutoff: i64,
    budget: usize,
) -> anyhow::Result<usize> {
    let _lock = WriteLockTimer::start("metadata archive");
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut lookup = tx.prepare("SELECT value FROM meta WHERE rowid=?1")?;
    let mut archived = 0;
    for status in ["observed", "conservative"] {
        let key = format!("value_archive_cursor:{status}");
        let cursor = read_cursor(&tx, &key)?;
        // Visit a bounded page even when every row is already archived. Filtering
        // on metadata content would rescan all archived history every heartbeat.
        let page = {
            let mut query = tx.prepare("SELECT m.rowid,octet_length(m.value),a.started_at_ms,a.request_id,a.attempt_id
                FROM value_quota_attempts a JOIN meta m ON m.key = 'value_attempt:' || json_array(a.request_id,a.attempt_id)
                WHERE a.metering_status=?1 AND a.started_at_ms<?2
                AND (a.started_at_ms,a.request_id,a.attempt_id)>(?3,?4,?5)
                ORDER BY a.started_at_ms,a.request_id,a.attempt_id LIMIT ?6")?;
            let rows = query.query(params![
                status, cutoff, cursor.0, cursor.1, cursor.2, PAGE_ROWS
            ])?;
            metadata_page(rows, budget, |r| {
                Ok((
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?
        };
        for entry in &page.entries {
            if entry.bytes > MAX_META_BYTES {
                continue;
            }
            let (_, request, attempt) = &entry.key;
            let raw: String = lookup.query_row([entry.rowid], |r| r.get(0))?;
            if raw.starts_with(META_ARCHIVE_PREFIX) {
                continue;
            }
            let encoded = match encode_archive(&raw) {
                Ok(encoded) => encoded,
                Err(error) => {
                    tracing::warn!(%error,request_id=%request,attempt_id=%attempt,"invalid quota metadata retained unchanged during archival");
                    continue;
                }
            };
            if encoded.len() >= raw.len() {
                continue;
            }
            tx.execute(
                "UPDATE meta SET value=?2 WHERE key=?1",
                params![attempt_meta_key(request, attempt)?, encoded],
            )?;
            archived += 1;
        }
        // Wrap on a following pass, so late observations that unarchive a row
        // and late terminal transitions are eventually visited again.
        let next = page
            .entries
            .into_iter()
            .next_back()
            .map(|entry| entry.key)
            .unwrap_or((-1, String::new(), String::new()));
        tx.execute("INSERT INTO meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key,serde_json::to_string(&next)?])?;
    }
    drop(lookup);
    tx.commit()?;
    Ok(archived)
}

type SnapshotRow = (String, String, String, i64);

/// Unpinned snapshots older than `cutoff`, beyond the newest of each Router.
fn stale_snapshots(conn: &Connection, cutoff: i64) -> anyhow::Result<Vec<SnapshotRow>> {
    // Active/pending tariffs and re-pricing jobs name their revision in meta.
    let pinned: Vec<String> = {
        let mut q = conn.prepare(
            "SELECT value FROM meta WHERE (key>='value_tariff:' AND key<'value_tariff;')
                OR (key>='value_tariff_pending:' AND key<'value_tariff_pending;')
                OR (key>='value_reprice_due:' AND key<'value_reprice_due;')",
        )?;
        let rows = q.query_map([], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let snapshots: Vec<SnapshotRow> = {
        let mut q = conn.prepare(
            "SELECT router_url,installation_id,revision,installed_at_ms FROM value_pricing_snapshots
             ORDER BY router_url,installation_id,installed_at_ms DESC",
        )?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut newest: BTreeMap<(String, String), usize> = BTreeMap::new();
    Ok(snapshots
        .into_iter()
        .filter(|(router, installation, revision, installed_at)| {
            let rank = newest
                .entry((router.clone(), installation.clone()))
                .or_default();
            *rank += 1;
            *rank > KEEP_NEWEST_SNAPSHOTS
                && *installed_at < cutoff
                && !pinned.iter().any(|value| value.contains(revision.as_str()))
        })
        .collect())
}

/// Attempts settle and reprice against their own revision; a history
/// preparation (unit conversion) materializes facts at its revision.
fn referenced_revisions(conn: &Connection, after: i64) -> anyhow::Result<BTreeSet<String>> {
    let mut q = conn.prepare(
        "SELECT pricing_revision FROM value_quota_attempts WHERE rowid>?1
         UNION SELECT pricing_revision FROM quota_history_preparations",
    )?;
    let rows = q.query_map([after], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Deletes unreferenced tariff snapshots installed before `cutoff`. The scan
/// of all attempts grows with the history, so it runs without the write lock,
/// and not at all when nothing is old enough. The lock is taken only to check
/// what was added meanwhile and to delete.
pub(super) fn collect_snapshots(conn: &mut Connection, cutoff: i64) -> anyhow::Result<usize> {
    let mut candidates = stale_snapshots(conn, cutoff)?;
    if candidates.is_empty() {
        return Ok(0);
    }
    let (referenced, scanned) = {
        let tx = conn.transaction()?;
        let last: i64 = tx.query_row(
            "SELECT COALESCE(max(rowid),0) FROM value_quota_attempts",
            [],
            |r| r.get(0),
        )?;
        (referenced_revisions(&tx, -1)?, last)
    };
    candidates.retain(|(_, _, revision, _)| !referenced.contains(revision));
    candidates.truncate(SNAPSHOTS_PER_PASS);
    if candidates.is_empty() {
        return Ok(0);
    }
    let lock = WriteLockTimer::start("snapshot collection");
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    // A re-pricing moves an old attempt only to an active (pinned) revision,
    // which `stale_snapshots` checks again here.
    let recent = referenced_revisions(&tx, scanned)?;
    let still: BTreeSet<SnapshotRow> = stale_snapshots(&tx, cutoff)?.into_iter().collect();
    let mut deleted = 0;
    for row in candidates {
        if !still.contains(&row) || recent.contains(&row.2) {
            continue;
        }
        deleted += tx.execute(
            "DELETE FROM value_pricing_snapshots WHERE router_url=?1 AND installation_id=?2 AND revision=?3",
            params![row.0, row.1, row.2],
        )?;
    }
    tx.commit()?;
    drop(lock);
    Ok(deleted)
}

/// Requests wait while a job holds the write lock. Name a job that holds it
/// long enough to be noticed.
pub(super) struct WriteLockTimer(&'static str, std::time::Instant);
impl WriteLockTimer {
    pub(super) fn start(job: &'static str) -> Self {
        Self(job, std::time::Instant::now())
    }
}
impl Drop for WriteLockTimer {
    fn drop(&mut self) {
        let elapsed = self.1.elapsed();
        if elapsed >= std::time::Duration::from_secs(1) {
            tracing::warn!(
                job = self.0,
                elapsed_ms = elapsed.as_millis() as u64,
                "background job held or waited for the database write lock too long"
            );
        }
    }
}

/// Rewrites one page of attempt meta rows that still carry the whole alias
/// catalogue. Resumable through a meta cursor; a no-op once done.
pub(super) fn trim_alias_page(conn: &mut Connection) -> anyhow::Result<usize> {
    trim_with_budget(conn, crate::infra::resources::history_cache_bytes())
}

pub(super) fn trim_with_budget(conn: &mut Connection, budget: usize) -> anyhow::Result<usize> {
    // Finished on most installations: do not queue for the write lock.
    let done: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key=?1",
            [ALIAS_TRIM_CURSOR_KEY],
            |r| r.get(0),
        )
        .optional()?;
    if done.as_deref() == Some(ALIAS_TRIM_DONE) {
        return Ok(0);
    }
    let _lock = WriteLockTimer::start("alias trimming");
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let cursor: Option<String> = tx
        .query_row(
            "SELECT value FROM meta WHERE key=?1",
            [ALIAS_TRIM_CURSOR_KEY],
            |r| r.get(0),
        )
        .optional()?;
    if cursor.as_deref() == Some(ALIAS_TRIM_DONE) {
        return Ok(0);
    }
    let page = {
        let mut q = tx.prepare(
            "SELECT rowid,octet_length(value),key FROM meta WHERE key>?1 AND key>='value_attempt:' AND key<'value_attempt;'
             ORDER BY key LIMIT ?2",
        )?;
        let rows = q.query(params![cursor.unwrap_or_default(), PAGE_ROWS])?;
        metadata_page(rows, budget, |r| r.get::<_, String>(2))?
    };
    let mut trimmed = 0;
    let mut lookup = tx.prepare("SELECT value FROM meta WHERE rowid=?1")?;
    for entry in &page.entries {
        let key = &entry.key;
        let value: String = lookup.query_row([entry.rowid], |r| r.get(0))?;
        let Ok(mut meta) = decode_meta(&value) else {
            continue;
        };
        if meta.exact_aliases.len() <= 1 {
            continue;
        }
        let Ok((request, attempt)) = serde_json::from_str::<(String, String)>(
            key.strip_prefix("value_attempt:").unwrap_or_default(),
        ) else {
            continue;
        };
        let model: Option<String> = tx
            .query_row(
                "SELECT effective_model FROM value_quota_attempts WHERE request_id=?1 AND attempt_id=?2",
                params![request, attempt],
                |r| r.get(0),
            )
            .optional()?;
        let Some(model) = model else {
            continue;
        };
        let subset = attempt_aliases(&meta.exact_aliases, &model);
        if subset.len() == meta.exact_aliases.len() {
            continue;
        }
        meta.exact_aliases = subset;
        tx.execute(
            "UPDATE meta SET value=?2 WHERE key=?1",
            params![key, serde_json::to_string(&meta)?],
        )?;
        trimmed += 1;
    }
    drop(lookup);
    let next = if page.exhausted {
        ALIAS_TRIM_DONE.to_owned()
    } else {
        page.entries
            .into_iter()
            .next_back()
            .context("empty alias page with deferred rows")?
            .key
    };
    tx.execute(
        "INSERT INTO meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![ALIAS_TRIM_CURSOR_KEY, next],
    )?;
    tx.commit()?;
    Ok(trimmed)
}
