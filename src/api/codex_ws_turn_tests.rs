#[tokio::test]
async fn codex_ws_turn_signed_immediate_continuation() {
    if std::env::var_os("TOKENSWITCH_TEST_TURN_SLOT").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["codex_ws_turn_signed_immediate_continuation", "--nocapture"])
            .env("TOKENSWITCH_TEST_TURN_SLOT", "1")
            .env("TOKENSWITCH_MAX_INFLIGHT", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        return;
    }
    let (state, share, check) = crate::proxy::signed_turn_fixture().await;
    configure_test_router(&state).await;
    state
        .mutate_shares_immediate(|shares| shares.shares[0].parallel_limit = Some(1))
        .await
        .unwrap();
    state.audit_log().set_enabled(true);
    let app = app_router(state.clone());
    let mut parent = Value::Null;
    for i in 0..=51 {
        let id = format!("req_signed_post_{i:04}");
        let mut body = json!({"model":"gpt-5.4","stream":true,"input":[{"role":"user","content":format!("question {i}")}],"client_metadata":{"turn":i.to_string()}});
        if i > 0 {
            body["previous_response_id"] = parent;
        }
        let request = Request::builder()
            .method("POST")
            .uri("/v1/responses")
            .header("content-type", "application/json")
            .header("x-tokenswitch-responses-websocket", "1")
            .header("x-session-affinity", "r6-native-session")
            .header("x-codex-turn-state", &id)
            .header("x-codex-turn-metadata", &id)
            .header("x-client-request-id", &id)
            .body(Body::from(body.to_string()))
            .unwrap();
        let signed = router_ingress_request_with_version_at(
            request,
            &id,
            Some(&share),
            crate::clients::router::ingress::SIGNATURE_VERSION_V2,
            chrono::Utc::now().timestamp_millis(),
        )
        .await;
        let response = app.clone().oneshot(signed).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        let text = std::str::from_utf8(&bytes).unwrap();
        let lines = text
            .strip_suffix("\n\n")
            .unwrap()
            .split("\n\n")
            .collect::<Vec<_>>();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("event: response.created\ndata: "));
        let done: Value = serde_json::from_str(
            lines[1]
                .strip_prefix("event: response.completed\ndata: ")
                .unwrap(),
        )
        .unwrap();
        parent = done["response"]["id"].clone();
        assert!(parent.is_string());
        check();
        let logs = state.usage_snapshot().await.logs;
        assert_eq!(logs.len(), i + 1);
        assert_eq!(
            logs.iter()
                .filter(|row| row.request_id == id && row.status_code == 200)
                .count(),
            1
        );
        assert!(crate::infra::resources::start(crate::infra::resources::Work::Inference).is_ok());
    }
    let audit = state.audit_log().read_batch(None, 1024).unwrap().events;
    for i in 0..=51 {
        let id = format!("req_signed_post_{i:04}");
        for name in ["inference.request.accepted", "inference.request.completed"] {
            assert_eq!(
                audit
                    .iter()
                    .filter(|event| event.request_id.as_deref() == Some(id.as_str())
                        && event.event == name)
                    .count(),
                1
            );
        }
    }
    let request = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("content-type", "application/json")
        .header("x-tokenswitch-responses-websocket", "1")
        .header("x-session-affinity", "r6-native-session")
        .body(Body::from(
            r#"{"model":"gpt-5.4","stream":true,"input":"next","previous_response_id":"missing"}"#,
        ))
        .unwrap();
    let signed = router_ingress_request(request, "req_miss", Some(&share)).await;
    let response = app.oneshot(signed).await.unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let error: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(error["error"]["code"], "previous_response_not_found");
    assert_eq!(error["error"]["param"], "previous_response_id");
    check();
}

#[tokio::test]
async fn codex_ws_turn_signed_market_http() {
    signed_market_history(false).await;
    signed_market_history(true).await;
}

async fn signed_market_history(rejected: bool) {
    use crate::clients::router::ingress::{
        MarketAdmission, TokenMarketContext, SIGNATURE_VERSION_V2,
    };
    use crate::domain::sharing::{router_contract::MarketTarget, shares::TokenMarketConsent};
    let (state, share, check) = crate::proxy::market_turn_fixture().await;
    configure_test_router(&state).await;
    let mut cfg = state.config_snapshot().await;
    cfg.client.tunnel_subdomain = Some("seller-client".into());
    cfg.router.api_base = Some("http://127.0.0.1:1".into());
    state.replace_config(cfg.clone()).await.unwrap();
    state
        .record_router_quota_capability(
            &cfg,
            crate::clients::router::client::RouterShareCapabilities {
                share_contract_version: 19,
                capabilities: [
                    "tokenMarketV1",
                    "tokenMarketV2",
                    "tokenMarketListingV1",
                    "tokenMarketExecutionV1",
                    "shareGrantCapabilitiesV1",
                ]
                .map(str::to_string)
                .to_vec(),
            },
        )
        .await;
    let email = "token@router.test";
    state
        .mutate_shares_immediate(|store| {
            let s = &mut store.shares[0];
            s.tunnel_subdomain = Some("market".into());
            s.capacity_pool_id = "market-pool".into();
            s.policy.grant_capabilities = Some(Default::default());
            let mut grant = s.user_grants["owner@example.com"].clone();
            grant.email = email.into();
            grant.role = "token_market".into();
            s.user_grants.insert(email.into(), grant);
            s.policy.token_market = Some(TokenMarketConsent {
                allow_web_search: None,
                targets: vec![],
                lifecycle: "fixture".into(),
                email: email.into(),
                installation: TEST_INSTALLATION_ID.into(),
                owner: "owner@example.com".into(),
                pool: s.capacity_pool_id.clone(),
            });
        })
        .await
        .unwrap();
    let source = crate::state::authoritative_share_descriptor(&state, &share)
        .await
        .unwrap()
        .market_source
        .unwrap();
    let binding = source.binding.clone();
    let (config_revision, grant_revision) = state
        .mutate_shares_immediate(move |store| {
            let s = &mut store.shares[0];
            s.policy
                .token_market
                .as_mut()
                .unwrap()
                .targets
                .push(MarketTarget {
                    api: "responses".into(),
                    supplier: "fixture".into(),
                    model: "gpt-5.4".into(),
                    binding,
                    follow: false,
                });
            (s.config_revision, s.user_grants[email].revision)
        })
        .await
        .unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    let market = TokenMarketContext {
        admission: Some(MarketAdmission {
            supplier: "fixture".into(),
            binding: source.binding,
            consent: source.consent.unwrap(),
            verification: None,
            valid_until: None,
        }),
        execution_version: Some(3),
        order_id: "tm_fixture".into(),
        buyer_scope: "a".repeat(64),
        model: "gpt-5.4".into(),
        provider_id: source.provider,
        provider_type: "codex_oauth".into(),
        app: "codex".into(),
        pool: "market-pool".into(),
        config_revision,
        grant_revision,
        expires_at_ms: now + 30000,
    };
    let mut body = json!({"input":[{"role":"user","content":"hello"}],"stream":true,"model":"gpt-5.4","store":false,"prompt_cache_key":market.buyer_scope});
    if rejected {
        body["input"].as_array_mut().unwrap().insert(
            0,
            json!({"type":"reasoning","encrypted_content":"A1","summary":[]}),
        );
    }
    let request = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .extension(market)
        .header("content-type", "application/json")
        .header("x-tokenswitch-responses-websocket", "1")
        .body(Body::from(body.to_string()))
        .unwrap();
    let request = signed_catalog_request(
        request,
        "req_post_market",
        Some(&share),
        SIGNATURE_VERSION_V2,
        now,
        "market--seller-client.router.test",
        email,
    )
    .await;
    let response = app_router(state).oneshot(request).await.unwrap();
    let status = response.status();
    let data = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    if rejected {
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            serde_json::from_slice::<Value>(&data).unwrap()["error"]["code"],
            "invalid_encrypted_content"
        );
    } else {
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&data));
    }
    check();
}

/// The Router test passes ephemeral fixture credentials over a pipe. No
/// persistent client configuration, SSH listener or external upstream.
#[tokio::test]
#[ignore = "loopback companion for the Router responses_paired_loopback test"]
async fn codex_ws_turn_loopback_peer() {
    use std::io::Write;
    assert_eq!(
        std::env::var("TOKENSWITCH_LOOPBACK_PEER").as_deref(),
        Ok("1")
    );
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap();
    let (router, installation, secret): (String, String, String) =
        serde_json::from_str(&line).unwrap();
    let (state, check) = crate::proxy::loopback_turn_fixture().await;
    let mut cfg = state.config_snapshot().await;
    cfg.router.domain = Some(router);
    cfg.router.identity = Some(RouterIdentity {
        installation_id: installation,
        public_key: "paired-test-public".into(),
        private_key: "paired-test-private".into(),
        control_secret: Some(secret),
    });
    state.replace_config(cfg).await.unwrap();
    state
        .mutate_shares_immediate(|shares| shares.shares[0].parallel_limit = Some(1))
        .await
        .unwrap();
    let app = app_router(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    println!("\nREADY {}", listener.local_addr().unwrap());
    std::io::stdout().flush().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let stop = tokio::task::spawn_blocking(|| {
        let mut msg = String::new();
        std::io::stdin().read_line(&mut msg).unwrap();
        msg
    });
    assert_eq!(stop.await.unwrap().trim(), "check");
    server.abort();
    check();
    let logs = state.usage_snapshot().await.logs;
    assert_eq!(logs.len(), 80);
    assert_eq!(
        logs.iter()
            .map(|l| l.request_id.as_str())
            .collect::<std::collections::HashSet<_>>()
            .len(),
        80
    );
    assert!(logs.iter().all(|l| l.status_code == 200));
}

#[tokio::test]
async fn codex_ws_turn_signed_control_path_verifies_target_and_body() {
    use crate::clients::router::ingress::{ResponsesSession, SIGNATURE_VERSION_V2, WS_INTERRUPT};
    use futures_util::StreamExt;
    let (state, share, check) = crate::proxy::interrupt_turn_fixture().await;
    configure_test_router(&state).await;
    state
        .mutate_shares_immediate(|s| s.shares[0].parallel_limit = Some(1))
        .await
        .unwrap();
    let app = app_router(state.clone());
    let session = ResponsesSession {
        connection: "1234567890abcdef".repeat(2),
        generation: 7,
        turn: 1,
        interrupt_request: None,
    };
    let request = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("content-type", "application/json")
        .extension(session.clone())
        .body(Body::from(
            json!({"model":"gpt-5.4","stream":true,"input":"test"}).to_string(),
        ))
        .unwrap();
    let signed = router_ingress_request_with_version_at(
        request,
        "req_control_create",
        Some(&share),
        SIGNATURE_VERSION_V2,
        chrono::Utc::now().timestamp_millis(),
    )
    .await;
    let response = app.clone().oneshot(signed).await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.headers()["x-tokenswitch-internal-responses-transport"],
        "ws_new"
    );
    let mut events = response.into_body().into_data_stream();
    let created = events.next().await.unwrap().unwrap();
    assert!(std::str::from_utf8(&created)
        .unwrap()
        .contains("resp_r6_1_1"));
    let control = |turn| {
        Request::builder()
            .method("POST")
            .uri(WS_INTERRUPT)
            .extension(ResponsesSession {
                turn,
                interrupt_request: Some("req_control_create".into()),
                ..session.clone()
            })
            .header("content-type", "application/json")
            .body(Body::from(r#"{"response_id":"resp_r6_1_1"}"#))
            .unwrap()
    };
    let mut tampered = router_ingress_request(control(1), "req_tampered", Some(&share)).await;
    *tampered.body_mut() = Body::from("{}");
    assert!(!app
        .clone()
        .oneshot(tampered)
        .await
        .unwrap()
        .status()
        .is_success());
    let stale = router_ingress_request(control(2), "req_stale", Some(&share)).await;
    assert_eq!(app.clone().oneshot(stale).await.unwrap().status(), 409);
    let valid = router_ingress_request(control(1), "req_control", Some(&share)).await;
    let (ack, terminal) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(app.oneshot(valid), events.next())
    })
    .await
    .unwrap();
    let ack = ack.unwrap();
    assert_eq!(ack.status(), 200);
    let ack: Value =
        serde_json::from_slice(&axum::body::to_bytes(ack.into_body(), 4096).await.unwrap())
            .unwrap();
    assert_eq!(ack["type"], "response.interrupt.accepted");
    assert!(std::str::from_utf8(&terminal.unwrap().unwrap())
        .unwrap()
        .contains("response.completed"));
    assert!(events.next().await.is_none());
    assert_eq!(state.usage_snapshot().await.logs.len(), 1);
    check();
}
