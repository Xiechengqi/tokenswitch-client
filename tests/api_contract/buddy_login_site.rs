fn buddy_site_bundle_draft(product: ProviderType, id: &str) -> Value {
    let mut draft = grok_provider_bundle_draft(id, "buddy-site-account", "buddy-site-create");
    draft["familyId"] = json!(format!("family.{}", product.as_str()));
    draft["upstreamModel"] = json!("auto");
    for surface in draft["surfaces"].as_array_mut().unwrap() {
        surface["profileId"] = json!(format!(
            "{}.{}",
            surface["app"].as_str().unwrap(),
            product.as_str()
        ));
    }
    draft
}

#[tokio::test]
async fn buddy_login_site_round_trip_preserves_account_identity_runtime_and_legacy_writes() {
    use tokenswitch_client::domain::codebuddy::{buddy_product_policy, CodeBuddySite};
    for product in [ProviderType::WorkBuddyOAuth, ProviderType::CodeBuddyOAuth] {
        for account_site in [CodeBuddySite::Cn, CodeBuddySite::Intl] {
            let state = test_state();
            let policy = buddy_product_policy(product, account_site).unwrap();
            state.mutate_accounts_immediate(|accounts| {
                accounts.upsert(serde_json::from_value(json!({
                    "id":"buddy-site-account", "providerType":product,
                    "accessToken":"buddy-site-private-access", "refreshToken":"buddy-site-private-refresh",
                    "expiresAt":i64::MAX / 2,
                    "profile":{"site":account_site,"domain":account_site.profile().domain,
                        "uid":"buddy-site-private-uid","productPlatform":policy.auth_platform}
                })).unwrap());
            }).await.unwrap();
            let accounts_before = serde_json::to_value(state.accounts_snapshot().await).unwrap();
            let app = app_router(state.clone());
            let token = setup_and_login(&app, &state).await;
            let mut draft = buddy_site_bundle_draft(product, "buddy-site-provider");
            let created = app
                .clone()
                .oneshot(json_request(
                    Method::POST,
                    "/web-api/invoke/upsert_provider_bundle",
                    json!({"bundle":draft}),
                    Some(&token),
                ))
                .await
                .unwrap();
            assert_eq!(created.status(), StatusCode::OK);
            let initial = json_body(created).await;
            assert!(initial.get("buddyLoginSite").is_none());
            // Maintenance follows the saved identity, never the preference
            // for the next login.
            let accounts_bound = serde_json::to_value(state.accounts_snapshot().await).unwrap();
            let mut unchanged = accounts_bound.clone();
            if matches!(
                (product, account_site),
                (ProviderType::WorkBuddyOAuth, CodeBuddySite::Cn)
                    | (ProviderType::CodeBuddyOAuth, CodeBuddySite::Intl)
            ) {
                let checkins = unchanged
                    .as_object_mut()
                    .unwrap()
                    .remove("buddyCheckins")
                    .unwrap();
                assert_eq!(checkins.as_object().unwrap().len(), 1);
                let record = &checkins["buddy-site-account"];
                assert_eq!(record["enabled"], true);
                assert_eq!(record["time"], "09:00");
                assert_eq!(record["revision"], 0);
                assert_eq!(record["attempts"], 0);
            }
            if product == ProviderType::WorkBuddyOAuth && account_site == CodeBuddySite::Cn {
                let activities = unchanged
                    .as_object_mut()
                    .unwrap()
                    .remove("workbuddyActivities")
                    .unwrap();
                assert_eq!(activities.as_object().unwrap().len(), 1);
                let record = &activities["buddy-site-account"];
                assert_eq!(record["revision"], 0);
                let view = app
                    .clone()
                    .oneshot(json_request(
                        Method::POST,
                        "/web-api/invoke/auth_get_activities",
                        json!({"accountId":"buddy-site-account", "authIdentityGeneration":1}),
                        Some(&token),
                    ))
                    .await
                    .unwrap();
                assert_eq!(view.status(), StatusCode::OK);
                let view = json_body(view).await;
                assert_eq!(view["bound"], true);
                for policy in [&record["policy"], &view["policy"]] {
                    assert_eq!(policy["daily"], true);
                    assert_eq!(policy["makeup"], true);
                    assert_eq!(policy["tiers"], json!(["7d", "14d", "28d"]));
                    assert_eq!(policy["keepCards"], 0);
                    assert_eq!(policy["draws"], 0);
                    assert_eq!(policy["eventDraws"], 0);
                    assert_eq!(policy["collect"], false);
                }
                assert_eq!(view["policy"]["autoAdopt"], false);
                assert_eq!(view["history"], json!([]));
            }
            assert_eq!(unchanged, accounts_before);
            let mut revision = initial["revision"].as_u64().unwrap();
            draft.as_object_mut().unwrap().remove("clientRequestId");
            for preference in [CodeBuddySite::Cn, CodeBuddySite::Intl] {
                draft["expectedRevision"] = json!(revision);
                draft["buddyLoginSite"] = json!(preference);
                let saved = app
                    .clone()
                    .oneshot(json_request(
                        Method::POST,
                        "/web-api/invoke/upsert_provider_bundle",
                        json!({"bundle":draft}),
                        Some(&token),
                    ))
                    .await
                    .unwrap();
                assert_eq!(saved.status(), StatusCode::OK);
                let saved = json_body(saved).await;
                assert_eq!(saved["buddyLoginSite"], json!(preference));
                revision = saved["revision"].as_u64().unwrap();
                for app in ["claude", "codex"] {
                    let before = &initial["surfaces"][app];
                    let after = &saved["surfaces"][app];
                    assert!(before["runtime"]["runtimeFingerprint"].is_string());
                    assert!(before["runtime"]["modelPolicy"].is_object());
                    assert_eq!(after["provider"]["buddyLoginSite"], json!(preference));
                    assert_eq!(
                        after["provider"]["meta"]["authBinding"],
                        before["provider"]["meta"]["authBinding"]
                    );
                    assert_eq!(
                        after["runtime"]["runtimeFingerprint"],
                        before["runtime"]["runtimeFingerprint"]
                    );
                    assert_eq!(
                        after["runtime"]["modelPolicy"],
                        before["runtime"]["modelPolicy"]
                    );
                }
            }
            // A client from before this optional field must preserve it, both
            // in read-only validation and when saving another field.
            draft.as_object_mut().unwrap().remove("buddyLoginSite");
            draft["expectedRevision"] = json!(revision);
            draft["notes"] = json!("legacy client edit");
            let validation = app
                .clone()
                .oneshot(json_request(
                    Method::POST,
                    "/web-api/invoke/validate_provider_bundle_draft",
                    json!({"bundle":draft}),
                    Some(&token),
                ))
                .await
                .unwrap();
            assert_eq!(validation.status(), StatusCode::OK);
            let saved = app
                .clone()
                .oneshot(json_request(
                    Method::PATCH,
                    "/api/provider-bundles/buddy-site-provider",
                    draft.clone(),
                    Some(&token),
                ))
                .await
                .unwrap();
            assert_eq!(saved.status(), StatusCode::OK);
            let saved = json_body(saved).await["bundle"].clone();
            assert_eq!(saved["buddyLoginSite"], "intl");
            let stale = app
                .clone()
                .oneshot(json_request(
                    Method::PATCH,
                    "/api/provider-bundles/buddy-site-provider",
                    draft,
                    Some(&token),
                ))
                .await
                .unwrap();
            assert_eq!(stale.status(), StatusCode::CONFLICT);
            let read_back = app
                .clone()
                .oneshot(json_request(
                    Method::POST,
                    "/web-api/invoke/get_provider_bundle",
                    json!({"id":"buddy-site-provider"}),
                    Some(&token),
                ))
                .await
                .unwrap();
            assert_eq!(json_body(read_back).await["buddyLoginSite"], "intl");

            let projected = app
                .clone()
                .oneshot(json_request(
                    Method::POST,
                    "/web-api/invoke/auth_list_accounts",
                    json!({"authProvider":product}),
                    Some(&token),
                ))
                .await
                .unwrap();
            assert_eq!(projected.status(), StatusCode::OK);
            let projected = json_body(projected).await;
            let mut expected = json!({"site":account_site});
            if product == ProviderType::CodeBuddyOAuth && account_site == CodeBuddySite::Intl {
                expected["checkinGuide"] = json!(true);
                expected["checkinSupported"] = json!(true);
            }
            assert_eq!(projected[0]["buddy"], expected);
            assert_eq!(
                serde_json::to_value(state.accounts_snapshot().await).unwrap(),
                accounts_bound
            );
            let mut expected_accounts = accounts_bound;
            if product == ProviderType::CodeBuddyOAuth {
                let identity =
                    json!({"accountId":"buddy-site-account", "authIdentityGeneration":1});
                let response = app
                    .clone()
                    .oneshot(json_request(
                        Method::POST,
                        "/web-api/invoke/auth_get_checkin",
                        identity.clone(),
                        Some(&token),
                    ))
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                let view = json_body(response).await;
                assert_eq!(view["supported"], account_site == CodeBuddySite::Intl);
                assert_eq!(view["enabled"], account_site == CodeBuddySite::Intl);
                assert_eq!(
                    view["automaticSupported"],
                    account_site == CodeBuddySite::Intl
                );
                if account_site == CodeBuddySite::Intl {
                    assert_eq!(view["bound"], true);
                    assert_eq!(view["time"], "09:00");
                    assert_eq!(view["effectiveEnabled"], true);
                    assert_eq!(view["timezone"], "");
                    assert_eq!(view.get("scheduleTimezone"), Some(&Value::Null));
                }
                let mut policy = identity;
                policy["enabled"] = json!(false);
                policy["time"] = json!("10:25");
                policy["revision"] = json!(0);
                let saved = app
                    .clone()
                    .oneshot(json_request(
                        Method::POST,
                        "/web-api/invoke/auth_set_checkin_policy",
                        policy,
                        Some(&token),
                    ))
                    .await
                    .unwrap();
                if account_site == CodeBuddySite::Intl {
                    assert_eq!(saved.status(), StatusCode::OK);
                    let saved = json_body(saved).await;
                    assert_eq!(saved["enabled"], false);
                    assert_eq!(saved["time"], "10:25");
                    assert_eq!(saved["revision"], 1);
                    let record = &mut expected_accounts["buddyCheckins"]["buddy-site-account"];
                    record["enabled"] = json!(false);
                    record["time"] = json!("10:25");
                    record["revision"] = json!(1);
                } else {
                    assert_eq!(saved.status(), StatusCode::BAD_REQUEST);
                }
            }
            for secret in [
                "buddy-site-private-access",
                "buddy-site-private-refresh",
                "buddy-site-private-uid",
                account_site.profile().domain,
            ] {
                assert!(!projected.to_string().contains(secret), "leaked {secret}");
            }
            assert_eq!(
                serde_json::to_value(state.accounts_snapshot().await).unwrap(),
                expected_accounts
            );
            // Load the persisted Provider store independently of the live view.
            let persisted =
                tokenswitch_client::domain::providers::store::ProviderStore::load_or_default(
                    &state.config_dir,
                )
                .unwrap();
            assert_eq!(persisted.providers.len(), 2);
            assert!(persisted
                .providers
                .iter()
                .all(|stored| stored.provider.extra["buddyLoginSite"] == "intl"));
            let mut inconsistent = persisted
                .providers
                .iter()
                .map(tokenswitch_client::domain::providers::credentials::ProviderView::from_stored)
                .collect::<Vec<_>>();
            inconsistent[0]
                .provider
                .extra
                .insert("buddyLoginSite".to_string(), json!("cn"));
            assert!(
                tokenswitch_client::domain::providers::bundle::ProviderBundleView::from_surface_views(
                    inconsistent
                )
                .unwrap_err()
                .to_string()
                .contains("metadata is inconsistent")
            );
        }
    }
}

#[tokio::test]
async fn buddy_login_site_projection_does_not_guess_from_invalid_or_unrelated_profiles() {
    let state = test_state();
    state
        .mutate_accounts_immediate(|accounts| {
            for product in [
                ProviderType::WorkBuddyOAuth,
                ProviderType::CodeBuddyOAuth,
                ProviderType::ClaudeOAuth,
            ] {
                let mut input = test_account_input(product.as_str(), product);
                input.profile =
                    Some(json!({"site":"cn", "domain":"unrelated.invalid", "uid":"private-uid"}));
                accounts.upsert(input);
            }
            let mut enterprise = test_account_input("intl-org", ProviderType::CodeBuddyOAuth);
            enterprise.profile = Some(json!({
                "site":"intl", "domain":"www.codebuddy.ai", "uid":"private-uid",
                "enterpriseId":"private-enterprise", "productPlatform":"CLI"
            }));
            accounts.upsert(enterprise);
        })
        .await
        .unwrap();
    let app = app_router(state.clone());
    let token = setup_and_login(&app, &state).await;
    let response = app
        .oneshot(json_request(
            Method::POST,
            "/web-api/invoke/auth_list_accounts",
            json!({}),
            Some(&token),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let projected = json_body(response).await;
    let accounts = projected.as_array().unwrap();
    assert_eq!(accounts.len(), 4);
    for account in accounts {
        if account["id"] == "intl-org" {
            assert_eq!(account["buddy"], json!({"site":"intl"}));
        } else {
            assert!(account["buddy"].is_null());
        }
    }
    assert!(!projected.to_string().contains("private-enterprise"));
    assert!(!projected.to_string().contains("private-uid"));
    assert!(!projected.to_string().contains("unrelated.invalid"));
}

#[tokio::test]
async fn buddy_login_site_rejects_invalid_values_wrong_families_and_unauthenticated_writes() {
    let state = test_state();
    let app = app_router(state.clone());
    let token = setup_and_login(&app, &state).await;
    let mut draft = buddy_site_bundle_draft(ProviderType::WorkBuddyOAuth, "invalid-site");
    draft["buddyLoginSite"] = json!("cn");
    let denied = app
        .clone()
        .oneshot(json_request(
            Method::POST,
            "/web-api/invoke/upsert_provider_bundle",
            json!({"bundle":draft}),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    for value in [
        json!("global"),
        json!("enterprise"),
        json!("CN"),
        json!(1),
        json!({}),
    ] {
        draft["buddyLoginSite"] = value;
        let response = app
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/web-api/invoke/upsert_provider_bundle",
                json!({"bundle":draft}),
                Some(&token),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    let mut wrong_family =
        grok_provider_bundle_draft("wrong-family", "irrelevant", "wrong-family-create");
    wrong_family["buddyLoginSite"] = json!("cn");
    let response = app
        .clone()
        .oneshot(json_request(
            Method::POST,
            "/web-api/invoke/upsert_provider_bundle",
            json!({"bundle":wrong_family}),
            Some(&token),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(providers_snapshot(&state).await.providers.is_empty());
}

#[tokio::test]
async fn buddy_login_site_survives_server_restart() {
    let state = test_state();
    for (product, site) in [
        (ProviderType::CodeBuddyOAuth, "cn"),
        (ProviderType::WorkBuddyOAuth, "intl"),
    ] {
        let account_id = format!("buddy-site-{}", product.as_str());
        state
            .mutate_accounts_immediate(|accounts| {
                accounts.upsert(serde_json::from_value(json!({
                "id":account_id, "providerType":product, "accessToken":"restart-fixture",
                "profile":{"site":"cn", "domain":"copilot.tencent.com", "uid":"restart-fixture"}
            })).unwrap());
            })
            .await
            .unwrap();
        let mut draft = buddy_site_bundle_draft(product, product.as_str());
        draft["clientRequestId"] = json!(format!("buddy-site-create-{}", product.as_str()));
        draft["managedAccount"]["accountId"] = json!(account_id);
        draft["buddyLoginSite"] = json!(site);
        state
            .upsert_provider_bundle_command(serde_json::from_value(draft).unwrap())
            .await
            .unwrap()
            .unwrap();
    }
    let config_dir = state.config_dir.clone();
    let stopped = Arc::downgrade(&state);
    drop(state);
    tokio::time::timeout(Duration::from_secs(5), async {
        while stopped.strong_count() != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let reloaded = ServerStateInner::load(
        Cli {
            host: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 0,
            config_dir: Some(config_dir),
            web_dist_dir: None,
            log_level: "warn".to_string(),
            command: None,
        },
        Arc::new(tokenswitch_client::logging::LogCapture::new(
            tokenswitch_client::logging::RING_BUFFER_CAPACITY,
        )),
    )
    .unwrap();
    let app = app_router(reloaded.clone());
    let token = setup_and_login(&app, &reloaded).await;
    for (product, site) in [("codebuddy_oauth", "cn"), ("workbuddy_oauth", "intl")] {
        let response = app
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/web-api/invoke/get_provider_bundle",
                json!({"id":product}),
                Some(&token),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(json_body(response).await["buddyLoginSite"], site);
    }
}
