mod claude_key_tests {
    use super::*;
    use crate::domain::providers::registry::UpstreamProtocol;

    const FLAGS: &str = concat!(
        "claude-code-20250219,interleaved-thinking-2025-05-14,context-management-2025-06-27,",
        "context-1m-2025-08-07,effort-2025-11-24,structured-outputs-2025-11-13,",
        "extended-cache-ttl-2025-04-11,advisor-tool-2026-03-01,tool-search-2025-10-19,",
        "dangerous-tool-use-2026-09-03,Future.Capability_42"
    );

    fn headers() -> HeaderMap {
        let mut h = HeaderMap::new();
        h.append(
            "anthropic-beta",
            "oauth-2025-04-20, ,claude-code-20250219".parse().unwrap(),
        );
        h.append("anthropic-beta", FLAGS.parse().unwrap());
        h.insert("anthropic-version", "2026-09-03".parse().unwrap());
        for name in [
            "anthropic-workspace-id",
            "x-claude-code-session-id",
            "x-stainless-runtime",
            "user-agent",
        ] {
            h.insert(name, "caller-only".parse().unwrap());
        }
        h
    }

    fn input() -> Value {
        json!({"model":"claude-sonnet-4-6","messages":[{"role":"user","content":"hello"}],"max_tokens":64})
    }

    async fn install(state: &ServerState, endpoint: &str, custom: bool) -> String {
        let (kind, profile) = if custom {
            (ProviderType::ClaudeAuth, "claude.custom_http")
        } else {
            (ProviderType::Claude, "claude.anthropic_api_key")
        };
        install_static_provider_with_mapping(
            state,
            kind,
            AppKind::Claude,
            profile,
            endpoint,
            json!({"mode":"passthrough"}),
        )
        .await
    }

    async fn send(
        state: &ServerState,
        id: &str,
        route: ProxyRoute,
        h: HeaderMap,
        body: Value,
    ) -> Response {
        Box::pin(r5_timing_forward(
            state.clone(),
            route,
            id.into(),
            None,
            h,
            Bytes::from(body.to_string()),
        ))
        .await
        .0
    }

    #[tokio::test]
    async fn open_list_pairs_and_safety_results_survive_messages() {
        let results = json!([{"type":"dangerous_tool_use","status":{"type":"available","tool_uses":{"toolu_key":{"type":"evaluated","outcome":"not_flagged"}}}}]);
        let reply = json!({"id":"msg_key","type":"message","role":"assistant","model":"claude-sonnet-4-6","content":[{"type":"tool_use","id":"toolu_key","name":"lookup","input":{}}],"stop_reason":"tool_use","safeguard_results":results,"usage":{"input_tokens":2,"output_tokens":1}});
        let (url, seen, server) = claude_r5_probe(reply, false).await;
        for stream in [false, true] {
            let state = forwarder_test_state("key-safeguards");
            let id = install(&state, &url, stream).await;
            let mut body = input();
            body["stream"] = json!(stream);
            body["context_management"] = json!({"edits":[]});
            body["safeguards"] = json!([{"type":"dangerous_tool_use"}]);
            body["tools"] = json!([{"name":"lookup","input_schema":{"type":"object"}}]);
            let response = send(
                &state,
                &id,
                ProxyRoute::ClaudeMessages,
                headers(),
                body.clone(),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = collect_response_body(response).await;
            if stream {
                let events = claude_r5_events(&bytes);
                assert!(events
                    .iter()
                    .any(|e| e["delta"]["safeguard_results"] == results));
                assert!(events
                    .iter()
                    .any(|e| e["content_block"]["id"] == "toolu_key"));
            } else {
                let reply: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(reply["safeguard_results"], results);
                assert_eq!(reply["content"][0]["id"], "toolu_key");
            }
            let (h, sent) = seen.lock().unwrap().pop().unwrap();
            assert_eq!(h.get_all("anthropic-beta").iter().count(), 1);
            assert_eq!(h["anthropic-beta"], FLAGS);
            assert_eq!(h["anthropic-version"], "2026-09-03");
            for name in [
                "anthropic-workspace-id",
                "x-claude-code-session-id",
                "x-stainless-runtime",
                "user-agent",
            ] {
                assert!(h.get(name).is_none_or(|v| v != "caller-only"));
            }
            assert_eq!(sent["context_management"], body["context_management"]);
            assert_eq!(sent["safeguards"], body["safeguards"]);
        }
        server.abort();
    }

    #[tokio::test]
    async fn missing_invalid_and_internal_betas() {
        let (url, seen, server) = claude_r5_probe(json!({"type":"message","role":"assistant","id":"msg_key","model":"claude-sonnet-4-6","content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}), false).await;
        let state = forwarder_test_state("key-invalid");
        let id = install(&state, &url, false).await;
        for invalid in [
            None,
            Some(HeaderValue::from_bytes(b"\xff").unwrap()),
            Some("x".repeat(8192).parse().unwrap()),
            Some("bad value".parse().unwrap()),
        ] {
            let mut h = HeaderMap::new();
            if let Some(value) = invalid {
                h.append("anthropic-beta", "valid".parse().unwrap());
                h.append("anthropic-beta", value);
                h.insert("anthropic-version", "bad version".parse().unwrap());
            }
            let response = send(&state, &id, ProxyRoute::ClaudeMessages, h, input()).await;
            assert_eq!(response.status(), StatusCode::OK);
            let h = &seen.lock().unwrap().pop().unwrap().0;
            assert!(!h.contains_key("anthropic-beta"));
            assert_eq!(h["anthropic-version"], "2023-06-01");
        }
        let mut body = input();
        body["anthropic_beta"] = json!(["interleaved-thinking-2025-05-14"]);
        let mut h = HeaderMap::new();
        h.insert("anthropic-beta", "new-beta".parse().unwrap());
        let response = send(&state, &id, ProxyRoute::ClaudeMessages, h, body).await;
        assert_eq!(response.status(), StatusCode::OK);
        let (h, sent) = seen.lock().unwrap().pop().unwrap();
        assert_eq!(
            h["anthropic-beta"],
            "new-beta,interleaved-thinking-2025-05-14"
        );
        assert!(sent.get("anthropic_beta").is_none());
        server.abort();
    }

    async fn revise(state: &ServerState, protocol: UpstreamProtocol, extra: Value) {
        let mut providers = state.providers_snapshot().await;
        let stored = &mut providers.providers[0];
        stored.resource.revision += 1;
        stored
            .resource
            .custom_binding
            .as_mut()
            .unwrap()
            .upstream_protocol = protocol;
        stored.provider.settings_config["extraHeaders"] = extra;
        providers
            .rebuild_runtime_index(&state.accounts_snapshot().await)
            .unwrap();
        state.replace_provider_store_for_test(providers).await;
    }

    #[tokio::test]
    async fn count_merges_and_custom_headers_win_even_for_counting() {
        let (url, seen, server) = claude_r5_probe(json!({"input_tokens":3}), false).await;
        let state = forwarder_test_state("key-count");
        let id = install(&state, &url, true).await;
        for configured in [false, true] {
            if configured {
                revise(
                    &state,
                    UpstreamProtocol::AnthropicMessages,
                    json!({"Anthropic-Beta":"owner","Anthropic-Version":"2025-01-01"}),
                )
                .await;
            }
            let response = send(
                &state,
                &id,
                ProxyRoute::ClaudeCountTokens,
                headers(),
                input(),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            let (h, _) = seen.lock().unwrap().pop().unwrap();
            if configured {
                assert_eq!(h["anthropic-beta"], "owner");
                assert_eq!(h["anthropic-version"], "2025-01-01");
            } else {
                assert_eq!(
                    h["anthropic-beta"],
                    format!("{FLAGS},token-counting-2024-11-01")
                );
            }
        }
        server.abort();
    }

    const BARE: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"Invalid Beta Flag"}}"#;
    const NAMED: &str =
        r#"{"error":{"message":"Unexpected value(s) future for the anthropic-beta header"}}"#;
    const FIELD: &str = r#"{"error":{"message":"safeguards: Extra inputs are not permitted"}}"#;

    #[test]
    fn replay_requires_a_standalone_rejection_without_output() {
        assert!(claude_key::bare_rejection(b"invalid beta flag"));
        assert!(claude_key::bare_rejection(BARE.as_bytes()));
        for body in [
            r#"{"error":{"message":"invalid beta flag: future"}}"#,
            r#"{"error":{"message":"invalid beta flag"},"usage":{"output_tokens":1}}"#,
            r#"{"error":{"message":"invalid beta flag"},"content":[{"type":"text","text":"partial"}]}"#,
            r#"{"debug":"invalid beta flag"}"#,
        ] {
            assert!(!claude_key::bare_rejection(body.as_bytes()));
        }
    }

    async fn rejection_probe() -> (String, ClaudeR5Observed, tokio::task::JoinHandle<()>) {
        let observed = ClaudeR5Observed::default();
        let seen = observed.clone();
        let app = axum::Router::new().fallback(axum::routing::post(move |h: HeaderMap, axum::Json(body): axum::Json<Value>| {
            let seen = seen.clone();
            async move {
                let has_beta = h.contains_key("anthropic-beta");
                seen.lock().unwrap().push((h, body.clone()));
                let error = match body["messages"][0]["content"].as_str() {
                    Some("named") => NAMED,
                    Some("field") => FIELD,
                    Some("stream") => return ([(CONTENT_TYPE,"text/event-stream")],format!("{CLAUDE_TIMING_CONTENT}event: error\ndata: {BARE}\n\n")).into_response(),
                    // Chat can use content blocks and Responses puts the prompt in input.
                    _ if has_beta || body.to_string().contains("always") => BARE,
                    _ => return axum::Json(json!({"id":"msg_retry","model":"claude-sonnet-4-6","role":"assistant","type":"message","content":[{"type":"text","text":"hello"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":2}})).into_response()
                };
                (StatusCode::BAD_REQUEST,[("content-type","application/json"),("retry-after","7"),("x-should-retry","false")],error).into_response()
            }
        }));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, observed, server)
    }

    #[tokio::test]
    async fn only_bare_400_replays_once_and_cache_tracks_revision() {
        let (url, seen, server) = rejection_probe().await;
        let state = forwarder_test_state("key-retry");
        let id = install(&state, &url, true).await;
        for (text, expected) in [("named", NAMED), ("field", FIELD)] {
            let mut body = input();
            body["messages"][0]["content"] = json!(text);
            let response = send(&state, &id, ProxyRoute::ClaudeMessages, headers(), body).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert_eq!(response.headers()["retry-after"], "7");
            assert_eq!(response.headers()["x-should-retry"], "false");
            assert_eq!(
                collect_response_body(response).await.as_slice(),
                expected.as_bytes()
            );
        }
        let mut stream = input();
        stream["stream"] = json!(true);
        stream["messages"][0]["content"] = json!("stream");
        let response = send(&state, &id, ProxyRoute::ClaudeMessages, headers(), stream).await;
        let _ = axum::body::to_bytes(response.into_body(), 65536).await;
        assert_eq!(seen.lock().unwrap().len(), 3);
        state.drain_usage_finalizers().await;
        let before = state.usage_snapshot().await.logs.len();
        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        let _local = metrics::set_default_local_recorder(&recorder);
        install_bound_test_share(
            &state,
            "key-share",
            AppKind::Claude,
            ProviderType::ClaudeAuth,
            &id,
        )
        .await;
        for i in 0..3 {
            if i == 2 {
                revise(&state, UpstreamProtocol::AnthropicMessages, json!({})).await;
            }
            let mut caller = test_share_headers("key-share");
            caller.extend(headers());
            let response = forward(
                state.clone(),
                ProxyRoute::ClaudeMessages,
                None,
                caller,
                Bytes::from(input().to_string()),
            )
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let _ = collect_response_body(response).await;
            state.drain_usage_finalizers().await;
            let logs = state.usage_snapshot().await.logs;
            assert_eq!(logs.len(), before + i + 1);
            assert_eq!(
                logs.iter()
                    .filter(|log| log.status_code == 200 && !log.is_streaming)
                    .count(),
                i + 1
            );
        }
        let rendered = recorder.handle().render();
        let outcomes: Vec<_> = rendered
            .lines()
            .filter(|line| line.starts_with("tokenswitch_provider_outcome_total{"))
            .collect();
        assert_eq!(outcomes.len(), 1);
        assert!(outcomes[0].contains(r#"outcome="success""#));
        assert!(outcomes[0].ends_with(" 3"));
        let sent: Vec<_> = seen
            .lock()
            .unwrap()
            .iter()
            .map(|(h, _)| h.contains_key("anthropic-beta"))
            .collect();
        assert_eq!(sent, [true, true, true, true, false, false, true, false]);
        server.abort();
    }

    #[tokio::test]
    async fn no_retry_for_owner_headers_or_other_upstream_protocols() {
        let (url, seen, server) = rejection_probe().await;
        let state = forwarder_test_state("key-scope");
        let id = install(&state, &url, true).await;
        for protocol in [
            UpstreamProtocol::OpenAiChat,
            UpstreamProtocol::OpenAiResponses,
            UpstreamProtocol::AnthropicMessages,
        ] {
            let owner = protocol == UpstreamProtocol::AnthropicMessages;
            revise(
                &state,
                protocol,
                if owner {
                    json!({"anthropic-beta":"owner"})
                } else {
                    json!({})
                },
            )
            .await;
            let mut body = input();
            body["messages"][0]["content"] = json!("always");
            for route in [ProxyRoute::ClaudeMessages, ProxyRoute::ClaudeCountTokens] {
                let response = send(&state, &id, route, headers(), body.clone()).await;
                assert_eq!(
                    response.status(),
                    StatusCode::BAD_REQUEST,
                    "{protocol:?} {route:?}"
                );
                assert_eq!(
                    collect_response_body(response).await.as_slice(),
                    BARE.as_bytes(),
                    "{protocol:?} {route:?}"
                );
                let mut sent = seen.lock().unwrap();
                assert_eq!(sent.len(), 1);
                assert_eq!(
                    sent.pop()
                        .unwrap()
                        .0
                        .get("anthropic-beta")
                        .map(|v| v.to_str().unwrap()),
                    owner.then_some("owner")
                );
            }
        }
        server.abort();
    }
}
