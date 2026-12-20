//! Small lookup indexes committed with the original Usage row. No request,
//! generated output, API key or additional monetary ledger is stored here.
use super::*;
use rusqlite::OptionalExtension;

pub(crate) const TTL_MS: u128 = 24 * 60 * 60 * 1000;
pub(crate) const RECEIPT_GRACE_MS: u128 = 5 * 60 * 1000;
fn key(id: &str) -> String {
    format!("openai:response:{}", sha256_hex(id.as_bytes()))
}
fn active(id: &str) -> String {
    format!("openai:pending:{}", sha256_hex(id.as_bytes()))
}

pub(super) fn index(tx: &Transaction<'_>, log: &UsageLog) -> anyhow::Result<()> {
    if log.openai_background.is_none() {
        return Ok(());
    }
    let id = log
        .media_task_id
        .as_deref()
        .context("OpenAI response lacks task id")?;
    let request = &log.request_id;
    let expires = to_sql_u128(log.created_at_ms.saturating_add(TTL_MS))?;
    let row = serde_json::json!({"request":request,"expires":expires}).to_string();
    let inserted = tx.execute(
        "INSERT INTO meta(key,value) VALUES(?1,?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE meta.value=excluded.value",
        params![key(id), row],
    )?;
    ensure!(
        inserted == 1,
        "OpenAI response is already bound to another request"
    );
    if matches!(log.media_status.as_deref(), Some("pending" | "in_progress")) {
        value_quota::attach_openai_task(
            tx,
            log,
            id,
            expires.saturating_add(RECEIPT_GRACE_MS as i64),
        )?;
        tx.execute(
            "INSERT INTO meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO NOTHING",
            params![active(id), request],
        )?;
    } else {
        tx.execute("DELETE FROM meta WHERE key=?1", [active(id)])?;
    }
    Ok(())
}
pub(crate) fn lookup(dir: &Path, id: &str, now: i64) -> anyhow::Result<Option<String>> {
    let conn = open_database(&database_path(dir), true)?;
    Ok(conn
        .query_row(
            "SELECT json_extract(value,'$.request') FROM meta
         WHERE key=?1 AND json_extract(value,'$.expires')>?2",
            params![key(id), now],
            |r| r.get(0),
        )
        .optional()?)
}

pub(crate) fn pending(dir: &Path, now: i64) -> anyhow::Result<Vec<String>> {
    if !is_committed(dir)? {
        return Ok(vec![]);
    }
    let conn = open_database(&database_path(dir), false)?;
    conn.execute("DELETE FROM meta WHERE key GLOB 'openai:response:*' AND json_extract(value,'$.expires')<=?1",[now.saturating_sub(RECEIPT_GRACE_MS as i64)])?;
    conn.execute("DELETE FROM meta WHERE key GLOB 'openai:pending:*' AND NOT EXISTS (SELECT 1 FROM usage_records WHERE request_id=meta.value)",[])?;
    // A persistent cursor prevents a long-running first batch from starving
    // later responses, including after process restarts.
    let cursor: String = conn.query_row(
        "SELECT COALESCE((SELECT value FROM meta WHERE key='openai:cursor'),'')",
        [],
        |r| r.get(0),
    )?;
    let mut q = conn.prepare(
        "SELECT key,value FROM meta WHERE key GLOB 'openai:pending:*'
         ORDER BY key<=?1,key LIMIT 256",
    )?;
    let rows = q
        .query_map([&cursor], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if let Some((last, _)) = rows.last().filter(|(last, _)| last != &cursor) {
        conn.execute(
            "INSERT INTO meta(key,value) VALUES('openai:cursor',?1)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [last],
        )?;
    }
    Ok(rows.into_iter().map(|(_, request)| request).collect())
}
