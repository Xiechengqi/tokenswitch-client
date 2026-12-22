// Included in grok_catalog_provider_tests to reuse signed-ingress fixtures.
#[tokio::test]
async fn buddy_catalog_and_billing_recover_only_unclassified_http_401() {
    use crate::domain::codebuddy::{
        CODEBUDDY_ACCOUNTS_PATH, CODEBUDDY_CONFIG_PATH, CODEBUDDY_REFRESH_PATH,
        CODEBUDDY_RESOURCE_SUMMARY_PATH,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    for (product, site, domain) in [
        (ProviderType::CodeBuddyOAuth, "intl", "www.codebuddy.ai"),
        (ProviderType::WorkBuddyOAuth, "cn", "www.workbuddy.cn"),
    ] {
        for quota in [false, true] {
            for (status, code, revoked) in [
                (200, 12005, false),
                (200, 11212, false),
                (200, 11216, false),
                (401, 12005, false),
                (401, 11212, false),
                (401, 11216, false),
                (401, 14003, false),
                (403, 0, false),
                (408, 0, false),
                (503, 0, false),
                (503, 11212, false),
                (401, 0, false),
                (401, 0, true),
            ] {
                let recover = status == 401 && code == 0;
                let refreshes = Arc::new(AtomicUsize::new(0));
                let reads = Arc::new(AtomicUsize::new(0));
                let upstream_refreshes = refreshes.clone();
                let upstream_reads = reads.clone();
                let upstream = Router::new().fallback(move |uri: axum::http::Uri| {
                    let refreshes = upstream_refreshes.clone();
                    let reads = upstream_reads.clone();
                    async move {
                        let error = (
                            StatusCode::from_u16(status).unwrap(),
                            Json(json!({
                                "code":0,"data":{"code":0},"error":{"code":code}
                            })),
                        );
                        let body = match uri.path() {
                            CODEBUDDY_REFRESH_PATH => {
                                refreshes.fetch_add(1, Ordering::SeqCst);
                                if revoked {
                                    json!({"code":12153,"msg":"invalid_grant"})
                                } else {
                                    json!({"accessToken":"rotated","refreshToken":"rotated-refresh",
                                        "expiresIn":3600,"domain":domain})
                                }
                            }
                            CODEBUDDY_ACCOUNTS_PATH => {
                                json!({"code":0,"data":{"uid":"fixture-uid"}})
                            }
                            CODEBUDDY_CONFIG_PATH => {
                                // A successful token rotation fetches config once to validate its owner.
                                if !quota {
                                    let read_number = reads.fetch_add(1, Ordering::SeqCst) + 1;
                                    if read_number != 2 || !recover || revoked {
                                        return error;
                                    }
                                }
                                json!({"code":0,"data":{"enterpriseId":"","models":[]}})
                            }
                            CODEBUDDY_RESOURCE_SUMMARY_PATH => {
                                reads.fetch_add(1, Ordering::SeqCst);
                                // A sibling package explicitly reporting expired trial wins over a bare 401.
                                if site == "cn" && status == 200 && code == 11216 {
                                    return (StatusCode::UNAUTHORIZED, Json(json!({})));
                                }
                                return error;
                            }
                            _ => return error,
                        };
                        (StatusCode::OK, Json(body))
                    }
                });
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let origin = format!("http://{}", listener.local_addr().unwrap());
                let server =
                    tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
                let state = catalog_test_state("buddy-control-recovery");
                // Native refresh backoff is keyed by product, account and refresh token.
                let refresh_token = format!("fixture-{site}-{quota}-{status}-{code}-{revoked}");
                let account = serde_json::from_value(json!({
                    "id": "bound", "providerType": product,
                    "accessToken": "initial", "refreshToken": refresh_token, "expiresAt": i64::MAX/2,
                    "profile": {"site":site, "domain":domain, "uid":"fixture-uid"},
                    "raw": {
                        "observedAtMs": chrono::Utc::now().timestamp_millis(),
                        "testCodeBuddyBaseUrl": origin, "testCodeBuddyBillingBaseUrl": origin
                    }
                })).unwrap();
                state
                    .mutate_accounts_immediate(|accounts| accounts.upsert(account))
                    .await
                    .unwrap();
                if quota {
                    assert!(state
                        .refresh_bound_account_quota_for_generation(product, "bound", 1, true)
                        .await
                        .is_err());
                } else {
                    let router = Router::new()
                        .route(
                            "/web-api/invoke/:command",
                            axum::routing::post(web_invoke_compat),
                        )
                        .with_state(state.clone());
                    let body = json!({"providerType":product,"accountId":"bound","authIdentityGeneration":1});
                    let request = Request::builder()
                        .method("POST")
                        .uri("/web-api/invoke/fetch_buddy_account_models")
                        .header("content-type", "application/json")
                        .header("x-tokenswitch-web-user-email", "owner@example.com")
                        .body(Body::from(body.to_string()))
                        .unwrap();
                    let response = router.oneshot(request).await.unwrap();
                    let expected = match code {
                        12005 | 11212 | 11216 => StatusCode::FORBIDDEN,
                        14003 => StatusCode::TOO_MANY_REQUESTS,
                        _ if status == 403 => StatusCode::FORBIDDEN,
                        _ if status == 401 => StatusCode::UNPROCESSABLE_ENTITY,
                        _ => StatusCode::BAD_GATEWAY,
                    };
                    assert_eq!(
                        response.status(),
                        expected,
                        "{product:?} {status} {code} {revoked}"
                    );
                }
                let case = (product, site, quota, status, code, revoked);
                assert_eq!(
                    refreshes.load(Ordering::SeqCst),
                    usize::from(recover),
                    "{case:?}"
                );
                let expected_reads = if recover && !revoked {
                    if quota {
                        2
                    } else {
                        3
                    }
                } else {
                    1
                };
                assert_eq!(reads.load(Ordering::SeqCst), expected_reads, "{case:?}");
                assert_eq!(
                    state.accounts_snapshot().await.accounts[0].needs_relogin,
                    revoked,
                    "{case:?}"
                );
                server.abort();
                let _ = std::fs::remove_dir_all(&state.config_dir);
            }
        }
    }
}

#[tokio::test]
async fn buddy_interrupted_catalog_read_preserves_the_bound_login() {
    use crate::domain::codebuddy::{CODEBUDDY_CONFIG_PATH, CODEBUDDY_REFRESH_PATH};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::Notify;

    let started = Arc::new(Notify::new());
    let refreshes = Arc::new(AtomicUsize::new(0));
    let config_started = started.clone();
    let refresh_count = refreshes.clone();
    let upstream = Router::new()
        .route(
            CODEBUDDY_CONFIG_PATH,
            get(move || {
                config_started.notify_one();
                std::future::pending::<StatusCode>()
            }),
        )
        .route(
            CODEBUDDY_REFRESH_PATH,
            axum::routing::post(move || {
                refresh_count.fetch_add(1, Ordering::SeqCst);
                async { StatusCode::INTERNAL_SERVER_ERROR }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let state = catalog_test_state("buddy-interrupted-catalog");
    let input = serde_json::from_value(json!({
        "id":"bound", "providerType":"workbuddy_oauth", "accessToken":"initial",
        "refreshToken":"initial-refresh", "expiresAt":i64::MAX/2,
        "profile":{"site":"cn","domain":"www.workbuddy.cn","uid":"fixture-uid"},
        "raw":{"observedAtMs":chrono::Utc::now().timestamp_millis(),"testCodeBuddyBaseUrl":origin}
    }))
    .unwrap();
    let account = state
        .mutate_accounts_immediate(|accounts| accounts.upsert(input))
        .await
        .unwrap();
    for cancel in [true, false] {
        let context = state.clone();
        let timeout = if cancel {
            Duration::from_secs(10)
        } else {
            Duration::from_millis(250)
        };
        let read = tokio::spawn(async move {
            context
                .prepare_buddy_account_catalog(
                    ProviderType::WorkBuddyOAuth,
                    "bound",
                    1,
                    timeout,
                    true,
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(3), started.notified())
            .await
            .unwrap();
        if cancel {
            read.abort();
            assert!(read.await.unwrap_err().is_cancelled());
        } else {
            let error = read.await.unwrap().unwrap_err();
            assert!(!error.can_refresh_credentials());
        }
        let saved = &state.accounts_snapshot().await.accounts[0];
        assert_eq!(saved.needs_relogin, account.needs_relogin);
        assert_eq!(
            saved.token_refresh_generation,
            account.token_refresh_generation
        );
        assert_eq!(
            saved.auth_identity_generation,
            account.auth_identity_generation
        );
        assert_eq!(refreshes.load(Ordering::SeqCst), 0);
    }
    server.abort();
    let _ = std::fs::remove_dir_all(&state.config_dir);
}

#[tokio::test]
async fn buddy_account_catalog_invoke_requires_auth_and_supports_unsaved_forms_without_secrets() {
    use crate::domain::codebuddy::CodeBuddySite;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let upstream = Router::new().route("/v3/config", get(|| async {
        Json(json!({"models":[{"id":"hy3","name":"HY3","supportsImages":true,"supportsToolCall":true,"prompt":"private-prompt"},
            {"id":"fast-model","name":"Fast","supportsToolCall":true,"Uin":"private-identity"}]}))
    }));
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    for product in [ProviderType::CodeBuddyOAuth, ProviderType::WorkBuddyOAuth] {
        for site in [CodeBuddySite::Cn, CodeBuddySite::Intl] {
            let state = catalog_test_state("buddy-account-preview");
            state.mutate_accounts_immediate(|accounts| accounts.upsert(serde_json::from_value(json!({
                "id":"preview-account","providerType":product,"accessToken":"private-access","expiresAt":i64::MAX/2,
                "profile":{"site":site,"domain":site.profile().domain,"uid":"private-uid"},
                "raw":{"testCodeBuddyBaseUrl":origin}
            })).unwrap())).await.unwrap();
            let accounts_before = serde_json::to_value(state.accounts_snapshot().await).unwrap();
            let router = Router::new()
                .route(
                    "/web-api/invoke/:command",
                    axum::routing::post(web_invoke_compat),
                )
                .with_state(state.clone());
            let valid = json!({"providerType":product,"accountId":"preview-account","authIdentityGeneration":1});
            let mut cases = vec![
                (valid.clone(), false, StatusCode::UNAUTHORIZED),
                (valid.clone(), true, StatusCode::OK),
            ];
            for (key, value) in [
                ("authIdentityGeneration", json!(2)),
                ("accountId", json!("missing")),
                ("baseUrl", json!("https://arbitrary.invalid")),
                ("providerType", json!("grok_oauth")),
            ] {
                let mut invalid = valid.clone();
                invalid[key] = value;
                cases.push((
                    invalid,
                    true,
                    if key == "authIdentityGeneration" {
                        StatusCode::CONFLICT
                    } else if key == "accountId" {
                        StatusCode::NOT_FOUND
                    } else {
                        StatusCode::BAD_REQUEST
                    },
                ));
            }
            for (payload, authenticated, expected_status) in cases {
                let mut builder = Request::builder()
                    .method("POST")
                    .uri("/web-api/invoke/fetch_buddy_account_models")
                    .header("content-type", "application/json");
                if authenticated {
                    builder = builder.header("x-tokenswitch-web-user-email", "owner@example.com");
                }
                let response = router
                    .clone()
                    .oneshot(builder.body(Body::from(payload.to_string())).unwrap())
                    .await
                    .unwrap();
                let status = response.status();
                let body: Value = serde_json::from_slice(
                    &axum::body::to_bytes(response.into_body(), 65536)
                        .await
                        .unwrap(),
                )
                .unwrap();
                assert_eq!(status, expected_status, "{product:?}/{site:?}: {body}");
                for secret in [
                    "private-access",
                    "private-uid",
                    "private-prompt",
                    "private-identity",
                    "testCodeBuddyBaseUrl",
                ] {
                    assert!(!body.to_string().contains(secret), "leaked {secret}");
                }
                if status == StatusCode::OK {
                    assert_eq!(body["providerType"], json!(product));
                    assert_eq!(
                        body["models"][0]["id"],
                        if site == CodeBuddySite::Cn {
                            "hy3"
                        } else {
                            "fast-model"
                        }
                    );
                    assert_eq!(body["models"][0]["raw"]["capabilities"]["tools"], true);
                    assert_eq!(
                        body["models"][0]["raw"]["capabilities"]["selectable"],
                        false
                    );
                    assert_eq!(
                        body["models"][0]["raw"]["capabilities"]["unavailableReason"],
                        "unknown_reasoning_capability"
                    );
                    assert_eq!(
                        body["models"][0]["raw"]["capabilities"]["images"],
                        site == CodeBuddySite::Cn
                    );
                }
            }
            assert!(state.providers.read().await.providers.is_empty());
            assert_eq!(
                serde_json::to_value(state.accounts_snapshot().await).unwrap(),
                accounts_before
            );
        }
    }
    server.abort();
}

#[tokio::test]
async fn buddy_management_does_not_expire_admin_sessions_on_rejected_credentials() {
    use crate::domain::accounts::oauth::OAuthErrorKind;
    for product in [ProviderType::WorkBuddyOAuth, ProviderType::CodeBuddyOAuth] {
        let state = catalog_test_state("buddy-admin-session");
        state.mutate_accounts_immediate(|s| {
            s.upsert(serde_json::from_value(json!({
                "id":"bound","providerType":product,"accessToken":"fixture-secret",
                "refreshToken":"fixture-rotating", "profile":{"site":"cn","uid":"uid","domain":"www.codebuddy.cn"}
            })).unwrap());
            s.mark_native_refresh_failure_with_relogin_hint("bound", "initial rejection".into(), OAuthErrorKind::InvalidGrant, true);
            s.mark_refresh_failure("bound", "later backoff".into());
        }).await.unwrap();
        let router = Router::new()
            .route(
                "/web-api/invoke/:command",
                axum::routing::post(web_invoke_compat),
            )
            .with_state(state.clone());
        let invoke = |command: &str, admin: bool| {
            let mut request = Request::builder()
                .method("POST")
                .uri(format!("/web-api/invoke/{command}"))
                .header("content-type", "application/json");
            if admin {
                request = request.header("x-tokenswitch-web-user-email", "owner@example.com");
            }
            let body = match command {
                "fetch_buddy_account_models" | "refresh_oauth_quota" => {
                    json!({"providerType":product,"accountId":"bound","authIdentityGeneration":1})
                }
                "auth_poll_for_account" => json!({"providerType":product,"deviceCode":"expired"}),
                _ => json!({"providerType":product}),
            };
            router
                .clone()
                .oneshot(request.body(Body::from(body.to_string())).unwrap())
        };
        for (command, admin, status, code) in [
            (
                "fetch_buddy_account_models",
                false,
                401,
                "tokenswitch_auth_error",
            ),
            (
                "fetch_buddy_account_models",
                true,
                422,
                "provider_reauthorization_required",
            ),
            (
                "fetch_buddy_account_models",
                true,
                422,
                "provider_reauthorization_required",
            ),
            (
                "auth_poll_for_account",
                true,
                422,
                "provider_oauth_flow_expired",
            ),
            (
                "refresh_oauth_quota",
                true,
                422,
                "provider_reauthorization_required",
            ),
            ("auth_get_status", true, 200, ""),
            ("auth_list_accounts", true, 200, ""),
        ] {
            let response = invoke(command, admin).await.unwrap();
            assert_eq!(response.status().as_u16(), status, "{command}");
            let body: Value = serde_json::from_slice(
                &axum::body::to_bytes(response.into_body(), 65536)
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert!(!body.to_string().contains("fixture-"));
            if status != 200 {
                assert_eq!(body["code"], code, "{command}: {body}");
            } else {
                let account = if command == "auth_get_status" {
                    assert_eq!(body["authenticated"], false);
                    &body["accounts"][0]
                } else {
                    &body[0]
                };
                assert_eq!(account["requiresReauthorization"], true);
                assert_eq!(account["reauthorizationReason"], "invalid_grant");
                assert!(account["reauthorizationSinceMs"].is_number());
            }
        }
        assert!(state
            .refresh_managed_account_now_for_generation(product, "bound", 1)
            .await
            .is_err());
        assert_eq!(
            state.accounts_snapshot().await.accounts[0]
                .last_refresh_error
                .as_deref(),
            Some("initial rejection")
        );
        let _ = std::fs::remove_dir_all(&state.config_dir);
    }
}

async fn install_buddy_catalog_fixture(
    state: &ServerState,
    product: ProviderType,
    app: AppKind,
    site: crate::domain::codebuddy::CodeBuddySite,
    origin: &str,
) {
    let policy = crate::domain::codebuddy::buddy_product_policy(product, site).unwrap();
    state
        .mutate_accounts_immediate(|accounts| {
            accounts.upsert(
                serde_json::from_value(json!({
                    "id": "buddy-account", "providerType": product.as_str(),
                    "accessToken": "fixture-access", "refreshToken": "fixture-refresh",
                    "expiresAt": i64::MAX / 2,
                    "profile": {"site": site.as_str(), "domain": site.profile().domain,
                        "uid": "fixture-uid", "productPlatform": policy.auth_platform},
                    "raw": {"observedAtMs": chrono::Utc::now().timestamp_millis(),
                        "testCodeBuddyBaseUrl": origin}
                }))
                .unwrap(),
            );
        })
        .await
        .unwrap();
    state.mutate_providers_immediate(move |providers| {
        providers.upsert_with_resource(app, Provider {
            id: "buddy-provider".to_string(), name: "Buddy fixture".to_string(),
            settings_config: json!({"modelMapping":{"mode":"passthrough"},"models":["configured-decoy"]}),
            category: None,
            meta: Some(ProviderMeta {
                provider_type: Some(product.as_str().to_string()),
                auth_binding: Some(AuthBinding {
                    source: Some("account_store".to_string()),
                    auth_provider: Some(product.as_str().to_string()),
                    account_id: Some("buddy-account".to_string()),
                    auth_identity_generation: Some(1),
                }), ..Default::default()
            }), extra: Default::default(),
        }, crate::domain::providers::store::ProviderResourceMetadata {
            profile_id: Some(ProfileId::parse(format!("{}.{}", app.as_str(), product.as_str())).unwrap()),
            profile_schema_revision: Some(1),
            ..Default::default()
        })
    }).await.unwrap();
    configure_test_share_binding(
        state,
        "buddy-share",
        app,
        "buddy-provider".to_string(),
        product,
    )
    .await;
}

#[tokio::test]
async fn codebuddy_workbuddy_signed_models_use_live_catalog_and_real_gemini_limits() {
    use crate::domain::codebuddy::CodeBuddySite;
    for product in [ProviderType::CodeBuddyOAuth, ProviderType::WorkBuddyOAuth] {
        for site in [CodeBuddySite::Intl, CodeBuddySite::Cn] {
            for app_kind in [AppKind::Claude, AppKind::Codex, AppKind::Gemini] {
                for empty in [false, true] {
                    let model = if site == CodeBuddySite::Intl {
                        "default-model"
                    } else {
                        "default"
                    };
                    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let origin = format!("http://{}", listener.local_addr().unwrap());
                    let upstream = Router::new().route("/v3/config", get(move || async move {
                        Json(json!({"code":0,"data":{"models": if empty { vec![] } else { vec![json!({
                            "id":model,"supportsToolCall":true,"supportsReasoning":true,"supportsImages":app_kind != AppKind::Codex,
                            "reasoning":{"supportedEfforts":["low","high"],"defaultEffort":"high"},
                            "contextWindow":{"defaultLength":64000,"supportedLengths":[64000,128000]},
                            "maxInputTokens":128000,"maxOutputTokens":8192
                        })] }}}))
                    }));
                    let server = tokio::spawn(async move {
                        axum::serve(listener, upstream).await.unwrap();
                    });
                    let state = catalog_test_state("buddy-public-models");
                    configure_test_router(&state).await;
                    install_buddy_catalog_fixture(&state, product, app_kind, site, &origin).await;
                    let router = app_router(state);
                    let path = format!("/v1/models?app={}", app_kind.as_str());
                    let response = router
                        .clone()
                        .oneshot(
                            router_ingress_request(
                                Request::builder().uri(path).body(Body::empty()).unwrap(),
                                "buddy-models",
                                Some("buddy-share"),
                            )
                            .await,
                        )
                        .await
                        .unwrap();
                    if app_kind == AppKind::Gemini {
                        assert!(response.status().is_client_error());
                        let response = router
                            .oneshot(
                                router_ingress_request(
                                    Request::builder()
                                        .uri("/v1beta/models")
                                        .body(Body::empty())
                                        .unwrap(),
                                    "buddy-gemini-models",
                                    Some("buddy-share"),
                                )
                                .await,
                            )
                            .await
                            .unwrap();
                        assert!(response.status().is_client_error());
                        server.abort();
                        continue;
                    }
                    assert_eq!(
                        response.status(),
                        StatusCode::OK,
                        "{product:?}/{site:?}/{app_kind:?}/{empty}"
                    );
                    let body: Value = serde_json::from_slice(
                        &axum::body::to_bytes(response.into_body(), 65536)
                            .await
                            .unwrap(),
                    )
                    .unwrap();
                    assert_eq!(
                        body["source"],
                        if product == ProviderType::WorkBuddyOAuth {
                            "workbuddy_live_model_catalog"
                        } else {
                            "codebuddy_live_model_catalog"
                        }
                    );
                    assert_eq!(body["stale"], false);
                    assert_eq!(body["data"].as_array().unwrap().len(), usize::from(!empty));
                    assert!(!body.to_string().contains("configured-decoy"));
                    if !empty {
                        assert_eq!(body["data"][0]["reasoningEfforts"], json!(["high"]));
                        assert_eq!(body["data"][0]["upstreamDefaultReasoningEffort"], "high");
                        assert_eq!(body["data"][0]["contextWindow"], 64000);
                        assert_eq!(body["data"][0]["maxOutputTokens"], 8192);
                        assert_eq!(
                            body["data"][0]["inputModalities"],
                            if app_kind == AppKind::Codex {
                                json!(["text"])
                            } else {
                                json!(["text", "image"])
                            }
                        );
                    }
                    server.abort();
                }
            }
        }
    }
}

#[tokio::test]
async fn buddy_saved_management_and_signed_catalogs_have_distinct_auth_contracts() {
    use crate::domain::codebuddy::CodeBuddySite;
    for (business_code, expected, expected_code) in [
        (12005, StatusCode::FORBIDDEN, "provider_access_denied"),
        (
            14003,
            StatusCode::TOO_MANY_REQUESTS,
            "provider_rate_limited",
        ),
        (
            12153,
            StatusCode::UNPROCESSABLE_ENTITY,
            "provider_reauthorization_required",
        ),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let upstream = Router::new().route(
            "/v3/config",
            get(move || async move {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"code":business_code})),
                )
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let state = catalog_test_state("buddy-catalog-audience");
        configure_test_router(&state).await;
        install_buddy_catalog_fixture(
            &state,
            ProviderType::WorkBuddyOAuth,
            AppKind::Codex,
            CodeBuddySite::Cn,
            &origin,
        )
        .await;
        let plan = state
            .provider_runtime_plan(AppKind::Codex, "buddy-provider")
            .await
            .unwrap();
        let router = app_router(state.clone());
        let saved = json!({"app":"codex","providerId":"buddy-provider","providerRevision":plan.provider_revision,
            "runtimeFingerprint":plan.runtime_fingerprint});
        let admin = Router::new()
            .route(
                "/web-api/invoke/:command",
                axum::routing::post(web_invoke_compat),
            )
            .with_state(state.clone());
        let response = admin
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/web-api/invoke/fetch_saved_provider_models")
                    .header("content-type", "application/json")
                    .header("x-tokenswitch-web-user-email", "owner@example.com")
                    .body(Body::from(saved.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "business code {business_code}");
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["code"], expected_code);
        let signed = router
            .oneshot(
                router_ingress_request(
                    Request::builder()
                        .uri("/v1/models?app=codex")
                        .body(Body::empty())
                        .unwrap(),
                    "buddy-catalog-signed",
                    Some("buddy-share"),
                )
                .await,
            )
            .await
            .unwrap();
        assert_eq!(signed.status(), StatusCode::UNAUTHORIZED);
        server.abort();
    }
}

#[tokio::test]
async fn codebuddy_workbuddy_signed_models_fail_closed_on_protocol_errors() {
    use crate::domain::codebuddy::CodeBuddySite;
    for product in [ProviderType::CodeBuddyOAuth, ProviderType::WorkBuddyOAuth] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let upstream = Router::new().route(
            "/v3/config",
            get(|| async { Json(json!({"code":0,"data":{}})) }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });
        let state = catalog_test_state("buddy-public-models-invalid");
        configure_test_router(&state).await;
        install_buddy_catalog_fixture(
            &state,
            product,
            AppKind::Codex,
            CodeBuddySite::Intl,
            &origin,
        )
        .await;
        let response = app_router(state)
            .oneshot(
                router_ingress_request(
                    Request::builder()
                        .uri("/v1/models?app=codex")
                        .body(Body::empty())
                        .unwrap(),
                    "buddy-models-invalid",
                    Some("buddy-share"),
                )
                .await,
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&body).contains("configured-decoy"));
        server.abort();
    }
}

#[tokio::test]
async fn buddy_signed_manual_recheck_uses_bound_cli_only_and_rejects_old_scope() {
    use crate::domain::codebuddy::CodeBuddySite;
    use base64::engine::general_purpose::STANDARD;
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn get_signed(state: &ServerState, path: &str) -> Response {
        let nonce = unique_test_ingress_request_id("buddy-refresh");
        let stamp = chrono::Utc::now().timestamp_millis();
        let signature =
            control_signature_for_method("GET", path, TEST_CONTROL_SECRET, &[], stamp, &nonce)
                .unwrap();
        let request = Request::builder()
            .uri(path)
            .header("x-ctl-installation-id", TEST_INSTALLATION_ID)
            .header("x-ctl-timestamp-ms", stamp.to_string())
            .header("x-ctl-nonce", &nonce)
            .header("x-ctl-signature", STANDARD.encode(signature))
            .body(Body::empty())
            .unwrap();
        app_router(state.clone())
            .oneshot(router_ingress_request(request, &nonce, Some("buddy-share")).await)
            .await
            .unwrap()
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let upstream = Router::new().route(
        "/v3/config",
        get(move |headers: HeaderMap| {
            let is_compare = headers.contains_key("x-client-product");
            let n = count.fetch_add(1, Ordering::SeqCst);
            async move {
                let id = if is_compare {
                    "desktop-only"
                } else if n == 0 {
                    "hy3"
                } else {
                    "Future-V2"
                };
                Json(
                    json!({"models":[{"id":id,"supportsReasoning":false},{"id":"unreviewed"}],
                         "agents":[{"name":"cli","models":[id,"unreviewed"]}]}),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let state = catalog_test_state("buddy-signed-catalog-refresh");
    configure_test_router(&state).await;
    install_buddy_catalog_fixture(
        &state,
        ProviderType::WorkBuddyOAuth,
        AppKind::Codex,
        CodeBuddySite::Cn,
        &origin,
    )
    .await;
    let runtime = "/_share-router/share-runtime?shareId=buddy-share";
    let scope = |r: Response| {
        r.headers()["x-tokenswitch-catalog-scope"]
            .to_str()
            .unwrap()
            .to_owned()
    };
    let catalog = |scope: &str| {
        format!("/_share-router/model-catalog?shareId=buddy-share&app=codex&providerId=buddy-provider&scope={scope}")
    };
    let path = catalog(&scope(get_signed(&state, runtime).await));
    for (manual, expected) in [(false, "hy3"), (false, "hy3"), (true, "Future-V2")] {
        let url = if manual {
            format!("{path}&refreshBuddy=true")
        } else {
            path.clone()
        };
        let response = get_signed(&state, &url).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(body["data"][0]["id"], expected);
        assert_eq!(body["data"].as_array().unwrap().len(), 1);
        assert!(!body.to_string().contains("unreviewed"));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let preview = state
        .prepare_buddy_account_catalog(
            ProviderType::WorkBuddyOAuth,
            "buddy-account",
            1,
            std::time::Duration::from_secs(3),
            true,
        )
        .await
        .unwrap();
    assert_eq!(
        preview.discovery.as_ref().unwrap()["comparison"]["added"],
        json!(["desktop-only"])
    );
    assert_eq!(
        get_signed(&state, &path).await.status(),
        StatusCode::CONFLICT
    );
    let refreshed = catalog(&scope(get_signed(&state, runtime).await));
    let response = get_signed(&state, &refreshed).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("desktop-only"));
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    server.abort();
}
