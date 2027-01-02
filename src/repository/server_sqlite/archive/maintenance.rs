use super::*;
use crate::domain::usage::store::{UsageOutcome, UsageState};
use crate::infra::resources;

const DAY: i64 = 24 * HOUR;
const MIN_AGE: i64 = 5 * 60 * 1000;
const MIB: u64 = 1024 * 1024;

#[derive(Debug, Default)]
pub(crate) struct Cursor {
    after: Option<(i64, String)>,
    through: Option<(i64, String)>,
}

#[derive(Debug, Default)]
pub(crate) struct Report {
    pub archived: usize,
    pub compressed_bytes: usize,
    pub original_bytes: usize,
    pub reclaimed_pages: u64,
    pub more: bool,
}

struct Policy {
    days: i64,
    rows: usize,
    bytes: u64,
}

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|n: &usize| *n > 0)
        .map_or(default, |n| n.min(default))
}

impl Policy {
    fn current(available: u64) -> Self {
        let ram = resources::current().memory_mib;
        let rows = ram.saturating_mul(48).clamp(4096, 131072);
        let mib = (ram / 8)
            .clamp(12, 256)
            .min((available / (32 * MIB)).max(4) as usize);
        let days = std::env::var("TOKENSWITCH_HISTORY_HOT_DAYS")
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|n| (1..=32).contains(n))
            .unwrap_or(7);
        Self {
            days,
            rows: setting("TOKENSWITCH_HISTORY_HOT_ROWS", rows),
            bytes: setting("TOKENSWITCH_HISTORY_HOT_MB", mib) as u64 * MIB,
        }
    }

    // Covering partial index. Visit at most the hot limit plus one key once
    // per sweep. Pinned requests count against the target but are never forced.
    fn boundary(&self, c: &Connection, now: i64) -> anyhow::Result<Option<(i64, String)>> {
        let cutoff = now.saturating_sub(self.days * DAY);
        let mut q = c.prepare(
            "SELECT created_at_ms,request_id,length(CAST(payload_json AS BLOB))
            FROM usage_records INDEXED BY usage_hot_created WHERE archive_id IS NULL
            ORDER BY created_at_ms DESC,request_id DESC LIMIT ?",
        )?;
        let mut rows = q.query([self.rows + 1])?;
        let mut total = 0u64;
        let mut count = 0;
        while let Some(r) = rows.next()? {
            let created: i64 = r.get(0)?;
            count += 1;
            total = total.saturating_add(r.get(2)?);
            if created < cutoff || count > self.rows || total > self.bytes {
                return Ok(Some((created, r.get(1)?)));
            }
        }
        Ok(None)
    }
}

pub(in crate::repository::server_sqlite) fn eligible(log: &UsageLog, now: i64) -> bool {
    // Do not freeze an open or ambiguous stream, unfinished media task,
    // or a revision whose receipt could still race its uploader.
    let floor = now.saturating_sub(MIN_AGE).max(0) as u128;
    if log.created_at_ms.max(log.completed_at_ms) > floor
        || log.usage_state == UsageState::Pending
        || log.outcome == UsageOutcome::Pending
        || (log.is_streaming || log.stream_status.is_some())
            && !matches!(
                log.stream_status.as_deref(),
                Some(
                    "completed"
                        | "failed"
                        | "interrupted"
                        | "upstream_error"
                        | "provider_failed"
                        | "client_cancelled"
                        | "memory_capacity"
                        | "cancelled"
                        | "timeout"
                )
            )
        || (log.media_task_id.is_some() || log.media_status.is_some())
            && !matches!(
                log.media_status.as_deref(),
                Some("completed" | "failed" | "cancelled")
            )
    {
        return false;
    }
    if log.data_source.as_deref() == Some("router_share")
        && log.is_user_inference()
        && !log.is_health_check
    {
        return log.share_id.is_some()
            && log.router_export_sequence > 0
            && log.router_synced_usage_revision == Some(log.usage_revision)
            && log
                .router_last_synced_at_ms
                .is_some_and(|at| at > 0 && at <= floor)
            && log.router_next_sync_attempt_at_ms.is_none()
            && log.router_last_sync_error.is_none();
    }
    true
}

pub(in crate::repository::server_sqlite) fn unpinned(
    c: &Connection,
    id: &str,
) -> anyhow::Result<bool> {
    Ok(c.prepare_cached("SELECT NOT EXISTS(SELECT 1 FROM market_settlement_requests WHERE request_id=?1 AND final_state!='final')
         AND NOT EXISTS(SELECT 1 FROM value_async_tasks WHERE request_id=?1 AND status='pending')
         AND NOT EXISTS(SELECT 1 FROM value_quota_attempts WHERE request_id=?1
           AND (metering_status IN ('pending','unavailable') OR evidence_due_ms IS NOT NULL))")?
       .query_row([id], |r|r.get(0))?)
}

struct Candidate {
    id: String,
    digest: String,
    view: String,
}

// Prepare compression outside the writer transaction. The write rechecks the
// exact payload digest and every mutable settlement pin before publishing.
fn page(
    c: &mut Connection,
    cursor: &mut Cursor,
    now: i64,
    policy: &Policy,
) -> anyhow::Result<Report> {
    if cursor.through.is_none() {
        cursor.after = None;
        cursor.through = policy.boundary(c, now)?;
    }
    let Some(through) = cursor.through.as_ref() else {
        return Ok(Report::default());
    };
    let mut data = Vec::new();
    let mut candidates = Vec::new();
    let mut hours = Hours::new();
    let mut after = cursor.after.clone().unwrap_or((-1, String::new()));
    let mut more = false;
    {
        let mut q=c.prepare(
            "SELECT created_at_ms,request_id,payload_json,payload_sha256,usage_revision,provider_id,share_id
               FROM usage_records INDEXED BY usage_hot_created WHERE archive_id IS NULL
                AND (created_at_ms,request_id)>(?1,?2) AND (created_at_ms,request_id)<=(?3,?4)
                AND created_at_ms<=?5 ORDER BY created_at_ms,request_id LIMIT 65")?;
        let mut rows = q.query(params![
            after.0,
            after.1,
            through.0,
            through.1,
            now.saturating_sub(MIN_AGE)
        ])?;
        let mut seen = 0;
        while let Some(r) = rows.next()? {
            let raw = r.get_ref(2)?.as_str()?;
            if seen >= MAX_ROWS
                || (raw.len() + MEMBER_HEADER <= MAX_BYTES
                    && data.len() + raw.len() + MEMBER_HEADER > MAX_BYTES)
            {
                more = true;
                break;
            }
            after = (r.get(0)?, r.get(1)?);
            seen += 1;
            if raw.len() + MEMBER_HEADER > MAX_BYTES {
                continue;
            }
            let digest: String = r.get(3)?;
            let log = history::decode(raw, &digest)?;
            ensure!(
                log.request_id == after.1
                    && log.created_at_ms == after.0 as u128
                    && log.usage_revision == r.get::<_, u64>(4)?
                    && Some(&log.provider_id) == r.get::<_, Option<String>>(5)?.as_ref()
                    && log.share_id == r.get::<_, Option<String>>(6)?,
                "Usage archive identity mismatch"
            );
            if !eligible(&log, now) || !unpinned(c, &after.1)? {
                continue;
            }
            let view = projection(raw)?;
            if view.len() + 128 >= raw.len() {
                continue;
            }
            data.write_all(&(raw.len() as u32).to_le_bytes())?;
            data.extend_from_slice(&view_digest(&log.request_id, &view));
            let (tokens, requests) = log.share_quota_contribution();
            data.extend_from_slice(&tokens.to_le_bytes());
            data.push(u8::try_from(requests)?);
            data.extend_from_slice(raw.as_bytes());
            observe(&mut hours, &log)?;
            candidates.push(Candidate {
                id: log.request_id,
                digest,
                view,
            });
        }
    }
    let mut report = Report {
        more,
        ..Default::default()
    };
    if !candidates.is_empty() {
        let compressed = zstd::bulk::compress(&data, 1)?;
        let estimated = compressed.len()
            + candidates.iter().map(|s| s.view.len() + 32).sum::<usize>()
            + hours.len() * 96;
        if estimated < data.len() - candidates.len() * MEMBER_HEADER {
            ensure!(
                zstd::bulk::decompress(&compressed, data.len())? == data,
                "Usage compression roundtrip failed"
            );
            let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute("INSERT INTO usage_archive_blocks(data,raw_bytes,members,raw_sha256) VALUES (?,?,?,?)",
                params![compressed,data.len(),candidates.len(),sha256_hex(&data)])?;
            let id = tx.last_insert_rowid();
            {
                // Shrinking one cell in place leaves almost-empty leaves. Move
                // the entire verified batch before inserting the compact cells
                // with their original rowids. No reader sees an intermediate
                // deletion and any error rolls the entire transaction back.
                let mut take=tx.prepare(
                    "DELETE FROM usage_records WHERE request_id=?1 AND payload_sha256=?2
                      AND archive_id IS NULL RETURNING rowid,created_at_ms,share_id,provider_id,usage_revision,share_block")?;
                let mut keys = Vec::with_capacity(candidates.len());
                for item in &candidates {
                    ensure!(
                        unpinned(&tx, &item.id)?,
                        "Usage archive candidate concurrently pinned"
                    );
                    let key = take
                        .query_row(params![item.id, item.digest], |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, i64>(1)?,
                                r.get::<_, Option<String>>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, i64>(4)?,
                                r.get::<_, Option<String>>(5).unwrap_or_default(),
                            ))
                        })
                        .context("Usage archive candidate concurrently revised")?;
                    keys.push(key);
                }
                let mut compact=tx.prepare("INSERT INTO usage_records(
                    rowid,request_id,created_at_ms,share_id,provider_id,usage_revision,payload_json,payload_sha256,archive_id,share_block)
                    VALUES(?,?,?,?,?,?,?,?,?,?)")?;
                for ((rowid, created, share, provider, revision, block), item) in
                    keys.into_iter().zip(&candidates)
                {
                    ensure!(
                        compact.execute(params![
                            rowid,
                            item.id,
                            created,
                            share,
                            provider,
                            revision,
                            item.view,
                            item.digest,
                            id,
                            block
                        ])? == 1,
                        "Usage archive projection not installed"
                    );
                }
                let mut insert =
                    tx.prepare("INSERT INTO usage_archive_hourly VALUES(?,?,?,?,?,?,?,?)")?;
                for ((provider, app, hour), total) in hours {
                    insert.execute(params![
                        id,
                        provider,
                        app,
                        hour,
                        total.requests,
                        total.successes,
                        total.latency.to_string(),
                        total.last
                    ])?;
                }
            }
            bump_repository_generation(&tx)?;
            tx.commit()?;
            report.archived = candidates.len();
            report.original_bytes = data.len() - candidates.len() * MEMBER_HEADER;
            report.compressed_bytes = compressed.len();
        }
    }
    if more {
        cursor.after = Some(after)
    } else {
        *cursor = Cursor::default()
    }
    Ok(report)
}

// Return only completely free pages to the filesystem. Old files without a
// pointer map reuse freed pages on writes, without an online full rewrite.
fn reclaim(c: &Connection) -> anyhow::Result<u64> {
    if c.query_row("PRAGMA auto_vacuum", [], |r| r.get::<_, u32>(0))? != 2 {
        return Ok(0);
    }
    let before: u64 = c.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
    if before < 64 {
        return Ok(0);
    }
    // SQLite yields one row per reclaimed page. Step all the way to DONE.
    let mut statement = c.prepare("PRAGMA incremental_vacuum(32)")?;
    let mut steps = statement.query([])?;
    while steps.next()?.is_some() {}
    let after: u64 = c.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
    Ok(before.saturating_sub(after))
}

pub(crate) fn maintain(dir: &Path, cursor: &mut Cursor) -> anyhow::Result<Report> {
    if !is_committed(dir)? || resources::constrained() {
        return Ok(Report::default());
    }
    let available = fs2::available_space(dir)?;
    if available < 16 * MIB {
        return Ok(Report::default());
    }
    assert_committed(dir)?;
    let path = database_path(dir);
    let mut c = open_unpooled(&path, false)?;
    c.busy_timeout(Duration::from_millis(25))?;
    let mut report = page(&mut c, cursor, now_ms(), &Policy::current(available))?;
    if !resources::constrained() {
        report.reclaimed_pages = reclaim(&c)?;
    }
    if report.archived > 0 || report.reclaimed_pages > 0 {
        if let Err(error) = wal::checkpoint_after_share(&c, dir) {
            tracing::debug!(%error, "Usage archive checkpoint deferred");
        }
    }
    Ok(report)
}

#[cfg(test)]
pub(crate) fn archive_for_test(dir: &Path) -> usize {
    let mut db = open_unpooled(&database_path(dir), false).unwrap();
    let policy = Policy {
        days: 7,
        rows: MAX_ROWS,
        bytes: MAX_BYTES as u64,
    };
    page(&mut db, &mut Cursor::default(), now_ms(), &policy)
        .unwrap()
        .archived
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
