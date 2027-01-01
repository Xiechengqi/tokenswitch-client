//! Exact revisions share the detail transaction but not its retention policy.
use std::collections::VecDeque;

use super::*;
use crate::domain::sharing::quota_cycle::AccountQuotaCycle;
use crate::domain::usage::quota_ledger::{QuotaUsageEntry, QuotaUsageLedger};

use crate::domain::usage::quota_ledger::capacity::Storage;
mod maintenance;
mod reader;
pub(super) use maintenance::hot_days;
pub(crate) use maintenance::{maintain, Cursor, Pins};
pub(super) use reader::{latest, Reader};

fn storage(c: &Connection) -> anyhow::Result<Storage> {
    Ok(c.prepare_cached(
        "SELECT requests,archived,hot_bytes,archived_bytes FROM quota_storage WHERE id=1",
    )?
    .query_row([], |r| {
        Ok(Storage {
            requests: r.get(0)?,
            archived: r.get(1)?,
            hot_bytes: r.get(2)?,
            archived_bytes: r.get(3)?,
        })
    })?)
}

const META_KEY: &str = "quota_usage_metadata_v1";
const META_DIGEST_KEY: &str = "quota_usage_metadata_sha256_v1";

fn metadata(connection: &Connection) -> anyhow::Result<QuotaUsageLedger> {
    let payload: Option<String> = connection
        .query_row("SELECT value FROM meta WHERE key=?1", [META_KEY], |row| {
            row.get(0)
        })
        .optional()?;
    let ledger: QuotaUsageLedger = if let Some(payload) = payload {
        let digest: Option<String> = connection
            .query_row(
                "SELECT value FROM meta WHERE key=?1",
                [META_DIGEST_KEY],
                |row| row.get(0),
            )
            .optional()?;
        ensure!(
            digest.as_deref() == Some(sha256_hex(payload.as_bytes()).as_str()),
            "quota metadata digest mismatch"
        );
        serde_json::from_str(&payload)?
    } else {
        QuotaUsageLedger::default()
    };
    ledger.validate_metadata().map_err(anyhow::Error::msg)?;
    ensure!(
        ledger.entries.is_empty(),
        "quota metadata contains unexpected rows"
    );
    Ok(ledger)
}

fn save_metadata(transaction: &Transaction<'_>, ledger: &QuotaUsageLedger) -> anyhow::Result<()> {
    let payload = serde_json::to_string(&ledger.metadata())?;
    for (key, value) in [
        (META_KEY, payload.clone()),
        (META_DIGEST_KEY, sha256_hex(payload.as_bytes())),
    ] {
        transaction.execute(
            "INSERT INTO meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
    }
    Ok(())
}

// The runtime reader belongs to a single loaded ledger. Restore and recovery
// create new readers. Keep no request bodies or unbounded per-request map.
#[derive(Debug, Clone)]
struct Projection {
    cycle: AccountQuotaCycle,
    share: String,
    user: String,
    watermark: u64,
    total: (u64, u64),
}

#[derive(Debug)]
struct SqliteQuotaHistory {
    config_dir: PathBuf,
    projections: std::sync::Mutex<VecDeque<Projection>>,
    #[cfg(test)]
    visit_calls: std::sync::atomic::AtomicUsize,
}

impl crate::domain::usage::quota_ledger::QuotaHistory for SqliteQuotaHistory {
    fn recent(&self, start: i64, now: i64, watermark: u64) -> Result<u64, &'static str> {
        (|| -> anyhow::Result<_> {
            let c = open_database(&database_path(&self.config_dir), true)?;
            Ok(c.query_row(
                "SELECT count(*) FROM quota_usage_entries INDEXED BY quota_hot_started
              WHERE archive_id IS NULL AND started_at_ms BETWEEN ?1 AND ?2 AND watermark<=?3",
                params![start, now, watermark],
                |r| r.get(0),
            )?)
        })()
        .map_err(|error| {
            tracing::error!(%error,"quota rate read failed");
            "quota_usage_history_unavailable"
        })
    }

    fn previous(&self, request: &str) -> Result<Option<QuotaUsageEntry>, &'static str> {
        open_database(&database_path(&self.config_dir), true)
            .and_then(|c| latest(&c, request, true))
            .map_err(|error| {
                tracing::error!(%error,"read exact quota revision failed");
                "quota_usage_history_unavailable"
            })
    }

    fn visit_window(
        &self,
        cycle: &crate::domain::sharing::quota_cycle::AccountQuotaCycle,
        watermark: u64,
        visit: &mut dyn FnMut(&QuotaUsageEntry) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        self.visit_entries(cycle, watermark, None, visit)
    }
    fn query(
        &self,
        cycle: &AccountQuotaCycle,
        share: &str,
        user: &str,
        watermark: u64,
    ) -> Result<(u64, u64), &'static str> {
        // Observations can change without moving a single row. Unlike
        // same_window, the half-open SQL range admits no boundary tolerance.
        let same_key = |p: &Projection| {
            p.cycle.same_cycle(cycle)
                && p.cycle.starts_at_ms == cycle.starts_at_ms
                && p.cycle.ends_at_ms == cycle.ends_at_ms
                && p.share == share
                && p.user.eq_ignore_ascii_case(user)
        };
        let prior = {
            let mut cache = self.projections.lock().unwrap_or_else(|e| e.into_inner());
            let best = cache
                .iter()
                .enumerate()
                .filter(|(_, p)| p.watermark <= watermark && same_key(p))
                .max_by_key(|(_, p)| p.watermark)
                .map(|(index, _)| index);
            if let Some(i) = best {
                if cache[i].watermark == watermark {
                    let entry = cache.remove(i).expect("index obtained under cache lock");
                    let total = entry.total;
                    cache.push_back(entry);
                    return Ok(total);
                }
            }
            best.map(|i| cache[i].clone())
        };
        let mut total = (0_u64, 0_u64);
        if let Some(p) = prior.filter(|p| watermark - p.watermark <= 1024) {
            total = self.advance(&p, watermark).map_err(|error| {
                tracing::error!(%error, "advance exact quota projection failed");
                "quota_usage_history_unavailable"
            })?;
        } else {
            self.visit_entries(cycle, watermark, Some((share, user)), &mut |entry| {
                total.0 = total
                    .0
                    .checked_add(entry.tokens)
                    .ok_or("quota_token_overflow")?;
                total.1 = total
                    .1
                    .checked_add(u64::from(entry.count_request))
                    .ok_or("quota_request_overflow")?;
                Ok(())
            })?;
        }
        let mut cache = self.projections.lock().unwrap_or_else(|e| e.into_inner());
        // Another caller may have filled this watermark while we read SQLite.
        // From the most recent end, the eighth match is this key's LRU.
        let mut count = 0;
        if let Some(i) = cache.iter().rposition(|p| {
            if !same_key(p) {
                return false;
            }
            count += 1;
            p.watermark == watermark || count == 8
        }) {
            cache.remove(i);
        }
        if cache.len() >= 512 {
            cache.pop_front();
        }
        cache.push_back(Projection {
            cycle: cycle.clone(),
            share: share.into(),
            user: user.to_ascii_lowercase(),
            watermark,
            total,
        });
        Ok(total)
    }
}

impl SqliteQuotaHistory {
    fn new(config_dir: &Path) -> Self {
        Self {
            config_dir: config_dir.into(),
            projections: Default::default(),
            #[cfg(test)]
            visit_calls: Default::default(),
        }
    }

    fn advance(&self, prior: &Projection, watermark: u64) -> anyhow::Result<(u64, u64)> {
        let connection = open_database(&database_path(&self.config_dir), true)?;
        // watermark is unique and contiguous. Revisions are cumulative and
        // immutable in scope. Subtract each predecessor, including revisions
        // in this same delta, so a correction can reduce the total.
        let mut statement = connection.prepare(
            "SELECT q.watermark,q.payload_json,q.payload_sha256,q.archive_id,q.through_revision,q.through_sha256,
                    p.payload_json,p.payload_sha256,p.archive_id,p.through_revision,p.through_sha256
             FROM quota_usage_entries q LEFT JOIN quota_usage_entries p ON p.rowid=(
                 SELECT rowid FROM quota_usage_entries
                 WHERE request_id=q.request_id AND usage_revision<q.usage_revision
                 ORDER BY usage_revision DESC LIMIT 1)
             WHERE q.watermark>?1 AND q.watermark<=?2 ORDER BY q.watermark",
        )?;
        let mut rows = statement.query(params![
            to_sql_u64(prior.watermark)?,
            to_sql_u64(watermark)?
        ])?;
        let mut tokens = i128::from(prior.total.0);
        let mut requests = prior.total.1;
        let mut seen = prior.watermark;
        let mut reader = reader::Reader::default();
        while let Some(row) = rows.next()? {
            let entry = reader.row(&connection, row, 1)?;
            seen += 1;
            ensure!(
                entry.watermark == seen && row.get::<_, i64>(0)? == to_sql_u64(seen)?,
                "quota watermark mismatch"
            );
            if entry.share_id != prior.share
                || !entry.user_email.eq_ignore_ascii_case(&prior.user)
                || entry.attribution.source_ref != prior.cycle.source_ref
                || entry.attribution.source_epoch != prior.cycle.source_epoch
                || entry.attribution.bucket_id != prior.cycle.bucket_id
                || !prior.cycle.contains(entry.attribution.started_at_ms)
            {
                continue;
            }
            if row.get_ref(6)? == rusqlite::types::ValueRef::Null {
                requests = requests
                    .checked_add(u64::from(entry.count_request))
                    .context("quota_request_overflow")?;
            } else {
                let old = reader.row(&connection, row, 6)?;
                ensure!(
                    old.request_id == entry.request_id
                        && old.latest_revision() < entry.usage_revision
                        && old.watermark < entry.watermark
                        && old.share_id == entry.share_id
                        && old.user_email.eq_ignore_ascii_case(&entry.user_email)
                        && old.attribution == entry.attribution
                        && old.parent_request_id == entry.parent_request_id
                        && old.count_request == entry.count_request,
                    "quota revision mismatch"
                );
                tokens -= i128::from(old.tokens);
            }
            tokens += i128::from(entry.tokens);
        }
        ensure!(seen == watermark, "incomplete quota delta");
        Ok((u64::try_from(tokens)?, requests))
    }

    fn visit_entries(
        &self,
        cycle: &crate::domain::sharing::quota_cycle::AccountQuotaCycle,
        watermark: u64,
        user_scope: Option<(&str, &str)>,
        visit: &mut dyn FnMut(&QuotaUsageEntry) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        #[cfg(test)]
        self.visit_calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let result = (|| -> anyhow::Result<_> {
            let connection = open_database(&database_path(&self.config_dir), true)?;
            let scope_filter = if user_scope.is_some() {
                "AND q.share_id=?4 AND q.user_email=?5"
            } else {
                ""
            };
            let order = if user_scope.is_none() {
                "ORDER BY q.share_id,q.user_email,q.request_id"
            } else {
                ""
            };
            let sql = format!("SELECT q.payload_json,q.payload_sha256,q.archive_id,q.through_revision,q.through_sha256 FROM quota_usage_entries q
                 WHERE q.source_ref=?1 AND q.source_epoch=?2 AND q.bucket_id=?3 {scope_filter}
                 AND q.started_at_ms>=?6 AND (?7 IS NULL OR q.started_at_ms<?7) AND q.watermark<=?8
                 AND NOT EXISTS(SELECT 1 FROM quota_usage_entries newer WHERE newer.request_id=q.request_id AND newer.usage_revision>q.usage_revision AND newer.watermark<=?8) {order}");
            let mut statement = connection.prepare(&sql)?;
            let mut rows = statement.query(params![
                cycle.source_ref,
                to_sql_u64(cycle.source_epoch)?,
                cycle.bucket_id,
                user_scope.map(|(share, _)| share),
                user_scope.map(|(_, user)| user.to_ascii_lowercase()),
                cycle.starts_at_ms,
                cycle.ends_at_ms,
                to_sql_u64(watermark)?
            ])?;
            let mut reader = reader::Reader::default();
            while let Some(row) = rows.next()? {
                let entry = reader.row(&connection, row, 0)?;
                visit(&entry).map_err(anyhow::Error::msg)?;
            }
            Ok(())
        })();
        result.map_err(|error| {
            tracing::error!(%error,"query exact quota history failed");
            match error.to_string().as_str() {
                "quota_token_overflow" => "quota_token_overflow",
                "quota_request_overflow" => "quota_request_overflow",
                _ => "quota_usage_history_unavailable",
            }
        })
    }
}

pub(super) fn validate_usage_log(
    reader: &mut Reader,
    connection: &Connection,
    log: &UsageLog,
    modern: bool,
) -> anyhow::Result<()> {
    let mut ledger = QuotaUsageLedger::default();
    if let Some(entry) = reader.latest(connection, &log.request_id, modern)? {
        ledger.insert_persisted(entry).map_err(anyhow::Error::msg)?;
    }
    ledger.validate_log(log).map_err(anyhow::Error::msg)
}

pub(super) fn reconcile_usage(connection: &mut Connection) -> anyhow::Result<()> {
    let indexed = recovery::current(connection)?.is_some();
    history::recover_usage_batches(
        connection,
        "quota_reconciliation",
        if indexed {
            recovery::MISSING
        } else {
            "SELECT u.rowid FROM usage_records u WHERE u.request_id>?1
         AND json_extract(u.payload_json,'$.quotaAttribution') IS NOT NULL
         AND coalesce(json_extract(u.payload_json,'$.recordKind'),'user_inference')!='health_probe'
         AND NOT EXISTS(SELECT 1 FROM quota_usage_entries q WHERE q.request_id=u.request_id AND coalesce(q.through_revision,q.usage_revision)>=u.usage_revision)
         ORDER BY u.request_id LIMIT ?2"
        },
        |tx, log| upsert_log(tx, &log),
    )
}

pub(super) fn recover_pending(connection: &mut Connection) -> anyhow::Result<()> {
    let transaction = connection.transaction()?;
    let mut ledger = metadata(&transaction)?;
    let changed = {
        let source = if recovery::current(&transaction)?.is_some() {
            "meta m CROSS JOIN quota_usage_entries q ON q.request_id=m.value WHERE m.key GLOB 'restart:quota:*' AND"
        } else {
            "quota_usage_entries q WHERE"
        };
        let mut statement=transaction.prepare(&format!(
            "SELECT q.payload_json,q.payload_sha256 FROM {source} q.archive_id IS NULL AND json_extract(q.payload_json,'$.pending')=1 AND NOT EXISTS(SELECT 1 FROM quota_usage_entries newer WHERE newer.request_id=q.request_id AND newer.usage_revision>q.usage_revision)"))?;
        let mut rows = statement.query([])?;
        let mut changed = false;
        while let Some(row) = rows.next()? {
            let payload = row.get_ref(0)?.as_str()?;
            ensure!(
                sha256_hex(payload.as_bytes()) == row.get_ref(1)?.as_str()?,
                "quota usage payload digest mismatch"
            );
            let entry: QuotaUsageEntry = serde_json::from_str(payload)?;
            changed |= ledger
                .recovery_required
                .insert(entry.request_id, entry.attribution)
                .is_none();
        }
        changed
    };
    if changed {
        save_metadata(&transaction, &ledger)?;
        bump_repository_generation(&transaction)?;
    }
    transaction.commit()?;
    Ok(())
}

pub(super) fn load_runtime(
    config_dir: &Path,
    connection: &Connection,
) -> anyhow::Result<QuotaUsageLedger> {
    let mut ledger = metadata(connection)?;
    ledger.storage = storage(connection)?;
    ensure!(
        ledger.storage.archived <= ledger.watermark,
        "invalid quota archive count"
    );
    ledger.history = Some(std::sync::Arc::new(SqliteQuotaHistory::new(config_dir)));
    Ok(ledger)
}

// The backup reader must not migrate a staged database. Before v14 all
// records were hot and every Usage revision had its own quota watermark.
fn walk(
    c: &Connection,
    mut accept: impl FnMut(QuotaUsageEntry) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let modern = c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? >= 14;
    let ledger = metadata(c)?;
    // Archive pages are chronological. A random request-id walk would
    // decompress the same block up to 256 times. Walk the scope/time index
    // instead, keeping all revisions of a request together. Independently
    // count unique IDs below to detect a request split across scopes/times.
    let cold = modern
        && c.query_row(
            "SELECT EXISTS(SELECT 1 FROM quota_archive_blocks)",
            [],
            |r| r.get::<_, bool>(0),
        )?;
    let order = if cold {
        "source_ref,source_epoch,bucket_id,share_id,user_email,started_at_ms,request_id,usage_revision"
    } else {
        "request_id,usage_revision"
    };
    let mut statement=c.prepare(&format!("SELECT {},request_id,usage_revision,watermark,source_ref,source_epoch,bucket_id,share_id,user_email,started_at_ms FROM quota_usage_entries ORDER BY {order}",reader::columns(modern)))?;
    let mut rows = statement.query([])?;
    let mut previous: Option<QuotaUsageEntry> = None;
    let mut cold_pending = false;
    let mut count = 0_u64;
    let mut stats = Storage::default();
    let mut reader = reader::Reader::default();
    while let Some(row) = rows.next()? {
        let entry = reader.row(c, row, 0)?;
        ensure!(
            entry.request_id == row.get_ref(5)?.as_str()?
                && entry.usage_revision == row.get::<_, u64>(6)?
                && entry.watermark == row.get::<_, u64>(7)?
                && entry.attribution.source_ref == row.get_ref(8)?.as_str()?
                && entry.attribution.source_epoch == row.get::<_, u64>(9)?
                && entry.attribution.bucket_id == row.get_ref(10)?.as_str()?
                && entry.share_id == row.get_ref(11)?.as_str()?
                && entry.user_email == row.get_ref(12)?.as_str()?
                && entry.attribution.started_at_ms == row.get::<_, i64>(13)?,
            "quota normalized columns disagree with immutable payload"
        );
        ensure!(
            entry.watermark > 0
                && entry.watermark <= ledger.watermark
                && entry.attribution.source_epoch > 0
                && entry.attribution.started_at_ms >= 0
                && !entry.attribution.source_ref.is_empty()
                && !entry.attribution.bucket_id.is_empty(),
            "quota_usage_integrity_error"
        );
        if let Some(prior) = previous
            .as_ref()
            .filter(|p| p.request_id == entry.request_id)
        {
            ensure!(
                prior.latest_revision() < entry.usage_revision
                    && prior.watermark < entry.watermark
                    && prior.attribution == entry.attribution
                    && prior.parent_request_id == entry.parent_request_id
                    && prior.count_request == entry.count_request
                    && prior.share_id == entry.share_id
                    && prior.user_email.eq_ignore_ascii_case(&entry.user_email),
                "quota_revision_conflict"
            );
        } else {
            ensure!(!cold_pending, "unsettled quota archive");
            stats.requests += 1;
        }
        let archived = row.get::<_, Option<i64>>(2)?.is_some();
        cold_pending = archived && entry.pending;
        if archived {
            stats.archived += 1;
        } else {
            stats.hot_bytes += row.get_ref(0)?.as_str()?.len() as u64;
        }
        if let Some(prev) = previous.replace(entry) {
            accept(prev)?;
        }
        count += 1;
        if count.is_multiple_of(256) {
            crate::infra::startup::advance("quota_validation", 256);
        }
    }
    ensure!(!cold_pending, "unsettled quota archive");
    if let Some(prev) = previous {
        accept(prev)?;
    }
    if cold {
        let unique: u64 = c.query_row(
            "SELECT count(*) FROM (SELECT request_id FROM quota_usage_entries GROUP BY request_id)",
            [],
            |r| r.get(0),
        )?;
        ensure!(unique == stats.requests, "quota_attribution_changed");
    }
    // The unique watermark index plus the count and bounds covers [1, w].
    ensure!(count == ledger.watermark, "quota_usage_missing_revisions");
    if modern {
        let (bytes,invalid):(u64,bool)=c.query_row("SELECT coalesce(sum(length(data)),0),
            coalesce(max(members!=(SELECT count(*) FROM quota_usage_entries WHERE archive_id=b.id)),0)
            FROM quota_archive_blocks b",[],|r|Ok((r.get(0)?,r.get(1)?)))?;
        stats.archived_bytes = bytes;
        ensure!(
            !invalid && storage(c)? == stats,
            "quota storage accounting mismatch"
        );
    }
    Ok(())
}

pub(super) fn validate(connection: &Connection) -> anyhow::Result<()> {
    walk(connection, |_| Ok(()))
}

pub(super) fn load(connection: &Connection) -> anyhow::Result<QuotaUsageLedger> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version == 1 {
        return Ok(QuotaUsageLedger::default());
    }
    let mut ledger = metadata(connection)?;
    walk(connection, |entry| {
        ledger.insert_persisted(entry).map_err(anyhow::Error::msg)
    })?;
    ledger.validate().map_err(anyhow::Error::msg)?;
    ledger.measure_uncompressed().map_err(anyhow::Error::msg)?;
    Ok(ledger)
}

// The original bytes and revision are immutable. Advancing the separately
// verified high-water mark also works for a late update to a cold record.
fn advance_revision(
    tx: &Transaction<'_>,
    entry: &QuotaUsageEntry,
    digest: &str,
) -> anyhow::Result<()> {
    if let Some(revision) = entry.through_revision {
        ensure!(tx.execute("UPDATE quota_usage_entries SET through_revision=?1,through_sha256=?2
            WHERE watermark=?3 AND payload_sha256=?4 AND coalesce(through_revision,usage_revision)<=?1",
            params![revision,reader::progress_digest(digest,revision),entry.watermark,digest])?==1,"quota usage revision rollback");
    }
    Ok(())
}

fn insert(transaction: &Transaction<'_>, entry: &QuotaUsageEntry) -> anyhow::Result<()> {
    let mut immutable = entry.clone();
    immutable.through_revision = None;
    let payload = serde_json::to_string(&immutable)?;
    // A revision is immutable, including its watermark. Never silently replace
    // a conflicting row during restore/compaction.
    let existing: Option<(String,Option<u64>,Option<String>)> = transaction.query_row(
        "SELECT payload_sha256,through_revision,through_sha256 FROM quota_usage_entries WHERE request_id=?1 AND usage_revision=?2",
        params![entry.request_id, to_sql_u64(entry.usage_revision)?], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional()?;
    let digest = sha256_hex(payload.as_bytes());
    if let Some((existing, through, progress)) = existing {
        ensure!(
            existing == digest,
            "quota usage immutable revision conflict"
        );
        ensure!(
            through.map(|v| reader::progress_digest(&digest, v)) == progress,
            "quota revision alias mismatch"
        );
        ensure!(
            through <= entry.through_revision,
            "quota usage revision rollback"
        );
        if through == entry.through_revision {
            return Ok(());
        }
        return advance_revision(transaction, entry, &digest);
    }
    let first: bool = transaction.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM quota_usage_entries WHERE request_id=?)",
        [&entry.request_id],
        |r| r.get(0),
    )?;
    transaction.execute(
        "INSERT INTO quota_usage_entries(request_id,usage_revision,watermark,source_ref,source_epoch,bucket_id,
         share_id,user_email,started_at_ms,payload_json,payload_sha256) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![entry.request_id, to_sql_u64(entry.usage_revision)?, to_sql_u64(entry.watermark)?,
            entry.attribution.source_ref, to_sql_u64(entry.attribution.source_epoch)?, entry.attribution.bucket_id,
            entry.share_id, entry.user_email, entry.attribution.started_at_ms, payload, digest])?;
    ensure!(
        transaction.execute(
            "UPDATE quota_storage SET requests=requests+?1,hot_bytes=hot_bytes+?2 WHERE id=1",
            params![first, payload.len()]
        )? == 1,
        "quota storage missing"
    );
    recovery::track(transaction, "quota", &entry.request_id, entry.pending)?;
    advance_revision(transaction, entry, &digest)
}

pub(super) fn upsert_log(transaction: &Transaction<'_>, log: &UsageLog) -> anyhow::Result<()> {
    let mut ledger = metadata(transaction)?;
    let previous = latest(transaction, &log.request_id, true)?;
    let old = previous.as_ref().map(QuotaUsageEntry::latest_revision);
    if let Some(entry) = previous {
        ledger.insert_persisted(entry).map_err(anyhow::Error::msg)?;
    }
    let appended = ledger.record(log).map_err(anyhow::Error::msg)?;
    if let Some(entry) = ledger
        .entries
        .values()
        .flat_map(|r| r.values())
        .find_map(|versions| versions.last())
    {
        if appended {
            insert(transaction, entry)?;
            save_metadata(transaction, &ledger)?;
        } else if old.is_some_and(|rev| entry.latest_revision() > rev) {
            let digest: String = transaction.query_row(
                "SELECT payload_sha256 FROM quota_usage_entries WHERE watermark=?",
                [entry.watermark],
                |r| r.get(0),
            )?;
            advance_revision(transaction, entry, &digest)?;
        }
    }
    recovery::track(transaction, "missing", &log.request_id, false)
}

pub(super) fn merge(
    transaction: &Transaction<'_>,
    ledger: &QuotaUsageLedger,
) -> anyhow::Result<()> {
    ledger.validate().map_err(anyhow::Error::msg)?;
    let stored = metadata(transaction)?;
    ensure!(
        stored.watermark <= ledger.watermark,
        "refusing quota usage watermark rollback"
    );
    for records in ledger.entries.values() {
        for versions in records.values() {
            for entry in versions {
                insert(transaction, entry)?;
            }
        }
    }
    save_metadata(transaction, ledger)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{
        providers::model::{AppKind, ProviderType},
        usage::{
            quota_ledger::QuotaAttribution,
            store::{TokenUsage, UsageModelMetadata},
        },
    };

    pub(super) fn log() -> UsageLog {
        let mut log = UsageLog::new(
            AppKind::Codex,
            "p".into(),
            "P".into(),
            ProviderType::CodexOAuth,
            200,
            0,
            UsageModelMetadata::default(),
            TokenUsage {
                total_tokens: Some(10),
                ..Default::default()
            },
        );
        log.request_id = "exact-request".into();
        log.share_id = Some("share".into());
        log.user_email = Some("u@example.com".into());
        log.started_at_ms = 4_123;
        log.created_at_ms = 4_123;
        log.completed_at_ms = 4_124;
        log.quota_attribution = Some(QuotaAttribution {
            source_ref: "opaque".into(),
            source_epoch: 1,
            bucket_id: "weekly".into(),
            started_at_ms: 4_123,
        });
        log
    }

    #[test]
    fn reconciliation_rolls_back_the_bad_page_then_resumes_in_request_order() -> anyhow::Result<()>
    {
        let mut connection = Connection::open_in_memory()?;
        initialize_schema(&connection)?;
        let mut ledger = QuotaUsageLedger::default();
        ledger.begin_collection("opaque", 0);
        let tx = connection.transaction()?;
        merge(&tx, &ledger)?;
        let mut item = log();
        // Reverse insertion order so that rowid order would be incorrect.
        for index in (1..=258).rev() {
            item.request_id = format!("id-{index:03}");
            upsert_usage_row(&tx, &item)?;
        }
        tx.execute(
            "UPDATE usage_records SET payload_sha256='bad' WHERE request_id='id-258'",
            [],
        )?;
        tx.commit()?;
        let error = reconcile_usage(&mut connection).unwrap_err();
        assert!(error.to_string().contains("payload digest mismatch"));
        assert_eq!(load(&connection)?.watermark, 256);
        item.request_id = "id-258".into();
        let tx = connection.transaction()?;
        upsert_usage_row(&tx, &item)?;
        tx.commit()?;
        reconcile_usage(&mut connection)?;
        reconcile_usage(&mut connection)?;
        assert_eq!(load(&connection)?.watermark, 258);
        let correct: u64 = connection.query_row(
            "SELECT count(*) FROM quota_usage_entries WHERE request_id=printf('id-%03d',watermark)",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(correct, 258);
        Ok(())
    }

    #[test]
    fn exact_revisions_survive_detail_replacement_and_rollback() {
        let mut connection = Connection::open_in_memory().unwrap();
        initialize_schema(&connection).unwrap();
        let mut usage = UsageStore::default();
        usage.quota_ledger.begin_collection("opaque", 0);
        let transaction = connection.transaction().unwrap();
        merge(&transaction, &usage.quota_ledger).unwrap();
        transaction.commit().unwrap();
        let mut log = log();
        for tokens in [10, 20] {
            log.total_tokens = Some(tokens);
            let transaction = connection.transaction().unwrap();
            upsert_usage_row(&transaction, &log).unwrap();
            upsert_log(&transaction, &log).unwrap();
            transaction.commit().unwrap();
            usage.push(log.clone());
            log.usage_revision += 1;
        }
        let before = load(&connection).unwrap();
        assert_eq!(before.watermark, 2);
        assert_eq!(
            serde_json::to_value(&before).unwrap(),
            serde_json::to_value(&usage.quota_ledger).unwrap()
        );
        usage.logs.clear();
        replace_usage_records_in_connection(&connection, &usage).unwrap();
        assert_eq!(load_usage_logs(&connection).unwrap().len(), 0);
        assert_eq!(load(&connection).unwrap().watermark, 2);
        {
            let transaction = connection.transaction().unwrap();
            log.total_tokens = Some(99);
            upsert_usage_row(&transaction, &log).unwrap();
            upsert_log(&transaction, &log).unwrap();
            // Simulate a crash before COMMIT: both detail and exact revision roll back.
        }
        assert_eq!(load(&connection).unwrap().watermark, 2);
        assert!(load_usage_logs(&connection).unwrap().is_empty());
    }

    #[test]
    fn request_identity_cannot_move_and_corrupt_revisions_are_rejected() {
        let mut connection = Connection::open_in_memory().unwrap();
        initialize_schema(&connection).unwrap();
        let mut log = log();
        let transaction = connection.transaction().unwrap();
        upsert_log(&transaction, &log).unwrap();
        transaction.commit().unwrap();
        log.usage_revision += 1;
        log.quota_attribution.as_mut().unwrap().source_ref = "other".into();
        let transaction = connection.transaction().unwrap();
        assert!(upsert_log(&transaction, &log).is_err());
        drop(transaction);
        connection
            .execute("DELETE FROM quota_usage_entries", [])
            .unwrap();
        assert!(load(&connection).is_err());
    }

    #[test]
    fn quota_metadata_and_normalized_columns_detect_tampering() {
        for sql in [
            "UPDATE meta SET value=json_set(value,'$.watermark',0) WHERE key='quota_usage_metadata_v1'",
            "DELETE FROM meta WHERE key='quota_usage_metadata_sha256_v1'",
            "UPDATE quota_usage_entries SET started_at_ms=started_at_ms+1",
            "UPDATE quota_usage_entries SET source_epoch=2",
        ] {
            let mut connection = Connection::open_in_memory().unwrap();
            initialize_schema(&connection).unwrap();
            let transaction = connection.transaction().unwrap();
            upsert_log(&transaction, &log()).unwrap(); transaction.commit().unwrap();
            assert!(load(&connection).is_ok());
            connection.execute_batch(sql).unwrap();
            assert!(load(&connection).is_err(), "tampering not detected: {sql}");
        }
    }

    #[test]
    fn quota_missing_middle_revision_is_not_hidden_by_maximum_watermark() {
        let mut connection = Connection::open_in_memory().unwrap();
        initialize_schema(&connection).unwrap();
        let mut log = log();
        for tokens in [10, 20, 30] {
            log.total_tokens = Some(tokens);
            let transaction = connection.transaction().unwrap();
            upsert_log(&transaction, &log).unwrap();
            transaction.commit().unwrap();
            log.usage_revision += 1;
        }
        assert_eq!(load(&connection).unwrap().watermark, 3);
        connection
            .execute("DELETE FROM quota_usage_entries WHERE watermark=2", [])
            .unwrap();
        assert!(load(&connection).is_err());
    }
}

#[cfg(test)]
mod archive_tests;
