use crate::domain::providers::store::StoredProvider;
use crate::domain::usage::store::{
    ImageUsageMetadata, ResponseModelEvidence, TokenUsage, UsageLog, UsageLogContext,
    UsageModelMetadata, UsageOutcome, UsageRoute, UsageState,
};
use crate::logging::{opaque_ref, AuditEvent, AuditRequestDetails};
use crate::state::{ServerEvent, ServerState};

use super::streaming::StreamUsageResult;

/// Export from the upstream observation only. Generic HTTP drivers already
/// collect raw JSON and SSE names before transforming the response. Compute
/// their missing comparison here, outside the quota ledger and its digest.
pub(crate) fn share_reported_model(log: &UsageLog) -> Option<String> {
    let model = log.reported_model.as_deref()?;
    if log.reported_model_conflict == Some(true) {
        return None;
    }
    let reported_model_mismatch = log.reported_model_mismatch.or_else(|| {
        if log.reported_model_source.as_deref() != Some("upstream.response.model")
            || !matches!(
                log.profile_id.as_deref(),
                Some(
                    "claude.custom_http"
                        | "codex.custom_http"
                        | "gemini.custom_http"
                        | "claude.anthropic_api_key"
                        | "codex.openai_api_key"
                        | "gemini.google_api_key"
                )
            )
        {
            return None;
        }
        super::providers::codex::reported_model_mismatch(
            log.actual_model.as_deref().or(log.model.as_deref()),
            model,
        )
    });
    if reported_model_mismatch != Some(true) {
        return None;
    }
    let name: String = model
        .chars()
        .filter(|c| !c.is_control())
        .take(128)
        .collect();
    (!name.trim().is_empty()).then_some(name)
}

pub(super) fn usage_route(
    stored: &StoredProvider,
    model: UsageModelMetadata,
    context: &UsageLogContext,
    streaming: bool,
) -> UsageRoute {
    use crate::domain::providers::bundle;
    let binding = stored
        .provider
        .meta
        .as_ref()
        .and_then(|meta| meta.auth_binding.as_ref());
    UsageRoute {
        provider_id: stored.provider.id.clone(),
        provider_name: stored.provider.name.clone(),
        provider_type: stored.provider_type,
        bundle_id: bundle::bundle_id(&stored.provider)
            .unwrap_or(&stored.provider.id)
            .to_owned(),
        family_id: bundle::bundle_family_id(&stored.provider).map(str::to_owned),
        supported_apps: bundle::bundle_supported_apps(&stored.provider)
            .unwrap_or_else(|| vec![stored.app]),
        profile_id: stored
            .resource
            .profile_id
            .as_ref()
            .map(|id| id.as_str().to_owned()),
        account_ref: binding
            .and_then(|b| b.account_id.as_deref())
            .map(|id| opaque_ref("account", id)),
        auth_identity_generation: binding.and_then(|b| b.auth_identity_generation),
        model,
        session_id: context.session_id.clone(),
        client: context.client.clone(),
        streaming,
        failure_kind: None,
    }
}

pub(super) fn record_capability_route(
    state: &ServerState,
    stored: &StoredProvider,
    context: &UsageLogContext,
    request: &super::adapters::AdapterRequest,
    error: &anyhow::Error,
) {
    if error.to_string() != "SHARE_CAPABILITY_DISABLED" || context.is_health_check {
        return;
    }
    let Some(id) = context.request_id.as_deref() else {
        return;
    };
    let mut route = usage_route(
        stored,
        UsageModelMetadata {
            requested_model: request
                .requested_model
                .clone()
                .or_else(|| request.model.clone()),
            ..Default::default()
        },
        context,
        request.stream_requested,
    );
    // Like a model filter, this denial has no upstream attempt or account.
    route.provider_id.clear();
    route.account_ref = None;
    route.auth_identity_generation = None;
    state.enrich_audit_request(
        id,
        AuditRequestDetails {
            usage_route: Some(Box::new(route)),
            ..Default::default()
        },
    );
}

/// HTTP uses the admitted request's finalizer. Native socket frames and
/// local invocations have no HTTP terminal of their own.
pub(crate) async fn record_model_block(
    state: &ServerState,
    stored: &StoredProvider,
    context: &UsageLogContext,
    error: &super::ProxyError,
    socket_turn: bool,
) {
    if let Some((model, _)) = error.model_rejection() {
        record_local_block(state, stored, context, error, model, socket_turn).await;
    }
}

/// A request refused before any upstream attempt, with the model it named.
pub(super) async fn record_local_block(
    state: &ServerState,
    stored: &StoredProvider,
    context: &UsageLogContext,
    error: &super::ProxyError,
    model: &str,
    socket_turn: bool,
) {
    if context.is_health_check {
        return;
    }
    let mut route = Box::new(usage_route(
        stored,
        UsageModelMetadata {
            requested_model: (!model.is_empty()).then(|| model.to_owned()),
            ..Default::default()
        },
        context,
        socket_turn || context.is_streaming,
    ));
    // The bundle enforced its list before an upstream attempt existed.
    // Health statistics (including archived hours) are keyed by provider ID.
    route.provider_id.clear();
    route.account_ref = None;
    route.auth_identity_generation = None;
    if !socket_turn && context.share_id.is_some() {
        if let Some(id) = context.request_id.as_deref() {
            state.enrich_audit_request(
                id,
                AuditRequestDetails {
                    usage_route: Some(route),
                    ..Default::default()
                },
            );
            return;
        }
    }
    let now = crate::infra::time::now_ms();
    let id = if socket_turn {
        super::forwarder::new_audit_correlation_id(if context.share_id.is_some() {
            "req_turn"
        } else {
            "turn"
        })
    } else {
        context
            .request_id
            .clone()
            .unwrap_or_else(crate::domain::sharing::quota_cycle::opaque_id)
    };
    state
        .finalize_usage_request_lifecycle(
            stored.app,
            id,
            context.share_id.clone(),
            context.user_email.clone(),
            error.status.as_u16(),
            if socket_turn {
                now
            } else {
                context.started_at_ms.unwrap_or(now)
            },
            now,
            1,
            false,
            Some(error.error_code().into()),
            Some(route),
            None,
        )
        .await;
}

pub(super) async fn prepare_usage_log(
    state: &ServerState,
    stored: &StoredProvider,
    status_code: u16,
    duration_ms: u128,
    model: UsageModelMetadata,
    usage: TokenUsage,
    context: UsageLogContext,
) -> UsageLog {
    let route = usage_route(stored, model, &context, context.is_streaming);
    let mut log = UsageLog::new(
        stored.app,
        route.provider_id,
        route.provider_name,
        route.provider_type,
        status_code,
        duration_ms,
        route.model,
        usage,
    );
    log.bundle_id = route.bundle_id;
    log.family_id = route.family_id;
    log.supported_apps = route.supported_apps;
    log.profile_id = route.profile_id;
    log.account_ref = route.account_ref;
    log.auth_identity_generation = route.auth_identity_generation;
    let account_id = stored
        .provider
        .meta
        .as_ref()
        .and_then(|meta| meta.auth_binding.as_ref())
        .and_then(|binding| binding.account_id.as_deref());
    if let Some(account_id) = account_id {
        log.account_display = state
            .find_account_by_id(account_id)
            .await
            .and_then(|account| account.email)
            .or_else(|| log.account_ref.clone());
    }
    log.apply_context(context);
    log
}

pub(super) async fn log_invocation_usage(
    state: &ServerState,
    stored: &StoredProvider,
    status_code: u16,
    duration_ms: u128,
    model: UsageModelMetadata,
    usage: TokenUsage,
    mut context: UsageLogContext,
) -> String {
    context.project_share_usage = true;
    log_usage(
        state,
        stored,
        status_code,
        duration_ms,
        model,
        usage,
        context,
    )
    .await
}

pub(super) async fn log_usage(
    state: &ServerState,
    stored: &StoredProvider,
    status_code: u16,
    duration_ms: u128,
    model: UsageModelMetadata,
    usage: TokenUsage,
    context: UsageLogContext,
) -> String {
    let is_token_count = context.is_token_count;
    let project = context.project_share_usage;
    let mut log = prepare_usage_log(
        state,
        stored,
        status_code,
        duration_ms,
        model,
        usage,
        context,
    )
    .await;
    if project {
        log.include_in_share_counters();
    }
    let request_id = log.request_id.clone();
    let account_ref = stored
        .provider
        .meta
        .as_ref()
        .and_then(|meta| meta.auth_binding.as_ref())
        .and_then(|binding| binding.account_id.as_deref())
        .map(|account_id| opaque_ref("account", account_id));
    let reported = !log.content_estimate();
    let audit_details = AuditRequestDetails {
        provider_type: Some(stored.provider_type.as_str().to_string()),
        provider_ref: Some(opaque_ref("provider", &stored.provider.id)),
        account_ref,
        requested_model: log.requested_model.clone(),
        actual_model: log.actual_model.clone().or_else(|| log.model.clone()),
        // Zen records the actual response in the driver. Pending, local
        // validation and settlement statuses are not upstream responses.
        upstream_status: (stored.provider_type
            != crate::domain::providers::model::ProviderType::OpenCodeZen)
            .then_some(status_code),
        usage_outcome_unknown: Some(
            log.failure_kind.as_deref() == Some("upstream_outcome_unknown"),
        ),
        streaming: Some(log.is_streaming),
        stream_status: log.stream_status.clone(),
        input_tokens: log.input_tokens.filter(|_| reported),
        output_tokens: log.output_tokens.filter(|_| reported),
        total_tokens: log.total_tokens.filter(|_| reported),
        ..AuditRequestDetails::default()
    };
    state.enrich_audit_request(&request_id, audit_details.clone());
    if state.mark_audit_route_selected(&request_id) {
        let mut route_selected = AuditEvent::new("inference.route.selected");
        route_selected.request_id = Some(request_id.clone());
        route_selected.app = Some(stored.app.as_str().to_string());
        audit_details.apply_to(&mut route_selected);
        state.emit_audit_event_best_effort(route_selected);
        tracing::info!(
            target: "tokenswitch_client::request_audit",
            event = "inference.route.selected",
            request_id = %request_id,
            app = stored.app.as_str(),
            provider_type = stored.provider_type.as_str(),
            provider_ref = %opaque_ref("provider", &stored.provider.id),
            requested_model = log.requested_model.as_deref().unwrap_or("-"),
            actual_model = log.actual_model.as_deref().or(log.model.as_deref()).unwrap_or("-"),
            "inference route selected"
        );
    }
    // Local Web Session estimates and early HTTP errors also pass through here.
    if is_token_count {
        return request_id;
    }
    // The caller still owes the client its response: a slow database delays it
    // only briefly while the write goes on.
    let (owner, id, app) = (state.clone(), request_id.clone(), stored.app);
    state
        .accounting_step("usage_record", async move {
            if let Err(error) = owner.push_usage_log(log).await {
                tracing::warn!(request_ref=%opaque_ref("request",&id),%error,"failed to persist usage log");
                return;
            }
            owner.emit_event(ServerEvent::new("usage.created", "usage").id(id).app(app));
            crate::state::notify_router_share_log_sync(&owner);
        })
        .await;
    request_id
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn update_stream_usage(
    state: &ServerState,
    stored: &StoredProvider,
    request_id: &str,
    status_code: u16,
    duration_ms: u128,
    first_token_ms: Option<u128>,
    usage: TokenUsage,
    stream_status: Option<&str>,
) {
    update_stream_usage_with_parse_status(
        state,
        stored,
        request_id,
        status_code,
        duration_ms,
        first_token_ms,
        usage,
        false,
        false,
        None,
        None,
        None,
        stream_status,
        None,
        Default::default(),
    )
    .await;
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn update_stream_usage_result(
    state: &ServerState,
    stored: &StoredProvider,
    request_id: &str,
    status_code: u16,
    duration_ms: u128,
    first_token_ms: Option<u128>,
    result: StreamUsageResult,
    stream_status: Option<&str>,
) -> bool {
    update_stream_usage_with_parse_status(
        state,
        stored,
        request_id,
        status_code,
        duration_ms,
        first_token_ms,
        result.usage,
        result.parse_error,
        result.usage_estimated,
        Some(result.response_model),
        result.resources,
        (result.streamed_text_bytes > 0).then_some(result.streamed_text_bytes),
        stream_status,
        result.invalid_response,
        result.measurement,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn update_stream_usage_with_parse_status(
    state: &ServerState,
    stored: &StoredProvider,
    request_id: &str,
    status_code: u16,
    duration_ms: u128,
    first_token_ms: Option<u128>,
    usage: TokenUsage,
    usage_parse_error: bool,
    usage_estimated: bool,
    response_model: Option<ResponseModelEvidence>,
    resources: Option<crate::domain::usage::value_pricing::ResourceUsage>,
    streamed_text_bytes: Option<u64>,
    stream_status: Option<&str>,
    invalid_response: Option<super::adapters::ResponseFailure>,
    measurement: super::token_estimate::Measurement,
) -> bool {
    // Bridge streams release their Drop guard before yielding here. Keep the
    // terminal evidence alive even during the initial lookup and gate wait.
    let owner = state.clone();
    let app = stored.app;
    let id = request_id.to_owned();
    let terminal = stream_status.map(str::to_owned);
    let provider_id = stored.provider.id.clone();
    let zen = stored.provider_type == crate::domain::providers::model::ProviderType::OpenCodeZen;
    let task = async move {
        let state = &owner;
        let request_id = id.as_str();
        let stream_status = terminal.as_deref();
        let mut streaming = None;
        let persisted = state
            .update_stream_usage_log_if(request_id, &provider_id, |log| {
                if superseded_stream_update(log, stream_status) {
                    return false;
                }
                streaming = Some(log.is_streaming);
                if let Some(evidence) = &response_model {
                    evidence.apply(log);
                }
                let old_image = log.resolved_image_summary();
                if resources.is_some() {
                    log.value_resources = resources.clone();
                }
                if streamed_text_bytes.is_some() {
                    log.value_streamed_text_bytes = streamed_text_bytes;
                }
                let mut router_visible_changed = apply_stream_usage_fields(
                    log,
                    status_code,
                    duration_ms,
                    first_token_ms,
                    usage,
                    usage_parse_error,
                    usage_estimated,
                    stream_status,
                );
                if invalid_response.is_none() && !usage_parse_error {
                    router_visible_changed |= estimate_missing(log, measurement, usage);
                }
                if let Some(failure) = invalid_response
                    .filter(|_| log.failure_kind.as_deref() != Some("upstream_outcome_unknown"))
                {
                    log.failure_kind = Some(failure.code().into());
                    log.error_message = Some(failure.usage_message().into());
                    if log.outcome == UsageOutcome::Success {
                        log.outcome = UsageOutcome::UpstreamError;
                    }
                }
                if stream_status != Some("not_sent") {
                    log.include_in_share_counters();
                }
                if router_visible_changed || old_image != log.resolved_image_summary() {
                    log.reset_router_sync_state();
                }
                true
            })
            .await;
        match persisted {
            Ok(true) => {}
            Ok(false) => return false,
            Err(error) => {
                tracing::warn!(request_ref=%opaque_ref("request",request_id),%error,"failed to persist stream usage update");
                return false;
            }
        }
        state.enrich_audit_request(
            request_id,
            AuditRequestDetails {
                upstream_status: (!zen).then_some(status_code),
                first_token_ms: first_token_ms
                    .map(|value| u64::try_from(value).unwrap_or(u64::MAX)),
                streaming,
                stream_status: stream_status.map(str::to_string),
                input_tokens: usage.input_tokens,
                output_tokens: usage.output_tokens,
                total_tokens: usage.total_tokens,
                ..AuditRequestDetails::default()
            },
        );
        state.emit_event(
            ServerEvent::new("usage.updated", "usage")
                .id(request_id.to_string())
                .app(app)
                .message(stream_status.unwrap_or("stream")),
        );
        crate::state::notify_router_share_log_sync(state);
        true
    };
    // The end of the stream may wait behind this; see `accounting_step`.
    state
        .accounting_step("stream_usage", task)
        .await
        .unwrap_or(false)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn update_image_stream_usage(
    state: &ServerState,
    stored: &StoredProvider,
    request_id: &str,
    status_code: u16,
    duration_ms: u128,
    first_token_ms: Option<u128>,
    usage: TokenUsage,
    stream_status: &str,
    error_message: Option<&str>,
    image: Option<ImageUsageMetadata>,
    raw: Option<StreamUsageResult>,
) {
    let persisted = state
        .update_usage_log_if(request_id, |log| {
            if superseded_stream_update(log, Some(stream_status)) {
                return false;
            }
            let mut router_visible_changed = apply_stream_usage_fields(
                log,
                status_code,
                duration_ms,
                first_token_ms,
                usage,
                raw.as_ref().is_some_and(|result| result.parse_error),
                raw.as_ref().is_some_and(|result| result.usage_estimated),
                Some(stream_status),
            );
            if let Some(raw) = &raw {
                raw.response_model.apply(log);
                log.value_resources = raw.resources.clone();
                log.value_streamed_text_bytes = Some(raw.streamed_text_bytes);
            }
            let next_error = error_message.map(str::to_string);
            router_visible_changed |= log.error_message != next_error;
            log.error_message = next_error;
            if let Some(image) = image {
                router_visible_changed |= log.image_count != Some(image.count)
                    || log.image_bytes != Some(image.bytes)
                    || log.image_format != image.format
                    || log.image_width != image.width
                    || log.image_height != image.height
                    || log.image_size != image.size;
                log.image_count = Some(image.count);
                log.image_bytes = Some(image.bytes);
                log.image_format = image.format;
                log.image_width = image.width;
                log.image_height = image.height;
                log.image_size = image.size;
            }
            if router_visible_changed {
                log.reset_router_sync_state();
            }
            log.include_in_share_counters();
            true
        })
        .await;
    match persisted {
        Ok(true) => {}
        Ok(false) => return,
        Err(error) => {
            tracing::warn!(request_ref=%opaque_ref("request",request_id),%error,"failed to persist image stream usage update");
            return;
        }
    }
    state.enrich_audit_request(
        request_id,
        AuditRequestDetails {
            upstream_status: Some(status_code),
            first_token_ms: first_token_ms.map(|value| u64::try_from(value).unwrap_or(u64::MAX)),
            streaming: Some(true),
            stream_status: Some(stream_status.to_string()),
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            total_tokens: usage.total_tokens,
            ..AuditRequestDetails::default()
        },
    );
    state.emit_event(
        ServerEvent::new("usage.updated", "usage")
            .id(request_id.to_string())
            .app(stored.app)
            .message(stream_status),
    );
    crate::state::notify_router_share_log_sync(state);
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn update_websocket_stream_usage(
    state: &ServerState,
    stored: &StoredProvider,
    request_id: &str,
    status_code: u16,
    duration_ms: u128,
    first_token_ms: Option<u128>,
    usage: TokenUsage,
    stream_status: &str,
    error_message: Option<&str>,
    raw: Option<StreamUsageResult>,
    share_block: Option<crate::domain::usage::traffic::ShareBlock>,
) {
    let persisted = state
        .update_usage_log_if(request_id, |log| {
            if superseded_stream_update(log, Some(stream_status)) {
                return false;
            }
            let mut router_visible_changed = apply_stream_usage_fields(
                log,
                status_code,
                duration_ms,
                first_token_ms,
                usage,
                raw.as_ref().is_some_and(|result| result.parse_error),
                raw.as_ref().is_some_and(|result| result.usage_estimated),
                Some(stream_status),
            );
            if let Some(raw) = &raw {
                raw.response_model.apply(log);
                log.value_resources = raw.resources.clone();
                log.value_streamed_text_bytes = Some(raw.streamed_text_bytes);
            }
            if let Some(raw) = raw
                .as_ref()
                .filter(|r| !r.parse_error && r.invalid_response.is_none())
            {
                router_visible_changed |= estimate_missing(log, raw.measurement, usage);
            }
            if status_code == 403 && share_block.is_some() {
                log.share_block = share_block;
            }
            let next_error = error_message.map(str::to_string);
            router_visible_changed |= log.error_message != next_error;
            log.error_message = next_error;
            if router_visible_changed {
                log.reset_router_sync_state();
            }
            log.include_in_share_counters();
            true
        })
        .await;
    match persisted {
        Ok(true) => {}
        Ok(false) => return,
        Err(error) => {
            tracing::warn!(request_ref=%opaque_ref("request",request_id),%error,"failed to persist websocket stream usage update");
            return;
        }
    }
    state.enrich_audit_request(
        request_id,
        AuditRequestDetails {
            upstream_status: Some(status_code),
            first_token_ms: first_token_ms.map(|value| u64::try_from(value).unwrap_or(u64::MAX)),
            streaming: Some(true),
            stream_status: Some(stream_status.to_string()),
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            total_tokens: usage.total_tokens,
            ..AuditRequestDetails::default()
        },
    );
    state.emit_event(
        ServerEvent::new("usage.updated", "usage")
            .id(request_id.to_string())
            .app(stored.app)
            .message(stream_status),
    );
    crate::state::notify_router_share_log_sync(state);
}

// Apply only after the ordinary terminal state has been derived from upstream
// evidence. The terminal revision, audit and USD delivered bytes stay intact.
fn estimate_missing(
    log: &mut UsageLog,
    measurement: super::token_estimate::Measurement,
    usage: TokenUsage,
) -> bool {
    if log.usage_estimated {
        return false;
    }
    let Some(estimate) = measurement.estimate(
        usage,
        log.status_code,
        log.stream_status.as_deref().unwrap_or_default(),
    ) else {
        return false;
    };
    if [
        log.input_tokens,
        log.raw_input_tokens,
        log.output_tokens,
        log.total_tokens,
        log.cache_creation_tokens,
        log.cache_read_tokens,
    ]
    .iter()
    .any(Option::is_some)
    {
        return false;
    }
    log.input_tokens = estimate.input_tokens;
    log.raw_input_tokens = estimate.raw_input_tokens;
    log.output_tokens = estimate.output_tokens;
    log.total_tokens = estimate.total_tokens;
    log.usage_estimated = true;
    true
}

fn superseded_stream_update(log: &UsageLog, status: Option<&str>) -> bool {
    log.completed_at_ms > 0
        && !matches!(
            log.stream_status.as_deref(),
            None | Some("pending" | "streaming")
        )
        && log.usage_state != UsageState::Pending
        && matches!(
            status,
            Some("pending" | "streaming" | "client_cancelled" | "interrupted")
        )
}

#[allow(clippy::too_many_arguments)] // Stream completion fields are applied atomically to one log.
fn apply_stream_usage_fields(
    log: &mut UsageLog,
    status_code: u16,
    duration_ms: u128,
    first_token_ms: Option<u128>,
    usage: TokenUsage,
    usage_parse_error: bool,
    usage_estimated: bool,
    stream_status: Option<&str>,
) -> bool {
    let mut router_visible_changed =
        log.status_code != status_code || log.duration_ms != duration_ms;
    if log.content_estimate()
        && !usage_estimated
        && (TokenUsage {
            credit_usage: None,
            ..usage
        })
        .has_observation()
    {
        log.clear_content_estimate();
        router_visible_changed = true;
    }
    log.status_code = status_code;
    log.duration_ms = duration_ms;

    if let Some(first_token_ms) = first_token_ms.filter(|_| log.first_token_ms.is_none()) {
        router_visible_changed = true;
        log.first_token_ms = Some(first_token_ms);
    }
    if let Some(input_tokens) = usage.input_tokens {
        router_visible_changed |= log.input_tokens != Some(input_tokens);
        log.input_tokens = Some(input_tokens);
    }
    if let Some(raw_input_tokens) = usage.raw_input_tokens {
        log.raw_input_tokens = Some(raw_input_tokens);
    }
    if let Some(output_tokens) = usage.output_tokens {
        router_visible_changed |= log.output_tokens != Some(output_tokens);
        log.output_tokens = Some(output_tokens);
    }
    if let Some(cache_read_tokens) = usage.cache_read_tokens {
        router_visible_changed |= log.cache_read_tokens != Some(cache_read_tokens);
        log.cache_read_tokens = Some(cache_read_tokens);
    }
    if let Some(cache_creation_tokens) = usage.cache_creation_tokens {
        router_visible_changed |= log.cache_creation_tokens != Some(cache_creation_tokens);
        log.cache_creation_tokens = Some(cache_creation_tokens);
        router_visible_changed |= log.cache_creation_details != usage.cache_creation_details;
        log.cache_creation_details = usage.cache_creation_details;
    }
    if let Some(total_tokens) = usage.total_tokens {
        router_visible_changed |= log.total_tokens != Some(total_tokens);
        log.total_tokens = Some(total_tokens);
    }
    if let Some(credit_usage) = usage.credit_usage {
        router_visible_changed |= log.credit_usage != Some(credit_usage);
        log.credit_usage = Some(credit_usage);
    }
    // The terminal owner supplies the precise reason. Keep the existing
    // client_error stream state for health, accounting and legacy readers.
    let next_stream_status = stream_status
        .map(|status| {
            if status == super::context_length::CODE {
                "client_error"
            } else {
                status
            }
        })
        .map(str::to_string)
        .or_else(|| log.stream_status.clone());
    let same_terminal = log.completed_at_ms > 0
        && log.stream_status.is_some()
        && log.stream_status == next_stream_status
        && log.usage_state != UsageState::Pending;
    router_visible_changed |= log.stream_status != next_stream_status;
    log.stream_status = next_stream_status;

    let next_usage_state = usage_state_for_stream(usage, usage_parse_error, stream_status);
    router_visible_changed |= log.usage_state != next_usage_state;
    log.usage_state = next_usage_state;
    log.upstream_duration_ms = duration_ms;
    router_visible_changed |= usage_estimated && !log.usage_estimated;
    log.usage_estimated |= usage_estimated;
    if next_usage_state == UsageState::Pending {
        log.completed_at_ms = 0;
        log.end_to_end_duration_ms = 0;
        log.outcome = UsageOutcome::Pending;
    } else {
        if !same_terminal {
            log.completed_at_ms = crate::infra::time::now_ms();
        }
        log.end_to_end_duration_ms = log.completed_at_ms.saturating_sub(log.started_at_ms);
        log.outcome = if next_usage_state == UsageState::Interrupted {
            UsageOutcome::Interrupted
        } else {
            UsageOutcome::from_status(status_code)
        };
        log.failure_kind = if log.outcome == UsageOutcome::Success {
            None
        } else if log.failure_kind.as_deref() == Some("upstream_outcome_unknown") {
            // A response-body timeout, cancellation or protocol failure must
            // not turn a sent WorkBuddy attempt with missing usage into $0.
            log.failure_kind.clone()
        } else {
            stream_status.map(str::to_string)
        };
    }
    if router_visible_changed {
        log.usage_revision = log.usage_revision.saturating_add(1);
    }
    router_visible_changed
}

fn usage_state_for_stream(
    usage: TokenUsage,
    parse_error: bool,
    stream_status: Option<&str>,
) -> UsageState {
    if parse_error {
        return UsageState::ParseError;
    }
    if matches!(stream_status, Some("pending" | "streaming")) {
        return UsageState::Pending;
    }
    if matches!(
        stream_status,
        Some("client_cancelled" | "interrupted" | "timeout")
    ) {
        return UsageState::Interrupted;
    }
    if usage.has_observation() {
        UsageState::Observed
    } else {
        UsageState::Missing
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use axum::routing::post;
    use axum::{Json, Router};
    use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
    use base64::Engine;
    use serde_json::{json, Value};
    use tokio::sync::Mutex;

    use super::*;
    use crate::cli::Cli;
    use crate::domain::providers::model::{AppKind, Provider, ProviderType};
    use crate::domain::settings::config::RouterIdentity;
    use crate::domain::sharing::shares::{ShareBinding, UpsertShareInput};
    use crate::logging::{LogCapture, RING_BUFFER_CAPACITY};
    use crate::state::ServerStateInner;

    #[tokio::test]
    async fn terminal_stream_update_resyncs_router_log_with_final_usage() {
        const REQUEST_ID: &str = "550e8400-e29b-41d4-a716-446655440001";

        let payloads = Arc::new(Mutex::new(Vec::<Value>::new()));
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let router_addr = listener.local_addr().unwrap();
        let router = Router::new()
            .route(
                "/v1/share-request-logs/batch-sync",
                post(
                    |axum::extract::State(payloads): axum::extract::State<
                        Arc<Mutex<Vec<Value>>>,
                    >,
                     Json(body): Json<Value>| async move {
                        let acks = body["logs"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|log| {
                                json!({
                                    "requestId": log["requestId"],
                                    "usageRevision": log["usageRevision"],
                                })
                            })
                            .collect::<Vec<_>>();
                        payloads.lock().await.push(body);
                        Json(json!({"ok": true, "acks": acks}))
                    },
                ),
            )
            .with_state(payloads.clone());
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });

        let state = test_state();
        let mut config = state.config_snapshot().await;
        config.router.url = Some(format!("http://{router_addr}"));
        config.router.identity = Some(RouterIdentity {
            installation_id: "inst-stream-usage".to_string(),
            public_key: BASE64_STANDARD.encode([8_u8; 32]),
            private_key: BASE64_STANDARD.encode([7_u8; 32]),
            control_secret: Some("control-secret".to_string()),
        });
        state.replace_config(config).await.unwrap();

        let stored = state
            .mutate_providers_immediate(|providers| {
                providers.upsert(
                    AppKind::Codex,
                    Provider {
                        id: "provider-stream-usage".to_string(),
                        name: "Provider Stream Usage".to_string(),
                        settings_config: json!({}),
                        category: None,
                        meta: None,
                        extra: BTreeMap::new(),
                    },
                )
            })
            .await
            .unwrap();
        state
            .mutate_shares_immediate(|shares| {
                shares
                    .upsert(UpsertShareInput {
                        id: Some("share-stream-usage".to_string()),
                        owner_email: Some("owner@example.com".to_string()),
                        app: AppKind::Codex,
                        provider_id: stored.provider.id.clone(),
                        provider_type: stored.provider_type,
                        display_name: Some("Stream Usage Share".to_string()),
                        enabled: None,
                        status: None,
                        subscription_level: None,
                        account_email: None,
                        quota_percent: None,
                        tunnel_subdomain: None,
                        token_limit: None,
                        parallel_limit: None,
                        expires_at: None,
                        free_access: None,
                        allow_personal_credits: None,
                        auto_consume_banked_reset: None,
                        banked_reset_expiry_lead_minutes: None,
                        previous_response_cache_enabled: None,
                        grok_media_policy: None,
                        auto_start: None,
                        description: None,
                        enabled_apps: None,
                        bindings: vec![ShareBinding {
                            app: AppKind::Codex,
                            provider_id: stored.provider.id.clone(),
                            provider_type: stored.provider_type,
                        }],
                        runtime_snapshot: None,
                        user_grants: BTreeMap::new(),
                    })
                    .unwrap()
            })
            .await
            .unwrap();

        let logged_request_id = log_usage(
            &state,
            &stored,
            200,
            5,
            UsageModelMetadata {
                model: Some("gpt-5.5".to_string()),
                requested_model: Some("gpt-5.5".to_string()),
                actual_model: Some("gpt-5.5".to_string()),
                actual_model_source: Some("response".to_string()),
            },
            TokenUsage::default(),
            UsageLogContext {
                request_id: Some(REQUEST_ID.to_string()),
                share_id: Some("share-stream-usage".to_string()),
                share_name: Some("Stream Usage Share".to_string()),
                data_source: Some("router_share".to_string()),
                is_streaming: true,
                stream_status: Some("pending".to_string()),
                ..UsageLogContext::default()
            },
        )
        .await;
        assert_eq!(logged_request_id, REQUEST_ID);
        let initial_sync =
            crate::state::sync_pending_router_share_logs(state.clone(), 100, true).await;
        assert_eq!(initial_sync.synced, 1);

        update_stream_usage(
            &state,
            &stored,
            REQUEST_ID,
            200,
            321,
            Some(42),
            TokenUsage {
                input_tokens: Some(11),
                output_tokens: Some(7),
                cache_read_tokens: Some(3),
                cache_creation_tokens: Some(2),
                total_tokens: Some(23),
                ..TokenUsage::default()
            },
            Some("completed"),
        )
        .await;
        let terminal_sync =
            crate::state::sync_pending_router_share_logs(state.clone(), 100, true).await;
        assert_eq!(terminal_sync.synced, 1);

        let payloads = payloads.lock().await;
        assert_eq!(payloads.len(), 2);
        assert_eq!(payloads[0]["logs"][0]["requestId"], REQUEST_ID);
        assert_eq!(payloads[0]["logs"][0]["inputTokens"], 0);
        assert_eq!(payloads[0]["logs"][0]["latencyMs"], 5);
        assert_eq!(payloads[0]["logs"][0]["usageState"], "pending");
        assert_eq!(payloads[0]["logs"][0]["streamStatus"], "pending");
        assert_eq!(payloads[0]["logs"][0]["usageRevision"], 1);
        assert_eq!(payloads[1]["logs"][0]["requestId"], REQUEST_ID);
        assert_eq!(payloads[1]["logs"][0]["statusCode"], 200);
        assert_eq!(payloads[1]["logs"][0]["latencyMs"], 321);
        assert_eq!(payloads[1]["logs"][0]["firstTokenMs"], 42);
        assert_eq!(payloads[1]["logs"][0]["inputTokens"], 11);
        assert_eq!(payloads[1]["logs"][0]["outputTokens"], 7);
        assert_eq!(payloads[1]["logs"][0]["cacheReadTokens"], 3);
        assert_eq!(payloads[1]["logs"][0]["cacheCreationTokens"], 2);
        assert_eq!(payloads[1]["logs"][0]["usageState"], "observed");
        assert_eq!(payloads[1]["logs"][0]["streamStatus"], "completed");
        assert_eq!(payloads[1]["logs"][0]["usageRevision"], 2);
        drop(payloads);

        let usage = state.usage_snapshot().await;
        let log = usage
            .logs
            .iter()
            .find(|log| log.request_id == REQUEST_ID)
            .unwrap();
        assert_eq!(log.stream_status.as_deref(), Some("completed"));
        assert_eq!(log.usage_state, UsageState::Observed);
        assert_eq!(log.usage_revision, 2);
        assert_eq!(log.router_sync_attempt_count, 1);
        assert!(log.router_last_synced_at_ms.is_some());
        assert!(log.router_last_sync_error.is_none());
    }

    fn pending_usage_log() -> UsageLog {
        let mut log = UsageLog::new(
            AppKind::Codex,
            "provider".to_string(),
            "Provider".to_string(),
            ProviderType::CodexOAuth,
            200,
            1,
            UsageModelMetadata {
                model: Some("gpt-5.4".to_string()),
                ..UsageModelMetadata::default()
            },
            TokenUsage::default(),
        );
        log.apply_context(UsageLogContext {
            is_streaming: true,
            stream_status: Some("pending".to_string()),
            ..UsageLogContext::default()
        });
        log
    }

    #[test]
    fn value_quota_stream_failure_keeps_unknown_until_a_successful_terminal() {
        let mut log = pending_usage_log();
        log.failure_kind = Some("upstream_outcome_unknown".into());
        apply_stream_usage_fields(
            &mut log,
            504,
            10,
            None,
            TokenUsage::default(),
            false,
            false,
            Some("upstream_error"),
        );
        assert_eq!(
            log.failure_kind.as_deref(),
            Some("upstream_outcome_unknown")
        );
        apply_stream_usage_fields(
            &mut log,
            200,
            20,
            None,
            TokenUsage {
                input_tokens: Some(0),
                output_tokens: Some(0),
                ..TokenUsage::default()
            },
            false,
            false,
            Some("completed"),
        );
        assert!(log.failure_kind.is_none());
    }

    #[test]
    fn stream_usage_state_distinguishes_explicit_zero_from_missing() {
        let mut log = pending_usage_log();
        assert_eq!(log.usage_state, UsageState::Pending);
        assert_eq!(log.usage_revision, 1);

        assert!(apply_stream_usage_fields(
            &mut log,
            200,
            10,
            Some(2),
            TokenUsage {
                input_tokens: Some(0),
                output_tokens: Some(0),
                ..TokenUsage::default()
            },
            false,
            false,
            Some("completed"),
        ));
        assert_eq!(log.usage_state, UsageState::Observed);
        assert_eq!(log.input_tokens, Some(0));
        assert_eq!(log.output_tokens, Some(0));
        assert_eq!(log.usage_revision, 2);

        let mut missing = pending_usage_log();
        apply_stream_usage_fields(
            &mut missing,
            200,
            10,
            None,
            TokenUsage::default(),
            false,
            false,
            Some("completed"),
        );
        assert_eq!(missing.usage_state, UsageState::Missing);
    }

    #[test]
    fn stream_usage_state_reports_parse_error_and_interruption() {
        let mut parse_error = pending_usage_log();
        apply_stream_usage_fields(
            &mut parse_error,
            200,
            10,
            None,
            TokenUsage::default(),
            true,
            false,
            Some("completed"),
        );
        assert_eq!(parse_error.usage_state, UsageState::ParseError);
        assert_eq!(parse_error.usage_revision, 2);

        let mut interrupted = pending_usage_log();
        apply_stream_usage_fields(
            &mut interrupted,
            200,
            10,
            None,
            TokenUsage {
                output_tokens: Some(4),
                ..TokenUsage::default()
            },
            false,
            false,
            Some("client_cancelled"),
        );
        assert_eq!(interrupted.usage_state, UsageState::Interrupted);
        assert_eq!(interrupted.output_tokens, Some(4));
        assert_eq!(interrupted.usage_revision, 2);
    }

    #[test]
    fn a_real_receipt_replaces_the_whole_estimate_even_if_partial() {
        let mut log = pending_usage_log();
        let mut measurement = super::super::token_estimate::Measurement::new(
            &Default::default(),
            ProviderType::Codex,
            "test",
            None,
            br#"{"input":"Hello"}"#,
        );
        measurement.observe(&json!({"choices":[{"delta":{"content":"hello"}}]}), None);
        apply_stream_usage_fields(
            &mut log,
            200,
            10,
            None,
            TokenUsage::default(),
            false,
            false,
            Some("completed"),
        );
        assert!(estimate_missing(&mut log, measurement, Default::default()));
        assert_eq!(log.usage_state, UsageState::Missing);
        assert!(!estimate_missing(&mut log, measurement, Default::default()));
        apply_stream_usage_fields(
            &mut log,
            200,
            11,
            None,
            TokenUsage {
                input_tokens: Some(123),
                ..Default::default()
            },
            false,
            false,
            Some("completed"),
        );
        assert_eq!(log.usage_state, UsageState::Observed);
        assert!(!log.usage_estimated);
        assert_eq!(
            (log.input_tokens, log.output_tokens, log.total_tokens),
            (Some(123), None, None)
        );
    }

    #[test]
    fn stream_usage_estimate_provenance_is_sticky() {
        let mut log = pending_usage_log();
        assert!(apply_stream_usage_fields(
            &mut log,
            200,
            10,
            None,
            TokenUsage {
                input_tokens: Some(10),
                ..TokenUsage::default()
            },
            false,
            true,
            Some("completed"),
        ));
        assert!(log.usage_estimated);
        apply_stream_usage_fields(
            &mut log,
            200,
            11,
            None,
            TokenUsage::default(),
            false,
            false,
            Some("completed"),
        );
        assert!(
            log.usage_estimated,
            "later updates must not erase provenance"
        );
    }

    fn test_state() -> crate::state::ServerState {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let config_dir =
            std::env::temp_dir().join(format!("tokenswitch-client-stream-usage-test-{nanos}"));
        ServerStateInner::load(
            Cli {
                host: IpAddr::V4(Ipv4Addr::LOCALHOST),
                port: 0,
                config_dir: Some(config_dir),
                web_dist_dir: None,
                log_level: "warn".to_string(),
                command: None,
            },
            Arc::new(LogCapture::new(RING_BUFFER_CAPACITY)),
        )
        .unwrap()
    }
}
