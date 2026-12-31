//! Small, independently committed pages. A bad price, a protected repair or
//! a late transition must not prevent subsequent attempts from being visited.
use super::*;

const TARIFF_PREFIX: &str = "value_frozen_tariff:";
const MIN_INLINE_BYTES: usize = 200;
const STATUSES: [&str; 2] = ["observed", "conservative"];

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TariffRef {
    tariff_sha256: String,
}

/// The hot path keeps its original string and performs no additional query.
/// Verify both the object and its binding to this attempt before using a ref.
pub(in crate::repository::server_sqlite) fn resolve_frozen_tariff(
    conn: &Connection,
    request: &str,
    attempt: &str,
    raw: String,
) -> anyhow::Result<String> {
    if !raw
        .trim_start()
        .strip_prefix('{')
        .is_some_and(|s| s.trim_start().starts_with("\"tariffSha256\""))
    {
        return Ok(raw);
    }
    let TariffRef {
        tariff_sha256: hash,
    } = serde_json::from_str(&raw).context("VALUE_QUOTA_FROZEN_TARIFF_REFERENCE_CORRUPT")?;
    ensure!(
        hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
        "VALUE_QUOTA_FROZEN_TARIFF_REFERENCE_CORRUPT"
    );
    let original: String = conn
        .prepare_cached("SELECT value FROM meta WHERE key=?1")?
        .query_row([format!("{TARIFF_PREFIX}{hash}")], |r| r.get(0))
        .optional()?
        .context("VALUE_QUOTA_FROZEN_TARIFF_MISSING")?;
    ensure!(
        sha256_hex(original.as_bytes()) == hash && matches_attempt(conn, request, attempt, &hash)?,
        "VALUE_QUOTA_FROZEN_TARIFF_CORRUPT"
    );
    Ok(original)
}

fn matches_attempt(
    conn: &Connection,
    request: &str,
    attempt: &str,
    hash: &str,
) -> anyhow::Result<bool> {
    Ok(read_attempt_meta(conn, request, attempt)?
        .and_then(|m| m.frozen_tariff_sha256)
        .is_none_or(|expected| expected == hash))
}

fn share_one(
    tx: &Transaction<'_>,
    rowid: i64,
    request: &str,
    attempt: &str,
) -> anyhow::Result<bool> {
    let raw: String = tx
        .prepare_cached("SELECT frozen_tariff_json FROM value_quota_attempts WHERE rowid=?1")?
        .query_row([rowid], |r| r.get(0))?;
    let hash = sha256_hex(raw.as_bytes());
    if (serde_json::from_str::<ExecutionModelPrice>(&raw).is_err()
        && unpriced_marker(&raw).is_none())
        || !matches_attempt(tx, request, attempt, &hash).unwrap_or(false)
    {
        tracing::warn!(
            rowid,
            "invalid frozen tariff or attempt metadata retained unchanged"
        );
        return Ok(false);
    }
    let key = format!("{TARIFF_PREFIX}{hash}");
    let inserted = tx
        .prepare_cached("INSERT INTO meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO NOTHING")?
        .execute(params![key, raw])?;
    if inserted == 0
        && !tx
            .prepare_cached("SELECT value=?2 FROM meta WHERE key=?1")?
            .query_row(params![key, raw], |r| r.get::<_, bool>(0))?
    {
        tracing::warn!(rowid, "conflicting shared tariff retained unchanged");
        return Ok(false);
    }
    // An in-place shrink can leave one tiny record per 4 KiB leaf. Append
    // short cells together with an UPDATE. The composite PK and all FKs stay
    // unchanged. Moving forward also preserves snapshot GC's rowid fence.
    tx.prepare_cached(
        "UPDATE value_quota_attempts SET frozen_tariff_json=?2,
        rowid=(SELECT max(rowid)+1 FROM value_quota_attempts) WHERE rowid=?1",
    )?
    .execute(params![
        rowid,
        serde_json::to_string(&TariffRef {
            tariff_sha256: hash
        })?
    ])?;
    Ok(true)
}

#[derive(Clone, Copy)]
pub(in crate::repository::server_sqlite::value_quota) enum Work {
    Tariffs,
    Revisions { now: i64 },
}

impl Work {
    fn name(self) -> &'static str {
        match self {
            Self::Tariffs => "tariffs",
            Self::Revisions { .. } => "revisions",
        }
    }

    pub(in crate::repository::server_sqlite::value_quota) fn page(
        self,
        tx: &Transaction<'_>,
        status: &str,
        cutoff: i64,
        budget: usize,
    ) -> anyhow::Result<(usize, bool)> {
        let start = Instant::now();
        let key = format!("value_{}_cursor:{status}", self.name());
        let cursor = read_cursor(tx, &key)?;
        // Filter *after* the bounded index walk. In particular do not scan
        // every deferred repair or every existing reference under the lock.
        let sql = match self {
            Self::Tariffs => "SELECT a.rowid,octet_length(a.frozen_tariff_json)+coalesce(octet_length(m.value),0),
                a.started_at_ms,a.request_id,a.attempt_id,
                a.evidence_due_ms IS NULL AND a.pending_risk_picos='0' AND octet_length(a.frozen_tariff_json)>?7,NULL
                FROM value_quota_attempts a LEFT JOIN meta m ON octet_length(a.frozen_tariff_json)>?7
                AND m.key='value_attempt:'||json_array(a.request_id,a.attempt_id)
                WHERE a.metering_status=?1 AND a.started_at_ms<?2
                AND (a.started_at_ms,a.request_id,a.attempt_id)>(?3,?4,?5)
                ORDER BY a.started_at_ms,a.request_id,a.attempt_id LIMIT ?6",
            Self::Revisions { .. } => "SELECT rowid,0,started_at_ms,request_id,attempt_id,
                started_at_ms<?7 OR (evidence_due_ms IS NULL AND pending_risk_picos='0'),scope
                FROM value_quota_attempts WHERE compacted_at_ms IS NULL
                AND metering_status=?1 AND started_at_ms<?2
                AND (started_at_ms,request_id,attempt_id)>(?3,?4,?5)
                ORDER BY started_at_ms,request_id,attempt_id LIMIT ?6",
        };
        let threshold = match self {
            Self::Tariffs => MIN_INLINE_BYTES as i64,
            // usage_repair requires a NULL compaction marker for unresolved evidence.
            Self::Revisions { now } => now.saturating_sub(30 * DAY_MS),
        };
        let page = {
            let mut q = tx.prepare_cached(sql)?;
            let rows = q.query(params![
                status, cutoff, cursor.0, cursor.1, cursor.2, PAGE_ROWS, threshold
            ])?;
            metadata_page(rows, budget, |r| {
                let position: AttemptCursor = (r.get(2)?, r.get(3)?, r.get(4)?);
                Ok((
                    position,
                    r.get::<_, bool>(5)?,
                    r.get::<_, Option<String>>(6)?,
                ))
            })?
        };
        let mut changed = 0;
        let mut unchecked = 0usize;
        let mut next = None;
        for entry in &page.entries {
            let (position, eligible, scope) = &entry.key;
            let (at, request, attempt) = position;
            next = Some(position);
            if *eligible {
                match self {
                    Self::Tariffs => {
                        if entry.bytes > 2 * MAX_META_BYTES {
                            tracing::warn!(
                                rowid = entry.rowid,
                                "oversized frozen tariff or metadata retained unchanged"
                            );
                        } else {
                            changed += usize::from(share_one(tx, entry.rowid, request, attempt)?);
                        }
                    }
                    Self::Revisions { now } => {
                        let scope = scope.as_deref().context("missing quota scope")?;
                        match read_checkpoint(tx, scope, at.div_euclid(DAY_MS) * DAY_MS)
                            .and_then(|checkpoint| checkpoint.count())
                        {
                            Err(error) if error.is::<rusqlite::Error>() => return Err(error),
                            Ok(0) | Err(_) => unchecked += 1,
                            Ok(_) => {
                                tx.prepare_cached("DELETE FROM value_quota_revisions WHERE request_id=?1 AND attempt_id=?2
                                    AND usage_revision<(SELECT usage_revision FROM value_quota_attempts WHERE rowid=?3)")?
                                    .execute(params![request, attempt, entry.rowid])?;
                                changed += tx
                                    .prepare_cached(
                                        "UPDATE value_quota_attempts SET compacted_at_ms=?2 WHERE rowid=?1",
                                    )?
                                    .execute(params![entry.rowid, now])?;
                            }
                        }
                    }
                }
            }
            if start.elapsed() >= Duration::from_millis(12) {
                break;
            }
        }
        if unchecked > 0 {
            tracing::warn!(
                rows = unchecked,
                "invalid or empty quota checkpoints, retaining revisions"
            );
        }
        let more = !page.exhausted || next != page.entries.last().map(|e| &e.key.0);
        if more {
            tx.execute("INSERT INTO meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![key,serde_json::to_string(&next)?])?;
        } else if cursor.0 >= 0 {
            tx.execute("DELETE FROM meta WHERE key=?1", [key])?;
        }
        Ok((changed, more))
    }

    fn run(self, conn: &mut Connection, cutoff: i64) -> anyhow::Result<usize> {
        let budget = crate::infra::resources::history_cache_bytes();
        let mut total = 0;
        for status in STATUSES {
            for pass in 0..3 {
                if pass > 0 {
                    // Let queued admissions take the writer between full pages.
                    std::thread::sleep(Duration::from_millis(2));
                }
                let _lock = WriteLockTimer::start(self.name());
                let tx =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let (changed, more) = self.page(&tx, status, cutoff, budget)?;
                tx.commit()?;
                total += changed;
                if !more {
                    break;
                }
            }
        }
        Ok(total)
    }
}

pub(in crate::repository::server_sqlite::value_quota) fn share_tariffs(
    conn: &mut Connection,
    now: i64,
) -> anyhow::Result<usize> {
    Work::Tariffs.run(conn, now.saturating_sub(2 * DAY_MS))
}

pub(crate) fn compact_terminal_history(dir: &Path, now: i64) -> anyhow::Result<usize> {
    assert_committed(dir)?;
    let mut conn = open_database(&database_path(dir), false)?;
    Work::Revisions { now }.run(&mut conn, now.saturating_sub(quota::hot_days() * DAY_MS))
}
