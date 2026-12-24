//! Blocks of daily quota sold on the Router: which models they may not use,
//! and one final figure per finished UTC day for the seller's settlement.
use super::*;

/// The Router settles without a statement long before this.
const KEEP_DAYS: i64 = 14;
const CURSOR: &str = "daily_statement:";
const OWNER_PRICED: &str = "owner_priced_models:";

/// Where one contract's statements stand. It outlives the grant, so the last
/// day of an ended contract is still reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Cursor {
    metered_from_ms: i64,
    /// The oldest day the Router has not accepted.
    next: i64,
    /// Set once the grant is gone: nothing can be used after that day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last: Option<i64>,
}

/// A contract that is running now.
pub(crate) struct Running {
    pub scope: Scope,
    pub metered_from_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Statement {
    pub scope: Scope,
    pub day: i64,
    pub used_picos: String,
    pub usage_watermark: u64,
    pub unpriced_requests: u64,
}

fn cursors(conn: &Connection, router: &Scope) -> anyhow::Result<Vec<(Scope, Cursor)>> {
    let mut query =
        conn.prepare("SELECT key,value FROM meta WHERE key>=?1 AND key<?2 ORDER BY key")?;
    let rows = query
        .query_map([CURSOR, "daily_statement;"], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut found = Vec::new();
    for (key, value) in rows {
        let scope: Scope = serde_json::from_str(&key[CURSOR.len()..])?;
        if scope.router_url == router.router_url && scope.installation_id == router.installation_id
        {
            found.push((scope, serde_json::from_str(&value)?));
        }
    }
    Ok(found)
}

fn write(tx: &Transaction<'_>, scope: &Scope, cursor: &Cursor) -> anyhow::Result<()> {
    let key = format!("{CURSOR}{}", scope.key()?);
    if cursor.last.is_some_and(|last| cursor.next > last) {
        tx.execute("DELETE FROM meta WHERE key=?1", [key])?;
    } else {
        tx.execute(
            "INSERT INTO meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, serde_json::to_string(cursor)?],
        )?;
    }
    Ok(())
}

/// Notes which contracts run and which have ended.
pub(crate) fn track(
    dir: &Path,
    router: &Scope,
    running: &[Running],
    now: i64,
) -> anyhow::Result<()> {
    let today = now.div_euclid(DAY_MS);
    let mut conn = open_database(&database_path(dir), false)?;
    let known = cursors(&conn, router)?;
    let mut changes = Vec::new();
    for item in running {
        match known.iter().find(|(scope, _)| *scope == item.scope) {
            Some((_, cursor)) if cursor.last.is_none() => {}
            Some((scope, cursor)) => changes.push((
                scope,
                Cursor {
                    last: None,
                    ..cursor.clone()
                },
            )),
            None => changes.push((
                &item.scope,
                Cursor {
                    metered_from_ms: item.metered_from_ms,
                    next: item
                        .metered_from_ms
                        .div_euclid(DAY_MS)
                        .max(today - KEEP_DAYS),
                    last: None,
                },
            )),
        }
    }
    for (scope, cursor) in &known {
        if cursor.last.is_none() && !running.iter().any(|item| item.scope == *scope) {
            changes.push((
                scope,
                Cursor {
                    last: Some(today),
                    ..cursor.clone()
                },
            ));
        }
    }
    if changes.is_empty() {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for (scope, cursor) in changes {
        write(&tx, scope, &cursor)?;
    }
    tx.commit()?;
    Ok(())
}

fn window(cursor: &Cursor, day: i64) -> Window {
    let (from, to) = (day * DAY_MS, (day + 1) * DAY_MS);
    Window {
        account: None,
        id: format!("Day:{from}:{to}"),
        starts_at_ms: from,
        ends_at_ms: Some(to),
        metered_from_ms: cursor.metered_from_ms,
    }
}

/// Finished days the Router has not accepted, oldest first per contract. A day
/// with a request still in flight, or whose local history was lost, holds back
/// the days after it: the Router falls back on what it last saw.
pub(crate) fn due(
    dir: &Path,
    router: &Scope,
    now: i64,
    limit: usize,
) -> anyhow::Result<Vec<Statement>> {
    let today = now.div_euclid(DAY_MS);
    let mut conn = open_database(&database_path(dir), true)?;
    let tx = conn.transaction()?;
    let mut statements = Vec::new();
    for (scope, cursor) in cursors(&tx, router)? {
        let until = cursor.last.map_or(today, |last| today.min(last + 1));
        for day in cursor.next.max(today - KEEP_DAYS)..until {
            if statements.len() >= limit {
                return Ok(statements);
            }
            let window = window(&cursor, day);
            let figures = if restore_fence_blocks(dir, &scope, &window)? {
                None
            } else {
                status_in_tx(&tx, &scope, &window)
                    .map_err(|error| tracing::warn!(%error, day, "a day of quota cannot be stated"))
                    .ok()
                    .filter(|status| {
                        !matches!(status.metering_status.as_str(), "pending" | "blocked")
                    })
            };
            let Some(status) = figures else { break };
            statements.push(Statement {
                unpriced_requests: unpriced_summary_in(&tx, &scope, &window)?.requests,
                scope: scope.clone(),
                day,
                used_picos: status.used_picos,
                usage_watermark: status.usage_watermark,
            });
        }
    }
    Ok(statements)
}

/// The Router took these days, or will never take them.
pub(crate) fn settled(dir: &Path, router: &Scope, days: &[(Scope, i64)]) -> anyhow::Result<()> {
    if days.is_empty() {
        return Ok(());
    }
    let mut conn = open_database(&database_path(dir), false)?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for (scope, mut cursor) in cursors(&tx, router)? {
        let reached = days
            .iter()
            .filter(|(settled, day)| *settled == scope && *day >= cursor.next)
            .map(|(_, day)| day + 1)
            .max();
        if let Some(next) = reached {
            cursor.next = next;
            write(&tx, &scope, &cursor)?;
        }
    }
    tx.commit()?;
    Ok(())
}

fn owner_priced_key(scope: &Scope) -> String {
    format!(
        "{OWNER_PRICED}{}:{}",
        scope.router_url, scope.installation_id
    )
}

/// Models only this Server's owner has priced, as told by the Router.
pub(crate) fn remember_owner_priced(
    dir: &Path,
    scope: &Scope,
    models: &[String],
) -> anyhow::Result<()> {
    let value = serde_json::to_string(models)?;
    let conn = open_database(&database_path(dir), false)?;
    // Repeated on every heartbeat, so an unchanged list writes nothing.
    conn.execute(
        "INSERT INTO meta(key,value) VALUES(?1,?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE value<>excluded.value",
        params![owner_priced_key(scope), value],
    )?;
    Ok(())
}

/// Daily quota is sold in platform prices. A price the seller set would let
/// them decide how fast a buyer's quota burns.
pub(crate) fn refuse_owner_priced(
    dir: &Path,
    scope: &Scope,
    revision: &str,
    model: &str,
    tier: &str,
) -> anyhow::Result<()> {
    let conn = open_database(&database_path(dir), true)?;
    let models: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key=?1 AND value<>'[]'",
            [owner_priced_key(scope)],
            |r| r.get(0),
        )
        .optional()?;
    let Some(models) = models else { return Ok(()) };
    let models: Vec<String> = serde_json::from_str(&models)?;
    let snapshot = cached_snapshot(&conn, &scope.router_url, &scope.installation_id, revision)?;
    if snapshot
        .model_key(model)
        .is_some_and(|key| models.iter().any(|priced| priced == key))
    {
        return Err(crate::domain::usage::value_pricing::PriceRejection {
            reason_code: "owner_priced",
            model: crate::domain::usage::value_pricing::diagnostic_identity(model),
            tier: crate::domain::usage::value_pricing::diagnostic_identity(tier),
            resource_dimensions: Vec::new(),
            active_pricing_revision: Some(revision.into()),
            pending_pricing_revision: None,
            effective_from_ms: None,
        }
        .into());
    }
    Ok(())
}
