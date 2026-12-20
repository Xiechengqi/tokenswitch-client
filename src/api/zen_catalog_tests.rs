// Included beside the signed-ingress catalog fixtures; no vendor network calls.
#[tokio::test]
async fn opencode_zen_catalog_invoke_requires_auth_and_never_creates_a_provider() {
    use crate::proxy::opencode_zen as zen;
    let _lock = zen::CATALOG_TEST_LOCK.lock().await;
    zen::clear_catalog();
    zen::store_catalog_payload(&json!({"data":[
        {"id":"big-pickle","name":"Big Pickle","cost":{"input":0,"output":0}},
        {"id":"paid-free","cost":{"input":1,"output":2}},
        {"id":"decision-free","type":"decision","cost":{"input":0,"output":0}}
    ]}));
    let state = catalog_test_state("zen-unsaved-preview");
    let before_files: Vec<_> = ["providers.json", "accounts.json"]
        .into_iter()
        .map(|name| std::fs::read(state.config_dir.join(name)).ok())
        .collect();
    let router = Router::new()
        .route(
            "/web-api/invoke/:command",
            axum::routing::post(web_invoke_compat),
        )
        .with_state(state.clone());
    for (args, auth, expected) in [
        (json!({}), false, StatusCode::UNAUTHORIZED),
        (json!({}), true, StatusCode::OK),
        (
            json!({"baseUrl":"https://arbitrary.invalid"}),
            true,
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"accountId":"unneeded"}),
            true,
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let mut request = Request::builder()
            .method("POST")
            .uri("/web-api/invoke/fetch_opencode_zen_models")
            .header("content-type", "application/json");
        if auth {
            request = request.header("x-tokenswitch-web-user-email", "owner@example.com");
        }
        let response = router
            .clone()
            .oneshot(request.body(Body::from(args.to_string())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(status, expected, "{body}");
        if status == StatusCode::OK {
            assert_eq!(body["source"], "opencode_zen_live_model_catalog");
            assert_eq!(body["stale"], false);
            let models = body["models"].as_array().unwrap();
            assert_eq!(models.len(), 3);
            let free = models.iter().find(|m| m["id"] == "big-pickle").unwrap();
            assert_eq!(free["pricing"], "free");
            assert_eq!(free["selectable"], true);
            assert!(models
                .iter()
                .filter(|m| m["id"] != "big-pickle")
                .all(|m| m["selectable"] == false));
        }
    }
    assert!(state.providers_snapshot().await.providers.is_empty());
    assert!(state.accounts_snapshot().await.accounts.is_empty());
    let after_files: Vec<_> = ["providers.json", "accounts.json"]
        .into_iter()
        .map(|name| std::fs::read(state.config_dir.join(name)).ok())
        .collect();
    assert_eq!(before_files, after_files);
    zen::clear_catalog();
}

#[tokio::test]
async fn opencode_zen_public_and_management_catalogs_project_one_stale_capability_snapshot() {
    use crate::proxy::opencode_zen as zen;
    let _lock = zen::CATALOG_TEST_LOCK.lock().await;
    zen::clear_catalog();
    zen::store_stale_catalog_payload(
        &json!({"data":[{"id":"test-free","name":"Test Free","type":"chat","cost":{"input":0,"output":0},"limit":{"context":123456,"output":8192},"capabilities":{"tools":{"supported":false},"reasoning":{"supported":true,"effort":["low","high"]},"structured_output":true}}]}),
    );
    let state = catalog_test_state("zen-stale-projection");
    let stored = state
        .upsert_provider_draft_command(crate::domain::providers::credentials::ProviderWriteDraft {
            app: AppKind::Codex,
            provider: crate::domain::providers::model::Provider {
                id: "zen-stale-provider".into(),
                name: "Zen".into(),
                settings_config: json!({}),
                category: None,
                meta: None,
                extra: Default::default(),
            },
            profile_id: Some(
                crate::domain::providers::registry::ProfileId::parse("codex.opencode_zen").unwrap(),
            ),
            custom_binding: None,
            expected_revision: None,
            client_request_id: None,
            credential_patches: Default::default(),
        })
        .await
        .unwrap()
        .unwrap();
    let management =
        zen::refresh_model_catalog(&state.http_client().await, &state.config_dir, false)
            .await
            .unwrap();
    let public =
        proxy_models_for_selection(&state, Some(AppKind::Codex), Some(&stored.provider.id))
            .await
            .unwrap()
            .0;
    assert_eq!(public.stale, Some(true));
    assert_eq!(public.fetched_at_ms, Some(management.fetched_at_ms));
    assert_eq!(public.source.as_deref(), Some(management.source));
    assert_eq!(public.data.len(), 1);
    assert_eq!(public.data[0].id, management.models[0].id);
    assert_eq!(public.data[0].context_window, Some(123456));
    assert_eq!(public.data[0].max_output_tokens, Some(8192));
    assert_eq!(public.data[0].supports_tools, Some(false));
    assert!(public.data[0].reasoning_efforts.is_none());
    assert!(public.codex_cli.unwrap().models.is_empty());
    assert!(public.claude_code.is_none());
    assert_eq!(
        management.models[0].effective_capabilities["structuredOutput"],
        false
    );
    zen::clear_catalog();
}

#[tokio::test]
async fn opencode_zen_signed_share_lists_only_the_bound_model_and_effort() {
    use crate::proxy::opencode_zen as zen;
    let _lock = zen::CATALOG_TEST_LOCK.lock().await;
    let state = catalog_test_state("zen-bound-catalog");
    configure_test_router(&state).await;
    let provider = "zen-choice";
    for (id, share, mapping) in [
        (provider, "zen-choice-share", json!({"mode":"passthrough"})),
        (
            "zen-filtered",
            "zen-filtered-share",
            catalog_allowlist(&["union-alpha"]),
        ),
    ] {
        state
            .upsert_provider_draft_command(
                crate::domain::providers::credentials::ProviderWriteDraft {
                    app: AppKind::Codex,
                    provider: serde_json::from_value(
                        json!({"id":id,"name":"Zen","settingsConfig":{"modelMapping":mapping}}),
                    )
                    .unwrap(),
                    profile_id: Some(
                        crate::domain::providers::registry::ProfileId::parse("codex.opencode_zen")
                            .unwrap(),
                    ),
                    custom_binding: None,
                    expected_revision: None,
                    client_request_id: None,
                    credential_patches: Default::default(),
                },
            )
            .await
            .unwrap()
            .unwrap();
        configure_test_share_binding(
            &state,
            share,
            AppKind::Codex,
            id.into(),
            ProviderType::OpenCodeZen,
        )
        .await;
    }
    let catalog = json!({"data":(["chat-free","union-alpha"].map(|id| json!({
        "id":id,"type":"chat","limit":{"context":200000,"output":32000},"cost":{"input":0,"output":0},"capabilities":{"tools":{"supported":true},
        "reasoning":{"supported":true,"toggle":true,"effort":["low","high"]}}
    })))});
    zen::store_catalog_payload(&catalog);
    for (model, ids, expected_efforts) in [
        (None, vec!["chat-free", "union-alpha"], vec!["low", "high"]),
        (Some("chat-free(low)"), vec!["chat-free"], vec!["low"]),
        (
            Some("union-alpha"),
            vec!["union-alpha"],
            vec!["low", "high", "none"],
        ),
        (Some("union-alpha(none)"), vec!["union-alpha"], vec!["none"]),
        (Some("chat-free(none)"), vec![], vec![]),
        (Some("chat-free(max)"), vec![], vec![]),
        (Some("removed-model"), vec![], vec![]),
    ] {
        set_catalog_policy(&state, provider, model).await;
        let list = signed_catalog_get(
            &state,
            "zen-choice-share",
            "/v1/models?app=codex",
            StatusCode::OK,
        )
        .await;
        let manifest =
            signed_catalog_get(&state, "zen-choice-share", SHARE_MENU_PATH, StatusCode::OK).await;
        assert_eq!(menu_slugs(&manifest), ids, "{model:?}");
        for entry in manifest["models"].as_array().unwrap() {
            assert_eq!(entry["context_window"], 200000);
            assert_eq!(entry["max_output_tokens"], 32000);
            if let Some(row) = list["codexCli"]["models"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == entry["slug"])
            {
                assert_eq!(entry["default_reasoning_level"], row["effort"]);
            }
        }
        let commands = if model == Some("union-alpha(none)") {
            &[][..]
        } else {
            ids.as_slice()
        };
        for (rows, expected) in [
            (&list["data"], ids.as_slice()),
            (&list["codexCli"]["models"], commands),
        ] {
            let actual: Vec<_> = rows
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["id"].as_str().unwrap())
                .collect();
            assert_eq!(actual, expected, "{model:?}");
        }
        let menu_for = |id: &Value| {
            if model.is_none() && id == "union-alpha" {
                vec!["low", "high", "none"]
            } else {
                expected_efforts.clone()
            }
        };
        for row in list["data"].as_array().unwrap() {
            assert_eq!(row["reasoningEfforts"], json!(menu_for(&row["id"])));
            assert_eq!(row["inputModalities"], json!(["text"]));
        }
        for row in manifest["models"].as_array().unwrap() {
            let levels: Vec<_> = row["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v["effort"].as_str().unwrap())
                .collect();
            assert_eq!(levels, menu_for(&row["slug"]));
        }
        assert_eq!(list["codexCli"]["fixed"], model.is_some());
    }
    let public = signed_catalog_get(
        &state,
        "zen-filtered-share",
        "/v1/models?app=codex",
        StatusCode::OK,
    )
    .await;
    assert_eq!(public["data"].as_array().unwrap().len(), 1);
    assert_eq!(public["codexCli"]["models"][0]["id"], "union-alpha");
    let menu = signed_catalog_get(
        &state,
        "zen-filtered-share",
        SHARE_MENU_PATH,
        StatusCode::OK,
    )
    .await;
    assert_eq!(menu_slugs(&menu), ["union-alpha"]);
    state
        .push_session(Session {
            token: "catalog-admin".into(),
        })
        .await;
    let management = admin_catalog(&state, "zen-filtered", StatusCode::OK).await;
    assert_eq!(management["models"].as_array().unwrap().len(), 2);
    set_catalog_policy(&state, provider, Some("chat-free(low)")).await;
    zen::store_stale_catalog_payload(&catalog);
    let stale = signed_catalog_get(
        &state,
        "zen-choice-share",
        "/v1/models?app=codex",
        StatusCode::OK,
    )
    .await;
    assert_eq!(stale["stale"], true);
    assert_eq!(stale["data"], json!([]));
    assert_eq!(stale["codexCli"]["models"], json!([]));
    signed_catalog_get(
        &state,
        "zen-choice-share",
        SHARE_MENU_PATH,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    zen::clear_catalog();
}
