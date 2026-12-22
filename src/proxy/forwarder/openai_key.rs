//! The fixed OpenAI API Key profile uses the public Responses API. It
//! shares the bridge's admission, accounting and backpressure, but never
//! inherits ChatGPT headers, connection pooling or OAuth body rewriting.
use super::*;
use crate::domain::providers::runtime::RuntimeAuthRef;
use crate::proxy::codex_models::openai_api;

pub(super) fn enabled(execution: &ProviderExecution) -> bool {
    execution.plan.profile_id.as_str() == crate::domain::providers::openai_account::PROFILE
        && execution.driver_is("http.openai_responses")
        && matches!(
            execution.plan.auth_ref,
            RuntimeAuthRef::StaticCredential { .. }
        )
}

/// A picker compatibility hint only. Never use it to grant access. The
/// original headers are available before the public WS handshake is built.
pub(super) fn cli_compatibility(headers: &HeaderMap) -> bool {
    let Some((product, version)) = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .and_then(|ua| ua.split_ascii_whitespace().next())
        .and_then(|product| product.split_once('/'))
    else {
        return false;
    };
    matches!(product, "codex_cli_rs" | "codex-tui" | "codex_exec")
        && version.starts_with(|c: char| c.is_ascii_digit())
        && headers.get("originator").is_none_or(|origin| {
            matches!(
                origin.as_bytes(),
                b"codex_cli_rs" | b"codex-tui" | b"codex_exec" | b"codex_cli" | b"codex"
            )
        })
        && matches!(crate::proxy::codex_compat::strict(headers), Ok(false))
}

fn control_effort(value: &Value) -> Option<&str> {
    value["reasoning"]["effort"]
        .as_str()
        .or_else(|| value["reasoning_effort"].as_str())
}

fn controls(body: &Value) -> impl DoubleEndedIterator<Item = &Value> {
    std::iter::once(body).chain(
        body["input"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| item["type"] == "configuration_update"),
    )
}

/// Match the final typed configuration update, without inspecting tool data or
/// copying arbitrary caller-provided strings into usage logs.
pub(super) fn effort(body: &Value) -> Option<String> {
    let effort = controls(body).rev().find_map(control_effort)?;
    matches!(
        effort,
        "none"
            | "minimal"
            | "low"
            | "medium"
            | "high"
            | "xhigh"
            | "max"
            | "ultra"
            | "persistent"
            | "disabled"
    )
    .then(|| effort.to_owned())
}

pub(super) fn tier(body: &Value) -> Option<String> {
    controls(body)
        .rev()
        .find_map(|c| c["service_tier"].as_str())
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        })
        .map(str::to_owned)
}

fn normalize_control(value: &mut Value, model: openai_api::Model) -> bool {
    match model {
        openai_api::Model::Reasoning { levels, .. } => {
            // An empty menu used to persist "none". Pick the least expensive
            // supported level, not the normal default (e.g. high on 5.5 Pro).
            if control_effort(value) != Some("none") || levels.contains(&"none") {
                return false;
            }
            move_codex_reasoning_effort_alias(value);
            value["reasoning"]["effort"] = json!(levels[0]);
            true
        }
        openai_api::Model::NonReasoning => {
            let Some(object) = value.as_object_mut() else {
                return false;
            };
            let reasoning = object.remove("reasoning");
            let alias = object.remove("reasoning_effort");
            reasoning.is_some() || alias.is_some()
        }
        openai_api::Model::ChatOnly => false,
    }
}

fn normalize_cli_efforts(body: &mut Value) -> bool {
    let Some(model) = body["model"].as_str().and_then(openai_api::lookup) else {
        return false;
    };
    let mut changed = normalize_control(body, model);
    if let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) {
        items.retain_mut(|item| {
            if item["type"] != "configuration_update" || !normalize_control(item, model) {
                return true;
            }
            changed = true;
            // Drop only an update we just emptied. Other controls survive.
            item.as_object().is_none_or(|object| object.len() != 1)
        });
    }
    changed
}

/// Validate only protocol controls on the final wire model. Tool arguments,
/// metadata and function outputs are untrusted user data, never configuration.
fn validate_wire(body: &Value, websocket: bool) -> Result<(), ProxyError> {
    validate_controls(
        body,
        websocket,
        openai_api::features(body["model"].as_str().unwrap_or_default()),
    )
}

pub(super) fn validate_target(
    body: &Value,
    websocket: bool,
    stored: &StoredProvider,
) -> Result<(), ProxyError> {
    let id = body["model"].as_str().unwrap_or_default();
    let caps = openai_api::public_limits(
        id,
        openai_api::configured_rows(stored).filter_map(|(model, row)| (model == id).then_some(row)),
    );
    validate_controls(body, websocket, caps)
}

fn validate_controls(
    body: &Value,
    websocket: bool,
    features: Option<openai_api::Features>,
) -> Result<(), ProxyError> {
    if body
        .get("background")
        .is_some_and(|v| !v.is_null() && !v.is_boolean())
        || body.get("generate").is_some_and(|v| !v.is_boolean())
    {
        return Err(ProxyError::bad_request(
            "background and generate must be boolean",
        ));
    }
    if !websocket && (!body["stream_id"].is_null() || !body["generate"].is_null()) {
        return Err(ProxyError::bad_request(
            "stream_id and generate require WebSocket response.create",
        ));
    }
    if !body["background_options"].is_null()
        || (body["background"] == true && (websocket || body["store"] == false))
    {
        return Err(ProxyError::bad_request(
            "Background Responses require stored HTTP without background_options",
        ));
    }
    if !body["conversation"].is_null()
        || body["input"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v["type"] == "item_reference"))
    {
        return Err(ProxyError::bad_request(
            "Use explicit input history or a scoped previous_response_id",
        ));
    }
    let id = body["model"].as_str().unwrap_or_default();
    if openai_api::lookup(id) == Some(openai_api::Model::ChatOnly) {
        return Err(ProxyError::bad_request(
            "Chat-only model does not support Responses",
        ));
    }
    if crate::domain::usage::openai_media::contains(body, "input_audio")
        && !features.is_some_and(|f| f.audio)
    {
        return Err(ProxyError::bad_request(
            "Selected model does not support audio input",
        ));
    }
    if features.is_some_and(|f| {
        body["max_output_tokens"]
            .as_u64()
            .is_some_and(|n| n > f.output)
    }) {
        return Err(ProxyError::bad_request(
            "max_output_tokens exceeds the model output limit",
        ));
    }
    if features.is_some_and(|f| !f.streaming) && (websocket || body["stream"] == true) {
        return Err(ProxyError::bad_request(
            "Selected model requires non-streaming Responses",
        ));
    }
    if features.is_some_and(|f| !f.structured) && body["text"]["format"]["type"] == "json_schema" {
        return Err(ProxyError::bad_request(
            "Selected model does not support structured output",
        ));
    }
    let tool = |kind: &str| {
        body["tools"]
            .as_array()
            .is_some_and(|ts| ts.iter().any(|v| v["type"] == kind))
    };
    let persistent = &body["reasoning"]["experimental"]["persistent"];
    if (!persistent.is_null() || tool("clock"))
        && (!features.is_some_and(|f| f.persistent)
            || persistent["deadline"] != "24h"
            || !tool("clock")
            || controls(body).any(|c| control_effort(c).is_some() || !c["truncation"].is_null())
            || !body["multi_agent"].is_null()
            || tool("multi_agent"))
    {
        return Err(ProxyError::bad_request("Persistent reasoning requires gpt-6.3-astra, deadline=24h and clock without effort, truncation or multi-agent"));
    }
    if tool("video_read") && id != "gpt-6.3-astra" {
        return Err(ProxyError::bad_request("video_read requires gpt-6.3-astra"));
    }
    for control in controls(body) {
        if !std::ptr::eq(control, body)
            && !control["reasoning"]["experimental"]["persistent"].is_null()
        {
            return Err(ProxyError::bad_request(
                "Persistent reasoning requires explicit authorization",
            ));
        }
        if id == "gpt-6.3-astra"
            && (control["service_tier"] == "ultrafast" || control["reasoning"]["mode"] == "pro")
        {
            return Err(ProxyError::bad_request(
                "gpt-6.3-astra does not support service_tier=ultrafast or reasoning.mode=pro",
            ));
        }
        let Some(model) = openai_api::lookup(id) else {
            continue;
        };
        for value in [
            &control["reasoning"]["effort"],
            &control["reasoning_effort"],
        ]
        .into_iter()
        .filter(|v| !v.is_null())
        {
            let openai_api::Model::Reasoning { levels, .. } = model else {
                return Err(ProxyError::bad_request(
                    "Selected model does not support reasoning.effort",
                ));
            };
            if !value.as_str().is_some_and(|s| levels.contains(&s)) {
                return Err(ProxyError::bad_request(format!(
                    "Unsupported reasoning.effort for {id}. Supported values are {}",
                    levels.join(", ")
                )));
            }
        }
    }
    Ok(())
}

/// The compatibility hint is populated only for recognized non-strict CLI clients.
#[derive(Default)]
pub(super) struct CliControls {
    has_reasoning: bool,
    has_none: bool,
}

impl CliControls {
    pub(super) fn inspect(input: &Value) -> Self {
        let mut hint = Self::default();
        for value in controls(input) {
            hint.has_reasoning |=
                value.get("reasoning").is_some() || value.get("reasoning_effort").is_some();
            if control_effort(value) == Some("none") {
                hint.has_none = true;
                break;
            }
        }
        hint
    }

    pub(super) fn finalize_effort(
        self,
        request: &mut adapters::AdapterRequest,
        context: &mut UsageLogContext,
        memory: Option<&RequestMemoryBudget>,
        stored: &StoredProvider,
    ) -> Result<ValidatedMode, ProxyError> {
        context.effective_reasoning_effort = context.requested_reasoning_effort.clone();
        let target = request.actual_model.as_deref().or(request.model.as_deref());
        let needs_repair = match target.and_then(openai_api::lookup) {
            Some(openai_api::Model::Reasoning { levels, .. }) => {
                self.has_none && !levels.contains(&"none")
            }
            Some(openai_api::Model::NonReasoning) => self.has_reasoning,
            _ => false,
        };
        let _working = memory
            .map(|budget| {
                budget
                    .reserve(
                        RequestMemoryComponent::NormalizedBody,
                        crate::proxy::request_memory::json_parse_working_bytes(&request.body),
                    )
                    .map_err(|error| error.into_proxy_error())
            })
            .transpose()?;
        let mut wire: Value = serde_json::from_slice(&request.body)?;
        let converted = crate::proxy::openai_media_input::normalize(&mut wire)?;
        if (needs_repair && normalize_cli_efforts(&mut wire)) || converted {
            request.body = Bytes::from(serde_json::to_vec(&wire)?);
        }
        validate_target(&wire, false, stored)?;
        context.effective_reasoning_effort = effort(&wire);
        context.effective_service_tier = tier(&wire);
        context.client_service_tier = context.effective_service_tier.clone();
        Ok(ValidatedMode::from_validated(&wire))
    }
}

/// Derived exclusively from the final, validated Public API wire. No hints
/// from arbitrary JSON, OAuth effort aliases or previous WS turns.
#[derive(Clone, Copy, Default)]
pub(super) struct ValidatedMode {
    pub background: bool,
    persistent: bool,
}
impl ValidatedMode {
    pub fn from_validated(body: &Value) -> Self {
        Self {
            background: body["background"] == true,
            persistent: body["model"] == "gpt-6.3-astra"
                && body["reasoning"]["experimental"]["persistent"]["deadline"] == "24h",
        }
    }
    pub fn request_timeout(self, base: Duration) -> Duration {
        if self.persistent {
            base.max(Duration::from_secs(600))
        } else {
            base
        }
    }
    pub fn stream(
        self,
        first_byte: Option<Duration>,
        idle: Option<Duration>,
    ) -> StreamTimeoutConfig {
        if !self.persistent {
            return StreamTimeoutConfig { first_byte, idle };
        }
        StreamTimeoutConfig {
            first_byte: first_byte.map(|n| self.request_timeout(n)),
            idle: idle.map(|n| n.max(Duration::from_secs(900))),
        }
    }
    pub fn annotate(self, response: &mut Response) {
        if self.persistent && response.status().is_success() {
            response.headers_mut().insert(
                "x-tokenswitch-openai-persistent",
                HeaderValue::from_static("1"),
            );
        }
    }
}
pub(super) fn session(headers: &HeaderMap, body: &[u8]) -> Option<String> {
    [
        "x-tokenswitch-session-id",
        "session-id",
        "session_id",
        "x-session-id",
        "x-codex-session-id",
    ]
    .into_iter()
    .find_map(|key| validated_session_id(&optional_header(headers, key)?))
    .or_else(|| {
        let request: Value = serde_json::from_slice(body).ok()?;
        [
            "/metadata/session_id",
            "/metadata/sessionId",
            "/session_id",
            "/sessionId",
        ]
        .into_iter()
        .find_map(|pointer| validated_session_id(request.pointer(pointer)?.as_str()?))
    })
}

pub(super) fn insert_cache_key(
    execution: &ProviderExecution,
    context: &UsageLogContext,
    seed: &str,
    body: &mut Bytes,
) -> Result<(), ProxyError> {
    let RuntimeAuthRef::StaticCredential {
        credential_generation,
        ..
    } = execution.plan.auth_ref
    else {
        return Ok(());
    };
    let Some(key) = scoped_cache_key(
        execution,
        context,
        seed,
        "openai-api-key",
        credential_generation,
    ) else {
        return Ok(());
    };
    let mut request: Value = serde_json::from_slice(body)?;
    if request.get("prompt_cache_key").is_none() {
        request["prompt_cache_key"] = Value::String(key);
        *body = Bytes::from(serde_json::to_vec(&request)?);
    }
    Ok(())
}

pub(super) fn endpoint(execution: &ProviderExecution) -> Result<String, ProxyError> {
    if !enabled(execution) {
        return Err(ProxyError::bad_request("OpenAI API Key profile required"));
    }
    let origin = execution.plan.endpoint.as_str();
    // Keep the real policy fingerprint and origin in local authorization tests.
    // Override only the socket destination in test builds, restricted below.
    #[cfg(test)]
    let origin = execution
        .plan
        .driver_options
        .get("testOpenAiResponsesOrigin")
        .and_then(Value::as_str)
        .unwrap_or(origin);
    let url = adapters::join_upstream_url(origin, "/v1/responses");
    #[cfg(test)]
    if let Ok(parsed) = url::Url::parse(&url) {
        if parsed.host_str() == Some("127.0.0.1") && parsed.scheme() == "http" {
            return Ok(url);
        }
    }
    if url != "https://api.openai.com/v1/responses" {
        return Err(ProxyError::bad_request(
            "OpenAI API Key requires the public Responses endpoint",
        ));
    }
    Ok(url)
}

pub(super) fn websocket_target(
    execution: &ProviderExecution,
    accounts: &AccountStore,
    mut headers: Vec<(String, String)>,
) -> Result<PreparedResponsesWebSocketTarget, ProxyError> {
    let mut url = endpoint(execution)?;
    execution.apply_auth(
        &mut headers,
        &mut url,
        &execution.materialize_auth(accounts)?,
    )?;
    execution.finalize_outbound_identity(&mut headers)?;
    replace_or_push_owned_header(
        &mut headers,
        "openai-beta".into(),
        CODEX_RESPONSES_WEBSOCKET_BETA.into(),
    );
    Ok(PreparedResponsesWebSocketTarget {
        headers,
        ws_url: url.replacen("http", "ws", 1),
        pool_key: None,
    })
}

pub(super) fn validate_turn(
    body: Option<&Value>,
    entry: Option<&CachedResponsesWebSocket>,
) -> Result<(), ProxyError> {
    let Some(body) = body else {
        return Err(ProxyError::bad_request(
            "OpenAI API Key WebSocket requires response.create",
        ));
    };
    if codex_continuation::has_parent(body)?
        && !entry.is_some_and(|connection| {
            connection
                .socket
                .completed_response_ids
                .contains(body["previous_response_id"].as_str().unwrap_or_default())
        })
    {
        return Err(ProxyError::codex_parent_unavailable());
    }
    if body["background"] == true || !body["conversation"].is_null() {
        return Err(ProxyError::bad_request(
            "use explicit input history for OpenAI API Key WebSocket",
        ));
    }
    Ok(())
}

pub(super) fn native_frame(
    text: &str,
    single: Option<&str>,
    codex_cli: bool,
) -> Result<String, ProxyError> {
    let mut value: Value = serde_json::from_str(text)
        .map_err(|_| ProxyError::bad_request("invalid OpenAI response.create frame"))?;
    if value["type"] != "response.create" {
        return Err(ProxyError::bad_request("expected response.create"));
    }
    openai_ws::wrapped_controls(&mut value)?;
    if let Some(response) = value.get_mut("response") {
        let mut body = response.take();
        if !body.is_object() {
            return Err(ProxyError::bad_request("expected a response object"));
        }
        body["type"] = json!("response.create");
        value = body;
    }
    if let Some(model) = single {
        value["model"] = json!(model);
    }
    // The handshake fallback consumes this same normalized response body.
    if codex_cli {
        normalize_cli_efforts(&mut value);
    }
    if let Some(object) = value.as_object_mut() {
        object.remove("stream");
    }
    crate::proxy::openai_media_input::normalize(&mut value)?;
    validate_wire(&value, true)?;
    Ok(value.to_string())
}

pub(super) async fn http_fallback(
    state: &ServerState,
    execution: &ProviderExecution,
    body: &Value,
) -> Result<PreparedCodexHttpFallbackTarget, ProxyError> {
    // Fallback is limited to a failed handshake. Connection-local state
    // cannot be re-created by issuing another generation over HTTP.
    if codex_continuation::has_parent(body)? {
        return Err(ProxyError::codex_parent_unavailable());
    }
    if body["generate"] == false {
        return Err(ProxyError::bad_request(
            "WebSocket warm-up cannot fall back to a billable HTTP generation",
        ));
    }
    let mut url = endpoint(execution)?;
    let mut wire = body.clone();
    if let Some(map) = wire.as_object_mut() {
        for field in ["type", "stream_id", "generate"] {
            map.remove(field);
        }
    }
    wire["stream"] = json!(true);
    let mut request = adapters::adapter_for(AppKind::Codex, execution.stored.provider_type)
        .transform_request_for_route(
            Bytes::from(serde_json::to_vec(&wire)?),
            &execution.runtime_stored_view(),
            ProxyRoute::CodexResponses,
            None,
        )?;
    execution.enforce_model_policy(&mut request)?;
    execution.finalize_request(&mut request)?;
    let accounts = accounts_snapshot_for_execution_auth(state, execution).await?;
    let mut headers = owned_headers(
        adapters::adapter_for(AppKind::Codex, execution.stored.provider_type).build_headers(
            AppKind::Codex,
            &execution.runtime_stored_view(),
            &accounts,
        )?,
    );
    execution.apply_auth(
        &mut headers,
        &mut url,
        &execution.materialize_auth(&accounts)?,
    )?;
    execution.finalize_outbound_identity(&mut headers)?;
    let sent: Value = serde_json::from_slice(&request.body)?;
    validate_target(&sent, false, &execution.stored)?;
    let facts = WebsocketGenerationFacts {
        image_summary: None,
        model: codex_model_from_value(&sent),
        service_tier: tier(&sent),
        estimate: crate::domain::usage::value_pricing::RiskEstimate::from_request(
            request.body.len(),
            Some(&sent),
        ),
        resources: crate::domain::usage::value_pricing::public_response_plan(
            &sent,
            InferenceOperation::Responses,
        ),
    };
    Ok(PreparedCodexHttpFallbackTarget {
        http_client: state.http_client().await,
        url,
        headers,
        body: request.body,
        codex_policy: None,
        grok_catalog_hint: None,
        grok_wire: None,
        grok_effective_effort: None,
        codex_hosted_image_scope: None,
        codex_generation_facts: Some(facts),
        chat_bridge: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codex_key_cli_gate_excludes_sdk_desktop_and_strict_requests() {
        let mut headers = HeaderMap::new();
        assert!(!cli_compatibility(&headers));
        for ua in [
            "codex_exec/0.177.3",
            "codex_cli_rs/0.177.3",
            "codex-tui/0.177.3",
        ] {
            headers.insert("user-agent", ua.parse().unwrap());
            assert!(cli_compatibility(&headers));
        }
        headers.insert("originator", "codex_atlas".parse().unwrap());
        assert!(!cli_compatibility(&headers));
        headers.insert("originator", "codex_cli_rs".parse().unwrap());
        for ua in [
            "OpenAI/Python 1.0 codex_cli_rs/0.177.3",
            "codex_vscode/0.177.3",
            "codex_cli_rs/",
        ] {
            headers.insert("user-agent", ua.parse().unwrap());
            assert!(!cli_compatibility(&headers));
        }
        headers.insert(
            "user-agent",
            "codex_cli_rs/0.177.3 (Linux; x86) tty".parse().unwrap(),
        );
        assert!(cli_compatibility(&headers));
        headers.insert("x-codex-strict-compatibility", "true".parse().unwrap());
        assert!(!cli_compatibility(&headers));
    }

    #[test]
    fn codex_key_final_model_controls_legacy_effort_and_keeps_unrelated_json() {
        let raw = json!({"type":"response.create","response":{
            "model":"gpt-5.4", "reasoning":{"effort":"none","summary":"auto"},
            "input":[
              {"type":"configuration_update","reasoning_effort":"none"},
              {"type":"function_call_output","call_id":"abc","output":{"reasoning":{"effort":"none"}}},
              {"type":"configuration_update","reasoning":{"effort":"high"}}
            ],"metadata":{"reasoning_effort":"none"}
        }});
        let wire: Value = serde_json::from_str(
            &native_frame(&raw.to_string(), Some("gpt-5.4-pro"), true).unwrap(),
        )
        .unwrap();
        assert_eq!(wire["model"], "gpt-5.4-pro");
        assert_eq!(
            wire["reasoning"],
            json!({"effort":"medium","summary":"auto"})
        );
        assert_eq!(
            wire["input"][0],
            json!({"type":"configuration_update","reasoning":{"effort":"medium"}})
        );
        assert_eq!(wire["input"][1], raw["response"]["input"][1]);
        assert_eq!(wire["metadata"], raw["response"]["metadata"]);
        assert_eq!(effort(&wire).as_deref(), Some("high"));
        let mut again = wire.clone();
        assert!(!normalize_cli_efforts(&mut again));
        assert_eq!(again, wire);
        let original = raw["response"].clone();
        for id in [
            "gpt-6.3-astra-healthcare",
            "gpt-5.5-pro-2099-01-01",
            "gpt-5.4",
            "gpt-6-sol",
            "gpt-5.6-terra",
        ] {
            let mut body = original.clone();
            body["model"] = json!(id);
            let before = body.clone();
            assert!(!normalize_cli_efforts(&mut body));
            assert_eq!(body, before);
        }
        for val in [
            json!({}),
            json!({"reasoning":{"summary":"auto"}}),
            json!({"reasoning":{"effort":"minimal"}}),
        ] {
            let mut body = val;
            body["model"] = json!("gpt-6.2-sol");
            let before = body.clone();
            assert!(!normalize_cli_efforts(&mut body));
            assert_eq!(body, before);
        }
    }

    #[test]
    fn final_wire_rejects_only_real_protocol_controls() {
        for invalid in [
            json!({"reasoning":{"effort":"none"}}),
            json!({"input":[{"type":"configuration_update","reasoning_effort":"ultra"}]}),
            json!({"reasoning":{"mode":"pro"}}),
            json!({"service_tier":"ultrafast"}),
            json!({"background":true,"store":false}),
            json!({"stream_id":"a"}),
            json!({"generate":false}),
            json!({"input":[{"type":"item_reference","id":"foreign"}]}),
        ] {
            let mut body = invalid;
            body["model"] = json!("gpt-6.3-astra");
            assert!(validate_wire(&body, false).is_err(), "{body}");
        }
        assert!(validate_wire(&json!({"model":"gpt-6.3-astra","service_tier":"fast","input":[{"type":"function_call_output","output":{"reasoning":{"effort":"none"}}}]}),false).is_ok());
        assert!(validate_wire(&json!({"model":"gpt-5.5-pro"}), true).is_err());
        assert!(validate_wire(&json!({"model":"gpt-5.5-pro"}), false).is_ok());
    }
    #[test]
    fn openai_persistent_timeouts_reset_for_next_turn() {
        let body = json!({"model":"gpt-6.3-astra","reasoning":{"experimental":{"persistent":{"deadline":"24h"}}},"tools":[{"type":"clock"}]});
        validate_wire(&body, true).unwrap();
        let base = Some(Duration::from_secs(9));
        let mode = ValidatedMode::from_validated(&body);
        assert_eq!(
            mode.stream(base, base).first_byte,
            Some(Duration::from_secs(600))
        );
        assert_eq!(mode.stream(base, base).idle, Some(Duration::from_secs(900)));
        assert_eq!(mode.stream(None, None).idle, None);
        assert_eq!(
            ValidatedMode::from_validated(&json!({"model":"gpt-6.3-astra"}))
                .stream(base, base)
                .first_byte,
            base
        );
        let wrapped = json!({"type":"response.create","generate":false,"response":{"input":"hi","model":"gpt-6.3-astra"}});
        let normalized: Value =
            serde_json::from_str(&native_frame(&wrapped.to_string(), None, false).unwrap())
                .unwrap();
        assert!(!openai_ws::portable(&normalized));
    }

    #[test]
    fn public_persistent_reasoning_requires_one_complete_control_set() {
        let valid = json!({"model":"gpt-6.3-astra","reasoning":{"experimental":{"persistent":{"deadline":"24h"}}},"tools":[{"type":"clock"}]});
        assert!(validate_wire(&valid, false).is_ok());
        for (key, value) in [
            ("tools", json!([])),
            ("model", json!("gpt-6.2-sol")),
            (
                "input",
                json!([{"type":"configuration_update","reasoning":{"effort":"high"}}]),
            ),
            ("truncation", json!("auto")),
        ] {
            let mut bad = valid.clone();
            bad[key] = value;
            assert!(validate_wire(&bad, false).is_err(), "{key}");
        }
        assert_eq!(tier(&json!({"service_tier":"default","input":[{"type":"configuration_update","service_tier":"fast"},{"type":"function_call_output","output":{"service_tier":"ultrafast"}}]})).as_deref(),Some("fast"));
    }
    #[test]
    fn codex_key_non_reasoning_cleanup_preserves_other_controls_and_data() {
        let mut body = json!({
            "model":"gpt-4o-mini-2024-07-18", "reasoning":{"summary":"auto"},
            "input":[
                {"type":"configuration_update","reasoning_effort":"none"},
                {"type":"configuration_update","reasoning":{"effort":"low"},"instructions":"keep"},
                {"type":"function_call_output","output":{"reasoning":{"effort":"none"}}}
            ]
        });
        let hint = CliControls::inspect(&body);
        assert!(hint.has_none && hint.has_reasoning);
        assert_eq!(effort(&body).as_deref(), Some("low"));
        assert!(normalize_cli_efforts(&mut body));
        assert_eq!(
            body,
            json!({"model":"gpt-4o-mini-2024-07-18","input":[
                {"type":"configuration_update","instructions":"keep"},
                {"type":"function_call_output","output":{"reasoning":{"effort":"none"}}}
            ]})
        );
        assert!(effort(&body).is_none());
        assert!(!CliControls::inspect(&body).has_reasoning);
        assert!(!normalize_cli_efforts(&mut body));
    }

    #[test]
    fn codex_public_api_keeps_native_fields_and_does_not_guess_a_session() {
        let mut headers = HeaderMap::new();
        headers.insert("x-client-request-id", "per-request".parse().unwrap());
        assert!(session(&headers, b"{}").is_none());
        assert_eq!(
            session(&headers, br#"{"metadata":{"session_id":"codex_alpha"}}"#).as_deref(),
            Some("codex_alpha")
        );
        assert_eq!(
            session(&headers, br#"{"metadata":{"session_id":"alpha"}}"#).as_deref(),
            Some("alpha")
        );
        headers.insert("session-id", "stable".parse().unwrap());
        assert_eq!(session(&headers, b"{}").as_deref(), Some("stable"));
        let raw = json!({"type":"response.create","response":{"model":"client","input":"hello","temperature":0.3,"store":true,"stream":false}});
        let frame: Value =
            serde_json::from_str(&native_frame(&raw.to_string(), Some("fixed"), false).unwrap())
                .unwrap();
        assert_eq!(
            frame,
            json!({"type":"response.create","model":"fixed","input":"hello","temperature":0.3,"store":true})
        );
        let mut warmup =
            json!({"type":"response.create","generate":false,"response":{"model":"client"}});
        let frame: Value =
            serde_json::from_str(&native_frame(&warmup.to_string(), None, false).unwrap()).unwrap();
        assert_eq!(frame["generate"], false);
        warmup["response"]["generate"] = json!(true);
        assert!(native_frame(&warmup.to_string(), None, false).is_err());
        assert!(validate_turn(
            Some(&json!({"previous_response_id":"another-session"})),
            None
        )
        .is_err());
        assert!(validate_turn(None, None).is_err());
        assert!(!responses_websocket_http_replay_allowed(
            ResponsesWebsocketMode::OpenAiKey { codex_cli: false },
            false,
            Submission::Committed
        ));
    }
}
