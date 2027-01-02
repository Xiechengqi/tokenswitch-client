mod file_input_tests {
    use super::chat_http_tests::{protocol_fixture_with_models, send};
    use super::*;
    use crate::domain::providers::registry::UpstreamProtocol;

    const PDF: &str = "JVBERi0xLjQ=";
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    const DEEPSEEK_FILE: &str = "Failed to deserialize the JSON body into the target type: messages[0]: unknown variant `file`, expected `text` at line 1 column 200";
    const KIMI_BARE: &str = r#"{"type":"error","error":{"type":"invalid_request_error","message":"Invalid request Error"}}"#;
    const KIMI_RETRY_REJECTED: &str = "fileless retry rejected for another reason";

    fn error(message: &str) -> Response {
        (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error":{"message":message}})),
        )
            .into_response()
    }

    fn success(protocol: UpstreamProtocol, body: &Value) -> Response {
        let (json, sse) = protocol_reply(match protocol {
            UpstreamProtocol::AnthropicMessages => "/v1/messages",
            UpstreamProtocol::OpenAiResponses => "/v1/responses",
            _ => "/v1/chat/completions",
        });
        if body["stream"] == true {
            ([(CONTENT_TYPE, "text/event-stream")], sse).into_response()
        } else {
            axum::Json(json).into_response()
        }
    }

    async fn response_bytes(response: Response) -> Bytes {
        axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
            .await
            .unwrap()
    }

    fn claude_pdf_request(model: &str, stream: bool, image: bool) -> (Option<String>, Value) {
        let (path, body) = r5_timing_input(ProxyRoute::ClaudeMessages, model, stream);
        let mut body: Value = serde_json::from_slice(&body).unwrap();
        let mut parts = vec![
            json!({"type":"document","source":{"type":"base64","media_type":"application/pdf","data":PDF}}),
        ];
        if image {
            parts.push(json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":PNG}}));
        }
        parts.push(json!({"type":"text","text":"read it"}));
        body["messages"] = json!([{"role":"user","content":parts}]);
        (path, body)
    }

    fn claude_tool_pdf_request(model: &str) -> (Option<String>, Value) {
        let (path, body) = r5_timing_input(ProxyRoute::ClaudeMessages, model, false);
        let mut body: Value = serde_json::from_slice(&body).unwrap();
        body["messages"] = json!([
            {"role":"assistant","content":[{"type":"tool_use","id":"call_1","name":"Read","input":{"file_path":"a.pdf"}}]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","content":[
                {"type":"document","source":{"type":"base64","media_type":"application/pdf","data":PDF}}
            ]}]}
        ]);
        (path, body)
    }

    #[tokio::test]
    async fn file_rejection_retries_once_and_is_cached_per_model() {
        for stream in [false, true] {
            let (state, seen, server) = protocol_fixture_with_models(
                ProxyRoute::ClaudeMessages,
                UpstreamProtocol::OpenAiChat,
                json!(["fixture-model"]),
                move |body| {
                    if body.to_string().contains(PDF) {
                        error(DEEPSEEK_FILE)
                    } else {
                        success(UpstreamProtocol::OpenAiChat, body)
                    }
                },
            )
            .await;
            let model = format!("file-model-{stream}");
            let (path, body) = claude_pdf_request(&model, stream, false);
            let response = send(
                &state,
                ProxyRoute::ClaudeMessages,
                body.clone(),
                path.clone(),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
            let _ = response_bytes(response).await;
            let requests = seen.lock().unwrap().clone();
            assert_eq!(requests.len(), 2);
            assert!(requests[0].to_string().contains(PDF));
            assert!(!requests[1].to_string().contains(PDF));
            assert!(requests[1].to_string().contains("PDF not sent"));

            seen.lock().unwrap().clear();
            let response = send(&state, ProxyRoute::ClaudeMessages, body, path).await;
            assert_eq!(response.status(), StatusCode::OK);
            let _ = response_bytes(response).await;
            assert_eq!(seen.lock().unwrap().len(), 1);
            state.drain_usage_finalizers().await;
            assert_eq!(state.usage_snapshot().await.logs.len(), 2);
            let shares = state.shares.read().await;
            assert_eq!(shares.shares[0].requests_count, 2);
            drop(shares);
            server.abort();
        }
    }

    #[tokio::test]
    async fn file_and_field_retries_share_the_three_request_budget() {
        let (state, seen, server) = protocol_fixture_with_models(
            ProxyRoute::ClaudeMessages,
            UpstreamProtocol::OpenAiChat,
            json!(["fixture-model"]),
            move |body| {
                if body.get("stream_options").is_some() {
                    error("unknown field stream_options")
                } else if body.get("reasoning_effort").is_some() {
                    error("unsupported reasoning_effort")
                } else if body.to_string().contains(PDF) {
                    error(DEEPSEEK_FILE)
                } else {
                    success(UpstreamProtocol::OpenAiChat, body)
                }
            },
        )
        .await;
        let (path, mut body) = claude_pdf_request("file-budget-model", true, false);
        body["output_config"] = json!({"effort":"high"});
        let response = send(&state, ProxyRoute::ClaudeMessages, body, path).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let wire = response_bytes(response).await;
        assert!(String::from_utf8_lossy(&wire).contains("unknown variant `file`"));
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 3);
        assert!(requests[0].get("stream_options").is_some());
        assert!(requests[1].get("stream_options").is_none());
        assert!(requests[1].get("reasoning_effort").is_some());
        assert!(requests[2].get("reasoning_effort").is_none());
        assert!(requests[2].to_string().contains(PDF));
        server.abort();
    }

    #[tokio::test]
    async fn text_only_error_replaces_file_and_image_in_one_retry() {
        let (state, seen, server) = protocol_fixture_with_models(
            ProxyRoute::ClaudeMessages,
            UpstreamProtocol::OpenAiChat,
            json!(["fixture-model"]),
            move |body| {
                if body.to_string().contains(PDF) || body.to_string().contains(PNG) {
                    error("content.type 参数非法，取值范围 ['text']")
                } else {
                    success(UpstreamProtocol::OpenAiChat, body)
                }
            },
        )
        .await;
        let (path, body) = claude_pdf_request("mixed-text-only-model", false, true);
        let response = send(&state, ProxyRoute::ClaudeMessages, body, path).await;
        assert_eq!(response.status(), StatusCode::OK);
        let _ = response_bytes(response).await;
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        let retry = requests[1].to_string();
        assert!(retry.contains("PDF not sent"));
        assert!(retry.contains(image_input::NOTE));
        assert!(!retry.contains(PDF));
        assert!(!retry.contains(PNG));
        server.abort();
    }

    #[tokio::test]
    async fn file_only_error_preserves_an_image_the_upstream_accepts() {
        let (state, seen, server) = protocol_fixture_with_models(
            ProxyRoute::ClaudeMessages,
            UpstreamProtocol::OpenAiChat,
            json!(["fixture-model"]),
            move |body| {
                if body.to_string().contains(PDF) {
                    error("unknown variant `file`, expected `text`, `image_url`")
                } else {
                    success(UpstreamProtocol::OpenAiChat, body)
                }
            },
        )
        .await;
        let (path, body) = claude_pdf_request("mixed-file-only-model", false, true);
        let response = send(&state, ProxyRoute::ClaudeMessages, body, path).await;
        assert_eq!(response.status(), StatusCode::OK);
        let _ = response_bytes(response).await;
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        let retry = requests[1].to_string();
        assert!(retry.contains("PDF not sent"));
        assert!(!retry.contains(PDF));
        assert!(retry.contains(PNG));
        server.abort();
    }

    #[tokio::test]
    async fn top_level_and_tool_result_files_retry_on_every_upstream_format() {
        for (index, protocol) in [
            UpstreamProtocol::OpenAiChat,
            UpstreamProtocol::OpenAiResponses,
            UpstreamProtocol::AnthropicMessages,
        ]
        .into_iter()
        .enumerate()
        {
            for tool_result in [false, true] {
                let (state, seen, server) = protocol_fixture_with_models(
                    ProxyRoute::ClaudeMessages,
                    protocol,
                    json!(["fixture-model"]),
                    move |body| {
                        if body.to_string().contains(PDF) {
                            error(DEEPSEEK_FILE)
                        } else {
                            success(protocol, body)
                        }
                    },
                )
                .await;
                let model = format!("file-matrix-{index}-{tool_result}");
                let (path, body) = if tool_result {
                    claude_tool_pdf_request(&model)
                } else {
                    claude_pdf_request(&model, false, false)
                };
                let response = send(&state, ProxyRoute::ClaudeMessages, body, path).await;
                assert_eq!(
                    response.status(),
                    StatusCode::OK,
                    "{protocol:?} tool_result={tool_result}"
                );
                let _ = response_bytes(response).await;
                let requests = seen.lock().unwrap().clone();
                assert_eq!(requests.len(), 2, "{protocol:?} tool_result={tool_result}");
                assert!(requests[0].to_string().contains(PDF));
                assert!(!requests[1].to_string().contains(PDF));
                assert!(requests[1].to_string().contains("PDF not sent"));
                server.abort();
            }
        }
    }

    #[derive(Clone, Copy)]
    enum KimiRetryOutcome {
        Success,
        BadRequest,
        RateLimited,
    }

    async fn kimi_file_fixture(
        name: &str,
        retry_outcome: KimiRetryOutcome,
    ) -> (
        ServerState,
        Arc<StdMutex<Vec<Value>>>,
        String,
        tokio::task::JoinHandle<()>,
    ) {
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let requests = seen.clone();
        let upstream = axum::Router::new().fallback(axum::routing::post(
            move |axum::Json(body): axum::Json<Value>| {
                requests.lock().unwrap().push(body.clone());
                async move {
                    if body.to_string().contains(PDF) {
                        return (
                            StatusCode::BAD_REQUEST,
                            [(CONTENT_TYPE, "application/json")],
                            KIMI_BARE,
                        )
                            .into_response();
                    }
                    match retry_outcome {
                        KimiRetryOutcome::Success => axum::Json(json!({
                            "id":"msg_kimi_file",
                            "type":"message",
                            "role":"assistant",
                            "model":"kimi-for-coding",
                            "content":[{"type":"text","text":"ok"}],
                            "stop_reason":"end_turn",
                            "usage":{"input_tokens":8,"output_tokens":4}
                        }))
                        .into_response(),
                        KimiRetryOutcome::BadRequest => (
                            StatusCode::BAD_REQUEST,
                            axum::Json(json!({"error":{"message":KIMI_RETRY_REJECTED}})),
                        )
                            .into_response(),
                        KimiRetryOutcome::RateLimited => (
                            StatusCode::TOO_MANY_REQUESTS,
                            axum::Json(json!({"error":{"message":"retry failed"}})),
                        )
                            .into_response(),
                    }
                }
            },
        ));
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let state = forwarder_test_state(name);
        let (provider_id, _) = install_kimi_replay_test_provider(&state, name, endpoint).await;
        let share_id = format!("{name}-share");
        install_bound_test_share(
            &state,
            &share_id,
            AppKind::Claude,
            ProviderType::KimiCode,
            &provider_id,
        )
        .await;
        (state, seen, share_id, server)
    }

    async fn send_kimi(
        state: &ServerState,
        share_id: &str,
        body: Value,
        path: Option<String>,
    ) -> Response {
        forward(
            state.clone(),
            ProxyRoute::ClaudeMessages,
            path,
            test_share_headers(share_id),
            Bytes::from(body.to_string()),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn kimi_ambiguous_error_is_remembered_only_after_a_successful_retry() {
        let (state, seen, share_id, server) =
            kimi_file_fixture("kimi-file-ok", KimiRetryOutcome::Success).await;
        let (path, body) = claude_pdf_request("kimi-for-coding", false, false);
        let response = send_kimi(&state, &share_id, body.clone(), path.clone()).await;
        assert_eq!(response.status(), StatusCode::OK);
        let _ = response_bytes(response).await;
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].to_string().contains(PDF));
        assert!(!requests[1].to_string().contains(PDF));
        assert!(requests[1].to_string().contains("PDF not sent"));

        seen.lock().unwrap().clear();
        let response = send_kimi(&state, &share_id, body, path).await;
        assert_eq!(response.status(), StatusCode::OK);
        let _ = response_bytes(response).await;
        assert_eq!(seen.lock().unwrap().len(), 1);
        state.drain_usage_finalizers().await;
        assert_eq!(state.usage_snapshot().await.logs.len(), 2);
        server.abort();
    }

    #[tokio::test]
    async fn kimi_bad_request_retry_returns_the_original_error_and_is_not_cached() {
        let (state, seen, share_id, server) =
            kimi_file_fixture("kimi-file-fail-400", KimiRetryOutcome::BadRequest).await;
        let (path, body) = claude_pdf_request("kimi-for-coding", false, false);
        let response = send_kimi(&state, &share_id, body.clone(), path.clone()).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let wire = response_bytes(response).await;
        let wire = String::from_utf8_lossy(&wire);
        assert!(wire.contains("Invalid request Error"));
        assert!(!wire.contains(KIMI_RETRY_REJECTED));
        assert_eq!(seen.lock().unwrap().len(), 2);

        let response = send_kimi(&state, &share_id, body, path).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let _ = response_bytes(response).await;
        assert_eq!(seen.lock().unwrap().len(), 4);
        server.abort();
    }

    #[tokio::test]
    async fn kimi_rate_limited_retry_is_returned_and_is_not_cached() {
        let name = "kimi-file-fail-429";
        let (state, seen, share_id, server) =
            kimi_file_fixture(name, KimiRetryOutcome::RateLimited).await;
        let (path, body) = claude_pdf_request("kimi-for-coding", false, false);
        let response = send_kimi(&state, &share_id, body.clone(), path.clone()).await;
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        let wire = response_bytes(response).await;
        let wire = String::from_utf8_lossy(&wire);
        assert!(wire.contains("retry failed"));
        assert!(!wire.contains("Invalid request Error"));
        assert_eq!(seen.lock().unwrap().len(), 2);

        let account_id = format!("{name}-account");
        state
            .mutate_accounts_immediate(move |accounts| {
                let account = accounts
                    .accounts
                    .iter_mut()
                    .find(|account| account.id == account_id)
                    .expect("Kimi test account");
                account.rate_limited_until = None;
            })
            .await
            .unwrap();
        let response = send_kimi(&state, &share_id, body, path).await;
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        let _ = response_bytes(response).await;
        assert_eq!(seen.lock().unwrap().len(), 4);
        server.abort();
    }

    #[test]
    fn kimi_bare_error_is_deferred_and_other_scopes_ignore_it() {
        let wire = Bytes::from_static(br#"{"messages":[{"role":"user","content":[{"type":"document","source":{"type":"base64","media_type":"application/pdf","data":"JVBERi0="}}]}]}"#);
        let error = br#"{"error":{"message":"Invalid request Error"}}"#;
        let kimi = chat_http::Scope {
            key: [1; 32],
            chat_fields: false,
            images: false,
            files: true,
            kimi_file_errors: true,
            messages: true,
            output_limit: false,
        };
        let refusal = chat_http::refused(kimi, StatusCode::BAD_REQUEST, error, &wire);
        assert!(refusal.fields.contains(&chat_http::Field::File));
        assert!(refusal.deferred_file);
        let generic = chat_http::Scope {
            kimi_file_errors: false,
            images: true,
            ..kimi
        };
        assert!(
            chat_http::refused(generic, StatusCode::BAD_REQUEST, error, &wire)
                .fields
                .is_empty()
        );
    }
}
