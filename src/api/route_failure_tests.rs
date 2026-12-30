mod route_failures {
    use super::*;
    use crate::domain::usage::store::{UsageLog, UsageState};
    use crate::domain::usage::traffic::{classify, FailureReason, Traffic};
    use tokio::net::TcpSocket;

    const BUNDLE: &str = "test-http";
    const OWNER: &str = "owner@example.com";

    async fn fixture() -> (ServerState, TcpSocket) {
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
            "customBinding":{"upstreamProtocol":protocol,"authScheme":auth},
            "credentialPatches":{"/settingsConfig/apiKey":{"action":"replace","value":"fixture"}}
        }));
        let bundle = state.upsert_provider_bundle_command(serde_json::from_value(json!({
            "id":BUNDLE,"familyId":"family.custom_http","name":"G","modelPolicy":"passthrough",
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

    async fn invoke_bytes(
        state: &ServerState,
        req: Request,
        share: &str,
        email: &str,
    ) -> (StatusCode, HeaderMap, axum::body::Bytes, UsageLog) {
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
