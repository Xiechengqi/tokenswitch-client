use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::domain::providers::model::AppKind;
use crate::domain::providers::registry::{provider_registry, OperationSupport};
use crate::domain::providers::runtime::ProviderRuntimePlan;
use crate::domain::providers::store::{ProviderStore, StoredProvider};
use crate::domain::usage::store::{UsageLog, UsageStore};
use crate::domain::usage::traffic::{failure_reason_for_code, FailureReason};
use crate::infra::time::now_ms;

const PROVIDER_HEALTH_FILE_NAME: &str = "provider-health.json";
const PROVIDER_HEALTH_SCHEMA_VERSION: u8 = 1;
pub const PROVIDER_HEALTH_STALE_AFTER_MS: u128 = 65 * 60 * 1000;
pub const PROVIDER_HEALTH_TRANSIENT_CONFIRM_AFTER_MS: u128 = 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderRequestOutcome {
    Success { status_code: u16 },
    Failure { status_code: u16 },
    RateLimited { status_code: u16 },
    CapacityShed { status_code: u16 },
    NetworkFailure,
}

impl ProviderRequestOutcome {
    pub fn from_status(status_code: u16) -> Self {
        if status_code == 429 || (500..=599).contains(&status_code) {
            Self::Failure { status_code }
        } else {
            Self::Success { status_code }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderHealthStatus {
    Unknown,
    Healthy,
    Degraded,
    Unhealthy,
}

/// Web explanation only. Never used to decide availability or schedule a probe.
#[cfg_attr(test, derive(Deserialize))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProbeFailureReason {
    Model,
    Incomplete,
    Rejected,
    Unknown,
    #[serde(untagged)]
    Service(FailureReason),
}

pub(crate) fn probe_failure_reason(
    category: Option<&str>,
    status: Option<u16>,
) -> ProbeFailureReason {
    use FailureReason::*;
    use ProbeFailureReason::*;

    if let Some(reason) = failure_reason_for_code(category) {
        return Service(reason);
    }
    match category.unwrap_or_default() {
        code if code.starts_with("zen") => Unknown,
        "auth" | "tokenswitch_auth_error" | "tokenswitch_forbidden" => Service(Auth),
        "tokenswitch_codex_inactive_account" => Service(Local),
        // Every plain local 503 carries this code, so it names no cause.
        "tokenswitch_no_available_provider" => Unknown,
        "tokenswitch_rate_limited" | "model_at_capacity" | "model_is_at_capacity" => {
            Service(RateLimit)
        }
        "upstream"
        | "tokenswitch_forward_failed"
        | "tokenswitch_internal_error"
        | "tokenswitch_proxy_error" => Service(Upstream),
        "modelNotFound" | "tokenswitch_not_found" | "tokenswitch_devin_model_access_denied" => {
            Model
        }
        "streamIncomplete" => Incomplete,
        "protocol"
        | "invalidConfig"
        | "invalidRequest"
        | "unsupported"
        | "unsupported_feature"
        | "SHARE_CAPABILITY_DISABLED"
        | "provider_requested_model_filtered"
        | "tokenswitch_invalid_request"
        | "tokenswitch_conflict"
        | "tokenswitch_transform_error"
        | "tokenswitch_protocol_incompatible"
        | "tokenswitch_devin_content_policy_blocked"
        | "tokenswitch_devin_tool_configuration_rejected" => Rejected,
        _ => match status {
            Some(401 | 403) => Service(Auth),
            Some(402) => Service(Quota),
            Some(408 | 504) => Service(Timeout),
            Some(429) => Service(RateLimit),
            Some(404) => Model,
            Some(400..=499) => Rejected,
            Some(500..=599) => Service(Upstream),
            _ => Unknown,
        },
    }
}

impl ProviderHealthStatus {
    pub fn is_success(self) -> bool {
        matches!(self, Self::Healthy | Self::Degraded)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderProbeSupport {
    Supported,
    Unsupported,
}

/// Scheduling policy is independent of the immutable raw probe outcome.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) enum ObservationPolicy {
    #[default]
    Standard,
    // A short-lived rejection may only apply to part of a binding.
    Limited {
        seconds: u64,
        isolated: bool,
    },
    // A successful user generation can repair a probe failure on the same binding.
    LiveRecovery,
    // A local success clears a request streak without changing Share availability.
    StreakRecovery,
}

#[derive(Debug, Clone)]
pub struct ProviderHealthObservation {
    pub app: AppKind,
    pub provider_id: String,
    pub provider_revision: u64,
    pub runtime_fingerprint: String,
    pub status: ProviderHealthStatus,
    pub checked_at_ms: u128,
    pub source: String,
    pub status_code: Option<u16>,
    pub latency_ms: Option<u64>,
    pub model: Option<String>,
    pub error_category: Option<String>,
    pub error_message: Option<String>,
    pub transient_failure: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderHealthSnapshot {
    pub app: AppKind,
    pub provider_id: String,
    pub provider_revision: u64,
    pub runtime_fingerprint: String,
    pub status: ProviderHealthStatus,
    pub checked_at_ms: u128,
    pub stale_at_ms: u128,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    #[serde(default)]
    pub consecutive_successes: u32,
    #[serde(default)]
    pub consecutive_failures: u32,
    #[serde(default = "default_true")]
    pub effective_available: bool,
    #[serde(default)]
    pub confirmation_pending: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderHealthStore {
    #[serde(default = "provider_health_schema_version")]
    pub schema_version: u8,
    #[serde(default)]
    snapshots: BTreeMap<String, ProviderHealthSnapshot>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    streak_recoveries: BTreeMap<String, ProviderHealthSnapshot>,
}

impl Default for ProviderHealthStore {
    fn default() -> Self {
        Self {
            schema_version: PROVIDER_HEALTH_SCHEMA_VERSION,
            snapshots: BTreeMap::new(),
            streak_recoveries: BTreeMap::new(),
        }
    }
}

impl ProviderHealthStore {
    pub(crate) fn snapshot_for_plan(
        &self,
        provider: &StoredProvider,
        plan: Option<&ProviderRuntimePlan>,
    ) -> ProviderHealth {
        Self::snapshot_health(
            provider,
            plan,
            self.get(provider.app, &provider.provider.id),
        )
    }

    pub(crate) fn streak_recovery(
        &self,
        plan: &ProviderRuntimePlan,
    ) -> Option<&ProviderHealthSnapshot> {
        let key = &plan.provider_key;
        self.streak_recoveries
            .get(&provider_health_key(key.app, &key.provider_id))
            .filter(|s| {
                s.provider_revision == plan.provider_revision
                    && s.runtime_fingerprint == plan.health_fingerprint()
                    && s.status.is_success()
                    && matches!(s.status_code, Some(200..=299))
                    && s.model.as_deref().is_some_and(|model| !model.is_empty())
            })
    }

    // Only Web and alerts can prefer a local recheck over the shared snapshot.
    pub(crate) fn web_snapshot_for_plan(
        &self,
        provider: &StoredProvider,
        plan: Option<&ProviderRuntimePlan>,
        hide_preflight: bool,
    ) -> ProviderHealth {
        let shared = self
            .get(provider.app, &provider.provider.id)
            .filter(|_| !hide_preflight);
        let local = plan.and_then(|plan| self.streak_recovery(plan));
        let latest = shared
            .into_iter()
            .chain(local)
            .max_by_key(|s| s.checked_at_ms);
        Self::snapshot_health(provider, plan, latest)
    }

    fn snapshot_health(
        provider: &StoredProvider,
        plan: Option<&ProviderRuntimePlan>,
        snapshot: Option<&ProviderHealthSnapshot>,
    ) -> ProviderHealth {
        let probe_support = plan
            .map(provider_probe_support)
            .unwrap_or(ProviderProbeSupport::Supported);
        let fingerprint = plan.map(ProviderRuntimePlan::health_fingerprint);
        health_from_logs(
            provider,
            std::iter::empty(),
            snapshot,
            probe_support,
            fingerprint.as_deref(),
            now_ms(),
        )
    }

    pub fn load_or_default(config_dir: &Path) -> anyhow::Result<Self> {
        let path = provider_health_path(config_dir);
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = fs::read_to_string(&path)
            .with_context(|| format!("read Provider health store {}", path.display()))?;
        let store: Self = serde_json::from_str(&content)
            .with_context(|| format!("parse Provider health store {}", path.display()))?;
        anyhow::ensure!(
            store.schema_version == PROVIDER_HEALTH_SCHEMA_VERSION,
            "unsupported Provider health schema version {}",
            store.schema_version
        );
        Ok(store)
    }

    pub fn load_rebuildable(config_dir: &Path) -> Self {
        match Self::load_or_default(config_dir) {
            Ok(store) => store,
            Err(error) => {
                tracing::warn!(error = %error, "ignored invalid rebuildable Provider health store");
                Self::default()
            }
        }
    }

    pub fn save(&self, config_dir: &Path) -> anyhow::Result<()> {
        let path = provider_health_path(config_dir);
        crate::infra::storage::write_json_pretty(&path, self)
            .with_context(|| format!("write Provider health store {}", path.display()))
    }

    pub fn record(&mut self, observation: ProviderHealthObservation) -> ProviderHealthSnapshot {
        self.record_with_policy(observation, ObservationPolicy::Standard)
    }

    pub(crate) fn record_with_policy(
        &mut self,
        observation: ProviderHealthObservation,
        policy: ObservationPolicy,
    ) -> ProviderHealthSnapshot {
        debug_assert_ne!(observation.status, ProviderHealthStatus::Unknown);
        let key = provider_health_key(observation.app, &observation.provider_id);
        let snapshots = if matches!(policy, ObservationPolicy::StreakRecovery) {
            &mut self.streak_recoveries
        } else {
            &mut self.snapshots
        };
        if let Some(existing) = snapshots.get(&key) {
            if existing.checked_at_ms > observation.checked_at_ms {
                return existing.clone();
            }
            // A short-lived live recovery is stronger than another transient
            // probe failure. Keep the immutable probe result in its own log.
            if existing.source == "zen-live"
                && existing.status.is_success()
                && existing.provider_revision == observation.provider_revision
                && existing.runtime_fingerprint == observation.runtime_fingerprint
                && existing.model == observation.model
                && existing.stale_at_ms > observation.checked_at_ms
                && !observation.status.is_success()
                && observation.transient_failure
                && !matches!(observation.status_code, Some(401 | 403 | 429))
            {
                return existing.clone();
            }
            if !observation.status.is_success()
                && matches!(policy, ObservationPolicy::Standard)
                && observation.transient_failure
                && existing.confirmation_pending
                && existing.provider_revision == observation.provider_revision
                && existing.runtime_fingerprint == observation.runtime_fingerprint
                && existing.stale_at_ms > observation.checked_at_ms
                && observation.checked_at_ms
                    < existing
                        .checked_at_ms
                        .saturating_add(PROVIDER_HEALTH_TRANSIENT_CONFIRM_AFTER_MS)
            {
                return existing.clone();
            }
        }

        let previous = snapshots.get(&key).filter(|snapshot| {
            snapshot.provider_revision == observation.provider_revision
                && snapshot.runtime_fingerprint == observation.runtime_fingerprint
                && snapshot.stale_at_ms > observation.checked_at_ms
        });
        let successful = observation.status.is_success();
        let consecutive_successes = if successful {
            previous
                .map(|snapshot| snapshot.consecutive_successes)
                .unwrap_or_default()
                .saturating_add(1)
        } else {
            0
        };
        let consecutive_failures =
            if successful || matches!(policy, ObservationPolicy::Limited { isolated: true, .. }) {
                0
            } else {
                previous
                    .map(|snapshot| snapshot.consecutive_failures)
                    .unwrap_or_default()
                    .saturating_add(1)
            };
        let confirmation_pending =
            !successful && observation.transient_failure && consecutive_failures < 2;
        let effective_available = if successful {
            true
        } else if !observation.transient_failure || consecutive_failures >= 2 {
            false
        } else {
            previous
                .map(|snapshot| snapshot.effective_available)
                .unwrap_or(true)
        };
        let (ttl, effective_available, confirmation_pending) = match policy {
            ObservationPolicy::Limited { seconds, isolated } => {
                (u128::from(seconds.clamp(1, 86_400)) * 1000, isolated, false)
            }
            ObservationPolicy::LiveRecovery => (600_000, true, false),
            ObservationPolicy::Standard | ObservationPolicy::StreakRecovery => (
                PROVIDER_HEALTH_STALE_AFTER_MS,
                effective_available,
                confirmation_pending,
            ),
        };
        let snapshot = ProviderHealthSnapshot {
            app: observation.app,
            provider_id: observation.provider_id,
            provider_revision: observation.provider_revision,
            runtime_fingerprint: observation.runtime_fingerprint,
            status: observation.status,
            checked_at_ms: observation.checked_at_ms,
            stale_at_ms: observation.checked_at_ms.saturating_add(ttl),
            source: observation.source,
            status_code: observation.status_code,
            latency_ms: observation.latency_ms,
            model: observation.model,
            error_category: observation.error_category,
            error_message: observation.error_message,
            consecutive_successes,
            consecutive_failures,
            effective_available,
            confirmation_pending,
        };
        snapshots.insert(key, snapshot.clone());
        snapshot
    }

    pub fn get(&self, app: AppKind, provider_id: &str) -> Option<&ProviderHealthSnapshot> {
        self.snapshots.get(&provider_health_key(app, provider_id))
    }

    /// Carry an accepted observation across a Bundle rename only when both
    /// plans match it. In-flight results still have to pass the revision fence.
    pub(crate) fn carry_renamed_bundles(
        &mut self,
        before: &ProviderStore,
        after: &ProviderStore,
    ) -> bool {
        let mut changed = false;
        for stored in &after.providers {
            let id = &stored.provider.id;
            let key = provider_health_key(stored.app, id);
            for snapshot in self
                .snapshots
                .get_mut(&key)
                .into_iter()
                .chain(self.streak_recoveries.get_mut(&key))
            {
                if snapshot.provider_revision == stored.resource.revision
                    || !crate::domain::providers::bundle::is_explicit_bundle_surface(
                        &stored.provider,
                    )
                    || !before.providers.iter().any(|old| {
                        old.app == stored.app
                            && old.provider.id == *id
                            && old.provider.name != stored.provider.name
                            && old.resource.revision == snapshot.provider_revision
                    })
                {
                    continue;
                }
                if [before, after].iter().all(|store| {
                    store.runtime_plan(stored.app, id).is_some_and(|plan| {
                        plan.health_fingerprint() == snapshot.runtime_fingerprint
                    })
                }) {
                    snapshot.provider_revision = stored.resource.revision;
                    changed = true;
                }
            }
        }
        changed
    }

    pub fn retain_providers(&mut self, providers: &[StoredProvider]) -> bool {
        let before = self.snapshots.len() + self.streak_recoveries.len();
        for snapshots in [&mut self.snapshots, &mut self.streak_recoveries] {
            snapshots.retain(|_, snapshot| {
                providers.iter().any(|provider| {
                    provider.app == snapshot.app && provider.provider.id == snapshot.provider_id
                })
            });
        }
        before != self.snapshots.len() + self.streak_recoveries.len()
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderHealth {
    pub provider_id: String,
    pub app: AppKind,
    pub statistics_available: bool,
    pub requests: u64,
    pub successes: u64,
    pub failures: u64,
    pub success_rate: Option<f64>,
    pub avg_latency_ms: Option<f64>,
    pub last_status_code: Option<u16>,
    pub last_request_at_ms: Option<u128>,
    pub healthy: bool,
    pub available: bool,
    pub status: ProviderHealthStatus,
    pub probe_support: ProviderProbeSupport,
    pub checked_at_ms: Option<u128>,
    pub stale_at_ms: Option<u128>,
    pub source: Option<String>,
    pub probe_latency_ms: Option<u64>,
    pub model: Option<String>,
    pub error_category: Option<String>,
    pub consecutive_successes: u32,
    pub consecutive_failures: u32,
    pub confirmation_pending: bool,
    pub reason: Option<String>,
}

pub fn provider_health(provider: &StoredProvider, usage: &UsageStore) -> ProviderHealth {
    provider_health_with_runtime(provider, usage, ProviderProbeSupport::Supported, None)
}

pub fn provider_probe_support(plan: &ProviderRuntimePlan) -> ProviderProbeSupport {
    provider_probe_support_for_driver(plan.driver_id.as_str())
}

fn provider_probe_support_for_driver(driver_id: &str) -> ProviderProbeSupport {
    provider_registry()
        .drivers
        .iter()
        .find(|driver| driver.driver_id.as_str() == driver_id)
        .map(|driver| {
            if driver.operations.test == OperationSupport::Supported {
                ProviderProbeSupport::Supported
            } else {
                ProviderProbeSupport::Unsupported
            }
        })
        .unwrap_or(ProviderProbeSupport::Unsupported)
}

pub fn provider_health_for_plan(
    provider: &StoredProvider,
    usage: &UsageStore,
    plan: Option<&ProviderRuntimePlan>,
) -> ProviderHealth {
    let probe_support = plan
        .map(provider_probe_support)
        .unwrap_or(ProviderProbeSupport::Supported);
    let health_fingerprint = plan.map(ProviderRuntimePlan::health_fingerprint);
    provider_health_with_runtime(
        provider,
        usage,
        probe_support,
        health_fingerprint.as_deref(),
    )
}

/// Scheduling and transport recovery need committed probe evidence, not a
/// request-history report. This path must remain free of database reads.
pub fn provider_health_snapshot_for_plan(
    provider: &StoredProvider,
    usage: &UsageStore,
    plan: Option<&ProviderRuntimePlan>,
) -> ProviderHealth {
    usage.provider_health.snapshot_for_plan(provider, plan)
}

fn provider_health_with_runtime(
    provider: &StoredProvider,
    usage: &UsageStore,
    probe_support: ProviderProbeSupport,
    runtime_fingerprint: Option<&str>,
) -> ProviderHealth {
    let mut health = health_from_logs(
        provider,
        std::iter::empty(),
        usage
            .provider_health
            .get(provider.app, &provider.provider.id),
        probe_support,
        runtime_fingerprint,
        now_ms(),
    );
    match usage.provider_statistics(provider.app, &provider.provider.id) {
        Ok(stats) => {
            health.statistics_available = true;
            health.requests = stats.requests;
            health.successes = stats.successes;
            health.failures = stats.failures;
            health.last_request_at_ms = stats.last_request_at_ms;
            health.success_rate =
                (stats.requests > 0).then(|| stats.successes as f64 / stats.requests as f64);
            health.avg_latency_ms =
                (stats.requests > 0).then(|| stats.latency_total_ms as f64 / stats.requests as f64);
        }
        Err(error) => {
            // Historical presentation failure cannot overwrite committed probe
            // evidence. Quota admission has its own fail-closed durable reads.
            tracing::error!(%error, "read Provider usage statistics failed");
        }
    }
    health
}

fn health_from_logs<'a>(
    provider: &StoredProvider,
    logs: impl Iterator<Item = &'a UsageLog>,
    snapshot: Option<&ProviderHealthSnapshot>,
    probe_support: ProviderProbeSupport,
    runtime_fingerprint: Option<&str>,
    now: u128,
) -> ProviderHealth {
    let mut requests = 0_u64;
    let mut successes = 0_u64;
    let mut failures = 0_u64;
    let mut latency_total = 0_u128;
    let mut last_request_at_ms = None;

    for log in logs {
        requests = requests.saturating_add(1);
        latency_total = latency_total.saturating_add(log.duration_ms);
        if (200..400).contains(&log.status_code) {
            successes = successes.saturating_add(1);
        } else {
            failures = failures.saturating_add(1);
        }
        if last_request_at_ms.is_none_or(|value| log.created_at_ms >= value) {
            last_request_at_ms = Some(log.created_at_ms);
        }
    }

    let current = snapshot.filter(|snapshot| {
        probe_support == ProviderProbeSupport::Supported
            && snapshot.provider_revision == provider.resource.revision
            && runtime_fingerprint
                .is_none_or(|fingerprint| snapshot.runtime_fingerprint == fingerprint)
            && snapshot.checked_at_ms <= now
            && snapshot.stale_at_ms > now
    });
    let status = current
        .map(|snapshot| snapshot.status)
        .unwrap_or(ProviderHealthStatus::Unknown);
    let reason = if probe_support == ProviderProbeSupport::Unsupported {
        Some("provider driver does not support model health probes".to_string())
    } else if let Some(snapshot) = current {
        snapshot.error_message.clone()
    } else if snapshot
        .is_some_and(|snapshot| snapshot.provider_revision != provider.resource.revision)
    {
        Some("provider changed since its last health check".to_string())
    } else if snapshot.is_some_and(|snapshot| {
        runtime_fingerprint.is_some_and(|fingerprint| snapshot.runtime_fingerprint != fingerprint)
    }) {
        Some("provider runtime changed since its last health check".to_string())
    } else if snapshot.is_some() {
        Some("provider health check is stale".to_string())
    } else {
        Some("provider has not been health checked".to_string())
    };
    let healthy = status != ProviderHealthStatus::Unhealthy;
    let available = current
        .map(|snapshot| snapshot.effective_available)
        .unwrap_or(true);

    ProviderHealth {
        provider_id: provider.provider.id.clone(),
        app: provider.app,
        statistics_available: false,
        requests,
        successes,
        failures,
        success_rate: (requests > 0).then_some(successes as f64 / requests as f64),
        avg_latency_ms: (requests > 0).then_some(latency_total as f64 / requests as f64),
        last_status_code: current.and_then(|snapshot| snapshot.status_code),
        last_request_at_ms,
        healthy,
        available,
        status,
        probe_support,
        checked_at_ms: snapshot.map(|snapshot| snapshot.checked_at_ms),
        stale_at_ms: snapshot.map(|snapshot| snapshot.stale_at_ms),
        source: snapshot.map(|snapshot| snapshot.source.clone()),
        probe_latency_ms: snapshot.and_then(|snapshot| snapshot.latency_ms),
        model: snapshot.and_then(|snapshot| snapshot.model.clone()),
        error_category: snapshot.and_then(|snapshot| snapshot.error_category.clone()),
        consecutive_successes: current
            .map(|snapshot| snapshot.consecutive_successes)
            .unwrap_or_default(),
        consecutive_failures: current
            .map(|snapshot| snapshot.consecutive_failures)
            .unwrap_or_default(),
        confirmation_pending: current.is_some_and(|snapshot| snapshot.confirmation_pending),
        reason,
    }
}

pub fn provider_health_path(config_dir: &Path) -> PathBuf {
    config_dir.join(PROVIDER_HEALTH_FILE_NAME)
}

fn provider_health_key(app: AppKind, provider_id: &str) -> String {
    format!("{}:{provider_id}", app.as_str())
}

const fn provider_health_schema_version() -> u8 {
    PROVIDER_HEALTH_SCHEMA_VERSION
}

const fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::domain::providers::model::{Provider, ProviderType};
    use crate::domain::providers::store::ProviderResourceMetadata;
    use crate::domain::usage::store::{UsageLog, UsageModelMetadata};

    use super::*;

    #[test]
    fn probe_failure_codes_take_precedence_over_http_status() {
        for (expected, codes) in [
            ("auth", "auth tokenswitch_auth_error tokenswitch_forbidden upstream_auth_rejected tokenswitch_devin_upstream_unauthenticated tokenswitch_devin_upstream_forbidden"),
            ("local", "missingCredential account_requires_relogin no_available_account account_not_found tokenswitch_provider_account_identity_stale tokenswitch_codex_inactive_account"),
            ("quota", "quotaBlocked quotaExceeded insufficient_quota credit_balance_exhausted upstream_quota_exhausted usage_limit_reached subscription_sharing_usage_limit_exceeded"),
            ("rate_limit", "rateLimit upstream_rate_limited turn_rate_limit_exceeded tokenswitch_rate_limited model_at_capacity model_is_at_capacity"),
            ("timeout", "timeout tokenswitch_timeout tokenswitch_upstream_timeout KIRO_EVENT_STREAM_TIMEOUT upstream_connect_timeout upstream_stream_timeout"),
            ("network", "network network_error transport_error connect_error upstream_stream_transport_error upstream_connect_error"),
            ("upstream", "upstream empty_incomplete_response upstream_error_no_output KIRO_UPSTREAM_STREAM_ERROR provider_failed upstream_stream_error tokenswitch_forward_failed tokenswitch_internal_error tokenswitch_proxy_error"),
            ("model", "modelNotFound tokenswitch_not_found tokenswitch_devin_model_access_denied"),
            ("response", "upstream_response_invalid"),
            ("incomplete", "streamIncomplete"),
            ("rejected", "protocol invalidConfig invalidRequest unsupported unsupported_feature SHARE_CAPABILITY_DISABLED provider_requested_model_filtered tokenswitch_invalid_request tokenswitch_conflict tokenswitch_transform_error tokenswitch_protocol_incompatible tokenswitch_devin_content_policy_blocked tokenswitch_devin_tool_configuration_rejected"),
            ("unknown", "tokenswitch_no_available_provider zenRequestGate zenLocalCooldown zenFuture"),
        ] {
            for code in codes.split_whitespace() {
                let status = if expected == "rate_limit" { 400 } else { 429 };
                assert_eq!(json!(probe_failure_reason(Some(code), Some(status))), expected, "{code}");
            }
        }
    }

    #[test]
    fn probe_failure_uses_http_status_for_missing_or_unrecognized_codes() {
        for (status, expected) in [
            (200, "unknown"),
            (400, "rejected"),
            (401, "auth"),
            (402, "quota"),
            (403, "auth"),
            (404, "model"),
            (408, "timeout"),
            (429, "rate_limit"),
            (499, "rejected"),
            (500, "upstream"),
            (503, "upstream"),
            (504, "timeout"),
            (599, "upstream"),
        ] {
            for category in [None, Some("other")] {
                assert_eq!(
                    json!(probe_failure_reason(category, Some(status))),
                    expected,
                    "{status}"
                );
            }
        }
        assert_eq!(json!(probe_failure_reason(None, None)), "unknown");
    }

    fn provider() -> StoredProvider {
        StoredProvider {
            app: AppKind::Codex,
            provider: Provider {
                id: "p1".to_string(),
                name: "p1".to_string(),
                settings_config: json!({}),
                category: None,
                meta: None,
                extra: Default::default(),
            },
            provider_type: ProviderType::Codex,
            provider_type_id: "codex".to_string(),
            resource: ProviderResourceMetadata {
                revision: 3,
                ..Default::default()
            },
        }
    }

    fn observation(status: ProviderHealthStatus, checked_at_ms: u128) -> ProviderHealthObservation {
        ProviderHealthObservation {
            app: AppKind::Codex,
            provider_id: "p1".to_string(),
            provider_revision: 3,
            runtime_fingerprint: "runtime-1".to_string(),
            status,
            checked_at_ms,
            source: "test".to_string(),
            status_code: status.is_success().then_some(200),
            latency_ms: Some(42),
            model: Some("gpt-test".to_string()),
            error_category: (!status.is_success()).then(|| "network".to_string()),
            error_message: (!status.is_success()).then(|| "failed".to_string()),
            transient_failure: !status.is_success(),
        }
    }

    #[test]
    fn zen_active_recovery_does_not_suppress_rejections_or_extend_on_transient_failures() {
        let mut store = ProviderHealthStore::default();
        let mut live = observation(ProviderHealthStatus::Healthy, 1000);
        live.source = "zen-live".into();
        let recovered = store.record_with_policy(live, ObservationPolicy::LiveRecovery);
        let transient = store.record(observation(ProviderHealthStatus::Unhealthy, 5000));
        assert_eq!(transient.checked_at_ms, recovered.checked_at_ms);
        assert_eq!(transient.stale_at_ms, 601000);
        let mut limit = observation(ProviderHealthStatus::Unhealthy, 6000);
        limit.status_code = Some(429);
        let limited = store.record_with_policy(
            limit.clone(),
            ObservationPolicy::Limited {
                seconds: 3,
                isolated: false,
            },
        );
        assert!(!limited.confirmation_pending && !limited.effective_available);
        assert_eq!(limited.stale_at_ms, 9000);
        limit.checked_at_ms = 9100;
        let isolated = store.record_with_policy(
            limit,
            ObservationPolicy::Limited {
                seconds: 3,
                isolated: true,
            },
        );
        assert_eq!(isolated.consecutive_failures, 0);
        assert!(isolated.effective_available);
    }

    #[test]
    fn latest_probe_controls_health_and_success_recovers_immediately() {
        let provider = provider();
        let mut usage = UsageStore::default();
        usage
            .provider_health
            .record(observation(ProviderHealthStatus::Unhealthy, 1_000));
        let failed = health_from_logs(
            &provider,
            std::iter::empty(),
            usage
                .provider_health
                .get(provider.app, &provider.provider.id),
            ProviderProbeSupport::Supported,
            None,
            1_001,
        );
        assert_eq!(failed.status, ProviderHealthStatus::Unhealthy);
        assert_eq!(failed.consecutive_failures, 1);
        assert!(failed.available);

        usage
            .provider_health
            .record(observation(ProviderHealthStatus::Healthy, 2_000));
        let recovered = health_from_logs(
            &provider,
            std::iter::empty(),
            usage
                .provider_health
                .get(provider.app, &provider.provider.id),
            ProviderProbeSupport::Supported,
            None,
            2_001,
        );
        assert_eq!(recovered.status, ProviderHealthStatus::Healthy);
        assert_eq!(recovered.consecutive_failures, 0);
        assert!(recovered.available);
    }

    #[test]
    fn second_transient_failure_makes_provider_unavailable() {
        let mut store = ProviderHealthStore::default();
        let first = store.record(observation(ProviderHealthStatus::Unhealthy, 1_000));
        assert!(first.effective_available);
        assert!(first.confirmation_pending);
        let second = store.record(observation(
            ProviderHealthStatus::Unhealthy,
            1_000 + PROVIDER_HEALTH_TRANSIENT_CONFIRM_AFTER_MS,
        ));
        assert!(!second.effective_available);
        assert!(!second.confirmation_pending);
    }

    #[test]
    fn transient_failure_cannot_confirm_before_the_confirmation_window() {
        let mut store = ProviderHealthStore::default();
        let first = store.record(observation(ProviderHealthStatus::Unhealthy, 1_000));
        let early = store.record(observation(
            ProviderHealthStatus::Unhealthy,
            1_000 + PROVIDER_HEALTH_TRANSIENT_CONFIRM_AFTER_MS - 1,
        ));

        assert_eq!(early, first);
        assert_eq!(early.consecutive_failures, 1);
        assert!(early.effective_available);
        assert!(early.confirmation_pending);
    }

    #[test]
    fn stale_failure_does_not_confirm_a_new_transient_failure() {
        let mut store = ProviderHealthStore::default();
        store.record(observation(ProviderHealthStatus::Unhealthy, 1_000));

        let next = store.record(observation(
            ProviderHealthStatus::Unhealthy,
            1_000 + PROVIDER_HEALTH_STALE_AFTER_MS + 1,
        ));

        assert_eq!(next.consecutive_failures, 1);
        assert!(next.effective_available);
        assert!(next.confirmation_pending);
    }

    #[test]
    fn stale_or_revision_mismatched_snapshot_is_unknown_and_fail_open() {
        let mut store = ProviderHealthStore::default();
        store.record(observation(ProviderHealthStatus::Healthy, 1_000));
        let provider = provider();
        let stale = health_from_logs(
            &provider,
            std::iter::empty(),
            store.get(provider.app, &provider.provider.id),
            ProviderProbeSupport::Supported,
            None,
            1_000 + PROVIDER_HEALTH_STALE_AFTER_MS,
        );
        assert_eq!(stale.status, ProviderHealthStatus::Unknown);
        assert!(stale.available);

        let mut changed = provider.clone();
        changed.resource.revision = 4;
        let mismatched = health_from_logs(
            &changed,
            std::iter::empty(),
            store.get(provider.app, &provider.provider.id),
            ProviderProbeSupport::Supported,
            None,
            2_000,
        );
        assert_eq!(mismatched.status, ProviderHealthStatus::Unknown);
        assert!(mismatched.available);

        let runtime_mismatched = health_from_logs(
            &provider,
            std::iter::empty(),
            store.get(provider.app, &provider.provider.id),
            ProviderProbeSupport::Supported,
            Some("runtime-2"),
            2_000,
        );
        assert_eq!(runtime_mismatched.status, ProviderHealthStatus::Unknown);
        assert!(runtime_mismatched.available);
        assert_eq!(
            runtime_mismatched.reason.as_deref(),
            Some("provider runtime changed since its last health check")
        );
    }

    #[test]
    fn health_checks_do_not_pollute_business_request_statistics() {
        let provider = provider();
        let mut usage = UsageStore::default();
        let mut log = UsageLog::new(
            AppKind::Codex,
            "p1".to_string(),
            "p1".to_string(),
            ProviderType::Codex,
            599,
            100,
            UsageModelMetadata::default(),
            Default::default(),
        );
        log.is_health_check = true;
        usage.logs.push(log);
        let health = provider_health(&provider, &usage);
        assert_eq!(health.requests, 0);
        assert_eq!(health.status, ProviderHealthStatus::Unknown);
    }

    #[test]
    fn terminal_failure_is_unavailable_without_confirmation() {
        let mut terminal = observation(ProviderHealthStatus::Unhealthy, 1_000);
        terminal.transient_failure = false;
        terminal.error_category = Some("auth".to_string());
        let snapshot = ProviderHealthStore::default().record(terminal);
        assert!(!snapshot.effective_available);
        assert!(!snapshot.confirmation_pending);
    }

    #[test]
    fn native_subscription_tests_are_enabled_by_the_registry() {
        for id in ["special.kiro", "special.amazon_q", "special.copilot"] {
            assert_eq!(
                provider_probe_support_for_driver(id),
                ProviderProbeSupport::Supported
            );
        }
        assert_eq!(
            provider_probe_support_for_driver("http.openai_responses"),
            ProviderProbeSupport::Supported
        );
        assert_eq!(
            provider_probe_support_for_driver("missing.driver"),
            ProviderProbeSupport::Unsupported
        );
    }

    #[test]
    fn provider_health_store_round_trips_separate_snapshot_file() {
        let dir = std::env::temp_dir().join(format!(
            "tokenswitch-provider-health-{}-{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let mut store = ProviderHealthStore::default();
        let expected = store.record(observation(ProviderHealthStatus::Healthy, now_ms()));
        store.save(&dir).unwrap();

        let loaded = ProviderHealthStore::load_or_default(&dir).unwrap();
        assert_eq!(loaded.get(AppKind::Codex, "p1"), Some(&expected));

        fs::remove_dir_all(dir).unwrap();
    }
}
