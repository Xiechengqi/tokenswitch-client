// Loopback upstreams exercise the actual Kiro forwarder without a vendor account.
async fn kiro_loopback(app: axum::Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}"), server)
}

#[tokio::test]
async fn kiro_catalog_recovery_rebinds_text_and_image_and_spends_one_refresh() {
    for (image, reject) in [(false, false), (true, false), (false, true)] {
        let hits = Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = hits.clone();
        let app = axum::Router::new().fallback(move |uri: axum::http::Uri, headers: HeaderMap| {
            let captured = captured.clone();
            async move {
                let token = headers
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                captured
                    .lock()
                    .unwrap()
                    .push((uri.path().to_string(), token.to_owned()));
                match uri.path() {
                    "/token" => axum::Json(
                        json!({"accessToken":"fresh","refreshToken":"rotated","expiresIn":3600}),
                    )
                    .into_response(),
                    "/models" if token == "Bearer fresh" => axum::Json(
                        json!({"models":[{"modelId":"claude-sonnet-4.8","tokenLimits":{"maxInputTokens":123456}}]}),
                    )
                    .into_response(),
                    "/models" => StatusCode::UNAUTHORIZED.into_response(),
                    _ if reject => StatusCode::UNAUTHORIZED.into_response(),
                    _ => {
                        let mut frames=kiro::fixture_event_frame("contextUsageEvent",&json!({"contextUsagePercentage":10.0}));
                        frames.extend(kiro_text_eventstream("done"));
                        Response::new(Body::from(frames))
                    },
                }
            }
        });
        let (url, server) = kiro_loopback(app).await;
        let name = format!("kiro-hot-catalog-{image}-{reject}");
        let state = forwarder_test_state(&name);
        let provider =
            install_kiro_test_provider(&state, &name, url.clone(), format!("{url}/token")).await;
        let mut providers = state.providers_snapshot().await;
        providers.providers[0].provider.settings_config["testKiroModelsUrl"] =
            json!(format!("{url}/models"));
        providers
            .rebuild_runtime_index(&state.accounts_snapshot().await)
            .unwrap();
        state.replace_provider_store_for_test(providers).await;
        let mut content = json!([{"type":"text","text":"hello"}]);
        if image {
            content.as_array_mut().unwrap().push(json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="}}));
        }
        let body = json!({"model":"claude-sonnet-4-8","max_tokens":10,"messages":[{"role":"user","content":content}]});
        let result = forward_for_test_surface(
            state,
            ProxyRoute::ClaudeMessages,
            provider,
            None,
            HeaderMap::new(),
            Bytes::from(body.to_string()),
        )
        .await
        .unwrap();
        assert_eq!(
            result.status(),
            if reject {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::OK
            }
        );
        if !reject {
            let message: Value =
                serde_json::from_slice(&collect_response_body(result).await).unwrap();
            assert_eq!(message["usage"]["input_tokens"], 12345);
        }
        let seen = hits.lock().unwrap();
        assert_eq!(
            seen.iter().filter(|(path, _)| path == "/token").count(),
            1,
            "{seen:?}"
        );
        assert_eq!(seen.iter().filter(|(path, _)| path == "/models").count(), 2);
        let generations: Vec<_> = seen
            .iter()
            .filter(|(path, _)| path.ends_with("generateAssistantResponse"))
            .collect();
        assert_eq!(generations.len(), 1, "{seen:?}");
        assert_eq!(generations[0].1, "Bearer fresh");
        server.abort();
    }
}

fn kiro_measured_frames() -> Vec<u8> {
    let mut frames = kiro::fixture_event_frame(
        "metadataEvent",
        &json!({"tokenUsage":{"inputTokens":12,"outputTokens":3}}),
    );
    frames.extend(kiro_text_eventstream("hello"));
    frames
}

#[tokio::test]
async fn kiro_usage_independent_of_chat_visibility_and_immediate_terminal_drop() {
    let (addr, server) = spawn_kiro_eventstream_upstream(kiro_measured_frames()).await;
    for (idx, (route, include)) in [
        (ProxyRoute::ClaudeMessages, None),
        (ProxyRoute::CodexResponses, None),
        (ProxyRoute::CodexChatCompletions, None),
        (ProxyRoute::CodexChatCompletions, Some(false)),
        (ProxyRoute::CodexChatCompletions, Some(true)),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("kiro-visible-usage-{idx}");
        let state = forwarder_test_state(&name);
        let provider = install_kiro_test_provider_for_app(
            &state,
            route.app(),
            &name,
            format!("http://{addr}"),
            "http://127.0.0.1:9/token".into(),
        )
        .await;
        let mut body: Value =
            serde_json::from_slice(&kiro_core03_body(route, "claude-sonnet-4-8", true)).unwrap();
        if let Some(include) = include {
            body["stream_options"] = json!({"include_usage":include});
        }
        let response = forward_for_test_surface(
            state.clone(),
            route,
            provider,
            None,
            HeaderMap::new(),
            Bytes::from(body.to_string()),
        )
        .await
        .unwrap();
        let mut stream = response.into_body().into_data_stream();
        let mut output = String::new();
        let terminal = match route {
            ProxyRoute::ClaudeMessages => "event: message_stop",
            ProxyRoute::CodexResponses => "response.completed",
            _ => "[DONE]",
        };
        while let Some(data) = stream.next().await {
            output.push_str(std::str::from_utf8(&data.unwrap()).unwrap());
            if output.contains(terminal) {
                break;
            }
        }
        drop(stream);
        assert!(output.contains(terminal), "{output}");
        if route == ProxyRoute::CodexChatCompletions {
            assert_eq!(
                output.contains("prompt_tokens"),
                include.unwrap_or(false),
                "{output}"
            );
        }
        let usage = state.usage_snapshot().await;
        assert_eq!(usage.logs.len(), 1);
        assert_eq!(usage.logs[0].total_tokens, Some(15), "{route:?}");
        assert_eq!(usage.logs[0].stream_status.as_deref(), Some("completed"));
    }
    server.abort();
}

#[tokio::test]
async fn kiro_verified_usage_survives_corrupt_tail_or_unpolled_drop() {
    for (idx, (streaming, poll)) in [(true, true), (false, true), (true, false)]
        .into_iter()
        .enumerate()
    {
        let mut frames = kiro_measured_frames();
        *frames.last_mut().unwrap() ^= 1;
        let (addr, server) = spawn_kiro_eventstream_upstream(frames).await;
        let name = format!("kiro-verified-usage-{idx}");
        let state = forwarder_test_state(&name);
        let provider = install_kiro_test_provider(
            &state,
            &name,
            format!("http://{addr}"),
            "http://127.0.0.1:9/token".into(),
        )
        .await;
        let route = ProxyRoute::ClaudeMessages;
        let result = forward_for_test_surface(
            state.clone(),
            route,
            provider,
            None,
            HeaderMap::new(),
            kiro_core03_body(route, "claude-sonnet-4-8", streaming),
        )
        .await;
        if !streaming {
            assert_eq!(result.unwrap_err().status, StatusCode::BAD_GATEWAY);
        } else if poll {
            let output = collect_response_body(result.unwrap()).await;
            assert!(String::from_utf8_lossy(&output).contains("KIRO_EVENT_STREAM_INVALID"));
        } else {
            drop(result.unwrap());
        }
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                let usage = state.usage_snapshot().await;
                if usage.logs.len() == 1
                    && (!poll && usage.logs[0].stream_status.as_deref() == Some("client_cancelled")
                        || poll && usage.logs[0].total_tokens == Some(15))
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("one settled usage record");
        server.abort();
    }
}

#[tokio::test]
async fn kiro_capacity_429_keeps_other_model_available_and_preserves_safe_retry_after() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let app = axum::Router::new().fallback(move || {
        let calls = calls.clone();
        async move {
            let reason = match calls.fetch_add(1, Ordering::SeqCst) {
                0 => "INSUFFICIENT_MODEL_CAPACITY",
                1 => return Response::new(Body::from(kiro_text_eventstream("ok"))),
                _ => "USER_REQUEST_RATE_EXCEEDED",
            };
            (
                StatusCode::TOO_MANY_REQUESTS,
                [("retry-after", "7")],
                axum::Json(json!({"reason": reason, "message":"private-diagnostics"})),
            )
                .into_response()
        }
    });
    let (url, server) = kiro_loopback(app).await;
    let state = forwarder_test_state("kiro-capacity");
    let provider = install_kiro_test_provider(
        &state,
        "kiro-capacity",
        url,
        "http://127.0.0.1:9/token".into(),
    )
    .await;
    let route = ProxyRoute::ClaudeMessages;
    for (idx, model) in ["claude-sonnet-4-8", "claude-opus-4-8", "claude-sonnet-4-8"]
        .into_iter()
        .enumerate()
    {
        let response = forward_for_test_surface(
            state.clone(),
            route,
            provider.clone(),
            None,
            HeaderMap::new(),
            kiro_core03_body(route, model, false),
        )
        .await
        .unwrap();
        if idx == 1 {
            assert_eq!(response.status(), StatusCode::OK);
        } else {
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(response.headers()["retry-after"], "7");
            let output = collect_response_body(response).await;
            assert!(!String::from_utf8_lossy(&output).contains("private-diagnostics"));
        }
        let accounts = state.accounts_snapshot().await;
        assert_eq!(
            accounts
                .find_for_provider(ProviderType::KiroOAuth, Some("kiro-capacity-account"))
                .unwrap()
                .rate_limited_until
                .is_some(),
            idx == 2
        );
    }
    server.abort();
}

#[tokio::test]
async fn kiro_compact_unexpected_tool_retries_with_inert_history_once() {
    let bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = bodies.clone();
    let app = axum::Router::new().fallback(move |axum::Json(body): axum::Json<Value>| {
        let observed = observed.clone();
        async move {
            let mut bodies = observed.lock().unwrap();
            bodies.push(body);
            let mut frames = kiro::fixture_event_frame(
                "metadataEvent",
                &json!({"tokenUsage":{"inputTokens":5,"outputTokens":1}}),
            );
            if bodies.len() == 1 {
                frames.extend(kiro::fixture_event_frame(
                    "toolUseEvent",
                    &json!({"name":"lookup","toolUseId":"unexpected","input":"{}","stop":true}),
                ));
                frames.extend(kiro::fixture_event_frame("endEvent", &json!({})));
            } else {
                frames.extend(kiro_text_eventstream("summary"));
            }
            Response::new(Body::from(frames))
        }
    });
    let (url, server) = kiro_loopback(app).await;
    let state = forwarder_test_state("kiro-inert-compact");
    let provider = install_kiro_test_provider_for_app(
        &state,
        AppKind::Codex,
        "kiro-inert-compact",
        url,
        "http://127.0.0.1:9/token".into(),
    )
    .await;
    let body = json!({"model":"claude-sonnet-4-8","input":[{"role":"user","content":"test"},
        {"type":"function_call","name":"lookup","call_id":"cid","arguments":"{}"},
        {"type":"function_call_output","call_id":"cid","output":"preserved"}]});
    let response = forward_for_test_surface(
        state,
        ProxyRoute::CodexResponsesCompact,
        provider,
        None,
        HeaderMap::new(),
        Bytes::from(body.to_string()),
    )
    .await
    .unwrap();
    let result: Value = serde_json::from_slice(&collect_response_body(response).await).unwrap();
    assert_eq!(result["status"], "completed");
    assert_eq!(result["usage"]["output_tokens"], 2);
    let calls = bodies.lock().unwrap();
    assert_eq!(calls.len(), 2);
    let retry = calls[1].to_string();
    for text in [
        "tokenswitch_compaction_history",
        "lookup",
        "cid",
        "preserved",
    ] {
        assert!(retry.contains(text), "{retry}");
    }
    server.abort();
}

#[tokio::test]
async fn kiro_responses_item_search_empty_result_and_empty_continuation_never_repeat_mcp() {
    let counts = Arc::new(std::sync::Mutex::new([0u32; 2]));
    let observed = counts.clone();
    let app = axum::Router::new().fallback(
        move |uri: axum::http::Uri, axum::Json(body): axum::Json<Value>| {
            let observed = observed.clone();
            async move {
                let mut counts = observed.lock().unwrap();
                if uri.path().ends_with("/mcp") {
                    counts[1] += 1;
                    assert!(body.to_string().contains("weather"));
                    return axum::Json(json!({
                        "id": body["id"],
                        "jsonrpc": "2.0",
                        "error": {"code": -32602, "message": "Tool returned no results"}
                    }))
                    .into_response();
                }
                counts[0] += 1;
                let mut frames = match counts[0] {
                    1 => kiro::fixture_event_frame(
                        "toolUseEvent",
                        &json!({
                            "toolUseId": "s",
                            "name": kiro::client_features::SEARCH_TOOL,
                            "input": json!({"queries":[{"value":"weather"}]}).to_string(),
                            "stop": true
                        }),
                    ),
                    2 => vec![],
                    _ => kiro::fixture_event_frame(
                        "assistantResponseEvent",
                        &json!({"content":"No matches"}),
                    ),
                };
                frames.extend(kiro::fixture_event_frame("endEvent", &json!({})));
                Response::new(Body::from(frames))
            }
        },
    );
    let (url, server) = kiro_loopback(app).await;
    let state = forwarder_test_state("kiro-empty-search");
    let provider = install_kiro_test_provider_for_app(
        &state,
        AppKind::Codex,
        "kiro-empty-search",
        url,
        "http://127.0.0.1:9/token".into(),
    )
    .await;
    let body = json!({"model":"claude-sonnet-4-8","input":[{"type":"additional_tools","tools":[{"type":"web_search","max_uses":1}]},{"role":"user","content":"weather"}]});
    let response = forward_for_test_surface(
        state,
        ProxyRoute::CodexResponses,
        provider,
        None,
        HeaderMap::new(),
        Bytes::from(body.to_string()),
    )
    .await
    .unwrap();
    let output = collect_response_body(response).await;
    assert!(String::from_utf8_lossy(&output).contains("No matches"));
    assert_eq!(*counts.lock().unwrap(), [3, 1]);
    server.abort();
}

#[tokio::test]
async fn kiro_ordinary_cancellation_after_verified_usage_settles_once() {
    let app = axum::Router::new().fallback(|| async {
        let stream = async_stream::stream! {
            let mut bytes = kiro::fixture_event_frame("metadataEvent", &json!({"tokenUsage":{"inputTokens":12,"outputTokens":3}}));
            bytes.extend(kiro::fixture_event_frame("assistantResponseEvent", &json!({"content":"visible output before disconnect"})));
            yield Ok::<_, std::convert::Infallible>(Bytes::from(bytes));
            std::future::pending::<()>().await;
        };
        Response::new(Body::from_stream(stream))
    });
    let (url, server) = kiro_loopback(app).await;
    let state = forwarder_test_state("kiro-drop-frame");
    let provider = install_kiro_test_provider(
        &state,
        "kiro-drop-frame",
        url,
        "http://127.0.0.1:9/token".into(),
    )
    .await;
    let share = "kiro-drop-frame-share";
    install_bound_test_share(
        &state,
        share,
        AppKind::Claude,
        ProviderType::KiroOAuth,
        &provider,
    )
    .await;
    let route = ProxyRoute::ClaudeMessages;
    let response = forward(
        state.clone(),
        route,
        None,
        test_share_headers(share),
        kiro_core03_body(route, "claude-sonnet-4-8", true),
    )
    .await
    .unwrap();
    let mut stream = response.into_body().into_data_stream();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let chunk = stream.next().await.unwrap().unwrap();
            if String::from_utf8_lossy(&chunk).contains("content_block_start") {
                break;
            }
        }
    })
    .await
    .unwrap();
    drop(stream);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let usage = state.usage_snapshot().await;
            let shares = state.shares.read().await;
            let count = shares.get(share).unwrap();
            if count.requests_count == 1 && count.tokens_used == 15 {
                assert_eq!(usage.logs.len(), 1);
                assert_eq!(
                    usage.logs[0].stream_status.as_deref(),
                    Some("client_cancelled")
                );
                assert_eq!(usage.logs[0].total_tokens, Some(15));
                break;
            }
            drop(shares);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    server.abort();
}

#[tokio::test]
async fn kiro_feature_scope_rejects_recreated_account_before_any_later_round() {
    let state = forwarder_test_state("kiro-recreate-scope");
    install_kiro_test_provider(
        &state,
        "kiro-recreate-scope",
        "http://127.0.0.1:9".into(),
        "http://127.0.0.1:9/token".into(),
    )
    .await;
    let mut accounts = state.accounts_snapshot().await;
    let attempts = KiroFeatureAttempts::default();
    let id = "kiro-recreate-scope-account";
    attempts.check_account(&accounts, id).unwrap();
    let old = accounts.account_incarnation(id).unwrap();
    accounts.account_incarnations.insert(id.to_owned(), old + 1);
    assert_eq!(
        attempts.check_account(&accounts, id).unwrap_err().status,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn kiro_invalid_bearer_is_recovered_once_and_old_rejections_are_coalesced() {
    for (reason, recover) in [
        ("UnauthorizedException", true),
        ("AccessDeniedException", false),
        ("FEATURE_NOT_SUPPORTED", false),
    ] {
        let tokens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let requests = tokens.clone();
        let app=axum::Router::new().fallback(move |uri:axum::http::Uri,headers:HeaderMap|{
            let requests=requests.clone();
            async move {
                if uri.path()=="/token"{
                    requests.fetch_add(1,Ordering::SeqCst);
                    return axum::Json(json!({"accessToken":"fresh","refreshToken":"rotated","expiresIn":3600})).into_response();
                }
                if headers["authorization"]=="Bearer fresh" {
                    return Response::new(Body::from(kiro_text_eventstream("done")));
                }
                (StatusCode::FORBIDDEN,axum::Json(json!({"code":reason,"message":"The bearer token included in the request is invalid."}))).into_response()
            }
        });
        let (url, server) = kiro_loopback(app).await;
        let name = format!("kiro-bearer-{reason}");
        let state = forwarder_test_state(&name);
        let provider =
            install_kiro_test_provider(&state, &name, url.clone(), format!("{url}/token")).await;
        let accounts = state.accounts_snapshot().await;
        let id = format!("{name}-account");
        let original = accounts
            .find_for_provider(ProviderType::KiroOAuth, Some(&id))
            .unwrap();
        let route = ProxyRoute::ClaudeMessages;
        let result = forward_for_test_surface(
            state.clone(),
            route,
            provider,
            None,
            HeaderMap::new(),
            kiro_core03_body(route, "claude-sonnet-4-8", false),
        )
        .await;
        assert_eq!(
            result.as_ref().is_ok_and(|r| r.status().is_success()),
            recover
        );
        if recover {
            state
                .refresh_rejected_kiro_credential(
                    &id,
                    original.auth_identity_generation,
                    accounts.account_incarnation(&id).unwrap(),
                    original.token_refresh_generation,
                )
                .await
                .unwrap();
        }
        assert_eq!(tokens.load(Ordering::SeqCst), usize::from(recover));
        server.abort();
    }
}

#[tokio::test]
async fn kiro_passthrough_sends_exact_claude_aliases_and_rejects_unlisted_models() {
    let sent = Arc::new(StdMutex::new(Vec::new()));
    let observed = sent.clone();
    let app = axum::Router::new().fallback(move |uri: axum::http::Uri, body: Bytes| {
        let observed = observed.clone();
        async move {
            if uri.path() == "/models" {
                return axum::Json(json!({"models":[
                    {"modelId":"claude-opus-4.8"},
                    {"modelId":"claude-haiku-4.5"},
                    {"modelId":"claude-sonnet-4.6"}
                ]}))
                .into_response();
            }
            let body: Value = serde_json::from_slice(&body).unwrap();
            let model = &body["conversationState"]["currentMessage"]["userInputMessage"]["modelId"];
            observed.lock().unwrap().push(model.clone());
            Response::new(Body::from(kiro_text_eventstream("done")))
        }
    });
    let (url, server) = kiro_loopback(app).await;
    let name = "kiro-passthrough-aliases";
    let state = forwarder_test_state(name);
    let provider = install_kiro_test_provider(&state, name, url.clone(), url.clone()).await;
    state
        .mutate_providers_immediate(move |providers| {
            let settings = &mut providers.providers[0].provider.settings_config;
            settings["testKiroModelsUrl"] = json!(format!("{url}/models"));
            settings["modelMapping"] = json!({"mode":"passthrough"});
        })
        .await
        .unwrap();
    let route = ProxyRoute::ClaudeMessages;
    for model in [
        "claude-opus-4-8",
        "claude-haiku-4-5-20251001",
        "claude-sonnet-4-6[1m]",
        "claude-sonnet-4-8",
    ] {
        let result = forward_for_test_surface(
            state.clone(),
            route,
            provider.clone(),
            None,
            HeaderMap::new(),
            kiro_core03_body(route, model, false),
        )
        .await;
        if model == "claude-sonnet-4-8" {
            let err = result.unwrap_err();
            assert_eq!(err.status, StatusCode::BAD_REQUEST);
            assert!(err.message.contains("not available to the bound account"));
        } else {
            assert_eq!(result.unwrap().status(), StatusCode::OK);
        }
    }
    server.abort();
    assert_eq!(
        *sent.lock().unwrap(),
        ["claude-opus-4.8", "claude-haiku-4.5", "claude-sonnet-4.6"]
    );
}

#[tokio::test]
async fn kiro_inference_requires_text_on_the_complete_selected_model() {
    let id = "claude-sonnet-5.5";
    let conflict = json!({"models":[
        {"modelId":id,"supportedInputTypes":["IMAGE"]},
        {"modelId":id,"inputModalities":["TEXT"]}
    ]});
    let cases = [
        (None, json!({}), true),
        (Some(json!(["TEXT"])), json!({}), true),
        (Some(json!([])), json!({}), false),
        (Some(json!(["IMAGE"])), json!({}), false),
        (Some(Value::Null), json!({}), false),
        (Some(json!(["TEXT", ""])), json!({}), false),
        (
            Some(json!(["TEXT"])),
            json!({"errors":[{"code":403}]}),
            false,
        ),
        (None, json!({"hasMore":true}), false),
        (None, json!({"nextPageToken":"tail"}), false),
        (None, conflict, false),
    ];
    for (i, (types, extra, expected)) in cases.into_iter().enumerate() {
        let mut page = json!({"models":[{"modelId":id}],"defaultModel":{"modelId":id}});
        if let Some(types) = types {
            page["models"][0]["supportedInputTypes"] = types;
        }
        page.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let outbound = sent.clone();
        let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
            let outbound = outbound.clone();
            let page = page.clone();
            async move {
                if uri.path() == "/models" {
                    return axum::Json(page).into_response();
                }
                outbound.fetch_add(1, Ordering::SeqCst);
                Response::new(Body::from(kiro_text_eventstream("done")))
            }
        });
        let (url, server) = kiro_loopback(app).await;
        let name = format!("kiro-inputs-{i}");
        let state = forwarder_test_state(&name);
        let provider =
            install_kiro_test_provider(&state, &name, url.clone(), format!("{url}/token")).await;
        let mut providers = state.providers_snapshot().await;
        let settings = &mut providers.providers[0].provider.settings_config;
        settings["testKiroModelsUrl"] = json!(format!("{url}/models"));
        settings["modelMapping"] = json!({"mode":"single","upstreamModel":id});
        providers
            .rebuild_runtime_index(&state.accounts_snapshot().await)
            .unwrap();
        state.replace_provider_store_for_test(providers).await;
        let body =
            json!({"model":id,"max_tokens":100,"messages":[{"role":"user","content":"hello"}]});
        let result = forward_for_test_surface(
            state,
            ProxyRoute::ClaudeMessages,
            provider,
            None,
            HeaderMap::new(),
            Bytes::from(body.to_string()),
        )
        .await;
        assert_eq!(result.is_ok(), expected, "{name}");
        assert_eq!(sent.load(Ordering::SeqCst), usize::from(expected), "{name}");
        server.abort();
    }
}

#[tokio::test]
async fn kiro_live_catalog_rejects_unsupported_input_and_limits_before_generation() {
    let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let outbound = sent.clone();
    let app=axum::Router::new().fallback(move |uri:axum::http::Uri,body:Bytes|{
        let outbound=outbound.clone();
        async move {
            if uri.path()=="/models" {
                return axum::Json(json!({"models":[{"modelId":"claude-sonnet-5.5","supportedInputTypes":["TEXT"],"tokenLimits":{"maxOutputTokens":128},
                    "additionalModelRequestFieldsSchema":{"properties":{"output_config":{"properties":{"effort":{"enum":["low","medium"]}}}}}}]})).into_response();
            }
            outbound.fetch_add(1,Ordering::SeqCst);
            let value:Value=serde_json::from_slice(&body).unwrap();
            assert_eq!(value["additionalModelRequestFields"]["output_config"]["effort"],"medium");
            Response::new(Body::from(kiro_text_eventstream("done")))
        }
    });
    let (url, server) = kiro_loopback(app).await;
    let name = "kiro-live-limits";
    let state = forwarder_test_state(name);
    let provider =
        install_kiro_test_provider(&state, name, url.clone(), format!("{url}/token")).await;
    let mut providers = state.providers_snapshot().await;
    providers.providers[0].provider.settings_config["testKiroModelsUrl"] =
        json!(format!("{url}/models"));
    providers.providers[0].provider.settings_config["modelMapping"] =
        json!({"mode":"single","upstreamModel":"claude-sonnet-5.5-thinking"});
    providers
        .rebuild_runtime_index(&state.accounts_snapshot().await)
        .unwrap();
    state.replace_provider_store_for_test(providers).await;
    for (max, image, ok) in [
        (0, false, false),
        (129, false, false),
        (50, true, false),
        (128, false, true),
    ] {
        let mut body = json!({"model":"claude-sonnet-5.5-thinking","max_tokens":max,"output_config":{"effort":"high"},"messages":[{"role":"user","content":"hello"}]});
        if image {
            body["messages"][0]["content"] = json!([{"type":"image","source":{"type":"base64","media_type":"image/png","data":"bad"}}]);
        }
        let res = forward_for_test_surface(
            state.clone(),
            ProxyRoute::ClaudeMessages,
            provider.clone(),
            None,
            HeaderMap::new(),
            Bytes::from(body.to_string()),
        )
        .await;
        if ok {
            assert_eq!(res.unwrap().status(), StatusCode::OK);
        } else {
            let err = res.unwrap_err();
            assert_eq!(err.status, StatusCode::BAD_REQUEST);
            if image {
                assert!(err.message.contains("image input"), "{}", err.message);
            }
        }
    }
    assert_eq!(sent.load(Ordering::SeqCst), 1);
    let usage = state.usage_snapshot().await;
    assert!(usage.logs.iter().any(
        |log| log.requested_reasoning_effort.as_deref() == Some("high")
            && log.effective_reasoning_effort.as_deref() == Some("medium")
    ));
    server.abort();
}

#[tokio::test]
async fn kiro_buffered_first_frame_and_idle_timeouts_retain_only_verified_usage() {
    for (observed, hosted) in [(false, false), (true, false), (true, true)] {
        let app=axum::Router::new().fallback(move ||async move{
            let stream=async_stream::stream! {
                let bytes=kiro::fixture_event_frame("metadataEvent",&json!({"tokenUsage":{"inputTokens":12,"outputTokens":3}}));
                if observed {yield Ok::<_,std::convert::Infallible>(Bytes::from(bytes.clone()));}
                for b in bytes {
                    yield Ok(Bytes::from(vec![b]));
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            Response::new(Body::from_stream(stream))
        });
        let (url, server) = kiro_loopback(app).await;
        let name = format!("kiro-buffered-idle-{observed}-{hosted}");
        let state = forwarder_test_state(&name);
        let provider =
            install_kiro_test_provider(&state, &name, url, "http://127.0.0.1:9/token".into()).await;
        set_kiro_test_stream_timeouts(
            &state,
            AppKind::Claude,
            &provider,
            if observed { 2000 } else { 250 },
            250,
        )
        .await;
        let mut body =
            json!({"model":"claude-sonnet-4-8","messages":[{"role":"user","content":"hello"}]});
        if hosted {
            body["tools"] = json!([{"type":"web_search_20250305","name":"web_search"}]);
        }
        let result = tokio::time::timeout(
            Duration::from_secs(3),
            forward_for_test_surface(
                state.clone(),
                ProxyRoute::ClaudeMessages,
                provider,
                None,
                HeaderMap::new(),
                Bytes::from(body.to_string()),
            ),
        )
        .await
        .unwrap();
        assert_eq!(result.unwrap_err().status, StatusCode::GATEWAY_TIMEOUT);
        let usage = state.usage_snapshot().await;
        assert_eq!(
            usage
                .logs
                .iter()
                .filter(|row| row.total_tokens == Some(15))
                .count(),
            usize::from(observed)
        );
        server.abort();
    }
}
