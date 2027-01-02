// Uses the signed Router ingress and the same committed Provider binding as inference.
const SHARE_MENU_PATH: &str = "/v1/models?client_version=0.175.0";

async fn set_catalog_policy(state: &ServerState, provider: &str, fixed: Option<&str>) {
    let provider = provider.to_owned();
    let fixed = fixed.map(str::to_owned);
    state
        .mutate_providers_immediate(move |store| {
            let mut p = store
                .providers
                .iter()
                .find(|p| p.provider.id == provider && p.app == AppKind::Codex)
                .unwrap()
                .clone();
            p.provider.settings_config["modelMapping"] = fixed.map_or_else(
                || json!({"mode":"passthrough"}),
                |m| json!({"mode":"single","upstreamModel":m}),
            );
            store.upsert_with_resource(p.app, p.provider, p.resource);
        })
        .await
        .unwrap();
}

fn catalog_allowlist(allowed: &[&str]) -> Value {
    json!({"mode":"passthrough","requestFilter":{"mode":"allowlist","models":allowed}})
}

async fn custom_catalog_state(origin: &str) -> ServerState {
    custom_catalog_with_policy(origin, json!({"mode":"single","upstreamModel":"text-a"})).await
}

async fn custom_catalog_with_policy(origin: &str, policy: Value) -> ServerState {
    use crate::domain::providers::credentials::ProviderWriteDraft;
    let state = catalog_test_state("codex-http-share");
    configure_test_router(&state).await;
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    let stored = state.upsert_provider_draft_command(ProviderWriteDraft {
        app:AppKind::Codex, provider:Provider {
            id:"custom-menu".into(), name:"Custom catalog".into(),
            settings_config:json!({"auth":{},"env":{"OPENAI_BASE_URL":format!("{origin}/v1")},"modelMapping":policy,
                "models":[{"id":"text-a","contextWindow":32768},{"id":"private-config"},{"id":"opaque-vector","type":"embedding"},{"id":"disabled","enabled":false}]}),
            meta:None,category:None,extra:Default::default() },
        profile_id:Some(ProfileId::parse("codex.custom_http").unwrap()),
        custom_binding:Some(serde_json::from_value(json!({"upstreamProtocol":"open_ai_responses","authScheme":"bearer"})).unwrap()),
        expected_revision:None,client_request_id:None,credential_patches:std::collections::BTreeMap::from([
            ("/settingsConfig/auth/OPENAI_API_KEY".into(),CredentialPatch::Replace{value:"catalog-fixture".into()})])
    }).await.unwrap().unwrap();
    configure_test_share_binding(
        &state,
        "catalog-share",
        AppKind::Codex,
        stored.provider.id,
        stored.provider_type,
    )
    .await;
    state
}

fn menu_slugs(menu: &Value) -> Vec<&str> {
    menu["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["slug"].as_str().unwrap())
        .collect()
}

async fn conditional_menu(state: &ServerState, share: &str, etag: Option<&str>) -> Response {
    conditional_menu_at(state, share, etag, "/v1/models?client_version=0.177.1").await
}

async fn conditional_menu_at(
    state: &ServerState,
    share: &str,
    etag: Option<&str>,
    path: &str,
) -> Response {
    menu_with_encoding(state, share, etag, path, None).await
}

async fn menu_with_encoding(
    state: &ServerState,
    share: &str,
    etag: Option<&str>,
    path: &str,
    encoding: Option<&str>,
) -> Response {
    let mut request = Request::builder().uri(path);
    if let Some(encoding) = encoding {
        request = request.header("accept-encoding", encoding);
    }
    if let Some(etag) = etag {
        request = request.header("if-none-match", etag);
    }
    let signed = router_ingress_request(
        request.body(Body::empty()).unwrap(),
        "conditional-menu",
        Some(share),
    )
    .await;
    app_router(state.clone()).oneshot(signed).await.unwrap()
}

async fn control_catalog_get(state: &ServerState, path: &str) -> Response {
    let now = chrono::Utc::now().timestamp_millis();
    let nonce = uuid::Uuid::new_v4().to_string();
    let signature =
        control_signature_for_method("GET", path, TEST_CONTROL_SECRET, &[], now, &nonce).unwrap();
    let req = Request::builder()
        .uri(path)
        .header("x-ctl-installation-id", TEST_INSTALLATION_ID)
        .header("x-ctl-timestamp-ms", now)
        .header("x-ctl-nonce", nonce)
        .header(
            "x-ctl-signature",
            base64::engine::general_purpose::STANDARD.encode(signature),
        )
        .body(Body::empty())
        .unwrap();
    let signed = router_ingress_request(req, "catalog-control", Some("catalog-share")).await;
    app_router(state.clone()).oneshot(signed).await.unwrap()
}

const CODEX_PROMPT: &str = include_str!("../../assets/third-party/codex-prompt.md");
const SHORT_PROMPT: &str = "You are a coding assistant.";

#[tokio::test]
async fn codex_share_catalog_http_restrictions_override_defaults_and_follow_aliases() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let upstream = Router::new().route(
        "/v1/models",
        get(|| async {
            Json(json!({"data":[
                {"id":"opaque"},
                {"id":"no-tools","supports_tools":false},
                {"id":"no-params","supported_parameters":["temperature"]},
                {"id":"no-shell","supports_tools":true,"shell_type":"disabled"},
                {"id":"no-image","architecture":{"modality":"text->text"}},
                {"id":"vision-off","supports_images":false},
                {"id":"text-only","input_modalities":["text"],"context_window":8192,
                 "capabilities":{"reasoningEfforts":["low","high"],"reasoningDefault":"high"}}
            ]}))
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let state = custom_catalog_with_policy(&origin, json!({"mode":"passthrough"})).await;
    // Explicit passthrough deliberately ignores stale legacy mappings. Exercise
    // the compatibility reader with a legacy settings snapshot on the same plan.
    let store = state.providers_snapshot().await;
    let stored = store
        .providers
        .iter()
        .find(|p| p.provider.id == "custom-menu")
        .unwrap()
        .clone();
    let mut execution = proxy::provider_ops::ProviderExecution::from_store(&store, stored).unwrap();
    execution.stored.provider.settings_config["modelMapping"] =
        json!({"mappings":{"alias":"opaque","restricted":"no-shell"}});
    let response = models::codex_share_manifest(
        &state,
        &execution,
        models::codex::CatalogView::Cli,
        HeaderMap::new(),
    )
    .await
    .unwrap();
    let menu: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 256 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let find = |id: &str| {
        menu["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["slug"] == id)
            .unwrap()
    };
    for id in ["opaque", "alias"] {
        assert_eq!(find(id)["shell_type"], "shell_command");
        assert_eq!(find(id)["context_window"], 272000);
        assert_eq!(find(id)["input_modalities"], json!(["text", "image"]));
        assert_eq!(find(id)["base_instructions"], CODEX_PROMPT);
    }
    for id in ["no-tools", "no-params", "no-shell", "restricted"] {
        assert_eq!(find(id)["shell_type"], "disabled");
        assert_eq!(find(id)["base_instructions"], SHORT_PROMPT);
    }
    for id in ["no-image", "vision-off"] {
        assert_eq!(find(id)["input_modalities"], json!(["text"]));
    }
    let text = find("text-only");
    assert_eq!(text["input_modalities"], json!(["text"]));
    assert_eq!(text["context_window"], 8192);
    assert_eq!(text["default_reasoning_level"], "high");
    assert_eq!(text["supported_reasoning_levels"][0]["effort"], "low");
    assert_eq!(text["base_instructions"], CODEX_PROMPT);
    let sdk = signed_catalog_get(&state, "catalog-share", "/v1/models", StatusCode::OK).await;
    let opaque = sdk["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "opaque")
        .unwrap();
    for key in [
        "supportsTools",
        "inputModalities",
        "contextWindow",
        "base_instructions",
    ] {
        assert!(opaque[key].is_null());
    }
    server.abort();
}

#[tokio::test]
async fn codex_share_catalog_large_cli_gzip_and_compact_router() {
    use std::io::Read;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let count = Arc::new(AtomicUsize::new(600));
    let current = count.clone();
    let upstream = Router::new().route(
        "/v1/models",
        get(move || {
            let count = current.load(Ordering::SeqCst);
            async move {
                let models = (0..count)
                    .map(|i| json!({"id":format!("model-{i:03}")}))
                    .collect::<Vec<_>>();
                Json(json!({"data":models}))
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let state = custom_catalog_with_policy(&origin, json!({"mode":"passthrough"})).await;
    let share = "catalog-share";
    let plain = conditional_menu_at(&state, share, None, SHARE_MENU_PATH).await;
    assert_eq!(plain.status(), StatusCode::OK);
    assert!(plain.headers().get("content-encoding").is_none());
    assert_eq!(plain.headers()["vary"], "Accept-Encoding");
    let tag = plain.headers()["etag"].to_str().unwrap().to_owned();
    let bytes = axum::body::to_bytes(plain.into_body(), 7 * 1024 * 1024)
        .await
        .unwrap();
    let menu: Value = serde_json::from_slice(&bytes).unwrap();
    let rows = menu["models"].as_array().unwrap();
    assert_eq!(rows.len(), 600);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["slug"], format!("model-{i:03}"));
        assert_eq!(row["shell_type"], "shell_command");
        assert_eq!(row["context_window"], 272000);
        assert!(row.get("max_context_window").is_none());
        assert!(row.get("auto_compact_token_limit").is_none());
        assert_eq!(row["input_modalities"], json!(["text", "image"]));
    }
    let full = rows
        .iter()
        .take_while(|r| r["base_instructions"] == CODEX_PROMPT)
        .count();
    assert!((300..600).contains(&full));
    assert!(rows[full..]
        .iter()
        .all(|r| r["base_instructions"] == SHORT_PROMPT));
    drop(menu);
    let gzip = Some("zstd,gzip");
    let encoded = menu_with_encoding(&state, share, None, SHARE_MENU_PATH, gzip).await;
    assert_eq!(encoded.status(), StatusCode::OK);
    assert_eq!(encoded.headers()["content-encoding"], "gzip");
    assert_eq!(encoded.headers()["vary"], "Accept-Encoding");
    assert_eq!(encoded.headers()["etag"], tag.as_str());
    let compressed = axum::body::to_bytes(encoded.into_body(), 128 * 1024)
        .await
        .unwrap();
    let mut decoded = Vec::new();
    flate2::read::GzDecoder::new(&compressed[..])
        .read_to_end(&mut decoded)
        .unwrap();
    assert_eq!(decoded.as_slice(), bytes.as_ref());
    let cached = menu_with_encoding(&state, share, Some(&tag), SHARE_MENU_PATH, gzip).await;
    assert_eq!(cached.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(cached.headers()["vary"], "Accept-Encoding");
    assert_eq!(cached.headers()["etag"], tag.as_str());
    assert!(axum::body::to_bytes(cached.into_body(), 0)
        .await
        .unwrap()
        .is_empty());
    let identity = menu_with_encoding(&state, share, None, SHARE_MENU_PATH, Some("gzip;q=0")).await;
    assert!(identity.headers().get("content-encoding").is_none());
    assert_eq!(identity.headers()["etag"], tag.as_str());
    drop(identity);
    let runtime =
        control_catalog_get(&state, "/_share-router/share-runtime?shareId=catalog-share").await;
    let scope = runtime.headers()["x-tokenswitch-catalog-scope"]
        .to_str()
        .unwrap();
    let path = format!("/_share-router/model-catalog?shareId=catalog-share&app=codex&providerId=custom-menu&version=0.177.0&scope={scope}");
    for size in [300, 600] {
        count.store(size, Ordering::SeqCst);
        let control = control_catalog_get(&state, &path).await;
        assert_eq!(control.status(), StatusCode::OK);
        let data = axum::body::to_bytes(control.into_body(), 2 * 1024 * 1024)
            .await
            .unwrap();
        assert!(data.len() <= 1536 * 1024);
        let compact: Value = serde_json::from_slice(&data).unwrap();
        let rows = compact["models"].as_array().unwrap();
        assert_eq!(rows.len(), size);
        let full = rows
            .iter()
            .take_while(|r| r["base_instructions"] == CODEX_PROMPT)
            .count();
        assert!((1..size).contains(&full));
        assert!(rows[full..]
            .iter()
            .all(|r| r["base_instructions"] == SHORT_PROMPT));
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row["slug"], format!("model-{i:03}"));
            assert_eq!(row["shell_type"], "shell_command");
            assert!(row.get("context_window").is_none());
            assert_eq!(row["max_context_window"], 272000);
            assert!(row.get("auto_compact_token_limit").is_none());
            assert!(row.get("input_modalities").is_none());
        }
    }
    server.abort();
}

#[tokio::test]
async fn codex_share_catalog_tracks_policy_pagination_and_real_responses_target() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let posts = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = posts.clone();
    let mode = Arc::new(AtomicUsize::new(0));
    let current = mode.clone();
    let upstream = Router::new()
        .route("/v1/models", get(move |headers: HeaderMap, Query(params): Query<std::collections::HashMap<String,String>>| {
            let mode = current.load(Ordering::SeqCst);
            async move {
                assert_eq!(headers["authorization"], "Bearer catalog-fixture");
                let second = params.contains_key("after");
                if mode == 1 { return Json(json!({"data":[]})).into_response(); }
                if mode == 2 || mode == 3 && second { return StatusCode::NOT_FOUND.into_response(); }
                if mode == 4 { return StatusCode::FORBIDDEN.into_response(); }
                if mode == 5 {
                    return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "7")]).into_response();
                }
                if mode == 6 { return Json(json!({"data":"incomplete"})).into_response(); }
                if mode == 7 { return StatusCode::UNAUTHORIZED.into_response(); }
                if second {
                    assert_eq!(params["after"], "next +/");
                    Json(json!({"data":[{"id":"text-b","architecture":{"input_modalities":["text","image"],"output_modalities":["text"]},"supported_parameters":["tools"]},
                        {"id":"opaque-unknown"},{"id":"opaque-vector"},{"id":"gpt-3.5-turbo-instruct"},{"id":"gpt-4o-realtime-preview"}]})).into_response()
                } else {
                    Json(json!({"data":[{"id":"text-a"},{"id":"gpt-5-image-only","architecture":{"output_modalities":["image"]}},
                        {"id":"private-config","model_type":"embedding"}],"has_more":true,"last_id":"next +/"})).into_response()
                }
            }
        }))
        .route("/v1/responses", post(move |Json(body):Json<Value>| {
            let observed = recorded.clone();
            async move {
                let model = body["model"].as_str().unwrap();
                observed.lock().unwrap().push(model.to_string());
                Json(json!({"id":"resp_fixture","object":"response","status":"completed","model":model,"output":[
                    {"type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"OK","annotations":[]}]}],
                    "usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}))
            }
        }));
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let state = custom_catalog_state(&origin).await;
    let runtime =
        control_catalog_get(&state, "/_share-router/share-runtime?shareId=catalog-share").await;
    assert_eq!(runtime.status(), StatusCode::OK);
    let scope = runtime.headers()["x-tokenswitch-catalog-scope"]
        .to_str()
        .unwrap();
    let path = format!("/_share-router/model-catalog?shareId=catalog-share&app=codex&providerId=custom-menu&version=0.177.0&scope={scope}");
    let control = control_catalog_get(&state, &path).await;
    assert_eq!(control.status(), StatusCode::OK);
    assert_eq!(control.headers()["x-tokenswitch-catalog-scope"], scope);
    let catalog: Value = serde_json::from_slice(
        &axum::body::to_bytes(control.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(menu_slugs(&catalog), ["text-a"]);
    assert_eq!(catalog["models"][0]["base_instructions"], CODEX_PROMPT);
    assert_eq!(catalog["models"][0]["context_window"], 32768);
    assert!(catalog["models"][0].get("input_modalities").is_none());
    assert!(catalog["models"][0].get("max_context_window").is_none());
    assert!(catalog["models"][0]
        .get("auto_compact_token_limit")
        .is_none());
    assert_eq!(
        control_catalog_get(&state, &path.replace(scope, "obsolete"))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let first = conditional_menu(&state, "catalog-share", None).await;
    assert_eq!(first.status(), StatusCode::OK);
    let tag = first.headers()["etag"].to_str().unwrap().to_owned();
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(first.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(menu_slugs(&body), ["text-a"]);
    assert_eq!(body["models"][0]["context_window"], 32768);
    assert_eq!(
        body["models"][0]["input_modalities"],
        json!(["text", "image"])
    );
    assert_eq!(body["models"][0]["shell_type"], "shell_command");
    assert!(body["models"][0].get("use_responses_lite").is_none());
    assert_eq!(
        conditional_menu(&state, "catalog-share", Some(&tag))
            .await
            .status(),
        StatusCode::NOT_MODIFIED
    );
    set_catalog_policy(&state, "custom-menu", None).await;
    let fresh = conditional_menu(&state, "catalog-share", Some(&tag)).await;
    assert_eq!(fresh.status(), StatusCode::OK);
    let menu: Value = serde_json::from_slice(
        &axum::body::to_bytes(fresh.into_body(), 128 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(menu_slugs(&menu), ["opaque-unknown", "text-a", "text-b"]);
    let by_slug = |id: &str| {
        menu["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["slug"] == id)
            .unwrap()
    };
    assert_eq!(by_slug("opaque-unknown")["shell_type"], "shell_command");
    assert_eq!(
        by_slug("opaque-unknown")["description"],
        "Model ID only. Capabilities unverified."
    );
    assert_eq!(by_slug("opaque-unknown")["context_window"], 272000);
    assert_eq!(by_slug("text-b")["shell_type"], "shell_command");
    for row in menu["models"].as_array().unwrap() {
        assert_eq!(row["input_modalities"], json!(["text", "image"]));
        assert_eq!(row["base_instructions"], CODEX_PROMPT);
    }
    assert_eq!(
        by_slug("text-b")["input_modalities"],
        json!(["text", "image"])
    );
    assert!(posts.lock().unwrap().is_empty());
    let request = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"model":"text-b","input":"hello","stream":false}).to_string(),
        ))
        .unwrap();
    let signed = router_ingress_request(request, "select-b", Some("catalog-share")).await;
    let generated = request_json(&state, signed, StatusCode::OK).await;
    assert_eq!(generated["status"], "completed");
    assert_eq!(*posts.lock().unwrap(), ["text-b"]);
    let filtered = custom_catalog_with_policy(&origin, catalog_allowlist(&["text-b"])).await;
    assert_eq!(
        menu_slugs(
            &signed_catalog_get(&filtered, "catalog-share", SHARE_MENU_PATH, StatusCode::OK).await
        ),
        ["text-b"]
    );
    mode.store(2, Ordering::SeqCst);
    let fallback =
        signed_catalog_get(&state, "catalog-share", SHARE_MENU_PATH, StatusCode::OK).await;
    assert_eq!(fallback["source"], "configured");
    assert_eq!(menu_slugs(&fallback), ["private-config", "text-a"]);
    set_catalog_policy(&state, "custom-menu", Some("text-b")).await;
    assert_eq!(
        menu_slugs(
            &signed_catalog_get(&state, "catalog-share", SHARE_MENU_PATH, StatusCode::OK).await
        ),
        ["text-b"]
    );
    mode.store(1, Ordering::SeqCst);
    assert!(menu_slugs(
        &signed_catalog_get(&state, "catalog-share", SHARE_MENU_PATH, StatusCode::OK).await
    )
    .is_empty());
    for (scenario, status) in [
        (3, StatusCode::BAD_GATEWAY),
        (4, StatusCode::FORBIDDEN),
        (6, StatusCode::BAD_GATEWAY),
    ] {
        mode.store(scenario, Ordering::SeqCst);
        signed_catalog_get(&state, "catalog-share", SHARE_MENU_PATH, status).await;
    }
    mode.store(5, Ordering::SeqCst);
    let limited = conditional_menu(&state, "catalog-share", None).await;
    assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited.headers()["retry-after"], "7");
    mode.store(7, Ordering::SeqCst);
    signed_catalog_get(
        &state,
        "catalog-share",
        SHARE_MENU_PATH,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    state
        .push_session(Session {
            token: "catalog-admin".into(),
        })
        .await;
    let admin = admin_catalog(&state, "custom-menu", StatusCode::BAD_GATEWAY).await;
    assert!(admin["error"]
        .as_str()
        .unwrap()
        .contains("upstream returned HTTP 401"));
    mode.store(0, Ordering::SeqCst);
    assert_eq!(
        admin_catalog(&state, "custom-menu", StatusCode::OK).await["ok"],
        true
    );
    assert_eq!(posts.lock().unwrap().len(), 1);
    server.abort();
}

#[tokio::test]
async fn codex_share_catalog_rechecks_access_after_slow_discovery() {
    for revoke in [false, true] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let state =
            custom_catalog_state(&format!("http://{}", listener.local_addr().unwrap())).await;
        let started = Arc::new(tokio::sync::Notify::new());
        let finish = Arc::new(tokio::sync::Notify::new());
        let (ready, release) = (started.clone(), finish.clone());
        let upstream = Router::new().route(
            "/v1/models",
            get(move || {
                let (ready, release) = (ready.clone(), release.clone());
                async move {
                    ready.notify_one();
                    release.notified().await;
                    Json(json!({"data":[{"id":"text-a"}]}))
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let wait_for = if revoke {
            StatusCode::FORBIDDEN
        } else {
            StatusCode::CONFLICT
        };
        let requesting = state.clone();
        let request =
            tokio::spawn(async move { conditional_menu(&requesting, "catalog-share", None).await });
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .unwrap();
        if revoke {
            state
                .mutate_shares_immediate(|shares| {
                    let share = shares
                        .shares
                        .iter_mut()
                        .find(|s| s.id == "catalog-share")
                        .unwrap();
                    share.free_access = false;
                    share.user_grants.clear();
                })
                .await
                .unwrap();
        } else {
            set_catalog_policy(&state, "custom-menu", Some("replacement")).await;
        }
        finish.notify_one();
        let response = request.await.unwrap();
        assert_eq!(response.status(), wait_for);
        assert!(response.headers().get("etag").is_none());
        server.abort();
    }
}

async fn openai_api_catalog_state() -> ServerState {
    use crate::domain::providers::credentials::ProviderWriteDraft;
    let state = catalog_test_state("openai-api-picker");
    configure_test_router(&state).await;
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    let stored = state
        .upsert_provider_draft_command(ProviderWriteDraft {
            app: AppKind::Codex,
            provider: Provider {
                id: "openai-menu".into(),
                name: "API key".into(),
                settings_config: json!({
                    "modelMapping":{"mode":"passthrough"},
                    "models":[
                        "gpt-5.6-sol",
                        {"id":"gpt-5.5-pro","capabilities":{"reasoningEfforts":["medium","xhigh"],"tools":false}}
                    ]
                }),
                meta: None,
                category: None,
                extra: Default::default(),
            },
            profile_id: Some(ProfileId::parse("codex.openai_api_key").unwrap()),
            custom_binding: None,
            expected_revision: None,
            client_request_id: None,
            credential_patches: std::collections::BTreeMap::from([(
                "/settingsConfig/apiKey".into(),
                CredentialPatch::Replace {
                    value: "catalog-fixture".into(),
                },
            )]),
        })
        .await
        .unwrap()
        .unwrap();
    configure_test_share_binding(
        &state,
        "api-menu",
        AppKind::Codex,
        stored.provider.id,
        stored.provider_type,
    )
    .await;
    state
}

async fn set_openai_catalog_test_origin(state: &ServerState, origin: &str) {
    assert!(origin.starts_with("http://127.0.0.1:"));
    let mut providers = state.providers_snapshot().await;
    let mut plan = providers
        .runtime_plan(AppKind::Codex, "openai-menu")
        .unwrap()
        .as_ref()
        .clone();
    plan.endpoint = origin.to_owned();
    Arc::make_mut(&mut providers.runtime_index).insert_plan_for_test(plan);
    state.replace_provider_store_for_test(providers).await;
}

#[tokio::test]
async fn codex_share_catalog_openai_api_picker_uses_the_public_responses_contract() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let upstream = Router::new().route(
        "/v1/models",
        get(|| async {
            Json(json!({"object":"list","data":[
                {"id":"gpt-6.3-astra","object":"model","owned_by":"openai"},
                {"id":"gpt-6.3-astra-preview","object":"model","owned_by":"openai"},
                {"id":"gpt-5.5-pro-2026-04-23","supportsTools":false},
                {"id":"gpt-6.2-sol"},
                {"id":"gpt-6.1-terra"},
                {"id":"gpt-5.4-mini"},
                {"id":"gpt-6.2-astra-healthcare"},
                {"id":"gpt-4o","capabilities":{"reasoningEfforts":["high"]}},
                {"id":"gpt-5-search-api"},
                {"id":"gpt-5-search-api-2025-10-14"}
            ]}))
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let state = openai_api_catalog_state().await;
    for fixed in [false, true] {
        if fixed {
            set_catalog_policy(&state, "openai-menu", Some("gpt-6.3-astra")).await;
        }
        set_openai_catalog_test_origin(&state, &origin).await;
        let menu = signed_catalog_get(&state, "api-menu", SHARE_MENU_PATH, StatusCode::OK).await;
        let rows = menu["models"].as_array().unwrap();
        assert_eq!(rows.len(), if fixed { 1 } else { 7 });
        let find = |id: &str| rows.iter().find(|r| r["slug"] == id).unwrap();
        let astra = find("gpt-6.3-astra");
        assert_eq!(astra["slug"], "gpt-6.3-astra");
        assert_eq!(astra["shell_type"], "shell_command");
        assert_eq!(astra["input_modalities"], json!(["text", "image", "audio"]));
        assert_eq!(astra["context_window"], 1_050_000);
        assert_eq!(astra["max_output_tokens"], 128_000);
        assert_eq!(astra["apply_patch_tool_type"], "freeform");
        assert!(!menu_slugs(&menu).contains(&"gpt-5.5-pro-2026-04-23"));
        assert_eq!(astra["default_reasoning_level"], "low");
        assert_eq!(
            astra["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v["effort"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["low", "medium", "high", "xhigh", "max"]
        );
        assert!(astra.get("use_responses_lite").is_none());
        if !fixed {
            // A bound passthrough SDK list uses the same live IDs. It can still
            // describe a non-streaming target the CLI cannot use.
            let plain = signed_catalog_get(&state, "api-menu", "/v1/models", StatusCode::OK).await;
            let data = plain["data"].as_array().unwrap();
            let sdk = |id: &str| data.iter().find(|row| row["id"] == id).unwrap();
            assert!(!data
                .iter()
                .any(|r| r["id"] == "gpt-5.6-sol" || r["id"] == "gpt-5.5-pro"));
            assert_eq!(sdk("gpt-6.3-astra")["supportsTools"], true);
            assert_eq!(sdk("gpt-6.3-astra")["defaultReasoningEffort"], "low");
            assert_eq!(
                sdk("gpt-6.3-astra")["reasoningEfforts"],
                json!(["low", "medium", "high", "xhigh", "max"])
            );
            assert_eq!(sdk("gpt-6.3-astra")["contextWindow"], 1_050_000);
            assert_eq!(sdk("gpt-5.5-pro-2026-04-23")["supportsTools"], false);
            for (id, default, first, last) in [
                ("gpt-6.2-sol", "low", "low", "max"),
                ("gpt-6.1-terra", "medium", "none", "max"),
                ("gpt-5.4-mini", "none", "none", "xhigh"),
            ] {
                let row = find(id);
                assert_eq!(row["default_reasoning_level"], default);
                assert_eq!(row["shell_type"], "shell_command");
                let levels = row["supported_reasoning_levels"].as_array().unwrap();
                assert_eq!(levels.first().unwrap()["effort"], first);
                assert_eq!(levels.last().unwrap()["effort"], last);
            }
            assert_eq!(find("gpt-4o")["shell_type"], "shell_command");
            for id in ["gpt-6.3-astra-preview", "gpt-6.2-astra-healthcare"] {
                assert_eq!(find(id)["shell_type"], "shell_command");
                assert_eq!(find(id)["base_instructions"], CODEX_PROMPT);
                assert_eq!(find(id)["input_modalities"], json!(["text", "image"]));
                assert_eq!(find(id)["context_window"], 272000);
            }
            for id in [
                "gpt-4o",
                "gpt-6.3-astra-preview",
                "gpt-6.2-astra-healthcare",
            ] {
                assert_eq!(find(id)["supported_reasoning_levels"], json!([]));
                assert!(find(id)["default_reasoning_level"].is_null());
            }
            assert!(!menu_slugs(&menu)
                .iter()
                .any(|id| id.starts_with("gpt-5-search-api")));
        }
    }
    let custom = custom_catalog_with_policy(&origin, json!({"mode":"passthrough"})).await;
    let menu = signed_catalog_get(&custom, "catalog-share", SHARE_MENU_PATH, StatusCode::OK).await;
    let astra = menu["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["slug"] == "gpt-6.3-astra")
        .unwrap();
    assert_eq!(astra["supported_reasoning_levels"], json!([]));
    assert_eq!(astra["shell_type"], "shell_command");
    assert!(astra["default_reasoning_level"].is_null());
    assert!(menu_slugs(&menu).contains(&"gpt-5-search-api"));
    server.abort();
}

#[tokio::test]
async fn codex_share_catalog_devin_fixed_uid_advertises_only_the_executed_effort() {
    let state = catalog_test_state("fixed-devin-uid");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture_with_settings(
        &state,
        &origin,
        json!({"modelMapping":{"mode":"single","upstreamModel":"swe-2-high"}}),
    )
    .await;
    let menu =
        signed_catalog_get(&state, "share-devin-codex", SHARE_MENU_PATH, StatusCode::OK).await;
    assert_eq!(menu_slugs(&menu), ["devin/swe-2"]);
    assert_eq!(
        menu["models"][0]["supported_reasoning_levels"],
        json!([{"effort":"high","description":"high"}])
    );
    assert_eq!(menu["models"][0]["default_reasoning_level"], "high");
    assert!(upstream.requests.lock().unwrap().is_empty());
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","input":"hello","reasoning":{"effort":"low"}}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        upstream.requests.lock().unwrap().last().unwrap().model_uid,
        "swe-2-high"
    );
    server.abort();
}

async fn bind_oauth_catalog(state: &ServerState, app: AppKind, id: &str, url: &str, policy: Value) {
    let account = serde_json::from_value(json!({
        "id": id, "providerType":"codex_oauth", "accessToken":format!("token-{id}"), "tokenType":"Bearer",
        "raw":{"testCodexModelsUrl":url},
        "profile":{"verifiedOpenAiClaims":{"subject":format!("sub-{id}"),"chatgpt_account_id":id},"codexWorkspaceProvenance":{"workspaceId":id,"source":"fixture"}}
    })).unwrap();
    state
        .mutate_accounts_immediate(move |accounts| accounts.upsert(account))
        .await
        .unwrap();
    let provider = format!("native-{id}");
    let record = serde_json::from_value(json!({"id":provider,"name":provider,"settingsConfig":{"testCodexModelsUrl":url,"modelMapping":policy},
        "meta":{"providerType":"codex_oauth","authBinding":{"source":"managed_account","authProvider":"codex_oauth","accountId":id,"authIdentityGeneration":1}}})).unwrap();
    state
        .mutate_providers_immediate(move |store| {
            store.upsert_with_resource(
                app,
                record,
                crate::domain::providers::store::ProviderResourceMetadata {
                    profile_id: Some(
                        ProfileId::parse(format!("{}.openai_oauth", app.as_str())).unwrap(),
                    ),
                    profile_schema_revision: Some(1),
                    revision: 1,
                    ..Default::default()
                },
            )
        })
        .await
        .unwrap();
    configure_test_share_binding(state, id, app, provider, ProviderType::CodexOAuth).await;
}

#[tokio::test]
async fn codex_image_tunnel_requires_admin_and_one_confirmation_per_generation() {
    const PROVIDER: &str = "native-image-test";
    const PATH: &str = "/web-api/invoke/test_codex_image";
    let state = catalog_test_state("image-test");
    configure_test_router(&state).await;
    let mut config = state.config_snapshot().await;
    config.router.url = Some("https://router.test/login?private=1#fragment".into());
    state.replace_config(config).await.unwrap();
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let models = get(|| async {
        Json(json!({"models":[
            {"slug":"gpt-6.2-sol"}, {"slug":"gpt-5.6-luna"},
            {"slug":"hidden","visibility":"hide"}, {"slug":"gpt-image-2"}
        ]}))
    });
    let images = post({
        let hits = hits.clone();
        move || async move {
            hits.fetch_add(1, Ordering::SeqCst);
            Json(
                json!({"data":[{"b64_json":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="}]}),
            )
        }
    });
    let upstream = Router::new().route("/models", models).fallback(images);
    let server = tokio::spawn(axum::serve(listener, upstream).into_future());
    bind_oauth_catalog(
        &state,
        AppKind::Codex,
        "image-test",
        &format!("{origin}/models"),
        json!({"mode":"passthrough"}),
    )
    .await;
    state
        .override_provider_runtime_endpoint_for_test(AppKind::Codex, PROVIDER, origin)
        .await
        .unwrap();
    let request = |args: Value| {
        Request::builder()
            .method(Method::POST)
            .uri(PATH)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(args.to_string()))
            .unwrap()
    };
    let invoke = |args: Value, expected| {
        let app = app_router(state.clone());
        let mut req = request(args.clone());
        if args.get("mode").is_none() && args.get("providerId").is_some() {
            *req.uri_mut() = "/web-api/invoke/get_codex_image_models".parse().unwrap();
        }
        async move {
            let signed = signed_catalog_request(
                req,
                &unique_test_ingress_request_id("image-test"),
                None,
                crate::clients::router::ingress::SIGNATURE_VERSION_V2,
                chrono::Utc::now().timestamp_millis(),
                "client.router.test",
                "owner@example.com",
            )
            .await;
            let response = app.oneshot(signed).await.unwrap();
            let status = response.status();
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            let bytes = axum::body::to_bytes(response.into_body(), 16384)
                .await
                .unwrap();
            assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };
    let mut catalog = request(json!({"providerId": PROVIDER}));
    *catalog.uri_mut() = "/web-api/invoke/get_codex_image_models".parse().unwrap();
    request_json(&state, catalog, StatusCode::UNAUTHORIZED).await;
    let mut args = json!({"providerId":PROVIDER,"mode":"images"});
    request_json(&state, request(args.clone()), StatusCode::UNAUTHORIZED).await;
    let share =
        router_ingress_request(request(args.clone()), "image-share", Some("image-test")).await;
    request_json(&state, share, StatusCode::UNAUTHORIZED).await;
    invoke(json!({"mode":"chat"}), StatusCode::BAD_REQUEST).await;
    invoke(
        json!({"providerId":PROVIDER,"mode":"images","run":true}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let menu = invoke(
        json!({"providerId":PROVIDER, "expectedRevision":1}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(menu["preferred"], "gpt-6.2-sol");
    assert_eq!(menu["models"].as_array().unwrap().len(), 2);
    let mut chat = json!({"providerId":PROVIDER,"mode":"chat","chatModel":"gpt-5.6-luna"});
    let mut candidate =
        json!({"providerId":PROVIDER,"mode":"images","imageModel":"gpt-image-2.6-flare"});
    let checked = invoke(candidate.clone(), StatusCode::OK).await;
    assert_eq!(checked["imageModel"], "gpt-image-2.6-flare");
    candidate["ticket"] = checked["ticket"].clone();
    candidate["imageModel"] = json!("gpt-image-2.6-sunburst");
    invoke(candidate, StatusCode::CONFLICT).await;
    invoke(
        json!({"providerId":PROVIDER,"mode":"images","imageModel":"gpt-image-2.6-unknown"}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    let info = invoke(chat.clone(), StatusCode::OK).await;
    assert_eq!(info["model"], "gpt-5.6-luna");
    assert_eq!(info["ticketTtlMs"], 120000);
    assert_eq!(info["routerUrl"], "https://router.test");
    chat["ticket"] = info["ticket"].clone();
    chat["chatModel"] = json!("gpt-6.2-sol");
    invoke(chat.clone(), StatusCode::CONFLICT).await;
    chat["chatModel"] = json!("gpt-5.6-luna");
    invoke(chat, StatusCode::CONFLICT).await;
    invoke(
        json!({"providerId":PROVIDER,"mode":"chat","expectedRevision":2}),
        StatusCode::CONFLICT,
    )
    .await;
    for invalid in [
        "hidden",
        "not-in-catalog",
        "gpt-image-2",
        "gpt-6.2-sol@low",
        "gpt-6.2-sol#high",
    ] {
        invoke(
            json!({"providerId":PROVIDER,"mode":"chat","chatModel":invalid}),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    invoke(
        json!({"providerId":PROVIDER,"mode":"images","chatModel":"gpt-6.2-sol"}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    for mode in ["images-bridge", "chat", "images"] {
        let info = invoke(json!({"providerId":PROVIDER,"mode":mode}), StatusCode::OK).await;
        assert_eq!(info["mode"], mode);
        assert!(info["ticket"].is_string());
        assert!(info.get("preview").is_none());
        args["ticket"] = info["ticket"].clone();
        if mode != "images" {
            invoke(args.clone(), StatusCode::CONFLICT).await;
        }
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    let result = invoke(args.clone(), StatusCode::OK).await;
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["width"], 1);
    let history = invoke(
        json!({"providerId":PROVIDER,"expectedRevision":1,"historyOnly":true}),
        StatusCode::OK,
    )
    .await;
    let rows = history["history"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{history}");
    assert_eq!(rows[0]["requestId"], result["requestId"]);
    assert_eq!(rows[0]["mode"], "images");
    assert_eq!(rows[0]["status"], "completed");
    assert!(history.get("models").is_none());
    assert!(!history.to_string().contains("iVBOR"));
    invoke(args, StatusCode::CONFLICT).await;
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn codex63_signed_discovery_uses_only_visible_account_rows_and_exact_slugs() {
    let state = catalog_test_state("astra63-share-catalog");
    configure_test_router(&state).await;
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let requests = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/models", listener.local_addr().unwrap());
    let route = get({
        let (started, release, requests) = (started.clone(), release.clone(), requests.clone());
        move |headers: HeaderMap,
              Query(params): Query<std::collections::HashMap<String, String>>| {
            let (started, release, requests) = (started.clone(), release.clone(), requests.clone());
            async move {
                let account = headers["chatgpt-account-id"].to_str().unwrap();
                let version = crate::codex_identity::configured_version();
                assert_eq!(headers["authorization"], format!("Bearer token-{account}"));
                assert_eq!(headers["version"], version.as_str());
                assert_eq!(params["client_version"], version);
                assert!(headers["user-agent"]
                    .to_str()
                    .unwrap()
                    .contains(&format!("/{version} ")));
                requests.fetch_add(1, Ordering::SeqCst);
                match account {
                    "empty" => return Json(json!({"models":[]})).into_response(),
                    "malformed" => {
                        return Json(json!({"models":[{"slug":"old"},{"slug":"OLD"}]}))
                            .into_response()
                    }
                    "forbidden" => return StatusCode::FORBIDDEN.into_response(),
                    "limited" => return StatusCode::TOO_MANY_REQUESTS.into_response(),
                    "revoked" | "replaced" => {
                        started.notify_one();
                        release.notified().await;
                    }
                    _ => {}
                }
                Json(json!({"models":[
                    {"slug":"gpt-6.3-astra","display_name":"Astra","input_modalities":["text","image","audio"],"default_reasoning_level":"medium",
                     "context_window":272000,"max_context_window":872000,"base_instructions":"private instructions","model_messages":{"persistent_instructions":"private persistent","persistent_turn_budget":{"budget_seconds":600}},"supported_reasoning_levels":[{"effort":"max"},{"effort":"persistent"}]},
                    {"slug":"gpt-5.5","display_name":"Astra","input_modalities":["text"],"supported_reasoning_levels":[]},
                    {"slug":"hidden","visibility":"hide"},{"slug":"audio-only","input_modalities":["audio"]}
                ]})).into_response()
            }
        }
    });
    let upstream = Router::new().route("/models", route);
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    for (account, app, policy) in [
        ("visible", AppKind::Codex, json!({"mode":"passthrough"})),
        (
            "filtered",
            AppKind::Claude,
            catalog_allowlist(&["gpt-6.3-astra"]),
        ),
        (
            "alias",
            AppKind::Codex,
            json!({"mode":"single","upstreamModel":"Astra"}),
        ),
        (
            "empty",
            AppKind::Codex,
            json!({"mode":"single","upstreamModel":"gpt-6.3-astra"}),
        ),
        ("malformed", AppKind::Codex, json!({"mode":"passthrough"})),
        ("forbidden", AppKind::Codex, json!({"mode":"passthrough"})),
        ("limited", AppKind::Codex, json!({"mode":"passthrough"})),
        ("revoked", AppKind::Codex, json!({"mode":"passthrough"})),
        ("replaced", AppKind::Codex, json!({"mode":"passthrough"})),
    ] {
        bind_oauth_catalog(&state, app, account, &url, policy).await;
    }
    let plain = signed_catalog_get(&state, "visible", "/v1/models", StatusCode::OK).await;
    let models = plain["data"].as_array().unwrap();
    assert_eq!(
        models
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["gpt-5.5", "gpt-6.3-astra"]
    );
    assert_eq!(models[0]["reasoningEfforts"], json!([]));
    let astra = &models[1];
    assert_eq!(astra["contextWindow"], 272000);
    assert_eq!(astra["maxModeContextWindow"], 872000);
    assert_eq!(astra["inputModalities"], json!(["text", "image", "audio"]));
    assert_eq!(astra["reasoningEfforts"], json!(["max", "persistent"]));
    assert_eq!(astra["upstreamDefaultReasoningEffort"], "medium");
    assert!(astra.get("maxOutputTokens").is_none() && astra.get("base_instructions").is_none());
    signed_catalog_get(&state, "visible", "/v1/models", StatusCode::OK).await;
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    let claude =
        signed_catalog_get(&state, "filtered", "/v1/models?app=claude", StatusCode::OK).await;
    assert_eq!(claude["data"].as_array().unwrap().len(), 1);
    assert_eq!(claude["data"][0]["id"], "gpt-6.3-astra");
    for account in ["empty", "alias"] {
        assert_eq!(
            signed_catalog_get(&state, account, "/v1/models", StatusCode::OK).await["data"],
            json!([])
        );
    }
    for (account, status) in [
        ("malformed", StatusCode::BAD_GATEWAY),
        ("forbidden", StatusCode::FORBIDDEN),
        ("limited", StatusCode::TOO_MANY_REQUESTS),
    ] {
        for path in ["/v1/models", SHARE_MENU_PATH] {
            let request = router_ingress_request(
                Request::builder().uri(path).body(Body::empty()).unwrap(),
                "rejected-catalog",
                Some(account),
            )
            .await;
            assert_eq!(
                app_router(state.clone())
                    .oneshot(request)
                    .await
                    .unwrap()
                    .status(),
                status
            );
        }
    }
    for account in ["revoked", "replaced"] {
        let pending = tokio::spawn({
            let state = state.clone();
            async move {
                let request = router_ingress_request(
                    Request::builder()
                        .uri("/v1/models")
                        .body(Body::empty())
                        .unwrap(),
                    "late-catalog",
                    Some(account),
                )
                .await;
                app_router(state).oneshot(request).await.unwrap()
            }
        });
        tokio::time::timeout(Duration::from_secs(3), started.notified())
            .await
            .unwrap();
        if account == "revoked" {
            state
                .mutate_shares_immediate(|shares| {
                    shares
                        .shares
                        .iter_mut()
                        .find(|s| s.id == account)
                        .unwrap()
                        .enabled = false;
                })
                .await
                .unwrap();
        } else {
            state
                .mutate_accounts_immediate(|accounts| {
                    let record = accounts
                        .find_for_provider(ProviderType::CodexOAuth, Some(account))
                        .unwrap()
                        .clone();
                    assert!(accounts.delete(account));
                    accounts.upsert(
                        serde_json::from_value(serde_json::to_value(record).unwrap()).unwrap(),
                    );
                })
                .await
                .unwrap();
        }
        release.notify_one();
        let response = pending.await.unwrap();
        assert!(
            response.status().is_client_error(),
            "{} {}",
            account,
            response.status()
        );
    }
    server.abort();
}

#[tokio::test]
async fn codex_share_catalog_native_preserves_rows_scopes_and_conditional_responses() {
    let state = catalog_test_state("native-codex-menu");
    configure_test_router(&state).await;
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/models", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let observed = seen.clone();
    let upstream = Router::new().route("/models",get(move |headers:HeaderMap, Query(params):Query<std::collections::HashMap<String,String>>| {
        let observed=observed.clone();
        async move {
            let version=crate::codex_identity::configured_version();
            assert_eq!(params["client_version"],version);
            assert_eq!(headers["version"],version.as_str());
            let account=headers["chatgpt-account-id"].to_str().unwrap();
            assert_eq!(headers["authorization"],format!("Bearer token-{account}"));
            let conditional=headers.get("if-none-match").and_then(|v|v.to_str().ok());
            observed.lock().unwrap().push((account.to_owned(),conditional.map(str::to_owned)));
            if conditional==Some("\"upstream\"") {
                return (StatusCode::NOT_MODIFIED,[("etag","\"upstream\"")]).into_response();
            }
            ([("etag","\"upstream\"")],Json(json!({"extra":{"version":7},"models":[
                {"slug":format!("private-{account}"),"visibility":"list","new_capability":{"arbitrary":true},
                 "max_context_window":65536,"auto_compact_token_limit":12345,
                 "supported_reasoning_levels":[{"effort":"medium"},{"effort":"persistent"}],
                 "model_messages":{"persistent_instructions":"test","persistent_turn_budget":{"budget_seconds":60}}},
                {"slug":"shared","visibility":"hide","new_capability":"preserved"}]}))).into_response()
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    for id in ["alpha", "beta", "filtered", "catalog-share"] {
        let policy = if id == "filtered" {
            catalog_allowlist(&["shared"])
        } else {
            json!({"mode":"passthrough"})
        };
        bind_oauth_catalog(&state, AppKind::Codex, id, &url, policy).await;
    }
    let runtime =
        control_catalog_get(&state, "/_share-router/share-runtime?shareId=catalog-share").await;
    let scope = runtime.headers()["x-tokenswitch-catalog-scope"]
        .to_str()
        .unwrap();
    let path = format!("/_share-router/model-catalog?shareId=catalog-share&app=codex&providerId=native-catalog-share&version=0.177.0&scope={scope}");
    let control = control_catalog_get(&state, &path).await;
    assert_eq!(control.status(), StatusCode::OK);
    let catalog: Value = serde_json::from_slice(
        &axum::body::to_bytes(control.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(catalog["models"][0]["max_context_window"], 65536);
    assert_eq!(catalog["models"][0]["auto_compact_token_limit"], 12345);
    assert!(catalog["models"][0].get("context_window").is_none());
    assert_eq!(
        catalog["models"][1],
        json!({"slug":"shared","visibility":"hide","new_capability":"preserved"})
    );
    for id in ["alpha", "beta"] {
        let native = conditional_menu(&state, id, None).await;
        let (parts, body) = native.into_parts();
        let bytes = axum::body::to_bytes(body, 65536).await.unwrap();
        assert_eq!(
            parts.status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        assert_eq!(parts.headers["etag"], "\"upstream\"");
        let payload: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            menu_slugs(&payload),
            [format!("private-{id}"), "shared".into()]
        );
    }
    assert_eq!(
        conditional_menu(&state, "alpha", Some("\"upstream\""))
            .await
            .status(),
        StatusCode::NOT_MODIFIED
    );
    let old = conditional_menu_at(&state, "alpha", Some("\"upstream\""), SHARE_MENU_PATH).await;
    assert_eq!(old.status(), StatusCode::OK);
    let etag = old.headers()["etag"].to_str().unwrap().to_owned();
    assert_ne!(etag, "\"upstream\"");
    let old: Value =
        serde_json::from_slice(&axum::body::to_bytes(old.into_body(), 65536).await.unwrap())
            .unwrap();
    assert_eq!(
        old["models"][0]["supported_reasoning_levels"],
        json!([{"effort":"medium"}])
    );
    assert_eq!(
        conditional_menu_at(&state, "alpha", Some(&etag), SHARE_MENU_PATH)
            .await
            .status(),
        StatusCode::NOT_MODIFIED
    );
    set_catalog_policy(&state, "native-alpha", Some("private-alpha")).await;
    let projected = conditional_menu(&state, "alpha", Some("\"upstream\"")).await;
    assert_eq!(projected.status(), StatusCode::OK);
    let tag = projected.headers()["etag"].to_str().unwrap().to_string();
    let payload: Value = serde_json::from_slice(
        &axum::body::to_bytes(projected.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(menu_slugs(&payload), ["private-alpha"]);
    assert_eq!(payload["extra"]["version"], 7);
    assert_eq!(payload["models"][0]["new_capability"]["arbitrary"], true);
    assert_eq!(
        conditional_menu(&state, "alpha", Some(&tag)).await.status(),
        StatusCode::NOT_MODIFIED
    );
    set_catalog_policy(&state, "native-alpha", Some("shared")).await;
    let switched = conditional_menu(&state, "alpha", Some(&tag)).await;
    assert_eq!(switched.status(), StatusCode::OK);
    assert_ne!(switched.headers()["etag"], tag.as_str());
    let payload: Value = serde_json::from_slice(
        &axum::body::to_bytes(switched.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        payload["models"],
        json!([{"slug":"shared","visibility":"hide","new_capability":"preserved"}])
    );
    let filtered = conditional_menu(&state, "filtered", Some("\"upstream\"")).await;
    assert_eq!(filtered.status(), StatusCode::OK);
    let filtered: Value = serde_json::from_slice(
        &axum::body::to_bytes(filtered.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(filtered["models"], payload["models"]);
    set_catalog_policy(&state, "native-alpha", Some("private-beta")).await;
    assert!(menu_slugs(
        &signed_catalog_get(&state, "alpha", SHARE_MENU_PATH, StatusCode::OK).await
    )
    .is_empty());
    assert_eq!(
        seen.lock()
            .unwrap()
            .iter()
            .filter(|(_, etag)| etag.is_some())
            .count(),
        1
    );
    server.abort();
}

/// Exercise a released binary without reading the operator's Codex config or credentials.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "set TOKENSWITCH_TEST_CODEX_CLI to an installed release binary"]
async fn released_codex_cli_reads_signed_share_and_selects_cached_model() {
    exercise_released_codex_cli(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "set TOKENSWITCH_TEST_CODEX_CLI to an installed release binary"]
async fn released_codex_cli_uses_public_api_picker_and_repairs_saved_none() {
    exercise_released_codex_cli(true).await;
}

async fn exercise_released_codex_cli(public_api: bool) {
    let binary = std::env::var("TOKENSWITCH_TEST_CODEX_CLI").expect("Codex binary path");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (state, share_id, catalog_rows) = if public_api {
        let state = openai_api_catalog_state().await;
        set_openai_catalog_test_origin(&state, &origin).await;
        (
            state,
            "api-menu",
            json!([{"id":"gpt-6.3-astra"},{"id":"gpt-5.5-pro"},{"id":"gpt-5-search-api"}]),
        )
    } else {
        (
            custom_catalog_state(&origin).await,
            "catalog-share",
            json!([{"id":"text-a","type":"chat"},{"id":"text-b","type":"chat"}]),
        )
    };
    let selected = Arc::new(Mutex::new(Vec::new()));
    let captured = selected.clone();
    let fixture=Router::new().route("/v1/models",get(move || {
        let rows = catalog_rows.clone();
        async move { Json(json!({"data":rows})) }
    })).route("/v1/responses",post(move |Json(input):Json<Value>| {
        let captured=captured.clone();
        async move {
            let has_shell = input["tools"].as_array().is_some_and(|tools| {
                tools.iter().any(|tool| tool["type"] == "function"
                    && matches!(tool["name"].as_str(), Some("exec_command" | "shell_command")))
            });
            captured.lock().unwrap().push((input["model"].clone(), input["reasoning"]["effort"].clone(), has_shell));
            let item=json!({"id":"msg_1","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"OK","annotations":[]}]});
            let result=json!({"id":"resp_1","object":"response","model":input["model"],"created_at":1,"status":"completed","output":[item],"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}});
            let events=[
                json!({"type":"response.created","response":{"id":"resp_1","object":"response","status":"in_progress","output":[]}}),
                json!({"type":"response.output_item.added","output_index":0,"item":{"id":"msg_1","type":"message","role":"assistant","content":[]}}),
                json!({"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"content_index":0,"delta":"OK"}),
                json!({"type":"response.output_item.done","output_index":0,"item":item}),
                json!({"type":"response.completed","response":result})
            ];
            let body=events.iter().map(|e|format!("event: {}\ndata: {e}\n\n",e["type"].as_str().unwrap())).collect::<String>();
            ([("content-type","text/event-stream")],body)
        }
    }));
    let upstream = tokio::spawn(async move { axum::serve(listener, fixture).await.unwrap() });
    let gateway = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", gateway.local_addr().unwrap());
    let bound = state.clone();
    let catalog_queries = Arc::new(Mutex::new(Vec::new()));
    let queries = catalog_queries.clone();
    let ingress = Router::new().fallback(axum::routing::any(move |request: Request| {
        let bound = bound.clone();
        let queries = queries.clone();
        async move {
            assert_eq!(request.headers()["authorization"], "Bearer cli-fixture");
            if request.uri().path() == "/v1/models" {
                queries
                    .lock()
                    .unwrap()
                    .push(request.uri().query().unwrap_or("").to_owned());
            }
            let signed = router_ingress_request(request, "installed-cli", Some(share_id)).await;
            app_router(bound).oneshot(signed).await.unwrap()
        }
    }));
    let proxy = tokio::spawn(async move { axum::serve(gateway, ingress).await.unwrap() });
    let cli_dir = state.config_dir.join("released-cli");
    std::fs::create_dir(&cli_dir).unwrap();
    std::fs::write(cli_dir.as_path().join("config.toml"),format!(
        "model_provider=\"share\"\nweb_search=\"disabled\"\n[model_providers.share]\nname=\"Bound Share\"\nbase_url=\"{base}\"\nmodel_catalog_url=\"{base}/models\"\nwire_api=\"responses\"\nenv_key=\"CATALOG_TEST_KEY\"\nsupports_websockets=false\n"
    )).unwrap();
    let run = |args: Vec<&'static str>| {
        let mut cmd = tokio::process::Command::new(&binary);
        cmd.env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", cli_dir.as_path())
            .env("CODEX_HOME", cli_dir.as_path())
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .env("HTTP_PROXY", "http://127.0.0.1:1")
            .env("NO_PROXY", "127.0.0.1,localhost")
            .env("CATALOG_TEST_KEY", "cli-fixture")
            .current_dir(cli_dir.as_path())
            .args(args)
            .kill_on_drop(true);
        async move {
            let output = tokio::time::timeout(Duration::from_secs(40), cmd.output())
                .await
                .unwrap()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            output.stdout
        }
    };
    if public_api {
        let bytes = run(vec!["debug", "models"]).await;
        let menu: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(menu_slugs(&menu), ["gpt-6.3-astra"]);
        assert_eq!(menu["models"][0]["default_reasoning_level"], "low");
        // The released CLI canonicalizes the server's shell_command alias.
        assert_eq!(menu["models"][0]["shell_type"], "unified_exec");
        assert!(selected.lock().unwrap().is_empty());
        let output = run(vec![
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--model",
            "gpt-6.3-astra",
            "-c",
            "model_reasoning_effort=\"none\"",
            "Reply with OK.",
        ])
        .await;
        assert_eq!(String::from_utf8_lossy(&output).trim(), "OK");
        assert_eq!(
            *selected.lock().unwrap(),
            [(json!("gpt-6.3-astra"), json!("low"), true)]
        );
        let usage = state.usage_snapshot().await;
        let log = usage.logs.last().unwrap();
        assert_eq!(log.requested_reasoning_effort.as_deref(), Some("none"));
        assert_eq!(log.effective_reasoning_effort.as_deref(), Some("low"));
        // Local CLI policy must still be able to withhold command tools.
        let disabled = run(vec![
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--model",
            "gpt-6.3-astra",
            "-c",
            "features.shell_tool=false",
            "Reply with OK.",
        ])
        .await;
        assert_eq!(String::from_utf8_lossy(&disabled).trim(), "OK");
        let calls = selected.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(!calls[1].2);
        proxy.abort();
        upstream.abort();
        return;
    }
    let version = String::from_utf8(run(vec!["--version"]).await).unwrap();
    for expected_calls in [1, 1, 2] {
        if expected_calls == 2 {
            set_catalog_policy(&state, "custom-menu", None).await;
            // Advance only the isolated CLI cache to the end of its freshness window.
            let path = cli_dir.as_path().join("models_cache.json");
            let mut cache: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            cache["fetched_at"] = json!("2000-01-01T00:00:00Z");
            std::fs::write(path, serde_json::to_vec(&cache).unwrap()).unwrap();
        }
        let bytes = run(vec!["debug", "models"]).await;
        let catalog: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            menu_slugs(&catalog),
            if expected_calls == 1 {
                vec!["text-a"]
            } else {
                vec!["text-a", "text-b"]
            }
        );
        let queries = catalog_queries.lock().unwrap();
        assert_eq!(queries.len(), expected_calls);
        assert_eq!(
            queries.last().unwrap(),
            &format!(
                "client_version={}",
                version.split_whitespace().last().unwrap()
            )
        );
    }
    assert!(selected.lock().unwrap().is_empty());
    let answer = run(vec![
        "exec",
        "--ephemeral",
        "--skip-git-repo-check",
        "--sandbox",
        "read-only",
        "--model",
        "text-b",
        "Reply with OK.",
    ])
    .await;
    assert_eq!(String::from_utf8_lossy(&answer).trim(), "OK");
    let calls = selected.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "text-b");
    assert!(calls[0].2);
    proxy.abort();
    upstream.abort();
}

#[tokio::test]
async fn codex_share_catalog_coding_plans_publish_only_their_regional_contracts() {
    use crate::domain::providers::{credentials::ProviderWriteDraft, registry::provider_registry};
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/coding/v1/models", socket.local_addr().unwrap());
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let upstream = Router::new().route(
        "/coding/v1/models",
        get(move |headers: HeaderMap| {
            assert_eq!(headers["authorization"], "Bearer fixture-plan-key");
            let index = count.fetch_add(1, Ordering::SeqCst);
            async move {
                match index {
                    0 => StatusCode::NOT_FOUND.into_response(),
                    1 => Json(json!({"data":[{"id":"Next-V2","supports_tool_use":false},{"id":"revoked","disabled":true}]}))
                        .into_response(),
                    2 => Json(json!({"data":[]})).into_response(),
                    3 => StatusCode::FORBIDDEN.into_response(),
                    4 => StatusCode::METHOD_NOT_ALLOWED.into_response(),
                    5 => StatusCode::NOT_IMPLEMENTED.into_response(),
                    6 => {
                        Json(json!({"data":[],"pagination":{"nextCursor":"more"}})).into_response()
                    }
                    7 => Json(json!({"data":[],"error":{"code":"temporary"}})).into_response(),
                    8 => StatusCode::UNAUTHORIZED.into_response(),
                    9 => StatusCode::TOO_MANY_REQUESTS.into_response(),
                    _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                }
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(socket, upstream).await.unwrap() });
    let state = catalog_test_state("coding-plan-menus");
    configure_test_router(&state).await;
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    let mut checked = 0;
    for profile in provider_registry()
        .profiles
        .iter()
        .filter(|p| p.app == AppKind::Codex)
    {
        let Some(plan) = &profile.coding_plan else {
            continue;
        };
        let stored = state
            .upsert_provider_draft_command(ProviderWriteDraft {
                app: AppKind::Codex,
                provider: Provider {
                    id: profile.profile_id.to_string(),
                    name: profile.label.clone(),
                    settings_config: json!({"env":{},"testCodingCatalogUrl":url,"modelMapping":{"mode":"passthrough"}}),
                    meta: None,
                    category: None,
                    extra: Default::default(),
                },
                profile_id: Some(profile.profile_id.clone()),
                custom_binding: None,
                expected_revision: None,
                client_request_id: None,
                credential_patches: std::collections::BTreeMap::from([(
                    plan.inference.credential_slot.clone(),
                    CredentialPatch::Replace {
                        value: "fixture-plan-key".to_owned(),
                    },
                )]),
            })
            .await
            .unwrap()
            .unwrap();
        let share_id = format!("plan-share-{}", profile.profile_id);
        configure_test_share_binding(
            &state,
            &share_id,
            AppKind::Codex,
            stored.provider.id,
            stored.provider_type,
        )
        .await;
        let menu = signed_catalog_get(&state, &share_id, SHARE_MENU_PATH, StatusCode::OK).await;
        assert_eq!(menu["source"], "registry_coding_plan");
        assert_eq!(
            menu_slugs(&menu)
                .into_iter()
                .collect::<std::collections::BTreeSet<_>>(),
            plan.models.iter().map(|m| m.id.as_str()).collect()
        );
        for row in menu["models"].as_array().unwrap() {
            let m = plan.models.iter().find(|m| row["slug"] == m.id).unwrap();
            assert_eq!(row["context_window"], m.context_window);
            assert_eq!(
                row["input_modalities"],
                serde_json::to_value(&m.input_modalities).unwrap()
            );
        }
        checked += 1;
    }
    assert!(checked >= 10);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let share = "plan-share-codex.kimi_coding_api_key";
    for expected in [Some("Next-V2"), None] {
        state.provider_model_menus.clear().await;
        let menu = signed_catalog_get(&state, share, SHARE_MENU_PATH, StatusCode::OK).await;
        assert_eq!(menu["source"], "upstream_coding_plan");
        assert_eq!(menu_slugs(&menu), expected.into_iter().collect::<Vec<_>>());
        if expected.is_some() {
            assert_eq!(menu["models"][0]["shell_type"], "disabled");
            assert_eq!(menu["models"][0]["base_instructions"], SHORT_PROMPT);
        }
    }
    state.provider_model_menus.clear().await;
    signed_catalog_get(&state, share, SHARE_MENU_PATH, StatusCode::FORBIDDEN).await;
    for _ in [405, 501] {
        state.provider_model_menus.clear().await;
        let menu = signed_catalog_get(&state, share, SHARE_MENU_PATH, StatusCode::OK).await;
        assert_eq!(menu["source"], "registry_coding_plan");
        assert_eq!(menu_slugs(&menu), vec!["kimi-for-coding"]);
    }
    state.provider_model_menus.clear().await;
    for expected in [
        StatusCode::BAD_GATEWAY,
        StatusCode::BAD_GATEWAY,
        StatusCode::UNAUTHORIZED,
        StatusCode::TOO_MANY_REQUESTS,
        StatusCode::BAD_GATEWAY,
    ] {
        signed_catalog_get(&state, share, SHARE_MENU_PATH, expected).await;
    }
    assert_eq!(calls.load(Ordering::SeqCst), 11);
    server.abort();
}
