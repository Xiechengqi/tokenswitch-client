//! Tells the Router how much of each finished UTC day a buyer of daily quota
//! used. The seller is paid, and the buyer refunded, from these figures.
use super::*;

pub(super) const CAPABILITY: &str = "dailyQuotaV1";
pub(super) const SEARCH: &str = "dailyWebSearchV1";

impl ServerStateInner {
    // Only advertise a bound, callable runtime. The Router checks the models
    // against this installation's resource tariff before offering search.
    pub(super) async fn daily_search_shares(
        &self,
        installation: &str,
        hosted: bool,
    ) -> serde_json::Value {
        use crate::domain::providers::share_operations::market_search_supported;
        use crate::domain::sharing::capability_intent::binding_fingerprint;
        use crate::domain::usage::value_pricing::codex_tools::billing_binding;
        let providers = self.providers.read().await;
        let accounts = self.accounts.read().await;
        let shares = self.shares.read().await;
        let mut supported = serde_json::Map::new();
        for share in &shares.shares {
            if share.grant_capabilities.is_none() {
                continue;
            }
            let Some(id) = callable_bindings(share, &providers).remove(&share.app) else {
                continue;
            };
            let Some(plan) = providers.runtime_plan(share.app, &id) else {
                continue;
            };
            let codex = plan.driver_id.as_str() == "oauth.openai_codex";
            if (codex && !hosted) || !market_search_supported(&plan, Some(&accounts)) {
                continue;
            }
            supported.insert(share.id.clone(), serde_json::json!({
                "providerId": id, "app":share.app, "model":plan.health_probe_model(),
                "codexBinding": codex.then(|| billing_binding(installation, &binding_fingerprint(&plan)))
            }));
        }
        serde_json::Value::Object(supported)
    }
}
/// The most the Router takes in one request.
const BATCH: usize = 64;

impl ServerStateInner {
    /// Sends what is due. Days the Router does not take now are due again on
    /// the next pass, also after a restart.
    pub(crate) async fn send_daily_statements(&self) -> anyhow::Result<()> {
        if !self.daily_quota_router_negotiated().await
            || !server_sqlite::is_committed(&self.config_dir)?
        {
            return Ok(());
        }
        let config = self.config_snapshot().await;
        let router = scope(&config, "daily", "daily@local.invalid")?;
        let running = self
            .shares
            .read()
            .await
            .shares
            .iter()
            .flat_map(|share| {
                share
                    .user_grants
                    .iter()
                    .map(move |(email, grant)| (&share.id, email, grant))
            })
            .filter(|(_, _, grant)| {
                // A trial has no days: it is one amount until it expires.
                grant.active
                    && grant.is_daily_quota()
                    && grant.policy.token_period == ShareTokenPeriod::Day
            })
            .filter_map(|(share, email, grant)| {
                let binding = grant.value_metering.as_ref()?;
                Some(grant_scope(&config, share, email, grant).map(|scope| {
                    ledger::daily::Running {
                        scope,
                        metered_from_ms: binding
                            .value_metered_from_ms
                            .max(binding.effective_from_ms),
                    }
                }))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        let (dir, owner) = (self.config_dir.clone(), router.clone());
        let mut due = tokio::task::spawn_blocking(move || {
            let now = now_ms_i64();
            ledger::daily::track(&dir, &owner, &running, now)?;
            ledger::daily::due(&dir, &owner, now, BATCH)
        })
        .await
        .context("daily statement task panicked")??;
        while !due.is_empty() {
            let full = due.len() == BATCH;
            let settled = self.post_daily_statements(&config, &due).await?;
            if settled.is_empty() {
                break;
            }
            let (dir, owner) = (self.config_dir.clone(), router.clone());
            due = tokio::task::spawn_blocking(move || {
                ledger::daily::settled(&dir, &owner, &settled)?;
                if full {
                    ledger::daily::due(&dir, &owner, now_ms_i64(), BATCH)
                } else {
                    Ok(Vec::new())
                }
            })
            .await
            .context("daily statement task panicked")??;
        }
        Ok(())
    }

    /// The days that need no further statement, without gaps per contract.
    async fn post_daily_statements(
        &self,
        config: &ServerConfig,
        due: &[ledger::daily::Statement],
    ) -> anyhow::Result<Vec<(ledger::Scope, i64)>> {
        let identity = config
            .registered_router_identity()
            .context("Router binding unavailable")?;
        let base = config.router_api_base().context("Router URL unavailable")?;
        let items: Vec<Value> = due
            .iter()
            .map(|item| {
                serde_json::json!({
                    "shareId": item.scope.share_id,
                    "entitlementId": item.scope.entitlement_id,
                    "day": item.day,
                    "usedPicos": item.used_picos,
                    "usageWatermark": item.usage_watermark,
                    "unpricedRequests": item.unpriced_requests,
                })
            })
            .collect();
        let request = client::signed_canonical_request(
            identity,
            "share_daily_statements",
            serde_json::json!({ "items": items }),
        )?;
        let answer: Value = self
            .http_client()
            .await
            .post(format!(
                "{}/v1/shares/daily-statements",
                base.trim_end_matches('/')
            ))
            .timeout(Duration::from_secs(20))
            .json(&request)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let answers = answer
            .get("items")
            .and_then(Value::as_array)
            .context("daily statement answer has no items")?;
        let mut settled = Vec::new();
        let mut held = None;
        for item in due {
            if held == Some(&item.scope) {
                continue;
            }
            let Some(answer) = answers.iter().find(|answer| {
                answer["entitlementId"].as_str() == item.scope.entitlement_id.as_deref()
                    && answer["day"].as_i64() == Some(item.day)
            }) else {
                held = Some(&item.scope);
                continue;
            };
            let accepted = answer["ok"] == true;
            if !accepted {
                tracing::warn!(share_id = %item.scope.share_id, day = item.day, reason = %answer["error"],
                    "the Router did not take a daily statement");
            }
            // Only an explicit "never" ends it; anything unclear is sent again.
            if accepted || answer["retry"] == false {
                settled.push((item.scope.clone(), item.day));
            } else {
                held = Some(&item.scope);
            }
        }
        Ok(settled)
    }
}
