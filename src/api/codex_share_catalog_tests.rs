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
    let mut request = Request::builder().uri(SHARE_MENU_PATH);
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
    assert_eq!(body["models"][0]["input_modalities"], json!(["text"]));
    assert_eq!(body["models"][0]["shell_type"], "disabled");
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
        &axum::body::to_bytes(fresh.into_body(), 65536)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(menu_slugs(&menu), ["text-a", "text-b"]);
    assert_eq!(menu["models"][1]["shell_type"], "shell_command");
    assert_eq!(
        menu["models"][1]["input_modalities"],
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
                {"slug":format!("private-{account}"),"visibility":"list","new_capability":{"arbitrary":true}},
                {"slug":"shared","visibility":"hide","new_capability":"preserved"}]}))).into_response()
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    for id in ["alpha", "beta", "filtered"] {
        state.mutate_accounts_immediate(move |accounts| accounts.upsert(serde_json::from_value(json!({
            "id":id,"providerType":"codex_oauth","accessToken":format!("token-{id}"),"tokenType":"Bearer",
            "profile":{"verifiedOpenAiClaims":{"subject":format!("sub-{id}"),"chatgpt_account_id":id},"codexWorkspaceProvenance":{"workspaceId":id,"source":"fixture"}}
        })).unwrap())).await.unwrap();
        let provider = format!("native-{id}");
        let url = url.clone();
        let native_id = provider.clone();
        let policy = if id == "filtered" {
            catalog_allowlist(&["shared"])
        } else {
            json!({"mode":"passthrough"})
        };
        state.mutate_providers_immediate(move |store| store.upsert_with_resource(AppKind::Codex,
            serde_json::from_value(json!({"id":native_id,"name":native_id,"settingsConfig":{"testCodexModelsUrl":url,"modelMapping":policy},
                "meta":{"providerType":"codex_oauth","authBinding":{"source":"managed_account","authProvider":"codex_oauth","accountId":id,"authIdentityGeneration":1}}})).unwrap(),
            crate::domain::providers::store::ProviderResourceMetadata{profile_id:Some(ProfileId::parse("codex.openai_oauth").unwrap()),profile_schema_revision:Some(1),revision:1,..Default::default()}
        )).await.unwrap();
        configure_test_share_binding(
            &state,
            id,
            AppKind::Codex,
            provider,
            ProviderType::CodexOAuth,
        )
        .await;
    }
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
    let binary = std::env::var("TOKENSWITCH_TEST_CODEX_CLI").expect("Codex binary path");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let state = custom_catalog_state(&format!("http://{}", listener.local_addr().unwrap())).await;
    let selected = Arc::new(Mutex::new(Vec::new()));
    let captured = selected.clone();
    let fixture=Router::new().route("/v1/models",get(|| async {
        Json(json!({"data":[{"id":"text-a","type":"chat"},{"id":"text-b","type":"chat"}]}))
    })).route("/v1/responses",post(move |Json(input):Json<Value>| {
        let captured=captured.clone();
        async move {
            captured.lock().unwrap().push(input["model"].as_str().unwrap().to_owned());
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
            let signed =
                router_ingress_request(request, "installed-cli", Some("catalog-share")).await;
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
            .env("CODEX_HOME", cli_dir.as_path())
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
    assert_eq!(*selected.lock().unwrap(), ["text-b"]);
    proxy.abort();
    upstream.abort();
}

#[tokio::test]
async fn codex_share_catalog_coding_plans_publish_only_their_regional_contracts() {
    use crate::domain::providers::{credentials::ProviderWriteDraft, registry::provider_registry};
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
                    settings_config: json!({"env":{}}),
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
}
