//! Admission-only controls. Neither a released slot nor an output marker is usage.
use super::*;
use crate::domain::usage::value_pricing::ValueQuotaBusy;

const TEN_MINUTES: i64 = 600_000;

fn output_prefix(key: &str) -> String {
    format!("value_unmetered:{}:", sha256_hex(key.as_bytes()))
}

// The deadline index covers only pending rows. Keep sparse, short-lived references
// in the existing meta key space so a long stream still counts after the sweep.
// Recheck the actual deadline on every read: late receipts clear it atomically.
pub(super) fn record_output(
    tx: &Transaction<'_>,
    key: &str,
    request: &str,
    attempt: &str,
) -> anyhow::Result<()> {
    let due: Option<i64> = tx.query_row(
        "SELECT evidence_due_ms FROM value_quota_attempts WHERE request_id=?1 AND attempt_id=?2 AND quota_enforced=1 AND evidence_due_ms IS NOT NULL",
        params![request,attempt], |r|r.get(0)).optional()?;
    if let Some(due) = due {
        let prefix = output_prefix(key);
        let cutoff = now_ms() - TEN_MINUTES + EVIDENCE_GRACE_MS;
        tx.execute(
            "DELETE FROM meta WHERE key>=?1 AND key<?2",
            params![prefix, format!("{prefix}{cutoff:019}:~")],
        )?;
        if due > cutoff {
            let id = serde_json::to_string(&(request, attempt))?;
            tx.execute(
                "INSERT OR IGNORE INTO meta(key,value) VALUES(?1,?2)",
                params![format!("{prefix}{due:019}:{id}"), id],
            )?;
        }
    }
    Ok(())
}

pub(super) fn unmetered_until(
    tx: &Transaction<'_>,
    key: &str,
    limit: u32,
    now: i64,
) -> anyhow::Result<Option<i64>> {
    // Include pre-upgrade waiting rows directly from their retained local logs.
    // UNION deduplicates a log and its marker. The Nth newest end, not the
    // oldest, determines when an overfull window actually falls below N.
    let mut q=tx.prepare(
        "SELECT a.request_id,a.evidence_due_ms FROM meta m CROSS JOIN value_quota_attempts a
         WHERE m.key GLOB ?1 AND a.request_id=json_extract(m.value,'$[0]') AND a.attempt_id=json_extract(m.value,'$[1]')
         AND a.scope=?2 AND a.evidence_due_ms>?3
         UNION
         SELECT a.request_id,a.evidence_due_ms FROM value_quota_attempts a INDEXED BY value_quota_scope_evidence_due_idx
         JOIN usage_records u ON u.request_id=a.request_id
         WHERE a.scope=?2 AND a.metering_status='pending' AND a.evidence_due_ms>?3 AND a.quota_enforced=1
         AND a.attempt_id=CAST(max(1,coalesce(json_extract(u.payload_json,'$.attemptCount'),1)) AS TEXT)
         AND json_extract(u.payload_json,'$.isStreaming')=1 AND json_extract(u.payload_json,'$.valueStreamedTextBytes')>0
         AND (json_extract(u.payload_json,'$.streamStatus') IS NOT 'upstream_error' OR json_extract(u.payload_json,'$.firstTokenMs') IS NOT NULL)
         ORDER BY 2 DESC LIMIT ?4")?;
    let n = i64::from(limit);
    let deadlines = q.query_map(
        params![
            format!("{}*", output_prefix(key)),
            key,
            now - TEN_MINUTES + EVIDENCE_GRACE_MS,
            10 * n
        ],
        |row| row.get::<_, i64>(1),
    )?;
    let mut until = None;
    for (i, due) in deadlines.enumerate() {
        let due = due?;
        let count = i64::try_from(i)? + 1;
        let end = if count == 3 * n {
            due
        } else if count == 10 * n {
            due.saturating_add(TEN_MINUTES - EVIDENCE_GRACE_MS)
        } else {
            continue;
        };
        if end > now {
            until = Some(end.max(until.unwrap_or(0)));
        }
    }
    Ok(until)
}

/// Estimate only the text hold. Keep the original input and ceiling for the
/// receipt, and price per-call resources separately at the full frozen rate.
pub(super) fn text(
    tx: &Transaction<'_>,
    a: &Admission<'_>,
    key: &str,
    model: &ExecutionModelPrice,
    available: i128,
) -> anyhow::Result<i128> {
    let now = now_ms();
    let mut q = tx.prepare_cached(
        "SELECT usage_picos FROM value_quota_attempts INDEXED BY value_quota_scope_time_idx
         WHERE scope=?1 AND started_at_ms BETWEEN ?2 AND ?3 AND effective_model=?4
         AND metering_status='observed' AND usage_picos!='0' AND quota_enforced=1
         ORDER BY started_at_ms DESC,request_id DESC,attempt_id DESC LIMIT 10",
    )?;
    let mut rows = q.query(params![key, now - DAY_MS, now, a.effective_model])?;
    let (mut count, mut peak) = (0, 0);
    while let Some(row) = rows.next()? {
        let amount = unsigned_decimal(row.get_ref(0)?.as_str()?)?;
        count += 1;
        peak = peak.max(amount);
    }
    let price = |tokens: &ValueTokens| {
        model
            .price_or_highest_tier(a.effective_tier, tokens)
            .ok()
            .map(|p| p.usage_picos)
    };
    let mut tokens = a.estimate.tokens();
    let ceiling = price(&tokens).unwrap_or(available);
    tokens.output = tokens.output.min(4000);
    let fresh = price(&tokens).unwrap_or(ceiling);
    let estimate = if count < 3 {
        fresh
    } else {
        let cached = ValueTokens {
            cache_read: tokens.fresh_input,
            output: 4000,
            ..Default::default()
        };
        // No cache rate: fall back to the same fresh-input estimate as a new buyer.
        price(&cached).unwrap_or(fresh).max(peak)
    };
    Ok(estimate.min(ceiling))
}

pub(super) fn retry_seconds(deadline: i64, now: i64) -> u64 {
    (deadline.saturating_sub(now).max(0) as u64)
        .div_ceil(1000)
        .clamp(2, 60)
}

/// The period, trial contract and shared trial allowance can each block
/// admission. All must have a positive amount available before retrying.
#[derive(Default)]
pub(super) struct Budget {
    free: Option<i128>,
    held: Option<(i128, Option<i64>)>,
}
impl Budget {
    pub(super) fn include(
        &mut self,
        left: i128,
        pending: i128,
        mut holds: Vec<(i64, i128)>,
    ) -> anyhow::Result<()> {
        let mut free = left - pending;
        self.free = Some(self.free.unwrap_or(i128::MAX).min(free));
        if free > 0 {
            return Ok(());
        }
        holds.sort_unstable();
        let mut until = None;
        for (due, risk) in holds {
            free = free
                .checked_add(risk)
                .context("value quota arithmetic overflow")?;
            if free > 0 {
                until = Some(due);
                break;
            }
        }
        self.held = Some(match self.held {
            None => (left, until),
            Some((other, deadline)) => {
                (left.min(other), until.zip(deadline).map(|(a, b)| a.max(b)))
            }
        });
        Ok(())
    }
    pub(super) fn available(self, now: i64) -> anyhow::Result<i128> {
        if let Some((left, until)) = self.held {
            let seconds = until.map_or(10, |due| retry_seconds(due, now));
            return Err(ValueQuotaRejection::busy(ValueQuotaBusy::Reserved(left, seconds)).into());
        }
        self.free.context("missing value quota limit")
    }
}

// Keep the pending set outermost even when a cycle has millions of receipts.
pub(super) const ACCOUNT_IN_FLIGHT: &str =
    "SELECT count(*) FROM value_quota_attempts a INDEXED BY value_quota_status_time_idx
     CROSS JOIN quota_metering_facts f USING(request_id,attempt_id)
     WHERE a.metering_status='pending' AND a.evidence_due_ms IS NULL
       AND f.scope=?1 AND f.account_key=?4 AND f.account_started_at_ms>=?2
       AND (?3 IS NULL OR f.account_started_at_ms<?3)";

pub(super) fn in_flight(db: &Connection, key: &str, window: &Window) -> anyhow::Result<i64> {
    let from = window.metered_start_ms();
    Ok(if let Some(account) = window.account_key()? {
        db.prepare_cached(ACCOUNT_IN_FLIGHT)?
            .query_row(params![key, from, window.ends_at_ms, account], |r| r.get(0))?
    } else {
        db.prepare_cached(
            "SELECT count(*) FROM value_quota_attempts INDEXED BY value_quota_status_time_idx
            WHERE scope=?1 AND metering_status='pending' AND evidence_due_ms IS NULL
            AND started_at_ms>=?2 AND (?3 IS NULL OR started_at_ms<?3)",
        )?
        .query_row(params![key, from, window.ends_at_ms], |r| r.get(0))?
    })
}

pub(super) fn available_in_tx(
    tx: &Transaction<'_>,
    a: &Admission<'_>,
    key: &str,
    left: i128,
    pending: i128,
    trial: Option<&MarketTrialBudget>,
) -> anyhow::Result<i128> {
    let mut budget = Budget::default();
    if let Some(trial) = trial {
        trial_available_in_tx(tx, a.scope, trial, &mut budget)?;
    }
    let now = now_ms();
    if let Some(limit) = a.parallel_limit {
        let in_flight = in_flight(tx, key, a.window)?;
        if let Some(until) = unmetered_until(tx, key, limit, now)? {
            return Err(
                ValueQuotaRejection::busy(ValueQuotaBusy::Unmetered(retry_seconds(until, now)))
                    .into(),
            );
        }
        if in_flight >= i64::from(limit) {
            return Err(ValueQuotaRejection::busy(ValueQuotaBusy::Running(in_flight)).into());
        }
    }
    let mut holds = Vec::new();
    if pending >= left {
        let clock = evidence::attempt_clock(a.window);
        let mut q=tx.prepare(&format!(
            "SELECT a.evidence_due_ms,a.pending_risk_picos FROM value_quota_attempts a INDEXED BY value_quota_scope_evidence_due_idx
             LEFT JOIN quota_metering_facts f USING(request_id,attempt_id)
             WHERE a.scope=?1 AND a.metering_status='pending' AND a.evidence_due_ms IS NOT NULL
             AND {clock}>=?2 AND (?3 IS NULL OR {clock}<?3) AND (?4 IS NULL OR f.account_key=?4)"))?;
        let mut rows = q.query(params![
            key,
            a.window.metered_start_ms(),
            a.window.ends_at_ms,
            a.window.account_key()?
        ])?;
        while let Some(row) = rows.next()? {
            holds.push((row.get(0)?, unsigned_decimal(row.get_ref(1)?.as_str()?)?));
        }
    }
    budget.include(left, pending, holds)?;
    budget.available(now)
}
