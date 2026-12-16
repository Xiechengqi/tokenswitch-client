//! The fixed OpenAI API Key profile uses the public Responses API. It
//! shares the bridge's admission, accounting and backpressure, but never
//! inherits ChatGPT headers, connection pooling or OAuth body rewriting.
use super::*;
use crate::domain::providers::runtime::RuntimeAuthRef;

pub(super) fn enabled(execution: &ProviderExecution) -> bool {
    execution.plan.profile_id.as_str() == "codex.openai_api_key"
        && execution.driver_is("http.openai_responses")
        && matches!(
            execution.plan.auth_ref,
            RuntimeAuthRef::StaticCredential { .. }
        )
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

fn endpoint(execution: &ProviderExecution) -> Result<String, ProxyError> {
    if !enabled(execution) {
        return Err(ProxyError::bad_request("OpenAI API Key profile required"));
    }
    let url = adapters::join_upstream_url(&execution.plan.endpoint, "/v1/responses");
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

pub(super) fn native_frame(text: &str, single: Option<&str>) -> Result<String, ProxyError> {
    let mut value: Value = serde_json::from_str(text)
        .map_err(|_| ProxyError::bad_request("invalid OpenAI response.create frame"))?;
    if value["type"] != "response.create" {
        return Err(ProxyError::bad_request("expected response.create"));
    }
    if let Some(response) = value.get_mut("response") {
        value = response.take();
        if !value.is_object() {
            return Err(ProxyError::bad_request("expected a response object"));
        }
        value["type"] = json!("response.create");
    }
    if let Some(model) = single {
        value["model"] = json!(model);
    }
    if let Some(object) = value.as_object_mut() {
        object.remove("stream");
    }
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
    let mut url = endpoint(execution)?;
    let mut wire = body.clone();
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
    let facts = WebsocketGenerationFacts {
        image_summary: None,
        model: codex_model_from_value(&sent),
        service_tier: sent["service_tier"].as_str().map(str::to_owned),
        estimate: crate::domain::usage::value_pricing::RiskEstimate::from_request(
            request.body.len(),
            Some(&sent),
        ),
        resources: crate::domain::usage::value_pricing::resource_request_plan(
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
    })
}

#[cfg(test)]
mod tests {
    use super::*;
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
            serde_json::from_str(&native_frame(&raw.to_string(), Some("fixed")).unwrap()).unwrap();
        assert_eq!(
            frame,
            json!({"type":"response.create","model":"fixed","input":"hello","temperature":0.3,"store":true})
        );
        assert!(validate_turn(
            Some(&json!({"previous_response_id":"another-session"})),
            None
        )
        .is_err());
        assert!(validate_turn(None, None).is_err());
        assert!(!responses_websocket_http_replay_allowed(
            ResponsesWebsocketMode::OpenAiKey,
            false,
            true
        ));
    }
}
