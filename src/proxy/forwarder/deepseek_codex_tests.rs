async fn deepseek_codex_fixture(
    name: &str,
) -> (
    ServerState,
    String,
    DeepSeekSessionFixtureObservations,
    tokio::task::JoinHandle<()>,
) {
    deepseek_codex_fixture_with_mode(name, DeepSeekSessionFixtureMode::Plain).await
}

async fn deepseek_codex_fixture_with_mode(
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
    state
        .mutate_shares_immediate(|shares| {
            shares.shares[0].previous_response_cache_enabled = true;
            shares.shares[0].tunnel_subdomain = Some(name.into());
            shares.shares[0].auto_start = true;
        })
        .await
        .unwrap();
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
async fn deepseek_rejected_token_records_bound_route_and_never_generates() {
    use std::sync::atomic::Ordering;
    let name = "deepseek-rejected-token";
    let (state, id, observed, server) =
        deepseek_codex_fixture_with_mode(name, DeepSeekSessionFixtureMode::InvalidCredential).await;
    let error = deepseek_codex_forward(
        &state,
        &id,
        name,
        ProxyRoute::CodexResponses,
        json!({"model":"deepseek-v4-pro","input":"hello"}),
    )
    .await
    .unwrap_err();
    assert_eq!(error.status, StatusCode::BAD_GATEWAY);
    assert_eq!(error.error_code(), "deepseek_credential_invalid");
    assert!(!error.retryable());
    assert!(!error.client_message().contains("secret-echo"));
    assert_eq!(observed.session_requests.load(Ordering::SeqCst), 1);
    assert_eq!(observed.pow_requests.load(Ordering::SeqCst), 0);
    assert_eq!(observed.completion_requests.load(Ordering::SeqCst), 0);
    let usage = state.usage.read().await;
    assert_eq!(usage.logs.len(), 1);
    assert_eq!(usage.logs[0].provider_id, id);
    assert!(usage.logs[0].model.is_some());
    assert_eq!(usage.logs[0].status_code, 502);
    server.abort();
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

#[tokio::test]
async fn deepseek_responses_branches_replay_only_the_parent_and_support_delete() {
    let name = "deepseek-codex-branches";
    let (state, provider, observed, server) = deepseek_codex_fixture(name).await;
    let send =
        |body| deepseek_codex_forward(&state, &provider, name, ProxyRoute::CodexResponses, body);
    let (_,_,first)=send(json!({"model":"deepseek-v4-pro","instructions":"old instructions","input":"original question","metadata":{"private":"opaque metadata"}})).await.unwrap();
    let root: Value = serde_json::from_str(&first).unwrap();
    let id = root["id"].as_str().unwrap();
    assert!(id.starts_with("resp_ds_"));
    for branch in ["branch A", "branch B"] {
        let (_,_,stream)=send(json!({"model":"deepseek-v4-pro","previous_response_id":id,"input":branch,"stream":true,"instructions":"new instructions"})).await.unwrap();
        let events: Vec<Value> = stream
            .lines()
            .filter_map(|line| serde_json::from_str(line.strip_prefix("data:")?.trim()).ok())
            .collect();
        assert_eq!(events.last().unwrap()["type"], "response.completed");
        for (n, event) in events.iter().enumerate() {
            assert_eq!(event["sequence_number"], n);
            if let Some(response) = event.get("response") {
                assert_eq!(response["id"], events[0]["response"]["id"]);
                assert_eq!(response["previous_response_id"], id);
            }
        }
    }
    let bodies = observed.completion_bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 3);
    for body in &bodies[1..] {
        let prompt = body["prompt"].as_str().unwrap();
        assert!(
            prompt.contains("original question")
                && prompt.contains("answer")
                && prompt.contains("new instructions"),
            "{prompt}"
        );
        assert!(!prompt.contains("old instructions") && !prompt.contains("opaque metadata"));
    }
    assert!(!bodies[2]["prompt"].as_str().unwrap().contains("branch A"));
    assert_ne!(bodies[1]["chat_session_id"], bodies[2]["chat_session_id"]);
    for method in [http::Method::GET, http::Method::DELETE] {
        let response = super::grok_resources::lookup(
            state.clone(),
            deepseek_forwarder_headers(name, "other-session"),
            id.into(),
            method,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
    let err = send(json!({"model":"deepseek-v4-pro","previous_response_id":id,"input":"lost"}))
        .await
        .unwrap_err();
    assert_eq!(err.status, StatusCode::CONFLICT);
    assert_eq!(observed.completion_bodies.lock().unwrap().len(), 3);
    server.abort();
}

// Optional SDK/CLI acceptance on loopback. No production credentials or external upstream.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "run scripts/smoke/deepseek-compat.sh against a local fixture"]
async fn deepseek_sdk_loopback() {
    let name = "deepseek-sdk-codex";
    let (state, provider, _, upstream) = deepseek_codex_fixture(name).await;
    let claude = "deepseek-sdk-claude";
    let (claude_state, claude_provider, _, claude_upstream) =
        deepseek_claude_fixture(claude, DeepSeekSessionFixtureMode::Plain).await;
    let app=axum::Router::new().fallback(move |method:http::Method,uri:http::Uri,body:Bytes|{
        let state=state.clone();
        let provider=provider.clone();
        let claude_state=claude_state.clone();
        let claude_provider=claude_provider.clone();
        async move {
            let path=uri.path();
            let result=if let Some(id)=path.strip_prefix("/v1/responses/"){
                super::grok_resources::lookup(state,deepseek_forwarder_headers(name,"sdk"),id.into(),method,None).await
            }else if path=="/v1/messages" {
                forward_for_test_surface(claude_state,ProxyRoute::ClaudeMessages,claude_provider,None,deepseek_forwarder_headers(claude,"sdk"),body).await
            }else if matches!(path,"/v1/responses"|"/v1/chat/completions") {
                let route=if path=="/v1/responses"{ProxyRoute::CodexResponses}else{ProxyRoute::CodexChatCompletions};
                forward_for_test_surface(state,route,provider,None,deepseek_forwarder_headers(name,"sdk"),body).await
            }else{return StatusCode::NOT_FOUND.into_response();};
            result.unwrap_or_else(|e|(e.status,axum::Json(json!({"error":{"message":e.client_message(),"type":"invalid_request_error"}}))).into_response())
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    println!(
        "DEEPSEEK_LOCAL=http://{}/v1",
        listener.local_addr().unwrap()
    );
    let _ = tokio::time::timeout(std::time::Duration::from_secs(180), async {
        axum::serve(listener, app).await
    })
    .await;
    upstream.abort();
    claude_upstream.abort();
}

fn deepseek_tool_fixture_response(body: &Value) -> Response {
    let prompt = body["prompt"].as_str().unwrap();
    let nonce = prompt
        .split_once("tool_calls nonce=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let value = if prompt.contains("wrong type") {
        "\"ten\""
    } else {
        "10"
    };
    let dsml = format!(
        r#"<||DSML||tool_calls nonce="{nonce}"><|DSML|invoke name="list_files"><|DSML|parameter name="limit" string="false">{value}</|DSML|parameter></|DSML|invoke></||DSML||tool_calls>"#
    );
    let first = json!({"p":"response/fragments","v":[{"type":"RESPONSE","content":&dsml[..4]}]});
    let second = json!({"v":&dsml[4..]});
    Response::builder().header(CONTENT_TYPE,"text/event-stream")
        .body(Body::from(format!("data: {first}\ndata: {second}\ndata: {{\"p\":\"response/status\",\"v\":\"FINISHED\"}}\n"))).unwrap()
}

#[tokio::test]
async fn deepseek_tool_batch_crosses_all_six_surfaces_without_leaking_markup() {
    for route in [
        ProxyRoute::ClaudeMessages,
        ProxyRoute::CodexChatCompletions,
        ProxyRoute::CodexResponses,
    ] {
        let name = format!("deepseek-tool-six-{route:?}").to_lowercase();
        let (state, provider, _, server) = if route == ProxyRoute::ClaudeMessages {
            deepseek_claude_fixture(&name, DeepSeekSessionFixtureMode::Tool).await
        } else {
            deepseek_codex_fixture_with_mode(&name, DeepSeekSessionFixtureMode::Tool).await
        };
        let schema = json!({"type":"object","properties":{"limit":{"type":"integer"}},"required":["limit"],"additionalProperties":false});
        let function = json!({"name":"list_files","strict":true,"parameters":schema});
        for stream in [false, true] {
            let mut request = json!({"model":"deepseek-v4-pro","stream":stream,"messages":[{"role":"user","content":"list files"}]});
            match route {
                ProxyRoute::ClaudeMessages => {
                    request["max_tokens"] = json!(256);
                    request["tools"] =
                        json!([{"name":"list_files","strict":true,"input_schema":schema}]);
                }
                ProxyRoute::CodexChatCompletions => {
                    request["tools"] = json!([{"type":"function","function":function}])
                }
                _ => {
                    request.as_object_mut().unwrap().remove("messages");
                    request["input"] = json!("list files");
                    request["tools"] = json!([function]);
                    request["tools"][0]["type"] = json!("function");
                }
            }
            let (_, _, output) =
                deepseek_codex_forward(&state, &provider, &name, route, request.clone())
                    .await
                    .unwrap();
            assert!(
                !output.contains("DSML")
                    && output.contains("list_files")
                    && output.contains("limit"),
                "{route:?}: {output}"
            );
            if route == ProxyRoute::CodexResponses {
                request["input"] = json!("wrong type");
                let failed = deepseek_codex_forward(&state, &provider, &name, route, request).await;
                if stream {
                    let output = failed.unwrap().2;
                    assert!(
                        output.contains("response.failed")
                            && !output.contains("response.completed")
                            && !output.contains("function_call_arguments")
                    );
                } else {
                    assert_eq!(failed.unwrap_err().status, StatusCode::BAD_GATEWAY);
                }
            }
        }
        server.abort();
    }
}

#[tokio::test]
async fn deepseek_signed_share_respects_response_cache_policy() {
    let name = "deepseek-wire";
    let (state, _, observed, server) = deepseek_codex_fixture(name).await;
    let mut config = state.config_snapshot().await;
    config.router.domain = Some("router.test".into());
    config.router.url = Some("http://127.0.0.1:9".into());
    config.router.identity = Some(crate::domain::settings::config::RouterIdentity {
        installation_id: "wire-fixture".into(),
        public_key: "fixture".into(),
        private_key: "fixture".into(),
        control_secret: Some("wire-control".into()),
    });
    state.replace_config(config).await.unwrap();
    let post = |body| {
        codex_wire_post_as(
            &state,
            name,
            "owner@example.com",
            "/v1/responses",
            body,
            &[],
        )
    };
    let request = json!({"model":"deepseek-v4-pro","input":"signed root"});
    let root = post(request.clone()).await;
    let status = root.status();
    let bytes = axum::body::to_bytes(root.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["store"], true);
    let child =
        json!({"model":"deepseek-v4-pro","previous_response_id":value["id"],"input":"follow up"});
    assert_eq!(post(child.clone()).await.status(), StatusCode::OK);
    state
        .mutate_shares_immediate(|shares| shares.shares[0].previous_response_cache_enabled = false)
        .await
        .unwrap();
    assert_eq!(post(child).await.status(), StatusCode::CONFLICT);
    let unstored = post(request).await;
    let bytes = axum::body::to_bytes(unstored.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap()["store"],
        false
    );
    assert_eq!(observed.completion_bodies.lock().unwrap().len(), 3);
    server.abort();
}
