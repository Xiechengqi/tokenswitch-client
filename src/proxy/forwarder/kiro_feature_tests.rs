#[tokio::test]
async fn kiro_enhancement_stop_metadata_survives_every_public_surface() {
    for (reason, expected) in [
        ("MAX_TOKENS", "max_tokens"),
        ("CONTENT_FILTERED", "refusal"),
    ] {
        let mut frames =
            kiro::fixture_event_frame("assistantResponseEvent", &json!({"content":"answer"}));
        frames.extend(kiro::fixture_event_frame(
            "metadataEvent",
            &json!({"stopReason":reason,"stopDetails":{"refusal":{"category":"SAFETY","explanation":"cannot continue","internal":"private-marker"}}}),
        ));
        frames.extend(kiro::fixture_event_frame("endEvent", &json!({})));
        let (address, server) = spawn_kiro_eventstream_upstream(frames).await;
        for (index, route) in [
            ProxyRoute::ClaudeMessages,
            ProxyRoute::CodexChatCompletions,
            ProxyRoute::CodexResponses,
        ]
        .into_iter()
        .enumerate()
        {
            let state = forwarder_test_state(&format!("kiro-stop-{reason}-{index}"));
            let provider = install_kiro_test_provider_for_app(
                &state,
                route.app(),
                "kiro-stop",
                format!("http://{address}"),
                "http://127.0.0.1:9/token".into(),
            )
            .await;
            for streaming in [false, true] {
                let body = match route {
                    ProxyRoute::CodexResponses => {
                        json!({"model":"claude-sonnet-4-8","input":"hi","stream":streaming})
                    }
                    _ => {
                        json!({"model":"claude-sonnet-4-8","messages":[{"role":"user","content":"hi"}],"stream":streaming})
                    }
                };
                let response = forward_for_test_surface(
                    state.clone(),
                    route,
                    provider.clone(),
                    None,
                    HeaderMap::new(),
                    Bytes::from(body.to_string()),
                )
                .await
                .unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                let bytes = collect_response_body(response).await;
                let text = String::from_utf8(bytes.clone()).unwrap();
                assert!(!text.contains("private-marker"));
                if route == ProxyRoute::ClaudeMessages && reason == "CONTENT_FILTERED" {
                    assert!(
                        text.contains(r#""category":"safety""#) && text.contains("cannot continue"),
                        "{text}"
                    );
                } else if reason == "MAX_TOKENS" {
                    assert!(!text.contains("cannot continue"));
                }
                let marker = match route {
                    ProxyRoute::ClaudeMessages => expected,
                    ProxyRoute::CodexChatCompletions => {
                        if reason == "MAX_TOKENS" {
                            "length"
                        } else {
                            "content_filter"
                        }
                    }
                    _ => {
                        if reason == "MAX_TOKENS" {
                            "incomplete"
                        } else {
                            "content_filter"
                        }
                    }
                };
                assert!(
                    text.contains(marker),
                    "{route:?} stream={streaming}: {text}"
                );
            }
        }
        server.abort();
    }
}

#[tokio::test]
async fn kiro_enhancement_hosted_search_completes_on_bound_account_for_all_surfaces() {
    let observed = Arc::new(std::sync::Mutex::new(Vec::<(String, Value, String)>::new()));
    let handler_observed = observed.clone();
    let app=axum::Router::new().fallback(axum::routing::post(move |uri:axum::http::Uri, headers:HeaderMap, axum::Json(body):axum::Json<Value>| {
        let observed=handler_observed.clone();
        async move {
            let path=uri.path().to_string();
            observed.lock().unwrap().push((path.clone(),body.clone(),headers.get("authorization").unwrap().to_str().unwrap().to_string()));
            if path.ends_with("/mcp") {
                assert!(headers.contains_key("x-amzn-kiro-profile-arn"));
                return axum::Json(json!({"jsonrpc":"2.0","id":body["id"],"result":{"isError":false,"content":[{"type":"text","text":json!({"results":[{"url":"https://example.com/news","title":"News","snippet":"Current information"}]}).to_string()}]}})).into_response();
            }
            let searched=body.pointer("/conversationState/currentMessage/userInputMessage/userInputMessageContext/toolResults").and_then(Value::as_array).is_some_and(|results|!results.is_empty());
            let mut frames=if searched {kiro::fixture_event_frame("assistantResponseEvent",&json!({"content":"searched answer"}))} else {kiro::fixture_event_frame("toolUseEvent",&json!({"toolUseId":"search-call","name":kiro::client_features::SEARCH_TOOL,"input":"{\"query\":\"current news\"}","stop":true}))};
            frames.extend(kiro::fixture_event_frame("metadataEvent",&json!({"tokenUsage":{"inputTokens":10,"outputTokens":5}})));
            frames.extend(kiro::fixture_event_frame("endEvent",&json!({})));
            Response::new(Body::from(frames))
        }
    }));
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    for (index, route) in [
        ProxyRoute::ClaudeMessages,
        ProxyRoute::CodexChatCompletions,
        ProxyRoute::CodexResponses,
    ]
    .into_iter()
    .enumerate()
    {
        let state = forwarder_test_state(&format!("kiro-hosted-{index}"));
        let provider = install_kiro_test_provider_for_app(
            &state,
            route.app(),
            "kiro-hosted",
            format!("http://{address}"),
            "http://127.0.0.1:9/token".into(),
        )
        .await;
        let share_id = "kiro-hosted-share";
        install_bound_test_share(
            &state,
            share_id,
            route.app(),
            ProviderType::KiroOAuth,
            &provider,
        )
        .await;
        for streaming in [false, true] {
            let mut body = match route {
                ProxyRoute::CodexResponses => {
                    json!({"model":"claude-sonnet-4-8","input":"latest news","tools":[{"type":"web_search"}]})
                }
                ProxyRoute::CodexChatCompletions => {
                    json!({"model":"claude-sonnet-4-8","messages":[{"role":"user","content":"latest news"}],"web_search_options":{}})
                }
                _ => {
                    json!({"model":"claude-sonnet-4-8","messages":[{"role":"user","content":"latest news"}],"tools":[{"type":"web_search_20250305","name":"web_search"}]})
                }
            };
            if streaming {
                body["tool_choice"] = match route {
                    ProxyRoute::CodexResponses => json!({"type":"web_search"}),
                    ProxyRoute::CodexChatCompletions => json!("auto"),
                    _ => {
                        json!({"type":"tool","name":"web_search","disable_parallel_tool_use":true})
                    }
                };
            }
            body["stream"] = json!(streaming);
            let response = forward(
                state.clone(),
                route,
                None,
                test_share_headers(share_id),
                Bytes::from(body.to_string()),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let text = String::from_utf8(collect_response_body(response).await).unwrap();
            assert!(
                text.contains("searched answer"),
                "{route:?} stream={streaming}: {text}"
            );
            if route != ProxyRoute::CodexChatCompletions {
                assert!(text.contains("web_search"), "{text}");
            }
            assert!(
                !text.contains(kiro::client_features::SEARCH_TOOL),
                "internal tool escaped: {text}"
            );
            assert_eq!(
                state
                    .account_in_flight
                    .snapshot()
                    .current(ProviderType::KiroOAuth, "kiro-hosted-account"),
                0
            );
        }
        let shares = state.shares.read().await;
        let share = shares.get(share_id).unwrap();
        assert_eq!(share.requests_count, 2);
        assert_eq!(share.tokens_used, 60);
        let usage = state.usage.read().await;
        let parents: Vec<_> = usage
            .logs
            .iter()
            .filter(|l| l.record_kind == UsageRecordKind::UserInference)
            .collect();
        assert_eq!(parents.len(), 2);
        for parent in parents {
            assert_eq!(parent.attempt_count, 2);
            let mut rounds: Vec<_> = usage
                .logs
                .iter()
                .filter(|l| l.parent_request_id.as_deref() == Some(parent.request_id.as_str()))
                .collect();
            rounds.sort_by_key(|l| l.attempt_count);
            assert_eq!(
                rounds.iter().map(|l| l.attempt_count).collect::<Vec<_>>(),
                vec![1, 2]
            );
            assert!(rounds
                .iter()
                .all(|l| l.record_kind == UsageRecordKind::InternalSupplemental));
            assert_eq!(
                rounds.iter().filter_map(|l| l.input_tokens).sum::<u64>(),
                20
            );
            assert_eq!(
                rounds.iter().filter_map(|l| l.output_tokens).sum::<u64>(),
                10
            );
        }
    }
    let observations = observed.lock().unwrap();
    assert_eq!(
        observations
            .iter()
            .filter(|(path, _, _)| path.ends_with("/mcp"))
            .count(),
        6
    );
    assert!(observations
        .iter()
        .all(|(_, _, authorization)| authorization == "Bearer kiro-old-access"));
    server.abort();
}

#[tokio::test]
async fn kiro_enhancement_compaction_executes_one_summary_and_restores_next_turn() {
    let seen = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let handler_seen = seen.clone();
    let app = axum::Router::new().fallback(axum::routing::post(
        move |axum::Json(body): axum::Json<Value>| {
            let seen = handler_seen.clone();
            async move {
                seen.lock().unwrap().push(body);
                let mut frames = kiro::fixture_event_frame(
                    "assistantResponseEvent",
                    &json!({"content":"summary marker"}),
                );
                frames.extend(kiro::fixture_event_frame("endEvent", &json!({})));
                Response::new(Body::from(frames))
            }
        },
    ));
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let state = forwarder_test_state("kiro-summary");
    let provider = install_kiro_test_provider_for_app(
        &state,
        AppKind::Codex,
        "kiro-summary",
        format!("http://{address}"),
        "http://127.0.0.1:9/token".into(),
    )
    .await;
    let response=forward_for_test_surface(state.clone(),ProxyRoute::CodexResponses,provider.clone(),None,HeaderMap::new(),Bytes::from(json!({"model":"claude-sonnet-4-8","input":[{"role":"user","content":"remember this"},{"type":"compaction_trigger"}]}).to_string())).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let compact: Value = serde_json::from_slice(&collect_response_body(response).await).unwrap();
    assert_eq!(compact["output"][0]["type"], "compaction");
    assert_eq!(seen.lock().unwrap().len(), 1);
    let response=forward_for_test_surface(state,ProxyRoute::CodexResponses,provider,None,HeaderMap::new(),Bytes::from(json!({"model":"claude-sonnet-4-8","input":[compact["output"][0].clone(),{"role":"user","content":"continue"}]}).to_string())).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let _ = collect_response_body(response).await;
    let seen = seen.lock().unwrap();
    assert!(seen[1].to_string().contains("summary marker"));
    assert!(!seen[0].to_string().contains("compaction_trigger"));
    server.abort();
}

#[tokio::test]
async fn kiro_enhancement_raw_arguments_arrive_before_upstream_completion() {
    let release = Arc::new(tokio::sync::Notify::new());
    let handler_release = release.clone();
    let app=axum::Router::new().fallback(axum::routing::post(move || {let release=handler_release.clone();async move {
        let stream=async_stream::stream! {
            yield Ok::<Bytes,std::io::Error>(Bytes::from(kiro::fixture_event_frame("toolUseEvent",&json!({"toolUseId":"call","name":"lookup","input":"{\"value\":","stop":false}))));
            release.notified().await;
            yield Ok(Bytes::from(kiro::fixture_event_frame("toolUseEvent",&json!({"toolUseId":"call","name":"lookup","input":"7}","stop":true}))));
            yield Ok(Bytes::from(kiro::fixture_event_frame("endEvent",&json!({}))));
        };
        Response::new(Body::from_stream(stream))
    }}));
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let state = forwarder_test_state("kiro-incremental");
    let provider = install_kiro_test_provider_for_app(
        &state,
        AppKind::Claude,
        "kiro-incremental",
        format!("http://{address}"),
        "http://127.0.0.1:9/token".into(),
    )
    .await;
    let response=forward_for_test_surface(state,ProxyRoute::ClaudeMessages,provider,None,HeaderMap::new(),Bytes::from(json!({"model":"claude-sonnet-4-8","stream":true,"messages":[{"role":"user","content":"lookup"}],"tools":[{"name":"lookup","input_schema":{"type":"object"}}]}).to_string())).await.unwrap();
    let mut stream = response.into_body().into_data_stream();
    let mut text = String::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(chunk) = stream.next().await {
            text.push_str(std::str::from_utf8(&chunk.unwrap()).unwrap());
            if text.contains("input_json_delta") {
                break;
            }
        }
    })
    .await
    .expect("arguments must arrive while upstream is waiting");
    assert!(
        text.contains("input_json_delta") && !text.contains("content_block_stop"),
        "{text}"
    );
    release.notify_one();
    while let Some(chunk) = stream.next().await {
        text.push_str(std::str::from_utf8(&chunk.unwrap()).unwrap());
    }
    assert!(text.contains("message_stop"));
    assert_eq!(
        text.matches("\"content_block\":{\"type\":\"tool_use\"")
            .count(),
        1
    );
    server.abort();
}

#[tokio::test]
async fn kiro_enhancement_cancelled_hosted_request_releases_account_guard() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let handler_entered = entered.clone();
    let app = axum::Router::new().fallback(axum::routing::post(move || {
        let entered = handler_entered.clone();
        async move {
            entered.notify_one();
            std::future::pending::<Response>().await
        }
    }));
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let state = forwarder_test_state("kiro-cancel-hosted");
    let provider = install_kiro_test_provider_for_app(
        &state,
        AppKind::Claude,
        "kiro-cancel-hosted",
        format!("http://{address}"),
        "http://127.0.0.1:9/token".into(),
    )
    .await;
    let response=forward_for_test_surface(state.clone(),ProxyRoute::ClaudeMessages,provider,None,HeaderMap::new(),Bytes::from(json!({"model":"claude-sonnet-4-8","stream":true,"messages":[{"role":"user","content":"search"}],"tools":[{"type":"web_search_20250305","name":"web_search"}]}).to_string())).await.unwrap();
    let reader = tokio::spawn(async move { collect_response_body(response).await });
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    assert_eq!(
        state
            .account_in_flight
            .snapshot()
            .current(ProviderType::KiroOAuth, "kiro-cancel-hosted-account"),
        1
    );
    reader.abort();
    let _ = reader.await;
    assert_eq!(
        state
            .account_in_flight
            .snapshot()
            .current(ProviderType::KiroOAuth, "kiro-cancel-hosted-account"),
        0
    );
    server.abort();
}

#[tokio::test]
async fn kiro_enhancement_structured_output_uses_requested_schema_on_all_surfaces() {
    let (address, server) = spawn_kiro_eventstream_upstream(kiro_text_eventstream(
        "preface {\"ok\":false}\nfinal {\"ok\":true}",
    ))
    .await;
    for (index, route) in [
        ProxyRoute::ClaudeMessages,
        ProxyRoute::CodexChatCompletions,
        ProxyRoute::CodexResponses,
    ]
    .into_iter()
    .enumerate()
    {
        let state = forwarder_test_state(&format!("kiro-structured-{index}"));
        let provider = install_kiro_test_provider_for_app(
            &state,
            route.app(),
            "kiro-structured",
            format!("http://{address}"),
            "http://127.0.0.1:9/token".into(),
        )
        .await;
        for streaming in [false, true] {
            let format = json!({"type":"json_schema","name":"answer","schema":{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false}});
            let mut body = match route {
                ProxyRoute::CodexResponses => {
                    json!({"model":"claude-sonnet-4-8","input":"answer","text":{"format":format}})
                }
                ProxyRoute::CodexChatCompletions => {
                    json!({"model":"claude-sonnet-4-8","messages":[{"role":"user","content":"answer"}],"response_format":{"type":"json_schema","json_schema":format}})
                }
                _ => {
                    json!({"model":"claude-sonnet-4-8","messages":[{"role":"user","content":"answer"}],"output_config":{"format":format}})
                }
            };
            body["stream"] = json!(streaming);
            let response = forward_for_test_surface(
                state.clone(),
                route,
                provider.clone(),
                None,
                HeaderMap::new(),
                Bytes::from(body.to_string()),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let text = String::from_utf8(collect_response_body(response).await).unwrap();
            assert!(
                !text.contains("preface") && !text.contains("false"),
                "{route:?} stream={streaming}: {text}"
            );
            assert!(text.contains("true"), "{text}");
        }
    }
    server.abort();
}

#[tokio::test]
async fn kiro_enhancement_model_and_mcp_share_one_forced_refresh() {
    let counts = Arc::new(std::sync::Mutex::new([0_usize; 3]));
    let handler_counts = counts.clone();
    let app=axum::Router::new().fallback(axum::routing::post(move |uri:axum::http::Uri,headers:HeaderMap|{let counts=handler_counts.clone();async move {
        if uri.path()=="/token" {counts.lock().unwrap()[0]+=1;return axum::Json(json!({"accessToken":"kiro-refreshed","refreshToken":"kiro-rotated","expiresIn":3600})).into_response();}
        if uri.path()=="/mcp" {counts.lock().unwrap()[2]+=1;assert_eq!(headers.get("authorization").unwrap(),"Bearer kiro-refreshed");return StatusCode::UNAUTHORIZED.into_response();}
        counts.lock().unwrap()[1]+=1;if headers.get("authorization").unwrap()=="Bearer kiro-old-access" {return StatusCode::UNAUTHORIZED.into_response();}
        let mut frames=kiro::fixture_event_frame("toolUseEvent",&json!({"toolUseId":"search","name":kiro::client_features::SEARCH_TOOL,"input":"{\"query\":\"news\"}","stop":true}));frames.extend(kiro::fixture_event_frame("endEvent",&json!({})));Response::new(Body::from(frames))
    }}));
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let state = forwarder_test_state("kiro-shared-refresh");
    let provider = install_kiro_test_provider_for_app(
        &state,
        AppKind::Claude,
        "kiro-shared-refresh",
        format!("http://{address}"),
        format!("http://{address}/token"),
    )
    .await;
    let error=forward_for_test_surface(state.clone(),ProxyRoute::ClaudeMessages,provider,None,HeaderMap::new(),Bytes::from(json!({"model":"claude-sonnet-4-8","messages":[{"role":"user","content":"search"}],"tools":[{"type":"web_search_20250305","name":"web_search"}]}).to_string())).await.unwrap_err();
    assert_eq!(error.status, StatusCode::UNAUTHORIZED);
    assert_eq!(*counts.lock().unwrap(), [1, 2, 1]);
    assert_eq!(
        state
            .account_in_flight
            .snapshot()
            .current(ProviderType::KiroOAuth, "kiro-shared-refresh-account"),
        0
    );
    server.abort();
}

#[tokio::test]
async fn kiro_forwards_ordered_tool_references_and_amazon_q_refuses_before_generation() {
    for product in [ProviderType::KiroOAuth, ProviderType::AmazonQOAuth] {
        let observed = Arc::new(StdMutex::new(Vec::<Value>::new()));
        let sent = observed.clone();
        let catalog_reads = Arc::new(AtomicUsize::new(0));
        let reads = catalog_reads.clone();
        let app = axum::Router::new().fallback(axum::routing::post(
            move |headers: HeaderMap, body: Bytes| {
                let sent = sent.clone();
                let reads = reads.clone();
                async move {
                    if let Some(catalog) = kiro_core03_catalog(&headers) {
                        reads.fetch_add(1, Ordering::SeqCst);
                        return catalog;
                    }
                    sent.lock()
                        .unwrap()
                        .push(serde_json::from_slice(&body).unwrap());
                    (
                        [(CONTENT_TYPE, "application/vnd.amazon.eventstream")],
                        kiro_text_eventstream("ok"),
                    )
                        .into_response()
                }
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let state = forwarder_test_state("kiro-refs-wire");
        let route = ProxyRoute::ClaudeMessages;
        let id = kiro_core03_provider(&state, product, route, &origin, &origin).await;
        for declare in [false, true] {
            let mut body = json!({
                "model": kiro_core03_model(product),
                "max_tokens": 16,
                "messages": [
                    {"role":"assistant","content":[{"type":"tool_use","id":"search","name":"ToolSearch","input":{}}]},
                    {"role":"user","content":[{"type":"tool_result","tool_use_id":"search","content":[
                        {"type":"text","text":"before"},
                        {"type":"tool_reference","tool_name":"lookup"},
                        {"type":"text","text":"after"}
                    ]}]}
                ]
            });
            if declare {
                body["tools"] = json!([{"name":"lookup","input_schema":{"type":"object"}}]);
            }
            let result = Box::pin(forward_for_test_surface(
                state.clone(),
                route,
                id.clone(),
                None,
                HeaderMap::new(),
                Bytes::from(body.to_string()),
            ))
            .await;
            if product == ProviderType::KiroOAuth && declare {
                collect_response_body(result.unwrap()).await;
                let requests = observed.lock().unwrap();
                assert_eq!(requests.len(), 1);
                assert_eq!(requests[0].pointer("/conversationState/currentMessage/userInputMessage/userInputMessageContext/toolResults/0/content"), Some(&json!([{"text":"before"},{"type":"tool_reference","tool_name":"lookup"},{"text":"after"}])));
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.status, StatusCode::BAD_REQUEST, "{}", error.message);
                assert!(
                    error.message.contains("tool_reference"),
                    "{}",
                    error.message
                );
                assert!(observed.lock().unwrap().is_empty());
            }
        }
        if product == ProviderType::AmazonQOAuth {
            assert_eq!(catalog_reads.load(Ordering::SeqCst), 1);
        }
        server.abort();
    }
}

#[tokio::test]
async fn kiro_and_amazon_q_messages_preserve_stop_sequence_across_usage_events() {
    let stop = json!({"stopReason":"STOP_SEQUENCE","stopSequence":"END"});
    let usage = json!({"tokenUsage":{"uncachedInputTokens":7,"outputTokens":9}});
    let duplicate = json!({"stopReason":"STOP_SEQUENCE"});
    let refusal = json!({"stopReason":"CONTENT_FILTERED"});
    for (case, metadata, reason, sequence) in [
        (
            "usage-last",
            vec![&stop, &usage],
            "stop_sequence",
            Some("END"),
        ),
        (
            "usage-first",
            vec![&usage, &stop],
            "stop_sequence",
            Some("END"),
        ),
        (
            "duplicate",
            vec![&stop, &duplicate, &usage],
            "stop_sequence",
            Some("END"),
        ),
        ("no-match", vec![&duplicate, &usage], "stop_sequence", None),
        (
            "refusal",
            vec![&stop, &refusal, &usage, &stop],
            "refusal",
            None,
        ),
    ] {
        let mut frames =
            kiro::fixture_event_frame("assistantResponseEvent", &json!({"content":"answer"}));
        for payload in metadata {
            frames.extend(kiro::fixture_event_frame("metadataEvent", payload));
        }
        frames.extend(kiro::fixture_event_frame("endEvent", &json!({})));
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let app = axum::Router::new().fallback(axum::routing::post(move |headers: HeaderMap| {
            let frames = frames.clone();
            let counter = counter.clone();
            async move {
                if let Some(catalog) = kiro_core03_catalog(&headers) {
                    return catalog;
                }
                counter.fetch_add(1, Ordering::SeqCst);
                (
                    [(CONTENT_TYPE, "application/vnd.amazon.eventstream")],
                    frames,
                )
                    .into_response()
            }
        }));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let route = ProxyRoute::ClaudeMessages;
        for kind in [ProviderType::KiroOAuth, ProviderType::AmazonQOAuth] {
            let state = forwarder_test_state(&format!("stop-sequence-{case}-{}", kind.as_str()));
            let id =
                kiro_core03_provider(&state, kind, route, &endpoint, "http://127.0.0.1:9").await;
            for streaming in [false, true] {
                let response = forward_for_test_surface(
                    state.clone(),
                    route,
                    id.clone(),
                    None,
                    HeaderMap::new(),
                    kiro_core03_body(route, kiro_core03_model(kind), streaming),
                )
                .await
                .unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                let bytes = collect_response_body(response).await;
                let (delta, usage) = if streaming {
                    let delta = std::str::from_utf8(&bytes)
                        .unwrap()
                        .lines()
                        .filter_map(|line| line.strip_prefix("data: "))
                        .map(|data| serde_json::from_str::<Value>(data).unwrap())
                        .find(|event| event["type"] == "message_delta")
                        .unwrap();
                    (delta["delta"].clone(), delta["usage"].clone())
                } else {
                    let message: Value = serde_json::from_slice(&bytes).unwrap();
                    let usage = message["usage"].clone();
                    (message, usage)
                };
                assert_eq!(
                    delta["stop_reason"], reason,
                    "{kind:?} {case} stream={streaming}"
                );
                assert_eq!(delta.get("stop_sequence"), Some(&json!(sequence)));
                assert_eq!(usage["output_tokens"], 9);
            }
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let usage = state.usage_snapshot().await;
                    if usage.logs.len() == 2
                        && usage.logs.iter().all(|row| row.output_tokens == Some(9))
                    {
                        assert!(usage
                            .logs
                            .iter()
                            .all(|row| row.status_code == 200 && row.provider_type == kind));
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("JSON and SSE usage must reach their respective request logs");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 4, "{case}");
        server.abort();
    }
}

#[tokio::test]
async fn kiro_search_progress_precedes_mcp_and_failure_or_cancel_settles_the_share_once() {
    for (route, reject_at) in [
        (ProxyRoute::ClaudeMessages, None),
        (ProxyRoute::CodexResponses, Some("mcp")),
        (ProxyRoute::CodexResponses, Some("generation")),
    ] {
        let cancel = reject_at.is_none();
        let release = Arc::new(tokio::sync::Notify::new());
        let wait = release.clone();
        let sends = Arc::new(AtomicUsize::new(0));
        let sent = sends.clone();
        let refreshes = Arc::new(AtomicUsize::new(0));
        let refreshed = refreshes.clone();
        let app = axum::Router::new().fallback(axum::routing::post(move |uri:axum::http::Uri, axum::Json(body):axum::Json<Value>| {
            let wait = wait.clone();
            let sent = sent.clone();
            let refreshed = refreshed.clone();
            async move {
                if uri.path() == "/token" {
                    refreshed.fetch_add(1, Ordering::SeqCst);
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                if uri.path().ends_with("/mcp") {
                    wait.notified().await;
                    if reject_at == Some("mcp") {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    return axum::Json(json!({"jsonrpc":"2.0","id":body["id"],"result":{"content":[]}})).into_response();
                }
                if sent.fetch_add(1, Ordering::SeqCst) > 0 {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                let mut frames=kiro::fixture_event_frame("toolUseEvent",&json!({"toolUseId":"search","name":kiro::client_features::SEARCH_TOOL,"input":"{\"query\":\"news\"}","stop":true}));
                frames.extend(kiro::fixture_event_frame("metadataEvent",&json!({"tokenUsage":{"inputTokens":10,"outputTokens":5}})));
                frames.extend(kiro::fixture_event_frame("endEvent",&json!({})));
                Response::new(Body::from(frames))
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let state = forwarder_test_state(&format!(
            "kiro-search-progress-{}",
            reject_at.unwrap_or("cancel")
        ));
        let provider = install_kiro_test_provider_for_app(
            &state,
            route.app(),
            "kiro-progress",
            format!("http://{addr}"),
            format!("http://{addr}/token"),
        )
        .await;
        let share = "kiro-progress-share";
        install_bound_test_share(
            &state,
            share,
            route.app(),
            ProviderType::KiroOAuth,
            &provider,
        )
        .await;
        let body = if cancel {
            json!({"model":"claude-sonnet-4-8","messages":[{"role":"user","content":"search"}],"tools":[{"type":"web_search_20250305","name":"web_search"}],"stream":true})
        } else {
            json!({"model":"claude-sonnet-4-8","input":"search","tools":[{"type":"web_search"}],"stream":true})
        };
        let response = forward(
            state.clone(),
            route,
            None,
            test_share_headers(share),
            Bytes::from(body.to_string()),
        )
        .await
        .unwrap();
        let mut stream = response.into_body().into_data_stream();
        let first = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let first = std::str::from_utf8(&first).unwrap();
        assert!(
            first.contains(if cancel {
                "server_tool_use"
            } else {
                "response.web_search_call.searching"
            }),
            "{first}"
        );
        assert!(!first.contains("web_search_tool_result"));
        if cancel {
            drop(stream);
        } else {
            release.notify_one();
            let mut tail = String::new();
            while let Some(frame) = stream.next().await {
                tail.push_str(std::str::from_utf8(&frame.unwrap()).unwrap());
            }
            assert_eq!(
                tail.matches("\"type\":\"response.failed\"").count(),
                1,
                "{tail}"
            );
            assert!(!tail.contains("response.completed"));
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if state.shares.read().await.get(share).unwrap().requests_count == 1 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            state.shares.read().await.get(share).unwrap().tokens_used,
            15
        );
        assert_eq!(
            sends.load(Ordering::SeqCst),
            if reject_at == Some("generation") {
                2
            } else {
                1
            }
        );
        assert_eq!(refreshes.load(Ordering::SeqCst), 0);
        server.abort();
    }
}

#[tokio::test]
async fn kiro_compaction_overflow_retries_only_big_results_and_reports_one_terminal() {
    let observations = Arc::new(StdMutex::new(Vec::<Value>::new()));
    let seen = observations.clone();
    let app=axum::Router::new().fallback(axum::routing::post(move |axum::Json(body):axum::Json<Value>| {
        let seen=seen.clone();
        async move {
            let n={let mut s=seen.lock().unwrap();s.push(body);s.len()};
            if n==1 {return (StatusCode::BAD_REQUEST,axum::Json(json!({"reason":"CONTENT_LENGTH_EXCEEDS_THRESHOLD"}))).into_response();}
            let mut frames=kiro::fixture_event_frame("metadataEvent",&json!({"stopReason":"MAX_TOKENS","tokenUsage":{"inputTokens":8,"outputTokens":2}}));
            frames.extend(kiro::fixture_event_frame("endEvent",&json!({})));
            Response::new(Body::from(frames))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = forwarder_test_state("kiro-compact-overflow");
    let provider = install_kiro_test_provider_for_app(
        &state,
        AppKind::Codex,
        "kiro-compact-overflow",
        format!("http://{addr}"),
        "http://127.0.0.1:9/token".into(),
    )
    .await;
    let input = json!([{"role":"user","content":"keep this"},{"type":"function_call","call_id":"tool-a","name":"lookup","arguments":"{}"},
        {"type":"function_call_output","call_id":"tool-a","output":format!("HEAD{}TAIL","字".repeat(12000))}]);
    let response = forward_for_test_surface(
        state.clone(),
        ProxyRoute::CodexResponsesCompact,
        provider.clone(),
        None,
        HeaderMap::new(),
        Bytes::from(json!({"model":"claude-sonnet-4-8","stream":true,"input":input}).to_string()),
    )
    .await
    .unwrap();
    let out = String::from_utf8(collect_response_body(response).await).unwrap();
    assert_eq!(
        out.lines()
            .filter(|l| *l == "event: response.incomplete")
            .count(),
        1,
        "{out}"
    );
    assert!(
        out.contains("max_output_tokens")
            && !out.contains("response.output_item.added")
            && !out.contains("response.completed")
    );
    {
        let requests = observations.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let path="/conversationState/currentMessage/userInputMessage/userInputMessageContext/toolResults/0";
        let first = requests[0].pointer(path).unwrap();
        let second = requests[1].pointer(path).unwrap();
        assert_eq!(first["toolUseId"], second["toolUseId"]);
        let text = second.pointer("/content/0/text").unwrap().as_str().unwrap();
        assert!(text.starts_with("HEAD") && text.ends_with("TAIL") && text.len() <= 25000);
    }
    let bad = json!({"model":"claude-sonnet-4-8","input":[{"type":"function_call_output","call_id":"orphan","output":"no"}]});
    let error = forward_for_test_surface(
        state,
        ProxyRoute::CodexResponsesCompact,
        provider,
        None,
        HeaderMap::new(),
        Bytes::from(bad.to_string()),
    )
    .await
    .unwrap_err();
    assert_eq!(error.status, StatusCode::BAD_REQUEST);
    assert_eq!(observations.lock().unwrap().len(), 2);
    server.abort();
}

#[tokio::test]
async fn kiro_signature_replay_changes_only_historical_reasoning() {
    let state = forwarder_test_state("kiro-signature-replay");
    let rotating_state = state.clone();
    let seen = Arc::new(StdMutex::new(Vec::<Value>::new()));
    let captured = seen.clone();
    let app = axum::Router::new().fallback(axum::routing::post(
        move |axum::Json(body): axum::Json<Value>| {
            let captured = captured.clone();
            let rotating_state = rotating_state.clone();
            async move {
                let n = {
                    let mut requests = captured.lock().unwrap();
                    requests.push(body);
                    requests.len()
                };
                if n == 1 {
                    return (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({"reason":"THINKING_SIGNATURE_INVALID"})),
                    )
                        .into_response();
                }
                if n == 3 {
                    return (
                        StatusCode::BAD_REQUEST,
                        axum::Json(json!({"message":"THINKING_SIGNATURE_INVALID"})),
                    )
                        .into_response();
                }
                if n == 4 {
                    rotating_state
                        .mutate_accounts_immediate(|accounts| {
                            accounts.mark_refresh_success(
                                "kiro-signature-account",
                                crate::domain::accounts::store::AccountRefreshUpdate {
                                    access_token: Some("rotated-during-request".into()),
                                    ..Default::default()
                                },
                            );
                        })
                        .await
                        .unwrap();
                    return (StatusCode::BAD_REQUEST, "THINKING_SIGNATURE_INVALID\n")
                        .into_response();
                }
                let mut frames =
                    kiro::fixture_event_frame("assistantResponseEvent", &json!({"content":"ok"}));
                frames.extend(kiro::fixture_event_frame("endEvent", &json!({})));
                Response::new(Body::from(frames))
            }
        },
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let provider = install_kiro_test_provider_for_app(
        &state,
        AppKind::Claude,
        "kiro-signature",
        format!("http://{addr}"),
        "http://127.0.0.1:9/token".into(),
    )
    .await;
    let body = json!({"model":"claude-sonnet-4-8","messages":[{"role":"user","content":"check"},
        {"role":"assistant","content":[{"type":"thinking","thinking":"historical","signature":"old-signature"},
         {"type":"tool_use","id":"a","name":"lookup","input":{"reasoningContent":"literal"}}]},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":"a","content":"reasoningContent"}]}]});
    for status in [StatusCode::OK, StatusCode::BAD_REQUEST] {
        let response = forward_for_test_surface(
            state.clone(),
            ProxyRoute::ClaudeMessages,
            provider.clone(),
            None,
            HeaderMap::new(),
            Bytes::from(body.to_string()),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), status);
        let bytes = collect_response_body(response).await;
        if status == StatusCode::BAD_REQUEST {
            let error: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(error["error"]["code"], "KIRO_INVALID_REQUEST");
            assert!(!error.to_string().contains("THINKING_SIGNATURE_INVALID"));
        }
    }
    let error = forward_for_test_surface(
        state,
        ProxyRoute::ClaudeMessages,
        provider,
        None,
        HeaderMap::new(),
        Bytes::from(body.to_string()),
    )
    .await
    .unwrap_err();
    assert_eq!(error.status, StatusCode::CONFLICT);
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 4);
    let mut expected = requests[0].clone();
    assert!(kiro::history::has_reasoning_signature(&expected));
    kiro::history::strip_reasoning_signatures(&mut expected);
    assert_eq!(expected, requests[1]);
    server.abort();
}

#[tokio::test]
async fn kiro_actual_outbound_model_controls_preserve_effort_on_each_surface() {
    let sent = Arc::new(StdMutex::new(Vec::<Value>::new()));
    let seen = sent.clone();
    let app = axum::Router::new().fallback(axum::routing::post(
        move |axum::Json(body): axum::Json<Value>| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(body);
                Response::new(Body::from(kiro_text_eventstream("ok")))
            }
        },
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (route, model, effort, expected) in [
        (ProxyRoute::ClaudeMessages, "grok-4.7", "max", "xhigh"),
        (ProxyRoute::CodexResponses, "gpt-5.6-sol", "xhigh", "xhigh"),
        (
            ProxyRoute::CodexChatCompletions,
            "gpt-5.6-terra",
            "none",
            "none",
        ),
        (ProxyRoute::CodexChatCompletions, "grok-4.7", "low", "low"),
    ] {
        let state = forwarder_test_state(&format!("kiro-effort-{expected}"));
        let provider = install_kiro_test_provider_for_app(
            &state,
            route.app(),
            "kiro-effort",
            format!("http://{addr}"),
            "http://127.0.0.1:9/token".into(),
        )
        .await;
        state
            .mutate_providers_immediate(move |providers| {
                providers.providers[0].provider.settings_config["modelMapping"] =
                    json!({"mode":"single","upstreamModel":model});
            })
            .await
            .unwrap();
        let client_model = "claude-sonnet-4-8";
        let mut body = json!({"model":client_model,"messages":[{"role":"user","content":"hi"}]});
        match route {
            ProxyRoute::ClaudeMessages => body["output_config"] = json!({"effort":effort}),
            ProxyRoute::CodexChatCompletions => body["reasoning_effort"] = json!(effort),
            _ => body = json!({"model":client_model,"input":"hi","reasoning":{"effort":effort}}),
        }
        let response = forward_for_test_surface(
            state,
            route,
            provider,
            None,
            HeaderMap::new(),
            Bytes::from(body.to_string()),
        )
        .await
        .unwrap();
        assert!(response.status().is_success());
        let request = sent.lock().unwrap().last().unwrap().clone();
        assert_eq!(
            request["additionalModelRequestFields"],
            json!({"reasoning":{"effort":expected}}),
            "{route:?} for {model}: {request}"
        );
        assert_eq!(
            request.pointer("/conversationState/currentMessage/userInputMessage/modelId"),
            Some(&json!(model))
        );
    }
    server.abort();
}

#[tokio::test]
async fn kiro_complete_usage_frames_survive_cancellation_mid_generation() {
    let continue_stream = Arc::new(tokio::sync::Notify::new());
    let gate = continue_stream.clone();
    let app=axum::Router::new().fallback(axum::routing::post(move || {
        let gate=gate.clone();
        async move {
            let chunks=async_stream::stream! {
                yield Ok::<_,std::io::Error>(Bytes::from(kiro::fixture_event_frame("metadataEvent",&json!({"tokenUsage":{"inputTokens":12,"outputTokens":3}}))));
                gate.notify_one();
                std::future::pending::<()>().await;
            };
            Response::new(Body::from_stream(chunks))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = forwarder_test_state("kiro-partial-hosted");
    let provider = install_kiro_test_provider_for_app(
        &state,
        AppKind::Claude,
        "kiro-partial-hosted",
        format!("http://{addr}"),
        "http://127.0.0.1:9/token".into(),
    )
    .await;
    let share = "kiro-partial-hosted-share";
    install_bound_test_share(
        &state,
        share,
        AppKind::Claude,
        ProviderType::KiroOAuth,
        &provider,
    )
    .await;
    let body = json!({"model":"claude-sonnet-4-8","stream":true,"messages":[{"role":"user","content":"search"}],"tools":[{"type":"web_search_20250305","name":"web_search"}]});
    let response = forward(
        state.clone(),
        ProxyRoute::ClaudeMessages,
        None,
        test_share_headers(share),
        Bytes::from(body.to_string()),
    )
    .await
    .unwrap();
    let mut stream = response.into_body().into_data_stream();
    // Poll the actual response until the first keepalive. The generation is
    // still blocked after delivering a complete usage frame and has no endEvent.
    let first = tokio::time::timeout(Duration::from_secs(15), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!first.is_empty());
    tokio::time::timeout(Duration::from_secs(2), continue_stream.notified())
        .await
        .unwrap();
    drop(stream);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let shares = state.shares.read().await;
            let s = shares.get(share).unwrap();
            if s.requests_count == 1 && s.tokens_used == 15 {
                break;
            }
            drop(shares);
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    server.abort();
}

#[tokio::test]
async fn amazon_q_rejects_a_kiro_compaction_item_before_any_outbound_call() {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let app = axum::Router::new().fallback(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        async { StatusCode::BAD_GATEWAY }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = forwarder_test_state("amazonq-kiro-compact-item");
    let base = format!("http://{addr}");
    let (_, provider, _) = install_amazon_q_test_bundle(
        &state,
        "amazonq-compact-item",
        base.clone(),
        format!("{base}/models"),
        base,
    )
    .await;
    let input = json!({"model":"claude-sonnet-4-8","input":[{"type":"compaction","encrypted_content":"tokenswitch-kiro.compaction.v1:eA=="},
        {"role":"user","content":"continue"}]});
    let e = forward_for_test_surface(
        state,
        ProxyRoute::CodexResponses,
        provider,
        None,
        HeaderMap::new(),
        Bytes::from(input.to_string()),
    )
    .await
    .unwrap_err();
    assert_eq!(e.status, StatusCode::BAD_REQUEST);
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    server.abort();
}
