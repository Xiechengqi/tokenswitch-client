//! A Share rented out as a whole belongs to its renter. The seller can still
//! use the account, for instance to find out what is wrong with it; this tells
//! the Router how much, and both sides see the same figure.
use super::capacity::DAY_MS;
use super::*;
use crate::domain::accounts::store::Account;
use crate::domain::providers::runtime::authoritative_managed_account;
use crate::domain::sharing::credential_source::resolve_provider_credential_source;

pub(super) const CAPABILITY: &str = "wholeShareV1";
/// Requests of a finished day are still written shortly after midnight.
const LATE_MS: i64 = 3_600_000;

/// The provider's own windows, as the renter should see them.
pub(in crate::state) fn windows(account: &Account, now: i64) -> Vec<Value> {
    let Some(quota) = account.quota.as_ref().filter(|quota| quota.success) else {
        return Vec::new();
    };
    ["five_hour", "seven_day", "30_day"]
        .into_iter()
        .filter_map(|name| {
            let tier = quota.tiers.iter().find(|tier| tier.name == name)?;
            let used = tier.utilization.filter(|used| used.is_finite())?;
            // Some providers report 0..1 and some 0..100.
            let used = if used > 1.0 { used / 100.0 } else { used };
            // A window that is over has started again since the last look.
            let used = if tier.resets_at.is_some_and(|at| at <= now) {
                0.0
            } else {
                used
            };
            Some(serde_json::json!({
                "name": name,
                "usedMilli": (used.clamp(0.0, 1.0) * 1000.0).round() as i64,
                "resetsAtMs": tier.resets_at.filter(|at| *at > now),
            }))
        })
        .collect()
}

struct Rental {
    share: String,
    renter: String,
    entitlement: String,
    /// The best guess of when it began, for the first look at it.
    first_seen_ms: i64,
    providers: Vec<String>,
    account: Option<String>,
    windows: Vec<Value>,
}

impl ServerStateInner {
    /// What the seller's own page shows next to a rented Share.
    pub(crate) async fn whole_rental(&self, share: &str) -> Option<Value> {
        self.whole_rentals.read().await.get(share).cloned()
    }

    pub(crate) async fn send_self_use(&self) -> anyhow::Result<()> {
        if !self.whole_share_router_negotiated().await
            || !server_sqlite::is_committed(&self.config_dir)?
        {
            return Ok(());
        }
        let config = self.config_snapshot().await;
        let router = scope(&config, "daily", "daily@local.invalid")?;
        let now = now_ms_i64();
        let rentals = self.unmetered_rentals(now).await;
        if rentals.is_empty() {
            self.whole_rentals.write().await.clear();
            return Ok(());
        }
        let today = now.div_euclid(DAY_MS);
        let mut days = vec![today];
        if now - today * DAY_MS < LATE_MS {
            days.insert(0, today - 1);
        }
        let dir = self.config_dir.clone();
        let items = tokio::task::spawn_blocking(move || {
            let running: Vec<_> = rentals
                .iter()
                .map(|rental| (rental.entitlement.clone(), rental.first_seen_ms))
                .collect();
            let starts = ledger::capacity::rental_starts(&dir, &router, &running)?;
            let mut items = Vec::new();
            for rental in &rentals {
                let since = starts[&rental.entitlement];
                for day in &days {
                    let from = since.max(day * DAY_MS);
                    let until = (day + 1) * DAY_MS;
                    if from >= until {
                        continue;
                    }
                    let Some(split) = ledger::capacity::split(
                        &dir,
                        &router,
                        &rental.providers,
                        rental.account.as_deref(),
                        (&rental.share, &rental.renter),
                        (from, until),
                    )?
                    else {
                        continue;
                    };
                    items.push(serde_json::json!({
                        "shareId": rental.share,
                        "entitlementId": rental.entitlement,
                        "day": day,
                        "selfPicos": split.own_picos.to_string(),
                        "selfRequests": split.own_requests,
                        "renterPicos": split.renter_picos.to_string(),
                        "renterRequests": split.renter_requests,
                        "windows": rental.windows,
                    }));
                }
            }
            anyhow::Ok(items)
        })
        .await
        .context("self-use task panicked")??;
        let identity = config
            .registered_router_identity()
            .context("Router binding unavailable")?;
        let base = config.router_api_base().context("Router URL unavailable")?;
        let mut shown = std::collections::HashMap::new();
        for batch in items.chunks(64) {
            let request = client::signed_canonical_request(
                identity,
                "share_self_use",
                serde_json::json!({ "items": batch }),
            )?;
            let answer: Value = self
                .http_client()
                .await
                .post(format!("{}/v1/shares/self-use", base.trim_end_matches('/')))
                .timeout(Duration::from_secs(20))
                .json(&request)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            // The Router knows which of them are whole Shares, and what of
            // today's use it does not count.
            for item in batch.iter().filter(|item| item["day"] == today) {
                let known = answer["items"].as_array().and_then(|answers| {
                    answers.iter().find(|answer| {
                        answer["entitlementId"] == item["entitlementId"]
                            && answer["day"] == item["day"]
                            && answer["ok"] == true
                    })
                });
                if let (Some(known), Some(share)) = (known, item["shareId"].as_str()) {
                    shown.insert(
                        share.to_owned(),
                        serde_json::json!({
                            "countedPicos": known["countedPicos"],
                            "allowancePicos": known["allowancePicos"],
                            "windows": item["windows"],
                        }),
                    );
                }
            }
        }
        *self.whole_rentals.write().await = shown;
        Ok(())
    }

    /// Active access without a quota, with the account it runs on. Each lock
    /// is released before the next one is taken.
    async fn unmetered_rentals(&self, now: i64) -> Vec<Rental> {
        let found: Vec<(String, String, String, String, i64)> = self
            .shares
            .read()
            .await
            .shares
            .iter()
            .flat_map(|share| {
                share
                    .user_grants
                    .iter()
                    .filter(|(_, grant)| grant.is_unmetered_rental())
                    .map(move |(email, grant)| {
                        // A renter who was here before keeps the old
                        // `created_at_ms`; the last change is closer then.
                        let first_seen = if grant.revision <= 1 {
                            grant.created_at_ms
                        } else {
                            grant.updated_at_ms
                        };
                        (
                            share.id.clone(),
                            share.provider_id.clone(),
                            email.clone(),
                            grant.entitlement_id.clone().unwrap_or_default(),
                            i64::try_from(first_seen).unwrap_or(now),
                        )
                    })
            })
            .collect();
        if found.is_empty() {
            return Vec::new();
        }
        let accounts = self.accounts.read().await.clone();
        let store = self.providers.read().await.clone();
        // (provider, what it signs in with, its account if this Client has one)
        let owners: Vec<(String, String, Option<String>)> = store
            .providers
            .iter()
            .filter_map(|stored| {
                let id = &stored.provider.id;
                let source = resolve_provider_credential_source(&store, &accounts, stored.app, id)
                    .ok()
                    .flatten()?;
                let account = authoritative_managed_account(stored, &accounts);
                Some((
                    id.clone(),
                    source.quota_identity(),
                    account.map(|account| account.id.clone()),
                ))
            })
            .collect();
        found
            .into_iter()
            .map(|(share, provider, renter, entitlement, first_seen_ms)| {
                let own = owners.iter().find(|(id, ..)| *id == provider);
                let account = own.and_then(|(.., account)| account.clone());
                // One account or key can stand behind several Providers.
                let mut providers: Vec<String> = owners
                    .iter()
                    .filter(|(_, source, _)| own.is_some_and(|(_, own, _)| own == source))
                    .map(|(id, ..)| id.clone())
                    .chain([provider])
                    .collect();
                providers.sort();
                providers.dedup();
                let windows = accounts
                    .accounts
                    .iter()
                    .find(|item| Some(&item.id) == account.as_ref())
                    .map(|item| windows(item, now))
                    .unwrap_or_default();
                Rental {
                    share,
                    renter,
                    entitlement,
                    first_seen_ms,
                    providers,
                    account: account.map(|account| crate::logging::opaque_ref("account", &account)),
                    windows,
                }
            })
            .collect()
    }
}
