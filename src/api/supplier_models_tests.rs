// Uses the same committed bindings as the Share model directory fixtures.
const SUPPLIER_PATH: &str = "/_share-router/supplier-models";

fn supplier_get() -> Request {
    let now = chrono::Utc::now().timestamp_millis();
    let nonce = uuid::Uuid::new_v4().to_string();
    let signature =
        control_signature_for_method("GET", SUPPLIER_PATH, TEST_CONTROL_SECRET, &[], now, &nonce)
            .unwrap();
    Request::builder()
        .uri(SUPPLIER_PATH)
        .header("x-ctl-installation-id", TEST_INSTALLATION_ID)
        .header("x-ctl-timestamp-ms", now)
        .header("x-ctl-nonce", nonce)
        .header(
            "x-ctl-signature",
            base64::engine::general_purpose::STANDARD.encode(signature),
        )
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn supplier_models_require_installation_signature_and_hide_both_workspaces() {
    use crate::market_lease::{Command, Grant, Operation};
    let state = catalog_test_state("supplier-control");
    configure_test_router(&state).await;
    bind_oauth_catalog(
        &state,
        AppKind::Codex,
        "private-account",
        "http://127.0.0.1:1",
        json!({"mode":"single","upstreamModel":"gpt-6.2-sol"}),
    )
    .await;
    let app = app_router(state.clone());
    let unsigned = Request::builder()
        .uri(SUPPLIER_PATH)
        .body(Body::empty())
        .unwrap();
    assert!(edge::control_read(&unsigned));
    assert_eq!(
        app.clone().oneshot(unsigned).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let mut bad = supplier_get();
    bad.headers_mut()
        .insert("x-ctl-signature", "invalid".parse().unwrap());
    assert_eq!(
        app.clone().oneshot(bad).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    let resp = app.clone().oneshot(supplier_get()).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let etag = resp.headers()[header::ETAG].clone();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["schemaVersion"], 1);
    assert_eq!(etag.to_str().unwrap(), body["revision"].to_string());
    assert_eq!(body["suppliers"][0]["familyId"], "family.openai_oauth");
    assert!(body["suppliers"][0]["models"].as_array().unwrap().len() > 1);
    assert!(!body.to_string().contains("private-account"));
    assert!(supplier_models::next_refresh(&state, now_ms() as i64)
        .await
        .is_none());
    let conditional = || {
        let mut request = supplier_get();
        request
            .headers_mut()
            .insert(header::IF_NONE_MATCH, etag.clone());
        request
    };
    let unchanged = app.clone().oneshot(conditional()).await.unwrap();
    assert_eq!(unchanged.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(unchanged.headers()[header::ETAG], etag);
    assert!(axum::body::to_bytes(unchanged.into_body(), 1)
        .await
        .unwrap()
        .is_empty());

    let owner = "owner@example.com";
    let now = chrono::Utc::now().timestamp();
    for (sequence, action) in [
        (
            1,
            Operation::List {
                owner_email: owner.into(),
            },
        ),
        (
            2,
            Operation::Begin {
                grant: Grant {
                    lease_id: "ee983484-2e81-499a-b3d4-10708cde2747".into(),
                    buyer_id: None,
                    alias: "rent-1234567890abcde12345".into(),
                    tenant_email: "tenant@example.com".into(),
                    expires_at: now + 3600,
                },
            },
        ),
    ] {
        state
            .market_workspace
            .apply(Command { sequence, action }, owner, now, true)
            .unwrap();
    }
    let leased = request_json(&state, conditional(), StatusCode::OK).await;
    assert_eq!(leased["suppliers"], json!([]));
    assert_ne!(leased["revision"], body["revision"]);
}

#[tokio::test]
async fn supplier_models_keep_only_enabled_accounts_and_no_custom_sources() {
    let state = custom_catalog_state("https://private.example.com").await;
    let before = request_json(&state, supplier_get(), StatusCode::OK).await;
    assert_eq!(before["suppliers"], json!([]));
    for (id, extra) in [("private-one", "z-model"), ("private-two", "a-model")] {
        bind_oauth_catalog(
            &state,
            AppKind::Codex,
            id,
            "http://127.0.0.1:1",
            json!({"mode":"single","upstreamModel":"gpt-6.2-sol"}),
        )
        .await;
        state
            .remember_account_catalog(
                ProviderType::CodexOAuth,
                id,
                1,
                SupplierDirectory::collect(
                    Some(123),
                    false,
                    [("gpt-6.2-sol", None, None), (extra, None, None)],
                ),
            )
            .await;
    }
    let body = request_json(&state, supplier_get(), StatusCode::OK).await;
    let rows = body["suppliers"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let ids = |row: &Value| {
        row["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(&rows[0]),
        vec![json!("a-model"), json!("gpt-6.2-sol"), json!("z-model")]
    );
    let disk = std::fs::read_to_string(state.config_dir.join("supplier-models.json")).unwrap();
    for secret in [
        "private-",
        "native-",
        "http",
        "custom",
        "token-",
        "@",
        "catalog-fixture",
    ] {
        assert!(!body.to_string().contains(secret) && !disk.contains(secret));
    }
    // The active Share has only this binding, so simulate a disabled surface in a snapshot.
    let id = "native-private-two";
    let mut providers = state.providers_snapshot().await;
    let stored = providers
        .providers
        .iter_mut()
        .find(|p| p.app == AppKind::Codex && p.provider.id == id)
        .unwrap();
    stored.provider.extra.extend([
        ("bundleId".to_string(), json!(id)),
        ("familyId".to_string(), json!("family.openai_oauth")),
        ("surfaceEnabled".to_string(), json!(false)),
        ("modelPolicyScope".to_string(), json!("per_app")),
        ("testApp".to_string(), json!("codex")),
    ]);
    providers.bundle_order.push(id.to_string());
    providers.validate_for_commit().unwrap();
    state.replace_provider_store_for_test(providers).await;
    let updated = request_json(&state, supplier_get(), StatusCode::OK).await;
    assert_eq!(
        ids(&updated["suppliers"][0]),
        vec![json!("gpt-6.2-sol"), json!("z-model")]
    );
}

#[tokio::test]
async fn supplier_models_observe_complete_single_buddy_catalog_without_an_extra_fetch() {
    use crate::domain::codebuddy::CodeBuddySite;
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let upstream=Router::new().route("/v3/config",get(move || async move {
        counter.fetch_add(1,Ordering::SeqCst);
        Json(json!({"code":0,"data":{"agents":{"cli":{"models":["default-model","deepseek-v4.1-flash-sg"]}},"models":[
            {"id":"default-model","supportsToolCall":true,"supportsReasoning":false},
            {"id":"deepseek-v4.1-flash-sg","name":"Flash","supportsToolCall":true,"supportsReasoning":false}
        ]}}))
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, upstream).await.unwrap();
    });
    let state = catalog_test_state("supplier-buddy");
    configure_test_router(&state).await;
    install_buddy_catalog_fixture(
        &state,
        ProviderType::CodeBuddyOAuth,
        AppKind::Codex,
        CodeBuddySite::Intl,
        &origin,
    )
    .await;
    set_catalog_policy(&state, "buddy-provider", Some("default-model")).await;
    let exec =
        providers::resolve_provider_execution_by_key(&state, AppKind::Codex, "buddy-provider")
            .await
            .unwrap();
    assert!(matches!(
        exec.plan.model_policy,
        crate::domain::providers::runtime::RuntimeModelPolicy::Single { .. }
    ));
    providers::fetch_provider_models_inner(&state, &exec, None)
        .await
        .unwrap();
    let response = request_json(&state, supplier_get(), StatusCode::OK).await;
    let row = &response["suppliers"][0];
    assert_eq!(row["familyId"], "family.codebuddy_oauth");
    assert_eq!(row["site"], "intl");
    assert_eq!(row["models"][0]["id"], "deepseek-v4.1-flash-sg");
    assert_eq!(row["models"][1]["id"], "default-model");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    server.abort();
}
