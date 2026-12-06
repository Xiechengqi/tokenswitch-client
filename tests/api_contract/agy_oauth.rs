mod agy_oauth {
    use super::*;
    use axum::response::IntoResponse;
    use sha2::Digest;
    use tokenswitch_client::domain::accounts::agy;

    async fn client_invoke(app: &Router, command: &str, args: Value) -> Response {
        let mut request = json_request(
            Method::POST,
            &format!("/web-api/invoke/{command}"),
            args,
            None,
        );
        request
            .headers_mut()
            .insert("x-forwarded-host", "client.example".parse().unwrap());
        request
            .headers_mut()
            .insert("x-forwarded-proto", "https".parse().unwrap());
        request
            .headers_mut()
            .insert("origin", "https://client.example".parse().unwrap());
        app.clone()
            .oneshot(client_router_ingress_request(request, command).await)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn one_time_code_account_powers_the_antigravity_bundle() {
        if agy::client_id().is_none() {
            return;
        }
        let state = committed_test_state();
        let app = app_router(state.clone());
        let owner = setup_and_login(&app).await;
        state
            .mutate_accounts_immediate(|accounts| {
                accounts.upsert(test_account_input("agy:old", ProviderType::AgyOAuth));
            })
            .await
            .unwrap();

        #[derive(Default)]
        struct ProjectFixture {
            submissions: AtomicUsize,
            polls: AtomicUsize,
            catalog_reads: AtomicUsize,
            project: std::sync::Mutex<Option<&'static str>>,
            submitted: tokio::sync::Notify,
            release_receipt: tokio::sync::Notify,
        }
        let fixture = Arc::new(ProjectFixture::default());
        let upstream = Router::new()
            .route("/token", post(|axum::Form(form): axum::Form<BTreeMap<String, String>>| async move {
                let token = if form["grant_type"] == "refresh_token" { "rotated-access" } else { "access-token" };
                Json(json!({"access_token":token,"refresh_token":"refresh-token","expires_in":3600}))
            }))
            .route("/oauth2/v1/userinfo", get(|| async {
                Json(json!({"id":"agy-verified","email":"agy-verified@example.org"}))
            }))
            .route("/v1internal/operations/open-project", get(|State(fixture): State<Arc<ProjectFixture>>, headers: HeaderMap| async move {
                assert_eq!(headers["host"], "daily-cloudcode-pa.googleapis.com");
                assert_eq!(headers["authorization"], "Bearer rotated-access");
                assert_eq!(fixture.submissions.load(Ordering::SeqCst), 1);
                fixture.polls.fetch_add(1, Ordering::SeqCst);
                Json(if fixture.project.lock().unwrap().is_none() {
                    json!({"done": false})
                } else {
                    json!({"done": true, "response": {"cloudaicompanionProject": {"id":"authorized-project"}}})
                })
            }))
            .fallback_service(post(|State(fixture): State<Arc<ProjectFixture>>, uri: axum::http::Uri, headers: HeaderMap, Json(body): Json<Value>| async move {
            let generation = json!({"response": {
                "candidates": [{"content":{"role":"model","parts":[{"text":"antigravity fixture"}]},"finishReason":"STOP"}],
                "usageMetadata":{"promptTokenCount":8,"candidatesTokenCount":3,"totalTokenCount":11}
            }});
            match uri.path() {
                "/v1internal:loadCodeAssist" => {
                    assert_eq!(body["metadata"]["ideType"], "ANTIGRAVITY");
                    assert_eq!(headers["host"], "daily-cloudcode-pa.googleapis.com");
                    assert_eq!(body["mode"], "FULL_ELIGIBILITY_CHECK");
                    assert!(matches!(headers["authorization"].to_str().unwrap(), "Bearer access-token" | "Bearer rotated-access"));
                    Json(match *fixture.project.lock().unwrap() {
                        None => json!({"allowedTiers":[{"id":"fixture-tier","isDefault":true}], "ineligibleTiers":[{"tierId":"other-tier","reasonCode":"DASHER_USER"}]}),
                        Some(project) => json!({"cloudaicompanion_project":{"id":format!("projects/{project}")}}),
                    }).into_response()
                }
                "/v1internal:onboardUser" => {
                    assert_eq!(headers["host"], "daily-cloudcode-pa.googleapis.com");
                    assert_eq!(headers["authorization"], "Bearer access-token");
                    assert_eq!(body, json!({"tierId":"fixture-tier","metadata":{"ideType":"ANTIGRAVITY"}}));
                    assert_eq!(fixture.submissions.fetch_add(1, Ordering::SeqCst), 0);
                    fixture.submitted.notify_one();
                    fixture.release_receipt.notified().await;
                    Json(json!({"name":"operations/open-project","done":false})).into_response()
                }
                "/v1internal:fetchAvailableModels" => {
                    assert_eq!(headers["authorization"], "Bearer rotated-access");
                    assert_eq!(body["project"], "authorized-project");
                    fixture.catalog_reads.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"models":{"fixture-model":{"displayName":"Fixture Model"}}})).into_response()
                }
                "/v1internal:countTokens" => {
                    assert_eq!(body["request"]["model"], "models/fixture-model");
                    assert!(body.get("project").is_none());
                    Json(json!({"totalTokens": 8})).into_response()
                }
                "/v1internal:generateContent" | "/v1internal:streamGenerateContent" => {
                    assert_eq!(body["project"], "authorized-project");
                    assert_eq!(body["model"], "fixture-model");
                    assert!(body["request"]["contents"].is_array());
                    if uri.path().ends_with(":streamGenerateContent") {
                        assert_eq!(uri.query(), Some("alt=sse"));
                        ([("content-type", "text/event-stream")], format!("data: {generation}\n\n")).into_response()
                    } else {
                        Json(generation).into_response()
                    }
                }
                path => panic!("unexpected Antigravity test path {path}"),
            }
        }).with_state(fixture.clone())).with_state(fixture.clone());
        let (proxy, tls, tunnel) = spawn_fixed_endpoint_tls_mock(upstream).await;
        install_fixed_endpoint_test_client(&state, proxy).await;

        let (status, session) = custom_share_api(
            &app,
            &owner,
            Method::POST,
            "/web-api/invoke/auth_start_login",
            json!({"authProvider":"agy_oauth"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{session}");
        assert_eq!(session["flow"], "web_paste");
        let (status, account) = custom_share_api(
            &app, &owner, Method::POST, "/web-api/invoke/auth_submit_oauth_code",
            json!({"authProvider":"agy_oauth", "deviceCode":session["device_code"], "code":"4/bundle-fixture"}),
        ).await;
        assert_eq!(status, StatusCode::OK, "{account}");
        assert_eq!(account["antigravityProject"]["status"], "setup_required");
        assert_eq!(fixture.submissions.load(Ordering::SeqCst), 0);

        let bundle = |account_id, generation| {
            json!({
                "id":"antigravity-code", "name":"Antigravity OAuth", "familyId":"family.antigravity_oauth",
                "modelPolicy":"single", "upstreamModel":"fixture-model",
                "managedAccount":{"accountId":account_id,"authIdentityGeneration":generation},
                "surfaces":[
                    {"app":"claude","profileId":"claude.antigravity_oauth","enabled":true},
                    {"app":"gemini","profileId":"gemini.antigravity_oauth","enabled":true}
                ]
            })
        };
        let path = "/api/provider-bundles";
        let (status, _) =
            custom_share_api(&app, &owner, Method::POST, path, bundle("agy:old", 1)).await;
        assert!(status.is_client_error());
        let id = account["id"].as_str().unwrap();
        let generation = account["authIdentityGeneration"].as_u64().unwrap();
        let (status, stale) =
            custom_share_api(&app, &owner, Method::POST, path, bundle(id, generation + 1)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{stale}");
        assert_eq!(stale["code"], "tokenswitch_provider_account_identity_stale");
        let (status, result) =
            custom_share_api(&app, &owner, Method::POST, path, bundle(id, generation)).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["bundle"]["enabledApps"], json!(["claude", "gemini"]));
        assert_eq!(result["bundle"]["testApp"], "claude");
        let open_path = "/web-api/invoke/auth_open_agy_project";
        let check_path = "/web-api/invoke/auth_check_agy_project";
        let project_request = json!({"accountId":id,"authIdentityGeneration":generation});
        let unauthorized = app
            .clone()
            .oneshot(json_request(
                Method::POST,
                open_path,
                project_request.clone(),
                None,
            ))
            .await
            .unwrap();
        assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
        let (status, _) = custom_share_api(
            &app,
            &owner,
            Method::POST,
            open_path,
            json!({"accountId":id,"authIdentityGeneration":generation + 1}),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        for (key, value) in [
            ("tierId", "untrusted-tier"),
            ("url", "https://other.example"),
        ] {
            let mut input = project_request.clone();
            input[key] = json!(value);
            let (status, _) = custom_share_api(&app, &owner, Method::POST, open_path, input).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
        assert_eq!(fixture.submissions.load(Ordering::SeqCst), 0);

        let open = tokio::spawn({
            let (app, owner, request) = (app.clone(), owner.clone(), project_request.clone());
            async move { custom_share_api(&app, &owner, Method::POST, open_path, request).await }
        });
        tokio::time::timeout(Duration::from_secs(5), fixture.submitted.notified())
            .await
            .unwrap();
        let duplicate = tokio::spawn({
            let (app, owner, request) = (app.clone(), owner.clone(), project_request.clone());
            async move { custom_share_api(&app, &owner, Method::POST, open_path, request).await }
        });
        let refresh = app
            .clone()
            .oneshot(json_request(
                Method::POST,
                &format!("/api/accounts/{id}/refresh"),
                Value::Null,
                Some(&owner),
            ))
            .await
            .unwrap();
        assert_eq!(refresh.status(), StatusCode::OK);
        fixture.release_receipt.notify_one();
        for response in [open, duplicate] {
            let (status, project) = response.await.unwrap();
            assert_eq!(status, StatusCode::OK, "{project}");
            assert_eq!(project["status"], "provisioning");
            assert!(!project.to_string().contains("open-project"));
        }
        assert_eq!(fixture.submissions.load(Ordering::SeqCst), 1);
        assert!(fixture.polls.load(Ordering::SeqCst) > 0);

        *fixture.project.lock().unwrap() = Some("another-project");
        let (status, project) = custom_share_api(
            &app,
            &owner,
            Method::POST,
            check_path,
            project_request.clone(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{project}");
        assert_eq!(project["status"], "confirmation_pending");
        assert_eq!(fixture.catalog_reads.load(Ordering::SeqCst), 0);
        let (status, _) = custom_share_api(
            &app,
            &owner,
            Method::POST,
            "/api/providers/antigravity-code/fetch-models",
            json!({"app":"gemini"}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        *fixture.project.lock().unwrap() = Some("authorized-project");
        let (status, project) =
            custom_share_api(&app, &owner, Method::POST, check_path, project_request).await;
        assert_eq!(status, StatusCode::OK, "{project}");
        assert_eq!(project["status"], "ready");
        assert_eq!(project["catalogReady"], true);
        assert!(project["checkedAtMs"].is_i64());
        for internal in [
            "authorized-project",
            "open-project",
            "fixture-tier",
            "rotated-access",
        ] {
            assert!(!project.to_string().contains(internal), "{project}");
        }
        assert_eq!(fixture.submissions.load(Ordering::SeqCst), 1);

        for (surface, test_model) in [
            ("claude", "claude-sonnet-4-6"),
            ("gemini", "gemini-3.5-flash-medium"),
        ] {
            let provider_id = &result["bundle"]["surfaces"][surface]["provider"]["id"];
            assert!(provider_id.is_string(), "{result}");
            let (status, report) = custom_share_api(
                &app,
                &owner,
                Method::POST,
                "/web-api/invoke/model_test_provider",
                json!({"appType": surface, "providerId": provider_id}),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{surface}: {report}");
            assert_eq!(report["success"], true, "{surface}: {report}");
            assert_eq!(report["modelUsed"], test_model);
        }
        let discovered = app
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/api/providers/antigravity-code/fetch-models",
                json!({"app":"gemini"}),
                Some(&owner),
            ))
            .await
            .unwrap();
        let status = discovered.status();
        let discovered = json_body(discovered).await;
        assert_eq!(status, StatusCode::OK, "{discovered}");
        assert_eq!(discovered["models"][0]["id"], "fixture-model");

        let (status, share) = custom_share_api(
            &app, &owner, Method::POST, "/web-api/invoke/save_provider_bundle_share",
            json!({"params":{
                "bundleId":"antigravity-code","enabled":true,"subdomain":"agy-code-share","freeAccess":true,
                "tokenLimit":500,"parallelLimit":3,"expiresAt":"2099-01-01T00:00:00Z"
            }}),
        ).await;
        assert_eq!(status, StatusCode::OK, "{share}");
        assert_eq!(share["bindings"].as_array().unwrap().len(), 2);
        let share_id = share["id"].as_str().unwrap();
        configure_share_router_identity(&state).await;
        // Replacing the Router configuration also rebuilds the HTTP client.
        install_fixed_endpoint_test_client(&state, proxy).await;

        let (status, persisted) =
            custom_share_api(&app, &owner, Method::GET, "/api/shares", Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{persisted}");
        let persisted = serde_json::from_value(persisted["shares"][0].clone()).unwrap();
        let runtime = tokenswitch_client::domain::sharing::router_contract::descriptor_for_share(
            &persisted,
            &state.providers_snapshot().await,
        );
        let runtime = serde_json::to_value(runtime).unwrap();
        for (surface, api_type, model, response_mode) in [
            ("claude", "anthropic", "claude-sonnet-4-6", "anthropic_sse"),
            ("gemini", "gemini", "gemini-3.5-flash-medium", "gemini_sse"),
        ] {
            let probe = &runtime["appRuntimes"][surface]["modelProbe"];
            assert_eq!(probe["apiType"], api_type, "{runtime}");
            assert_eq!(probe["requestedModel"], model);
            assert_eq!(probe["responseMode"], response_mode);
            assert_eq!(probe["healthFingerprint"].as_str().unwrap().len(), 64);
            let request = router_ingress_request(
                json_request(
                    Method::POST,
                    probe["path"].as_str().unwrap(),
                    probe["body"].clone(),
                    None,
                ),
                Some(share_id),
                surface,
            )
            .await;
            let response = app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let body = to_bytes(response.into_body(), 32_768).await.unwrap();
            let body = String::from_utf8_lossy(&body);
            assert_eq!(status, StatusCode::OK, "{surface}: {body}");
            assert!(body.contains("antigravity fixture"), "{surface}: {body}");
        }

        let request = router_ingress_request(
            json_request(Method::GET, "/v1beta/models", Value::Null, None),
            Some(share_id),
            "agy-code-models",
        )
        .await;
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let catalog = json_body(response).await;
        assert_eq!(status, StatusCode::OK, "{catalog}");
        assert_eq!(catalog["models"][0]["name"], "models/fixture-model");

        for (path, body, text) in [
            (
                "/v1/messages",
                json!({"model":"fixture-model","max_tokens":8,"messages":[{"role":"user","content":"hello"}]}),
                "antigravity fixture",
            ),
            (
                "/v1/messages/count_tokens",
                json!({"model":"fixture-model","messages":[{"role":"user","content":"hello"}]}),
                "input_tokens",
            ),
            (
                "/v1beta/models/fixture-model:streamGenerateContent?alt=sse",
                json!({"contents":[{"role":"user","parts":[{"text":"hello"}]}]}),
                "antigravity fixture",
            ),
            (
                "/v1beta/models/fixture-model:countTokens",
                json!({"contents":[{"role":"user","parts":[{"text":"hello"}]}]}),
                "totalTokens",
            ),
        ] {
            let request = router_ingress_request(
                json_request(Method::POST, path, body, None),
                Some(share_id),
                path,
            )
            .await;
            let response = app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 32_768).await.unwrap();
            let value = String::from_utf8_lossy(&bytes);
            assert_eq!(status, StatusCode::OK, "{path}: {value}");
            assert!(value.contains(text), "{path}: {value}");
            assert!(!value.contains("authorized-project"));
        }
        tls.abort();
        tunnel.abort();
    }

    #[tokio::test]
    async fn uncertain_project_submission_reconciles_after_restart_without_resubmitting() {
        if agy::client_id().is_none() {
            return;
        }
        let state = committed_test_state();
        let app = app_router(state.clone());
        let owner = setup_and_login(&app).await;
        let submissions = Arc::new(AtomicUsize::new(0));
        let grant_project = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let upstream = Router::new()
            .route("/token", post(|| async {
                Json(json!({"access_token":"uncertain-access","refresh_token":"uncertain-refresh","expires_in":3600}))
            }))
            .route("/oauth2/v1/userinfo", get(|| async { Json(json!({"id":"uncertain-fixture"})) }))
            .fallback_service(post({
                let submissions = submissions.clone();
                let grant_project = grant_project.clone();
                move |uri: axum::http::Uri, headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(headers["authorization"], "Bearer uncertain-access");
                    match uri.path() {
                        "/v1internal:loadCodeAssist" if grant_project.load(Ordering::SeqCst) => {
                            assert_eq!(headers["host"], "daily-cloudcode-pa.googleapis.com");
                            Json(json!({"projectId":"reconciled-project"})).into_response()
                        }
                        "/v1internal:loadCodeAssist" if headers["host"] == "daily-cloudcode-pa.googleapis.com" => {
                            StatusCode::SERVICE_UNAVAILABLE.into_response()
                        }
                        "/v1internal:loadCodeAssist" => {
                            assert_eq!(headers["host"], "cloudcode-pa.googleapis.com");
                            Json(json!({"allowedTiers":[{"id":"fixture-tier","isDefault":true}]})).into_response()
                        }
                        "/v1internal:onboardUser" => {
                            assert_eq!(headers["host"], "cloudcode-pa.googleapis.com");
                            assert_eq!(body["tierId"], "fixture-tier");
                            assert_eq!(submissions.fetch_add(1, Ordering::SeqCst), 0);
                            (StatusCode::TEMPORARY_REDIRECT, [("location", "/v1internal:onboardUser")]).into_response()
                        }
                        "/v1internal:fetchAvailableModels" => {
                            assert_eq!(body["project"], "reconciled-project");
                            Json(json!({"models":{}})).into_response()
                        }
                        path => panic!("unexpected Antigravity test path {path}"),
                    }
                }
            }));
        let (proxy, tls, tunnel) = spawn_fixed_endpoint_tls_mock(upstream).await;
        install_fixed_endpoint_test_client(&state, proxy).await;
        let (status, session) = custom_share_api(
            &app,
            &owner,
            Method::POST,
            "/web-api/invoke/auth_start_login",
            json!({"authProvider":"agy_oauth"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{session}");
        let (status, account) = custom_share_api(&app, &owner, Method::POST,
            "/web-api/invoke/auth_submit_oauth_code",
            json!({"authProvider":"agy_oauth","deviceCode":session["device_code"],"code":"4/uncertain-fixture"})).await;
        assert_eq!(status, StatusCode::OK, "{account}");
        let request = json!({"accountId":account["id"],"authIdentityGeneration":account["authIdentityGeneration"]});
        let open = "/web-api/invoke/auth_open_agy_project";
        let check = "/web-api/invoke/auth_check_agy_project";
        let (status, project) =
            custom_share_api(&app, &owner, Method::POST, open, request.clone()).await;
        assert_eq!(status, StatusCode::OK, "{project}");
        assert_eq!(project["status"], "confirmation_pending");

        let config_dir = state.config_dir.clone();
        tokenswitch_client::state::stop_client_tunnel(&state).await;
        let stopped = Arc::downgrade(&state);
        drop(app);
        drop(state);
        tokio::time::timeout(Duration::from_secs(5), async {
            while stopped.strong_count() != 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let restarted = load_test_state(Ipv4Addr::LOCALHOST.into(), config_dir);
        install_fixed_endpoint_test_client(&restarted, proxy).await;
        let app = app_router(restarted);
        let owner = login_test_admin(&app).await;
        for path in [check, open] {
            let (status, project) =
                custom_share_api(&app, &owner, Method::POST, path, request.clone()).await;
            assert_eq!(status, StatusCode::OK, "{project}");
            assert_eq!(project["status"], "confirmation_pending");
        }
        grant_project.store(true, Ordering::SeqCst);
        let (status, project) = custom_share_api(&app, &owner, Method::POST, check, request).await;
        assert_eq!(status, StatusCode::OK, "{project}");
        assert_eq!(project["status"], "ready");
        assert_eq!(project["catalogReady"], false);
        assert_eq!(submissions.load(Ordering::SeqCst), 1);
        tls.abort();
        tunnel.abort();
    }

    #[tokio::test]
    async fn signed_web_paste() {
        let state = test_state();
        let app = app_router(state.clone());
        let owner = setup_and_login(&app).await;
        let mut config = state.config_snapshot().await;
        config.router.domain = Some("example".into());
        config.client.tunnel_subdomain = Some("client".into());
        config.router.identity = Some(
            tokenswitch_client::domain::settings::config::RouterIdentity {
                installation_id: "inst-cli-oauth".into(),
                public_key: "public-key".into(),
                private_key: "private-key".into(),
                control_secret: Some("cli-oauth-control-secret".into()),
            },
        );
        state.replace_config(config).await.unwrap();

        let build_inputs = option_env!("TOKENSWITCH_BUNDLED_AGY_CLIENT_ID")
            .zip(option_env!("TOKENSWITCH_BUNDLED_AGY_CLIENT_SECRET"))
            .map(|(client_id, client_secret)| (client_id.trim(), client_secret.trim()))
            .filter(|(client_id, client_secret)| {
                !client_id.is_empty() && !client_secret.is_empty()
            });
        let Some((client_id, client_secret)) = build_inputs else {
            let response = client_invoke(
                &app,
                "auth_start_login",
                json!({"authProvider":"agy_oauth"}),
            )
            .await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert!(json_body(response)
                .await
                .to_string()
                .contains("This build lacks the Antigravity OAuth registration"));
            return;
        };
        let seen = Arc::new(Mutex::new(Vec::<BTreeMap<String, String>>::new()));
        let captured = seen.clone();
        let upstream = Router::new().route("/token", post(move |axum::Form(form): axum::Form<BTreeMap<String, String>>| {
            let seen = captured.clone();
            async move {
                let mut forms = seen.lock().unwrap();
                if forms.len() == 5 {
                    forms.push(form);
                    return (StatusCode::BAD_REQUEST, Json(json!({
                        "error":"invalid_grant", "error_description":"private-upstream-diagnostic",
                    })));
                }
                let result = match form.get("code").map(String::as_str) {
                    Some("4/missing-refresh") => json!({"access_token":"incomplete-access","expires_in":3600}),
                    Some(_) => json!({"access_token":"local-access","refresh_token":"local-refresh","expires_in":3600}),
                    None if form["refresh_token"] == "local-refresh" => json!({"access_token":"local-renewed","refresh_token":"rotated-refresh","expires_in":3600}),
                    None => json!({"access_token":"local-renewed","expires_in":3600}),
                };
                forms.push(form);
                (StatusCode::OK, Json(result))
            }
        })).route("/oauth2/v1/userinfo",get(|| async { Json(json!({"id":"stable-google-id","email":"user@example.org"})) }));
        let (proxy, tls, tunnel) = spawn_fixed_endpoint_tls_mock(upstream).await;
        install_fixed_endpoint_test_client(&state, proxy).await;
        for args in [
            json!({"authProvider":"antigravity_oauth"}),
            json!({"authProvider":"agy_oauth","oauthFlowMode":"localhost"}),
            json!({"authProvider":"agy_oauth","oauthFlowMode":"agy_localhost"}),
            json!({"authProvider":"agy_oauth","oauthFlowMode":"hub_localhost"}),
            json!({"authProvider":"agy_oauth","redirectUri":"http://127.0.0.1:41234/callback"}),
            json!({"authProvider":"agy_oauth","redirectUri":"https://client.example/callback"}),
        ] {
            assert!(client_invoke(&app, "auth_start_login", args)
                .await
                .status()
                .is_client_error());
        }
        let resp = client_invoke(
            &app,
            "auth_start_login",
            json!({"authProvider":"agy_oauth"}),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let start = json_body(resp).await;
        assert_eq!(start["flow"], "web_paste");
        let url = url::Url::parse(start["verification_uri"].as_str().unwrap()).unwrap();
        let params: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(
            url.origin().ascii_serialization(),
            "https://accounts.google.com"
        );
        assert_eq!(params["client_id"], client_id);
        assert_eq!(params["redirect_uri"], agy::CALLBACK);
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(params["access_type"], "offline");
        assert_eq!(params["scope"].split_whitespace().count(), 7);
        assert!(!params.contains_key("client_secret"));
        let callback = format!(
            "/api/accounts/login/callback?state={}&code=ignored",
            params["state"]
        );
        let public = app
            .clone()
            .oneshot(json_request(Method::GET, &callback, Value::Null, None))
            .await
            .unwrap();
        assert_eq!(public.status(), StatusCode::FORBIDDEN);
        let mut args = json!({"authProvider":"agy_oauth","sessionId": start["session_id"],"state": start["device_code"],"code":"https://antigravity.google/oauth-callback?code=test"});
        assert!(client_invoke(&app, "auth_submit_oauth_code", args.clone())
            .await
            .status()
            .is_client_error());
        args["code"] = json!("4/local-test-code");
        args["state"] = json!("unrelated-session");
        assert!(client_invoke(&app, "auth_submit_oauth_code", args.clone())
            .await
            .status()
            .is_client_error());
        assert!(seen.lock().unwrap().is_empty());
        let wrong_principal = app.clone().oneshot(json_request(Method::POST, "/api/accounts/login/finish",
            json!({"sessionId":start["session_id"], "state":start["device_code"], "code":"4/local-test-code", "executeTokenExchange": true}), Some(&owner))).await.unwrap();
        assert_eq!(wrong_principal.status(), StatusCode::FORBIDDEN);
        let args = json!({"authProvider":"agy_oauth", "deviceCode":start["device_code"], "code":"4/local-test-code"});

        let completed = client_invoke(&app, "auth_submit_oauth_code", args.clone()).await;
        let status = completed.status();
        let account = json_body(completed).await;
        assert_eq!(status, StatusCode::OK, "{account}");
        assert_eq!(account["email"], "user@example.org");
        assert_eq!(account["provider"], "agy_oauth");
        assert_eq!(account["requiresReauthorization"], false);
        assert!(!account.to_string().contains("local-refresh"));
        let replay = client_invoke(&app, "auth_submit_oauth_code", args).await;
        assert_eq!(json_body(replay).await["id"], account["id"]);

        let rebind = json_body(
            client_invoke(
                &app,
                "auth_start_login",
                json!({"authProvider":"agy_oauth"}),
            )
            .await,
        )
        .await;
        let incomplete = client_invoke(
            &app,
            "auth_submit_oauth_code",
            json!({
                "authProvider":"agy_oauth", "sessionId":rebind["session_id"],
                "state":rebind["device_code"], "code":"4/missing-refresh",
            }),
        )
        .await;
        assert_eq!(incomplete.status(), StatusCode::BAD_GATEWAY);
        assert!(json_body(incomplete)
            .await
            .to_string()
            .contains("agy_login_restart_required"));

        let account_id = account["id"].as_str().unwrap();
        assert_eq!(
            state
                .find_account_by_id(account_id)
                .await
                .unwrap()
                .access_token
                .as_deref(),
            Some("local-access")
        );
        let refresh_url = format!("/api/accounts/{account_id}/refresh");
        let config_dir = state.config_dir.clone();
        let accounts_file = tokenswitch_client::domain::accounts::store::accounts_path(&config_dir);
        let saved = std::fs::read_to_string(accounts_file).unwrap();
        assert!(!saved.contains("local-refresh"));
        tokenswitch_client::state::stop_client_tunnel(&state).await;
        let stopped = Arc::downgrade(&state);
        drop(app);
        drop(state);
        tokio::time::timeout(Duration::from_secs(5), async {
            while stopped.strong_count() != 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("old instance must release its data directory before restart");
        let restarted = load_test_state(Ipv4Addr::LOCALHOST.into(), config_dir);
        install_fixed_endpoint_test_client(&restarted, proxy).await;
        let app = app_router(restarted.clone());
        let owner = login_test_admin(&app).await;
        let plan_url = format!("/api/accounts/{account_id}/refresh-plan");
        let plan = json_body(
            app.clone()
                .oneshot(json_request(
                    Method::GET,
                    &plan_url,
                    Value::Null,
                    Some(&owner),
                ))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(
            plan["refreshRequest"]["body"]["client_secret"],
            "[REDACTED]"
        );
        assert_eq!(
            plan["refreshRequest"]["body"]["refresh_token"],
            "[REDACTED]"
        );
        for _ in 0..3 {
            let refresh = app
                .clone()
                .oneshot(json_request(
                    Method::POST,
                    &refresh_url,
                    Value::Null,
                    Some(&owner),
                ))
                .await
                .unwrap();
            let status = refresh.status();
            let body = json_body(refresh).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        let revoked = app
            .clone()
            .oneshot(json_request(
                Method::POST,
                &refresh_url,
                Value::Null,
                Some(&owner),
            ))
            .await
            .unwrap();
        assert_eq!(revoked.status(), StatusCode::BAD_REQUEST);
        assert!(!json_body(revoked)
            .await
            .to_string()
            .contains("private-upstream-diagnostic"));
        let status = json_body(
            client_invoke(&app, "auth_get_status", json!({"authProvider":"agy_oauth"})).await,
        )
        .await;
        assert_eq!(status["authenticated"], false);
        assert_eq!(status["accounts"][0]["requiresReauthorization"], true);

        let forms = seen.lock().unwrap();
        assert_eq!(forms.len(), 6);
        assert_eq!(forms[0]["code"], "4/local-test-code");
        assert_eq!(forms[0]["redirect_uri"], agy::CALLBACK);
        assert_eq!(
            params["code_challenge"],
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .encode(sha2::Sha256::digest(forms[0]["code_verifier"].as_bytes()))
        );
        for form in forms.iter() {
            assert_eq!(form["client_id"], client_id);
            assert!(
                form.get("client_secret").map(String::as_str) == Some(client_secret),
                "the same registration must sign every token request"
            );
        }
        assert_eq!(forms[2]["grant_type"], "refresh_token");
        assert_eq!(forms[2]["refresh_token"], "local-refresh");
        assert_eq!(forms[3]["refresh_token"], "rotated-refresh");
        assert_eq!(forms[4]["refresh_token"], "rotated-refresh");
        tls.abort();
        tunnel.abort();
    }

    #[tokio::test]
    async fn local_web_paste_requires_the_same_live_admin_session() {
        if agy::client_id().is_none() {
            return;
        }
        let state = test_state();
        let app = app_router(state.clone());
        setup_and_login(&app).await;
        let password_login = || {
            json_request(
                Method::POST,
                "/web-api/auth/password/login",
                json!({"password":"password123"}),
                None,
            )
        };
        let session = json_body(app.clone().oneshot(password_login()).await.unwrap()).await;
        let other = json_body(app.clone().oneshot(password_login()).await.unwrap()).await;
        let bearer = session["accessToken"].as_str().unwrap();
        let start = json_body(
            app.clone()
                .oneshot(json_request(
                    Method::POST,
                    "/web-api/invoke/auth_start_login",
                    json!({"authProvider":"agy_oauth"}),
                    Some(bearer),
                ))
                .await
                .unwrap(),
        )
        .await;
        let submit = |token| {
            json_request(
                Method::POST,
                "/web-api/invoke/auth_submit_oauth_code",
                json!({"authProvider":"agy_oauth", "sessionId":start["session_id"], "state":start["device_code"], "code":"4/local-test-code"}),
                Some(token),
            )
        };
        let wrong_session = app
            .clone()
            .oneshot(submit(other["accessToken"].as_str().unwrap()))
            .await
            .unwrap();
        assert_eq!(wrong_session.status(), StatusCode::FORBIDDEN);

        let rotated = json_body(
            app.clone()
                .oneshot(json_request(
                    Method::POST,
                    "/web-api/auth/password/refresh",
                    json!({"refreshToken":session["refreshToken"]}),
                    None,
                ))
                .await
                .unwrap(),
        )
        .await;
        let bearer = rotated["accessToken"].as_str().unwrap();
        let sent = Arc::new(tokio::sync::Notify::new());
        let resume = Arc::new(tokio::sync::Notify::new());
        let mock_sent = sent.clone();
        let mock_resume = resume.clone();
        let upstream = Router::new()
            .route("/token", post(move || async move {
                mock_sent.notify_one();
                mock_resume.notified().await;
                Json(json!({"access_token":"local-access","refresh_token":"local-refresh","expires_in":3600}))
            }))
            .route("/oauth2/v1/userinfo", get(|| async {Json(json!({"id":"local-google-id"}))}));
        let (proxy, tls, tunnel) = spawn_fixed_endpoint_tls_mock(upstream).await;
        install_fixed_endpoint_test_client(&state, proxy).await;
        let request = tokio::spawn(app.clone().oneshot(submit(bearer)));
        tokio::time::timeout(Duration::from_secs(5), sent.notified())
            .await
            .unwrap();
        let duplicate = app.clone().oneshot(submit(bearer)).await.unwrap();
        assert_eq!(duplicate.status(), StatusCode::CONFLICT);
        let logout = app
            .oneshot(json_request(
                Method::POST,
                "/web-api/auth/password/logout",
                Value::Null,
                Some(bearer),
            ))
            .await
            .unwrap();
        assert_eq!(logout.status(), StatusCode::OK);
        resume.notify_one();
        let finish = tokio::time::timeout(Duration::from_secs(5), request)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(finish.status(), StatusCode::FORBIDDEN);
        assert!(state
            .find_account_by_id("agy:local-google-id")
            .await
            .is_none());
        tls.abort();
        tunnel.abort();
    }
}
