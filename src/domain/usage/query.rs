use std::collections::{btree_map::Entry, BTreeMap, BTreeSet};

use crate::domain::sharing::capabilities::ShareOperation;
use serde::Serialize;

use crate::domain::providers::model::{AppKind, ProviderType};

pub(crate) mod openai_account;
mod traffic;
use crate::domain::providers::runtime::ProviderRuntimeIndex;

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeFilter {
    Failed,
    #[serde(untagged)]
    Exact(UsageOutcome),
}

use super::store::{UsageLog, UsageOutcome, UsageRecordKind, UsageState, UsageStore};
use super::traffic::{
    classify, failure_class, is_failure, server_tool_unsupported, share_block, BlockReason,
    FailureClass, FailureFilter, FailureReason, Traffic,
};

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageStateFilter {
    MissingOnSuccess,
    ReportedTokens,
    #[serde(untagged)]
    Exact(UsageState),
}

fn missing_on_success(log: &UsageLog) -> bool {
    log.is_user_inference()
        && log.outcome == UsageOutcome::Success
        && matches!(
            log.usage_state,
            UsageState::Missing | UsageState::ParseError
        )
}

#[derive(Debug, Clone, Default)]
pub struct UsageQuery {
    pub from_ms: Option<u128>,
    pub to_ms: Option<u128>,
    pub app: Option<AppKind>,
    pub bundle_id: Option<String>,
    pub share_id: Option<String>,
    pub user_email: Option<String>,
    pub actual_model: Option<String>,
    pub outcome: Option<OutcomeFilter>,
    pub failure: Option<FailureFilter>,
    pub usage_state: Option<UsageStateFilter>,
    /// Agent client family key, or [`UNRECORDED_CLIENT`] for logs written
    /// without one (older records and health checks).
    pub client_family: Option<String>,
}

/// Facet and filter value for Usage logs that carry no client family.
pub const UNRECORDED_CLIENT: &str = "unrecorded";

/// Failure kinds kept per client row in [`ClientUsage`].
const CLIENT_FAILURE_KIND_LIMIT: usize = 5;

fn client_family_key(log: &UsageLog) -> &str {
    log.client_family
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or(UNRECORDED_CLIENT)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageCursorError {
    NotFound,
    Unavailable,
}

impl UsageQuery {
    fn matches(&self, log: &UsageLog) -> bool {
        self.matches_scope(log) && self.matches_request(log)
    }

    fn matches_scope(&self, log: &UsageLog) -> bool {
        log.record_kind != UsageRecordKind::HealthProbe
            && self.from_ms.is_none_or(|from| log.started_at_ms >= from)
            && self.to_ms.is_none_or(|to| log.started_at_ms < to)
            && self.app.is_none_or(|app| log.app == app)
            && self
                .bundle_id
                .as_deref()
                .is_none_or(|bundle_id| log.bundle_id == bundle_id)
            && self
                .share_id
                .as_deref()
                .is_none_or(|share_id| log.share_id.as_deref() == Some(share_id))
            && self.user_email.as_deref().is_none_or(|user_email| {
                log.user_email
                    .as_deref()
                    .is_some_and(|email| email.eq_ignore_ascii_case(user_email))
            })
    }

    fn matches_request(&self, log: &UsageLog) -> bool {
        self.actual_model
            .as_deref()
            .is_none_or(|model| effective_model(log) == model)
            && self.outcome.is_none_or(|filter| match filter {
                OutcomeFilter::Failed => {
                    !matches!(log.outcome, UsageOutcome::Success | UsageOutcome::Pending)
                }
                OutcomeFilter::Exact(outcome) => log.outcome == outcome,
            })
            && self.usage_state.is_none_or(|filter| match filter {
                UsageStateFilter::Exact(state) => log.usage_state == state,
                UsageStateFilter::MissingOnSuccess => missing_on_success(log),
                UsageStateFilter::ReportedTokens => {
                    log.is_user_inference()
                        && log.usage_state == UsageState::Observed
                        && !log.usage_estimated
                        && (log.input_tokens.is_some()
                            || log.output_tokens.is_some()
                            || log.cache_read_tokens.is_some()
                            || log.cache_creation_tokens.is_some())
                }
            })
            && self.failure.is_none_or(|filter| filter.matches(log))
            && self
                .client_family
                .as_deref()
                .is_none_or(|family| client_family_key(log) == family)
    }

    fn matches_user_request(&self, log: &UsageLog) -> bool {
        log.record_kind == UsageRecordKind::UserInference && self.matches(log)
    }
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageMetrics {
    pub request_count: u64,
    pub success_count: u64,
    pub failure_count: u64,
    pub service_failure_count: u64,
    pub stopped_count: u64,
    pub blocked_count: u64,
    pub rejected_count: u64,
    pub unknown_failure_count: u64,
    pub missing_usage_on_success_count: u64,
    pub pending_count: u64,
    pub processed_tokens: u64,
    pub fresh_input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub supplemental_tokens: u64,
    pub observed_usage_count: u64,
    pub missing_usage_count: u64,
    pub parse_error_usage_count: u64,
    pub interrupted_usage_count: u64,
    pub success_rate: f64,
    pub usage_coverage: f64,
    pub average_end_to_end_ms: Option<f64>,
    pub average_upstream_ms: Option<f64>,
    pub average_first_token_ms: Option<f64>,
    pub last_request_at_ms: Option<u128>,
}

#[derive(Debug, Clone, Default)]
struct MetricsAccumulator {
    metrics: UsageMetrics,
    end_to_end_sum_ms: u128,
    end_to_end_count: u64,
    upstream_sum_ms: u128,
    completed_request_count: u64,
    usage_terminal_count: u64,
    first_token_sum_ms: u128,
    first_token_count: u64,
}

impl MetricsAccumulator {
    fn push(&mut self, log: &UsageLog) {
        let processed_tokens = log.processed_tokens();
        self.metrics.processed_tokens = self
            .metrics
            .processed_tokens
            .saturating_add(processed_tokens);
        self.metrics.fresh_input_tokens = self
            .metrics
            .fresh_input_tokens
            .saturating_add(log.input_tokens.unwrap_or(0));
        self.metrics.output_tokens = self
            .metrics
            .output_tokens
            .saturating_add(log.output_tokens.unwrap_or(0));
        self.metrics.cache_read_tokens = self
            .metrics
            .cache_read_tokens
            .saturating_add(log.cache_read_tokens.unwrap_or(0));
        self.metrics.cache_creation_tokens = self
            .metrics
            .cache_creation_tokens
            .saturating_add(log.cache_creation_tokens.unwrap_or(0));

        if log.record_kind == UsageRecordKind::InternalSupplemental {
            self.metrics.supplemental_tokens = self
                .metrics
                .supplemental_tokens
                .saturating_add(processed_tokens);
            return;
        }
        if log.record_kind != UsageRecordKind::UserInference {
            return;
        }

        self.metrics.request_count = self.metrics.request_count.saturating_add(1);
        match log.outcome {
            UsageOutcome::Success => {
                self.metrics.success_count = self.metrics.success_count.saturating_add(1);
                if missing_on_success(log) {
                    self.metrics.missing_usage_on_success_count += 1;
                }
            }
            UsageOutcome::Pending => {
                self.metrics.pending_count = self.metrics.pending_count.saturating_add(1)
            }
            _ => {
                self.metrics.failure_count = self.metrics.failure_count.saturating_add(1);
                match failure_class(log) {
                    Some(FailureClass::Service) => self.metrics.service_failure_count += 1,
                    Some(FailureClass::Stopped) => self.metrics.stopped_count += 1,
                    Some(FailureClass::Blocked) => self.metrics.blocked_count += 1,
                    Some(FailureClass::Rejected) => self.metrics.rejected_count += 1,
                    Some(FailureClass::Unknown) => self.metrics.unknown_failure_count += 1,
                    None => unreachable!("terminal user failure"),
                }
            }
        }
        match log.usage_state {
            UsageState::Observed => {
                self.metrics.observed_usage_count =
                    self.metrics.observed_usage_count.saturating_add(1);
                self.usage_terminal_count = self.usage_terminal_count.saturating_add(1);
            }
            UsageState::Missing => {
                self.metrics.missing_usage_count =
                    self.metrics.missing_usage_count.saturating_add(1);
                self.usage_terminal_count = self.usage_terminal_count.saturating_add(1);
            }
            UsageState::ParseError => {
                self.metrics.parse_error_usage_count =
                    self.metrics.parse_error_usage_count.saturating_add(1);
                self.usage_terminal_count = self.usage_terminal_count.saturating_add(1);
            }
            UsageState::Interrupted => {
                self.metrics.interrupted_usage_count =
                    self.metrics.interrupted_usage_count.saturating_add(1);
                self.usage_terminal_count = self.usage_terminal_count.saturating_add(1);
            }
            UsageState::NotApplicable => {
                self.usage_terminal_count = self.usage_terminal_count.saturating_add(1);
            }
            UsageState::Pending => {}
        }
        if log.completed_at_ms > 0 && log.outcome != UsageOutcome::Pending {
            let elapsed = log.measured_end_to_end_ms();
            if elapsed > 0 {
                self.end_to_end_sum_ms = self.end_to_end_sum_ms.saturating_add(elapsed);
                self.end_to_end_count += 1;
            }
            self.upstream_sum_ms = self
                .upstream_sum_ms
                .saturating_add(log.upstream_duration_ms);
            self.completed_request_count = self.completed_request_count.saturating_add(1);
        }
        if let Some(first_token_ms) = log.first_token_ms {
            self.first_token_sum_ms = self.first_token_sum_ms.saturating_add(first_token_ms);
            self.first_token_count = self.first_token_count.saturating_add(1);
        }
        self.metrics.last_request_at_ms = Some(
            self.metrics
                .last_request_at_ms
                .map_or(log.started_at_ms, |last| last.max(log.started_at_ms)),
        );
    }

    fn finish(mut self) -> UsageMetrics {
        let terminal_outcome_count = self
            .metrics
            .success_count
            .saturating_add(self.metrics.failure_count);
        if terminal_outcome_count > 0 {
            self.metrics.success_rate =
                self.metrics.success_count as f64 / terminal_outcome_count as f64 * 100.0;
        }
        if self.usage_terminal_count > 0 {
            self.metrics.usage_coverage =
                self.metrics.observed_usage_count as f64 / self.usage_terminal_count as f64 * 100.0;
        }
        if self.end_to_end_count > 0 {
            self.metrics.average_end_to_end_ms =
                Some(self.end_to_end_sum_ms as f64 / self.end_to_end_count as f64);
        }
        if self.completed_request_count > 0 {
            self.metrics.average_upstream_ms =
                Some(self.upstream_sum_ms as f64 / self.completed_request_count as f64);
        }
        if self.first_token_count > 0 {
            self.metrics.average_first_token_ms =
                Some(self.first_token_sum_ms as f64 / self.first_token_count as f64);
        }
        self.metrics
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SurfaceUsage {
    pub app: AppKind,
    pub metrics: UsageMetrics,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceFailure {
    pub bundle_id: String,
    pub provider_name: String,
    pub reason: FailureReason,
    pub count: u64,
    pub last_at_ms: u128,
}

const SERVICE_FAILURE_LIMIT: usize = 50;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockedModel {
    pub model: Option<String>,
    pub count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockedCaller {
    pub share_id: String,
    pub share_name: Option<String>,
    pub reason: BlockReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<ShareOperation>,
    #[serde(skip)]
    pub(crate) last_block_by_app: BTreeMap<AppKind, u128>,
    pub user_email: String,
    pub limit: Option<u32>,
    pub count: u64,
    pub last_at_ms: u128,
    pub active: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<BlockedModel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omitted_model_count: Option<usize>,
    /// Distinct named models across the callers included in this share's alert.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert_model_count: Option<usize>,
    #[serde(skip)]
    pub(crate) model_counts: BTreeMap<Option<String>, (u64, BTreeSet<AppKind>)>,
    pub app: AppKind,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageOverview {
    pub blocked_callers: Vec<BlockedCaller>,
    pub omitted_blocked_caller_count: u64,
    pub service_failures: Vec<ServiceFailure>,
    pub omitted_service_failure_count: u64,
    pub metrics: UsageMetrics,
    pub surfaces: Vec<SurfaceUsage>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTrendPoint {
    pub start_ms: u128,
    pub end_ms: u128,
    pub metrics: UsageMetrics,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleSurfaceUsage {
    pub failing: Option<traffic::Failing>,
    /// Recovery evidence for service alerts; the page has no use for it.
    #[serde(skip)]
    pub last_good_ms: Option<u128>,
    pub app: AppKind,
    pub provider_id: String,
    pub provider_type: ProviderType,
    pub metrics: UsageMetrics,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderBundleUsage {
    pub bundle_id: String,
    pub provider_name: String,
    pub family_id: Option<String>,
    pub supported_apps: Vec<AppKind>,
    pub metrics: UsageMetrics,
    pub surfaces: Vec<BundleSurfaceUsage>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUsage {
    pub app: AppKind,
    pub actual_model: String,
    pub requested_models: Vec<String>,
    pub metrics: UsageMetrics,
}

/// Complete, untruncated breakdown using the overview's service reasons and
/// the four remaining failure classes. All keys are fixed by the classifier.
#[derive(Debug, Clone, Serialize)]
pub struct ClientFailureReasons {
    #[serde(flatten)]
    pub service: BTreeMap<FailureReason, u64>,
    pub stopped: u64,
    pub blocked: u64,
    pub rejected: u64,
    pub unknown: u64,
}

/// Usage of one agent client version. Client identity is self-reported by
/// request headers, so these rows are observation only.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientUsage {
    /// Family key, or [`UNRECORDED_CLIENT`].
    pub client_family: String,
    pub client_version: Option<String>,
    pub metrics: UsageMetrics,
    /// Terminal outcomes other than success, most frequent first.
    pub failure_outcomes: Vec<ValueFacet>,
    /// Most frequent failure kinds, at most five.
    pub failure_kinds: Vec<ValueFacet>,
    pub failure_reasons: ClientFailureReasons,
    pub last_success_at_ms: Option<u128>,
    pub last_failure_at_ms: Option<u128>,
}

#[derive(Debug, Clone, Default)]
struct ClientAccumulator {
    metrics: MetricsAccumulator,
    failure_outcomes: BTreeMap<String, u64>,
    failure_kinds: BTreeMap<String, u64>,
    service_failures: BTreeMap<FailureReason, u64>,
    last_success_at_ms: Option<u128>,
    last_failure_at_ms: Option<u128>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareUserUsage {
    pub user_email: String,
    pub metrics: UsageMetrics,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareUsage {
    pub share_id: String,
    pub share_name: Option<String>,
    pub share_slug: Option<String>,
    pub metrics: UsageMetrics,
    pub users: Vec<ShareUserUsage>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleFacet {
    pub bundle_id: String,
    pub provider_name: String,
    pub supported_apps: Vec<AppKind>,
    pub request_count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareFacet {
    pub share_id: String,
    pub share_name: Option<String>,
    pub share_slug: Option<String>,
    pub request_count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserFacet {
    pub user_email: String,
    pub request_count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFacet {
    pub app: AppKind,
    pub actual_model: String,
    pub request_count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ValueFacet {
    pub value: String,
    pub request_count: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageFacets {
    pub surfaces: Vec<ValueFacet>,
    pub bundles: Vec<BundleFacet>,
    pub shares: Vec<ShareFacet>,
    pub users: Vec<UserFacet>,
    pub models: Vec<ModelFacet>,
    pub outcomes: Vec<ValueFacet>,
    pub usage_states: Vec<ValueFacet>,
    pub clients: Vec<ValueFacet>,
}

#[derive(Debug, Clone)]
struct BundleAccumulator {
    provider_name: String,
    family_id: Option<String>,
    metadata_at_ms: u128,
    supported_apps: BTreeSet<AppKind>,
    metrics: MetricsAccumulator,
    surfaces: BTreeMap<AppKind, (String, ProviderType, u128, MetricsAccumulator)>,
}

#[derive(Debug, Clone)]
struct ShareAccumulator {
    share_name: Option<String>,
    share_slug: Option<String>,
    metadata_at_ms: u128,
    metrics: MetricsAccumulator,
    users: BTreeMap<String, MetricsAccumulator>,
}

/// One of up to four results in a dashboard read. Account for distinct
/// groups, including nested ones, and the retained strings. The estimates
/// are deliberately conservative for partially filled B-tree nodes.
#[derive(Debug, thiserror::Error)]
#[error("Usage report is too large. Narrow the time range or reduce the page size.")]
pub(crate) struct UsageReportLimit;

struct ReportBudget {
    remaining: usize,
}

impl Default for ReportBudget {
    fn default() -> Self {
        Self {
            remaining: crate::infra::resources::current().report_bytes,
        }
    }
}

impl ReportBudget {
    fn charge(&mut self, bytes: usize) -> anyhow::Result<()> {
        if self.remaining != usize::MAX {
            self.remaining = self.remaining.checked_sub(bytes).ok_or(UsageReportLimit)?;
        }
        Ok(())
    }

    fn replace(&mut self, previous: usize, next: usize) -> anyhow::Result<()> {
        self.remaining = self.remaining.saturating_add(previous);
        self.charge(next)
    }

    fn entry<'a, K: Ord, V>(
        &mut self,
        groups: &'a mut BTreeMap<K, V>,
        key: K,
        retained: usize,
    ) -> anyhow::Result<Entry<'a, K, V>> {
        let entry = groups.entry(key);
        if matches!(entry, Entry::Vacant(_)) {
            self.charge(64 + 2 * std::mem::size_of::<(K, V)>() + retained)?;
        }
        Ok(entry)
    }
}

fn optional_len(value: &Option<String>) -> usize {
    value.as_ref().map_or(0, String::len)
}

/// A dashboard request owns its filters and output. Multiple reports can
/// observe the same verified row without keeping another copy of history.
pub(crate) trait UsageReport: Send + 'static {
    type Output: Send + 'static;
    const INFERENCE_ONLY: bool;
    fn prepare(&mut self, _store: &UsageStore, _query: &UsageQuery) -> bool {
        true
    }
    fn push(&mut self, log: &UsageLog) -> anyhow::Result<()>;
    fn finish(self, query: &UsageQuery, store: &UsageStore) -> anyhow::Result<Self::Output>;
    fn observe(
        &mut self,
        _: &UsageStore,
        query: &UsageQuery,
        log: &UsageLog,
    ) -> anyhow::Result<()> {
        if (!Self::INFERENCE_ONLY || log.is_user_inference()) && query.matches(log) {
            self.push(log)?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct OverviewReport {
    codex_success: BTreeMap<(String, String), u128>,
    blocked: BTreeMap<(String, BlockReason, String, Option<ShareOperation>), BlockedCaller>,
    failures: BTreeMap<(String, FailureReason), (String, u64, u128)>,
    budget: ReportBudget,
    total: MetricsAccumulator,
    surfaces: BTreeMap<AppKind, MetricsAccumulator>,
}

impl UsageReport for OverviewReport {
    type Output = UsageOverview;
    const INFERENCE_ONLY: bool = false;

    fn observe(
        &mut self,
        _: &UsageStore,
        query: &UsageQuery,
        log: &UsageLog,
    ) -> anyhow::Result<()> {
        if !query.matches_scope(log) {
            return Ok(());
        }
        // A failure-only view still needs recovery evidence from the same scan.
        if log.app == AppKind::Codex
            && log.is_user_inference()
            && !log.is_health_check
            && log.outcome == UsageOutcome::Success
        {
            if let (Some(id), Some(email)) = (&log.share_id, &log.user_email) {
                let email = email.trim().to_ascii_lowercase();
                let retained = id.len() + email.len();
                let last = self
                    .budget
                    .entry(&mut self.codex_success, (id.clone(), email), retained)?
                    .or_default();
                *last = (*last).max(log.completed_at_ms);
            }
        }
        if query.matches_request(log) {
            self.push(log)?;
        }
        Ok(())
    }

    fn push(&mut self, log: &UsageLog) -> anyhow::Result<()> {
        if let Some(block) =
            share_block(log).filter(|_| failure_class(log) == Some(FailureClass::Blocked))
        {
            if let (Some(id), Some(email)) = (&log.share_id, &log.user_email) {
                let email = email.trim().to_ascii_lowercase();
                // A request counts once in metrics, once per denied operation in the breakdown.
                let operations = block
                    .operations
                    .iter()
                    .copied()
                    .map(Some)
                    .chain(block.operations.is_empty().then_some(None));
                for operation in operations {
                    let retained = 2 * (id.len() + email.len());
                    let row = self
                        .budget
                        .entry(
                            &mut self.blocked,
                            (id.clone(), block.reason, email.clone(), operation),
                            retained,
                        )?
                        .or_insert_with(|| BlockedCaller {
                            share_id: id.clone(),
                            share_name: None,
                            user_email: email.clone(),
                            operation,
                            last_block_by_app: BTreeMap::new(),
                            reason: block.reason,
                            count: 0,
                            limit: None,
                            last_at_ms: 0,
                            active: None,
                            models: Vec::new(),
                            omitted_model_count: None,
                            alert_model_count: None,
                            model_counts: BTreeMap::new(),
                            app: log.app,
                        });
                    row.count += 1;
                    if operation.is_some() {
                        let last = self
                            .budget
                            .entry(&mut row.last_block_by_app, log.app, 0)?
                            .or_default();
                        *last = (*last).max(log.completed_at_ms);
                    }
                    if block.reason == BlockReason::ModelNotAllowed {
                        let model = log
                            .requested_model
                            .clone()
                            .filter(|id| !id.trim().is_empty());
                        let retained = optional_len(&model);
                        let (count, apps) = self
                            .budget
                            .entry(&mut row.model_counts, model, retained + 128)?
                            .or_default();
                        *count += 1;
                        apps.insert(log.app);
                    }
                    if log.completed_at_ms >= row.last_at_ms {
                        self.budget.replace(
                            optional_len(&row.share_name),
                            optional_len(&log.share_name),
                        )?;
                        row.share_name.clone_from(&log.share_name);
                        row.limit = block.limit;
                        row.last_at_ms = log.completed_at_ms;
                        row.app = log.app;
                    }
                }
            }
        } else if is_failure(log) {
            if let Traffic::Failure(reason) = classify(log) {
                let (name, count, last) = self
                    .budget
                    .entry(
                        &mut self.failures,
                        (log.bundle_id.clone(), reason),
                        log.bundle_id.len(),
                    )?
                    .or_default();
                *count += 1;
                if log.completed_at_ms >= *last {
                    self.budget.replace(name.len(), log.provider_name.len())?;
                    *name = log.provider_name.clone();
                    *last = log.completed_at_ms;
                }
            }
        }
        self.total.push(log);
        self.surfaces.entry(log.app).or_default().push(log);
        Ok(())
    }

    fn finish(self, _: &UsageQuery, _: &UsageStore) -> anyhow::Result<UsageOverview> {
        let mut service_failures: Vec<_> = self
            .failures
            .into_iter()
            .map(
                |((bundle_id, reason), (provider_name, count, last_at_ms))| ServiceFailure {
                    bundle_id,
                    provider_name,
                    reason,
                    count,
                    last_at_ms,
                },
            )
            .collect();
        service_failures.sort_unstable_by(|a, b| {
            (b.count, b.last_at_ms)
                .cmp(&(a.count, a.last_at_ms))
                .then_with(|| (&a.bundle_id, a.reason).cmp(&(&b.bundle_id, b.reason)))
        });
        let omitted_service_failure_count = service_failures
            .iter()
            .skip(SERVICE_FAILURE_LIMIT)
            .map(|row| row.count)
            .sum();
        service_failures.truncate(SERVICE_FAILURE_LIMIT);
        let blocked_callers = self
            .blocked
            .into_iter()
            .map(|((id, _, email, _), mut row)| {
                // Codex advertises search on every turn by default. A later success
                // clears only that surface, never an explicit Claude tool request.
                if row.operation == Some(ShareOperation::WebSearch)
                    && row
                        .last_block_by_app
                        .get(&AppKind::Codex)
                        .is_some_and(|blocked| {
                            self.codex_success
                                .get(&(id, email))
                                .is_some_and(|success| success > blocked)
                        })
                {
                    row.last_block_by_app.remove(&AppKind::Codex);
                }
                if !row.model_counts.is_empty() {
                    let mut ranked: Vec<_> = row
                        .model_counts
                        .iter()
                        .filter(|(model, _)| model.is_some())
                        .collect();
                    ranked.sort_unstable_by_key(|(model, (count, _))| {
                        (std::cmp::Reverse(*count), *model)
                    });
                    row.omitted_model_count = Some(ranked.len().saturating_sub(3));
                    row.models = ranked
                        .into_iter()
                        .take(3)
                        .chain(row.model_counts.get_key_value(&None))
                        .map(|(model, (count, _))| BlockedModel {
                            model: model.clone(),
                            count: *count,
                        })
                        .collect();
                }
                row
            })
            .collect();
        Ok(UsageOverview {
            blocked_callers,
            omitted_blocked_caller_count: 0,
            service_failures,
            omitted_service_failure_count,
            metrics: self.total.finish(),
            surfaces: self
                .surfaces
                .into_iter()
                .map(|(app, metrics)| SurfaceUsage {
                    app,
                    metrics: metrics.finish(),
                })
                .collect(),
        })
    }
}

pub(crate) struct TrendsReport {
    window_ms: u128,
    buckets: BTreeMap<u128, MetricsAccumulator>,
}

impl TrendsReport {
    pub(crate) fn new(window_ms: u128) -> Self {
        Self {
            window_ms: window_ms.max(1),
            buckets: BTreeMap::new(),
        }
    }
}

impl UsageReport for TrendsReport {
    type Output = Vec<UsageTrendPoint>;
    const INFERENCE_ONLY: bool = false;
    fn push(&mut self, log: &UsageLog) -> anyhow::Result<()> {
        let start_ms = log.started_at_ms - (log.started_at_ms % self.window_ms);
        self.buckets.entry(start_ms).or_default().push(log);
        Ok(())
    }

    fn finish(self, query: &UsageQuery, _: &UsageStore) -> anyhow::Result<Self::Output> {
        let Self {
            window_ms,
            mut buckets,
        } = self;
        if !buckets.is_empty() {
            if let (Some(from_ms), Some(to_ms)) = (query.from_ms, query.to_ms) {
                let mut start_ms = from_ms - (from_ms % window_ms);
                while start_ms < to_ms {
                    buckets.entry(start_ms).or_default();
                    let next_ms = start_ms.saturating_add(window_ms);
                    if next_ms <= start_ms {
                        break;
                    }
                    start_ms = next_ms;
                }
            }
        }
        Ok(buckets
            .into_iter()
            .map(|(start_ms, metrics)| UsageTrendPoint {
                start_ms,
                end_ms: start_ms.saturating_add(window_ms),
                metrics: metrics.finish(),
            })
            .collect())
    }
}

#[derive(Default)]
pub(crate) struct FacetsReport {
    budget: ReportBudget,
    surfaces: BTreeMap<String, u64>,
    bundles: BTreeMap<String, (String, BTreeSet<AppKind>, u64, u128)>,
    shares: BTreeMap<String, (Option<String>, Option<String>, u64, u128)>,
    users: BTreeMap<String, u64>,
    models: BTreeMap<(AppKind, String), u64>,
    outcomes: BTreeMap<String, u64>,
    usage_states: BTreeMap<String, u64>,
    clients: BTreeMap<String, u64>,
}

impl UsageReport for FacetsReport {
    type Output = UsageFacets;
    const INFERENCE_ONLY: bool = true;
    fn push(&mut self, log: &UsageLog) -> anyhow::Result<()> {
        let Self {
            budget,
            surfaces,
            bundles,
            shares,
            users,
            models,
            outcomes,
            usage_states,
            clients,
        } = self;
        let family = client_family_key(log);
        *budget
            .entry(clients, family.to_owned(), family.len())?
            .or_default() += 1;
        *surfaces.entry(log.app.as_str().to_string()).or_default() += 1;
        let bundle = budget
            .entry(
                bundles,
                log.bundle_id.clone(),
                log.bundle_id.len() + log.provider_name.len() + 64,
            )?
            .or_insert_with(|| {
                (
                    log.provider_name.clone(),
                    log.supported_apps.iter().copied().collect(),
                    0,
                    log.started_at_ms,
                )
            });
        bundle.2 = bundle.2.saturating_add(1);
        if log.started_at_ms >= bundle.3 {
            budget.replace(bundle.0.len(), log.provider_name.len())?;
            bundle.0 = log.provider_name.clone();
            bundle.1 = log.supported_apps.iter().copied().collect();
            bundle.3 = log.started_at_ms;
        }
        if let Some(share_id) = log.share_id.as_deref() {
            let metadata = optional_len(&log.share_name) + optional_len(&log.share_slug);
            let share = budget
                .entry(shares, share_id.to_string(), share_id.len() + metadata)?
                .or_insert_with(|| {
                    (
                        log.share_name.clone(),
                        log.share_slug.clone(),
                        0,
                        log.started_at_ms,
                    )
                });
            share.2 = share.2.saturating_add(1);
            if log.started_at_ms >= share.3 {
                budget.replace(optional_len(&share.0) + optional_len(&share.1), metadata)?;
                share.0 = log.share_name.clone();
                share.1 = log.share_slug.clone();
                share.3 = log.started_at_ms;
            }
        }
        if let Some(email) = log.user_email.as_deref() {
            *budget
                .entry(users, email.to_string(), email.len())?
                .or_default() += 1;
        }
        let model = effective_model(log);
        *budget
            .entry(models, (log.app, model.to_string()), model.len())?
            .or_default() += 1;
        *outcomes
            .entry(log.outcome.as_str().to_string())
            .or_default() += 1;
        *usage_states
            .entry(log.usage_state.as_str().to_string())
            .or_default() += 1;
        Ok(())
    }
    fn finish(self, _: &UsageQuery, _: &UsageStore) -> anyhow::Result<Self::Output> {
        let Self {
            budget: _,
            surfaces,
            bundles,
            shares,
            users,
            models,
            outcomes,
            usage_states,
            clients,
        } = self;
        Ok(UsageFacets {
            surfaces: value_facets(surfaces),
            bundles: bundles
                .into_iter()
                .map(
                    |(bundle_id, (provider_name, supported_apps, request_count, _))| BundleFacet {
                        bundle_id,
                        provider_name,
                        supported_apps: supported_apps.into_iter().collect(),
                        request_count,
                    },
                )
                .collect(),
            shares: shares
                .into_iter()
                .map(
                    |(share_id, (share_name, share_slug, request_count, _))| ShareFacet {
                        share_id,
                        share_name,
                        share_slug,
                        request_count,
                    },
                )
                .collect(),
            users: users
                .into_iter()
                .map(|(user_email, request_count)| UserFacet {
                    user_email,
                    request_count,
                })
                .collect(),
            models: models
                .into_iter()
                .map(|((app, actual_model), request_count)| ModelFacet {
                    app,
                    actual_model,
                    request_count,
                })
                .collect(),
            outcomes: value_facets(outcomes),
            usage_states: value_facets(usage_states),
            clients: value_facets(clients),
        })
    }
}

// Same first page and sort keys as RequestsReport. Retain only fields
// needed by the collapsed card, never the request details or caller identity.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RecentShareRequest {
    started_at_ms: u128,
    end_to_end_duration_ms: u128,
    outcome: UsageOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure_class: Option<FailureClass>,
    #[serde(skip_serializing_if = "Option::is_none")]
    service_failure_reason: Option<FailureReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    share_block: Option<super::traffic::ShareBlock>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream_status: Option<String>,
}

impl RecentShareRequest {
    fn retained(&self) -> usize {
        optional_len(&self.failure_kind) + optional_len(&self.stream_status)
    }
}

#[derive(Default)]
pub(crate) struct RecentSharesReport {
    groups: BTreeMap<String, BTreeMap<(u128, String), RecentShareRequest>>,
    budget: ReportBudget,
}

impl UsageReport for RecentSharesReport {
    type Output = BTreeMap<String, Vec<RecentShareRequest>>;
    const INFERENCE_ONLY: bool = true;

    fn push(&mut self, log: &UsageLog) -> anyhow::Result<()> {
        let Some(id) = &log.share_id else {
            return Ok(());
        };
        let group = self
            .budget
            .entry(&mut self.groups, id.clone(), id.len())?
            .or_default();
        if group.len() == 10 {
            if group
                .first_key_value()
                .is_some_and(|((at, key), _)| (*at, key) >= (log.started_at_ms, &log.request_id))
            {
                return Ok(());
            }
            if let Some(((_, key), row)) = group.pop_first() {
                self.budget.replace(key.len() + row.retained(), 0)?;
            }
        } else {
            self.budget
                .charge(128 + std::mem::size_of::<RecentShareRequest>())?;
        }
        let failure_class = failure_class(log);
        let row = RecentShareRequest {
            started_at_ms: log.started_at_ms,
            end_to_end_duration_ms: log.measured_end_to_end_ms(),
            outcome: log.outcome,
            failure_class,
            service_failure_reason: match classify(log) {
                Traffic::Failure(reason) => Some(reason),
                _ => None,
            },
            share_block: if failure_class == Some(FailureClass::Blocked) {
                share_block(log)
            } else {
                None
            },
            failure_kind: log.failure_kind.clone(),
            stream_status: log.stream_status.clone(),
        };
        self.budget.charge(log.request_id.len() + row.retained())?;
        group.insert((log.started_at_ms, log.request_id.clone()), row);
        Ok(())
    }

    fn finish(self, _: &UsageQuery, _: &UsageStore) -> anyhow::Result<Self::Output> {
        Ok(self
            .groups
            .into_iter()
            .map(|(id, rows)| (id, rows.into_values().rev().collect()))
            .collect())
    }
}

type RequestPage = (Vec<UsageLog>, Option<String>, usize);

pub(crate) struct RequestsReport {
    cursor: Option<String>,
    anchor: Result<Option<(u128, String)>, UsageCursorError>,
    limit: usize,
    total: usize,
    indexed: bool,
    selected: BTreeMap<(u128, String), Option<Box<UsageLog>>>,
    budget: ReportBudget,
}

impl RequestsReport {
    pub(crate) fn new(cursor: Option<String>, limit: usize) -> Self {
        Self {
            cursor,
            anchor: Ok(None),
            limit,
            total: 0,
            selected: BTreeMap::new(),
            indexed: false,
            budget: ReportBudget::default(),
        }
    }
}

impl UsageReport for RequestsReport {
    type Output = Result<RequestPage, UsageCursorError>;
    const INFERENCE_ONLY: bool = true;

    fn prepare(&mut self, store: &UsageStore, query: &UsageQuery) -> bool {
        // A pinned read transaction lets us retain just the sort keys while
        // counting rows, then fetch the final page by request_id.
        self.indexed = store
            .history
            .as_ref()
            .is_some_and(|history| history.is_read_snapshot());
        self.anchor = self
            .cursor
            .as_deref()
            .map(|id| {
                store
                    .find_request(id)
                    .map_err(|_| UsageCursorError::Unavailable)?
                    .filter(|log| {
                        query.matches_user_request(log)
                            && (store.history.is_none()
                                || log.created_at_ms
                                    >= crate::infra::time::now_ms()
                                        .saturating_sub(super::store::USAGE_DETAIL_RETENTION_MS))
                    })
                    .map(|log| (log.started_at_ms, log.request_id))
                    .ok_or(UsageCursorError::NotFound)
            })
            .transpose();
        self.anchor.is_ok()
    }

    fn push(&mut self, log: &UsageLog) -> anyhow::Result<()> {
        let Ok(anchor) = &self.anchor else {
            return Ok(());
        };
        self.total = self.total.saturating_add(1);
        let key = (log.started_at_ms, log.request_id.as_str());
        if anchor
            .as_ref()
            .is_some_and(|(ts, id)| key >= (*ts, id.as_str()))
        {
            return Ok(());
        }
        if self.selected.len() <= self.limit
            || self
                .selected
                .first_key_value()
                .is_some_and(|((ts, id), _)| key > (*ts, id.as_str()))
        {
            if self.selected.len() > self.limit {
                if let Some(((_, old_id), saved)) = self.selected.pop_first() {
                    self.budget.replace(old_id.len(), 0)?;
                    if self.budget.remaining != usize::MAX {
                        if let Some(row) = saved {
                            self.budget
                                .replace(super::store::usage_log_bytes(&row), 0)?;
                        }
                    }
                }
            }
            self.budget.charge(log.request_id.len())?;
            if !self.indexed && self.budget.remaining != usize::MAX {
                self.budget.charge(super::store::usage_log_bytes(log))?;
            }
            self.selected.insert(
                (log.started_at_ms, log.request_id.clone()),
                (!self.indexed).then(|| Box::new(log.clone())),
            );
        }
        Ok(())
    }

    fn finish(mut self, _: &UsageQuery, store: &UsageStore) -> anyhow::Result<Self::Output> {
        if let Err(error) = self.anchor {
            return Ok(Err(error));
        }
        let has_more = self.selected.len() > self.limit;
        let mut items = Vec::with_capacity(self.limit.min(self.selected.len()));
        for ((_, id), saved) in self.selected.into_iter().rev().take(self.limit) {
            let log = match saved {
                Some(row) => *row,
                None => store
                    .find_request(&id)?
                    .ok_or_else(|| anyhow::anyhow!("Usage row missing in read snapshot"))?,
            };
            if self.indexed {
                self.budget.charge(super::store::usage_log_bytes(&log))?;
            }
            items.push(log);
        }
        let next = has_more
            .then(|| items.last().map(|log| log.request_id.clone()))
            .flatten();
        Ok(Ok((items, next, self.total)))
    }
}

#[derive(Default)]
pub(crate) struct ProviderBundlesReport {
    groups: BTreeMap<String, BundleAccumulator>,
    budget: ReportBudget,
    runtime: std::sync::Arc<ProviderRuntimeIndex>,
    streaks: BTreeMap<(AppKind, String), traffic::Streak>,
}

impl ProviderBundlesReport {
    pub(crate) fn new(runtime: std::sync::Arc<ProviderRuntimeIndex>) -> Self {
        Self {
            runtime,
            ..Default::default()
        }
    }
}

impl UsageReport for ProviderBundlesReport {
    type Output = Vec<ProviderBundleUsage>;
    const INFERENCE_ONLY: bool = false;

    fn observe(
        &mut self,
        store: &UsageStore,
        query: &UsageQuery,
        log: &UsageLog,
    ) -> anyhow::Result<()> {
        let continuous = query.share_id.is_none()
            && query.user_email.is_none()
            && query.actual_model.is_none()
            && query.outcome.is_none()
            && query.failure.is_none()
            && query.usage_state.is_none()
            && query.client_family.is_none();
        // Admission blocks belong in request history and the blocked
        // overview, never in the service's attempt totals or streaks.
        if matches!(
            log.failure_kind.as_deref(),
            Some("provider_requested_model_filtered" | "SHARE_CAPABILITY_DISABLED")
        ) || server_tool_unsupported(log.failure_kind.as_deref())
            || log
                .share_block
                .as_ref()
                .is_some_and(|b| b.reason == BlockReason::CapabilityDisabled)
        {
            return Ok(());
        }
        let matched = query.matches(log);
        if continuous
            && ((matched && log.is_user_inference())
                || (log.is_health_check
                    && query.app.is_none_or(|app| log.app == app)
                    && query.from_ms.is_none_or(|t| log.created_at_ms >= t)
                    && query.to_ms.is_none_or(|t| log.created_at_ms < t)))
        {
            self.budget
                .entry(
                    &mut self.streaks,
                    (log.app, log.provider_id.clone()),
                    log.provider_id.len() + 128,
                )?
                .or_insert_with(|| {
                    traffic::Streak::new(
                        store,
                        self.runtime.get(log.app, &log.provider_id).as_deref(),
                    )
                })
                .observe(log, &mut self.budget)?;
        }
        if !matched {
            return Ok(());
        }
        self.push(log)
    }

    fn push(&mut self, log: &UsageLog) -> anyhow::Result<()> {
        let budget = &mut self.budget;
        let metadata = log.provider_name.len() + optional_len(&log.family_id);
        let group = budget
            .entry(
                &mut self.groups,
                log.bundle_id.clone(),
                log.bundle_id.len() + metadata + 64,
            )?
            .or_insert_with(|| BundleAccumulator {
                provider_name: log.provider_name.clone(),
                family_id: log.family_id.clone(),
                metadata_at_ms: log.started_at_ms,
                supported_apps: log.supported_apps.iter().copied().collect(),
                metrics: MetricsAccumulator::default(),
                surfaces: BTreeMap::new(),
            });
        if log.started_at_ms >= group.metadata_at_ms {
            budget.replace(
                group.provider_name.len() + optional_len(&group.family_id),
                metadata,
            )?;
            group.provider_name = log.provider_name.clone();
            group.family_id = log.family_id.clone();
            group.supported_apps = log.supported_apps.iter().copied().collect();
            group.metadata_at_ms = log.started_at_ms;
        }
        group.metrics.push(log);
        budget
            .entry(&mut group.surfaces, log.app, log.provider_id.len())?
            .or_insert_with(|| {
                (
                    log.provider_id.clone(),
                    log.provider_type,
                    log.started_at_ms,
                    MetricsAccumulator::default(),
                )
            })
            .3
            .push(log);
        if let Some(surface) = group.surfaces.get_mut(&log.app) {
            if log.started_at_ms >= surface.2 {
                budget.replace(surface.0.len(), log.provider_id.len())?;
                surface.0 = log.provider_id.clone();
                surface.1 = log.provider_type;
                surface.2 = log.started_at_ms;
            }
        }
        Ok(())
    }

    fn finish(self, _: &UsageQuery, _: &UsageStore) -> anyhow::Result<Self::Output> {
        let mut streaks = self.streaks;
        let mut result = self
            .groups
            .into_iter()
            .map(|(bundle_id, group)| ProviderBundleUsage {
                bundle_id,
                provider_name: group.provider_name,
                family_id: group.family_id,
                supported_apps: group.supported_apps.into_iter().collect(),
                metrics: group.metrics.finish(),
                surfaces: group
                    .surfaces
                    .into_iter()
                    .map(|(app, (provider_id, provider_type, _, metrics))| {
                        let streak = streaks.remove(&(app, provider_id.clone()));
                        BundleSurfaceUsage {
                            last_good_ms: streak.as_ref().and_then(traffic::Streak::last_good_ms),
                            failing: streak.and_then(traffic::Streak::finish),
                            app,
                            provider_id,
                            provider_type,
                            metrics: metrics.finish(),
                        }
                    })
                    .collect(),
            })
            .collect::<Vec<_>>();
        result.sort_by(|left, right| {
            right
                .metrics
                .processed_tokens
                .cmp(&left.metrics.processed_tokens)
                .then(right.metrics.request_count.cmp(&left.metrics.request_count))
                .then(left.bundle_id.cmp(&right.bundle_id))
        });
        Ok(result)
    }
}

#[derive(Default)]
pub(crate) struct ModelsReport {
    groups: BTreeMap<(AppKind, String), (BTreeSet<String>, MetricsAccumulator)>,
    budget: ReportBudget,
}

impl UsageReport for ModelsReport {
    type Output = Vec<ModelUsage>;
    const INFERENCE_ONLY: bool = false;

    fn push(&mut self, log: &UsageLog) -> anyhow::Result<()> {
        let budget = &mut self.budget;
        let key = (log.app, effective_model(log).to_string());
        let retained = key.1.len();
        let group = budget.entry(&mut self.groups, key, retained)?.or_default();
        if let Some(requested_model) = log
            .requested_model
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            if group.0.insert(requested_model.to_string()) {
                budget.charge(128 + requested_model.len())?;
            }
        }
        group.1.push(log);
        Ok(())
    }

    fn finish(self, _: &UsageQuery, _: &UsageStore) -> anyhow::Result<Self::Output> {
        let mut result = self
            .groups
            .into_iter()
            .map(
                |((app, actual_model), (requested_models, metrics))| ModelUsage {
                    app,
                    actual_model,
                    requested_models: requested_models.into_iter().collect(),
                    metrics: metrics.finish(),
                },
            )
            .collect::<Vec<_>>();
        result.sort_by(|left, right| {
            right
                .metrics
                .processed_tokens
                .cmp(&left.metrics.processed_tokens)
                .then(right.metrics.request_count.cmp(&left.metrics.request_count))
                .then(left.app.cmp(&right.app))
                .then(left.actual_model.cmp(&right.actual_model))
        });
        Ok(result)
    }
}

#[derive(Default)]
pub(crate) struct SharesReport {
    groups: BTreeMap<String, ShareAccumulator>,
    budget: ReportBudget,
}

impl UsageReport for SharesReport {
    type Output = Vec<ShareUsage>;
    const INFERENCE_ONLY: bool = false;

    fn push(&mut self, log: &UsageLog) -> anyhow::Result<()> {
        let budget = &mut self.budget;
        let Some(share_id) = log.share_id.as_deref() else {
            return Ok(());
        };
        let metadata = optional_len(&log.share_name) + optional_len(&log.share_slug);
        let group = budget
            .entry(
                &mut self.groups,
                share_id.to_string(),
                share_id.len() + metadata,
            )?
            .or_insert_with(|| ShareAccumulator {
                share_name: log.share_name.clone(),
                share_slug: log.share_slug.clone(),
                metadata_at_ms: log.started_at_ms,
                metrics: MetricsAccumulator::default(),
                users: BTreeMap::new(),
            });
        if log.started_at_ms >= group.metadata_at_ms {
            budget.replace(
                optional_len(&group.share_name) + optional_len(&group.share_slug),
                metadata,
            )?;
            group.share_name = log.share_name.clone();
            group.share_slug = log.share_slug.clone();
            group.metadata_at_ms = log.started_at_ms;
        }
        group.metrics.push(log);
        if let Some(email) = log.user_email.as_deref() {
            budget
                .entry(&mut group.users, email.to_string(), email.len())?
                .or_default()
                .push(log);
        }
        Ok(())
    }

    fn finish(self, _: &UsageQuery, _: &UsageStore) -> anyhow::Result<Self::Output> {
        let mut result = self
            .groups
            .into_iter()
            .map(|(share_id, group)| {
                let mut users = group
                    .users
                    .into_iter()
                    .map(|(user_email, metrics)| ShareUserUsage {
                        user_email,
                        metrics: metrics.finish(),
                    })
                    .collect::<Vec<_>>();
                users.sort_by(|left, right| {
                    right
                        .metrics
                        .processed_tokens
                        .cmp(&left.metrics.processed_tokens)
                        .then(right.metrics.request_count.cmp(&left.metrics.request_count))
                        .then(left.user_email.cmp(&right.user_email))
                });
                ShareUsage {
                    share_id,
                    share_name: group.share_name,
                    share_slug: group.share_slug,
                    metrics: group.metrics.finish(),
                    users,
                }
            })
            .collect::<Vec<_>>();
        result.sort_by(|left, right| {
            right
                .metrics
                .processed_tokens
                .cmp(&left.metrics.processed_tokens)
                .then(right.metrics.request_count.cmp(&left.metrics.request_count))
                .then(left.share_id.cmp(&right.share_id))
        });
        Ok(result)
    }
}

#[derive(Default)]
pub(crate) struct ClientsReport {
    groups: BTreeMap<(String, Option<String>), ClientAccumulator>,
    budget: ReportBudget,
}

impl UsageReport for ClientsReport {
    type Output = Vec<ClientUsage>;
    const INFERENCE_ONLY: bool = true;

    fn push(&mut self, log: &UsageLog) -> anyhow::Result<()> {
        let budget = &mut self.budget;
        let key = (
            client_family_key(log).to_string(),
            log.client_version.clone().filter(|value| !value.is_empty()),
        );
        let retained = key.0.len() + optional_len(&key.1);
        let group = budget.entry(&mut self.groups, key, retained)?.or_default();
        group.metrics.push(log);
        match log.outcome {
            UsageOutcome::Pending => {}
            UsageOutcome::Success => {
                group.last_success_at_ms =
                    Some(group.last_success_at_ms.unwrap_or(0).max(log.started_at_ms));
            }
            outcome => {
                if let Traffic::Failure(reason) = classify(log) {
                    *budget
                        .entry(&mut group.service_failures, reason, 0)?
                        .or_default() += 1;
                }
                *group
                    .failure_outcomes
                    .entry(outcome.as_str().to_string())
                    .or_default() += 1;
                if let Some(kind) = log.failure_kind.as_deref().filter(|kind| !kind.is_empty()) {
                    *budget
                        .entry(&mut group.failure_kinds, kind.to_string(), kind.len())?
                        .or_default() += 1;
                }
                group.last_failure_at_ms =
                    Some(group.last_failure_at_ms.unwrap_or(0).max(log.started_at_ms));
            }
        }
        Ok(())
    }

    fn finish(self, _: &UsageQuery, _: &UsageStore) -> anyhow::Result<Self::Output> {
        let mut result = self
            .groups
            .into_iter()
            .map(|((client_family, client_version), group)| {
                let mut failure_kinds = ranked_facets(group.failure_kinds);
                failure_kinds.truncate(CLIENT_FAILURE_KIND_LIMIT);
                let metrics = group.metrics.finish();
                ClientUsage {
                    client_family,
                    client_version,
                    failure_reasons: ClientFailureReasons {
                        service: group.service_failures,
                        stopped: metrics.stopped_count,
                        blocked: metrics.blocked_count,
                        rejected: metrics.rejected_count,
                        unknown: metrics.unknown_failure_count,
                    },
                    metrics,
                    failure_outcomes: ranked_facets(group.failure_outcomes),
                    failure_kinds,
                    last_success_at_ms: group.last_success_at_ms,
                    last_failure_at_ms: group.last_failure_at_ms,
                }
            })
            .collect::<Vec<_>>();
        result.sort_by(|left, right| {
            right
                .metrics
                .request_count
                .cmp(&left.metrics.request_count)
                .then(left.client_family.cmp(&right.client_family))
                .then(right.client_version.cmp(&left.client_version))
        });
        Ok(result)
    }
}

impl UsageStore {
    pub(crate) fn report_selection<'a>(
        &self,
        queries: impl IntoIterator<Item = &'a UsageQuery>,
    ) -> anyhow::Result<super::history::UsageSelection> {
        let Some(history) = self.history.as_ref().filter(|h| h.is_read_snapshot()) else {
            return Ok(Default::default());
        };
        let mut from = u128::MAX;
        let mut to = 0;
        for query in queries {
            let (Some(start), Some(end)) = (query.from_ms, query.to_ms) else {
                return Ok(Default::default());
            };
            from = from.min(start);
            to = to.max(end);
        }
        if from >= to {
            return Ok(Default::default());
        }
        history.report_selection(from, to)
    }

    pub(crate) fn run_report<R: UsageReport>(
        &self,
        query: &UsageQuery,
        mut report: R,
    ) -> anyhow::Result<R::Output> {
        if report.prepare(self, query) {
            self.visit_logs(&self.report_selection([query])?, |log| {
                report.observe(self, query, log)
            })?;
        }
        report.finish(query, self)
    }

    pub fn query_overview(&self, query: &UsageQuery) -> anyhow::Result<UsageOverview> {
        self.run_report(query, OverviewReport::default())
    }

    pub fn query_trends(
        &self,
        query: &UsageQuery,
        window_ms: u128,
    ) -> anyhow::Result<Vec<UsageTrendPoint>> {
        self.run_report(query, TrendsReport::new(window_ms))
    }

    pub fn query_provider_bundles(
        &self,
        query: &UsageQuery,
        runtime: &ProviderRuntimeIndex,
    ) -> anyhow::Result<Vec<ProviderBundleUsage>> {
        self.run_report(
            query,
            ProviderBundlesReport::new(std::sync::Arc::new(runtime.clone())),
        )
    }

    pub fn query_models(&self, query: &UsageQuery) -> anyhow::Result<Vec<ModelUsage>> {
        self.run_report(query, ModelsReport::default())
    }

    pub fn query_shares(&self, query: &UsageQuery) -> anyhow::Result<Vec<ShareUsage>> {
        self.run_report(query, SharesReport::default())
    }

    pub fn query_facets(&self, query: &UsageQuery) -> anyhow::Result<UsageFacets> {
        self.run_report(query, FacetsReport::default())
    }

    /// User requests grouped by agent client family and version, busiest
    /// first. Supplemental records are excluded: they carry no client and
    /// would otherwise appear as an unrecorded client with no requests.
    pub fn query_clients(&self, query: &UsageQuery) -> anyhow::Result<Vec<ClientUsage>> {
        self.run_report(query, ClientsReport::default())
    }

    fn visit_query(
        &self,
        query: &UsageQuery,
        inference_only: bool,
        mut visitor: impl FnMut(&UsageLog) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        self.visit_logs(&self.report_selection([query])?, |log| {
            if query.matches(log) && (!inference_only || log.is_user_inference()) {
                visitor(log)?;
            }
            Ok(())
        })
    }

    pub fn query_requests(
        &self,
        query: &UsageQuery,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<RequestPage, UsageCursorError> {
        self.run_report(query, RequestsReport::new(cursor.map(str::to_owned), limit))
            .map_err(|error| {
                tracing::error!(%error,"read Usage request page failed");
                UsageCursorError::Unavailable
            })?
    }
}

fn effective_model(log: &UsageLog) -> &str {
    log.actual_model
        .as_deref()
        .filter(|value| !value.is_empty())
        .or(log
            .requested_model
            .as_deref()
            .filter(|value| !value.is_empty()))
        .or(log.model.as_deref().filter(|value| !value.is_empty()))
        .unwrap_or("unknown")
}

fn value_facets(values: BTreeMap<String, u64>) -> Vec<ValueFacet> {
    values
        .into_iter()
        .map(|(value, request_count)| ValueFacet {
            value,
            request_count,
        })
        .collect()
}

/// Facets ordered by count, most frequent first, then by value.
fn ranked_facets(values: BTreeMap<String, u64>) -> Vec<ValueFacet> {
    let mut facets = value_facets(values);
    facets.sort_by(|left, right| right.request_count.cmp(&left.request_count));
    facets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::usage::store::{TokenUsage, UsageLogContext, UsageModelMetadata};

    pub(super) fn usage_log(app: AppKind, request_id: &str, started_at_ms: u128) -> UsageLog {
        let mut log = UsageLog::new(
            app,
            "surface-provider".to_string(),
            "Bundle".to_string(),
            ProviderType::OpenRouter,
            200,
            20,
            UsageModelMetadata {
                actual_model: Some("actual-model".to_string()),
                ..UsageModelMetadata::default()
            },
            TokenUsage {
                input_tokens: Some(10),
                output_tokens: Some(5),
                cache_read_tokens: Some(3),
                cache_creation_tokens: Some(2),
                ..TokenUsage::default()
            },
        );
        log.bundle_id = "bundle".to_string();
        log.supported_apps = vec![AppKind::Claude, AppKind::Codex];
        log.apply_context(UsageLogContext {
            request_id: Some(request_id.to_string()),
            started_at_ms: Some(started_at_ms),
            completed_at_ms: Some(started_at_ms + 20),
            ..UsageLogContext::default()
        });
        log
    }

    #[test]
    fn estimated_tokens_count_without_closing_the_usage_gap() {
        let mut log = usage_log(AppKind::Codex, "estimate", 1000);
        log.usage_estimated = true;
        log.usage_state = UsageState::Missing;
        log.cache_read_tokens = None;
        log.cache_creation_tokens = None;
        let mut metrics = MetricsAccumulator::default();
        metrics.push(&log);
        let summary = metrics.finish();
        assert_eq!(
            (
                summary.processed_tokens,
                summary.fresh_input_tokens,
                summary.output_tokens
            ),
            (15, 10, 5)
        );
        assert_eq!(
            (
                summary.observed_usage_count,
                summary.missing_usage_on_success_count
            ),
            (0, 1)
        );
        assert!(missing_on_success(&log));
        assert_eq!(summary.usage_coverage, 0.0);
        let reference = UsageQuery {
            usage_state: Some(UsageStateFilter::ReportedTokens),
            ..Default::default()
        };
        assert!(!reference.matches(&log));
        log.usage_state = UsageState::Observed;
        assert!(!reference.matches(&log));
        log.usage_estimated = false;
        assert!(reference.matches(&log));
    }

    #[test]
    fn recent_share_requests_keep_each_first_page_in_request_order() {
        let mut report = RecentSharesReport::default();
        let query = UsageQuery::default();
        for at in [5, 7, 9, 11, 10, 8, 6, 4, 3, 2, 1] {
            let mut log = usage_log(AppKind::Codex, "test", at);
            log.share_id = Some("first".into());
            report
                .observe(&UsageStore::default(), &query, &log)
                .unwrap();
        }
        let mut other = usage_log(AppKind::Codex, "other", 1);
        other.share_id = Some("second".into());
        report
            .observe(&UsageStore::default(), &query, &other)
            .unwrap();
        let mut restarted = usage_log(AppKind::Codex, "restarted", 2);
        restarted.share_id = Some("second".into());
        restarted.failure_kind = Some("server_restarted".into());
        restarted.completed_at_ms = 77_484_856;
        restarted.end_to_end_duration_ms = 77_484_854;
        report
            .observe(&UsageStore::default(), &query, &restarted)
            .unwrap();
        let rows = report.finish(&query, &UsageStore::default()).unwrap();
        assert_eq!(rows["first"].len(), 10);
        assert_eq!(rows["first"][0].started_at_ms, 11);
        assert_eq!(rows["first"][9].started_at_ms, 2);
        assert_eq!(rows["second"].len(), 2);
        // Nobody measured the request a restart closed; the card must not show hours.
        assert_eq!(rows["second"][0].end_to_end_duration_ms, 0);
        assert!(rows["second"][1].end_to_end_duration_ms > 0);
    }

    #[test]
    fn openai_account_reports_utc_boundaries_coverage_and_cached_tokens() {
        let log = |id: &str, at: u128| {
            let mut log = usage_log(AppKind::Codex, id, at);
            log.profile_id = Some("codex.openai_api_key".into());
            log.actual_model = Some("text-model".into());
            log.usage_state = UsageState::Observed;
            log.cache_creation_tokens = None;
            log
        };
        let mut unpriced = log("unpriced", 201);
        unpriced.actual_model = Some("unknown".into());
        let mut probe = log("probe", 202);
        probe.is_health_check = true;
        let mut other = log("other", 203);
        other.profile_id = Some("codex.openai_oauth".into());
        let store = UsageStore {
            logs: vec![
                log("too-early", 99),
                log("month", 100),
                log("today", 200),
                unpriced,
                probe,
                other,
                log("future", 205),
            ],
            ..UsageStore::default()
        };
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/share-value-pricing-v1.json"
        ))
        .unwrap();
        let snapshot = serde_json::from_value(fixture["snapshot"].clone()).unwrap();
        let view = serde_json::to_value(
            store
                .openai_account_usage(100, 200, 204, Some(&snapshot))
                .unwrap(),
        )
        .unwrap();
        let row = &view["surface-provider"];
        assert_eq!(row["month"]["requests"], 3);
        assert_eq!(row["today"]["tokens"], 36);
        assert_eq!(row["today"]["pricedRequests"], 1);
        assert_eq!(row["today"]["estimatedUsd"], 0.0001059);
        let view =
            serde_json::to_value(store.openai_account_usage(100, 200, 204, None).unwrap()).unwrap();
        assert!(view["surface-provider"]["month"]["estimatedUsd"].is_null());
    }

    #[test]
    fn report_limits_count_distinct_keys_and_do_not_truncate_a_large_page() {
        let log = usage_log(AppKind::Claude, "request", 1);
        let mut facets = FacetsReport::default();
        facets.budget.remaining = 2048;
        for _ in 0..100 {
            facets.push(&log).unwrap();
        }
        let mut high_cardinality = log.clone();
        high_cardinality.user_email = Some("x".repeat(4096));
        assert!(facets
            .push(&high_cardinality)
            .unwrap_err()
            .is::<UsageReportLimit>());

        let mut page = RequestsReport::new(None, 50);
        page.budget.remaining = super::super::store::usage_log_bytes(&log) + log.request_id.len();
        page.push(&log).unwrap();
        high_cardinality.request_id = "other".into();
        assert!(page
            .push(&high_cardinality)
            .unwrap_err()
            .is::<UsageReportLimit>());
    }

    #[test]
    fn streaks_follow_completion_per_surface_and_require_unfiltered_history() {
        let mut store = UsageStore::default();
        let query = UsageQuery::default();
        let report = |store: &UsageStore, query: &UsageQuery| {
            store
                .query_provider_bundles(query, &Default::default())
                .unwrap()
                .remove(0)
                .surfaces
        };
        for (at, status) in [
            (70, 401),
            (20, 500),
            (10, 500),
            (40, 500),
            (30, 200),
            (50, 400),
            (80, 0),
        ] {
            let mut log = usage_log(AppKind::Claude, &at.to_string(), at);
            log.status_code = status;
            log.outcome = if status == 0 {
                UsageOutcome::Pending
            } else {
                UsageOutcome::from_status(status)
            };
            if status == 0 {
                log.completed_at_ms = 0;
            }
            store.logs.push(log);
        }
        assert!(report(&store, &query)[0].failing.is_none());
        let mut third = usage_log(AppKind::Claude, "third", 60);
        third.status_code = 502;
        third.outcome = UsageOutcome::UpstreamError;
        store.logs.push(third);
        store.logs.push(usage_log(AppKind::Codex, "other", 100));
        let rows = report(&store, &query);
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .find(|r| r.app == AppKind::Codex)
            .unwrap()
            .failing
            .is_none());
        let scoped = UsageQuery {
            app: Some(AppKind::Claude),
            bundle_id: Some("bundle".into()),
            ..Default::default()
        };
        let streak = report(&store, &scoped).remove(0).failing.unwrap();
        assert_eq!(
            (
                streak.count,
                streak.since_ms,
                streak.last_at_ms,
                streak.status_code
            ),
            (3, 60, 90, 401)
        );
        for filter in [
            UsageQuery {
                actual_model: Some("actual-model".into()),
                ..Default::default()
            },
            UsageQuery {
                client_family: Some(UNRECORDED_CLIENT.into()),
                ..Default::default()
            },
            UsageQuery {
                usage_state: Some(UsageStateFilter::Exact(UsageState::Observed)),
                ..Default::default()
            },
            UsageQuery {
                outcome: Some(OutcomeFilter::Failed),
                ..Default::default()
            },
            UsageQuery {
                from_ms: Some(50),
                ..Default::default()
            },
        ] {
            assert!(report(&store, &filter).iter().all(|s| s.failing.is_none()));
        }
        store.logs.push(usage_log(AppKind::Claude, "recover", 110));
        assert!(report(&store, &scoped)[0].failing.is_none());
    }

    #[test]
    fn bundle_groups_surfaces_without_duplicating_requests() {
        let mut older = usage_log(AppKind::Claude, "claude-request", 100);
        older.provider_name = "Old Bundle".to_string();
        older.share_name = Some("Old Share".to_string());
        older.share_slug = Some("old-share".to_string());
        older.share_id = Some("share".to_string());
        let mut newer = usage_log(AppKind::Codex, "codex-request", 200);
        newer.provider_name = "Current Bundle".to_string();
        newer.supported_apps = vec![AppKind::Codex];
        newer.share_name = Some("Current Share".to_string());
        newer.share_slug = Some("current-share".to_string());
        newer.share_id = Some("share".to_string());
        let store = UsageStore {
            logs: vec![older, newer],
            ..UsageStore::default()
        };

        let bundles = store
            .query_provider_bundles(&UsageQuery::default(), &Default::default())
            .unwrap();
        assert_eq!(bundles.len(), 1);
        assert_eq!(bundles[0].provider_name, "Current Bundle");
        assert_eq!(bundles[0].supported_apps, vec![AppKind::Codex]);
        assert_eq!(bundles[0].metrics.request_count, 2);
        assert_eq!(bundles[0].surfaces.len(), 2);
        assert_eq!(bundles[0].metrics.processed_tokens, 40);
        let shares = store.query_shares(&UsageQuery::default()).unwrap();
        assert_eq!(shares[0].share_name.as_deref(), Some("Current Share"));
        assert_eq!(shares[0].share_slug.as_deref(), Some("current-share"));
        let facets = store.query_facets(&UsageQuery::default()).unwrap();
        assert_eq!(facets.bundles[0].provider_name, "Current Bundle");
        assert_eq!(facets.bundles[0].supported_apps, vec![AppKind::Codex]);
        assert_eq!(
            facets.shares[0].share_name.as_deref(),
            Some("Current Share")
        );
    }

    #[test]
    fn supplemental_usage_adds_tokens_without_adding_requests() {
        let request = usage_log(AppKind::Codex, "request", 100);
        let mut supplemental = usage_log(AppKind::Codex, "compact", 110);
        supplemental.record_kind = UsageRecordKind::InternalSupplemental;
        supplemental.parent_request_id = Some(request.request_id.clone());
        let store = UsageStore {
            logs: vec![request, supplemental],
            ..UsageStore::default()
        };

        let overview = store.query_overview(&UsageQuery::default()).unwrap();
        assert_eq!(overview.metrics.request_count, 1);
        assert_eq!(overview.metrics.processed_tokens, 40);
        assert_eq!(overview.metrics.supplemental_tokens, 20);
    }

    #[test]
    fn time_range_is_half_open() {
        let store = UsageStore {
            logs: vec![
                usage_log(AppKind::Claude, "inside", 100),
                usage_log(AppKind::Claude, "outside", 200),
            ],
            ..UsageStore::default()
        };
        let overview = store
            .query_overview(&UsageQuery {
                from_ms: Some(100),
                to_ms: Some(200),
                ..UsageQuery::default()
            })
            .unwrap();
        assert_eq!(overview.metrics.request_count, 1);
    }

    #[test]
    fn trends_preserve_empty_windows_between_requests() {
        let store = UsageStore {
            logs: vec![
                usage_log(AppKind::Claude, "first", 100),
                usage_log(AppKind::Claude, "last", 250),
            ],
            ..UsageStore::default()
        };
        let query = UsageQuery {
            from_ms: Some(100),
            to_ms: Some(300),
            ..UsageQuery::default()
        };

        let trends = store.query_trends(&query, 50).unwrap();

        assert_eq!(
            trends
                .iter()
                .map(|point| (point.start_ms, point.metrics.request_count))
                .collect::<Vec<_>>(),
            vec![(100, 1), (150, 0), (200, 0), (250, 1)]
        );
    }

    fn failed(id: &str, at: u128, status: u16, kind: &str) -> UsageLog {
        let mut row = usage_log(AppKind::Claude, id, at);
        row.status_code = status;
        row.outcome = UsageOutcome::from_status(status);
        row.usage_state = UsageState::Missing;
        row.failure_kind = Some(kind.into());
        row
    }

    #[test]
    fn unknown_5xx_only_affect_streaks_and_response_failures_are_filterable() {
        for (code, status, reason, class) in [
            (
                "tokenswitch_forward_failed",
                502,
                "unknown",
                FailureClass::Unknown,
            ),
            (
                "upstream_response_invalid",
                404,
                "response",
                FailureClass::Service,
            ),
        ] {
            let mut store = UsageStore::default();
            let streak = |store: &UsageStore| {
                store
                    .query_provider_bundles(&UsageQuery::default(), &Default::default())
                    .unwrap()
                    .remove(0)
                    .surfaces
                    .remove(0)
                    .failing
            };
            for at in 1..=2 {
                store.logs.push(failed(&at.to_string(), at, status, code));
            }
            for (i, (s, k)) in [
                (502, "server_restarted"),
                (502, "client_cancelled"),
                (503, "memory_capacity"),
                (404, "tokenswitch_not_found"),
                (403, "tokenswitch_user_concurrency_limit_exceeded"),
            ]
            .into_iter()
            .enumerate()
            {
                store.logs.push(failed(k, 3 + i as u128, s, k));
            }
            assert!(streak(&store).is_none());
            store.logs.push(failed("third", 10, status, code));
            let failing = streak(&store).unwrap();
            assert_eq!(failing.count, 3);
            assert_eq!(serde_json::to_value(failing.reason).unwrap(), reason);
            let filter: FailureFilter = serde_json::from_value(serde_json::json!(reason)).unwrap();
            assert!(filter.matches(&store.logs[0]));
            assert_eq!(failure_class(&store.logs[0]), Some(class));
            let m = store
                .query_overview(&UsageQuery::default())
                .unwrap()
                .metrics;
            assert_eq!(
                m.failure_count,
                m.service_failure_count
                    + m.stopped_count
                    + m.rejected_count
                    + m.unknown_failure_count
                    + m.blocked_count
            );
            store.logs.push(usage_log(AppKind::Claude, "ok", 20));
            assert!(streak(&store).is_none());
        }
    }

    #[test]
    fn failure_counts_preserve_legacy_metrics_and_only_flag_missing_successes() {
        let mut logs = vec![
            failed("service", 10, 502, "upstream_connect_error"),
            failed("stopped", 11, 499, "client_cancelled"),
            failed("rejected", 12, 404, "tokenswitch_not_found"),
            failed("unknown", 13, 502, "tokenswitch_forward_failed"),
        ];
        for (index, state) in [
            UsageState::Observed,
            UsageState::Missing,
            UsageState::ParseError,
            UsageState::NotApplicable,
        ]
        .into_iter()
        .enumerate()
        {
            let mut log = usage_log(AppKind::Claude, state.as_str(), 14 + index as u128);
            log.usage_state = state;
            logs.push(log);
        }
        let store = UsageStore {
            logs,
            ..Default::default()
        };
        let query = UsageQuery::default();
        let m = store.query_overview(&query).unwrap().metrics;
        assert_eq!(
            (
                m.service_failure_count,
                m.stopped_count,
                m.rejected_count,
                m.unknown_failure_count
            ),
            (1, 1, 1, 1)
        );
        assert_eq!(
            m.failure_count,
            m.service_failure_count + m.stopped_count + m.rejected_count + m.unknown_failure_count
        );
        assert_eq!(m.missing_usage_on_success_count, 2);
        let mut old = serde_json::to_value(&m).unwrap();
        for key in [
            "serviceFailureCount",
            "stoppedCount",
            "blockedCount",
            "rejectedCount",
            "unknownFailureCount",
            "missingUsageOnSuccessCount",
        ] {
            old.as_object_mut().unwrap().remove(key).unwrap();
        }
        assert_eq!(
            old,
            serde_json::json!({
                "requestCount":8,"successCount":4,"failureCount":4,"pendingCount":0,
                "processedTokens":160,"freshInputTokens":80,"outputTokens":40,"cacheReadTokens":24,
                "cacheCreationTokens":16,"supplementalTokens":0,"observedUsageCount":1,
                "missingUsageCount":5,"parseErrorUsageCount":1,"interruptedUsageCount":0,
                "successRate":50.0,"usageCoverage":12.5,"averageEndToEndMs":20.0,
                "averageUpstreamMs":20.0,"averageFirstTokenMs":null,"lastRequestAtMs":17
            })
        );
        let query = UsageQuery {
            usage_state: Some(UsageStateFilter::MissingOnSuccess),
            ..query
        };
        let (rows, _, total) = store.query_requests(&query, None, 10).unwrap();
        assert_eq!(total, 2);
        assert_eq!(
            rows.iter()
                .map(|row| row.request_id.as_str())
                .collect::<Vec<_>>(),
            ["parse_error", "missing"]
        );
    }

    #[test]
    fn service_failures_merge_across_apps_sort_and_count_omitted_requests() {
        let mut logs = vec![failed("recent", 500, 504, "timeout")];
        for index in 0..=SERVICE_FAILURE_LIMIT {
            for app in [AppKind::Claude, AppKind::Codex] {
                let mut log = failed(&format!("{index}-{app:?}"), index as u128, 502, "network");
                log.bundle_id = index.to_string();
                log.app = app;
                logs.push(log);
            }
        }
        let mut newer = failed("newer", 100, 502, "network");
        newer.provider_name = "Renamed".into();
        newer.bundle_id = "0".into();
        logs.insert(0, newer);
        let store = UsageStore {
            logs,
            ..Default::default()
        };
        let query = UsageQuery::default();
        let overview = store.query_overview(&query).unwrap();
        assert_eq!(overview.service_failures.len(), SERVICE_FAILURE_LIMIT);
        assert_eq!(overview.omitted_service_failure_count, 3);
        let first = &overview.service_failures[0];
        assert_eq!(
            (first.count, first.last_at_ms, first.provider_name.as_str()),
            (3, 120, "Renamed")
        );
        assert_eq!(
            overview.service_failures[1].bundle_id,
            SERVICE_FAILURE_LIMIT.to_string()
        );
        let mut report = OverviewReport::default();
        report.budget.remaining = 1;
        assert!(report
            .push(&store.logs[0])
            .unwrap_err()
            .is::<UsageReportLimit>());
    }

    #[test]
    fn reason_filter_scopes_totals_pages_and_cursors_to_the_selected_bundle() {
        let mut other = failed("other", 5, 502, "network");
        other.bundle_id = "other".into();
        let store = UsageStore {
            logs: vec![
                failed("a", 1, 502, "network"),
                failed("b", 2, 502, "upstream_connect_error"),
                failed("timeout", 3, 504, "timeout"),
                failed("stop", 4, 499, "downstream_cancelled"),
                other,
            ],
            ..Default::default()
        };
        let mut query = UsageQuery {
            bundle_id: Some("bundle".into()),
            failure: Some(FailureFilter::Class(FailureClass::Service)),
            ..Default::default()
        };
        let overview = store.query_overview(&query).unwrap();
        assert_eq!(overview.service_failures.len(), 2);
        assert_eq!(overview.metrics.failure_count, 3);
        query.failure = Some(FailureFilter::Reason(FailureReason::Network));
        let (rows, cursor, total) = store.query_requests(&query, None, 1).unwrap();
        assert_eq!(
            (total, rows[0].request_id.as_str(), cursor.as_deref()),
            (2, "b", Some("b"))
        );
        let (rows, next, total) = store.query_requests(&query, cursor.as_deref(), 1).unwrap();
        assert_eq!((total, rows[0].request_id.as_str(), next), (2, "a", None));
        assert!(matches!(
            store.query_requests(&query, Some("timeout"), 1),
            Err(UsageCursorError::NotFound)
        ));
    }

    #[test]
    fn restart_gaps_and_unknown_times_do_not_enter_the_latency_denominator() {
        let mut old = usage_log(AppKind::Codex, "old", 100);
        old.completed_at_ms = 100 + 77_484_756;
        old.end_to_end_duration_ms = 77_484_756;
        old.usage_state = UsageState::Interrupted;
        old.outcome = UsageOutcome::Interrupted;
        old.failure_kind = Some("server_restarted".into());
        old.first_token_ms = Some(7);
        let old = serde_json::from_str(&serde_json::to_string(&old).unwrap()).unwrap();
        let mut totals = MetricsAccumulator::default();
        totals.push(&old);
        let mut unknown = usage_log(AppKind::Codex, "unknown", 200);
        unknown.end_to_end_duration_ms = 0;
        totals.push(&unknown);
        assert_eq!(totals.clone().finish().average_end_to_end_ms, None);
        for (kind, outcome, ms) in [
            (None, UsageOutcome::Success, 20),
            (Some("client_cancelled"), UsageOutcome::Interrupted, 40),
            (Some("timeout"), UsageOutcome::Timeout, 90),
            (Some("transport_error"), UsageOutcome::UpstreamError, 10),
        ] {
            let mut log = usage_log(AppKind::Codex, "real", 300);
            log.outcome = outcome;
            log.failure_kind = kind.map(str::to_owned);
            log.completed_at_ms = log.started_at_ms + ms;
            log.end_to_end_duration_ms = ms;
            totals.push(&log);
        }
        let metrics = totals.finish();
        assert_eq!(metrics.request_count, 6);
        assert_eq!(metrics.failure_count, 4);
        assert_eq!(metrics.average_end_to_end_ms, Some(40.0));
        assert_eq!(metrics.average_upstream_ms, Some(20.0));
        assert_eq!(metrics.average_first_token_ms, Some(7.0));
        assert_eq!(old.end_to_end_duration_ms, 77_484_756);
    }

    #[test]
    fn pending_requests_do_not_dilute_terminal_latency_or_usage_coverage() {
        let completed = usage_log(AppKind::Codex, "completed", 100);
        let mut pending = usage_log(AppKind::Codex, "pending", 200);
        pending.completed_at_ms = 0;
        pending.end_to_end_duration_ms = 0;
        pending.upstream_duration_ms = 0;
        pending.outcome = UsageOutcome::Pending;
        pending.usage_state = UsageState::Pending;
        pending.input_tokens = None;
        pending.output_tokens = None;
        pending.cache_read_tokens = None;
        pending.cache_creation_tokens = None;
        let store = UsageStore {
            logs: vec![completed, pending],
            ..UsageStore::default()
        };

        let overview = store.query_overview(&UsageQuery::default()).unwrap();

        assert_eq!(overview.metrics.request_count, 2);
        assert_eq!(overview.metrics.pending_count, 1);
        assert_eq!(overview.metrics.success_rate, 100.0);
        assert_eq!(overview.metrics.average_end_to_end_ms, Some(20.0));
        assert_eq!(overview.metrics.average_upstream_ms, Some(20.0));
        assert_eq!(overview.metrics.usage_coverage, 100.0);
    }

    #[test]
    fn request_pagination_rejects_a_cursor_outside_the_filtered_range() {
        let store = UsageStore {
            logs: vec![usage_log(AppKind::Codex, "request", 100)],
            ..UsageStore::default()
        };

        assert!(matches!(
            store.query_requests(&UsageQuery::default(), Some("missing"), 50),
            Err(UsageCursorError::NotFound)
        ));
    }

    fn client_log(request_id: &str, started_at_ms: u128, client: Option<(&str, &str)>) -> UsageLog {
        let mut log = usage_log(AppKind::Codex, request_id, started_at_ms);
        log.client_family = client.map(|(family, _)| family.to_string());
        log.client_version = client.map(|(_, version)| version.to_string());
        log
    }

    #[test]
    fn client_failure_reasons_match_overview_without_the_kind_limit() {
        let mut stream = failed("stream", 18, 502, "upstream_error");
        stream.stream_status = Some("timeout".into());
        let mut missing_kind = failed("no-kind", 19, 503, "upstream_error");
        missing_kind.failure_kind = None;
        missing_kind.bundle_id = "second".into();
        let mut logs = vec![
            failed("upstream", 10, 502, "upstream_error"),
            failed("timeout", 11, 504, "upstream_error"),
            failed("network", 12, 502, "upstream_connect_error"),
            failed("response", 13, 404, "upstream_response_invalid"),
            failed("stopped", 14, 499, "client_cancelled"),
            failed("blocked", 15, 403, "value_quota_exhausted"),
            failed("rejected", 16, 404, "tokenswitch_not_found"),
            failed("unknown", 17, 502, "tokenswitch_forward_failed"),
        ];
        for log in &mut logs {
            log.client_family = Some("codex".into());
        }
        logs.extend([
            stream,
            missing_kind,
            usage_log(AppKind::Claude, "success", 20),
        ]);
        let store = UsageStore {
            logs,
            ..Default::default()
        };
        let query = UsageQuery::default();
        let overview = store.query_overview(&query).unwrap();
        let clients = store.query_clients(&query).unwrap();
        assert_eq!(clients.len(), 2);
        assert_eq!(clients[0].failure_kinds.len(), CLIENT_FAILURE_KIND_LIMIT);
        let mut actual = BTreeMap::<String, u64>::new();
        for client in clients {
            let reasons = serde_json::to_value(&client.failure_reasons).unwrap();
            let mut total = 0u64;
            for (reason, count) in reasons.as_object().unwrap() {
                let count = count.as_u64().unwrap();
                *actual.entry(reason.clone()).or_default() += count;
                total += count;
            }
            assert_eq!(total, client.metrics.failure_count);
        }
        let metrics = overview.metrics;
        let mut expected = BTreeMap::from([
            ("stopped".to_owned(), metrics.stopped_count),
            ("blocked".to_owned(), metrics.blocked_count),
            ("rejected".to_owned(), metrics.rejected_count),
            ("unknown".to_owned(), metrics.unknown_failure_count),
        ]);
        for row in overview.service_failures {
            let reason = serde_json::to_value(row.reason).unwrap();
            *expected
                .entry(reason.as_str().unwrap().to_owned())
                .or_default() += row.count;
        }
        assert_eq!(actual, expected);
        assert_eq!(actual["upstream"], 2);
        assert_eq!(actual["timeout"], 2);
        assert_eq!(actual.values().sum::<u64>(), metrics.failure_count);
        assert_eq!(metrics.failure_count, 10);
    }

    #[test]
    fn clients_group_by_family_and_version_with_failure_breakdown() {
        let workbuddy = Some(("workbuddy", "5.11.3"));
        let mut rejected = client_log("rejected", 300, workbuddy);
        rejected.outcome = UsageOutcome::ClientError;
        rejected.failure_kind = Some("upstream_policy_rejected".to_string());
        let mut timeout = client_log("timeout", 400, workbuddy);
        timeout.outcome = UsageOutcome::Timeout;
        let mut supplemental = client_log("supplemental", 500, None);
        supplemental.record_kind = UsageRecordKind::InternalSupplemental;
        let store = UsageStore {
            logs: vec![
                client_log("ok", 100, workbuddy),
                rejected,
                timeout,
                client_log("codex", 200, Some(("codex", "0.175.0"))),
                client_log("old", 50, None),
                supplemental,
            ],
            ..UsageStore::default()
        };

        let clients = store.query_clients(&UsageQuery::default()).unwrap();

        assert_eq!(
            clients
                .iter()
                .map(|row| (
                    row.client_family.as_str(),
                    row.client_version.as_deref(),
                    row.metrics.request_count
                ))
                .collect::<Vec<_>>(),
            vec![
                ("workbuddy", Some("5.11.3"), 3),
                ("codex", Some("0.175.0"), 1),
                (UNRECORDED_CLIENT, None, 1),
            ]
        );
        let workbuddy = &clients[0];
        assert_eq!(workbuddy.metrics.failure_count, 2);
        assert_eq!(
            workbuddy
                .failure_outcomes
                .iter()
                .map(|facet| facet.value.as_str())
                .collect::<Vec<_>>(),
            vec!["client_error", "timeout"]
        );
        assert_eq!(workbuddy.failure_kinds.len(), 1);
        assert_eq!(workbuddy.failure_kinds[0].value, "upstream_policy_rejected");
        assert_eq!(workbuddy.last_success_at_ms, Some(100));
        assert_eq!(workbuddy.last_failure_at_ms, Some(400));
    }

    #[test]
    fn client_filter_and_facet_treat_missing_family_as_unrecorded() {
        let store = UsageStore {
            logs: vec![
                client_log("codex", 100, Some(("codex", "0.175.0"))),
                client_log("old", 200, None),
            ],
            ..UsageStore::default()
        };

        let facets = store.query_facets(&UsageQuery::default()).unwrap();
        assert_eq!(
            facets
                .clients
                .iter()
                .map(|facet| (facet.value.as_str(), facet.request_count))
                .collect::<Vec<_>>(),
            vec![("codex", 1), (UNRECORDED_CLIENT, 1)]
        );
        for (family, expected) in [("codex", "codex"), (UNRECORDED_CLIENT, "old")] {
            let (page, _, total) = store
                .query_requests(
                    &UsageQuery {
                        client_family: Some(family.to_string()),
                        ..UsageQuery::default()
                    },
                    None,
                    50,
                )
                .unwrap();
            assert_eq!(total, 1, "{family}");
            assert_eq!(page[0].request_id, expected);
        }
    }
}
