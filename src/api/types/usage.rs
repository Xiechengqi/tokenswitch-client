use crate::domain::providers::model::{AppKind, ProviderType};
use crate::domain::usage::query::{
    ClientUsage, ModelUsage, OutcomeFilter, ProviderBundleUsage, ShareUsage, UsageFacets,
    UsageOverview, UsageStateFilter, UsageTrendPoint,
};
use crate::domain::usage::store::UsageLog;
use crate::domain::usage::traffic::{failure_class, FailureClass, FailureFilter};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct UsageQueryParams {
    #[serde(default)]
    pub(in crate::api) from_ms: Option<u64>,
    #[serde(default)]
    pub(in crate::api) to_ms: Option<u64>,
    #[serde(default)]
    pub(in crate::api) app: Option<AppKind>,
    #[serde(default)]
    pub(in crate::api) bundle_id: Option<String>,
    #[serde(default)]
    pub(in crate::api) share_id: Option<String>,
    #[serde(default)]
    pub(in crate::api) user_email: Option<String>,
    #[serde(default)]
    pub(in crate::api) actual_model: Option<String>,
    #[serde(default)]
    pub(in crate::api) outcome: Option<OutcomeFilter>,
    #[serde(default)]
    pub(in crate::api) failure: Option<FailureFilter>,
    #[serde(default)]
    pub(in crate::api) usage_state: Option<UsageStateFilter>,
    #[serde(default)]
    pub(in crate::api) client_family: Option<String>,
    #[serde(default)]
    pub(in crate::api) window_ms: Option<u64>,
    #[serde(default)]
    pub(in crate::api) cursor: Option<String>,
    #[serde(default)]
    pub(in crate::api) limit: Option<usize>,
    #[serde(default)]
    pub(in crate::api) recent: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct UsageResponseMeta {
    pub(in crate::api) from_ms: u128,
    pub(in crate::api) to_ms: u128,
    pub(in crate::api) generated_at_ms: u128,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct UsageDataResponse<T> {
    pub(in crate::api) data: T,
    pub(in crate::api) meta: UsageResponseMeta,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api) scan_ms: Option<u128>,
}

impl<T> UsageDataResponse<T> {
    pub(in crate::api) fn report(data: T, meta: UsageResponseMeta, scan_ms: u128) -> Self {
        Self {
            data,
            meta,
            scan_ms: Some(scan_ms),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct UsageRequestPageMeta {
    pub(in crate::api) from_ms: u128,
    pub(in crate::api) to_ms: u128,
    pub(in crate::api) generated_at_ms: u128,
    pub(in crate::api) total: usize,
    pub(in crate::api) next_cursor: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct UsageRequestView {
    #[serde(flatten)]
    log: UsageLog,
    failure_class: Option<FailureClass>,
    #[serde(skip_serializing_if = "Option::is_none")]
    share_block: Option<crate::domain::usage::traffic::ShareBlock>,
    service_failure_reason: Option<crate::domain::usage::traffic::FailureReason>,
}

impl From<UsageLog> for UsageRequestView {
    fn from(mut log: UsageLog) -> Self {
        log.fallback_receipt = None;
        log.end_to_end_duration_ms = log.measured_end_to_end_ms();
        use crate::domain::usage::traffic::{classify, Traffic};
        let service_failure_reason = match classify(&log) {
            Traffic::Failure(reason) => Some(reason),
            _ => None,
        };
        let failure_class = failure_class(&log);
        Self {
            failure_class,
            share_block: if failure_class == Some(FailureClass::Blocked) {
                crate::domain::usage::traffic::share_block(&log)
            } else {
                None
            },
            log,
            service_failure_reason,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct UsageRequestPageResponse {
    pub(in crate::api) data: Vec<UsageRequestView>,
    pub(in crate::api) meta: UsageRequestPageMeta,
    pub(in crate::api) scan_ms: u128,
}

pub(in crate::api) type UsageOverviewResponse = UsageDataResponse<UsageOverview>;
pub(in crate::api) type UsageTrendsResponse = UsageDataResponse<Vec<UsageTrendPoint>>;
pub(in crate::api) type UsageFacetsResponse = UsageDataResponse<UsageFacets>;
pub(in crate::api) type UsageProviderBundlesResponse = UsageDataResponse<Vec<ProviderBundleUsage>>;
pub(in crate::api) type UsageModelsResponse = UsageDataResponse<Vec<ModelUsage>>;
pub(in crate::api) type UsageSharesResponse = UsageDataResponse<Vec<ShareUsage>>;
pub(in crate::api) type UsageClientsResponse = UsageDataResponse<Vec<ClientUsage>>;
pub(in crate::api) type UsageRequestDetailResponse = UsageDataResponse<UsageRequestView>;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct UsageRouterSyncRetryResponse {
    pub(in crate::api) ok: bool,
    pub(in crate::api) attempted: usize,
    pub(in crate::api) synced: usize,
    pub(in crate::api) failed: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct ProviderLimitsQuery {
    #[serde(default)]
    pub(in crate::api) app: Option<AppKind>,
    #[serde(default)]
    pub(in crate::api) provider_id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct ProviderLimitsResponse {
    pub(in crate::api) ok: bool,
    pub(in crate::api) limits: Vec<ProviderLimitStatusView>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct ProviderLimitResponse {
    pub(in crate::api) ok: bool,
    pub(in crate::api) limit: ProviderLimitStatusView,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct ProviderLimitStatusView {
    pub(in crate::api) app: AppKind,
    pub(in crate::api) provider_id: String,
    pub(in crate::api) provider_name: String,
    pub(in crate::api) provider_type: ProviderType,
    pub(in crate::api) account_id: Option<String>,
    pub(in crate::api) account_email: Option<String>,
    pub(in crate::api) account_quota_percent: Option<f64>,
    pub(in crate::api) account_quota_refreshed_at: Option<i64>,
    pub(in crate::api) account_last_refresh_error: Option<String>,
    pub(in crate::api) shares: Vec<ShareLimitStatusView>,
    pub(in crate::api) warnings: Vec<String>,
    pub(in crate::api) blocked: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct ShareLimitStatusView {
    pub(in crate::api) share_id: String,
    pub(in crate::api) share_name: String,
    pub(in crate::api) status: String,
    pub(in crate::api) enabled: bool,
    pub(in crate::api) token_limit: Option<u64>,
    pub(in crate::api) tokens_used: u64,
    pub(in crate::api) parallel_limit: Option<u32>,
    pub(in crate::api) expires_at: Option<i64>,
    pub(in crate::api) token_exceeded: bool,
    pub(in crate::api) expired: bool,
    pub(in crate::api) blocked: bool,
    pub(in crate::api) warnings: Vec<String>,
}
