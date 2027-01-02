mod chat_http_tests {
    use super::*;
    use crate::domain::providers::credentials::{CredentialPatch, ProviderWriteDraft};
    use crate::domain::providers::registry::{
        AuthScheme, CustomBindingInput, ProfileId, UpstreamProtocol,
    };

    async fn fixture(
        route: ProxyRoute,
        scenario: &'static str,
    ) -> (
        ServerState,
        Arc<StdMutex<Vec<Value>>>,
        tokio::task::JoinHandle<()>,
    ) {
        protocol_fixture_for_error(route, UpstreamProtocol::OpenAiChat, move |body| {
            reply(scenario, body)
        })
        .await
    }

    async fn protocol_fixture_for_error(
        route: ProxyRoute,
        upstream_protocol: UpstreamProtocol,
        response: impl Fn(&Value) -> Response + Clone + Send + Sync + 'static,
    ) -> (
        ServerState,
        Arc<StdMutex<Vec<Value>>>,
        tokio::task::JoinHandle<()>,
    ) {
        protocol_fixture_with_models(route, upstream_protocol, json!(["fixture-model"]), response)
            .await
    }

    pub(super) async fn protocol_fixture_with_models(
        route: ProxyRoute,
        upstream_protocol: UpstreamProtocol,
        models: Value,
        response: impl Fn(&Value) -> Response + Clone + Send + Sync + 'static,
    ) -> (
        ServerState,
        Arc<StdMutex<Vec<Value>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let requests = seen.clone();
        let upstream = axum::Router::new().fallback(axum::routing::post(
            move |axum::Json(body): axum::Json<Value>| {
                requests.lock().unwrap().push(body.clone());
                let response = response.clone();
                async move { response(&body) }
            },
        ));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let state = forwarder_test_state("chat-http");
        let app = route.app();
        let (profile, base) = match app {
            AppKind::Claude => ("claude.custom_http", "ANTHROPIC_BASE_URL"),
            AppKind::Codex => ("codex.custom_http", "OPENAI_BASE_URL"),
            AppKind::Gemini => ("gemini.custom_http", "GOOGLE_GEMINI_BASE_URL"),
        };
        let draft = ProviderWriteDraft {
            app,
            provider: Provider {
                id: "chat-fixture".into(),
                name: "Chat fixture".into(),
                settings_config: json!({"env":{(base):endpoint},"models":models,"modelMapping":{"mode":"passthrough"}}),
                category: None,
                meta: None,
                extra: Default::default(),
            },
            profile_id: Some(ProfileId::parse(profile).unwrap()),
            custom_binding: Some(CustomBindingInput {
                upstream_protocol,
                auth_scheme: if upstream_protocol == UpstreamProtocol::GeminiNative {
                    AuthScheme::ApiKey
                } else {
                    AuthScheme::Bearer
                },
            }),
            expected_revision: None,
            client_request_id: None,
            credential_patches: BTreeMap::from([(
                "/settingsConfig/apiKey".into(),
                CredentialPatch::Replace {
                    value: "fixture".into(),
                },
            )]),
        };
        let stored = state
            .upsert_provider_draft_command(draft)
            .await
            .unwrap()
            .unwrap();
        state
            .override_provider_runtime_endpoint_for_test(app, "chat-fixture", endpoint)
            .await
            .unwrap();
        install_bound_test_share(
            &state,
            "chat-share",
            app,
            stored.provider_type,
            "chat-fixture",
        )
        .await;
        (state, seen, server)
    }

    fn reply(scenario: &str, body: &Value) -> Response {
        let error = match scenario {
            "unnamed" => Some("invalid model"),
            "retry" | "limit" if body.get("stream_options").is_some() => {
                Some("unknown field stream_options")
            }
            "retry" | "limit" if body.get("reasoning_effort").is_some() => {
                Some("unsupported reasoning_effort")
            }
            "limit"
                if body
                    .pointer("/messages/0/content/0/cache_control")
                    .is_some() =>
            {
                Some("unexpected cache_control")
            }
            "include" if body.pointer("/stream_options/include_usage").is_some() => {
                Some("unsupported include_usage")
            }
            _ => None,
        };
        if let Some(message) = error {
            let status = if message.contains("reasoning_effort") {
                StatusCode::UNPROCESSABLE_ENTITY
            } else {
                StatusCode::BAD_REQUEST
            };
            return (status, axum::Json(json!({"error":{"message":message}}))).into_response();
        }
        let mut first = json!({"id":"chatcmpl-fixture","object":"chat.completion.chunk","model":"fixture-model","choices":[{"index":0,"delta":{"role":"assistant","content":"hello"},"finish_reason":null}]});
        let mut finish = json!({"id":"chatcmpl-fixture","object":"chat.completion.chunk","model":"fixture-model","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]});
        let mut tail = String::new();
        if body["stream_options"]["include_usage"] == true {
            let usage = json!({"prompt_tokens":7,"completion_tokens":3,"total_tokens":10});
            if scenario == "cumulative" {
                first["usage"] = json!({"prompt_tokens":7,"completion_tokens":1,"total_tokens":8});
                finish["usage"] = usage;
            } else {
                let chunk = json!({"id":"chatcmpl-fixture","object":"chat.completion.chunk","model":"fixture-model","choices":[],"usage":usage});
                tail = format!("data: {chunk}\n\n");
            }
        }
        let sse = if scenario == "late" {
            format!("data: {first}\n\ndata: {{\"error\":{{\"message\":\"unsupported stream_options\"}}}}\n\n")
        } else {
            format!("data: {first}\n\ndata: {finish}\n\n{tail}data: [DONE]\n\n")
        };
        ([(CONTENT_TYPE, "text/event-stream")], sse).into_response()
    }

    pub(super) async fn send(
        state: &ServerState,
        route: ProxyRoute,
        body: Value,
        path: Option<String>,
    ) -> Response {
        forward(
            state.clone(),
            route,
            path,
            test_share_headers("chat-share"),
            Bytes::from(body.to_string()),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn context_length_http_retains_chat_fields_and_other_app_bytes() {
        for route in [
            ProxyRoute::ClaudeMessages,
            ProxyRoute::Gemini,
            ProxyRoute::CodexChatCompletions,
        ] {
            let wire = r#" { "error": { "type": "invalid_request_error", "code":"1261", "message":"Prompt exceeds max length","extra":true }, "id":"trace" } "#;
            let (state, seen, server) =
                protocol_fixture_for_error(route, UpstreamProtocol::OpenAiChat, move |_| {
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        [(CONTENT_TYPE, "application/json")],
                        wire,
                    )
                        .into_response()
                })
                .await;
            let (path, body) = r5_timing_input(route, "fixture-model", true);
            let response = send(&state, route, serde_json::from_slice(&body).unwrap(), path).await;
            assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
            let bytes = collect_response_body(response).await;
            if route == ProxyRoute::CodexChatCompletions {
                let mut expected: Value = serde_json::from_str(wire).unwrap();
                expected["error"]["code"] = json!(context_length::CODE);
                assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), expected);
            } else {
                assert_eq!(bytes, wire.as_bytes());
            }
            assert_eq!(seen.lock().unwrap().len(), 1);
            assert_context_usage(&state, None).await;
            server.abort();
        }
    }

    #[tokio::test]
    async fn context_length_stream_bridges_and_native_messages_passthrough() {
        use ProxyRoute::*;
        use UpstreamProtocol::*;
        for (route, protocol) in [
            (CodexResponses, OpenAiChat),
            (CodexResponses, AnthropicMessages),
            (CodexChatCompletions, OpenAiChat),
            (ClaudeMessages, AnthropicMessages),
        ] {
            let wire = if protocol == OpenAiChat {
                "data: {\"error\":{\"message\":\"prompt is too long: 21 tokens > 20 maximum\",\"extra\":true}}\n\ndata: [DONE]\n\n"
            } else {
                "event: error\r\ndata: {\"type\":\"error\",\"error\":{\"type\":\"invalid_request_error\",\"message\":\"prompt is too long: 21 tokens > 20 maximum\"}}\r\n\r\n"
            };
            let (state, seen, server) = protocol_fixture_for_error(route, protocol, move |_| {
                ([(CONTENT_TYPE, "text/event-stream")], wire).into_response()
            })
            .await;
            let (path, body) = r5_timing_input(route, "fixture-model", true);
            let response = send(&state, route, serde_json::from_slice(&body).unwrap(), path).await;
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = collect_response_body(response).await;
            if route == ClaudeMessages {
                assert_eq!(bytes, wire.as_bytes());
            } else {
                let events = r8_sse_payloads(&bytes);
                let last = events.last().unwrap();
                if route == CodexResponses {
                    assert_eq!(last["type"], "response.failed");
                    assert_eq!(last["response"]["error"]["code"], context_length::CODE);
                } else {
                    assert_eq!(last["error"]["code"], context_length::CODE);
                    assert_eq!(last["error"]["extra"], true);
                }
            }
            assert_eq!(seen.lock().unwrap().len(), 1);
            assert_context_usage(&state, None).await;
            server.abort();
        }
    }

    #[tokio::test]
    async fn chat_without_usage_is_estimated_once_before_surface_conversion() {
        use ProxyRoute::*;
        for (route, stream) in [
            (ClaudeMessages, true),
            (CodexResponses, true),
            (Gemini, true),
            (CodexChatCompletions, true),
            (CodexChatCompletions, false),
        ] {
            let (state,seen,server)=protocol_fixture_for_error(route,UpstreamProtocol::OpenAiChat,move |_| {
                if stream {
                    reply("no-usage",&json!({}))
                } else {
                    axum::Json(json!({"id":"chatcmpl-final","object":"chat.completion","model":"fixture-model","choices":[{"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}]})).into_response()
                }
            }).await;
            let (path, body) = r5_timing_input(route, "fixture-model", stream);
            let response = send(&state, route, serde_json::from_slice(&body).unwrap(), path).await;
            let _ = collect_response_body(response).await;
            state.drain_usage_finalizers().await;
            assert_eq!(seen.lock().unwrap().len(), 1);
            let usage = state.usage_snapshot().await;
            let log = &usage.logs[0];
            assert!(log.usage_estimated);
            assert_eq!(log.usage_state, UsageState::Missing);
            assert_eq!(log.outcome, UsageOutcome::Success);
            assert!(log.input_tokens.unwrap() > 0 && log.output_tokens.unwrap() > 0);
            assert_line_ending_accounting(&state, log.quota_tokens()).await;
            server.abort();
        }
    }

    #[tokio::test]
    async fn chat_eof_after_content_is_distinct_from_a_malformed_frame() {
        let route = ProxyRoute::CodexChatCompletions;
        for (tail, estimated) in [("", true), ("data: {invalid}\n\n", false)] {
            let (state, _, server) = protocol_fixture_for_error(
                route,
                UpstreamProtocol::OpenAiChat,
                move |_| {
                    let first = json!({"id":"chatcmpl-cut","object":"chat.completion.chunk","model":"fixture-model","choices":[{"index":0,"delta":{"role":"assistant","content":"hello"},"finish_reason":null}]});
                    ([(CONTENT_TYPE, "text/event-stream")],format!("data: {first}\n\n{tail}")).into_response()
                },
            ).await;
            let (path, body) = r5_timing_input(route, "fixture-model", true);
            let response = send(&state, route, serde_json::from_slice(&body).unwrap(), path).await;
            let _ = collect_response_body(response).await;
            state.drain_usage_finalizers().await;
            let usage = state.usage_snapshot().await;
            assert_eq!(usage.logs[0].usage_estimated, estimated);
            assert_eq!(usage.logs[0].quota_tokens() > 0, estimated);
            server.abort();
        }
    }

    // Each frame is one upstream SSE event. The body then closes cleanly.
    async fn cut_stream_log(
        route: ProxyRoute,
        protocol: UpstreamProtocol,
        frames: &[String],
    ) -> crate::domain::usage::store::UsageLog {
        let wire = frames
            .iter()
            .map(|frame| format!("data: {frame}\n\n"))
            .collect::<String>();
        let (state, seen, server) = protocol_fixture_for_error(route, protocol, move |_| {
            ([(CONTENT_TYPE, "text/event-stream")], wire.clone()).into_response()
        })
        .await;
        let (path, body) = r5_timing_input(route, "fixture-model", true);
        let response = send(&state, route, serde_json::from_slice(&body).unwrap(), path).await;
        assert_eq!(response.status(), StatusCode::OK);
        // Some terminal errors also end the downstream body with an error.
        let _ = axum::body::to_bytes(response.into_body(), 1024 * 1024).await;
        state.drain_usage_finalizers().await;
        assert_eq!(seen.lock().unwrap().len(), 1);
        let usage = state.usage_snapshot().await;
        assert_eq!(usage.logs.len(), 1);
        let log = usage.logs[0].clone();
        assert_eq!(
            state.shares.read().await.shares[0].tokens_used,
            log.quota_tokens()
        );
        server.abort();
        log
    }

    // A lifecycle event followed by three text deltas, without any usage.
    fn cut_frames(protocol: UpstreamProtocol) -> Vec<String> {
        let text = ["hello ", "from the ", "upstream"];
        let (start, deltas): (Option<Value>, [Value; 3]) = match protocol {
            UpstreamProtocol::OpenAiChat => (
                Some(
                    json!({"id":"chatcmpl-cut","object":"chat.completion.chunk","model":"fixture-model","choices":[{"index":0,"delta":{"role":"assistant"},"finish_reason":null}]}),
                ),
                text.map(|text| json!({"id":"chatcmpl-cut","object":"chat.completion.chunk","model":"fixture-model","choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]})),
            ),
            UpstreamProtocol::OpenAiResponses => (
                Some(
                    json!({"type":"response.created","response":{"id":"resp_cut","status":"in_progress"}}),
                ),
                text.map(|text| json!({"type":"response.output_text.delta","delta":text,"output_index":0,"content_index":0})),
            ),
            UpstreamProtocol::AnthropicMessages => (
                Some(
                    json!({"type":"message_start","message":{"id":"msg_cut","type":"message","role":"assistant","model":"fixture-model","content":[]}}),
                ),
                text.map(|text| json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}})),
            ),
            UpstreamProtocol::GeminiNative => (
                None,
                text.map(|text| json!({"candidates":[{"index":0,"content":{"role":"model","parts":[{"text":text}]}}]})),
            ),
            _ => unreachable!(),
        };
        let block = (protocol == UpstreamProtocol::AnthropicMessages).then(|| {
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}})
        });
        start
            .into_iter()
            .chain(block)
            .chain(deltas)
            .map(|frame| frame.to_string())
            .collect()
    }

    #[tokio::test]
    async fn bridged_streams_cut_after_content_are_estimated() {
        use ProxyRoute::*;
        use UpstreamProtocol::*;
        for (route, protocol, stream_status, message) in [
            (
                ClaudeMessages,
                OpenAiChat,
                "transform_error",
                "upstream stream ended before a terminal event",
            ),
            (
                CodexResponses,
                OpenAiChat,
                "provider_failed",
                "chat_upstream_failed",
            ),
            (
                Gemini,
                OpenAiChat,
                "transform_error",
                "OpenAI Chat stream ended before choices[0].finish_reason",
            ),
            (
                CodexResponses,
                AnthropicMessages,
                "transform_error",
                "upstream stream ended before a terminal event",
            ),
            (
                CodexChatCompletions,
                AnthropicMessages,
                "transform_error",
                "upstream stream ended before a terminal event",
            ),
            (
                Gemini,
                AnthropicMessages,
                "transform_error",
                "Anthropic stream ended before message_stop",
            ),
            (
                ClaudeMessages,
                OpenAiResponses,
                "protocol_error",
                "Responses stream ended before a terminal response event",
            ),
            (
                ClaudeMessages,
                GeminiNative,
                "transform_error",
                "Gemini stream ended before candidate.finishReason",
            ),
            (
                Gemini,
                GeminiNative,
                "transform_error",
                "Gemini stream ended without generated output",
            ),
        ] {
            let case = format!("{protocol:?} -> {route:?}");
            let log = cut_stream_log(route, protocol, &cut_frames(protocol)).await;
            assert!(log.usage_estimated, "{case}: {log:?}");
            assert!(log.input_tokens.unwrap() > 0, "{case}");
            assert!(log.output_tokens.unwrap() > 0, "{case}");
            assert_eq!(
                log.total_tokens,
                Some(log.input_tokens.unwrap() + log.output_tokens.unwrap()),
                "{case}"
            );
            // The estimate never changes how the interruption is reported.
            assert_eq!(log.status_code, 502, "{case}");
            assert_eq!(log.stream_status.as_deref(), Some(stream_status), "{case}");
            assert_eq!(log.usage_state, UsageState::Missing, "{case}");
            assert_eq!(log.outcome, UsageOutcome::UpstreamError, "{case}");
            assert!(
                log.error_message
                    .as_deref()
                    .is_some_and(|m| m.contains(message)),
                "{case}: {:?}",
                log.error_message
            );
        }
    }

    #[tokio::test]
    async fn ollama_stream_cut_after_content_is_estimated() {
        let route = ProxyRoute::ClaudeMessages;
        let (endpoint, calls, server) = ollama_r5_terminal_probe("stop", true).await;
        let state = forwarder_test_state("ollama-cut-estimate");
        let id = install_ollama_r5_provider(&state, route.app(), &endpoint).await;
        install_bound_test_share(
            &state,
            "chat-share",
            route.app(),
            ProviderType::OllamaCloud,
            &id,
        )
        .await;
        let mut body = ollama_r5_request(route, json!("low"));
        body["stream"] = json!(true);
        let response = send(&state, route, body, None).await;
        let _ = axum::body::to_bytes(response.into_body(), 1024 * 1024).await;
        state.drain_usage_finalizers().await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let usage = state.usage_snapshot().await;
        let log = &usage.logs[0];
        assert!(log.usage_estimated, "{log:?}");
        assert!(log.output_tokens.unwrap() > 0);
        assert_eq!(log.status_code, 502);
        assert_eq!(log.stream_status.as_deref(), Some("transform_error"));
        assert_eq!(log.usage_state, UsageState::Missing);
        server.abort();
    }

    #[tokio::test]
    async fn bridged_streams_without_content_or_with_protocol_errors_are_not_estimated() {
        use ProxyRoute::*;
        use UpstreamProtocol::*;
        let with = |protocol, tail: Value| {
            let mut frames = cut_frames(protocol);
            frames.push(
                tail.as_str()
                    .map_or_else(|| tail.to_string(), str::to_owned),
            );
            frames
        };
        let only_start = |protocol| cut_frames(protocol)[..1].to_vec();
        for (case, route, protocol, frames, stream_status) in [
            (
                "no content",
                ClaudeMessages,
                OpenAiChat,
                only_start(OpenAiChat),
                "transform_error",
            ),
            (
                "no content",
                CodexResponses,
                OpenAiChat,
                only_start(OpenAiChat),
                "provider_failed",
            ),
            (
                "no content",
                CodexResponses,
                AnthropicMessages,
                only_start(AnthropicMessages),
                "transform_error",
            ),
            (
                "response id changed",
                ClaudeMessages,
                OpenAiChat,
                with(
                    OpenAiChat,
                    json!({"id":"chatcmpl-other","choices":[{"index":0,"delta":{"content":"x"},"finish_reason":null}]}),
                ),
                "protocol_error",
            ),
            (
                "malformed JSON",
                ClaudeMessages,
                OpenAiChat,
                with(OpenAiChat, json!("{invalid}")),
                "transform_error",
            ),
            (
                "duplicate candidate",
                ClaudeMessages,
                GeminiNative,
                with(
                    GeminiNative,
                    json!({"candidates":[{"index":0,"content":{"parts":[{"text":"x"}]}},{"index":0,"content":{"parts":[{"text":"y"}]}}]}),
                ),
                "transform_error",
            ),
        ] {
            let case = format!("{case}: {protocol:?} -> {route:?}");
            let log = cut_stream_log(route, protocol, &frames).await;
            assert!(!log.usage_estimated, "{case}: {log:?}");
            assert_eq!(log.quota_tokens(), 0, "{case}");
            assert_eq!(
                (log.input_tokens, log.output_tokens),
                (None, None),
                "{case}"
            );
            assert_eq!(log.status_code, 502, "{case}");
            assert_eq!(log.stream_status.as_deref(), Some(stream_status), "{case}");
        }
    }

    #[tokio::test]
    async fn dropping_chat_after_first_event_does_not_wait_for_the_upstream() {
        let route = ProxyRoute::CodexChatCompletions;
        let (state,_,server)=protocol_fixture_for_error(route,UpstreamProtocol::OpenAiChat,|_| {
            let first=Bytes::from_static(b"data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hello\"}}]}\n\n");
            let frames=stream::once(async move {Ok::<_,std::io::Error>(first)}).chain(stream::pending());
            ([(CONTENT_TYPE,"text/event-stream")],Body::from_stream(frames)).into_response()
        }).await;
        let (path, body) = r5_timing_input(route, "fixture-model", true);
        let response = send(&state, route, serde_json::from_slice(&body).unwrap(), path).await;
        let mut body = response.into_body().into_data_stream();
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(Ok(bytes)) = body.next().await {
                if String::from_utf8_lossy(&bytes).contains("hello") {
                    return;
                }
            }
            panic!("missing first Chat delta");
        })
        .await
        .unwrap();
        drop(body);
        state.drain_usage_finalizers().await;
        let usage = state.usage_snapshot().await;
        let log = &usage.logs[0];
        assert_eq!(log.stream_status.as_deref(), Some("client_cancelled"));
        assert_eq!(log.usage_state, UsageState::Interrupted);
        assert_eq!(log.outcome, UsageOutcome::Interrupted);
        assert!(log.usage_estimated && log.quota_tokens() > 0);
        assert_line_ending_accounting(&state, log.quota_tokens()).await;
        server.abort();
    }

    #[tokio::test]
    async fn standard_chat_stream_usage_settles_once_on_all_routes() {
        use ProxyRoute::*;
        for (route, include) in [
            (ClaudeMessages, false),
            (CodexResponses, false),
            (Gemini, false),
            (CodexChatCompletions, false),
            (CodexChatCompletions, true),
        ] {
            for scenario in ["tail", "cumulative"] {
                let (state, seen, server) = fixture(route, scenario).await;
                let (path, body) = r5_timing_input(route, "fixture-model", true);
                let mut body: Value = serde_json::from_slice(&body).unwrap();
                if route == CodexChatCompletions {
                    body["stream_options"] =
                        json!({"include_usage":include,"include_obfuscation":false});
                }
                let response = send(&state, route, body, path).await;
                assert_eq!(response.status(), StatusCode::OK);
                let bytes = collect_response_body(response).await;
                assert_line_ending_delivery(&bytes, route, true, "hello");
                state.drain_usage_finalizers().await;
                assert_line_ending_accounting(&state, 10).await;
                let requests = seen.lock().unwrap();
                assert_eq!(requests.len(), 1);
                assert_eq!(requests[0]["stream_options"]["include_usage"], true);
                let text = std::str::from_utf8(&bytes).unwrap();
                match route {
                    CodexChatCompletions => {
                        assert_eq!(requests[0]["stream_options"]["include_obfuscation"], false);
                        assert_eq!(
                            text.matches("\"choices\":[]").count(),
                            usize::from(include && scenario == "tail")
                        );
                        assert!(text.contains("[DONE]"));
                    }
                    ClaudeMessages | CodexResponses => {
                        assert!(text.contains("\"output_tokens\":3"), "{text}")
                    }
                    Gemini => assert!(text.contains("\"candidatesTokenCount\":3"), "{text}"),
                    _ => unreachable!(),
                }
                server.abort();
            }
        }
    }

    #[tokio::test]
    async fn standard_chat_retries_named_fields_only_before_output() {
        let route = ProxyRoute::ClaudeMessages;
        for (scenario, status, calls) in [
            ("retry", 200, 3),
            ("unnamed", 400, 1),
            ("limit", 400, 3),
            ("late", 200, 1),
        ] {
            let (state, seen, server) = fixture(route, scenario).await;
            let body = json!({"model":"fixture-model","stream":true,"max_tokens":64,"output_config":{"effort":"high"},
                "messages":[{"role":"user","content":[{"type":"text","text":"hello","cache_control":{"type":"ephemeral"}}]}]});
            let response = send(&state, route, body.clone(), None).await;
            assert_eq!(response.status().as_u16(), status, "{scenario}");
            let result = axum::body::to_bytes(response.into_body(), 65536).await;
            if scenario == "unnamed" {
                assert_eq!(
                    serde_json::from_slice::<Value>(&result.unwrap()).unwrap()["error"]["message"],
                    "invalid model"
                );
            }
            assert_eq!(seen.lock().unwrap().len(), calls, "{scenario}");
            if scenario == "retry" {
                state.drain_usage_finalizers().await;
                assert_eq!(state.usage_snapshot().await.logs.len(), 1);
                let response = send(&state, route, body, None).await;
                assert_eq!(response.status(), StatusCode::OK);
                let _ = collect_response_body(response).await;
                state.drain_usage_finalizers().await;
                assert_eq!(state.usage_snapshot().await.logs.len(), 2);
                let requests = seen.lock().unwrap();
                assert_eq!(requests.len(), 4);
                for (index, wire) in requests.iter().enumerate() {
                    assert_eq!(wire.get("stream_options").is_some(), index == 0);
                    assert_eq!(wire.get("reasoning_effort").is_some(), index < 2);
                    assert_eq!(
                        wire["messages"][0]["content"][0]["cache_control"]["type"],
                        "ephemeral"
                    );
                }
            }
            server.abort();
        }
    }

    #[tokio::test]
    async fn standard_chat_include_usage_rejection_keeps_other_options() {
        let route = ProxyRoute::CodexChatCompletions;
        let (state, seen, server) = fixture(route, "include").await;
        let body = json!({"model":"fixture-model","stream":true,"stream_options":{"include_obfuscation":false},"messages":[{"role":"user","content":"hello"}]});
        let response = send(&state, route, body, None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let _ = collect_response_body(response).await;
        let requests = seen.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[1]["stream_options"],
            json!({"include_obfuscation":false})
        );
        server.abort();
    }
}

#[test]
fn standard_chat_rejection_is_scoped_to_wire_fields() {
    let mut wire = Bytes::from(json!({"messages":[{"role":"user","content":[{"type":"text","text":"hi","cache_control":{"type":"ephemeral"}}]}],
        "tools":[{"type":"function","function":{"name":"read","parameters":{"properties":{"cache_control":{"type":"string"}}}}}],
        "stream_options":{"include_usage":true,"include_obfuscation":false}}).to_string());
    for error in [
        r#"{"error":{"message":"invalid my_stream_options"}}"#,
        r#"{"error":{"message":"unsupported reasoning_effort"}}"#,
        r#"{"error":{"message":"bad input","input":{"stream_options":{}}}}"#,
        r#"{"error":{"message":"unsupported stream_options"},"choices":[{}]}"#,
        r#"{"error":{"message":"unsupported stream_options"},"usage":{"prompt_tokens":1}}"#,
    ] {
        assert!(chat_http::rejected(error.as_bytes(), &wire).is_empty());
    }
    assert!(!chat_http::rejected(b"Unknown field stream_options\r\n", &wire).is_empty());
    let fields = chat_http::rejected(br#"{"detail":[{"loc":["body","messages",0,"content",0,"cache_control"],"msg":"extra inputs"}]}"#, &wire);
    assert!(!fields.is_empty());
    chat_http::omit(&mut wire, fields).unwrap();
    let sent: Value = serde_json::from_slice(&wire).unwrap();
    assert!(sent
        .pointer("/messages/0/content/0/cache_control")
        .is_none());
    assert_eq!(
        sent["tools"][0]["function"]["parameters"]["properties"]["cache_control"]["type"],
        "string"
    );
    assert_eq!(sent["stream_options"]["include_usage"], true);
}
