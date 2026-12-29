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
    [
        "x-grok-conv-id",
        "x-session-id",
        "x-tokenswitch-session-id",
        "session-id",
        "session_id",
        "x-codex-session-id",
    ]
    .into_iter()
    .find_map(|name| optional_header(headers, name))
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
    let owner = {
        let accounts = state.accounts.read().await;
        let current = accounts
            .find_for_provider(ProviderType::GrokOAuth, Some(account))
            .ok_or_else(missing)?;
        if current.auth_identity_generation != identity || current.needs_relogin {
            return Err(missing());
        }
        if state.grok_resources.is_durable() {
            // Older stores have no owner. The scope also includes the account ID
            // and identity generation. A recreated account gets a fresh owner.
            accounts
                .grok_response_owner_ids
                .get(account)
                .cloned()
                .unwrap_or_else(|| "legacy".into())
        } else {
            accounts
                .account_incarnation(account)
                .ok_or_else(missing)?
                .to_string()
        }
    };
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
        &owner,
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
    root_session: &mut Option<String>,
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
    let write = resources::prepare_for_turn(
        &state.grok_resources,
        scope,
        &mut document,
        compact,
        root_session,
    )?;
    let compact = write.as_ref().is_some_and(|w| w.is_compact());
    if compact {
        // An explicit empty inventory also suppresses optional cache tool injection.
        document["tools"] = json!([]);
    }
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
        .map_err(|e| record_share_rejection(&state, ctx.request_id.as_deref(), e))?;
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
    if execution.driver_is("special.deepseek_account") {
        if !matches!(method, Method::GET | Method::DELETE) || query.is_some_and(|q| !q.is_empty()) {
            return Err(ProxyError::bad_request(
                "Unsupported DeepSeek response operation",
            ));
        }
        let scope = super::deepseek_response_scope(&state, &execution, &ctx)
            .await?
            .ok_or_else(|| ProxyError::not_found("Response not found"))?;
        let document = state
            .deepseek_runtime
            .responses
            .resource(scope, &id, delete)?;
        return Ok(([(CACHE_CONTROL, "private, no-store")], axum::Json(document)).into_response());
    }
    let scope = resource_scope(&state, &execution, &headers).await?;
    let document = state
        .grok_resources
        .lookup_resource(scope, &id, delete)
        .await?;
    Ok(([(CACHE_CONTROL, "private, no-store")], axum::Json(document)).into_response())
}

// A bridge belongs to one authorized downstream connection. Do not resume
// native server state on another socket, transport or model.
#[derive(Default)]
pub(super) struct NativeParents {
    socket: Option<Instant>,
    ids: VecDeque<(String, String)>,
}
impl NativeParents {
    pub(super) fn allows(
        &self,
        socket: Option<Instant>,
        body: &Value,
        fixed: Option<&str>,
    ) -> bool {
        if resources::has_trigger(body) {
            return false;
        }
        if body["previous_response_id"].is_null() {
            return true;
        }
        let Some(id) = body["previous_response_id"].as_str() else {
            return false;
        };
        if resources::is_local_id(id) {
            return true;
        }
        let model = super::super::grok::normalized_model(fixed.or_else(|| body["model"].as_str()));
        socket.is_some()
            && self.socket == socket
            && self.ids.iter().any(|(owned, m)| owned == id && *m == model)
    }
    pub(super) fn remember(&mut self, socket: Instant, body: &Value, message: &TungsteniteMessage) {
        let Some(bytes) = websocket_message_payload(message) else {
            return;
        };
        let Ok(event) = serde_json::from_slice::<Value>(bytes) else {
            return;
        };
        if event["type"] != "response.completed"
            || !matches!(
                super::super::response_semantics::classify_value(&event),
                SemanticObservation::SuccessTerminal
            )
        {
            return;
        }
        let Some(id) = event["response"]["id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 512 && s.trim() == *s)
        else {
            return;
        };
        let model = super::super::grok::normalized_model(body["model"].as_str());
        if model.len() > 256
            || event["response"]["model"].as_str().is_some_and(|reported| {
                super::super::grok::normalized_model(Some(reported)) != model
            })
        {
            return;
        }
        if self.socket != Some(socket) {
            self.socket = Some(socket);
            self.ids.clear();
        }
        self.ids.retain(|(owned, _)| owned != id);
        if self.ids.len() >= 32 {
            self.ids.pop_front();
        }
        self.ids.push_back((id.into(), model));
    }
}

#[test]
fn grok_native_parents_only_allow_success_on_the_same_socket_and_model() {
    let mut owners = NativeParents::default();
    let t = Instant::now();
    let turn = json!({"model":"grok-4.6","previous_response_id":"resp_x"});
    assert!(!owners.allows(Some(t), &turn, None));
    for status in ["failed", "completed"] {
        let terminal = TungsteniteMessage::Text(
            json!({"type":"response.completed","response":{"status":status,"id":"resp_x"}})
                .to_string(),
        );
        owners.remember(t, &turn, &terminal);
        assert_eq!(owners.allows(Some(t), &turn, None), status == "completed");
    }
    assert!(!owners.allows(Some(t + Duration::from_secs(1)), &turn, None));
    assert!(!owners.allows(None, &turn, None));
    assert!(!owners.allows(Some(t), &turn, Some("grok-4.7")));
}
