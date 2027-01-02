//! A pending delta lives between the Usage and Share commits. The latest
//! revision replaces the target, never the amount already applied. The
//! acknowledgement is conditional and atomic with the Share snapshot.
use super::*;
use crate::domain::usage::store::ShareCounterChange;
use rusqlite::OptionalExtension;

pub(crate) use crate::domain::usage::store::ShareCounterReceipt as Receipt;

fn key(id: &str) -> String {
    format!("share_counter:pending:{}", sha256_hex(id.as_bytes()))
}

fn encode(receipt: &Receipt) -> anyhow::Result<String> {
    let payload = serde_json::to_string(receipt)?;
    Ok(format!("{}:{payload}", sha256_hex(payload.as_bytes())))
}

fn decode(k: &str, value: &str) -> anyhow::Result<Receipt> {
    let (digest, payload) = value.split_once(':').context("invalid counter receipt")?;
    ensure!(
        digest == sha256_hex(payload.as_bytes()),
        "counter receipt digest mismatch"
    );
    let receipt: Receipt = serde_json::from_str(payload)?;
    ensure!(
        key(&receipt.change.request_id) == k,
        "counter receipt identity mismatch"
    );
    Ok(receipt)
}

pub(super) fn enqueue(
    tx: &Transaction<'_>,
    change: &ShareCounterChange,
    share_created_at_ms: u128,
) -> anyhow::Result<Receipt> {
    let k = key(&change.request_id);
    let mut receipt = Receipt {
        change: change.clone(),
        share_created_at_ms,
    };
    if let Some(previous) = get(tx, &change.request_id)? {
        ensure!(
            previous.share_created_at_ms == share_created_at_ms
                && previous.change.same_record(change)
                && previous.change.revision < change.revision
                && Some(previous.change.after) == change.before,
            "counter receipt conflict"
        );
        receipt.change.before = previous.change.before;
    }
    tx.execute(
        "INSERT INTO meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![k, encode(&receipt)?],
    )?;
    Ok(receipt)
}

pub(super) fn get(conn: &Connection, id: &str) -> anyhow::Result<Option<Receipt>> {
    let k = key(id);
    let raw: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key=?1", [&k], |r| r.get(0))
        .optional()?;
    raw.map(|s| decode(&k, &s)).transpose()
}

pub(crate) fn outstanding(dir: &Path, id: &str) -> anyhow::Result<Option<Receipt>> {
    ensure!(is_committed(dir)?, "no SQLite counter journal");
    get(&*open_database(&database_path(dir), true)?, id)
}

pub(crate) fn pending(dir: &Path) -> anyhow::Result<Vec<Receipt>> {
    if !is_committed(dir)? {
        return Ok(Vec::new());
    }
    let conn = open_database(&database_path(dir), true)?;
    let mut stmt = conn.prepare("SELECT key,value FROM meta WHERE key GLOB 'share_counter:pending:*' ORDER BY key LIMIT 257")?;
    let mut rows = stmt.query([])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        result.push(decode(
            row.get_ref(0)?.as_str()?,
            row.get_ref(1)?.as_str()?,
        )?);
    }
    Ok(result)
}

pub(super) fn acknowledge(tx: &Transaction<'_>, receipt: &Receipt) -> anyhow::Result<()> {
    ensure!(
        tx.execute(
            "DELETE FROM meta WHERE key=?1 AND value=?2",
            params![key(&receipt.change.request_id), encode(receipt)?],
        )? == 1,
        "stale Share counter receipt"
    );
    Ok(())
}

// Retain the minimal conflict evidence across restart. No request body,
// upstream credential, or raw provider error belongs in this journal.
pub(crate) fn remember_issue(dir: &Path, key: &str, payload: &str) -> anyhow::Result<()> {
    if is_committed(dir)? {
        let conn = open_database(&database_path(dir), false)?;
        conn.execute("INSERT INTO meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
          params![format!("quota_issue:{key}"),format!("{}:{payload}",sha256_hex(payload.as_bytes()))])?;
    }
    Ok(())
}

pub(crate) fn stored_issues(dir: &Path) -> anyhow::Result<Vec<(String, String)>> {
    if !is_committed(dir)? {
        return Ok(vec![]);
    }
    let conn = open_database(&database_path(dir), true)?;
    let mut q =
        conn.prepare("SELECT value,key FROM meta WHERE key GLOB 'quota_issue:*' LIMIT 257")?;
    let mut rows = q.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let (hash, data) = row
            .get_ref(0)?
            .as_str()?
            .split_once(':')
            .context("bad usage issue format")?;
        ensure!(
            sha256_hex(data.as_bytes()) == hash,
            "usage issue digest mismatch"
        );
        let key = row
            .get_ref(1)?
            .as_str()?
            .strip_prefix("quota_issue:")
            .context("bad issue key")?;
        out.push((key.to_owned(), data.to_owned()));
    }
    Ok(out)
}

pub(crate) fn forget_issue(dir: &Path, key: &str) -> anyhow::Result<()> {
    open_database(&database_path(dir), false)?.execute(
        "DELETE FROM meta WHERE key=?1",
        [format!("quota_issue:{key}")],
    )?;
    Ok(())
}

/// The saved record as it stands, without judging it.
pub(crate) fn saved_request(dir: &Path, id: &str) -> anyhow::Result<Option<UsageLog>> {
    ensure!(is_committed(dir)?, "accounting authority unavailable");
    archive::request(&*open_database(&database_path(dir), true)?, id)
}

pub(crate) fn verify_terminal(
    dir: &Path,
    id: &str,
    require_value: bool,
) -> anyhow::Result<UsageLog> {
    verified_record(dir, id, require_value, false)
}

pub(crate) fn verify_historical(
    dir: &Path,
    log: &UsageLog,
    require_value: bool,
) -> anyhow::Result<()> {
    let saved = verified_record(dir, &log.request_id, require_value, true)?;
    ensure!(
        saved.usage_revision == log.usage_revision
            && log.quota_attribution.is_some()
            && saved.quota_attribution == log.quota_attribution
            && saved.metering_digest()? == log.metering_digest()?
            && saved.router_synced_usage_revision == Some(log.usage_revision),
        "counter history changed"
    );
    Ok(())
}

fn verified_record(
    dir: &Path,
    id: &str,
    require_value: bool,
    interrupted: bool,
) -> anyhow::Result<UsageLog> {
    ensure!(is_committed(dir)?, "accounting authority unavailable");
    let conn = open_database(&database_path(dir), true)?;
    let tx = conn.unchecked_transaction()?;
    let log = verified_tokens_in(dir, &tx, id, interrupted)?;
    verify_metering(&tx, &log, require_value, interrupted)?;
    Ok(log)
}

pub(super) fn verified_tokens_in(
    dir: &Path,
    tx: &Transaction<'_>,
    id: &str,
    interrupted: bool,
) -> anyhow::Result<UsageLog> {
    use crate::domain::usage::store::UsageState;
    let log = archive::request(tx, id)?.context("usage evidence missing")?;
    ensure!(
        log.request_id == id
            && log.completed_at_ms > 0
            && ((!interrupted
                && log.content_estimate()
                && log.quota_tokens() > 0
                && log.share_counter_tokens == Some(log.quota_tokens()))
                || ((log.usage_state == UsageState::Observed
                    || (interrupted
                        && log.usage_state == UsageState::Interrupted
                        && log.quota_tokens() > 0))
                    && !log.usage_estimated)),
        "no observed terminal usage"
    );
    let ledger = quota::load_runtime(dir, tx)?;
    ensure!(
        ledger.integrity_error.is_none() && !ledger.recovery_required.contains_key(id),
        "unresolved quota entry"
    );
    if log.quota_attribution.is_some() {
        let entry = quota::latest(tx, id, true)?.context("quota evidence missing")?;
        let mut view = ledger.metadata();
        view.insert_persisted(entry.clone())
            .map_err(anyhow::Error::msg)?;
        view.validate_log(&log).map_err(anyhow::Error::msg)?;
        ensure!(
            entry.watermark <= ledger.watermark
                && entry.request_id == id
                && entry.parent_request_id == log.parent_request_id
                && entry.count_request == log.is_user_inference()
                && log.share_id.as_ref() == Some(&entry.share_id)
                && log
                    .user_email
                    .as_ref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&entry.user_email))
                && log.quota_attribution.as_ref() == Some(&entry.attribution)
                && entry.latest_revision() == log.usage_revision
                && entry.tokens == log.quota_tokens()
                && !entry.pending,
            "inconsistent exact evidence"
        );
    }
    ensure!(get(tx, id)?.is_none(), "Share counters pending");
    Ok(log)
}

/// Verify the same attempt as the terminal Usage log. Older attempts must also
/// have settled and must belong to the same scope. Never create or price facts
/// during recovery.
pub(super) fn verify_metering(
    tx: &Transaction<'_>,
    log: &UsageLog,
    require_value: bool,
    historical: bool,
) -> anyhow::Result<()> {
    let mut query = tx.prepare(
        "SELECT f.attempt_id,f.scope,f.usage_revision,f.quota_tokens,f.fact_json,f.fact_sha256,
                a.scope,a.metering_status,a.pending_risk_picos,
                EXISTS(SELECT 1 FROM meta WHERE key IN
                  ('value_quota_blocked:'||f.scope,'value_quota_blocked:'||f.scope||':'||a.window_id)), f.request_count
         FROM quota_metering_facts f LEFT JOIN value_quota_attempts a USING(request_id,attempt_id)
         WHERE f.request_id=?1"
    )?;
    let count: i64 = tx.query_row(
        "SELECT count(*) FROM value_quota_attempts WHERE request_id=?1",
        [&log.request_id],
        |r| r.get(0),
    )?;
    let mut rows = query.query([&log.request_id])?;
    let current = log.attempt_count.max(1).to_string();
    let mut terminal = false;
    let mut attempts = 0;
    let mut tokens = 0u64;
    let mut requests = 0u64;
    let mut scope_key = None;
    while let Some(row) = rows.next()? {
        let attempt = row.get_ref(0)?.as_str()?;
        let raw = row.get_ref(1)?.as_str()?;
        let scope: value_quota::Scope = serde_json::from_str(raw)?;
        ensure!(
            scope.key()? == raw
                && scope_key.get_or_insert_with(|| raw.to_owned()) == raw
                && log.share_id.as_ref() == Some(&scope.share_id)
                && log
                    .user_email
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&scope.email))
                && (!historical || scope.entitlement_id.is_none()),
            "metering owner mismatch"
        );
        let data = row.get_ref(4)?.as_str()?;
        ensure!(
            row.get_ref(5)?.as_str()? == sha256_hex(data.as_bytes()),
            "metering digest mismatch"
        );
        let fact: Value = serde_json::from_str(data)?;
        ensure!(
            fact["attribution"] == serde_json::to_value(&log.quota_attribution)?,
            "metering attribution mismatch"
        );
        let billed = row.get::<_, Option<String>>(6)?;
        if let Some(key) = &billed {
            ensure!(
                key == raw
                    && row.get_ref(7)?.as_str()? == "observed"
                    && row.get_ref(8)?.as_str()? == "0"
                    && !row.get::<_, bool>(9)?,
                "USD evidence pending"
            );
            attempts += 1;
        }
        tokens = tokens
            .checked_add(row.get::<_, u64>(3)?)
            .context("token overflow")?;
        requests = requests
            .checked_add(row.get::<_, u64>(10)?)
            .context("request count overflow")?;
        if attempt == current {
            ensure!(
                row.get::<_, u64>(2)? == log.usage_revision
                    && row.get::<_, u64>(3)? == log.generation_tokens()
                    && (!require_value || billed.is_some()),
                "inconsistent terminal metering"
            );
            terminal = true;
        }
    }
    ensure!(
        attempts == count
            && ((terminal
                && tokens == log.quota_tokens()
                && requests == u64::from(log.is_user_inference()))
                || !require_value && scope_key.is_none()),
        "terminal metering missing"
    );
    Ok(())
}
