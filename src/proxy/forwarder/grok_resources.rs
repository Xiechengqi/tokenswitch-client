use super::*;
use crate::proxy::grok_resources as resources;

async fn resource_scope(
    state: &ServerState,
    execution: &ProviderExecution,
    headers: &HeaderMap,
) -> Result<[u8; 32], ProxyError> {
    let mut ctx = request_context_from_headers(headers);
    ctx.session_id = session(headers);
    scope_for_turn(state, execution, &ctx).await
}

pub(super) fn session(headers: &HeaderMap) -> Option<String> {
    optional_header(headers, "x-grok-conv-id")
        .or_else(|| optional_header(headers, "x-session-id"))
        .or_else(|| session_id_from_request(ProxyRoute::CodexResponses, headers, b""))
}

async fn scope_for_turn(
    state: &ServerState,
    execution: &ProviderExecution,
    ctx: &UsageLogContext,
) -> Result<[u8; 32], ProxyError> {
    let missing = ProxyError::response_context_unavailable;
    let principal = ctx
        .user_email
        .as_deref()
        .and_then(super::super::grok_replay::user_namespace)
        .ok_or_else(missing)?;
    let share = ctx.share_id.as_deref().ok_or_else(missing)?;
    let (ProviderType::GrokOAuth, account, identity) = execution
        .managed_account_identity_target()
        .ok_or_else(missing)?
    else {
        return Err(missing());
    };
    let (current, instance) = state
        .find_account_for_provider_with_incarnation(ProviderType::GrokOAuth, account)
        .await
        .ok_or_else(missing)?;
    if current.auth_identity_generation != identity || current.needs_relogin {
        return Err(missing());
    }
    let shares = state.shares.read().await;
    ensure_execution_matches_share_binding(execution, &shares, AppKind::Codex, share)?;
    let revision = shares.get(share).ok_or_else(missing)?.config_revision;
    let session = ctx.session_id.as_deref().unwrap_or_default();
    Ok(resources::scope(&[
        share,
        &revision.to_string(),
        &principal,
        session,
        &execution.stored.provider.id,
        &execution.plan.provider_revision.to_string(),
        &execution.plan.runtime_fingerprint,
        account,
        &instance.to_string(),
        &identity.to_string(),
    ]))
}

pub(super) async fn expand_ws(
    state: &ServerState,
    execution: &ProviderExecution,
    ctx: &UsageLogContext,
    body: &Value,
    model: Option<&str>,
    binary: bool,
) -> Result<AxumWsMessage, ProxyError> {
    let scope = scope_for_turn(state, execution, ctx).await?;
    let mut request = body.clone();
    if let Some(model) = model {
        request["model"] = json!(model);
    }
    // Native WS storage stays on this upstream connection. Only expand
    // explicitly local references before composing the native request.
    request["store"] = json!(false);
    resources::prepare(&state.grok_resources, scope, &mut request, false)?;
    let text = json!({"type":"response.create","response":request}).to_string();
    if text.len() > state.request_body_limits.default_bytes {
        return Err(ProxyError::bad_request(
            "Grok expanded WS request exceeds limit",
        ));
    }
    Ok(if binary {
        AxumWsMessage::Binary(text.into_bytes())
    } else {
        AxumWsMessage::Text(text)
    })
}

pub(super) async fn prepare(
    state: &ServerState,
    execution: &ProviderExecution,
    headers: &HeaderMap,
    route: ProxyRoute,
    request: &mut adapters::AdapterRequest,
    budget: Option<&RequestMemoryBudget>,
) -> Result<Option<Box<resources::Write>>, ProxyError> {
    if !execution.driver_is("oauth.grok_responses")
        || !matches!(
            route,
            ProxyRoute::CodexResponses | ProxyRoute::CodexResponsesCompact
        )
    {
        return Ok(None);
    }
    let compact = route == ProxyRoute::CodexResponsesCompact;
    let (mut document, _memory) = parse_previous_response_working_value(&request.body, budget)?;
    if !resources::needed(&document, compact) {
        return Ok(None);
    }
    let scope = resource_scope(state, execution, headers).await?;
    let write = resources::prepare(&state.grok_resources, scope, &mut document, compact)?;
    let (encoded, _output) = encode_previous_response_working_value(&document, budget)?;
    request.body = Bytes::from(encoded);
    if compact {
        request.upstream_endpoint = None;
        request.stream_requested = false;
        request.upstream_stream_requested = false;
    }
    Ok(write)
}

pub(crate) async fn lookup(
    state: ServerState,
    headers: HeaderMap,
    id: String,
    method: Method,
    query: Option<&str>,
) -> Result<Response, ProxyError> {
    let ctx = request_context_from_headers(&headers);
    let share_id = ctx
        .share_id
        .as_deref()
        .ok_or_else(ProxyError::response_context_unavailable)?;
    let (_, _lease) = state
        .validate_and_acquire_share_invocation_with_value_text(
            share_id,
            AppKind::Codex,
            ctx.user_email.as_deref(),
            crate::infra::time::now_ms() as i64,
            true,
        )
        .await
        .map_err(share_rejection_to_proxy_error)?;
    let execution = {
        let accounts = state.accounts_snapshot().await;
        let providers = state.providers.read().await;
        let shares = state.shares.read().await;
        select_share_execution(&providers, &shares, &accounts, AppKind::Codex, share_id)?.0
    };
    if openai_key::enabled(&execution) {
        let mut response =
            super::openai_background::lookup(&state, &execution, &ctx, &id, method, query).await?;
        super::openai_background::hold(&mut response, _lease);
        return Ok(response);
    }
    if method == Method::POST {
        return Err(ProxyError::response_context_unavailable());
    }
    let delete = method == Method::DELETE;
    ensure_managed_credential_persistence_available(&state, &execution)?;
    let scope = resource_scope(&state, &execution, &headers).await?;
    let document = state.grok_resources.lookup(scope, &id, delete)?;
    Ok(([(CACHE_CONTROL, "private, no-store")], axum::Json(document)).into_response())
}
