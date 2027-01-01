use super::*;
use crate::domain::accounts::store::{
    active_account_usage_block, AccountStore, AccountUsageBlockKind,
};
use crate::domain::providers::runtime::authoritative_managed_account;
use crate::domain::usage::query::{
    FacetsReport, OverviewReport, RecentSharesReport, RequestsReport, TrendsReport, UsageOverview,
    UsageQuery, UsageReport, UsageReportLimit,
};
use crate::domain::usage::store::{UsageLog, UsageStore};
use crate::infra::{resident_memory, resources};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{oneshot, Mutex, OwnedSemaphorePermit, Semaphore};

const DEFAULT_USAGE_RANGE_MS: u128 = 24 * 60 * 60 * 1_000;
const MAX_USAGE_RANGE_MS: u128 = 32 * 24 * 60 * 60 * 1_000;
const DEFAULT_USAGE_REQUEST_LIMIT: usize = 50;
const MAX_USAGE_REQUEST_LIMIT: usize = 200;
const MAX_USAGE_TREND_POINTS: u128 = 2_000;

// Only already-authorized requests on the same ServerState share a read
// transaction. Every request retains its own filter, time bounds and cursor.
pub(crate) struct DashboardQueue {
    slots: Arc<Semaphore>,
    pending: Mutex<Vec<Box<dyn DashboardTask>>>,
}

impl std::fmt::Debug for DashboardQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DashboardQueue")
            .field("slots", &self.slots.available_permits())
            .finish()
    }
}

impl Default for DashboardQueue {
    fn default() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(resources::limits().reports)),
            pending: Mutex::new(Vec::new()),
        }
    }
}

trait DashboardTask: Send {
    fn query(&self) -> &UsageQuery;
    fn closed(&self) -> bool;
    fn prepare(&mut self, usage: &UsageStore) -> bool;
    fn observe(&mut self, log: &UsageLog);
    fn complete(self: Box<Self>, usage: &UsageStore);
}

struct DashboardItem<R: UsageReport> {
    query: UsageQuery,
    report: R,
    sender: oneshot::Sender<anyhow::Result<R::Output>>,
    error: Option<anyhow::Error>,
    _slot: Arc<OwnedSemaphorePermit>,
}

impl<R: UsageReport> DashboardTask for DashboardItem<R> {
    fn query(&self) -> &UsageQuery {
        &self.query
    }

    fn closed(&self) -> bool {
        self.sender.is_closed()
    }

    fn prepare(&mut self, usage: &UsageStore) -> bool {
        self.report.prepare(usage, &self.query)
    }

    fn observe(&mut self, log: &UsageLog) {
        if self.error.is_none() {
            self.error = self.report.observe(&self.query, log).err();
        }
    }

    fn complete(self: Box<Self>, usage: &UsageStore) {
        if !self.closed() {
            let result = match self.error {
                Some(error) => Err(error),
                None => self.report.finish(&self.query, usage),
            };
            let _ = self.sender.send(result);
        }
    }
}

fn dashboard_error(error: anyhow::Error) -> ApiError {
    if error.is::<UsageReportLimit>() {
        let mut error = ApiError::bad_request(error.to_string());
        error.code = Some("usage_report_too_large");
        error.retryable = Some(false);
        return error;
    }
    ApiError::internal(error)
}

fn dashboard_busy() -> ApiError {
    let mut error = ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "Usage dashboard is busy");
    error.code = Some("usage_dashboard_busy");
    error.retryable = Some(true);
    error.retry_after_seconds = Some(1);
    error
}

impl DashboardQueue {
    fn slot(&self) -> Result<Arc<OwnedSemaphorePermit>, ApiError> {
        let permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| dashboard_busy())?;
        // Slow readers retain slots through the last response byte. A live
        // quota cut reduces admission without cancelling those responses.
        let withheld = resources::limits()
            .reports
            .saturating_sub(resources::current().reports);
        if self.slots.available_permits() < withheld {
            return Err(dashboard_busy());
        }
        Ok(Arc::new(permit))
    }

    fn scan(usage: &UsageStore, mut tasks: Vec<Box<dyn DashboardTask>>) -> anyhow::Result<()> {
        tasks.retain(|task| !task.closed());
        if tasks.is_empty() {
            return Ok(());
        }
        let mut needs_scan = false;
        for task in &mut tasks {
            needs_scan |= task.prepare(usage);
        }
        if needs_scan {
            let bounds = usage.report_selection(tasks.iter().map(|task| task.query()))?;
            usage.visit_logs(&bounds, |log| {
                for task in &mut tasks {
                    task.observe(log);
                }
                Ok(())
            })?;
        }
        for task in tasks {
            task.complete(usage);
        }
        Ok(())
    }

    async fn collect(state: ServerState, permit: resources::Permit) {
        tokio::time::sleep(Duration::from_millis(
            8 / resources::current().workers.min(8) as u64,
        ))
        .await;
        let tasks = std::mem::take(&mut *state.usage_dashboard.pending.lock().await);
        if let Err(error) = state
            .query_usage(move |usage| {
                let _permit = permit;
                Self::scan(usage, tasks)
            })
            .await
        {
            tracing::error!(%error, "read Usage dashboard failed");
        }
    }
}

// A stalled browser may hold response bytes after SQLite has finished.
// Keep its slot, but release the shared query worker so writes can proceed.
pub(in crate::api) struct DashboardReply<T>(T, Arc<OwnedSemaphorePermit>);

struct DashboardBytes {
    buffer: Vec<u8>,
    _slot: Arc<OwnedSemaphorePermit>,
    _bytes: resident_memory::ResidentMemoryReservation,
}

impl AsRef<[u8]> for DashboardBytes {
    fn as_ref(&self) -> &[u8] {
        &self.buffer
    }
}

impl<T: serde::Serialize> IntoResponse for DashboardReply<T> {
    fn into_response(self) -> Response {
        self.with_limit(resources::current().report_bytes)
    }
}

impl<T: serde::Serialize> DashboardReply<T> {
    fn with_limit(self, limit: usize) -> Response {
        let slot = self.1;
        let Some(size) = resident_memory::serialized_json_bytes(&self.0, limit) else {
            return dashboard_error(UsageReportLimit.into()).into_response();
        };
        let Some(bytes) = resident_memory::process_resident_memory().reserve(size) else {
            return dashboard_busy().into_response();
        };
        let mut buffer = Vec::with_capacity(size);
        if let Err(error) = serde_json::to_writer(&mut buffer, &self.0) {
            return ApiError::internal(error).into_response();
        }
        let body = bytes::Bytes::from_owner(DashboardBytes {
            buffer,
            _slot: slot,
            _bytes: bytes,
        });
        ([(header::CONTENT_TYPE, "application/json")], body).into_response()
    }
}

async fn dashboard_report<R: UsageReport>(
    state: &ServerState,
    query: UsageQuery,
    report: R,
) -> Result<DashboardReply<R::Output>, ApiError> {
    let queue = &state.usage_dashboard;
    let slot = queue.slot()?;
    let (sender, receiver) = oneshot::channel();
    {
        let mut pending = queue.pending.lock().await;
        if pending.is_empty() {
            let permit =
                resources::start(resources::Work::Dashboard).map_err(|_| dashboard_busy())?;
            // Detach from the first HTTP caller so its cancellation cannot
            // strand the other callers or free capacity during a SQLite read.
            tokio::spawn(DashboardQueue::collect(state.clone(), permit));
        }
        pending.push(Box::new(DashboardItem {
            query,
            report,
            sender,
            error: None,
            _slot: slot.clone(),
        }));
    }
    receiver
        .await
        .map_err(|_| ApiError::internal("Usage history is unavailable"))?
        .map(|data| DashboardReply(data, slot))
        .map_err(dashboard_error)
}

async fn other_dashboard_report<T: Send + 'static>(
    state: &ServerState,
    report: impl FnOnce(&UsageStore) -> anyhow::Result<T> + Send + 'static,
) -> Result<DashboardReply<T>, ApiError> {
    let slot = state.usage_dashboard.slot()?;
    let permit = resources::start(resources::Work::Dashboard).map_err(|_| dashboard_busy())?;
    state
        .query_usage(move |usage| {
            let _permit = permit;
            report(usage).map(|data| DashboardReply(data, slot))
        })
        .await
        .map_err(dashboard_error)
}

struct UsageNames<'a> {
    bundles: HashMap<&'a str, &'a String>,
    shares: HashMap<&'a str, &'a String>,
}

impl UsageNames<'_> {
    fn bundle(&self, id: &str, name: &mut String) {
        if let Some(current) = self.bundles.get(id) {
            name.clone_from(current);
        }
    }

    fn share(&self, id: &str, name: &mut Option<String>) {
        if let Some(&current) = self.shares.get(id) {
            *name = Some(current.clone());
        }
    }

    fn request(&self, log: &mut UsageLog) {
        self.bundle(&log.bundle_id, &mut log.provider_name);
        if let Some(id) = &log.share_id {
            self.share(id, &mut log.share_name);
        }
    }
}

// Match the Share card: multiple App bindings can point at one service.
// A standalone Share or an ambiguous binding keeps the Share's own name.
fn usage_share_name<'a>(share: &'a Share, bundles: &HashMap<&str, &'a String>) -> &'a String {
    let own = share
        .display_name
        .as_ref()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(&share.id);
    if share.bindings.is_empty() {
        return bundles
            .get(share.provider_id.as_str())
            .copied()
            .unwrap_or(own);
    }
    let mut matches = share
        .bindings
        .iter()
        .filter_map(|binding| bundles.get_key_value(binding.provider_id.as_str()));
    match matches.next() {
        Some((id, &name)) if matches.all(|(other, _)| other == id) => name,
        _ => own,
    }
}

// Use one workspace snapshot for both names. Missing IDs keep the logged name.
// Only the returned rows change, never the accounting or export records.
async fn resolve_usage_names(state: &ServerState, apply: impl FnOnce(&UsageNames<'_>)) {
    let providers = state.providers.read().await;
    let shares = state.shares.read().await;
    let bundles = providers
        .providers
        .iter()
        .filter(|stored| stored.has_current_client_profile())
        .filter_map(|stored| {
            crate::domain::providers::bundle::bundle_id(&stored.provider)
                .map(|id| (id, &stored.provider.name))
        })
        .collect();
    let shares = shares
        .shares
        .iter()
        .filter(|share| share.status != "deleted")
        .map(|share| (share.id.as_str(), usage_share_name(share, &bundles)))
        .collect();
    apply(&UsageNames { bundles, shares });
}

pub(in crate::api) async fn usage_overview(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(params): Query<UsageQueryParams>,
) -> Result<DashboardReply<UsageOverviewResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let (query, meta) = usage_query(params)?;
    let DashboardReply(mut data, slot) =
        dashboard_report(&state, query, OverviewReport::default()).await?;
    if !data.blocked_callers.is_empty() {
        resolve_blocked_callers(&mut data, &state, now_ms() as i64).await;
    }
    resolve_usage_names(&state, |names| {
        for row in &mut data.service_failures {
            names.bundle(&row.bundle_id, &mut row.provider_name);
        }
        for row in &mut data.blocked_callers {
            names.share(&row.share_id, &mut row.share_name);
        }
    })
    .await;
    Ok(DashboardReply(UsageDataResponse { data, meta }, slot))
}

pub(crate) async fn resolve_blocked_callers(
    data: &mut UsageOverview,
    state: &ServerState,
    now: i64,
) {
    use crate::domain::usage::traffic::{BlockReason, ShareBlock};
    let rows = &mut data.blocked_callers;
    for row in rows.iter_mut() {
        if row.reason == BlockReason::CapabilityDisabled {
            row.active = state.capability_block_active(row, now).await;
            continue;
        }
        if row.reason == BlockReason::ModelNotAllowed {
            // Check every affected surface, including models omitted from the
            // display. An unrestricted surface also allows unnamed legacy requests.
            let providers = state.providers.read().await;
            let shares = state.shares.read().await;
            let bindings = shares
                .get(&row.share_id)
                .map(|share| crate::domain::sharing::shares::routable_bindings(share, &providers));
            let mut unknown = row.model_counts.is_empty();
            let blocked = row.model_counts.iter().any(|(model, (_, apps))| {
                apps.iter().any(|app| {
                    let plan = bindings
                        .as_ref()
                        .and_then(|b| b.get(app))
                        .and_then(|id| providers.runtime_plan(*app, id));
                    let Some(plan) = plan else {
                        unknown = true;
                        return false;
                    };
                    match (plan.model_policy.request_filter(), model) {
                        (None, _) => false,
                        (Some(filter), Some(model)) => !filter.allows(model),
                        (Some(_), None) => {
                            unknown = true;
                            false
                        }
                    }
                })
            });
            row.active = (blocked || !unknown).then_some(blocked);
            continue;
        }
        if row.limit.is_none()
            && matches!(
                row.reason,
                BlockReason::UserParallelLimit | BlockReason::ShareParallelLimit
            )
        {
            row.active = None;
            continue;
        }
        let shares = state.shares.read().await;
        row.active =
            match shares.check_for_invocation(&row.share_id, row.app, Some(&row.user_email), now) {
                Err(e) => {
                    Some(ShareBlock::from_rejection(&e).is_some_and(|b| b.reason == row.reason))
                }
                Ok(access) => match row.reason {
                    BlockReason::UserParallelLimit | BlockReason::ShareParallelLimit => {
                        let current = if row.reason == BlockReason::UserParallelLimit {
                            access.user_parallel_limit
                        } else {
                            access.parallel_limit
                        };
                        Some(
                            current
                                .zip(row.limit)
                                .is_some_and(|(current, then)| current <= then),
                        )
                    }
                    // OverviewReport already groups this reason once per share and normalized email.
                    BlockReason::UserExhausted => {
                        let grant = shares
                            .get(&row.share_id)
                            .and_then(|s| s.user_grants.get(&row.user_email))
                            .filter(|g| g.active && g.policy.value_quota.is_some())
                            .cloned();
                        drop(shares);
                        match grant {
                            Some(grant) => {
                                state
                                    .value_quota_exhausted(
                                        &row.share_id,
                                        &row.user_email,
                                        grant,
                                        now,
                                    )
                                    .await
                            }
                            None => Some(false),
                        }
                    }
                    _ => Some(false),
                },
            };
    }
    rows.sort_unstable_by(|a, b| {
        (b.active == Some(true), b.last_at_ms)
            .cmp(&(a.active == Some(true), a.last_at_ms))
            .then_with(|| {
                (&a.share_id, a.reason, &a.user_email, a.operation).cmp(&(
                    &b.share_id,
                    b.reason,
                    &b.user_email,
                    b.operation,
                ))
            })
    });
    data.omitted_blocked_caller_count = rows.iter().skip(50).map(|r| r.count).sum();
    rows.truncate(50);

    // Per-caller top threes can hide the same model. Count distinct names
    // before serialization, using the same callers the home card can show.
    if rows.iter().any(|r| r.omitted_model_count.unwrap_or(0) > 0) {
        use crate::domain::sharing::router_contract::ShareGrantManager;
        let shares = state.shares.read().await;
        let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, row) in rows.iter().enumerate() {
            if row.reason == BlockReason::ModelNotAllowed
                && row.count >= 3
                && row.active == Some(true)
                && !shares
                    .get(&row.share_id)
                    .and_then(|share| share.user_grants.get(&row.user_email))
                    .is_some_and(|g| g.manager == ShareGrantManager::RouterShareMarket)
            {
                groups.entry(row.share_id.clone()).or_default().push(index);
            }
        }
        drop(shares);
        for group in groups.values() {
            if !group
                .iter()
                .any(|&i| rows[i].omitted_model_count.unwrap_or(0) > 0)
            {
                continue;
            }
            let count = group
                .iter()
                .flat_map(|&i| rows[i].model_counts.keys().flatten())
                .collect::<std::collections::HashSet<_>>()
                .len();
            for &i in group {
                rows[i].alert_model_count = Some(count);
            }
        }
    }
}

pub(in crate::api) async fn usage_trends(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(params): Query<UsageQueryParams>,
) -> Result<DashboardReply<UsageTrendsResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let requested_window_ms = params.window_ms.map(u128::from);
    let (query, meta) = usage_query(params)?;
    let range_ms = meta.to_ms.saturating_sub(meta.from_ms);
    let window_ms = requested_window_ms.unwrap_or({
        if range_ms <= DEFAULT_USAGE_RANGE_MS {
            60 * 60 * 1_000
        } else {
            24 * 60 * 60 * 1_000
        }
    });
    if !(60 * 1_000..=24 * 60 * 60 * 1_000).contains(&window_ms) {
        return Err(ApiError::bad_request(
            "windowMs must be between one minute and one day",
        ));
    }
    let aligned_from_ms = meta.from_ms - (meta.from_ms % window_ms);
    let point_count = meta
        .to_ms
        .saturating_sub(aligned_from_ms)
        .saturating_add(window_ms.saturating_sub(1))
        / window_ms;
    if point_count > MAX_USAGE_TREND_POINTS {
        return Err(ApiError::bad_request(
            "windowMs produces more than 2000 trend points for this range",
        ));
    }
    let DashboardReply(data, slot) =
        dashboard_report(&state, query, TrendsReport::new(window_ms)).await?;
    Ok(DashboardReply(UsageDataResponse { data, meta }, slot))
}

pub(in crate::api) async fn usage_facets(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(params): Query<UsageQueryParams>,
) -> Result<DashboardReply<UsageFacetsResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let (query, meta) = usage_query(params)?;
    let DashboardReply(mut data, slot) =
        dashboard_report(&state, query, FacetsReport::default()).await?;
    resolve_usage_names(&state, |names| {
        for row in &mut data.bundles {
            names.bundle(&row.bundle_id, &mut row.provider_name);
        }
        for row in &mut data.shares {
            names.share(&row.share_id, &mut row.share_name);
        }
    })
    .await;
    Ok(DashboardReply(UsageDataResponse { data, meta }, slot))
}

pub(in crate::api) async fn usage_provider_bundles(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(params): Query<UsageQueryParams>,
) -> Result<DashboardReply<UsageProviderBundlesResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let (query, meta) = usage_query(params)?;
    let runtime = state.providers.read().await.runtime_index.clone();
    let DashboardReply(mut data, slot) = other_dashboard_report(&state, move |usage| {
        usage.query_provider_bundles(&query, &runtime)
    })
    .await?;
    resolve_usage_names(&state, |names| {
        for row in &mut data {
            names.bundle(&row.bundle_id, &mut row.provider_name);
        }
    })
    .await;
    Ok(DashboardReply(UsageDataResponse { data, meta }, slot))
}

pub(in crate::api) async fn usage_models(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(params): Query<UsageQueryParams>,
) -> Result<DashboardReply<UsageModelsResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let (query, meta) = usage_query(params)?;
    let DashboardReply(data, slot) =
        other_dashboard_report(&state, move |usage| usage.query_models(&query)).await?;
    Ok(DashboardReply(UsageDataResponse { data, meta }, slot))
}

pub(in crate::api) async fn usage_clients(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(params): Query<UsageQueryParams>,
) -> Result<DashboardReply<UsageClientsResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let (query, meta) = usage_query(params)?;
    let DashboardReply(data, slot) =
        other_dashboard_report(&state, move |usage| usage.query_clients(&query)).await?;
    Ok(DashboardReply(UsageDataResponse { data, meta }, slot))
}

pub(in crate::api) async fn usage_shares(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(params): Query<UsageQueryParams>,
) -> Result<Response, ApiError> {
    require_session(&state, &headers).await?;
    let recent = params.recent;
    let (query, meta) = usage_query(params)?;
    if recent {
        let DashboardReply(data, slot) =
            dashboard_report(&state, query, RecentSharesReport::default()).await?;
        return Ok(DashboardReply(UsageDataResponse { data, meta }, slot).into_response());
    }
    let DashboardReply(mut data, slot) =
        other_dashboard_report(&state, move |usage| usage.query_shares(&query)).await?;
    resolve_usage_names(&state, |names| {
        for row in &mut data {
            names.share(&row.share_id, &mut row.share_name);
        }
    })
    .await;
    Ok(DashboardReply(UsageSharesResponse { data, meta }, slot).into_response())
}

pub(in crate::api) async fn usage_requests(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(params): Query<UsageQueryParams>,
) -> Result<DashboardReply<UsageRequestPageResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let cursor = normalized_optional(params.cursor.clone());
    let limit = params
        .limit
        .unwrap_or(DEFAULT_USAGE_REQUEST_LIMIT)
        .clamp(1, MAX_USAGE_REQUEST_LIMIT);
    let (query, meta) = usage_query(params)?;
    let DashboardReply(page, slot) =
        dashboard_report(&state, query, RequestsReport::new(cursor, limit)).await?;
    let (mut data, next_cursor, total) = page.map_err(|error| match error {
        crate::domain::usage::query::UsageCursorError::NotFound => ApiError::bad_request(
            "cursor does not identify a request in the current filtered range",
        ),
        crate::domain::usage::query::UsageCursorError::Unavailable => {
            ApiError::internal(anyhow::anyhow!("Usage history is unavailable"))
        }
    })?;
    resolve_usage_names(&state, |names| {
        for log in &mut data {
            names.request(log);
        }
    })
    .await;
    Ok(DashboardReply(
        UsageRequestPageResponse {
            data: data.into_iter().map(Into::into).collect(),
            meta: UsageRequestPageMeta {
                from_ms: meta.from_ms,
                to_ms: meta.to_ms,
                generated_at_ms: meta.generated_at_ms,
                total,
                next_cursor,
            },
        },
        slot,
    ))
}

pub(in crate::api) async fn usage_request_detail(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<DashboardReply<UsageRequestDetailResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let DashboardReply(log, slot) = other_dashboard_report(&state, move |usage| {
        Ok(usage.find_request(&id)?.filter(|log| {
            log.is_user_inference()
                && log.created_at_ms
                    >= now_ms()
                        .saturating_sub(crate::domain::usage::store::USAGE_DETAIL_RETENTION_MS)
        }))
    })
    .await?;
    let mut log = log.ok_or_else(|| ApiError::not_found("usage request not found"))?;
    resolve_usage_names(&state, |names| names.request(&mut log)).await;
    let generated_at_ms = now_ms();
    Ok(DashboardReply(
        UsageDataResponse {
            meta: UsageResponseMeta {
                from_ms: log.started_at_ms,
                to_ms: log.completed_at_ms.max(log.started_at_ms).saturating_add(1),
                generated_at_ms,
            },
            data: log.into(),
        },
        slot,
    ))
}

pub(in crate::api) fn usage_query(
    params: UsageQueryParams,
) -> Result<(UsageQuery, UsageResponseMeta), ApiError> {
    let generated_at_ms = now_ms();
    let to_ms = params
        .to_ms
        .map(u128::from)
        .unwrap_or_else(|| generated_at_ms.saturating_add(1));
    let from_ms = params
        .from_ms
        .map(u128::from)
        .unwrap_or_else(|| to_ms.saturating_sub(DEFAULT_USAGE_RANGE_MS));
    if from_ms >= to_ms {
        return Err(ApiError::bad_request("fromMs must be less than toMs"));
    }
    if to_ms.saturating_sub(from_ms) > MAX_USAGE_RANGE_MS {
        return Err(ApiError::bad_request(
            "Usage queries cannot exceed the 32-day detail retention window",
        ));
    }
    Ok((
        UsageQuery {
            from_ms: Some(from_ms),
            to_ms: Some(to_ms),
            app: params.app,
            bundle_id: normalized_optional(params.bundle_id),
            share_id: normalized_optional(params.share_id),
            user_email: normalized_optional(params.user_email)
                .map(|email| email.to_ascii_lowercase()),
            actual_model: normalized_optional(params.actual_model),
            outcome: params.outcome,
            failure: params.failure,
            usage_state: params.usage_state,
            client_family: normalized_optional(params.client_family),
        },
        UsageResponseMeta {
            from_ms,
            to_ms,
            generated_at_ms,
        },
    ))
}

fn normalized_optional(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub(in crate::api) async fn provider_limits(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<ProviderLimitsQuery>,
) -> Result<Json<ProviderLimitsResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let providers = state.providers.read().await.clone();
    let accounts = state.accounts.read().await.clone();
    let shares = state.shares.read().await.clone();
    let limits = providers
        .providers
        .iter()
        .filter(|provider| query.app.is_none_or(|app| provider.app == app))
        .filter(|provider| {
            query
                .provider_id
                .as_deref()
                .is_none_or(|id| provider.provider.id == id)
        })
        .map(|provider| provider_limit_status(provider, &accounts, &shares))
        .collect::<Vec<_>>();
    Ok(Json(ProviderLimitsResponse { ok: true, limits }))
}

pub(in crate::api) async fn provider_limits_for_provider(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(provider_id): Path<String>,
    Query(query): Query<ProviderLimitsQuery>,
) -> Result<Json<ProviderLimitResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let providers = state.providers.read().await.clone();
    let provider = providers
        .providers
        .iter()
        .find(|provider| {
            provider.provider.id == provider_id && query.app.is_none_or(|app| provider.app == app)
        })
        .cloned()
        .ok_or_else(|| ApiError::not_found("provider not found"))?;
    let accounts = state.accounts.read().await.clone();
    let shares = state.shares.read().await.clone();
    Ok(Json(ProviderLimitResponse {
        ok: true,
        limit: provider_limit_status(&provider, &accounts, &shares),
    }))
}

pub(in crate::api) fn provider_limit_status(
    provider: &StoredProvider,
    accounts: &AccountStore,
    shares: &ShareStore,
) -> ProviderLimitStatusView {
    let account = authoritative_managed_account(provider, accounts).cloned();
    let account_quota_percent = account
        .as_ref()
        .and_then(|account| account.quota_percent)
        .or_else(|| account.as_ref().and_then(account_tier_quota_percent));
    let share_limits = shares
        .shares
        .iter()
        .filter(|share| share_uses_provider(share, provider))
        .map(share_limit_status)
        .collect::<Vec<_>>();
    let share_blocked = share_limits.iter().any(|share| share.blocked);
    let account_usage_block = account.as_ref().and_then(|account| {
        active_account_usage_block(account, now_ms().min(i64::MAX as u128) as i64)
    });
    let account_blocked = account_usage_block.is_some();

    let mut warnings = Vec::new();
    if let Some(block) = account_usage_block.as_ref() {
        warnings.push(
            match block.kind {
                AccountUsageBlockKind::RateLimited => "account_rate_limited",
                AccountUsageBlockKind::QuotaExhausted => "account_quota_exhausted",
            }
            .to_string(),
        );
    } else if account
        .as_ref()
        .and_then(|account| account.last_refresh_error.clone())
        .is_some()
    {
        warnings.push("account_quota_refresh_error".to_string());
    }
    if share_blocked {
        warnings.push("share_limit_blocks_usage".to_string());
    }
    if !account_blocked
        && account
            .as_ref()
            .and_then(|account| account.quota.as_ref())
            .is_some_and(|quota| {
                quota
                    .tiers
                    .iter()
                    .filter_map(|tier| tier.utilization)
                    .any(|value| normalize_quota_utilization_percent(value) >= 95.0)
            })
    {
        warnings.push("account_quota_near_limit".to_string());
    }

    ProviderLimitStatusView {
        app: provider.app,
        provider_id: provider.provider.id.clone(),
        provider_name: provider.provider.name.clone(),
        provider_type: provider.provider_type,
        account_id: account.as_ref().map(|account| account.id.clone()),
        account_email: account.as_ref().and_then(|account| account.email.clone()),
        account_quota_percent,
        account_quota_refreshed_at: account
            .as_ref()
            .and_then(|account| account.quota_refreshed_at),
        account_last_refresh_error: account.as_ref().and_then(|account| {
            account
                .last_refresh_error
                .as_deref()
                .map(|error| redact_account_public_diagnostic(account, error))
        }),
        shares: share_limits,
        warnings,
        blocked: account_blocked || share_blocked,
    }
}

pub(in crate::api) fn account_tier_quota_percent(account: &Account) -> Option<f64> {
    account.quota.as_ref().and_then(|quota| {
        quota
            .tiers
            .iter()
            .filter_map(|tier| tier.utilization)
            .map(normalize_quota_utilization_percent)
            .max_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal))
    })
}

pub(in crate::api) fn normalize_quota_utilization_percent(value: f64) -> f64 {
    if value <= 1.0 {
        value * 100.0
    } else {
        value
    }
}

pub(in crate::api) fn share_uses_provider(share: &Share, provider: &StoredProvider) -> bool {
    (share.app == provider.app && share.provider_id == provider.provider.id)
        || share.bindings.iter().any(|binding| {
            binding.app == provider.app && binding.provider_id == provider.provider.id
        })
}

pub(in crate::api) fn share_limit_status(share: &Share) -> ShareLimitStatusView {
    let now = now_ms() as i64;
    let token_exceeded = share
        .token_limit
        .map(|limit| share.tokens_used >= limit)
        .unwrap_or(false);
    let expired = share
        .expires_at
        .map(|expires_at| expires_at <= now)
        .unwrap_or(false);
    let inactive = !share.enabled || share.status != "active";
    let blocked = inactive || token_exceeded || expired;
    let mut warnings = Vec::new();
    if inactive {
        warnings.push("share_inactive".to_string());
    }
    if token_exceeded {
        warnings.push("share_token_limit_exceeded".to_string());
    } else if let Some(limit) = share.token_limit {
        if limit > 0 && (share.tokens_used as f64 / limit as f64) >= 0.9 {
            warnings.push("share_token_limit_near".to_string());
        }
    }
    if expired {
        warnings.push("share_expired".to_string());
    }
    ShareLimitStatusView {
        share_id: share.id.clone(),
        share_name: share
            .display_name
            .clone()
            .unwrap_or_else(|| share.id.clone()),
        status: share.status.clone(),
        enabled: share.enabled,
        token_limit: share.token_limit,
        tokens_used: share.tokens_used,
        parallel_limit: share.parallel_limit,
        expires_at: share.expires_at,
        token_exceeded,
        expired,
        blocked,
        warnings,
    }
}

pub(in crate::api) async fn retry_usage_router_sync(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<UsageRouterSyncRetryResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let summary = crate::state::sync_pending_router_share_logs(state, 200, true).await;
    if summary.busy {
        return Err(ApiError::service_unavailable_code(
            "tokenswitch_log_sync_busy",
            "Router usage synchronization is busy. Retry later.",
        ));
    }
    Ok(Json(UsageRouterSyncRetryResponse {
        ok: true,
        attempted: summary.attempted,
        synced: summary.synced,
        failed: summary.failed,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::accounts::store::UpsertAccountInput;
    use crate::domain::providers::model::{AuthBinding, Provider, ProviderMeta};
    use crate::domain::providers::store::ProviderResourceMetadata;

    #[test]
    fn failed_and_exact_outcomes_parse_from_usage_urls() {
        use crate::domain::usage::{query::OutcomeFilter, store::UsageOutcome};
        let parse = |s: &str| {
            Query::<UsageQueryParams>::try_from_uri(&s.parse().unwrap())
                .unwrap()
                .0
                .outcome
                .unwrap()
        };
        assert!(matches!(parse("/?outcome=failed"), OutcomeFilter::Failed));
        assert!(matches!(
            parse("/?outcome=client_error"),
            OutcomeFilter::Exact(UsageOutcome::ClientError)
        ));
    }

    #[test]
    fn usage_failure_filters_accept_only_classes_and_reasons() {
        for value in [
            "service",
            "stopped",
            "rejected",
            "unknown",
            "auth",
            "quota",
            "rate_limit",
            "timeout",
            "network",
            "upstream",
            "response",
            "local",
        ] {
            let url = format!("/?failure={value}");
            let Query(params) =
                Query::<UsageQueryParams>::try_from_uri(&url.parse().unwrap()).unwrap();
            assert!(usage_query(params).unwrap().0.failure.is_some());
        }
        for value in ["", "failed", "rate_limited", "other"] {
            let url = format!("/?failure={value}");
            let rejection =
                Query::<UsageQueryParams>::try_from_uri(&url.parse().unwrap()).unwrap_err();
            assert_eq!(rejection.status(), axum::http::StatusCode::BAD_REQUEST);
        }
        for state in ["missing_on_success", "missing", "not_applicable"] {
            let url = format!("/?usageState={state}");
            let Query(params) =
                Query::<UsageQueryParams>::try_from_uri(&url.parse().unwrap()).unwrap();
            assert!(usage_query(params).unwrap().0.usage_state.is_some());
        }
    }

    fn account_provider() -> StoredProvider {
        StoredProvider {
            app: AppKind::Claude,
            provider: Provider {
                id: "kiro-provider".to_string(),
                name: "Kiro OAuth".to_string(),
                settings_config: json!({}),
                category: None,
                meta: Some(ProviderMeta {
                    auth_binding: Some(AuthBinding {
                        source: Some("account_store".to_string()),
                        auth_provider: Some("kiro_oauth".to_string()),
                        account_id: Some("kiro-account".to_string()),
                        auth_identity_generation: Some(1),
                    }),
                    ..Default::default()
                }),
                extra: Default::default(),
            },
            provider_type: ProviderType::KiroOAuth,
            provider_type_id: ProviderType::KiroOAuth.as_str().to_string(),
            resource: ProviderResourceMetadata::default(),
        }
    }

    #[test]
    fn provider_limit_status_blocks_only_on_explicit_account_state() {
        let provider = account_provider();
        let mut accounts = AccountStore::default();
        let input: UpsertAccountInput = serde_json::from_value(json!({
            "id": "kiro-account",
            "providerType": "kiro_oauth",
            "quotaPercent": 100.0
        }))
        .unwrap();
        accounts.upsert(input);

        let display_only = provider_limit_status(&provider, &accounts, &ShareStore::default());
        assert!(!display_only.blocked);
        assert!(!display_only
            .warnings
            .contains(&"account_rate_limited".to_string()));

        accounts.mark_rate_limited_until("kiro-account", now_ms() as i64 + 60_000);
        let blocked = provider_limit_status(&provider, &accounts, &ShareStore::default());
        assert!(blocked.blocked);
        assert!(blocked
            .warnings
            .contains(&"account_rate_limited".to_string()));
        assert!(!blocked
            .warnings
            .contains(&"account_quota_refresh_error".to_string()));
    }

    #[test]
    fn provider_limit_status_does_not_select_default_for_unbound_managed_provider() {
        let mut provider = account_provider();
        provider.provider.meta.as_mut().unwrap().auth_binding = None;
        let mut accounts = AccountStore::default();
        accounts.upsert(
            serde_json::from_value(json!({
                "id": "kiro-account",
                "providerType": "kiro_oauth",
                "quotaPercent": 100.0
            }))
            .unwrap(),
        );
        accounts.mark_rate_limited_until("kiro-account", now_ms() as i64 + 60_000);

        let status = provider_limit_status(&provider, &accounts, &ShareStore::default());

        assert_eq!(status.account_id, None);
        assert!(!status.blocked);
    }

    #[test]
    fn provider_limit_status_ignores_stale_binding_for_metadata_account() {
        let mut provider = account_provider();
        provider.provider_type = ProviderType::CursorApiKey;
        provider.provider_type_id = ProviderType::CursorApiKey.as_str().to_string();
        let binding = provider
            .provider
            .meta
            .as_mut()
            .unwrap()
            .auth_binding
            .as_mut()
            .unwrap();
        binding.auth_provider = Some(ProviderType::CursorApiKey.as_str().to_string());
        binding.account_id = Some("cursor-metadata".to_string());
        let mut accounts = AccountStore::default();
        accounts.upsert(
            serde_json::from_value(json!({
                "id": "cursor-metadata",
                "providerType": "cursor_apikey",
                "quotaPercent": 100.0
            }))
            .unwrap(),
        );
        accounts.mark_rate_limited_until("cursor-metadata", now_ms() as i64 + 60_000);

        let status = provider_limit_status(&provider, &accounts, &ShareStore::default());

        assert_eq!(status.account_id, None);
        assert!(!status.blocked);
    }
}

#[cfg(test)]
mod dashboard_tests {
    use super::*;
    use crate::domain::usage::{
        history::{ProviderUsageStatistics, UsageHistory, UsageSelection},
        query::UsageCursorError,
        store::{TokenUsage, UsageModelMetadata, UsageRecordKind},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct TestHistory {
        logs: Vec<UsageLog>,
        visits: AtomicUsize,
        corrupt: bool,
    }

    impl UsageHistory for TestHistory {
        fn snapshot(&self) -> anyhow::Result<Arc<dyn UsageHistory>> {
            unreachable!("scan receives the existing snapshot")
        }

        fn visit(
            &self,
            selection: &UsageSelection,
            visitor: &mut dyn FnMut(&UsageLog) -> anyhow::Result<()>,
        ) -> anyhow::Result<()> {
            self.visits.fetch_add(1, Ordering::Relaxed);
            for log in self.logs.iter().filter(|row| selection.matches(row)) {
                visitor(log)?;
            }
            anyhow::ensure!(!self.corrupt, "invalid digest on final row");
            Ok(())
        }

        fn request(&self, id: &str) -> anyhow::Result<Option<UsageLog>> {
            Ok(self.logs.iter().find(|row| row.request_id == id).cloned())
        }

        fn provider_statistics(
            &self,
            _: AppKind,
            _: &str,
        ) -> anyhow::Result<ProviderUsageStatistics> {
            unreachable!()
        }
    }

    fn row(id: &str, email: &str, started: u128) -> UsageLog {
        let mut log = UsageLog::new(
            AppKind::Codex,
            "provider".into(),
            "Provider".into(),
            ProviderType::Codex,
            200,
            17,
            UsageModelMetadata::default(),
            TokenUsage {
                input_tokens: Some(2),
                ..Default::default()
            },
        );
        log.request_id = id.into();
        log.user_email = Some(email.into());
        log.started_at_ms = started;
        log.created_at_ms = now_ms();
        log
    }

    #[test]
    fn request_view_hides_only_the_synthetic_restart_interval() {
        let mut old = row("restart", "user@example.test", 100);
        old.failure_kind = Some("server_restarted".into());
        old.completed_at_ms = 77_484_856;
        old.end_to_end_duration_ms = 77_484_756;
        let view = |log| serde_json::to_value(UsageRequestView::from(log)).unwrap();
        let response = view(old.clone());
        assert_eq!(response["completedAtMs"], 77_484_856);
        assert_eq!(response["endToEndDurationMs"], 0);
        assert_eq!(response["durationMs"], 17);
        old.end_to_end_duration_ms = 23;
        assert_eq!(view(old)["endToEndDurationMs"], 23);
    }

    fn job<R: UsageReport>(
        queue: &DashboardQueue,
        query: UsageQuery,
        report: R,
    ) -> (
        Box<dyn DashboardTask>,
        oneshot::Receiver<anyhow::Result<R::Output>>,
    ) {
        let (sender, receiver) = oneshot::channel();
        let item = DashboardItem {
            query,
            report,
            sender,
            error: None,
            _slot: queue.slot().unwrap(),
        };
        (Box::new(item), receiver)
    }

    #[test]
    fn dashboard_reads_one_snapshot_but_keeps_filters_and_cursors_separate() {
        let mut probe = row("probe", "alice", 101);
        probe.record_kind = UsageRecordKind::HealthProbe;
        let mut extra = row("extra", "alice", 101);
        extra.record_kind = UsageRecordKind::InternalSupplemental;
        let history = Arc::new(TestHistory {
            logs: vec![
                row("outside", "alice", 200),
                row("b", "alice", 100),
                row("c", "alice", 100),
                row("other", "bob", 150),
                probe,
                extra,
                row("a", "alice", 100),
            ],
            visits: AtomicUsize::new(0),
            corrupt: false,
        });
        let usage = UsageStore {
            history: Some(history.clone()),
            ..UsageStore::default()
        };
        let alice = UsageQuery {
            user_email: Some("ALICE".into()),
            from_ms: Some(100),
            to_ms: Some(200),
            ..Default::default()
        };
        let bob = UsageQuery {
            user_email: Some("bob".into()),
            ..alice.clone()
        };
        let queue = DashboardQueue {
            slots: Arc::new(Semaphore::new(4)),
            ..Default::default()
        };
        let (overview, totals) = job(&queue, alice.clone(), OverviewReport::default());
        let (trends, series) = job(&queue, bob.clone(), TrendsReport::new(50));
        let (facets, values) = job(&queue, bob, FacetsReport::default());
        let (requests, page) = job(
            &queue,
            alice.clone(),
            RequestsReport::new(Some("c".into()), 1),
        );
        let error = queue.slot().unwrap_err();
        assert_eq!(error.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(error.retryable, Some(true));
        DashboardQueue::scan(&usage, vec![overview, trends, facets, requests]).unwrap();
        assert_eq!(history.visits.load(Ordering::Relaxed), 1);
        let metrics = totals.blocking_recv().unwrap().unwrap().metrics;
        assert_eq!(
            (
                metrics.request_count,
                metrics.processed_tokens,
                metrics.supplemental_tokens
            ),
            (3, 8, 2)
        );
        let points = series.blocking_recv().unwrap().unwrap();
        assert_eq!(
            points
                .iter()
                .map(|p| p.metrics.request_count)
                .collect::<Vec<_>>(),
            [0, 1]
        );
        let facets = values.blocking_recv().unwrap().unwrap();
        assert_eq!(facets.users.len(), 1);
        assert_eq!(facets.users[0].user_email, "bob");
        let (items, next, total) = page.blocking_recv().unwrap().unwrap().unwrap();
        assert_eq!(items[0].request_id, "b");
        assert_eq!(next.as_deref(), Some("b"));
        assert_eq!(total, 3);

        let (requests, bad_cursor) =
            job(&queue, alice, RequestsReport::new(Some("other".into()), 1));
        let (overview, totals) = job(&queue, UsageQuery::default(), OverviewReport::default());
        DashboardQueue::scan(&usage, vec![requests, overview]).unwrap();
        assert_eq!(
            bad_cursor.blocking_recv().unwrap().unwrap().unwrap_err(),
            UsageCursorError::NotFound
        );
        assert_eq!(
            totals
                .blocking_recv()
                .unwrap()
                .unwrap()
                .metrics
                .request_count,
            5
        );
    }

    #[tokio::test]
    async fn a_slow_reader_retains_one_slot_until_the_last_byte_is_released() {
        use futures_util::StreamExt;
        let queue = DashboardQueue {
            slots: Arc::new(Semaphore::new(4)),
            ..Default::default()
        };
        let data = json!({"example":"ok"});
        let response = DashboardReply(&data, queue.slot().unwrap()).into_response();
        assert_eq!(response.status(), StatusCode::OK);
        let mut stream = response.into_body().into_data_stream();
        let bytes = stream.next().await.unwrap().unwrap();
        drop(stream);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap(),
            data
        );
        let tail = bytes.slice(1..);
        drop(bytes);
        assert_eq!(queue.slots.available_permits(), 3);
        drop(tail);
        assert_eq!(queue.slots.available_permits(), 4);

        let oversized = "x".repeat(1024);
        let response = DashboardReply(oversized, queue.slot().unwrap()).with_limit(1024);
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(queue.slots.available_permits(), 4);
    }

    #[test]
    fn cancellation_cannot_free_capacity_early_or_publish_partial_results() {
        let history = Arc::new(TestHistory {
            logs: vec![row("one", "alice", 100)],
            visits: AtomicUsize::new(0),
            corrupt: true,
        });
        let usage = UsageStore {
            history: Some(history.clone()),
            ..UsageStore::default()
        };
        let queue = DashboardQueue {
            slots: Arc::new(Semaphore::new(4)),
            ..Default::default()
        };
        let (cancelled, receiver) = job(&queue, UsageQuery::default(), OverviewReport::default());
        drop(receiver);
        let (overview, metrics) = job(&queue, UsageQuery::default(), OverviewReport::default());
        let (facets, values) = job(&queue, UsageQuery::default(), FacetsReport::default());
        let (requests, page) = job(&queue, UsageQuery::default(), RequestsReport::new(None, 10));
        assert!(queue.slot().is_err());
        assert!(DashboardQueue::scan(&usage, vec![cancelled, overview, facets, requests]).is_err());
        assert_eq!(history.visits.load(Ordering::Relaxed), 1);
        assert!(metrics.blocking_recv().is_err());
        assert!(values.blocking_recv().is_err());
        assert!(page.blocking_recv().is_err());
        assert_eq!(queue.slots.available_permits(), 4);
        let (cancelled, receiver) = job(&queue, UsageQuery::default(), OverviewReport::default());
        drop(receiver);
        DashboardQueue::scan(&usage, vec![cancelled]).unwrap();
        assert_eq!(history.visits.load(Ordering::Relaxed), 1);
    }
}
