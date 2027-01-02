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
                settings_config: json!({"env":{(base):endpoint},"models":["fixture-model"],"modelMapping":{"mode":"passthrough"}}),
                category: None,
                meta: None,
                extra: Default::default(),
            },
            profile_id: Some(ProfileId::parse(profile).unwrap()),
            custom_binding: Some(CustomBindingInput {
                upstream_protocol,
                auth_scheme: AuthScheme::Bearer,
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

    async fn send(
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
    chat_http::omit(&mut wire, &fields).unwrap();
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
