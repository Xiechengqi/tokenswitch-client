mod route_failures {
    use super::*;
    use crate::domain::usage::store::{UsageLog, UsageOutcome, UsageState};
    use crate::domain::usage::traffic::{classify, FailureReason, Traffic};
    use tokio::net::TcpSocket;

    const BUNDLE: &str = "test-http";
    const OWNER: &str = "owner@example.com";

    async fn fixture() -> (ServerState, TcpSocket) {
        fixture_with_chat(false).await
    }

    async fn fixture_with_chat(chat: bool) -> (ServerState, TcpSocket) {
        filter_fixture(chat, Value::Null).await
    }

    async fn filter_fixture(chat: bool, filter: Value) -> (ServerState, TcpSocket) {
        // Reserve a port without listening. No other test can take it.
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let origin = format!("http://{}", socket.local_addr().unwrap());
        let state = catalog_test_state("route-failure");
        crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
        configure_test_router(&state).await;
        let surfaces = [
            ("claude", "anthropic_messages", "bearer", origin.clone()),
            ("codex", "open_ai_responses", "bearer", format!("{origin}/v1")),
            ("gemini", "gemini_native", "api_key", origin),
        ].map(|(app, protocol, auth, endpoint)| json!({
            "app":app, "enabled":true,"profileId":format!("{app}.custom_http"),"endpoint":endpoint,
            "customBinding":{"upstreamProtocol":if chat {"open_ai_chat"} else {protocol},"authScheme":if chat {"bearer"} else {auth}},
            "credentialPatches":{"/settingsConfig/apiKey":{"action":"replace","value":"fixture"}}
        }));
        let bundle = state.upsert_provider_bundle_command(serde_json::from_value(json!({
            "id":BUNDLE,"familyId":"family.custom_http","name":"G","modelPolicy":"passthrough",
            "requestFilterVersion":1,"requestFilter":filter,
            "transport":{"timeoutMs":1000,"streamFirstByteTimeoutMs":1000},
            "surfaces":surfaces
        })).unwrap()).await.unwrap().unwrap();
        for (app, view) in bundle.surfaces {
            configure_test_share_binding(
                &state,
                app.as_str(),
                app,
                view.provider.id,
                view.provider_type,
            )
            .await;
        }
        (state, socket)
    }

    fn inference(app: AppKind, stream: bool) -> Request {
        let (path, ua, body) = match app {
            AppKind::Claude => (
                "/v1/messages",
                "claude-cli/1.2.3",
                json!({"model":"text-a","max_tokens":32,"messages":[{"role":"user","content":"hi"}],"stream":stream}),
            ),
            AppKind::Codex => (
                "/v1/responses",
                "codex_cli_rs/1.2.3",
                json!({"model":"text-a","input":"hi","stream":stream}),
            ),
            AppKind::Gemini => (
                if stream {
                    "/v1beta/models/text-a:streamGenerateContent?alt=sse"
                } else {
                    "/v1beta/models/text-a:generateContent"
                },
                "GeminiCLI/1.2.3",
                json!({"contents":[{"parts":[{"text":"hi"}]}]}),
            ),
        };
        Request::builder()
            .method(Method::POST)
            .uri(path)
            .header("content-type", "application/json")
            .header("user-agent", ua)
            .header("x-app", "cli")
            .header("x-tokenswitch-session-id", "test-session")
            .body(Body::from(body.to_string()))
            .unwrap()
    }

    async fn invoke(
        state: &ServerState,
        req: Request,
        share: &str,
        email: &str,
    ) -> (StatusCode, HeaderMap, Value, UsageLog) {
        let (status, headers, bytes, log) = invoke_bytes(state, req, share, email).await;
        (
            status,
            headers,
            serde_json::from_slice(&bytes).unwrap(),
            log,
        )
    }

    async fn signed_inference(req: Request, share: &str, email: &str) -> (String, Request) {
        let id = unique_test_ingress_request_id("req_transport");
        let signed = signed_catalog_request(
            req,
            &id,
            Some(share),
            crate::clients::router::ingress::SIGNATURE_VERSION_V2,
            chrono::Utc::now().timestamp_millis(),
            "share--client.router.test",
            email,
        )
        .await;
        (id, signed)
    }

    async fn invoke_bytes(
        state: &ServerState,
        req: Request,
        share: &str,
        email: &str,
    ) -> (StatusCode, HeaderMap, axum::body::Bytes, UsageLog) {
        let (id, signed) = signed_inference(req, share, email).await;
        let response = app_router(state.clone()).oneshot(signed).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, 65536).await.unwrap();
        state.drain_usage_finalizers().await;
        let log = state
            .query_usage(move |usage| usage.find_request(&id))
            .await
            .unwrap()
            .unwrap();
        (parts.status, parts.headers, bytes, log)
    }

    async fn usage_page(state: &ServerState, path: &str) -> Value {
        let session = uuid::Uuid::new_v4().to_string();
        state
            .push_session(crate::state::Session {
                token: session.clone(),
            })
            .await;
        let req = Request::builder()
            .uri(path)
            .header("authorization", format!("Bearer {session}"))
            .body(Body::empty())
            .unwrap();
        request_json(state, req, StatusCode::OK).await
    }

    fn assert_wire_error(app: AppKind, headers: &HeaderMap, body: &Value, id: &str) {
        let code = "tokenswitch_forward_failed";
        assert_eq!(headers["x-tokenswitch-error-code"], code);
        assert_eq!(
            headers.get("x-should-retry").map(|v| v.to_str().unwrap()),
            (app == AppKind::Claude).then_some("true")
        );
        let message = body["error"]["message"].as_str().unwrap();
        // The supplier address must not reach the caller.
        assert_eq!(
            message,
            "proxy upstream request failed: error sending request"
        );
        let expected = match app {
            AppKind::Claude => {
                json!({"type":"error","request_id":id,"error":{"message":message,"type":"upstream_error","code":code,"details":{"retryable":true}}})
            }
            AppKind::Codex => {
                json!({"request_id":id,"error":{"message":message,"type":"upstream_error","code":code,"param":null,"details":{"retryable":true}}})
            }
            AppKind::Gemini => {
                json!({"error":{"code":502,"message":message,"status":"UNAVAILABLE","details":[{
                    "@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"TOKENSWITCH_FORWARD_FAILED",
                    "domain":"tokenswitch","metadata":{"code":code,"retryable":"true","requestId":id}
                }]}})
            }
        };
        assert!(body == &expected, "unexpected public error shape");
    }

    async fn assert_uncharged(state: &ServerState, log: &UsageLog) {
        let id = log.share_id.as_deref().unwrap();
        assert!(!state.share_in_flight.has_in_flight(id));
        let shares = state.shares.read().await;
        let share = shares.get(id).unwrap();
        assert_eq!((share.tokens_used, share.requests_count), (0, 0));
        assert_eq!(log.provider_id, share.provider_id);
        assert_eq!(log.provider_type, share.provider_type);
        drop(shares);
        assert_eq!(log.usage_state, UsageState::Missing);
        assert_eq!(log.share_counter_tokens, None);
        assert_eq!(log.quota_tokens(), 0);
        assert!(log.stream_opening_digest().is_err());
        let original = log.settlement_view();
        assert!(matches!(
            original.provider_id.as_str(),
            "pending-route" | "unresolved-route"
        ));
        assert_eq!(
            log.metering_digest().unwrap(),
            original.metering_digest().unwrap()
        );
        let wire = crate::state::share_request_log_entry(state, log)
            .await
            .unwrap();
        assert_eq!(wire.provider_id, original.provider_id);
        assert_eq!(wire.quota_tokens, Some(0));
        assert!(wire.model.is_empty());
        assert!(!wire.is_streaming);
        let share_id = id.to_owned();
        assert!(!state.quota_usage_is_degraded());
        let consumed = state
            .query_usage(move |usage| {
                usage.try_share_user_quota_usage(
                    &share_id,
                    OWNER,
                    0,
                    chrono::Utc::now().timestamp_millis() + 1,
                )
            })
            .await
            .unwrap();
        assert_eq!(consumed.0, 0);
    }

    fn chat_request(stream: bool) -> Request {
        let mut req = inference(AppKind::Codex, stream);
        *req.uri_mut() = "/v1/chat/completions".parse().unwrap();
        *req.body_mut() = Body::from(
            json!({
                "model":"text-a","messages":[{"role":"user","content":"hi"}],"stream":stream
            })
            .to_string(),
        );
        req
    }

    #[tokio::test]
    async fn responses_passthrough_preserves_wire_and_metered_errors_reach_router() {
        use crate::clients::router::client::RouterShareCapabilities;
        use crate::domain::sharing::router_contract::ShareRequestLogEntry;
        for (body, failed, tokens) in [
            (
                r#"{"error":{"message":"private"},"usage":{"input_tokens":7,"output_tokens":2}}"#,
                true,
                9,
            ),
            (r#"{"code":401,"msg":"private"}"#, true, 0),
            (
                r#"{"choices":[{"message":{"content":"hello"}}],"usage":{"prompt_tokens":7,"completion_tokens":2}}"#,
                false,
                9,
            ),
            (r#"{"vendor_result":"hello"}"#, false, 0),
        ] {
            let (state, socket) = fixture().await;
            // Signed ingress already has an installation identity. Capability
            // negotiation also needs the API base of that installation.
            let mut config = state.config_snapshot().await;
            config.router.api_base = Some("http://127.0.0.1:9".into());
            state.replace_config(config).await.unwrap();
            let config = state.config_snapshot().await;
            assert!(config.registered_router_identity().is_some());
            assert!(config.router_api_base().is_some());
            state
                .record_router_quota_capability(
                    &config,
                    RouterShareCapabilities {
                        share_contract_version: 7,
                        capabilities: vec!["shareServiceTerminalV1".into()],
                    },
                )
                .await;
            let listener = socket.listen(16).unwrap();
            let server = axum::Router::new()
                .fallback(move || async move { ([("content-type", "application/json")], body) });
            let task = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
            let (status, headers, bytes, log) =
                invoke_bytes(&state, inference(AppKind::Codex, false), "codex", OWNER).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(headers["content-type"], "application/json");
            assert_eq!(bytes.as_ref(), body.as_bytes());
            assert_eq!(
                log.outcome,
                if failed {
                    UsageOutcome::UpstreamError
                } else {
                    UsageOutcome::Success
                }
            );
            assert_eq!(log.quota_tokens(), tokens);
            assert_eq!(log.share_counter_tokens, Some(tokens));
            let entry = crate::state::share_request_log_entry(&state, &log)
                .await
                .unwrap();
            let signed_bytes = serde_json::to_vec(&entry).unwrap();
            let decoded: ShareRequestLogEntry = serde_json::from_slice(&signed_bytes).unwrap();
            assert_eq!(serde_json::to_vec(&decoded).unwrap(), signed_bytes);
            assert_eq!(decoded.quota_tokens, Some(tokens as u32));
            assert!(decoded.error_message.is_none());
            let terminal = decoded.service_terminal.unwrap();
            assert_eq!(terminal.outcome, log.outcome.as_str());
            assert_eq!(
                terminal.failure_kind.as_deref(),
                failed.then_some("upstream_response_invalid")
            );
            assert!(terminal.completed_at_ms >= decoded.started_at_ms.unwrap());
            task.abort();
        }
    }

    // A transport chunk can be empty or split a single application event.
    // Stop immediately after the expected bytes, without polling for EOF.
    async fn close_after_payload(body: Body, expected: &[u8]) {
        use futures_util::StreamExt;
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut stream = body.into_data_stream();
            let mut bytes = Vec::new();
            for _ in 0..32 {
                let chunk = stream
                    .next()
                    .await
                    .expect("EOF before expected payload")
                    .unwrap();
                assert!(bytes.len() + chunk.len() <= 65536);
                bytes.extend_from_slice(&chunk);
                if bytes.windows(expected.len()).any(|part| part == expected) {
                    return;
                }
            }
            panic!("expected payload missing after 32 chunks");
        })
        .await
        .expect("timed out waiting for payload");
    }

    #[tokio::test]
    async fn closing_after_codex_error_keeps_service_failure_across_usage_and_alerts() {
        use crate::domain::settings::service_alerts::TroubleReason;
        const ERROR: &str = r#"{"error":{"message":"private","type":"new_api_error"}}"#;

        let (state, socket) = fixture().await;
        let listener = socket.listen(16).unwrap();
        let server = axum::Router::new()
            .fallback(|| async { ([("content-type", "application/json")], ERROR) });
        let task = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
        for count in 1..=3 {
            let (id, req) = signed_inference(inference(AppKind::Codex, true), "codex", OWNER).await;
            let response = app_router(state.clone()).oneshot(req).await.unwrap();
            close_after_payload(response.into_body(), ERROR.as_bytes()).await;
            state.drain_usage_finalizers().await;
            let detail = usage_page(&state, &format!("/web-api/usage/requests/{id}")).await;
            let row = &detail["data"];
            assert_eq!(row["statusCode"], 502);
            assert_eq!(row["streamStatus"], "provider_failed");
            assert_eq!(row["failureKind"], "upstream_response_invalid");
            assert_eq!(row["errorMessage"], "Unrecognized upstream response");
            assert_eq!(row["deliveryFailure"], "downstream_cancelled");
            assert_eq!(row["failureClass"], "service");
            assert_eq!(row["serviceFailureReason"], "response");

            let page = usage_page(&state, "/web-api/usage/provider-bundles").await;
            let surface = page["data"][0]["surfaces"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["app"] == "codex")
                .unwrap();
            assert_eq!(surface["metrics"]["serviceFailureCount"], count);
            assert_eq!(surface["metrics"]["stoppedCount"], 0);
            let statuses = crate::api::service_alerts::service_statuses(&state)
                .await
                .unwrap();
            let status = statuses.iter().find(|s| s.id == BUNDLE).unwrap();
            if count < 3 {
                assert!(surface["failing"].is_null());
                assert!(status.failing.is_empty());
            } else {
                assert_eq!(surface["failing"]["count"], 3);
                assert_eq!(surface["failing"]["reason"], "response");
                assert_eq!(status.failing.len(), 1);
                assert_eq!(status.failing[0].app, Some(AppKind::Codex));
                assert_eq!(status.failing[0].reason, TroubleReason::Upstream);
            }
        }
        let page = usage_page(
            &state,
            "/web-api/usage/requests?bundleId=test-http&failure=response",
        )
        .await;
        assert_eq!(page["meta"]["total"], 3);
        task.abort();
    }

    #[tokio::test]
    async fn caller_cancellation_before_or_during_stream_has_no_response_failure() {
        use crate::domain::usage::store::ResponseFailure;
        use crate::domain::usage::traffic::{failure_class, FailureClass};

        let streams = [
            (AppKind::Claude, concat!(
                "event: message_start\n",
                r#"data: {"type":"message_start","message":{"id":"msg_test","type":"message","role":"assistant","model":"text-a","content":[],"usage":{"input_tokens":2,"output_tokens":0}}}"#,
                "\n\n"
            )),
            (AppKind::Codex, concat!(
                r#"data: {"type":"response.created","response":{"id":"resp_test","status":"in_progress"}}"#,
                "\n\n",
                r#"data: {"type":"response.output_text.delta","delta":"hello"}"#,
                "\n\n"
            )),
            (AppKind::Gemini, "data: {\"candidates\":[{\"index\":0,\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"hello\"}]}}]}\n\n"),
        ];
        for (app, first) in streams {
            for partial in [false, true] {
                let (state, socket) = fixture().await;
                let listener = socket.listen(16).unwrap();
                let waiting = std::sync::Arc::new(tokio::sync::Notify::new());
                let signal = waiting.clone();
                let server = axum::Router::new().fallback(move || async move {
                    let body = Body::from_stream(async_stream::stream! {
                        if partial {
                            yield Ok::<_, std::convert::Infallible>(first);
                        } else {
                            signal.notify_one();
                        }
                        // Keep the provider open. Neither case should observe an upstream EOF.
                        std::future::pending::<()>().await;
                    });
                    ([("content-type", "text/event-stream")], body)
                });
                let task =
                    tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
                let (id, req) = signed_inference(inference(app, true), app.as_str(), OWNER).await;
                let read = async {
                    let response = app_router(state.clone()).oneshot(req).await.unwrap();
                    assert_eq!(response.status(), StatusCode::OK);
                    let marker = if app == AppKind::Claude {
                        "message_start"
                    } else {
                        "hello"
                    };
                    close_after_payload(response.into_body(), marker.as_bytes()).await;
                };
                tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    tokio::select! {
                        _ = waiting.notified(), if !partial => {},
                        () = read => assert!(partial),
                    }
                })
                .await
                .unwrap();
                state.drain_usage_finalizers().await;
                let log = state
                    .query_usage(move |usage| usage.find_request(&id))
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    ResponseFailure::from_code(log.failure_kind.as_deref()),
                    None
                );
                assert_eq!(classify(&log), Traffic::Ignore);
                assert_eq!(
                    failure_class(&log),
                    Some(FailureClass::Stopped),
                    "{app:?} partial={partial}"
                );
                if partial {
                    assert_eq!(log.stream_status.as_deref(), Some("client_cancelled"));
                    assert_eq!(
                        log.delivery_failure.as_deref(),
                        Some("downstream_cancelled")
                    );
                }
                task.abort();
            }
        }
    }

    #[tokio::test]
    async fn declared_error_event_with_numeric_401_is_auth_on_real_requests() {
        for chat in [false, true] {
            let (state, socket) = fixture_with_chat(chat).await;
            let listener = socket.listen(16).unwrap();
            let server = axum::Router::new().fallback(|| async {
                (
                    [("content-type", "text/event-stream")],
                    "event: error\ndata: {\"code\":401,\"msg\":\"overloaded_error\"}\n\n",
                )
            });
            let task = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
            for app in [AppKind::Claude, AppKind::Codex, AppKind::Gemini] {
                let (_, _, _, log) =
                    invoke_bytes(&state, inference(app, true), app.as_str(), OWNER).await;
                assert_eq!(
                    log.failure_kind.as_deref(),
                    Some("upstream_response_auth"),
                    "{app:?} chat={chat}"
                );
                assert_eq!(classify(&log), Traffic::Failure(FailureReason::Auth));
                assert!(!log
                    .error_message
                    .as_deref()
                    .unwrap_or_default()
                    .contains("overloaded_error"));
            }
            task.abort();
        }
    }

    #[tokio::test]
    async fn declared_error_causes_survive_http_and_stream_finalization() {
        for (kind, reason) in [
            ("overloaded_error", FailureReason::Upstream),
            ("rate_limit_error", FailureReason::RateLimit),
            ("new_api_error", FailureReason::Response),
        ] {
            for (app, chat, stream) in [
                (AppKind::Claude, false, true),
                (AppKind::Codex, true, false),
                (AppKind::Codex, true, true),
                (AppKind::Codex, false, false),
                (AppKind::Codex, false, true),
                (AppKind::Gemini, false, false),
                (AppKind::Gemini, false, true),
            ] {
                let (state, socket) = fixture_with_chat(chat).await;
                let body = json!({"error":{"type":kind,"message":"private"}}).to_string();
                let wire = if app == AppKind::Claude {
                    format!("event: error\ndata: {{\"type\":\"error\",\"error\":{{\"type\":\"{kind}\",\"message\":\"private\"}}}}\n\n")
                } else {
                    body.clone()
                };
                let server = axum::Router::new().fallback(move || async move {
                    let mime = if app == AppKind::Claude {
                        "text/event-stream"
                    } else {
                        "application/json"
                    };
                    ([("content-type", mime)], wire)
                });
                let listener = socket.listen(16).unwrap();
                let task =
                    tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
                let (status, _, bytes, log) =
                    invoke_bytes(&state, inference(app, stream), app.as_str(), OWNER).await;
                if app == AppKind::Codex && !chat && !stream {
                    assert_eq!(status, StatusCode::OK);
                    assert_eq!(bytes.as_ref(), body.as_bytes());
                }
                assert_eq!(
                    classify(&log),
                    Traffic::Failure(reason),
                    "{app:?} {kind} chat={chat} stream={stream}"
                );
                assert_ne!(log.outcome, UsageOutcome::Success);
                assert_eq!(log.quota_tokens(), 0);
                assert_eq!(log.attempt_count, 1);
                assert!(!log
                    .error_message
                    .as_deref()
                    .unwrap_or_default()
                    .contains("private"));
                task.abort();
            }
        }
    }

    #[tokio::test]
    async fn invalid_upstream_bodies_preserve_wire_and_receipts_across_surfaces() {
        const METERED: &str =
            r#"{"error":{"message":"private"},"usage":{"input_tokens":7,"output_tokens":2}}"#;
        for chat in [false, true] {
            for (status, body) in [
                (200, METERED),
                (200, "<html>private</html>"),
                (200, ""),
                (200, r#"{"error":{"message":"private"}}"#),
                (200, r#"{"code":401,"msg":"private"}"#),
                (404, "<html>private</html>"),
                (405, ""),
                (404, r#"{"error":{"message":"model"}}"#),
                (400, "bad request"),
            ] {
                let (state, socket) = fixture_with_chat(chat).await;
                let listener = socket.listen(16).unwrap();
                let upstream = axum::serve(
                    listener,
                    axum::Router::new().fallback(move || async move {
                        (StatusCode::from_u16(status).unwrap(), body)
                    }),
                );
                let task = tokio::spawn(async move { upstream.await.unwrap() });
                for (app, chat_path) in [
                    (AppKind::Claude, false),
                    (AppKind::Codex, false),
                    (AppKind::Codex, true),
                    (AppKind::Gemini, false),
                ] {
                    for stream in [false, true] {
                        let (wire, headers, bytes, log) = invoke_bytes(
                            &state,
                            if chat_path {
                                chat_request(stream)
                            } else {
                                inference(app, stream)
                            },
                            app.as_str(),
                            OWNER,
                        )
                        .await;
                        assert_eq!(log.bundle_id, BUNDLE);
                        assert_eq!(log.attempt_count, 1);
                        let plan = state
                            .provider_runtime_plan(app, &log.provider_id)
                            .await
                            .unwrap();
                        assert!(state
                            .share_model_cooldown(
                                app.as_str(),
                                &plan.runtime_fingerprint,
                                "text-a",
                                chrono::Utc::now().timestamp_millis()
                            )
                            .is_none());
                        if !chat
                            && app == AppKind::Claude
                            && !stream
                            && status == 200
                            && body.starts_with('<')
                        {
                            assert_eq!(wire, StatusCode::BAD_GATEWAY);
                            assert_eq!(
                                headers["x-tokenswitch-error-code"],
                                "tokenswitch_forward_failed"
                            );
                            assert_eq!(headers["x-should-retry"], "true");
                            let error: Value = serde_json::from_slice(&bytes).unwrap();
                            assert_eq!(error["error"]["message"], "proxy upstream request failed: Anthropic body is not valid JSON: expected value at line 1 column 1");
                            assert_eq!(error["error"]["details"]["retryable"], true);
                        }
                        if status >= 400 {
                            assert_eq!(wire.as_u16(), status);
                            assert_eq!(bytes.as_ref(), body.as_bytes());
                        }
                        if status == 400 || (status == 404 && body.starts_with('{')) {
                            assert_eq!(classify(&log), Traffic::Ignore);
                        } else {
                            let tokens = if body == METERED { 9 } else { 0 };
                            assert_eq!(
                                log.quota_tokens(),
                                tokens,
                                "{app:?} chat={chat} stream={stream}"
                            );
                            if tokens > 0 {
                                assert_eq!(log.share_counter_tokens, Some(tokens));
                                if !chat && app == AppKind::Claude && !stream {
                                    assert_eq!(
                                        log.error_message.as_deref(),
                                        Some("Unrecognized upstream response")
                                    );
                                }
                            }
                            assert_ne!(log.outcome, UsageOutcome::Success);
                            assert_eq!(
                                log.failure_kind.as_deref(),
                                Some("upstream_response_invalid")
                            );
                            assert_eq!(
                                classify(&log),
                                Traffic::Failure(FailureReason::Response),
                                "{app:?} {status} {stream}"
                            );
                            assert!(!log
                                .error_message
                                .as_deref()
                                .unwrap_or_default()
                                .contains("private"));
                            let mut before = log.clone();
                            before.failure_kind = None;
                            assert_eq!(
                                log.metering_digest().unwrap(),
                                before.metering_digest().unwrap()
                            );
                            assert_eq!(log.quota_tokens(), before.quota_tokens());
                        }
                    }
                }
                task.abort();
            }
        }
    }

    #[tokio::test]
    async fn usage_pages_show_current_bundle_names_without_rewriting_history() {
        let (state, _socket) = fixture().await;
        let (_, _, _, log) =
            invoke(&state, inference(AppKind::Claude, false), "claude", OWNER).await;
        state
            .mutate_providers_immediate(|providers| {
                for stored in &mut providers.providers {
                    stored.provider.name = "Office".into();
                }
            })
            .await
            .unwrap();
        for (path, pointer) in [
            ("overview", "/data/serviceFailures/0"),
            ("facets", "/data/bundles/0"),
            ("provider-bundles", "/data/0"),
            ("requests", "/data/0"),
            (&format!("requests/{}", log.request_id), "/data"),
        ] {
            let response = usage_page(&state, &format!("/web-api/usage/{path}")).await;
            assert_eq!(
                response.pointer(pointer).unwrap()["providerName"],
                "Office",
                "{path}"
            );
        }
        // Keep all three names distinct so each fallback is observable.
        state
            .mutate_shares_debounced(|shares| {
                let share = shares.shares.iter_mut().find(|s| s.id == "claude").unwrap();
                share.display_name = Some("Standalone".into());
            })
            .await;
        let providers = state.providers_snapshot().await;
        assert_usage_share_names(&state, &log.request_id, "Office").await;
        state
            .replace_provider_store_for_test(Default::default())
            .await;
        let response = usage_page(&state, "/web-api/usage/requests").await;
        assert_eq!(response["data"][0]["providerName"], "G");
        assert_usage_share_names(&state, &log.request_id, "Standalone").await;

        // A deleted Share must use history even when the service still exists.
        state.replace_provider_store_for_test(providers).await;
        state
            .mutate_shares_debounced(|shares| {
                let removed = shares.get("claude").unwrap();
                assert_eq!(removed.display_name.as_deref(), Some("Standalone"));
                shares.delete("claude").unwrap();
            })
            .await;
        assert_usage_share_names(&state, &log.request_id, "claude").await;
    }

    async fn assert_usage_share_names(state: &ServerState, request_id: &str, expected: &str) {
        for (path, pointer) in [
            ("shares", "/data/0"),
            ("facets", "/data/shares/0"),
            ("requests", "/data/0"),
            (&format!("requests/{request_id}"), "/data"),
        ] {
            let response = usage_page(state, &format!("/web-api/usage/{path}")).await;
            assert_eq!(
                response.pointer(pointer).unwrap()["shareName"],
                expected,
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn refused_http_requests_reach_bundle_and_history_once() {
        let (state, _socket) = fixture().await;
        for (app, family) in [
            (AppKind::Claude, "claude-code"),
            (AppKind::Codex, "codex"),
            (AppKind::Gemini, "gemini-cli"),
        ] {
            for (n, stream) in [false, true, false].into_iter().enumerate() {
                let (status, headers, body, log) =
                    invoke(&state, inference(app, stream), app.as_str(), OWNER).await;
                assert_eq!(status, StatusCode::BAD_GATEWAY);
                assert_wire_error(app, &headers, &body, &log.request_id);
                assert_eq!(log.provider_name, "G");
                assert_eq!(log.bundle_id, BUNDLE);
                assert_eq!(log.requested_model.as_deref(), Some("text-a"));
                assert_eq!(log.actual_model.as_deref(), Some("text-a"));
                assert_eq!(log.client_family.as_deref(), Some(family));
                assert_eq!(log.client_version.as_deref(), Some("1.2.3"));
                assert_eq!(log.session_id.as_deref(), Some("test-session"));
                assert_eq!(log.is_streaming, stream);
                assert_eq!(log.failure_kind.as_deref(), Some("upstream_connect_error"));
                assert_uncharged(&state, &log).await;
                state
                    .finalize_usage_request_lifecycle(
                        app,
                        log.request_id.clone(),
                        log.share_id.clone(),
                        log.user_email.clone(),
                        200,
                        log.started_at_ms,
                        log.completed_at_ms + 10,
                        1,
                        false,
                        None,
                        None,
                        None,
                    )
                    .await;
                let saved = state
                    .usage_snapshot()
                    .await
                    .find_request(&log.request_id)
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    (saved.status_code, saved.usage_revision),
                    (502, log.usage_revision)
                );
                let page = usage_page(&state, "/web-api/usage/provider-bundles").await;
                let surface = page["data"][0]["surfaces"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|s| s["app"] == app.as_str())
                    .unwrap();
                assert_eq!(surface["metrics"]["failureCount"], n + 1);
                assert_eq!(surface["metrics"]["serviceFailureCount"], n + 1);
                if n == 2 {
                    assert_eq!(surface["failing"]["reason"], "network");
                    assert_eq!(surface["failing"]["count"], 3);
                } else {
                    assert!(surface["failing"].is_null());
                }
            }
        }
        let overview = usage_page(&state, "/web-api/usage/overview?bundleId=test-http").await;
        let failures = overview["data"]["serviceFailures"].as_array().unwrap();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0]["providerName"], "G");
        assert_eq!(failures[0]["reason"], "network");
        assert_eq!(failures[0]["count"], 9);
        let page = usage_page(
            &state,
            "/web-api/usage/requests?bundleId=test-http&failure=network",
        )
        .await;
        assert_eq!(page["meta"]["total"], 9);
        assert!(page["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["failureClass"] == "service"));
        let history = usage_page(
            &state,
            "/web-api/usage/requests?bundleId=test-http&outcome=failed",
        )
        .await;
        assert_eq!(history["meta"]["total"], 9);
        assert!(history["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["serviceFailureReason"] == "network" && r.get("fallbackReceipt").is_none()));
    }

    #[tokio::test]
    async fn accepted_connection_without_headers_is_timeout() {
        let (state, socket) = fixture().await;
        let listener = socket.listen(4).unwrap();
        let app = AppKind::Codex;
        for stream in [false, true] {
            let ((status, headers, body, log), connected) =
                tokio::time::timeout(std::time::Duration::from_secs(10), async {
                    tokio::join!(
                        invoke(&state, inference(app, stream), app.as_str(), OWNER),
                        listener.accept()
                    )
                })
                .await
                .unwrap();
            drop(connected.unwrap());
            assert_eq!(classify(&log), Traffic::Failure(FailureReason::Timeout));
            if stream {
                assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
                assert_eq!(headers["x-tokenswitch-error-code"], "tokenswitch_timeout");
                assert!(headers.get("x-should-retry").is_none());
                assert!(
                    body == json!({"request_id":log.request_id,"error":{
                        "message":"proxy upstream streaming first byte timeout after 1000ms",
                        "type":"timeout_error","code":"tokenswitch_timeout","param":null,
                        "details":{"retryable":true}
                    }})
                );
            } else {
                assert_eq!(status, StatusCode::BAD_GATEWAY);
                assert_wire_error(app, &headers, &body, &log.request_id);
            }
            assert_uncharged(&state, &log).await;
        }
    }

    async fn assert_disconnect(stream: bool, partial: bool) {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

        let (state, socket) = fixture().await;
        let listener = socket.listen(4).unwrap();
        let app = AppKind::Codex;
        let upstream = async {
            // Drain each attempt before closing so a retry sees the same failure.
            loop {
                let (peer, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(peer);
                let mut length = None;
                loop {
                    let mut line = String::new();
                    assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':') {
                        if key.eq_ignore_ascii_case("content-length") {
                            length = Some(value.trim().parse::<usize>().unwrap());
                        }
                    }
                }
                reader
                    .read_exact(&mut vec![0; length.unwrap()])
                    .await
                    .unwrap();
                if partial {
                    reader.get_mut().write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 20\r\n\r\n{"
                    ).await.unwrap();
                }
            }
        };
        let (status, headers, body, log) = tokio::select! {
            result = invoke(&state, inference(app, stream), app.as_str(), OWNER) => result,
            _ = upstream => unreachable!(),
            _ = tokio::time::sleep(std::time::Duration::from_secs(10)) => panic!("request did not finish"),
        };
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        if partial {
            assert_eq!(
                headers["x-tokenswitch-error-code"],
                "tokenswitch_forward_failed"
            );
            assert!(headers.get("x-should-retry").is_none());
            assert!(
                body == json!({"request_id":log.request_id,"error":{
                    "message":"proxy upstream request failed: read upstream response body: error decoding response body",
                    "type":"upstream_error","code":"tokenswitch_forward_failed","param":null,
                    "details":{"retryable":true}
                }})
            );
        } else {
            assert_wire_error(app, &headers, &body, &log.request_id);
        }
        assert_eq!(log.bundle_id, BUNDLE);
        assert_eq!(log.is_streaming, stream);
        assert_eq!(log.failure_kind.as_deref(), Some("transport_error"));
        assert_eq!(classify(&log), Traffic::Failure(FailureReason::Network));
        assert_uncharged(&state, &log).await;
    }

    #[tokio::test]
    async fn disconnect_before_headers_is_network_for_both_modes() {
        for stream in [false, true] {
            assert_disconnect(stream, false).await;
        }
    }

    #[tokio::test]
    async fn truncated_nonstream_response_is_network() {
        assert_disconnect(false, true).await;
    }

    #[tokio::test]
    async fn stalled_response_body_is_timeout() {
        use tokio::io::AsyncWriteExt;
        let (state, socket) = fixture().await;
        let listener = socket.listen(1).unwrap();
        let ((status,_,_,log),peer) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(
                invoke(&state,inference(AppKind::Codex,false),"codex",OWNER),
                async {
                    let (mut peer,_) = listener.accept().await.unwrap();
                    peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 20\r\n\r\n{").await.unwrap();
                    peer
                }
            )
        }).await.unwrap();
        drop(peer);
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(classify(&log), Traffic::Failure(FailureReason::Timeout));
        assert_uncharged(&state, &log).await;
    }

    #[tokio::test]
    async fn disabled_search_is_local_block_evidence_not_service_failure() {
        use crate::domain::sharing::capabilities::ShareOperation;
        let (state, _socket) = fixture().await;
        state
            .mutate_shares_immediate(|store| {
                for share in &mut store.shares {
                    share.grant_capabilities = Some(Default::default());
                    share.capability_policy = None;
                }
            })
            .await
            .unwrap();
        for (app, client, payload) in [
            (
                AppKind::Codex,
                "codex",
                json!({"model":"text-a","input":"hi","tools":[{"type":"web_search"}]}),
            ),
            (
                AppKind::Claude,
                "claude-code",
                json!({"model":"text-a","max_tokens":32,"messages":[{"role":"user","content":"hi"}],"tools":[{"type":"web_search_20250305","name":"web_search"}]}),
            ),
        ] {
            let mut req = inference(app, false);
            *req.body_mut() = Body::from(payload.to_string());
            let (status, _, _, log) = invoke(&state, req, app.as_str(), OWNER).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert_eq!(
                log.failure_kind.as_deref(),
                Some("SHARE_CAPABILITY_DISABLED")
            );
            assert_eq!(log.bundle_id, BUNDLE);
            assert_eq!(log.requested_model.as_deref(), Some("text-a"));
            assert_eq!(log.client_family.as_deref(), Some(client));
            assert_eq!(
                log.share_block.as_ref().unwrap().operations,
                [ShareOperation::WebSearch]
            );
            assert_eq!(classify(&log), Traffic::Ignore);
            assert_eq!(log.quota_tokens(), 0);
            assert!(!serde_json::to_string(&log)
                .unwrap()
                .contains("tool.web_search"));
        }
        let page = usage_page(
            &state,
            "/web-api/usage/overview?failure=capability_disabled",
        )
        .await;
        assert_eq!(page["data"]["metrics"]["blockedCount"], 2);
        assert_eq!(page["data"]["metrics"]["serviceFailureCount"], 0);
        for row in page["data"]["blockedCallers"].as_array().unwrap() {
            assert_eq!(row["operation"], "tool.web_search");
            assert_eq!(row["active"], true);
        }
        let statuses = crate::api::service_alerts::service_statuses(&state)
            .await
            .unwrap();
        assert!(statuses
            .iter()
            .find(|s| s.id == BUNDLE)
            .unwrap()
            .failing
            .is_empty());
    }

    #[tokio::test]
    async fn search_alerts_require_current_share_access_and_clear_after_codex_success() {
        use crate::domain::sharing::capabilities::ShareOperation;
        use crate::domain::sharing::router_contract::{ShareGrantManager, ShareUserGrant};
        use crate::domain::usage::{
            query::UsageQuery,
            store::UsageStore,
            traffic::{BlockReason, FailureFilter, ShareBlock},
        };
        let (state, _socket) = fixture().await;
        let email = "friend@example.com";
        let mut base = state.shares.read().await.get("codex").unwrap().clone();
        base.grant_capabilities = Some(Default::default());
        base.capability_policy = None;
        base.bindings.extend(
            state
                .shares
                .read()
                .await
                .get("claude")
                .unwrap()
                .bindings
                .clone(),
        );
        base.enabled_apps = None;
        let mut usage = UsageStore::default();
        let log = |app, at: u128, success| {
            let mut log = UsageLog::new(
                app,
                "service".into(),
                "Service".into(),
                ProviderType::Codex,
                if success { 200 } else { 403 },
                1,
                Default::default(),
                Default::default(),
            );
            log.request_id = format!("{app:?}-{at}");
            log.share_id = Some("codex".into());
            log.user_email = Some(if success {
                email.to_uppercase()
            } else {
                email.into()
            });
            log.started_at_ms = at;
            log.completed_at_ms = at + 1;
            if !success {
                log.failure_kind = Some("SHARE_CAPABILITY_DISABLED".into());
                log.share_block = Some(ShareBlock {
                    reason: BlockReason::CapabilityDisabled,
                    operations: vec![ShareOperation::WebSearch],
                    limit: None,
                });
            }
            log
        };
        usage.logs.push(log(AppKind::Codex, 100, false));
        let now = now_ms() as i64;
        let query = UsageQuery {
            failure: Some(FailureFilter::Block(BlockReason::CapabilityDisabled)),
            ..Default::default()
        };
        for (case, expected) in [
            ("removed", false),
            ("revoked", false),
            ("expired", false),
            ("paused", false),
            ("other app", false),
            ("market", false),
            ("public", true),
            ("member", true),
        ] {
            let mut share = base.clone();
            let mut grant = ShareUserGrant {
                email: email.into(),
                active: true,
                ..Default::default()
            };
            match case {
                "revoked" => grant.active = false,
                "expired" => grant.policy.expires_at = Some(now - 1),
                "paused" => share.status = "paused".into(),
                "other app" => grant.policy.allowed_apps = vec![AppKind::Claude],
                "market" => grant.manager = ShareGrantManager::RouterShareMarket,
                "public" => share.free_access = true,
                _ => {}
            }
            if !matches!(case, "removed" | "public") {
                share.user_grants.insert(email.into(), grant);
            }
            state
                .mutate_shares_debounced(|store| {
                    *store.shares.iter_mut().find(|s| s.id == "codex").unwrap() = share
                })
                .await;
            let mut data = usage.query_overview(&query).unwrap();
            crate::api::usage::resolve_blocked_callers(&mut data, &state, now).await;
            assert_eq!(
                data.blocked_callers[0].active == Some(true),
                expected,
                "{case}"
            );
        }
        let mut other = log(AppKind::Codex, 400, true);
        other.user_email = Some(OWNER.into());
        let mut elsewhere = log(AppKind::Codex, 401, true);
        elsewhere.share_id = Some("other".into());
        usage
            .logs
            .extend([other, elsewhere, log(AppKind::Claude, 300, true)]);
        for (request, active, count) in [
            (log(AppKind::Codex, 90, true), true, 1),
            (log(AppKind::Codex, 110, true), false, 1),
            (log(AppKind::Codex, 120, false), true, 2),
            (log(AppKind::Codex, 130, true), false, 2),
            (log(AppKind::Claude, 125, false), true, 3),
        ] {
            usage.logs.push(request);
            for _ in 0..2 {
                usage.logs.reverse();
                for filter in [&UsageQuery::default(), &query] {
                    let mut data = usage.query_overview(filter).unwrap();
                    crate::api::usage::resolve_blocked_callers(&mut data, &state, now).await;
                    let row = &data.blocked_callers[0];
                    assert_eq!(row.count, count);
                    assert_eq!(row.active, Some(active));
                    if filter.failure.is_some() {
                        assert_eq!(data.metrics.success_count, 0);
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn rejected_requests_do_not_count_against_a_service() {
        let (state, _socket) = fixture().await;
        let app = AppKind::Codex;
        state
            .mutate_shares_immediate(|s| {
                for share in &mut s.shares {
                    share.policy.parallel_limit = Some(1);
                    if share.app == AppKind::Gemini {
                        share.policy.token_limit = Some(1);
                        share.tokens_used = 1;
                    }
                }
            })
            .await
            .unwrap();
        let held = state.share_in_flight.try_acquire("codex", Some(1)).unwrap();
        for (case, req, share, email, expected) in [
            (
                "unknown",
                inference(app, false),
                "absent",
                OWNER,
                StatusCode::NOT_FOUND,
            ),
            (
                "denied",
                inference(app, false),
                "codex",
                "other@example.com",
                StatusCode::FORBIDDEN,
            ),
            (
                "busy",
                inference(app, false),
                "codex",
                OWNER,
                StatusCode::CONFLICT,
            ),
            (
                "used up",
                inference(AppKind::Gemini, false),
                "gemini",
                OWNER,
                StatusCode::FORBIDDEN,
            ),
        ] {
            let (status, _, body, log) = invoke(&state, req, share, email).await;
            assert_eq!(status, expected, "{case}: {body}");
            assert!(matches!(
                log.provider_id.as_str(),
                "unresolved-route" | "pending-route"
            ));
            assert_eq!(classify(&log), Traffic::Ignore);
        }
        let page = usage_page(&state, "/web-api/usage/overview?failure=rejected").await;
        assert_eq!(page["data"]["metrics"]["rejectedCount"], 1);
        let page = usage_page(&state, "/web-api/usage/overview?failure=blocked").await;
        assert_eq!(page["data"]["metrics"]["blockedCount"], 3);
        assert_eq!(page["data"]["metrics"]["serviceFailureCount"], 0);
        drop(held);
        let page = usage_page(&state, "/web-api/usage/provider-bundles?bundleId=test-http").await;
        assert!(page["data"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn signed_share_blocks_preserve_wire_bytes_and_clear_after_policy_changes() {
        use crate::domain::sharing::router_contract::{PendingValueQuota, ShareUserGrant};
        use crate::domain::usage::traffic::{BlockReason::*, ShareBlock};
        let (state, _socket) = fixture().await;
        let base = state.shares.read().await.get("codex").unwrap().clone();
        let email = "alice@example.com";
        let cases = [
            (UserExhausted, "You have used up your token limit for this share. Ask the share owner to raise it. [UserExhausted]"),
            (UserExpired, "Your access to this share has expired. Ask the share owner to extend it. [UserExpired]"),
            (OwnerOnly, "The owner is keeping this share to themselves for now. Your access and quota are kept. Ask them to open it again. [OwnerOnly]"),
            (Unauthorized, "This user is not authorized to invoke the Share. [Unauthorized]"),
            (AppNotAllowed, "This market entitlement does not include the codex API. [AppNotAllowed]"),
            (UserParallelLimit, "Your Share user concurrency limit has been reached (1/1). Wait for an in-flight request to finish."),
            (ShareParallelLimit, "Share concurrency limit has been reached (1/1). Wait for an in-flight request to finish."),
            (ShareExhausted, "This share has used up its total token limit. Ask the share owner to raise it. [Exhausted]"),
            (ShareExpired, "This share has expired. Ask the share owner to extend it. [Expired]"),
            (SharePaused, "The owner has paused this share. Ask them to resume it. [Inactive]"),
            (QuotaUnavailable, "quota_unavailable: the new authorization is scheduled for its first complete quota window [ACCOUNT_RESET_NOT_READY]"),
        ];
        for (reason, message) in cases {
            let mut share = base.clone();
            let mut grant = ShareUserGrant {
                email: email.into(),
                active: true,
                ..Default::default()
            };
            match reason {
                UserExhausted => {
                    grant.policy.token_limit = Some(1);
                    grant.usage.lifetime.tokens_used = 1;
                }
                UserExpired => grant.policy.expires_at = Some(1),
                AppNotAllowed => grant.policy.allowed_apps = vec![AppKind::Claude],
                UserParallelLimit => grant.policy.parallel_limit = Some(1),
                ShareParallelLimit => share.parallel_limit = Some(1),
                ShareExhausted => {
                    share.token_limit = Some(1);
                    share.tokens_used = 1;
                }
                ShareExpired => share.expires_at = Some(1),
                SharePaused => share.status = "paused".into(),
                QuotaUnavailable => {
                    grant.pending_value_quota = Some(PendingValueQuota {
                        policy: grant.policy.clone(),
                        effective_from_ms: now_ms() as i64 + 86_400_000,
                        retain_access: false,
                    });
                }
                OwnerOnly => share.owner_only = true,
                ModelNotAllowed | CapabilityDisabled => {
                    unreachable!("checked after Share admission")
                }
                Unauthorized => {}
            }
            if reason != Unauthorized {
                share.user_grants.insert(email.into(), grant);
            }
            state
                .mutate_shares_debounced(|s| {
                    *s.shares.iter_mut().find(|r| r.id == "codex").unwrap() = share
                })
                .await;
            let parallel = matches!(reason, UserParallelLimit | ShareParallelLimit);
            let held = parallel.then(|| {
                state
                    .share_in_flight
                    .try_acquire_for_user("codex", None, Some(email), None)
                    .unwrap()
            });
            let (status, headers, bytes, log) =
                invoke_bytes(&state, inference(AppKind::Codex, false), "codex", email).await;
            drop(held);
            let (expected, code, kind, details) = match reason {
                UserParallelLimit | ShareParallelLimit => {
                    let (scope, code) = if reason == UserParallelLimit {
                        ("user", "tokenswitch_user_concurrency_limit_exceeded")
                    } else {
                        ("share", "tokenswitch_share_concurrency_limit_exceeded")
                    };
                    (
                        409,
                        code,
                        "concurrency_limit_error",
                        json!({"retryable":true,"scope":scope,"current":1,"limit":1}),
                    )
                }
                QuotaUnavailable => (
                    503,
                    "quota_unavailable",
                    "quota_error",
                    json!({"retryable":false}),
                ),
                _ => (
                    403,
                    "tokenswitch_forbidden",
                    "permission_error",
                    json!({"retryable":false}),
                ),
            };
            assert_eq!(status.as_u16(), expected);
            assert_eq!(headers["x-tokenswitch-error-code"], code);
            let expected = json!({"error":{"message":message,"type":kind,"code":code,"param":null,"details":details},"request_id":log.request_id});
            assert_eq!(
                bytes.as_ref(),
                serde_json::to_vec(&expected).unwrap(),
                "{reason:?}"
            );
            assert_eq!(log.failure_kind.as_deref(), Some(code));
            assert_eq!(
                log.share_block,
                Some(ShareBlock {
                    operations: vec![],
                    reason,
                    limit: parallel.then_some(1)
                })
            );
            assert_eq!(classify(&log), Traffic::Ignore);
            let wire = crate::state::share_request_log_entry(&state, &log)
                .await
                .unwrap();
            let mut plain = log.clone();
            plain.share_block = None;
            let old = crate::state::share_request_log_entry(&state, &plain)
                .await
                .unwrap();
            assert_eq!(
                serde_json::to_value(wire).unwrap(),
                serde_json::to_value(old).unwrap()
            );
            let reason = serde_json::to_value(reason).unwrap();
            let query = format!(
                "/web-api/usage/overview?shareId=codex&userEmail={email}&failure={}",
                reason.as_str().unwrap()
            );
            let page = usage_page(&state, &query).await;
            assert_eq!(page["data"]["metrics"]["serviceFailureCount"], 0);
            assert_eq!(page["data"]["metrics"]["blockedCount"], 1);
            let row = &page["data"]["blockedCallers"][0];
            assert_eq!(row["reason"], reason);
            assert_eq!(row["shareName"], "G");
            assert_eq!(row["active"], true);
            assert_eq!(row["count"], 1);
            let records = usage_page(&state, &query.replace("overview", "requests")).await;
            assert_eq!(records["data"][0]["shareBlock"]["reason"], reason);
            state
                .mutate_shares_debounced(|s| {
                    let share = s.shares.iter_mut().find(|r| r.id == "codex").unwrap();
                    *share = base.clone();
                    share.parallel_limit = Some(2);
                    let mut grant = ShareUserGrant {
                        email: email.into(),
                        active: true,
                        ..Default::default()
                    };
                    grant.policy.token_limit = Some(2);
                    grant.usage.lifetime.tokens_used = 1;
                    grant.policy.expires_at = Some(i64::MAX);
                    grant.policy.parallel_limit = Some(2);
                    share.user_grants.insert(email.into(), grant);
                })
                .await;
            assert_eq!(
                usage_page(&state, &query).await["data"]["blockedCallers"][0]["active"],
                false
            );
        }
    }

    #[tokio::test]
    async fn model_blocks_preserve_all_http_surfaces_without_service_failures() {
        for (mode, listed, message) in [
            (
                "allowlist",
                "text-b",
                r#"Model "text-a" is not allowed on this service. Allowed models: text-b."#,
            ),
            (
                "denylist",
                "text-a",
                r#"Model "text-a" is blocked on this service. Choose another model."#,
            ),
        ] {
            let (state, _socket) =
                filter_fixture(false, json!({"mode":mode,"models":[listed]})).await;
            for app in [AppKind::Claude, AppKind::Codex, AppKind::Gemini] {
                let mut count = inference(app, false);
                *count.uri_mut() = match app {
                    AppKind::Claude => "/v1/messages/count_tokens",
                    AppKind::Codex => "/v1/responses/input_tokens",
                    AppKind::Gemini => "/v1beta/models/text-a:countTokens",
                }
                .parse()
                .unwrap();
                for (req, stream) in [
                    (inference(app, false), false),
                    (inference(app, true), true),
                    (count, false),
                ] {
                    let (status, headers, body, log) =
                        invoke(&state, req, app.as_str(), OWNER).await;
                    assert_eq!(status, StatusCode::FORBIDDEN);
                    assert_eq!(
                        headers["x-tokenswitch-error-code"],
                        "provider_requested_model_filtered"
                    );
                    assert_eq!(headers["x-tokenswitch-upstream-sent"], "0");
                    assert_eq!(headers["x-tokenswitch-error-scope"], "provider");
                    assert_eq!(body["error"]["message"], message);
                    assert_eq!(log.requested_model.as_deref(), Some("text-a"));
                    assert_eq!(log.bundle_id, BUNDLE);
                    assert_eq!(log.app, app);
                    assert_eq!(log.is_streaming, stream);
                    assert_eq!(
                        log.failure_kind.as_deref(),
                        Some("provider_requested_model_filtered")
                    );
                    assert_eq!(log.share_id.as_deref(), Some(app.as_str()));
                    assert_eq!(log.user_email.as_deref(), Some(OWNER));
                    assert_eq!(classify(&log), Traffic::Ignore);
                    assert_eq!(log.quota_tokens(), 0);
                    assert_eq!(log.share_counter_tokens, None);
                    let wire = crate::state::share_request_log_entry(&state, &log)
                        .await
                        .unwrap();
                    assert_eq!(wire.requested_model, "text-a");
                    assert!(wire.actual_model.is_empty());
                    assert_eq!(wire.provider_id, "unresolved-route");
                }
            }
            let bundles =
                usage_page(&state, "/web-api/usage/provider-bundles?bundleId=test-http").await;
            assert!(bundles["data"].as_array().unwrap().is_empty());
            state
                .query_usage(|usage| {
                    for app in [AppKind::Claude, AppKind::Codex, AppKind::Gemini] {
                        assert_eq!(usage.provider_statistics(app, BUNDLE)?.requests, 0);
                    }
                    Ok(())
                })
                .await
                .unwrap();
            let overview =
                usage_page(&state, "/web-api/usage/overview?failure=model_not_allowed").await;
            let data = &overview["data"];
            assert_eq!(data["metrics"]["blockedCount"], 9);
            assert_eq!(data["metrics"]["serviceFailureCount"], 0);
            assert_eq!(data["metrics"]["rejectedCount"], 0);
            assert_eq!(data["blockedCallers"].as_array().unwrap().len(), 3);
            for row in data["blockedCallers"].as_array().unwrap() {
                assert_eq!(row["active"], true);
                assert_eq!(row["models"], json!([{"model":"text-a","count":3}]));
            }
            let statuses = crate::api::service_alerts::service_statuses(&state)
                .await
                .unwrap();
            assert!(statuses
                .iter()
                .find(|s| s.id == BUNDLE)
                .unwrap()
                .failing
                .is_empty());
        }
    }

    #[tokio::test]
    async fn unsupported_server_tools_are_refused_without_service_failures() {
        use crate::domain::usage::traffic::{failure_class, FailureClass};
        // Nothing listens on the upstream port, so a request sent there would
        // end as a service failure instead of a 400.
        let (state, _socket) = fixture_with_chat(true).await;
        let search = json!({"type":"web_search_20250305","name":"web_search","max_uses":8});
        let cases = [
            (
                AppKind::Claude,
                json!({"model":"text-a","max_tokens":32,"messages":[{"role":"user","content":"hi"}],"tools":[search]}),
                "web_search_unsupported",
                "This service can't search the web",
                "这个服务不能搜索网页",
            ),
            (
                AppKind::Claude,
                json!({"model":"text-a","max_tokens":32,"messages":[{"role":"user","content":"hi"}],
                    "tools":[{"type":"web_fetch_20250910","name":"web_fetch"}]}),
                "web_fetch_unsupported",
                "This service can't open web pages",
                "这个服务不能在服务端读取网页",
            ),
            (
                AppKind::Gemini,
                json!({"contents":[{"parts":[{"text":"hi"}]}],"tools":[{"googleSearch":{}}]}),
                "web_search_unsupported",
                "This service can't search the web",
                "这个服务不能搜索网页",
            ),
        ];
        for (app, payload, code, english, chinese) in &cases {
            for stream in [false, true] {
                let mut req = inference(*app, stream);
                let mut payload = payload.clone();
                if *app == AppKind::Claude {
                    payload["stream"] = json!(stream);
                }
                *req.body_mut() = Body::from(payload.to_string());
                let (status, headers, body, log) = invoke(&state, req, app.as_str(), OWNER).await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
                assert_eq!(headers["x-tokenswitch-error-code"], *code);
                assert_eq!(headers["x-tokenswitch-upstream-sent"], "0");
                assert!(headers
                    .get("x-should-retry")
                    .is_none_or(|value| value != "true"));
                let message = body["error"]["message"].as_str().unwrap();
                assert!(message.starts_with(english), "{message}");
                assert!(message.contains(chinese), "{message}");
                if *app == AppKind::Claude {
                    assert_eq!(body["error"]["type"], "invalid_request_error");
                } else {
                    assert_eq!(body["error"]["status"], "INVALID_ARGUMENT");
                }

                assert_eq!(log.status_code, 400);
                assert_eq!(log.failure_kind.as_deref(), Some(*code));
                assert_eq!(log.requested_model.as_deref(), Some("text-a"));
                assert_eq!(log.bundle_id, BUNDLE);
                assert_eq!(log.app, *app);
                assert_eq!(log.is_streaming, stream);
                assert_eq!(classify(&log), Traffic::Ignore);
                assert_eq!(failure_class(&log), Some(FailureClass::Rejected));
                assert_eq!(log.quota_tokens(), 0);
                assert_eq!(log.share_counter_tokens, None);
                assert!(!state.share_in_flight.has_in_flight(app.as_str()));
            }
        }
        state
            .query_usage(|usage| {
                for app in [AppKind::Claude, AppKind::Gemini] {
                    assert_eq!(usage.provider_statistics(app, BUNDLE)?.requests, 0);
                }
                Ok(())
            })
            .await
            .unwrap();
        let bundles =
            usage_page(&state, "/web-api/usage/provider-bundles?bundleId=test-http").await;
        assert!(bundles["data"].as_array().unwrap().is_empty());
        let overview = usage_page(&state, "/web-api/usage/overview").await;
        let metrics = &overview["data"]["metrics"];
        assert_eq!(metrics["rejectedCount"], 6);
        assert_eq!(metrics["blockedCount"], 0);
        assert_eq!(metrics["serviceFailureCount"], 0);
        let statuses = crate::api::service_alerts::service_statuses(&state)
            .await
            .unwrap();
        assert!(statuses
            .iter()
            .find(|s| s.id == BUNDLE)
            .unwrap()
            .failing
            .is_empty());
    }

    #[tokio::test]
    async fn model_blocks_check_omitted_models_and_unknown_history_before_marking_resolved() {
        use crate::domain::usage::{query::UsageQuery, store::UsageStore};
        let (state, _socket) =
            filter_fixture(false, json!({"mode":"denylist","models":["z"]})).await;
        let mut usage = UsageStore::default();
        for (i, model) in ["a", "b", "c", "a", "b", "c", "z"].iter().enumerate() {
            let mut log = UsageLog::new(
                AppKind::Codex,
                "unresolved-route".into(),
                "".into(),
                ProviderType::Codex,
                403,
                1,
                Default::default(),
                Default::default(),
            );
            log.request_id = format!("filtered-{i}");
            log.share_id = Some("codex".into());
            log.user_email = Some(if i % 2 == 0 {
                OWNER.into()
            } else {
                OWNER.to_uppercase()
            });
            log.failure_kind = Some("provider_requested_model_filtered".into());
            log.requested_model = Some(model.to_string());
            usage.logs.push(log);
        }
        let denied = usage.logs.last().unwrap().clone();
        for (expected, count, omitted) in [
            (json!(true), 7, 1),
            (json!(false), 6, 0),
            (Value::Null, 10, 0),
            (json!(true), 11, 1),
        ] {
            let mut data = usage.query_overview(&UsageQuery::default()).unwrap();
            crate::api::usage::resolve_blocked_callers(&mut data, &state, 1).await;
            let rows = serde_json::to_value(&data.blocked_callers).unwrap();
            assert_eq!(rows.as_array().unwrap().len(), 1);
            assert_eq!(rows[0]["count"], count);
            assert_eq!(rows[0]["active"], expected);
            assert_eq!(rows[0]["omittedModelCount"], omitted);
            let mut models = vec![
                json!({"model": "a", "count": 2}),
                json!({"model": "b", "count": 2}),
                json!({"model": "c", "count": 2}),
            ];
            if count >= 10 {
                models.push(json!({"model": null, "count": 4}));
            }
            assert_eq!(rows[0]["models"], json!(models));
            match count {
                7 => {
                    usage.logs.pop();
                }
                6 => {
                    for i in 0..4 {
                        let mut legacy = usage.logs[0].clone();
                        legacy.requested_model = None;
                        legacy.request_id = format!("legacy-{i}");
                        usage.logs.push(legacy);
                    }
                }
                10 => usage.logs.push(denied.clone()),
                _ => {}
            }
        }

        // Two people hit the same four models, including the omitted one.
        let mut second = usage.logs.clone();
        for log in &mut second {
            log.user_email = Some("second@example.com".into());
            log.request_id.push_str("-second");
        }
        usage.logs.extend(second);

        // The third caller's only known model is allowed. Their older requests
        // cannot be checked while the filter is in place.
        for (i, model) in [Some("allowed"), None, None].into_iter().enumerate() {
            let mut log = denied.clone();
            log.user_email = Some("third@example.com".into());
            log.request_id = format!("third-{i}");
            log.requested_model = model.map(str::to_owned);
            usage.logs.push(log);
        }
        let mut data = usage.query_overview(&UsageQuery::default()).unwrap();
        crate::api::usage::resolve_blocked_callers(&mut data, &state, 1).await;
        let rows = serde_json::to_value(&data.blocked_callers).unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 3);
        assert_eq!(rows[0]["alertModelCount"], 4);
        assert_eq!(rows[1]["alertModelCount"], 4);
        assert_eq!(rows[2]["userEmail"], "third@example.com");
        assert_eq!(rows[2]["active"], Value::Null);
        assert!(rows[2].get("alertModelCount").is_none());

        // With the filter removed, even unnamed historical requests are resolved.
        let (unrestricted, _unrestricted_socket) = fixture().await;
        let mut data = usage.query_overview(&UsageQuery::default()).unwrap();
        crate::api::usage::resolve_blocked_callers(&mut data, &unrestricted, 1).await;
        assert_eq!(data.blocked_callers.len(), 3);
        assert!(data
            .blocked_callers
            .iter()
            .all(|row| row.active == Some(false)));
    }

    #[tokio::test]
    async fn blocked_groups_use_latest_limit_and_rank_active_before_truncation() {
        use crate::domain::usage::{
            query::UsageQuery,
            store::UsageStore,
            traffic::{BlockReason, ShareBlock},
        };
        let (state, _socket) = fixture().await;
        state
            .mutate_shares_debounced(|s| {
                s.shares
                    .iter_mut()
                    .find(|r| r.id == "codex")
                    .unwrap()
                    .parallel_limit = Some(2);
            })
            .await;
        let mut usage = UsageStore::default();
        for i in 0..54 {
            let mut log = UsageLog::new(
                AppKind::Codex,
                "unresolved-route".into(),
                "".into(),
                ProviderType::Codex,
                409,
                1,
                Default::default(),
                Default::default(),
            );
            log.request_id = format!("row-{i}");
            log.share_id = Some(if i < 2 {
                "codex".to_owned()
            } else {
                format!("gone-{i}")
            });
            log.user_email = Some(OWNER.into());
            log.share_block = Some(ShareBlock {
                operations: vec![],
                reason: BlockReason::ShareParallelLimit,
                limit: Some(i + 1),
            });
            log.completed_at_ms = u128::from(i) + 1;
            usage.logs.push(log);
        }
        let mut data = usage.query_overview(&UsageQuery::default()).unwrap();
        assert_eq!(data.metrics.blocked_count, 54);
        assert_eq!(data.metrics.rejected_count, 0);
        crate::api::usage::resolve_blocked_callers(&mut data, &state, 1).await;
        assert_eq!(data.blocked_callers.len(), 50);
        assert_eq!(data.omitted_blocked_caller_count, 3);
        let first = &data.blocked_callers[0];
        assert_eq!(
            (first.active, first.count, first.limit),
            (Some(true), 2, Some(2))
        );
        assert_eq!(data.blocked_callers[1].last_at_ms, 54);
        data.blocked_callers[0].limit = None;
        crate::api::usage::resolve_blocked_callers(&mut data, &state, 1).await;
        let row = data
            .blocked_callers
            .iter_mut()
            .find(|r| r.share_id == "codex")
            .unwrap();
        assert_eq!(row.active, None);
        row.reason = BlockReason::Unauthorized;
        row.user_email = "other@example.com".into();
        state
            .mutate_shares_debounced(|s| {
                s.shares
                    .iter_mut()
                    .find(|r| r.id == "codex")
                    .unwrap()
                    .status = "paused".into();
            })
            .await;
        crate::api::usage::resolve_blocked_callers(&mut data, &state, 1).await;
        assert!(data
            .blocked_callers
            .iter()
            .all(|row| row.active == Some(false)));
    }
}
