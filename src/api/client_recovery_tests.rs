// Included in api::grok_catalog_provider_tests to reuse the isolated API fixture.

#[tokio::test]
async fn identity_recovery_keeps_local_api_token_login_and_bootstrap_closed() {
    let state = catalog_test_state("identity-recovery-login");
    let mut config = crate::domain::settings::config::ServerConfig::from_router_setup(
        crate::domain::settings::config::SetupInput {
            password: String::new(),
            owner_email: "owner@example.com".into(),
            router_url: "http://127.0.0.1:9".into(),
            client_tunnel_subdomain: Some("original-client".into()),
            options: None,
        },
    )
    .unwrap();
    config.client.tunnel_status = Some("claim_conflict".into());
    // Clients have no local password; the local API token is the local login.
    config.set_api_token("existing-local-api-token").unwrap();
    state.replace_config(config).await.unwrap();
    let before = state.config_snapshot().await;
    let app = app_router(state.clone());
    let status = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/setup/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status: Value = serde_json::from_slice(
        &axum::body::to_bytes(status.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(status["needsSetup"], false);
    assert_eq!(status["initialized"], true);
    assert!(status["ownerEmail"].is_null());
    for path in ["/web-api/auth/methods", "/web-api/context"] {
        let response = request_json(
            &state,
            Request::builder().uri(path).body(Body::empty()).unwrap(),
            StatusCode::OK,
        )
        .await;
        assert!(!response.to_string().contains("owner@example.com"));
    }

    for path in ["/api/setup", "/api/setup/bootstrap", "/api/setup/validate"] {
        let result = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "password":"replacement-password-123", "ownerEmail":"other@example.com",
                            "routerUrl":"http://127.0.0.1:9", "clientTunnelSubdomain":"replacement"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(result.status(), StatusCode::CONFLICT, "{path}");
    }
    let login = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"method":"api_token","apiToken":"existing-local-api-token"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::OK);
    let after = state.config_snapshot().await;
    assert_eq!(before.auth.api_token_hash, after.auth.api_token_hash);
    assert_eq!(before.owner.email, after.owner.email);
    assert_eq!(
        before.client.tunnel_subdomain,
        after.client.tunnel_subdomain
    );
    assert_eq!(before.initialized_at_ms, after.initialized_at_ms);
}

#[test]
fn identity_recovery_error_is_visible_without_a_tunnel_url() {
    let status =
        web_client_tunnel_share_status(Some(crate::clients::router::tunnel::TunnelRuntimeStatus {
            status: "blocked".into(),
            blocked_reason_code: Some("client_tunnel_subdomain_conflict".into()),
            last_error: Some("reserved Client domain belongs to the original identity".into()),
            ..Default::default()
        }));
    assert_eq!(status["info"], Value::Null);
    assert_eq!(status["recoveryRequired"], true);
    assert_eq!(
        status["blockedReasonCode"],
        "client_tunnel_subdomain_conflict"
    );
    assert!(status["lastError"]
        .as_str()
        .unwrap()
        .contains("original identity"));
}

#[tokio::test]
async fn identity_recovery_diagnostics_distinguish_registration_and_claim() {
    let state = catalog_test_state("identity-recovery-diagnostics");
    let mut config = crate::domain::settings::config::ServerConfig::from_router_setup(
        crate::domain::settings::config::SetupInput {
            password: String::new(),
            owner_email: "owner@example.com".into(),
            router_url: "http://127.0.0.1:9".into(),
            client_tunnel_subdomain: Some("original-client".into()),
            options: None,
        },
    )
    .unwrap();
    config.router.identity = Some(RouterIdentity {
        installation_id: TEST_INSTALLATION_ID.into(),
        public_key: "public-key".into(),
        private_key: "private-key".into(),
        control_secret: Some(TEST_CONTROL_SECRET.into()),
    });
    config.client.tunnel_status = Some("claim_conflict".into());
    state.replace_config(config).await.unwrap();
    state
        .push_session(crate::state::Session {
            token: "recovery-admin".into(),
        })
        .await;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        "Bearer recovery-admin".parse().unwrap(),
    );
    let diagnostic = router_status(State(state.clone()), headers.clone())
        .await
        .unwrap()
        .0;
    assert!(diagnostic.connectivity.initialized);
    assert!(diagnostic.connectivity.registered);
    assert!(!diagnostic.connectivity.client_tunnel_online);
    assert!(diagnostic.connectivity.recovery_required);
    assert_eq!(diagnostic.connectivity.phase, "claim_conflict");
    let mut config = state.config_snapshot().await;
    config.client.tunnel_status = Some("pending".into());
    config.router.last_register_error =
        Some("client_identity_recovery_required: mismatched ID".into());
    state.replace_config(config).await.unwrap();
    // An accounting fault is shown, but the Client keeps serving.
    state.mark_quota_usage_degraded();
    assert_eq!(
        readiness(State(state.clone())).await.status(),
        StatusCode::OK
    );
    let diagnostic = router_status(State(state.clone()), headers)
        .await
        .unwrap()
        .0;
    assert_eq!(diagnostic.connectivity.phase, "identity_recovery_required");
    assert!(diagnostic.connectivity.local_ready);
}

#[tokio::test]
async fn public_connection_stop_requires_direct_access_and_no_rentals() {
    let state = catalog_test_state("public-connection");
    configure_test_router(&state).await;
    let mut config = state.config_snapshot().await;
    let owner = "owner@example.com";
    config.owner.email = Some(owner.into());
    config.router.url = Some("http://127.0.0.1:9".into());
    config.router.api_base = None;
    config.client.tunnel_subdomain = Some("seller-client".into());
    state.replace_config(config).await.unwrap();
    let app = app_router(state.clone());
    for (path, body) in [
        ("/web-api/invoke/stop_client_tunnel", "{}"),
        (
            "/web-api/invoke/update_client_tunnel",
            r#"{"params":{"status":" stopped "}}"#,
        ),
        ("/api/router/client-tunnel", r#"{"tunnelStatus":"stopped"}"#),
        ("/api/router/client-tunnel/stop", "{}"),
    ] {
        let (status, response) =
            signed_backup_request(&app, "POST", path, body, owner, "seller-client").await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}");
        assert_eq!(
            serde_json::from_slice::<Value>(&response).unwrap()["code"],
            "client_tunnel_stop_needs_local"
        );
        assert!(!state.config_snapshot().await.client_tunnel_stopped());
    }

    let session = issue_login_response(&state).await;
    let local = |path: &str| {
        Request::builder()
            .method("POST")
            .uri(path)
            .header("authorization", format!("Bearer {}", session.token))
            .header("x-tokenswitch-client-tunnel-host", "forged.router.test")
            .header("x-forwarded-host", "forged.router.test")
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap()
    };
    configure_test_share(&state, "rented", AppKind::Codex).await;
    let settlement = |pending: bool| {
        state.mutate_shares_immediate(move |store| {
            store.shares[0].pending_market_termination_acks = pending
                .then(|| ("op".into(), "entitlement".into()))
                .into_iter()
                .collect();
        })
    };
    settlement(true).await.unwrap();
    let stop = "/web-api/invoke/stop_client_tunnel";
    assert_eq!(
        request_json(&state, local(stop), StatusCode::CONFLICT).await["code"],
        "client_rental_active"
    );
    settlement(false).await.unwrap();
    request_json(&state, local(stop), StatusCode::OK).await;
    assert!(state.config_snapshot().await.client_tunnel_stopped());
    request_json(
        &state,
        local("/web-api/invoke/reconnect_client_tunnel"),
        StatusCode::CONFLICT,
    )
    .await;
    let health = web_share_health_status(&state).await;
    assert_eq!(health["issueCount"], 1);
    assert_eq!(health["shareIssueCount"], 0);
    assert_eq!(health["clientTunnel"]["connectivityStatus"], "stopped");
}

#[tokio::test]
async fn only_direct_anonymous_context_gets_the_public_address_and_coarse_status() {
    let state = catalog_test_state("direct-address");
    configure_test_router(&state).await;
    let mut config = state.config_snapshot().await;
    config.owner.email = Some("owner@example.com".into());
    config.router.url = Some("http://127.0.0.1:9".into());
    config.client.tunnel_subdomain = Some("my-client".into());
    state.replace_config(config.clone()).await.unwrap();
    let request = || {
        Request::builder()
            .uri("/web-api/context")
            .body(Body::empty())
            .unwrap()
    };
    let address = "https://my-client.router.test";
    for status in ["connecting", "failed", "connected", "stopped"] {
        match status {
            "failed" => {
                config.router.last_register_error = Some("private failure details".into());
                state.replace_config(config.clone()).await.unwrap();
            }
            "connected" => {
                let spec = crate::state::client_tunnel_spec_id(
                    &state,
                    &crate::clients::router::tunnel::local_forward_addr(state.bind_addr),
                )
                .await;
                state.tunnels.mock_active_client_tunnel(spec).await;
            }
            "stopped" => {
                state.set_client_tunnel_stopped(true).await.unwrap();
                crate::state::stop_client_tunnel(&state).await;
            }
            _ => {}
        }
        let local = request_json(&state, request(), StatusCode::OK).await;
        assert_eq!(
            local["auth"]["publicConnection"],
            json!({"url":address, "status":status})
        );
        assert!(!local.to_string().contains("private failure details"));
    }
    let signed = signed_catalog_request(
        request(),
        "anonymous-context",
        None,
        crate::clients::router::ingress::SIGNATURE_VERSION_V2,
        chrono::Utc::now().timestamp_millis(),
        "my-client.router.test",
        "",
    )
    .await;
    let remote = request_json(&state, signed, StatusCode::OK).await;
    assert_eq!(remote["status"], "auth-required");
    assert!(remote["auth"].get("publicConnection").is_none());
    assert!(!remote.to_string().contains(address));
    assert!(!remote.to_string().contains("owner@example.com"));
    assert!(remote["auth"].get("maskedOwnerEmail").is_none());
    configure_test_share(&state, "shared-client", AppKind::Codex).await;
    let shared = signed_catalog_request(
        request(),
        "shared-context",
        Some("shared-client"),
        crate::clients::router::ingress::SIGNATURE_VERSION_V2,
        chrono::Utc::now().timestamp_millis(),
        "shared-client.router.test",
        "",
    )
    .await;
    let shared = request_json(&state, shared, StatusCode::OK).await;
    assert!(!shared.to_string().contains("owner@example.com"));
    assert!(shared["auth"].get("maskedOwnerEmail").is_none());
}

#[tokio::test]
async fn local_sign_in_and_settings_use_the_same_published_client_url() {
    use crate::clients::router::tunnel::{local_forward_addr, tunnels_path};

    let state = catalog_test_state("published-client-url");
    configure_test_router(&state).await;
    let mut config = state.config_snapshot().await;
    config.owner.email = Some("owner@example.com".into());
    config.router.url = Some("http://127.0.0.1:9".into());
    config.client.tunnel_subdomain = Some("my-client".into());
    state.replace_config(config).await.unwrap();
    let spec =
        crate::state::client_tunnel_spec_id(&state, &local_forward_addr(state.bind_addr)).await;
    let spec = spec.as_str();
    let published = "https://my-client.public.test:8443";
    let expected = "https://my-client.router.test";
    for (phase, spec_id, recorded, url, status) in [
        ("connecting", spec, published, published, "connecting"),
        ("retrying", spec, published, published, "failed"),
        ("stopped", spec, published, published, "stopped"),
        (
            "retrying",
            "previous-installation",
            published,
            expected,
            "failed",
        ),
        ("retrying", spec, "", expected, "failed"),
        (
            "retrying",
            spec,
            "https://my-client.public.test/?private",
            expected,
            "failed",
        ),
    ] {
        crate::infra::storage::write_json_pretty(
            &tunnels_path(&state.config_dir),
            &json!({"statuses":{"client-web":{
                "key":"client-web", "kind":"client-web", "status":phase, "specId":spec_id,
                "tunnelUrl":recorded, "leaseId":"private-lease", "updatedAtMs":1
            }}}),
        )
        .unwrap();
        state.tunnels.reload_statuses().await.unwrap();
        let settings = web_client_tunnel_state(&state).await;
        let local = request_json(
            &state,
            Request::builder()
                .uri("/web-api/context")
                .body(Body::empty())
                .unwrap(),
            StatusCode::OK,
        )
        .await;
        assert_eq!(settings["config"]["expectedUrl"], expected);
        assert_eq!(settings["config"]["tunnelUrl"], url);
        assert_eq!(
            local["auth"]["publicConnection"],
            json!({"url":url, "status":status})
        );
    }
}

#[tokio::test]
async fn only_direct_pending_context_has_a_masked_owner_and_sessions_keep_the_full_email() {
    for verified in [false, true] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = axum::Router::new().route("/v1/installations/owner-email", axum::routing::get(move || async move {
            Json(json!({"ok":true,"ownerVerified":verified,"ownerEmail":verified.then_some("seller@example.test")}))
        }));
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let state = catalog_test_state("masked-owner");
        let mut config = crate::domain::settings::config::ServerConfig::from_router_setup(
            crate::domain::settings::config::SetupInput {
                password: String::new(),
                owner_email: "seller@example.test".into(),
                router_url: format!("http://{addr}"),
                client_tunnel_subdomain: Some("my-client".into()),
                options: None,
            },
        )
        .unwrap();
        let mut identity = crate::clients::router::client::generate_identity_without_installation();
        identity.installation_id = TEST_INSTALLATION_ID.into();
        identity.control_secret = Some(TEST_CONTROL_SECRET.into());
        config.router.domain = Some(TEST_ROUTER_DOMAIN.into());
        config.router.identity = Some(identity);
        state.replace_config(config).await.unwrap();
        let session = issue_login_response(&state).await;
        for path in [
            "/web-api/context",
            "/web-api/auth/methods",
            "/api/setup/status",
        ] {
            let request = || Request::builder().uri(path).body(Body::empty()).unwrap();
            let local = request_json(&state, request(), StatusCode::OK).await;
            assert!(!local.to_string().contains("seller@example.test"));
            assert_eq!(
                local["auth"]["maskedOwnerEmail"].as_str(),
                (!verified && path == "/web-api/context").then_some("se•••@example.test")
            );
            let admin = request_json(
                &state,
                Request::builder()
                    .uri(path)
                    .header(header::AUTHORIZATION, format!("Bearer {}", session.token))
                    .body(Body::empty())
                    .unwrap(),
                StatusCode::OK,
            )
            .await;
            let auth = if path == "/web-api/context" {
                &admin["auth"]
            } else {
                &admin
            };
            assert_eq!(auth["ownerEmail"], "seller@example.test");
            assert!(auth.get("maskedOwnerEmail").is_none());
        }
        task.abort();
    }
}
