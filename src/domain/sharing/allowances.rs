//! Replay only the current purchase period. Quota windows reset the base,
//! never a pack. A request admitted before activation cannot consume a pack.
use super::router_contract::{
    ShareAllowance, ShareMarketPhase, ShareTokenPeriod, ShareUserGrant, ShareUserPolicy,
};
use super::shares::Share;
use anyhow::{ensure, Context};

pub fn apply(
    list: &mut Vec<ShareAllowance>,
    pack: &ShareAllowance,
    policy: &ShareUserPolicy,
    now: i64,
) -> Result<(), String> {
    if let Some(existing) = list.iter().find(|p| p.id == pack.id) {
        let mut saved = existing.clone();
        saved.applied_ms = 0;
        if saved != *pack {
            return Err("add-on identity changed".into());
        }
        return Ok(());
    }
    let base = match (&policy.value_quota, policy.token_limit, pack.unit.as_str()) {
        (Some(q), None, "picos") => q.limit_picos().map_err(|e| e.to_string())?,
        (None, Some(n), "tokens") => i128::from(n),
        _ => return Err("invalid add-on unit".into()),
    };
    let amount = pack.amount.parse::<i128>().unwrap_or_default();
    if pack.id.is_empty()
        || pack.id.len() > 64
        || !(1..=9_000_000_000_000_000_000).contains(&amount)
        || pack.used != "0"
        || pack.settled
        || pack.applied_ms != 0
        || pack.base != base.to_string()
        || pack.period != policy.token_period
        || !matches!(
            pack.period,
            ShareTokenPeriod::BillingMonth | ShareTokenPeriod::Day | ShareTokenPeriod::Week
        )
        || pack.period_start_ms <= 0
        || pack.period_start_ms > now
        || pack.end_ms <= now
        || pack.end_ms - pack.period_start_ms > 31 * 86_400_000
        || list.iter().filter(|p| p.end_ms > now).count() >= 20
    {
        return Err("invalid or expired add-on".into());
    }
    if pack.period == ShareTokenPeriod::BillingMonth {
        let w = super::token_period::token_period_window(policy, now)?;
        if w.starts_at_ms != Some(pack.period_start_ms) || w.ends_at_ms != Some(pack.end_ms) {
            return Err("add-on period mismatch".into());
        }
    }
    let mut item = pack.clone();
    item.applied_ms = now;
    list.push(item);
    Ok(())
}

pub(crate) fn window_start(pack: &ShareAllowance, at: i64) -> i64 {
    let day = 86_400_000;
    match pack.period {
        ShareTokenPeriod::Day => at.div_euclid(day) * day,
        ShareTokenPeriod::Week => (at + 3 * day).div_euclid(7 * day) * 7 * day - 3 * day,
        _ => pack.period_start_ms,
    }
}

/// Inputs in admission order, including the preceding part of the first
/// day/week. Late completions and amended receipts are replayed deterministically.
pub(crate) fn allocate(
    packs: &mut [ShareAllowance],
    ordered: impl Iterator<Item = (i64, i128)>,
) -> anyhow::Result<i128> {
    let Some(first) = packs.first() else {
        return Ok(0);
    };
    let base = first.base.parse::<i128>()?;
    let mut remaining = packs
        .iter()
        .map(|p| p.amount.parse::<i128>())
        .collect::<Result<Vec<_>, _>>()?;
    let mut current = None;
    let mut left = 0;
    for (at, amount) in ordered {
        ensure!(amount >= 0, "invalid request amount");
        let window = window_start(first, at);
        if current != Some(window) {
            left = base;
            current = Some(window);
        }
        let mut outstanding = (amount - left).max(0);
        left = (left - amount).max(0);
        for (p, available) in packs.iter().zip(&mut remaining) {
            if outstanding == 0 {
                break;
            }
            if at <= p.applied_ms || at >= p.end_ms {
                continue;
            }
            let debit = outstanding.min(*available);
            *available -= debit;
            outstanding -= debit;
        }
    }
    let mut total = 0i128;
    for (p, available) in packs.iter_mut().zip(remaining) {
        p.used = (p.amount.parse::<i128>()? - available).to_string();
        total = total.checked_add(available).context("allowance overflow")?;
    }
    Ok(total)
}
pub(crate) fn has_tokens(share: &Share, g: &ShareUserGrant, now: i64) -> bool {
    let Some(id) = g.entitlement_id.as_ref() else {
        return false;
    };
    let Some(e) = share
        .market_entitlements
        .get(id)
        .filter(|e| e.active && e.phase == ShareMarketPhase::Paid && !e.usage_uncertain)
    else {
        return false;
    };
    let mut packs = e
        .addons
        .iter()
        .filter(|p| p.unit == "tokens" && p.applied_ms < now && p.end_ms > now)
        .cloned()
        .collect::<Vec<_>>();
    if packs.is_empty() {
        return false;
    }
    let mut rows = share
        .market_requests
        .iter()
        .filter(|(_, r)| &r.entitlement_id == id && r.phase == ShareMarketPhase::Paid)
        .map(|(key, r)| (r.started_at_ms, key, i128::from(r.tokens)))
        .collect::<Vec<_>>();
    rows.sort_unstable();
    allocate(
        &mut packs,
        rows.into_iter().map(|(at, _, amount)| (at, amount)),
    )
    .is_ok_and(|v| v > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pack(start: i64) -> ShareAllowance {
        ShareAllowance {
            base: "100".into(),
            period: ShareTokenPeriod::Day,
            id: start.to_string(),
            amount: "25".into(),
            applied_ms: start,
            period_start_ms: 0,
            end_ms: 172800000,
            used: "0".into(),
            settled: false,
            unit: "tokens".into(),
        }
    }
    #[test]
    fn packs_do_not_pay_for_old_overrun_or_reset_at_midnight() {
        let mut p = [pack(3), pack(7)];
        let rows = [
            (1, 140),
            (4, 15),
            (86400000, 95),
            (86400001, 22),
            (172800000, 500),
        ];
        for _ in 0..2 {
            assert_eq!(allocate(&mut p, rows.into_iter()).unwrap(), 18);
            assert_eq!((&*p[0].used, &*p[1].used), ("25", "7"));
        }
    }
}
