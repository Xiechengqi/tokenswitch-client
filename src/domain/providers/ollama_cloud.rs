use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::registry::ProviderKey;

pub const OLLAMA_CLOUD_CACHE_TTL_MS: u64 = 5 * 60 * 1_000;
pub const OLLAMA_CLOUD_STALE_TTL_MS: u64 = 60 * 60 * 1_000;
pub const OLLAMA_CLOUD_MAX_MODELS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OllamaCloudCacheKey {
    pub credential_source_key: ProviderKey,
    pub credential_generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OllamaCloudSnapshotSource {
    Live,
    FreshCache,
    StaleCache,
    Configuration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OllamaCloudSnapshotStatus {
    Complete,
    Partial,
    Stale,
    Error,
    Unconfigured,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OllamaCloudSectionState {
    Available,
    Stale,
    Error,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OllamaCloudErrorKind {
    Authentication,
    RateLimited,
    Transient,
    InvalidResponse,
    NotConfigured,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OllamaCloudSection<T> {
    pub state: OllamaCloudSectionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_since_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<OllamaCloudErrorKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
}

impl<T> OllamaCloudSection<T> {
    pub fn available(data: T, observed_at_ms: i64) -> Self {
        Self {
            state: OllamaCloudSectionState::Available,
            data: Some(data),
            observed_at_ms: Some(observed_at_ms),
            stale_since_ms: None,
            error_kind: None,
            reason: None,
            retry_after_ms: None,
        }
    }

    pub fn stale(
        data: T,
        observed_at_ms: i64,
        error_kind: OllamaCloudErrorKind,
        reason: impl Into<String>,
        retry_after_ms: Option<u64>,
    ) -> Self {
        Self {
            state: OllamaCloudSectionState::Stale,
            data: Some(data),
            observed_at_ms: Some(observed_at_ms),
            stale_since_ms: Some(observed_at_ms.saturating_add(OLLAMA_CLOUD_CACHE_TTL_MS as i64)),
            error_kind: Some(error_kind),
            reason: Some(reason.into()),
            retry_after_ms,
        }
    }

    pub fn error(
        error_kind: OllamaCloudErrorKind,
        reason: impl Into<String>,
        retry_after_ms: Option<u64>,
    ) -> Self {
        Self {
            state: OllamaCloudSectionState::Error,
            data: None,
            observed_at_ms: None,
            stale_since_ms: None,
            error_kind: Some(error_kind),
            reason: Some(reason.into()),
            retry_after_ms,
        }
    }

    pub fn unconfigured(reason: impl Into<String>) -> Self {
        Self {
            state: OllamaCloudSectionState::Unavailable,
            data: None,
            observed_at_ms: None,
            stale_since_ms: None,
            error_kind: Some(OllamaCloudErrorKind::NotConfigured),
            reason: Some(reason.into()),
            retry_after_ms: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OllamaCloudSnapshot {
    pub provider_key: ProviderKey,
    pub provider_revision: u64,
    pub credential_source_key: ProviderKey,
    pub credential_generation: u64,
    pub source: OllamaCloudSnapshotSource,
    pub status: OllamaCloudSnapshotStatus,
    pub account: OllamaCloudSection<OllamaCloudAccountView>,
    pub usage: OllamaCloudSection<OllamaCloudUsageView>,
    pub balance: OllamaCloudSection<OllamaCloudBalance>,
}

impl OllamaCloudSnapshot {
    pub fn observed_at_ms(&self) -> Option<i64> {
        // A newer identity refresh cannot make an older balance look fresh.
        self.balance
            .observed_at_ms
            .or(self.usage.observed_at_ms)
            .or(self.account.observed_at_ms)
    }
}

pub fn snapshot_status(states: &[OllamaCloudSectionState]) -> OllamaCloudSnapshotStatus {
    use OllamaCloudSectionState::{Available, Error, Stale, Unavailable};
    if states.iter().all(|s| *s == Available) {
        OllamaCloudSnapshotStatus::Complete
    } else if states.iter().all(|s| *s == Unavailable) {
        OllamaCloudSnapshotStatus::Unconfigured
    } else if states.iter().all(|s| matches!(s, Error | Unavailable)) {
        OllamaCloudSnapshotStatus::Error
    } else if states.iter().all(|s| matches!(s, Available | Stale)) {
        OllamaCloudSnapshotStatus::Stale
    } else {
        OllamaCloudSnapshotStatus::Partial
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OllamaCloudBalance {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub included: Option<OllamaIncludedBalance>,
    pub purchased_usd: f64,
}

impl OllamaCloudBalance {
    // A fresh receipt can straddle a business boundary. Filter a copy, so
    // account identity, purchased credit and the observation time survive.
    pub(crate) fn retain_current(&mut self, observed_at_ms: i64, now_ms: i64) {
        let millis = |s: &str| {
            chrono::DateTime::parse_from_rfc3339(s.trim())
                .ok()
                .map(|t| t.timestamp_millis())
        };
        let future = |s: &str| millis(s).is_some_and(|t| t > now_ms && t > observed_at_ms);
        match &mut self.included {
            Some(OllamaIncludedBalance::Credits { from, until, .. }) => {
                if !future(until) || millis(from).is_none_or(|t| t > observed_at_ms || t > now_ms) {
                    self.included = None;
                }
            }
            Some(OllamaIncludedBalance::Windows { session, weekly }) => {
                for window in [&mut *session, &mut *weekly] {
                    if window.as_ref().is_some_and(|v| !future(&v.resets_at)) {
                        *window = None;
                    }
                }
                if session.is_none() && weekly.is_none() {
                    self.included = None;
                }
            }
            None => {}
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum OllamaIncludedBalance {
    Credits {
        balance_usd: f64,
        allowance_usd: f64,
        from: String,
        until: String,
    },
    Windows {
        #[serde(skip_serializing_if = "Option::is_none")]
        session: Option<OllamaBalanceWindow>,
        #[serde(skip_serializing_if = "Option::is_none")]
        weekly: Option<OllamaBalanceWindow>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OllamaBalanceWindow {
    pub remaining_percent: f64,
    pub resets_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct OllamaUsageTotals {
    #[serde(flatten)]
    pub counts: OllamaUsageCounts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remainder: Option<OllamaUsageCounts>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<OllamaUsageGroup>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OllamaUsageGroup {
    pub model: String,
    #[serde(flatten)]
    pub counts: OllamaUsageCounts,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OllamaUsageCounts {
    pub request_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OllamaUsageBucket {
    pub from: String,
    pub until: String,
    #[serde(default)]
    pub partial: bool,
    #[serde(flatten)]
    pub totals: OllamaUsageTotals,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OllamaUsageHistory {
    pub range: String,
    pub scope: String,
    pub granularity: String,
    pub from: String,
    pub until: String,
    pub totals: OllamaUsageTotals,
    pub buckets: Vec<OllamaUsageBucket>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OllamaCloudAccountView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OllamaCloudUsageView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history: Option<OllamaUsageHistory>,
    pub limits: Vec<OllamaCloudUsageWindow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<OllamaCloudActivityView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OllamaCloudUsageWindowKind {
    Session,
    Weekly,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OllamaCloudUsageWindow {
    pub kind: OllamaCloudUsageWindowKind,
    pub utilization: f64,
    pub models: Vec<OllamaCloudModelUsage>,
    #[serde(default)]
    pub models_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OllamaCloudModelUsage {
    pub name: String,
    pub request_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OllamaCloudActivityView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period: Option<OllamaCloudActivityPeriod>,
    pub models: Vec<OllamaCloudModelUsage>,
    #[serde(default)]
    pub models_truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OllamaCloudActivityPeriod {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starting_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ending_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OllamaCloudObserved<T> {
    pub data: T,
    pub observed_at_ms: i64,
}

#[derive(Clone, Copy, Default)]
pub struct OllamaRetryAfter {
    pub account: Option<u64>,
    pub usage: Option<u64>,
    pub balance: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct CachedOllamaSection<T> {
    observation: Option<OllamaCloudObserved<T>>,
    retry_at_ms: Option<i64>,
    last_fetch_failed: bool,
}

impl<T> Default for CachedOllamaSection<T> {
    fn default() -> Self {
        Self {
            observation: None,
            retry_at_ms: None,
            last_fetch_failed: false,
        }
    }
}

impl<T: Clone> CachedOllamaSection<T> {
    pub fn observed(&self, now_ms: i64, ttl: u64) -> Option<OllamaCloudObserved<T>> {
        self.observation
            .as_ref()
            .filter(|v| is_within(v.observed_at_ms, now_ms, ttl))
            .cloned()
    }

    pub fn fresh(&self, now_ms: i64) -> Option<OllamaCloudObserved<T>> {
        if self.last_fetch_failed {
            return None;
        }
        self.observed(now_ms, OLLAMA_CLOUD_CACHE_TTL_MS)
    }

    pub fn retry_after(&self, now_ms: i64) -> Option<u64> {
        self.retry_at_ms
            .filter(|at| *at > now_ms)
            .map(|at| at.saturating_sub(now_ms) as u64)
    }

    pub fn accept(&mut self, data: T, now_ms: i64) -> OllamaCloudSection<T> {
        self.observation = Some(OllamaCloudObserved {
            data: data.clone(),
            observed_at_ms: now_ms,
        });
        self.retry_at_ms = None;
        self.last_fetch_failed = false;
        OllamaCloudSection::available(data, now_ms)
    }

    pub fn fail(
        &mut self,
        kind: OllamaCloudErrorKind,
        reason: &str,
        retry_after_ms: Option<u64>,
        deferred: bool,
        now_ms: i64,
    ) -> OllamaCloudSection<T> {
        self.last_fetch_failed = true;
        if !deferred || kind != OllamaCloudErrorKind::RateLimited {
            self.retry_at_ms = (kind == OllamaCloudErrorKind::RateLimited).then(|| {
                now_ms.saturating_add(retry_after_ms.unwrap_or(60_000).min(i64::MAX as u64) as i64)
            });
        }
        let retry_after_ms = if kind == OllamaCloudErrorKind::RateLimited {
            self.retry_after(now_ms)
        } else {
            None
        };
        if matches!(
            kind,
            OllamaCloudErrorKind::RateLimited | OllamaCloudErrorKind::Transient
        ) {
            if let Some(old) = self.observed(now_ms, OLLAMA_CLOUD_STALE_TTL_MS) {
                return OllamaCloudSection::stale(
                    old.data,
                    old.observed_at_ms,
                    kind,
                    reason,
                    retry_after_ms,
                );
            }
        }
        self.observation = None;
        OllamaCloudSection::error(kind, reason, retry_after_ms)
    }
}

#[derive(Debug, Clone, Default)]
pub struct OllamaCloudCacheEntry {
    pub account: CachedOllamaSection<OllamaCloudAccountView>,
    pub usage: CachedOllamaSection<OllamaCloudUsageView>,
    pub balance: CachedOllamaSection<OllamaCloudBalance>,
}

impl OllamaCloudCacheEntry {
    pub fn retry_after(&self, now_ms: i64) -> OllamaRetryAfter {
        OllamaRetryAfter {
            account: self.account.retry_after(now_ms),
            usage: self.usage.retry_after(now_ms),
            balance: self.balance.retry_after(now_ms),
        }
    }
}

#[derive(Debug, Default)]
pub struct OllamaCloudCache {
    entries: BTreeMap<OllamaCloudCacheKey, OllamaCloudCacheEntry>,
}

impl OllamaCloudCache {
    pub fn get(&self, key: &OllamaCloudCacheKey) -> Option<&OllamaCloudCacheEntry> {
        self.entries.get(key)
    }
    pub fn entry(&mut self, key: &OllamaCloudCacheKey) -> &mut OllamaCloudCacheEntry {
        self.entries.entry(key.clone()).or_default()
    }
    pub fn remove(&mut self, key: &OllamaCloudCacheKey) {
        self.entries.remove(key);
    }
    pub fn retain_current(&mut self, key: &OllamaCloudCacheKey) {
        self.entries.retain(|candidate, _| {
            candidate.credential_source_key != key.credential_source_key || candidate == key
        });
    }

    pub fn retain_keys(&mut self, keys: &BTreeSet<OllamaCloudCacheKey>) {
        self.entries.retain(|key, _| keys.contains(key));
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

fn is_within(observed_at_ms: i64, now_ms: i64, ttl_ms: u64) -> bool {
    now_ms
        .checked_sub(observed_at_ms)
        .is_some_and(|age| age >= 0 && age <= ttl_ms.min(i64::MAX as u64) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::providers::model::AppKind;

    fn key(generation: u64) -> OllamaCloudCacheKey {
        OllamaCloudCacheKey {
            credential_source_key: ProviderKey::new(AppKind::Codex, "ollama-bundle").unwrap(),
            credential_generation: generation,
        }
    }

    fn account(id: &str) -> OllamaCloudAccountView {
        OllamaCloudAccountView {
            id: Some(id.to_string()),
            email: None,
            name: None,
            first_name: None,
            last_name: None,
            avatar_url: None,
            plan: Some("free".to_string()),
            created_at_ms: None,
        }
    }

    #[test]
    fn cache_fences_old_credential_generations_and_expires_stale_data() {
        let mut cache = OllamaCloudCache::default();
        cache.entry(&key(1)).account.accept(account("old"), 1_000);
        cache.retain_current(&key(2));
        cache.entry(&key(2)).account.accept(account("new"), 2_000);
        assert_eq!(cache.len(), 1);
        assert_eq!(
            cache
                .get(&key(2))
                .unwrap()
                .account
                .observed(2_000, OLLAMA_CLOUD_CACHE_TTL_MS)
                .unwrap()
                .data
                .id
                .as_deref(),
            Some("new")
        );
        assert!(cache
            .get(&key(2))
            .unwrap()
            .account
            .observed(
                2_000 + OLLAMA_CLOUD_STALE_TTL_MS as i64 + 1,
                OLLAMA_CLOUD_STALE_TTL_MS
            )
            .is_none());
    }

    #[test]
    fn status_distinguishes_zero_data_errors_stale_and_unconfigured() {
        let available = OllamaCloudSection::available((), 1);
        let stale = OllamaCloudSection::stale(
            (),
            1,
            OllamaCloudErrorKind::Transient,
            "temporary failure",
            None,
        );
        let error = OllamaCloudSection::<()>::error(
            OllamaCloudErrorKind::Authentication,
            "authentication failed",
            None,
        );
        let unavailable = OllamaCloudSection::<()>::unconfigured("missing key");
        assert_eq!(
            snapshot_status(&[available.state, available.state]),
            OllamaCloudSnapshotStatus::Complete
        );
        assert_eq!(
            snapshot_status(&[available.state, error.state]),
            OllamaCloudSnapshotStatus::Partial
        );
        assert_eq!(
            snapshot_status(&[available.state, stale.state]),
            OllamaCloudSnapshotStatus::Stale
        );
        assert_eq!(
            snapshot_status(&[unavailable.state, unavailable.state]),
            OllamaCloudSnapshotStatus::Unconfigured
        );
    }
}
