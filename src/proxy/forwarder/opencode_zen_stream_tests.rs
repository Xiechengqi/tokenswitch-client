// Exercise the HTTP boundary, including cases where HTTP headers can still change.
#[tokio::test]
async fn opencode_zen_mislabeled_sse_merges_split_usage_and_rejects_incomplete_documents() {
    use super::super::opencode_zen as zen;
    let _lock = zen::CATALOG_TEST_LOCK.lock().await;
    for stream in [false, true] {
        for case in ["sse", "html", "json", "empty", "cut", "long_prefix"] {
            let calls = Arc::new(AtomicUsize::new(0));
            let seen = calls.clone();
            let router = axum::Router::new().fallback(axum::routing::post(move || {
                seen.fetch_add(1, Ordering::SeqCst);
                async move {
                    let raw = match case {
                        "sse" => [
                            ": connection\r\n\r\nevent: chunk\r\n".into(),
                            zen_r6_wire(json!({"content":"answer"}),Some("stop")),
                            format!("data: {}\n\n",json!({"choices":[],"usage":{"prompt_tokens":10,"prompt_tokens_details":{"cached_tokens":4}}})),
                            format!("data: {}\n\n",json!({"choices":[],"usage":{"completion_tokens":5,"prompt_tokens_details":{"audio_tokens":0},"completion_tokens_details":{"reasoning_tokens":2}}})).repeat(2),
                            "data: [DONE]\n\n".into(),
                        ].concat(),
                        "html" => "<html>private</html>".into(),
                        "json" => r#"{"secret":"private"}"#.into(),
                        "empty" => String::new(),
                        "cut" => zen_r6_wire(json!({"reasoning_content":"unfinished"}),None),
                        _ => format!(":{}\n\n{}", "a".repeat(8192), zen_r6_wire(json!({"content":"late"}),Some("stop"))),
                    };
                    Response::builder().header(CONTENT_TYPE,"text/plain").body(Body::from(raw)).unwrap()
                }
            }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            let state = forwarder_test_state("zen-sse-preamble");
            let options = zen_r6_options(&state, ProxyRoute::CodexChatCompletions, stream).await;
            match forward_opencode_zen_at(options, &origin).await {
                Ok(response) => {
                    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                        .await
                        .unwrap();
                    if case == "sse" {
                        if !stream {
                            let doc: Value = serde_json::from_slice(&bytes).unwrap();
                            let u = &doc["usage"];
                            assert_eq!(u["prompt_tokens"], 10);
                            assert_eq!(u["completion_tokens"], 5);
                            assert_eq!(
                                u["prompt_tokens_details"],
                                json!({"cached_tokens":4,"audio_tokens":0})
                            );
                            assert_eq!(u["completion_tokens_details"]["reasoning_tokens"], 2);
                        }
                        let logs = state.usage_snapshot().await;
                        let log = logs.request_detail("zen-receipt").unwrap();
                        assert_eq!(
                            (
                                log.raw_input_tokens,
                                log.input_tokens,
                                log.cache_read_tokens,
                                log.output_tokens
                            ),
                            (Some(10), Some(6), Some(4), Some(5))
                        );
                    } else {
                        assert_eq!((stream, case), (true, "cut"));
                        assert!(zen_r6_events(&bytes).iter().any(|v| v["error"].is_object()));
                    }
                }
                Err(error) => {
                    assert_ne!(case, "sse", "{error}");
                    assert_eq!(error.status, 502);
                    assert!(!error.client_message().contains("private"));
                }
            }
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            server.abort();
        }
    }
}

#[tokio::test]
async fn opencode_zen_sse_throttle_preserves_retry_before_and_after_http_commit() {
    use super::super::opencode_zen as zen;
    let _lock = zen::CATALOG_TEST_LOCK.lock().await;
    for (after_content, coalesced) in [(false, false), (false, true), (true, false), (true, true)] {
        let state = forwarder_test_state("zen-stream-throttle");
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let release = Arc::new(tokio::sync::Notify::new());
        let wait = release.clone();
        let router=axum::Router::new().fallback(axum::routing::post(move || {
            count.fetch_add(1,Ordering::SeqCst);
            let wait=wait.clone();
            async move {
                let stream=async_stream::stream! {
                    let error = "event: error\ndata: {\"model\":\"chat-free\",\"error\":{\"type\":\"rate_limit_error\",\"message\":\"private-marker\"},\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":2}}\n\n";
                    let opening = zen_r6_wire(json!({"role":"assistant","content":""}), None);
                    if !after_content {
                        if coalesced {
                            yield Ok::<_, std::io::Error>(Bytes::from(format!("{opening}{error}")));
                            return;
                        }
                        yield Ok(Bytes::from(opening));
                        tokio::task::yield_now().await;
                    } else {
                        let first = format!("{opening}{}",zen_r6_wire(json!({"content":"first"}), None));
                        if coalesced {
                            yield Ok::<_, std::io::Error>(Bytes::from(format!("{first}{error}")));
                            return;
                        }
                        yield Ok(Bytes::from(first));
                        wait.notified().await;
                    }
                    yield Ok(Bytes::from_static(error.as_bytes()));
                };
                Response::builder().header(CONTENT_TYPE,"application/octet-stream").header("retry-after","11").body(Body::from_stream(stream)).unwrap()
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let _cooldowns = zen::guard_loopback_cooldowns(&origin, "chat-free");
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let options = zen_r6_options(&state, ProxyRoute::CodexResponses, true).await;
        let result = forward_opencode_zen_at(options, &origin).await;
        if after_content {
            let response = result.unwrap();
            assert_eq!(response.status(), 200);
            release.notify_one();
            let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let events = zen_r6_events(&bytes);
            let last = events.last().unwrap();
            assert_eq!(last["type"], "response.failed");
            assert_eq!(last["response"]["error"]["status"], 429);
            let message = last["response"]["error"]["message"].as_str().unwrap();
            assert!(message.contains("Retry-After=11") && !message.contains("private-marker"));
            assert!(!events.iter().any(|v| v["type"] == "response.completed"));
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.status, 429);
            assert_eq!(error.retry_after_seconds(), Some(11));
            assert!(!error.client_message().contains("private-marker"));
        }
        let logs = state.usage_snapshot().await;
        let log = logs.request_detail("zen-receipt").unwrap();
        assert_eq!(
            (log.raw_input_tokens, log.output_tokens),
            (Some(7), Some(2))
        );
        let mut next = zen_r6_options(&state, ProxyRoute::CodexResponses, true).await;
        next.request_context.request_id = Some("second-client".into());
        assert!(forward_opencode_zen_at(next, &origin)
            .await
            .unwrap_err()
            .client_message()
            .contains("local_cooldown"));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        server.abort();
    }
}

#[tokio::test]
async fn opencode_zen_failed_responses_terminal_retains_valid_nested_usage() {
    use super::super::opencode_zen as zen;
    let _lock = zen::CATALOG_TEST_LOCK.lock().await;
    let model = "muse-spark-free";
    for stream in [true, false] {
        for reported in [json!(13), json!("invalid")] {
            let event = json!({
                "type":"response.failed",
                "response":{"id":"resp-failed","model":model,"status":"failed",
                    "error":{"code":"rate_limit_exceeded","message":"private-marker"},
                    "usage":{"input_tokens":reported,"output_tokens":3}}
            });
            let (origin, server) = zen_r6_origin(format!("data: {event}\n\n")).await;
            let state = forwarder_test_state("zen-terminal-usage");
            let mut options = zen_test_options(
                &state,
                json!({"model":model,"input":"hello","stream":stream}),
            )
            .await;
            options.route = ProxyRoute::CodexResponses;
            zen::store_catalog(vec![model.into()], current_time_ms() as i64);
            let error = forward_opencode_zen_at(options, &origin).await.unwrap_err();
            assert_eq!(error.status, StatusCode::TOO_MANY_REQUESTS);
            assert!(!error.client_message().contains("private-marker"));
            let usage = state.usage_snapshot().await;
            let log = usage.request_detail("zen-receipt").unwrap();
            assert_eq!(log.raw_input_tokens, reported.as_u64());
            assert_eq!(log.output_tokens, reported.as_u64().map(|_| 3));
            server.abort();
        }
    }
}

#[tokio::test]
async fn opencode_zen_nested_media_result_fails_before_catalog_or_generation() {
    use super::super::opencode_zen as zen;
    let _lock = zen::CATALOG_TEST_LOCK.lock().await;
    for kind in [
        "function_call_output",
        "custom_tool_call_output",
        "tool_search_output",
    ] {
        let state = forwarder_test_state("zen-nested-media");
        let mut options=zen_test_options(&state,json!({"model":"chat-free","input":[{"type":kind,"call_id":"call","output":[{"type":"input_text","text":"screenshot"},{"type":"input_image","image_url":"data:image/png;base64,AA=="}]}]})).await;
        options.route = ProxyRoute::CodexResponses;
        let error = forward_opencode_zen_at(options, "http://127.0.0.1:9")
            .await
            .unwrap_err();
        assert_eq!(error.status, 400);
        assert!(error.client_message().contains("media input"), "{error}");
        let logs = state.usage_snapshot().await;
        assert_eq!(
            logs.request_detail("zen-receipt")
                .unwrap()
                .failure_kind
                .as_deref(),
            Some("zen_preflight_rejected")
        );
    }
}
