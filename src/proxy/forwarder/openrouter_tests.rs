pub(crate) async fn openrouter_probe_fixture(
    state: &ServerState,
) -> (
    ProviderExecution,
    tokio::sync::mpsc::UnboundedReceiver<Value>,
    tokio::task::JoinHandle<()>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let (endpoint, _, server) = protocol_fixture(SseTestEnding::Lf, Some(tx)).await;
    let id = install_static_provider_with_mapping(
        state,
        ProviderType::OpenRouter,
        AppKind::Codex,
        "codex.openrouter",
        &endpoint,
        json!({"mode":"passthrough"}),
    )
    .await;
    let attempt = claude_timing_attempt(state, ProxyRoute::CodexResponses, &id).await;
    (attempt.execution.unwrap(), rx, server)
}

#[tokio::test]
async fn openrouter_forwards_and_logs_selected_models_for_json_and_sse() {
    use ProxyRoute::{ClaudeMessages, CodexResponses};
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (endpoint, _, server) = protocol_fixture(SseTestEnding::Lf, Some(tx)).await;
    let cases = [
        (
            ClaudeMessages,
            "claude.openrouter",
            "claude-haiku-4-5-20251001",
            None,
            "anthropic/claude-haiku-4.5",
        ),
        (
            CodexResponses,
            "codex.openrouter",
            "gpt-6.2-sol",
            None,
            "openai/gpt-6.2-sol",
        ),
        (
            CodexResponses,
            "codex.openrouter",
            "gpt-6.2-sol",
            Some("gpt-5.4"),
            "openai/gpt-5.4",
        ),
        (
            ClaudeMessages,
            "claude.openrouter",
            "anthropic/claude-sonnet-5-5",
            None,
            "anthropic/claude-sonnet-5-5",
        ),
        (
            ClaudeMessages,
            "claude.anthropic_api_key",
            "claude-opus-5",
            None,
            "claude-opus-5",
        ),
    ];
    for (route, profile, requested, fixed, expected) in cases {
        let kind = if profile == "claude.anthropic_api_key" {
            ProviderType::Claude
        } else {
            ProviderType::OpenRouter
        };
        let mapping = match fixed {
            Some(model) => json!({"mode":"single","upstreamModel":model}),
            None => {
                json!({"mode":"passthrough","requestFilter":{"mode":"allowlist","models":[requested]}})
            }
        };
        for stream in [false, true] {
            let state = forwarder_test_state("openrouter-model");
            let id = install_static_provider_with_mapping(
                &state,
                kind,
                route.app(),
                profile,
                &endpoint,
                mapping.clone(),
            )
            .await;
            let (path, body) = r5_timing_input(route, requested, stream);
            let (response, _) = Box::pin(r5_timing_forward(
                state.clone(),
                route,
                id,
                path,
                HeaderMap::new(),
                body,
            ))
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            let _ = collect_response_body(response).await;
            let wire = rx.try_recv().unwrap();
            assert_eq!(wire["model"], expected);
            assert_eq!(wire["stream"], stream);
            let usage = state.usage_snapshot().await;
            assert_eq!(usage.logs.len(), 1);
            assert_eq!(usage.logs[0].requested_model.as_deref(), Some(requested));
            assert_eq!(usage.logs[0].actual_model.as_deref(), Some(expected));
        }
    }
    server.abort();
}
