//! Transient, negative-only admission hints. Never grants catalog access.
use super::*;
use crate::infra::resident_memory::ResidentMemoryReservation;
use crate::proxy::{codebuddy::CodeBuddyUpstreamError, ProxyError};
use std::sync::Mutex as StdMutex;
use std::time::Instant;

const MAX_OBSERVATIONS: usize = 512;
const RECENT_MS: i64 = 30 * 60_000;

pub(crate) fn account_scope(
    product: ProviderType,
    profile: &CodeBuddyAccountProfile,
    account_id: &str,
    generation: u64,
    incarnation: u64,
) -> String {
    let identity = buddy_product_policy(product, profile.site)
        .expect("validated Buddy runtime")
        .client_identity;
    let mut hash = Sha256::new();
    for field in [
        product.as_str(),
        profile.site.as_str(),
        identity.revision(),
        account_id,
        &profile.uid,
        &profile.domain,
        &profile.enterprise_id,
    ] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field.as_bytes());
    }
    hash.update(generation.to_be_bytes());
    hash.update(incarnation.to_be_bytes());
    format!("{:x}", hash.finalize())
}

#[derive(Debug, Copy, Clone)]
pub(crate) struct Observation {
    pub(crate) outcome: &'static str,
    pub(crate) observed_at_ms: i64,
    pub(crate) until_ms: Option<i64>,
    started: Instant,
}

impl Observation {
    fn seconds(&self, now: i64) -> Option<u64> {
        self.until_ms
            .filter(|&t| t > now)
            .map(|t| ((t - now) as u64).div_ceil(1000))
    }
}

type Key = [u8; 32];
type Records = BTreeMap<Key, (Observation, ResidentMemoryReservation)>;
#[derive(Clone, Default, Debug)]
pub(super) struct ModelActivity(Arc<StdMutex<Records>>);

#[derive(Clone, Debug)]
pub(super) struct AccountActivity {
    scope: String,
    table: ModelActivity,
    budget: ResidentMemoryBudget,
}

fn now_ms() -> i64 {
    crate::infra::time::now_ms().min(i64::MAX as u128) as i64
}

impl AccountActivity {
    // A reserved empty model is used only for explicit account-wide limits.
    fn key(&self, model: &str) -> Key {
        Sha256::new()
            .chain_update(self.scope.as_bytes())
            .chain_update(model.as_bytes())
            .finalize()
            .into()
    }
    fn lookup(&self, model: &str, now: i64) -> Option<Observation> {
        let records = self.table.0.lock().unwrap_or_else(|e| e.into_inner());
        let observed = records.get(&self.key(model)).map(|r| r.0).filter(|r| {
            r.seconds(now).is_some() || now.saturating_sub(r.observed_at_ms) < RECENT_MS
        });
        let limit = records
            .get(&self.key(""))
            .map(|r| r.0)
            .filter(|r| r.seconds(now).is_some());
        [observed, limit]
            .into_iter()
            .flatten()
            .max_by_key(|r| r.seconds(now))
    }
    fn record(&self, model: &str, entry: Observation) {
        let mut records = self.table.0.lock().unwrap_or_else(|e| e.into_inner());
        let key = self.key(model);
        if let Some((old, _)) = records.get_mut(&key) {
            if old.started <= entry.started
                && (old.seconds(entry.observed_at_ms).is_none() || entry.until_ms >= old.until_ms)
            {
                *old = entry;
            }
            return;
        }
        if records.len() >= MAX_OBSERVATIONS {
            let oldest = records
                .iter()
                .min_by_key(|(_, (r, _))| {
                    (r.seconds(entry.observed_at_ms).is_some(), r.observed_at_ms)
                })
                .map(|(&k, _)| k);
            if let Some(k) = oldest {
                records.remove(&k);
            }
        }
        if let Some(memory) = self.budget.reserve(resident::node_bytes::<
            Key,
            (Observation, ResidentMemoryReservation),
        >(0))
        {
            records.insert(key, (entry, memory));
        }
    }
}

impl CodeBuddyRuntimeCache {
    pub(crate) fn with_activity(
        &self,
        mut catalog: CodeBuddyModelCatalog,
        product: ProviderType,
        profile: &CodeBuddyAccountProfile,
        id: &str,
        generation: u64,
        incarnation: u64,
    ) -> CodeBuddyModelCatalog {
        catalog.activity = Some(AccountActivity {
            scope: account_scope(product, profile, id, generation, incarnation),
            table: self.activity.clone(),
            budget: self.parent.clone(),
        });
        catalog
    }
}

impl CodeBuddyModelCatalog {
    pub(crate) fn observation(&self, model: &str) -> Option<Observation> {
        self.activity.as_ref()?.lookup(model, now_ms())
    }
    pub(crate) fn cooldown(&self, model: &str) -> Option<u64> {
        let now = now_ms();
        self.activity.as_ref()?.lookup(model, now)?.seconds(now)
    }
    pub(crate) fn check_available(&self, model: &str) -> Result<(), ProxyError> {
        if let Some(seconds) = self.cooldown(model) {
            return Err(cooldown_error(seconds));
        }
        Ok(())
    }
    pub(crate) fn selectable(&self, model: &str) -> bool {
        self.capabilities
            .get(model)
            .is_some_and(|c| c.upstream_default_reasoning_effort().is_ok())
            && self.cooldown(model).is_none()
    }
    pub(crate) fn resolve_current_model(
        &self,
        site: CodeBuddySite,
        requested: &str,
        request: &Value,
        has_tools: bool,
    ) -> Result<String, ProxyError> {
        let mut retry = None;
        let model = select_available_model(site, requested, self, request, has_tools, |id| {
            if let Some(delay) = self.cooldown(id) {
                retry = Some(delay.min(retry.unwrap_or(u64::MAX)));
                false
            } else {
                true
            }
        })
        .map_err(|error| {
            retry
                .map(cooldown_error)
                .unwrap_or_else(|| ProxyError::bad_request(error))
        })?;
        self.check_available(&model)?;
        Ok(model)
    }
}

fn cooldown_error(seconds: u64) -> ProxyError {
    ProxyError::rate_limited(
        "Buddy model temporarily unavailable for the bound account",
        seconds,
    )
}

impl PreparedCodeBuddyRuntime {
    pub(crate) fn observe_generation(
        &self,
        model: &str,
        started: Instant,
        stage: &'static str,
        error: Option<&CodeBuddyUpstreamError>,
    ) {
        let now = now_ms();
        let (outcome, delay, account) = match error {
            None => ("succeeded", None, false),
            Some(e) if e.code == Some(11_102) => {
                // Make only the failed snapshot due for discovery. Do not
                // revoke other in-flight responses or a newer snapshot.
                self.catalog
                    .data
                    .recheck
                    .store(true, std::sync::atomic::Ordering::Release);
                ("model_unavailable", Some(60), false)
            }
            Some(e) if e.code == Some(11_133) => ("permission_denied", None, false),
            // A generation warning is independent of billing availability.
            // Do not infer permanent account revocation from one response.
            Some(e) if e.code == Some(11_140) => ("generation_restricted", None, false),
            Some(e) if e.is_rate_limited() => {
                let delay = e
                    .retry_delay()
                    .or_else(|| (e.code == Some(6_004) || e.limit_scope.is_some()).then_some(60));
                (
                    if e.limit_scope == Some("account") {
                        "account_limited"
                    } else {
                        "rate_limited"
                    },
                    delay,
                    e.limit_scope == Some("account"),
                )
            }
            Some(_) => ("failed", None, false),
        };
        let until_ms = delay
            .filter(|&d| d > 0)
            .map(|s| now.saturating_add((s.min(86400) * 1000) as i64));
        tracing::debug!(
            product = self.provider_type.as_str(),
            site = self.profile.site.as_str(),
            model,
            stage,
            outcome,
            code = error.and_then(|e| e.code),
            elapsed_ms = started.elapsed().as_millis(),
            retry_after_seconds = delay,
            "Buddy generation result"
        );
        if outcome == "failed" {
            return;
        }
        if let Some(activity) = &self.catalog.activity {
            activity.record(
                if account { "" } else { model },
                Observation {
                    outcome,
                    observed_at_ms: now,
                    until_ms,
                    started,
                },
            );
        }
    }
}
