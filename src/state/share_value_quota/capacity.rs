//! Tells the Router what the accounts behind the Shares can serve, so a seller
//! has something to go by when choosing the daily quota. Nothing depends on it.
use super::*;
use crate::domain::accounts::store::Account;
use crate::domain::providers::runtime::authoritative_managed_account;

/// Below this the provider's rounded percentage says too little.
const MIN_USED: f64 = 0.05;
pub(super) const DAY_MS: i64 = 86_400_000;

/// The longest account-wide window the provider reports.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::state) struct Reading {
    pub days: i64,
    /// Between 0 and 1.
    pub used: f64,
    pub from_ms: i64,
    pub observed_ms: i64,
}

pub(in crate::state) fn reading(account: &Account, now: i64) -> Option<Reading> {
    let quota = account.quota.as_ref().filter(|quota| quota.success)?;
    let observed_ms = account.quota_refreshed_at?;
    [("30_day", 30), ("seven_day", 7)]
        .into_iter()
        .find_map(|(name, days)| {
            let tier = quota.tiers.iter().find(|tier| tier.name == name)?;
            let used = tier.utilization.filter(|used| used.is_finite())?;
            // Some providers report 0..1 and some 0..100.
            let used = if used > 1.0 { used / 100.0 } else { used };
            let ends = tier.resets_at?;
            let from_ms = ends.checked_sub(days * DAY_MS)?;
            (ends > now && from_ms < observed_ms && observed_ms <= now)
                .then_some(Reading {
                    days,
                    used,
                    from_ms,
                    observed_ms,
                })
                .filter(|reading| (MIN_USED..=1.0).contains(&reading.used))
        })
}

impl ServerStateInner {
    pub(crate) async fn send_daily_capacity(&self) -> anyhow::Result<()> {
        if !self.account_meter_router_negotiated().await
            || !server_sqlite::is_committed(&self.config_dir)?
        {
            return Ok(());
        }
        let config = self.config_snapshot().await;
        let router = scope(&config, "daily", "daily@local.invalid")?;
        let now = now_ms_i64();
        // One account can stand behind several Providers and Shares. Each
        // lock is released before the next one is taken.
        let bound: Vec<(String, String)> = self
            .shares
            .read()
            .await
            .shares
            .iter()
            .filter(|share| share.enabled)
            .map(|share| (share.id.clone(), share.provider_id.clone()))
            .collect();
        let accounts = self.accounts.read().await.clone();
        let owners: Vec<(String, String)> = self
            .providers
            .read()
            .await
            .providers
            .iter()
            .filter_map(|stored| {
                let account = authoritative_managed_account(stored, &accounts)?;
                Some((stored.provider.id.clone(), account.id.clone()))
            })
            .collect();
        let mut work: std::collections::BTreeMap<String, (Reading, Vec<String>, Vec<String>)> =
            Default::default();
        for (share, provider) in bound {
            let Some((_, account)) = owners.iter().find(|(id, _)| *id == provider) else {
                continue;
            };
            let found = accounts.accounts.iter().find(|item| item.id == *account);
            let Some(reading) = found.and_then(|account| reading(account, now)) else {
                continue;
            };
            work.entry(account.clone())
                .or_insert_with(|| {
                    let providers = owners
                        .iter()
                        .filter(|(_, owner)| owner == account)
                        .map(|(id, _)| id.clone())
                        .collect();
                    (reading, providers, Vec::new())
                })
                .2
                .push(share);
        }
        if work.is_empty() {
            return Ok(());
        }
        let dir = self.config_dir.clone();
        let items = tokio::task::spawn_blocking(move || {
            let mut items = Vec::new();
            for (account, (reading, providers, shares)) in work {
                let metered = ledger::capacity::metered(
                    &dir,
                    &router,
                    &providers,
                    &crate::logging::opaque_ref("account", &account),
                    (reading.from_ms, reading.observed_ms),
                )?;
                let Some(metered) = metered.filter(|metered| *metered > 0) else {
                    continue;
                };
                for share in shares {
                    items.push(serde_json::json!({
                        "shareId": share,
                        "windowDays": reading.days,
                        "usedMilli": (reading.used * 1000.0).round() as i64,
                        "meteredPicos": metered.to_string(),
                        "observedMs": reading.observed_ms,
                        // Counts each request once, however many apps the
                        // Provider serves.
                        "meter": 2,
                    }));
                }
            }
            anyhow::Ok(items)
        })
        .await
        .context("capacity task panicked")??;
        let identity = config
            .registered_router_identity()
            .context("Router binding unavailable")?;
        let base = config.router_api_base().context("Router URL unavailable")?;
        for batch in items.chunks(64) {
            let request = client::signed_canonical_request(
                identity,
                "share_daily_capacity",
                serde_json::json!({ "items": batch }),
            )?;
            self.http_client()
                .await
                .post(format!(
                    "{}/v1/shares/daily-capacity",
                    base.trim_end_matches('/')
                ))
                .timeout(Duration::from_secs(20))
                .json(&request)
                .send()
                .await?
                .error_for_status()?;
        }
        Ok(())
    }
}
