async fn muse_probe(state: &ServerState, id: &str, model: &str) {
    let req = Request::builder()
        .method("POST")
        .uri(format!(
            "/api/providers/{id}/test?app=codex&network=true&model={model}"
        ))
        .header("authorization", "Bearer catalog-admin")
        .body(Body::empty())
        .unwrap();
    let result = request_json(state, req, StatusCode::OK).await;
    assert_eq!(result["ok"], true, "{result}");
}

async fn install_muse_share(
    state: &ServerState,
    share: &str,
    app: AppKind,
    kind: ProviderType,
    account: &str,
    generation: u64,
    origin: &str,
) {
    let provider_id = format!("{share}-provider");
    let target = provider_id.clone();
    let account = account.to_owned();
    let origin = origin.to_owned();
    state.mutate_providers_immediate(move|providers|{
        providers.upsert_with_resource(app, Provider {
            id:target, name:"Muse fixture".into(),
            settings_config:json!({"testMuseResponsesUrl":format!("{origin}/v1/responses"),"testMuseUtilitiesUrl":origin,
                "modelMapping":{"mode":"passthrough"}}), category:None,
            meta:Some(ProviderMeta { provider_type:Some(kind.as_str().into()),auth_binding:Some(AuthBinding{
                source:Some("account_store".into()),auth_provider:Some(kind.as_str().into()),account_id:Some(account),
                auth_identity_generation:Some(generation)}),..Default::default()}),extra:Default::default()
        },crate::domain::providers::store::ProviderResourceMetadata{
            profile_id:Some(ProfileId::parse(format!("{}.{}",app.as_str(),kind.as_str())).unwrap()),profile_schema_revision:Some(1),..Default::default()});
    }).await.unwrap();
    let plan = state
        .provider_runtime_plan(app, &provider_id)
        .await
        .unwrap();
    configure_test_share_binding(state, share, app, provider_id, kind).await;
    use crate::domain::sharing::capabilities::{
        OperationBinding, ShareCapabilityPolicy, ShareOperation as Op,
    };
    let ops = if kind == ProviderType::MuseWeb {
        vec![Op::ImageGenerate, Op::ImageEdit, Op::VideoGenerate]
    } else {
        vec![Op::WebSearch, Op::WebFetch]
    };
    state
        .mutate_shares_immediate(|store| {
            let row = store.shares.iter_mut().find(|s| s.id == share).unwrap();
            let fingerprint = crate::domain::sharing::capability_intent::grant_binding_fingerprint(
                row, app, &plan,
            );
            let owner = row.user_grants.get_mut("owner@example.com").unwrap();
            owner.policy.allowed_operations = Some(ops.clone());
            row.grant_capabilities.as_mut().unwrap().insert(
                "owner@example.com".into(),
                ShareCapabilityPolicy {
                    operation_bindings: ops
                        .iter()
                        .map(|op| {
                            (
                                *op,
                                vec![OperationBinding {
                                    app: app.as_str().into(),
                                    fingerprint: fingerprint.clone(),
                                }],
                            )
                        })
                        .collect(),
                    allowed_operations: ops,
                    ..Default::default()
                },
            );
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn muse_signed_share_uses_only_inference_key_and_one_renewal() {
    use axum::http::header::AUTHORIZATION;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let mints = Arc::new(AtomicUsize::new(0));
    let counter = mints.clone();
    let upstream=Router::new().route("/key",post(move |headers:HeaderMap,Json(doc):Json<Value>|{
        let counter=counter.clone();async move{
            assert_eq!(headers[AUTHORIZATION],"Bearer dca:fixture");assert_eq!(doc["dca_token"],"dca:fixture");
            counter.fetch_add(1,Ordering::SeqCst);
            Json(json!({"api_key":"renewed","is_subs_active":true,"subs_tier_name":"Pro","base_url":"https://untrusted.invalid"}))
        }
    })).route("/v1/responses",post(|headers:HeaderMap,Json(doc):Json<Value>| async move{
        if headers[AUTHORIZATION]=="Bearer initial" {return StatusCode::UNAUTHORIZED.into_response();}
        assert_eq!(headers[AUTHORIZATION],"Bearer renewed");
        if doc["model"]=="muse-wonder-1.0" {
            return (StatusCode::FORBIDDEN,Json(json!({"error":{"code":"model_access_denied"}}))).into_response();
        }
        match doc["input"].as_str() {
            Some("burst")=>return (StatusCode::TOO_MANY_REQUESTS,Json(json!({"error":{"code":"rate_limit_exceeded"}}))).into_response(),
            Some("exhausted")=>return (StatusCode::TOO_MANY_REQUESTS,Json(json!({"error":{"message":"Subscription quota exhausted","resets_at":chrono::Utc::now().timestamp()+60}}))).into_response(),
            _=>{}
        }
        assert_eq!(doc["model"],"muse-spark-1.3");
        assert!(!doc.to_string().contains("dca:fixture"));
        if !doc["previous_response_id"].is_null(){assert_eq!(doc["previous_response_id"],"upstream-id");}
        let completed=json!({"id":"upstream-id","object":"response","status":"completed","model":"muse-spark-1.3","output":[{"type":"message","id":"msg-fixture","role":"assistant","status":"completed","content":[{"type":"output_text","text":"fixture reply"}]}],"usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}});
        if doc["input"] == "fragmented" || doc["input"] == "truncated" {
            let mut terminal=completed.clone();
            let item=terminal["output"][0].take();
            terminal["output"]=json!([]);
            let mut events=format!("data: {}\n\ndata: {}\n\n", json!({"subscription":{"tier":"private"}}), json!({"type":"response.output_item.done","output_index":0,"item":item}));
            if doc["input"] == "fragmented" { events.push_str(&format!("event: response.done\ndata: {}\n\n",json!({"response":terminal}))); }
            let parts=events.into_bytes().chunks(13).map(|part| Ok::<_,std::io::Error>(bytes::Bytes::copy_from_slice(part))).collect::<Vec<_>>();
            return ([(axum::http::header::CONTENT_TYPE,"text/event-stream")],Body::from_stream(futures_util::stream::iter(parts))).into_response();
        }
        if doc["tools"].as_array().is_some_and(|t|!t.is_empty()) {
            let mut tool_response=completed;
            tool_response["output"]=json!([{"type":"function_call","id":"tool-item","name":"lookup","call_id":"call-1","arguments":"{}","status":"completed"},{"type":"reasoning","id":"rs-1","encrypted_content":"fixture-encrypted"}]);
            if doc["stream"] == true {
                return muse_tool_stream(tool_response);
            }
            return Json(tool_response).into_response();
        }
        if doc["input"].as_array().is_some_and(|items|items.iter().any(|i|i["type"]=="function_call_output")){
            assert_eq!(doc["input"][0]["call_id"],"call-1");
            assert_eq!(doc["input"][1]["encrypted_content"],"fixture-encrypted");
        }
        if doc["stream"]==true{
            return ([(axum::http::header::CONTENT_TYPE,"text/event-stream")],format!("event: response.subscription_usage\ndata: {{\"privatePlan\":true}}\n\nevent: response.output_text.delta\ndata: {{\"type\":\"response.output_text.delta\",\"delta\":\"fixture reply\",\"item_id\":\"msg-fixture\",\"output_index\":0,\"content_index\":0}}\n\nevent: response.completed\ndata: {}\n\n",json!({"type":"response.completed","response":completed}))).into_response()
        }
        Json(completed).into_response()
    }));
    let upstream = upstream
        .route(
            "/muse-code/config",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers[AUTHORIZATION], "Bearer renewed");
                Json(json!({"channel":"public"}))
            }),
        )
        .route(
            "/muse-code/search",
            post(|headers: HeaderMap, Json(doc): Json<Value>| async move {
                assert_eq!(headers[AUTHORIZATION], "Bearer renewed");
                assert_eq!(doc["query"], "fixture");
                Json(json!({"results":[]}))
            }),
        )
        .route(
            "/muse-code/browser_open",
            post(|headers: HeaderMap, Json(doc): Json<Value>| async move {
                assert_eq!(headers[AUTHORIZATION], "Bearer renewed");
                assert_eq!(doc["url"], "https://example.com/");
                Json(json!({"text":"sample"}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let state = catalog_test_state("muse-fixed-share");
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    configure_test_router(&state).await;
    let mint = format!("{origin}/key");
    let generation=state.mutate_accounts_immediate(move|store|store.upsert(serde_json::from_value(json!({
        "id":"muse-bound","providerType":"muse_oauth","accessToken":"initial",
        "raw":{"museDeviceAccessToken":"dca:fixture","museScopePrivateKey":"test-scope","testMuseMintUrl":mint}
    })).unwrap()).auth_identity_generation).await.unwrap();
    for app in [AppKind::Codex, AppKind::Claude, AppKind::Gemini] {
        install_muse_share(
            &state,
            &format!("muse-{}", app.as_str()),
            app,
            ProviderType::MuseOAuth,
            "muse-bound",
            generation,
            &origin,
        )
        .await;
    }
    install_muse_share(
        &state,
        "second-muse-codex",
        AppKind::Codex,
        ProviderType::MuseOAuth,
        "muse-bound",
        generation,
        &origin,
    )
    .await;
    async fn invoke(
        state: &ServerState,
        path: &str,
        share: &str,
        body: Value,
        expected: StatusCode,
    ) -> Value {
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        request_json(
            state,
            router_ingress_request(req, "muse", Some(share)).await,
            expected,
        )
        .await
    }
    state
        .push_session(Session {
            token: "catalog-admin".into(),
        })
        .await;
    let input = json!({"model":"muse-spark-1.3","input":"hello"});
    let (one, two) = tokio::join!(
        invoke(
            &state,
            "/v1/responses",
            "muse-codex",
            input.clone(),
            StatusCode::OK
        ),
        invoke(
            &state,
            "/v1/responses",
            "muse-codex",
            input.clone(),
            StatusCode::OK
        )
    );
    assert_eq!(mints.load(Ordering::SeqCst), 1);
    assert_eq!(one["id"], two["id"]);
    assert_ne!(one["id"], "upstream-id");
    assert_eq!(one["usage"]["total_tokens"], 5);
    let fragmented = invoke(
        &state,
        "/v1/responses",
        "muse-codex",
        json!({"model":"muse-spark-1.3","input":"fragmented"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        fragmented["output"][0]["content"][0]["text"],
        "fixture reply"
    );
    assert_eq!(fragmented["id"], one["id"]);
    invoke(
        &state,
        "/v1/responses",
        "muse-codex",
        json!({"model":"muse-spark-1.3","input":"truncated"}),
        StatusCode::BAD_GATEWAY,
    )
    .await;
    let mut next = input.clone();
    next["previous_response_id"] = one["id"].clone();
    invoke(
        &state,
        "/v1/responses",
        "muse-codex",
        next.clone(),
        StatusCode::OK,
    )
    .await;
    invoke(
        &state,
        "/v1/responses",
        "second-muse-codex",
        next,
        StatusCode::BAD_REQUEST,
    )
    .await;
    let result = invoke(
        &state,
        "/v1/chat/completions",
        "muse-codex",
        json!({"model":"muse-spark-1.3","messages":[{"role":"user","content":"hello"}]}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(result["choices"][0]["message"]["content"], "fixture reply");
    let result=invoke(&state,"/v1/messages","muse-claude",json!({"model":"muse-spark-1.3","max_tokens":100,"messages":[{"role":"user","content":"hello"}]}),StatusCode::OK).await;
    assert_eq!(result["content"][0]["text"], "fixture reply");
    let result = invoke(
        &state,
        "/v1beta/models/muse-spark-1.3:generateContent",
        "muse-gemini",
        json!({"contents":[{"role":"user","parts":[{"text":"hello"}]}]}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        result["candidates"][0]["content"]["parts"][0]["text"],
        "fixture reply"
    );
    let req = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"model":"muse-spark-1.3","input":"hello","stream":true}).to_string(),
        ))
        .unwrap();
    let res = app_router(state.clone())
        .oneshot(router_ingress_request(req, "muse-stream", Some("muse-codex")).await)
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(res.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let s = std::str::from_utf8(&bytes).unwrap();
    assert!(
        s.contains("response.completed") && !s.contains("privatePlan"),
        "{s}"
    );
    let rows = signed_catalog_get(&state, "muse-codex", "/muse-code/models", StatusCode::OK).await;
    assert!(rows["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["id"] == "muse-spark-1.3"));
    muse_probe(&state, "muse-codex-provider", "muse-spark-1.3").await;
    let call=invoke(&state,"/v1/responses","muse-codex",json!({"model":"muse-spark-1.3","input":"tool","tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}]}),StatusCode::OK).await;
    assert_eq!(call["output"][0]["call_id"], "call-1");
    let chat_tool=invoke(&state,"/v1/chat/completions","muse-codex",json!({"model":"muse-spark-1.3","messages":[{"role":"user","content":"find"}],"tools":[{"type":"function","function":{"name":"lookup","parameters":{"type":"object"}}}]}),StatusCode::OK).await;
    assert_eq!(
        chat_tool["choices"][0]["message"]["tool_calls"][0]["id"],
        "call-1"
    );
    let message_tool=invoke(&state,"/v1/messages","muse-claude",json!({"model":"muse-spark-1.3","max_tokens":100,"messages":[{"role":"user","content":"find"}],"tools":[{"name":"lookup","input_schema":{"type":"object"}}]}),StatusCode::OK).await;
    assert!(message_tool["content"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["type"] == "tool_use" && item["id"] == "call-1"));
    let gemini_tools = json!({
        "contents":[{"role":"user","parts":[{"text":"find"}]}],
        "tools":[{"functionDeclarations":[{"name":"lookup","parameters":{"type":"OBJECT"}}]}]
    });
    let gemini_call = invoke(
        &state,
        "/v1beta/models/muse-spark-1.3:generateContent",
        "muse-gemini",
        gemini_tools.clone(),
        StatusCode::OK,
    )
    .await;
    assert!(
        gemini_call["candidates"][0]["content"]["parts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|part| part["functionCall"]["name"] == "lookup"),
        "{gemini_call}"
    );
    for (path, share, input, wire_field) in [
        (
            "/v1/chat/completions",
            "muse-codex",
            json!({"model":"muse-spark-1.3","stream":true,
            "messages":[{"role":"user","content":"find"}],"tools":[{"type":"function","function":{"name":"lookup","parameters":{"type":"object"}}}]}),
            "tool_calls",
        ),
        (
            "/v1/messages",
            "muse-claude",
            json!({"model":"muse-spark-1.3","stream":true,"max_tokens":100,
            "messages":[{"role":"user","content":"find"}],"tools":[{"name":"lookup","input_schema":{"type":"object"}}]}),
            "input_json_delta",
        ),
        (
            "/v1beta/models/muse-spark-1.3:streamGenerateContent?alt=sse",
            "muse-gemini",
            gemini_tools,
            "functionCall",
        ),
    ] {
        let request = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(input.to_string()))
            .unwrap();
        let response = app_router(state.clone())
            .oneshot(router_ingress_request(request, "muse-tools", Some(share)).await)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let stream = std::str::from_utf8(&bytes).unwrap();
        assert!(
            stream.contains(wire_field) && stream.contains("lookup") && stream.contains("MuseCity"),
            "{share}: {stream}"
        );
    }
    let cont = json!({"model":"muse-spark-1.3","input":[{"type":"function_call_output","call_id":"call-1","output":"ok"},call["output"][1]]});
    invoke(
        &state,
        "/v1/responses",
        "muse-codex",
        cont.clone(),
        StatusCode::OK,
    )
    .await;
    invoke(
        &state,
        "/v1/responses",
        "second-muse-codex",
        cont,
        StatusCode::BAD_REQUEST,
    )
    .await;
    for base in ["/muse-code", "/v1/muse-code"] {
        let models = signed_catalog_get(
            &state,
            "muse-codex",
            &format!("{base}/models"),
            StatusCode::OK,
        )
        .await;
        assert_eq!(models, rows);
        let config = signed_catalog_get(
            &state,
            "muse-codex",
            &format!("{base}/config?channel=public"),
            StatusCode::OK,
        )
        .await;
        assert_eq!(config["channel"], "public");
        invoke(
            &state,
            &format!("{base}/search"),
            "muse-codex",
            json!({"query":"fixture"}),
            StatusCode::OK,
        )
        .await;
        invoke(
            &state,
            &format!("{base}/browser_open"),
            "muse-codex",
            json!({"url":"https://example.com"}),
            StatusCode::OK,
        )
        .await;
        let request = Request::builder()
            .uri(format!("{base}/config"))
            .body(Body::empty())
            .unwrap();
        let response = app_router(state.clone()).oneshot(request).await.unwrap();
        assert!(response.status().is_client_error());
    }
    invoke(
        &state,
        "/v1/responses",
        "muse-codex",
        json!({"model":"muse-wonder-1.0","input":"hello"}),
        StatusCode::FORBIDDEN,
    )
    .await;
    let restricted =
        signed_catalog_get(&state, "muse-codex", "/muse-code/models", StatusCode::OK).await;
    assert!(!restricted.to_string().contains("muse-wonder-1.0"));
    for (input, code) in [
        ("burst", "rate_limit_exceeded"),
        ("exhausted", "subscription_quota_exhausted"),
    ] {
        let err = invoke(
            &state,
            "/v1/responses",
            "muse-codex",
            json!({"model":"muse-spark-1.3","input":input}),
            StatusCode::TOO_MANY_REQUESTS,
        )
        .await;
        assert!(err.to_string().contains(code), "{err}");
        let account = state.find_account_by_id("muse-bound").await.unwrap();
        assert_eq!(account.rate_limited_until.is_some(), input == "exhausted");
    }
    assert_eq!(mints.load(Ordering::SeqCst), 1);
    let pending=state.mutate_accounts_immediate(|store|store.upsert(serde_json::from_value(json!({
        "id":"muse-pending","providerType":"muse_oauth","entitlementStatus":"pending_key","raw":{"museDeviceAccessToken":"dca:fixture","museScopePrivateKey":"other-scope","testMuseMintUrl":format!("{origin}/key")}
    })).unwrap())).await.unwrap();
    install_muse_share(
        &state,
        "pending-share",
        AppKind::Codex,
        ProviderType::MuseOAuth,
        &pending.id,
        pending.auth_identity_generation,
        &origin,
    )
    .await;
    invoke(
        &state,
        "/v1/responses",
        "pending-share",
        input,
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        state
            .find_account_by_id(&pending.id)
            .await
            .unwrap()
            .entitlement_status
            .as_deref(),
        Some("active")
    );
    assert_eq!(mints.load(Ordering::SeqCst), 2);
    server.abort();
}

fn muse_tool_stream(mut completed: Value) -> axum::response::Response {
    let mut created = completed.clone();
    created["status"] = json!("in_progress");
    created["output"] = json!([]);
    let mut started = completed["output"][0].clone();
    started["arguments"] = json!("");
    started["status"] = json!("in_progress");
    let mut item = started.clone();
    let args = json!({"city":"MuseCity"}).to_string();
    item["arguments"] = json!(args);
    item["status"] = json!("completed");
    completed["output"] = json!([item]);
    let frames = [
        json!({"type":"response.created","response":created}),
        json!({"type":"response.output_item.added","output_index":0,"item":started}),
        json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":"tool-item","delta":"{\"city\":"}),
        json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":"tool-item","delta":"\"MuseCity\"}"}),
        json!({"type":"response.function_call_arguments.done","output_index":0,"item_id":"tool-item","arguments":args}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":completed}),
    ];
    let events = frames
        .iter()
        .map(|frame| format!("data: {frame}\n\n"))
        .collect::<String>();
    (
        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
        events,
    )
        .into_response()
}

#[tokio::test]
async fn muse_share_rebind_during_upstream_401_prevents_renewal_and_replay() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use tokio::sync::Notify;

    let arrived = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let requests = Arc::new(AtomicUsize::new(0));
    let mints = Arc::new(AtomicUsize::new(0));
    let responses = {
        let (arrived, release, requests) = (arrived.clone(), release.clone(), requests.clone());
        move || {
            let (arrived, release, requests) = (arrived.clone(), release.clone(), requests.clone());
            async move {
                requests.fetch_add(1, Ordering::SeqCst);
                arrived.notify_one();
                release.notified().await;
                StatusCode::UNAUTHORIZED
            }
        }
    };
    let mint = {
        let mints = mints.clone();
        move || {
            mints.fetch_add(1, Ordering::SeqCst);
            async { Json(json!({"api_key": "renewed", "is_subs_active": true})) }
        }
    };
    let upstream = Router::new()
        .route("/v1/responses", post(responses.clone()))
        .route("/muse-code/config", get(responses))
        .route("/key", post(mint));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });

    let state = catalog_test_state("muse-inflight-rebind");
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    configure_test_router(&state).await;
    for id in ["original", "replacement"] {
        let account = state
            .mutate_accounts_immediate(|store| {
                let fixture = json!({
                    "id": id, "providerType": "muse_oauth", "accessToken": id,
                    "raw": {"museDeviceAccessToken": "dca:fixture", "museScopePrivateKey": id,
                            "testMuseMintUrl": format!("{origin}/key")}
                });
                store.upsert(serde_json::from_value(fixture).unwrap())
            })
            .await
            .unwrap();
        install_muse_share(
            &state,
            id,
            AppKind::Codex,
            ProviderType::MuseOAuth,
            id,
            account.auth_identity_generation,
            &origin,
        )
        .await;
    }
    let inference = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"model": "muse-spark-1.3", "input": "hello"}).to_string(),
        ))
        .unwrap();
    let config = Request::builder()
        .uri("/muse-code/config")
        .body(Body::empty())
        .unwrap();
    state
        .mutate_shares_immediate(|shares| shares.delete("replacement").unwrap())
        .await
        .unwrap();
    for (request, replacement) in [
        (inference, "replacement-provider"),
        (config, "original-provider"),
    ] {
        let signed = router_ingress_request(request, "inflight-rebind", Some("original")).await;
        let client = tokio::spawn(app_router(state.clone()).oneshot(signed));
        tokio::time::timeout(std::time::Duration::from_secs(10), arrived.notified())
            .await
            .unwrap();
        state
            .mutate_shares_immediate(|shares| {
                shares.pause("original").unwrap();
                shares
                    .update_binding(
                        "original",
                        crate::domain::sharing::shares::ShareBinding {
                            app: AppKind::Codex,
                            provider_id: replacement.into(),
                            provider_type: ProviderType::MuseOAuth,
                        },
                    )
                    .unwrap();
                shares.resume("original").unwrap();
            })
            .await
            .unwrap();
        release.notify_one();
        let response = tokio::time::timeout(std::time::Duration::from_secs(10), client)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }
    assert_eq!(mints.load(Ordering::SeqCst), 0);
    assert_eq!(requests.load(Ordering::SeqCst), 2);
    server.abort();
}

#[tokio::test]
async fn muse_web_share_media_and_session_lifecycle() {
    let state = catalog_test_state("muse-web");
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    configure_test_router(&state).await;
    let account = state
        .mutate_accounts_immediate(|store| {
            store.upsert(serde_json::from_value(json!({
        "id":"web-account","providerType":"muse_web","accessToken":"hatch_sess=original",
        "raw":{"museScopePrivateKey":"fixture-scope","testMuseBrowser":true}
    })).unwrap())
        })
        .await
        .unwrap();
    for share in ["web-a", "web-b"] {
        install_muse_share(
            &state,
            share,
            AppKind::Codex,
            ProviderType::MuseWeb,
            &account.id,
            account.auth_identity_generation,
            "",
        )
        .await;
    }
    state
        .push_session(Session {
            token: "catalog-admin".into(),
        })
        .await;
    let quota = Request::builder()
        .uri("/api/accounts/web-account/quota?refresh=true")
        .header("authorization", "Bearer catalog-admin")
        .body(Body::empty())
        .unwrap();
    let snapshot = request_json(&state, quota, StatusCode::OK).await;
    assert_eq!(snapshot["account"]["quotaPercent"], 0.0);
    assert!(!snapshot.to_string().contains("hatch_sess"));
    let catalog = signed_catalog_get(&state, "web-a", "/v1/models", StatusCode::OK).await;
    assert!(catalog.to_string().contains("muse-chat"), "{catalog}");
    async fn submit(
        state: &ServerState,
        path: &str,
        key: &str,
        body: Value,
        status: StatusCode,
    ) -> Value {
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .header("idempotency-key", key)
            .body(Body::from(body.to_string()))
            .unwrap();
        request_json(
            state,
            router_ingress_request(req, "web-create", Some("web-a")).await,
            status,
        )
        .await
    }
    muse_probe(&state, "web-a-provider", "muse-chat").await;
    let chat = submit(
        &state,
        "/v1/chat/completions",
        "chat",
        json!({"model":"muse-chat","messages":[{"role":"user","content":"ping"}]}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(chat["choices"][0]["message"]["content"], "fixture answer");
    assert_eq!(
        state
            .find_account_by_id(&account.id)
            .await
            .unwrap()
            .access_token
            .as_deref(),
        Some("hatch_sess=rotated")
    );
    let prompt = json!({"prompt":"picture","response_format":"url"});
    let picture = submit(
        &state,
        "/v1/images/generations",
        "image",
        prompt.clone(),
        StatusCode::OK,
    )
    .await;
    let again = submit(
        &state,
        "/v1/images/generations",
        "image",
        prompt,
        StatusCode::OK,
    )
    .await;
    assert_eq!(picture["id"], again["id"]);
    let content = picture["data"][0]["url"].as_str().unwrap();
    signed_catalog_get(&state, "web-b", content, StatusCode::NOT_FOUND).await;
    let req = Request::builder().uri(content).body(Body::empty()).unwrap();
    let res = app_router(state.clone())
        .oneshot(router_ingress_request(req, "download", Some("web-a")).await)
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        axum::body::to_bytes(res.into_body(), 1024)
            .await
            .unwrap()
            .as_ref(),
        b"fixture"
    );
    submit(
        &state,
        "/v1/images/generations",
        "image",
        json!({"prompt":"other"}),
        StatusCode::CONFLICT,
    )
    .await;
    state
        .mutate_shares_immediate(|shares| {
            shares
                .shares
                .iter_mut()
                .find(|s| s.id == "web-a")
                .unwrap()
                .parallel_limit = Some(1)
        })
        .await
        .unwrap();
    let video = submit(
        &state,
        "/v1/videos/generations",
        "video",
        json!({"prompt":"hold"}),
        StatusCode::ACCEPTED,
    )
    .await;
    let id = video["id"].as_str().unwrap();
    let path = format!("/v1/videos/{id}");
    let replay = submit(
        &state,
        "/v1/videos/generations",
        "video",
        json!({"prompt":"hold"}),
        StatusCode::ACCEPTED,
    )
    .await;
    assert_eq!(replay["id"], id);
    let db = state.config_dir.join("muse-media.sqlite");
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            let has_checkpoint = rusqlite::Connection::open(&db)
                .unwrap()
                .query_row(
                    "SELECT thread IS NOT NULL FROM jobs WHERE id=?",
                    [id],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap();
            if has_checkpoint {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let busy = submit(
        &state,
        "/v1/videos/generations",
        "while-busy",
        json!({"prompt":"second"}),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(
        busy["error"]["code"],
        "tokenswitch_share_concurrency_limit_exceeded"
    );
    assert_eq!(
        signed_catalog_get(&state, "web-a", &path, StatusCode::OK).await["status"],
        "in_progress"
    );
    let req = Request::builder()
        .method("DELETE")
        .uri(&path)
        .body(Body::empty())
        .unwrap();
    let cancelled = request_json(
        &state,
        router_ingress_request(req, "cancel", Some("web-a")).await,
        StatusCode::OK,
    )
    .await;
    assert_eq!(cancelled["status"], "cancelled");
    signed_catalog_get(&state, "web-b", &path, StatusCode::NOT_FOUND).await;
    // Simulate restart after the checkpoint. Recovery may only read the original thread.
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            if let Some(guard) = state
                .account_refresh_locks
                .try_lock(ProviderType::MuseWeb, &account.id)
            {
                drop(guard);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE jobs SET process='old-process',status='in_progress' WHERE id=?",
            [id],
        )
        .unwrap();
    assert_eq!(
        signed_catalog_get(&state, "web-a", &path, StatusCode::OK).await["status"],
        "in_progress"
    );
    tokio::time::timeout(std::time::Duration::from_secs(8), async {
        loop {
            let status = signed_catalog_get(&state, "web-a", &path, StatusCode::OK).await;
            if status["status"] == "completed" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE jobs SET process='old-process',status='in_progress',thread=NULL WHERE id=?",
            [id],
        )
        .unwrap();
    assert_eq!(
        signed_catalog_get(&state, "web-a", &path, StatusCode::OK).await["status"],
        "interrupted"
    );
    state
        .mutate_shares_immediate(|shares| {
            let row = shares.shares.iter_mut().find(|s| s.id == "web-a").unwrap();
            let policy = row
                .grant_capabilities
                .as_mut()
                .unwrap()
                .get_mut("owner@example.com")
                .unwrap();
            policy.allowed_operations.clear();
            policy.operation_bindings.clear();
        })
        .await
        .unwrap();
    signed_catalog_get(&state, "web-a", content, StatusCode::FORBIDDEN).await;
}

#[tokio::test]
async fn muse_cancelled_login_rejects_late_receipt_and_persists_only_ciphertext() {
    let state = catalog_test_state("muse-persistence");
    let input:crate::domain::accounts::store::UpsertAccountInput=serde_json::from_value(json!({
        "id":"muse-secret-test","providerType":"muse_oauth","accessToken":"fixture-inference-secret",
        "raw":{"museDeviceAccessToken":"dca:private-grant"}
    })).unwrap();
    let now = crate::infra::time::now_ms() as i64;
    state
        .bind_device_flow_principal(
            ProviderType::MuseOAuth,
            "local-handle".into(),
            "admin".into(),
            now + 60000,
            now,
        )
        .await;
    let guard = state.lock_managed_auth_operations().await;
    assert!(
        state
            .remove_device_flow_for_principal_under_managed_auth_guard(
                &guard,
                ProviderType::MuseOAuth,
                "local-handle",
                "admin",
                now
            )
            .await
    );
    drop(guard);
    assert!(super::accounts::persist_completed_device_login(
        &state,
        ProviderType::MuseOAuth,
        "local-handle",
        "admin",
        input.clone()
    )
    .await
    .is_err());
    assert!(state.find_account_by_id("muse-secret-test").await.is_none());
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    let stored = state
        .mutate_accounts_immediate(|store| {
            crate::domain::accounts::managers::manager_for(ProviderType::MuseOAuth)
                .finish_login(store, input.clone())
                .unwrap()
        })
        .await
        .unwrap();
    let payload: String = rusqlite::Connection::open(state.config_dir.join("server-store.sqlite3"))
        .unwrap()
        .query_row(
            "SELECT payload_json FROM accounts WHERE account_id=?",
            [&stored.id],
            |r| r.get(0),
        )
        .unwrap();
    let data: Value = serde_json::from_str(&payload).unwrap();
    for key in [
        &data["accessToken"],
        &data["raw"]["museDeviceAccessToken"],
        &data["raw"]["museScopePrivateKey"],
    ] {
        assert!(key.as_str().is_some_and(|v| v.starts_with("ccenc:")));
    }
    let view = serde_json::to_string(&AccountPublicView::from(&stored)).unwrap();
    for secret in [
        "fixture-inference-secret",
        "dca:private-grant",
        stored.raw.as_ref().unwrap()["museScopePrivateKey"]
            .as_str()
            .unwrap(),
    ] {
        assert!(!view.contains(secret) && !payload.contains(secret));
    }
    state.reload_persistent_stores().await.unwrap();
    assert_eq!(
        state
            .find_account_by_id(&stored.id)
            .await
            .unwrap()
            .access_token,
        stored.access_token
    );
    let replaced = state
        .mutate_accounts_immediate(|store| {
            assert!(store.delete(&stored.id));
            crate::domain::accounts::managers::manager_for(ProviderType::MuseOAuth)
                .finish_login(store, input.clone())
                .unwrap()
        })
        .await
        .unwrap();
    assert!(replaced.auth_identity_generation > stored.auth_identity_generation);
    state
        .mutate_accounts_immediate(|store| store.delete(&stored.id))
        .await
        .unwrap();
    state.reload_persistent_stores().await.unwrap();
    let after_restart = state
        .mutate_accounts_immediate(|store| {
            crate::domain::accounts::managers::manager_for(ProviderType::MuseOAuth)
                .finish_login(store, input)
                .unwrap()
        })
        .await
        .unwrap();
    assert!(after_restart.auth_identity_generation > replaced.auth_identity_generation);
}
