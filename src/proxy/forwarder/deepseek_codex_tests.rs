async fn deepseek_codex_fixture(
    name: &str,
) -> (
    ServerState,
    String,
    DeepSeekSessionFixtureObservations,
    tokio::task::JoinHandle<()>,
) {
    let (address, observed, server) =
        spawn_deepseek_session_fixture(DeepSeekSessionFixtureMode::Plain).await;
    let state = forwarder_test_state(name);
    let (provider_id, _) = install_deepseek_forwarder_test_provider_for_app(
        &state,
        name,
        format!("http://{address}"),
        AppKind::Codex,
    )
    .await;
    install_bound_test_share(
        &state,
        name,
        AppKind::Codex,
        ProviderType::DeepSeekAccount,
        &provider_id,
    )
    .await;
    (state, provider_id, observed, server)
}

async fn deepseek_codex_forward(
    state: &ServerState,
    provider_id: &str,
    share_id: &str,
    route: ProxyRoute,
    body: Value,
) -> Result<(StatusCode, String, String), ProxyError> {
    let response = forward_for_test_surface(
        state.clone(),
        route,
        provider_id.to_string(),
        None,
        deepseek_forwarder_headers(share_id, "codex-client-session"),
        Bytes::from(body.to_string()),
    )
    .await?;
    let status = response.status();
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    Ok((
        status,
        content_type,
        String::from_utf8(body.to_vec()).unwrap(),
    ))
}

#[tokio::test]
async fn deepseek_codex_responses_bridge_non_stream_and_stream() {
    let name = "deepseek-codex-responses";
    let (state, provider_id, observed, server) = deepseek_codex_fixture(name).await;

    let (status, content_type, body) = deepseek_codex_forward(
        &state,
        &provider_id,
        name,
        ProxyRoute::CodexResponses,
        json!({"model":"deepseek-v4-pro","input":"inspect codex","stream":false}),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert!(
        content_type.starts_with("application/json"),
        "{content_type}"
    );
    let value: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value["object"], "response", "{body}");
    assert!(body.contains("answer"), "{body}");
    let prompt = observed.completion_bodies.lock().unwrap()[0]["prompt"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(prompt.contains("inspect codex"), "{prompt}");

    let (status, content_type, body) = deepseek_codex_forward(
        &state,
        &provider_id,
        name,
        ProxyRoute::CodexResponses,
        json!({"model":"deepseek-v4-pro","input":"inspect stream","stream":true}),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type, "text/event-stream");
    assert!(body.contains("response.output_text.delta"), "{body}");
    assert!(body.contains("response.completed"), "{body}");
    assert!(!body.contains("content_block_delta"), "{body}");
    server.abort();
}

#[tokio::test]
async fn deepseek_codex_chat_completions_bridge_returns_openai_chat() {
    let name = "deepseek-codex-chat";
    let (state, provider_id, _observed, server) = deepseek_codex_fixture(name).await;
    let (status, _, body) = deepseek_codex_forward(
        &state,
        &provider_id,
        name,
        ProxyRoute::CodexChatCompletions,
        json!({
            "model":"deepseek-v4-pro",
            "stream":false,
            "messages":[{"role":"user","content":"inspect chat"}]
        }),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK);
    let value: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value["object"], "chat.completion", "{body}");
    assert_eq!(
        value["choices"][0]["message"]["content"], "answer",
        "{body}"
    );

    let (status, _, body) = deepseek_codex_forward(
        &state,
        &provider_id,
        name,
        ProxyRoute::CodexChatCompletions,
        json!({
            "model":"deepseek-v4-pro",
            "stream":true,
            "messages":[{"role":"user","content":"inspect chat stream"}]
        }),
    )
    .await
    .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("chat.completion.chunk"), "{body}");
    assert!(body.contains("[DONE]"), "{body}");
    server.abort();
}

#[tokio::test]
async fn deepseek_codex_remote_compaction_is_rejected_before_upstream() {
    let name = "deepseek-codex-compact";
    let (state, provider_id, observed, server) = deepseek_codex_fixture(name).await;
    let error = deepseek_codex_forward(
        &state,
        &provider_id,
        name,
        ProxyRoute::CodexResponsesCompact,
        json!({"model":"deepseek-v4-pro","input":"compact"}),
    )
    .await
    .unwrap_err();
    assert_eq!(error.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        observed
            .completion_requests
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    server.abort();
}

async fn wait_for_deleted_sessions(observed: &DeepSeekSessionFixtureObservations, count: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while observed.deleted_sessions.lock().unwrap().len() < count {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("upstream session was not deleted");
}

#[tokio::test]
async fn deepseek_single_use_chats_are_deleted_and_conversations_are_kept() {
    let name = "deepseek-session-cleanup";
    let (address, observed, server) =
        spawn_deepseek_session_fixture(DeepSeekSessionFixtureMode::Plain).await;
    let state = forwarder_test_state(name);
    let (provider_id, _) =
        install_deepseek_forwarder_test_provider(&state, name, format!("http://{address}")).await;
    install_bound_test_share(
        &state,
        name,
        AppKind::Claude,
        ProviderType::DeepSeekAccount,
        &provider_id,
    )
    .await;

    // A conversation id keeps the chat cached for the next turn.
    for stream in [false, true] {
        let response = forward_for_test_surface(
            state.clone(),
            ProxyRoute::ClaudeMessages,
            provider_id.clone(),
            None,
            deepseek_forwarder_headers(name, "kept-conversation"),
            deepseek_forwarder_request(stream),
        )
        .await
        .unwrap();
        axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(observed.deleted_sessions.lock().unwrap().is_empty());
    assert_eq!(
        observed
            .session_requests
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    // Without a conversation id each request is single use.
    let mut headers = deepseek_forwarder_headers(name, "unused");
    headers.remove("x-tokenswitch-session-id");
    for stream in [false, true] {
        let response = forward_for_test_surface(
            state.clone(),
            ProxyRoute::ClaudeMessages,
            provider_id.clone(),
            None,
            headers.clone(),
            deepseek_forwarder_request(stream),
        )
        .await
        .unwrap();
        axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
    }
    wait_for_deleted_sessions(&observed, 2).await;
    let deleted = observed.deleted_sessions.lock().unwrap().clone();
    assert_eq!(
        deleted,
        vec![
            "deepseek-session-2".to_string(),
            "deepseek-session-3".to_string()
        ]
    );
    // The bound Account's bearer is the only credential used for deletion.
    assert!(observed
        .authorizations
        .lock()
        .unwrap()
        .iter()
        .all(|value| value == "Bearer bound-deepseek-token"));
    server.abort();
}

async fn deepseek_claude_fixture(
    name: &str,
    mode: DeepSeekSessionFixtureMode,
) -> (
    ServerState,
    String,
    DeepSeekSessionFixtureObservations,
    tokio::task::JoinHandle<()>,
) {
    let (address, observed, server) = spawn_deepseek_session_fixture(mode).await;
    let state = forwarder_test_state(name);
    let (provider_id, _) =
        install_deepseek_forwarder_test_provider(&state, name, format!("http://{address}")).await;
    install_bound_test_share(
        &state,
        name,
        AppKind::Claude,
        ProviderType::DeepSeekAccount,
        &provider_id,
    )
    .await;
    (state, provider_id, observed, server)
}

#[tokio::test]
async fn deepseek_empty_completion_retries_once_on_a_new_chat_before_any_output() {
    for stream in [false, true] {
        let name = format!("deepseek-empty-once-{stream}");
        let (state, provider_id, observed, server) =
            deepseek_claude_fixture(&name, DeepSeekSessionFixtureMode::EmptyOnce).await;
        let response = forward_for_test_surface(
            state.clone(),
            ProxyRoute::ClaudeMessages,
            provider_id,
            None,
            deepseek_forwarder_headers(&name, "empty-conversation"),
            deepseek_forwarder_request(stream),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("answer"), "{body}");
        assert_eq!(
            body.matches("event: message_start").count(),
            usize::from(stream)
        );
        assert_eq!(
            observed.sessions.lock().unwrap().as_slice(),
            ["deepseek-session-1", "deepseek-session-2"]
        );
        // The retry is a fresh chat: no parent and the full prompt.
        let bodies = observed.completion_bodies.lock().unwrap().clone();
        assert!(bodies[1]["parent_message_id"].is_null());
        assert_eq!(bodies[0]["prompt"], bodies[1]["prompt"]);
        wait_for_deleted_sessions(&observed, 1).await;
        assert_eq!(
            observed.deleted_sessions.lock().unwrap().as_slice(),
            ["deepseek-session-1"]
        );
        server.abort();
    }
}

#[tokio::test]
async fn deepseek_repeated_empty_completion_is_a_bad_gateway() {
    let name = "deepseek-empty-always";
    let (state, provider_id, observed, server) =
        deepseek_claude_fixture(name, DeepSeekSessionFixtureMode::EmptyAlways).await;
    let error = forward_for_test_surface(
        state.clone(),
        ProxyRoute::ClaudeMessages,
        provider_id,
        None,
        deepseek_forwarder_headers(name, "empty-conversation"),
        deepseek_forwarder_request(true),
    )
    .await
    .unwrap_err();
    assert_eq!(error.status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        observed
            .completion_requests
            .load(std::sync::atomic::Ordering::SeqCst),
        2
    );
    server.abort();
}

#[tokio::test]
async fn deepseek_tool_conversation_sends_only_the_new_tail_on_the_cached_chat() {
    let name = "deepseek-tool-delta";
    let (state, provider_id, observed, server) =
        deepseek_claude_fixture(name, DeepSeekSessionFixtureMode::Plain).await;
    let tools = json!([{"name":"read_file","input_schema":{"type":"object"}}]);
    let turns = [
        json!({
            "model":"deepseek-v4-pro","max_tokens":64,"stream":false,"tools":tools,
            "system":"system rules",
            "messages":[{"role":"user","content":"inspect"}]
        }),
        json!({
            "model":"deepseek-v4-pro","max_tokens":64,"stream":false,"tools":tools,
            "system":"system rules",
            "messages":[
                {"role":"user","content":"inspect"},
                {"role":"assistant","content":[{"type":"tool_use","id":"call-a","name":"read_file","input":{"path":"a"}}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"call-a","content":"file contents"}]}
            ]
        }),
    ];
    for turn in turns {
        let response = forward_for_test_surface(
            state.clone(),
            ProxyRoute::ClaudeMessages,
            provider_id.clone(),
            None,
            deepseek_forwarder_headers(name, "tool-conversation"),
            Bytes::from(turn.to_string()),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
    }
    let bodies = observed.completion_bodies.lock().unwrap().clone();
    assert_eq!(
        observed.sessions.lock().unwrap().as_slice(),
        ["deepseek-session-1", "deepseek-session-1"]
    );
    let first = bodies[0]["prompt"].as_str().unwrap();
    let second = bodies[1]["prompt"].as_str().unwrap();
    assert!(first.contains("system rules"));
    // The nonce-bearing system contract is not re-sent on the same chat.
    assert!(!second.contains("system rules"), "{second}");
    assert!(
        second.contains("Tool result (read_file): file contents"),
        "{second}"
    );
    assert!(
        second.contains("Continue from the tool results"),
        "{second}"
    );
    server.abort();
}
