use super::{ReportBudget, UsageLog, UsageStore};
use crate::domain::providers::runtime::{ProviderRuntimePlan, RuntimeAuthRef};
use crate::domain::usage::traffic::{classify, unknown_service_request, StreakReason, Traffic};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Failing {
    pub count: u64,
    pub since_ms: u128,
    pub last_at_ms: u128,
    pub status_code: u16,
    pub reason: StreakReason,
}

#[derive(Default)]
pub(super) struct Streak {
    reset: u128,
    account: Option<(String, u64)>,
    fingerprint: Option<String>,
    failures: Vec<(u128, u16, StreakReason)>,
}

fn generation_source(source: &str) -> bool {
    matches!(
        source,
        "tokenswitch-manual" | "tokenswitch-scheduled" | "tokenswitch-scheduled-confirmation"
    ) || source.starts_with("tokenswitch-router-cycle:")
}

impl Streak {
    pub(super) fn new(store: &UsageStore, plan: Option<&ProviderRuntimePlan>) -> Self {
        let Some(plan) = plan else {
            return Self::default();
        };
        let fingerprint = plan.health_fingerprint();
        let key = &plan.provider_key;
        let reset = store
            .provider_health
            .get(key.app, &key.provider_id)
            .filter(|s| {
                s.provider_revision == plan.provider_revision
                    && s.runtime_fingerprint == fingerprint
                    && s.status.is_success()
                    && generation_source(&s.source)
                    && s.model.as_deref().is_some_and(|m| !m.is_empty())
                    && matches!(s.status_code, Some(200..=299))
            })
            .into_iter()
            .chain(store.provider_health.streak_recovery(plan))
            .map(|s| s.checked_at_ms)
            .max()
            .unwrap_or_default();
        let account = match &plan.auth_ref {
            RuntimeAuthRef::ManagedAccount {
                account_id,
                auth_identity_generation,
                ..
            } => Some((
                crate::logging::opaque_ref("account", account_id),
                *auth_identity_generation,
            )),
            _ => None,
        };
        Self {
            reset,
            account,
            fingerprint: Some(fingerprint),
            failures: vec![],
        }
    }

    pub(super) fn observe(
        &mut self,
        log: &UsageLog,
        budget: &mut ReportBudget,
    ) -> anyhow::Result<()> {
        if log.is_health_check {
            // Share projections retain successful probes even after a later failed probe.
            if self.fingerprint.is_some()
                && log.provider_health_fingerprint == self.fingerprint
                && log.data_source.as_deref().is_some_and(generation_source)
                && log
                    .requested_model
                    .as_deref()
                    .is_some_and(|m| !m.is_empty())
                && log.provider_health_result.as_ref().is_some_and(|r| {
                    matches!(r.status.as_str(), "operational" | "degraded")
                        && matches!(r.http_status, Some(200..=299))
                })
            {
                self.reset = self.reset.max(log.created_at_ms);
            }
            return Ok(());
        }
        if let Some((account, generation)) = &self.account {
            if log.account_ref.as_ref().is_some_and(|id| id != account)
                || log
                    .auth_identity_generation
                    .is_some_and(|v| v != *generation)
            {
                return Ok(());
            }
        }
        let at = log.completed_at_ms;
        if at > self.reset {
            let reason = match classify(log) {
                Traffic::Success => {
                    self.reset = at;
                    return Ok(());
                }
                Traffic::Failure(reason) => StreakReason::Service(reason),
                Traffic::Ignore if unknown_service_request(log) => StreakReason::Unknown,
                Traffic::Ignore => return Ok(()),
            };
            // Visits need not be ordered by completion. Retain only compact
            // terminal evidence, charging vector capacity before growth.
            if self.failures.len() == self.failures.capacity() {
                let extra = self.failures.len().max(4);
                budget.charge(extra * std::mem::size_of::<(u128, u16, StreakReason)>())?;
                self.failures.reserve_exact(extra);
            }
            self.failures.push((at, log.status_code, reason));
        }
        Ok(())
    }

    /// Latest successful request or probe seen for this interface.
    pub(super) fn last_good_ms(&self) -> Option<u128> {
        (self.reset > 0).then_some(self.reset)
    }

    pub(super) fn finish(self) -> Option<Failing> {
        let mut failures = self.failures.into_iter().filter(|f| f.0 > self.reset);
        let (at, status_code, reason) = failures.next()?;
        let mut result = Failing {
            count: 1,
            since_ms: at,
            last_at_ms: at,
            status_code,
            reason,
        };
        for (at, code, reason) in failures {
            result.count += 1;
            result.since_ms = result.since_ms.min(at);
            if (at, code, reason) > (result.last_at_ms, result.status_code, result.reason) {
                result.last_at_ms = at;
                result.status_code = code;
                result.reason = reason;
            }
        }
        (result.count >= 3).then_some(result)
    }
}
