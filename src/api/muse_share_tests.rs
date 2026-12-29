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

async fn install_muse_binding(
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
    configure_test_share_binding(state, share, app, provider_id, kind).await;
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
    install_muse_binding(state, share, app, kind, account, generation, origin).await;
    let provider_id = format!("{share}-provider");
    let plan = state
        .provider_runtime_plan(app, &provider_id)
        .await
        .unwrap();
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
    let sends = Arc::new(AtomicUsize::new(0));
    let sent = sends.clone();
    let upstream=Router::new().route("/key",post(move |headers:HeaderMap,Json(doc):Json<Value>|{
        let counter=counter.clone();async move{
            assert_eq!(headers[AUTHORIZATION],"Bearer dca:fixture");assert_eq!(doc["dca_token"],"dca:fixture");
            counter.fetch_add(1,Ordering::SeqCst);
            Json(json!({"api_key":"renewed","is_subs_active":true,"subs_tier_name":"Pro","base_url":"https://untrusted.invalid"}))
        }
    })).route("/v1/responses",post(move |headers:HeaderMap,Json(doc):Json<Value>| {
        sent.fetch_add(1,Ordering::SeqCst);
        async move{
        if headers[AUTHORIZATION]=="Bearer initial" {return StatusCode::UNAUTHORIZED.into_response();}
        assert_eq!(headers[AUTHORIZATION],"Bearer renewed");
        if matches!(doc["input"].as_str(),Some("json-401"|"json-429")) {
            return Json(json!({"type":"response.done","response":{"status":"failed","subscription":{"tier":"private_plan"},
                "error":{"code":if doc["input"]=="json-401" {401}else{429},"retry_after":12,"message":"private_muse_body"},
                "usage":{"input_tokens":7,"output_tokens":2,"total_tokens":9}}})).into_response();
        }
        if doc["input"]=="json-unknown" {
            return Json(json!({"type":"response.done","response":{"status":"failed","error":{"code":401}}})).into_response();
        }
        if doc["input"]=="attestation" {
            return (StatusCode::FORBIDDEN,Json(json!({"error":{"code":"client_attestation_required","message":"private_body"}}))).into_response();
        }
        if doc["input"]=="schema" {
            assert_eq!(doc["tools"][0]["parameters"]["properties"]["count"]["type"],"integer");
            assert!(doc["tools"][0]["parameters"].get("$defs").is_none());
        }
        if doc["instructions"].as_str().is_some_and(|s|s.starts_with("Summarize the conversation")) {
            assert_eq!(doc["stream"],false);
            assert!(doc.get("tools").is_none());
            assert!(!doc["input"].to_string().contains("compaction_trigger"));
        }
        if doc["input"][1]["content"]=="after summary" {
            assert!(doc["input"][0]["content"].as_str().unwrap().contains("fixture reply"));
            assert!(doc["input"][0].get("encrypted_content").is_none());
        }
        if doc["model"]=="muse-wonder-1.0" {
            return (StatusCode::FORBIDDEN,Json(json!({"error":{"code":"model_access_denied"}}))).into_response();
        }
        if matches!(doc["input"].as_str(),Some("in-band"|"in-band-401"|"refusal"|"substitute")){
            let event=match doc["input"].as_str().unwrap(){
                "refusal"=>json!({"type":"response.completed","response":{"status":"completed","output":[{"type":"message","content":[{"type":"refusal","refusal":"declined"}]}]}}),
                "substitute"=>json!({"type":"response.completed","response":{"model":"muse-ember-1.1","status":"completed","output":[]}}),
                _=>json!({"type":"response.failed","response":{"status":"failed","usage":{"input_tokens":4,"output_tokens":1,"total_tokens":5},"error":{"code":if doc["input"]=="in-band"{429}else{401},"retry_after":12,"message":"private_muse_body"}}}),
            };
            let receipt=json!({"type":"response.subscription_usage","subscription":{"tier":"private_muse_plan","weekly":{"used_percent":0},"window":{"used_percent":45,"window_duration_mins":300}}});
            return ([(axum::http::header::CONTENT_TYPE,"text/event-stream")],format!("data: {event}\n\ndata: {receipt}\n\n")).into_response();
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
        // Match the fixture text in both native and adapted Responses items.
        // Each App uses the same account and advances its weekly consumption.
        let wire_input = doc["input"].to_string();
        let offset = if wire_input.contains("muse-gemini-") {6}
            else if wire_input.contains("muse-claude-") {3} else {0};
        let receipt_case = ["early-matching","early-other","late-other","late-denied","late-receipt","late-stream"]
            .into_iter().find(|case|wire_input.contains(case));
        if let Some(input @ ("early-matching" | "early-other" | "late-other" | "late-denied")) = receipt_case {
            let id = if input.ends_with("other") {"other-id"} else {"upstream-id"};
            let percent = if input == "early-matching" {19 + offset} else {83};
            let receipt = json!({"type":"response.subscription_usage","response_id":id,"success":input!="late-denied","subscription":{"tier":"private_late_plan","weekly":{"used_percent":percent}}});
            let terminal = json!({"type":"response.completed","response":completed});
            let (first,second) = if input.starts_with("early") {(receipt,terminal)} else {(terminal,receipt)};
            return ([(axum::http::header::CONTENT_TYPE,"text/event-stream")],format!("data: {first}\n\n: ping\n\ndata: {second}\n\n")).into_response();
        }
        if matches!(receipt_case,Some("late-receipt" | "late-stream")) {
            let streamed = receipt_case == Some("late-stream");
            let percent = if streamed {18 + offset} else {17 + offset};
            let terminal = json!({"type":"response.completed","response":completed});
            let stream = async_stream::stream! {
                let ping = "event: ping\ndata: {\"type\":\"ping\"}\n\n";
                let (head,tail) = if streamed { ("",ping) } else { (ping,"") };
                yield Ok::<_,std::io::Error>(bytes::Bytes::from(format!("data: {terminal}\n\n{head}")));
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                yield Ok(bytes::Bytes::from(format!("{tail}event: response.sub")));
                yield Ok(bytes::Bytes::from_static(b"scription_usage\ndata: {\"subscription\":{}}\n\n"));
                for n in [percent,91] {
                    let receipt = json!({"type":"response.subscription_usage","subscription":{"tier":"private_late_plan","weekly":{"used_percent":n},"window":{"used_percent":45,"window_duration_mins":300}}});
                    yield Ok(bytes::Bytes::from(format!("event: response.subscription_usage\ndata: {receipt}\n\n")));
                }
            };
            return ([(axum::http::header::CONTENT_TYPE,"text/event-stream")], Body::from_stream(stream)).into_response();
        }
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
        }
    }));
    let upstream = upstream
        .route(
            "/muse-code/config",
            get(|headers: HeaderMap| async move {
                assert_eq!(headers[AUTHORIZATION], "Bearer renewed");
                if headers.get("if-none-match").is_some_and(|v| v == "fixture") {
                    return (
                        StatusCode::NOT_MODIFIED,
                        [
                            ("etag", "fixture"),
                            ("cache-control", "public, max-age=10"),
                            ("x-private", "hidden"),
                        ],
                    )
                        .into_response();
                }
                Json(json!({"channel":"public"})).into_response()
            }),
        )
        .route(
            "/muse-code/search",
            post(|headers: HeaderMap, Json(doc): Json<Value>| async move {
                assert_eq!(headers[AUTHORIZATION], "Bearer renewed");
                if doc["query"] == "rate" {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        [("retry-after", "13")],
                        Json(json!({"error":{"message":"private_cli_error"}})),
                    )
                        .into_response();
                }
                assert_eq!(doc["query"], "fixture");
                Json(json!({"results":[]})).into_response()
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
    let stale = state.find_account_by_id("muse-bound").await.unwrap();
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
    // An upstream substitution and late receipts from the pre-renewal key
    // must not grant or revoke a model on the current key.
    let replacement = invoke(
        &state,
        "/v1/responses",
        "muse-codex",
        json!({"model":"muse-spark-1.2","input":"substitute"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(replacement["model"], "muse-ember-1.1");
    state
        .observe_muse_model(&stale, "muse-spark-1.2", false)
        .await;
    state
        .observe_muse_subscription(&stale, &json!({"weekly":{"used_percent":99}}), None)
        .await;
    let current = state.find_account_by_id("muse-bound").await.unwrap();
    assert_ne!(current.quota_percent, Some(99.0));
    for id in ["muse-spark-1.2", "muse-ember-1.1"] {
        assert_eq!(
            crate::domain::muse::model_observation(
                &current,
                id,
                crate::infra::time::now_ms() as i64
            ),
            None
        );
    }
    let reported = state
        .usage_snapshot()
        .await
        .latest_filtered(Default::default());
    assert!(reported.iter().all(|log| log.share_block.is_none()));
    assert!(reported.iter().any(
        |log| log.reported_model.as_deref() == Some("muse-ember-1.1")
            && log.reported_model_mismatch == Some(true)
    ));
    for (path, input, status) in [
        ("/v1/responses", "json-401", StatusCode::UNAUTHORIZED),
        ("/v1/responses", "json-429", StatusCode::TOO_MANY_REQUESTS),
        ("/v1/responses", "in-band", StatusCode::TOO_MANY_REQUESTS),
        ("/v1/responses", "in-band-401", StatusCode::UNAUTHORIZED),
        ("/muse-code/search", "rate", StatusCode::TOO_MANY_REQUESTS),
    ] {
        let request = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"model":"muse-spark-1.3","input":input,"query":input}).to_string(),
            ))
            .unwrap();
        let before = sends.load(Ordering::SeqCst);
        let response = app_router(state.clone())
            .oneshot(router_ingress_request(request, "muse-errors", Some("muse-codex")).await)
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(
            response.headers().get("retry-after").unwrap(),
            if input == "rate" { "13" } else { "12" }
        );
        let error = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&error).contains("private_"));
        if path == "/v1/responses" {
            assert_eq!(sends.load(Ordering::SeqCst), before + 1);
            let logs = state
                .usage_snapshot()
                .await
                .latest_filtered(Default::default());
            assert!(
                logs.iter().any(|log| log.status_code == status.as_u16()
                    && log.total_tokens == Some(if input.starts_with("json") { 9 } else { 5 })),
                "missing failure usage for {input}"
            );
        }
    }
    let before = sends.load(Ordering::SeqCst);
    invoke(
        &state,
        "/v1/responses",
        "muse-codex",
        json!({"model":"muse-spark-1.3","input":"json-unknown"}),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert_eq!(sends.load(Ordering::SeqCst), before + 1);
    let failed = state
        .usage_snapshot()
        .await
        .latest_filtered(Default::default());
    assert!(failed.iter().any(|log| log.status_code == 401
        && log.failure_kind.as_deref() == Some("upstream_outcome_unknown")));
    let attestation = invoke(
        &state,
        "/v1/responses",
        "muse-codex",
        json!({"model":"muse-spark-1.3","input":"attestation"}),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert!(attestation
        .to_string()
        .contains("client_attestation_required"));
    assert_eq!(mints.load(Ordering::SeqCst), 1);
    state.record_muse_key_rejection(&stale).await;
    let quota = state.find_account_by_id("muse-bound").await.unwrap();
    assert!(quota.rate_limited_until.is_none());
    assert_eq!(quota.quota_percent, Some(0.0));
    let summary = crate::api::map_managed_auth_account(&quota, "muse_oauth", None);
    assert_eq!(summary["museCredentials"]["canInfer"], true);
    assert_eq!(summary["museCredentials"]["keyRejected"], false);
    assert_eq!(summary["museQuota"]["tiers"][1]["windowDurationMins"], 300);
    assert!(summary["museQuota"]["tiers"][1]["observedAtMs"].is_number());
    assert_eq!(summary["museCredentials"]["canReissue"], true);
    assert_eq!(summary["museQuota"]["tiers"][1]["utilization"], 45.0);
    assert!(!summary.to_string().contains("dca:fixture"));
    assert!(!summary.to_string().contains("private_muse_plan"));
    assert_eq!(quota.quota.unwrap().tiers[1].utilization, Some(45.0));
    let request = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"model":"muse-spark-1.3","input":"in-band","stream":true}).to_string(),
        ))
        .unwrap();
    let response = app_router(state.clone())
        .oneshot(router_ingress_request(request, "muse-failed", Some("muse-codex")).await)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let error = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    let wire = String::from_utf8_lossy(&error);
    assert!(
        wire.contains("response.failed")
            && wire.contains("rate_limit_exceeded")
            && !wire.contains("private_"),
        "{wire}"
    );
    let request = Request::builder()
        .uri("/muse-code/config")
        .header("if-none-match", "fixture")
        .body(Body::empty())
        .unwrap();
    let response = app_router(state.clone())
        .oneshot(router_ingress_request(request, "muse-config", Some("muse-codex")).await)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(response.headers()["etag"], "fixture");
    assert_eq!(response.headers()["cache-control"], "private, max-age=10");
    assert!(response.headers().get("x-private").is_none());
    let refusal = invoke(
        &state,
        "/v1/responses",
        "muse-codex",
        json!({"model":"muse-spark-1.3","input":"refusal"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(refusal["output"][0]["content"][0]["refusal"], "declined");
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
    for (share, offset) in [
        ("muse-codex", 0.0),
        ("muse-claude", 3.0),
        ("muse-gemini", 6.0),
    ] {
        for (case, stream, percent) in [
            ("late-receipt", false, 17.0),
            ("late-stream", true, 18.0),
            ("early-matching", false, 19.0),
            ("early-other", true, 19.0),
            ("late-other", false, 19.0),
            ("late-denied", true, 19.0),
        ] {
            let input = format!("{share}-{case}");
            let percent = percent + offset;
            let before = sends.load(Ordering::SeqCst);
            let (path, body) = match share {
                "muse-claude" => (
                    "/v1/messages",
                    json!({"model":"muse-spark-1.3","stream":stream,"max_tokens":100,
                "messages":[{"role":"user","content":input}]}),
                ),
                "muse-gemini" => (
                    if stream {
                        "/v1beta/models/muse-spark-1.3:streamGenerateContent?alt=sse"
                    } else {
                        "/v1beta/models/muse-spark-1.3:generateContent"
                    },
                    json!({"contents":[{"role":"user","parts":[{"text":input}]}]}),
                ),
                _ => (
                    "/v1/responses",
                    json!({"model":"muse-spark-1.3","input":input,"stream":stream}),
                ),
            };
            let req = Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let res = app_router(state.clone())
                .oneshot(router_ingress_request(req, &input, Some(share)).await)
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK);
            let data = axum::body::to_bytes(res.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let public = std::str::from_utf8(&data).unwrap();
            assert!(
                public.contains("fixture reply")
                    && !public.contains("private_late_plan")
                    && !public.contains("subscription_usage"),
                "{share} {input} did not return the expected public reply {public}"
            );
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                while state
                    .find_account_by_id("muse-bound")
                    .await
                    .unwrap()
                    .quota_percent
                    != Some(percent)
                {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("missing expected quota {percent} for {share} {input}"));
            assert_eq!(sends.load(Ordering::SeqCst), before + 1);
        }
        // Wait through the bounded reader's deadline before checking rejected receipts.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            state
                .find_account_by_id("muse-bound")
                .await
                .unwrap()
                .quota_percent,
            Some(19.0 + offset)
        );
    }
    let rows = signed_catalog_get(&state, "muse-codex", "/muse-code/models", StatusCode::OK).await;
    assert!(rows["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["id"] == "muse-spark-1.3"));
    muse_probe(&state, "muse-codex-provider", "muse-spark-1.3").await;
    let before = sends.load(Ordering::SeqCst);
    let trigger = json!({"model":"muse-spark-1.3","input":[{"role":"user","content":"history"},{"type":"compaction_trigger"}]});
    let summary = invoke(
        &state,
        "/v1/responses",
        "muse-codex",
        trigger.clone(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(summary["usage"]["total_tokens"], 5);
    assert_eq!(summary["output"][0]["type"], "compaction");
    assert!(!summary.to_string().contains("fixture reply"));
    let resume = json!({"model":"muse-spark-1.3","input":[summary["output"][0],{"role":"user","content":"after summary"}]});
    invoke(
        &state,
        "/v1/responses",
        "second-muse-codex",
        resume.clone(),
        StatusCode::BAD_REQUEST,
    )
    .await;
    invoke(
        &state,
        "/v1/responses",
        "muse-codex",
        resume,
        StatusCode::OK,
    )
    .await;
    assert_eq!(sends.load(Ordering::SeqCst), before + 2);
    let mut stream = trigger;
    stream["stream"] = json!(true);
    let req = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("content-type", "application/json")
        .body(Body::from(stream.to_string()))
        .unwrap();
    let response = app_router(state.clone())
        .oneshot(router_ingress_request(req, "muse-compaction", Some("muse-codex")).await)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&bytes);
    assert!(
        text.contains("muse-summary-v1.")
            && text.contains("response.completed")
            && !text.contains("fixture reply"),
        "{text}"
    );
    assert_eq!(sends.load(Ordering::SeqCst), before + 3);
    invoke(&state,"/v1/responses","muse-codex",json!({"model":"muse-spark-1.3","input":"schema","tools":[{"type":"function","name":"lookup","parameters":{"type":"object","$defs":{"Count":{"type":"integer"}},"properties":{"count":{"$ref":"#/$defs/Count"}}}}]}),StatusCode::OK).await;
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
    for (id, raw) in [
        ("key-only", json!({"museScopePrivateKey":"key-only"})),
        (
            "expired-grant",
            json!({"museScopePrivateKey":"expired-grant","museDeviceAccessToken":"dca:fixture","museDeviceExpiresAtMs":1,"testMuseMintUrl":format!("{origin}/key")}),
        ),
    ] {
        let account = state
            .mutate_accounts_immediate(move |store| {
                store.upsert(
                    serde_json::from_value(json!({
                        "id":id,"providerType":"muse_oauth","accessToken":"renewed","raw":raw
                    }))
                    .unwrap(),
                )
            })
            .await
            .unwrap();
        install_muse_share(
            &state,
            id,
            AppKind::Codex,
            ProviderType::MuseOAuth,
            &account.id,
            account.auth_identity_generation,
            &origin,
        )
        .await;
        invoke(
            &state,
            "/v1/responses",
            id,
            json!({"model":"muse-spark-1.3","input":"hello"}),
            StatusCode::OK,
        )
        .await;
    }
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
    install_muse_share(
        &state,
        "web-claude",
        AppKind::Claude,
        ProviderType::MuseWeb,
        &account.id,
        account.auth_identity_generation,
        "",
    )
    .await;
    let quota = Request::builder()
        .uri("/api/accounts/web-account/quota?refresh=true")
        .header("authorization", "Bearer catalog-admin")
        .body(Body::empty())
        .unwrap();
    let snapshot = request_json(&state, quota, StatusCode::OK).await;
    assert_eq!(snapshot["account"]["quotaPercent"], 0.0);
    assert!(!snapshot.to_string().contains("hatch_sess"));
    let current = state.find_account_by_id("web-account").await.unwrap();
    let summary = crate::api::map_managed_auth_account(&current, "muse_web", None);
    assert_eq!(summary["museHealth"]["authentication"], "valid");
    assert_eq!(summary["museQuota"]["tiers"][0]["utilization"], 0.0);
    assert_eq!(summary["museQuota"]["extra"]["extraUsedPercent"], 7.25);
    assert_eq!(summary["museQuota"]["extra"]["resetText"], "10月30日");
    assert_eq!(summary["museQuota"]["extra"]["balance"], "剩餘 20 億個憑證");
    assert!(!summary.to_string().contains("hatch_sess"));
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
    let stream_req=Request::builder().method("POST").uri("/v1/chat/completions").header("content-type","application/json")
        .body(Body::from(json!({"model":"muse-chat","stream":true,"messages":[{"role":"user","content":"ping"}]}).to_string())).unwrap();
    let response = app_router(state.clone())
        .oneshot(router_ingress_request(stream_req, "muse-web-stream", Some("web-a")).await)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    use futures_util::StreamExt as _;
    let mut stream = response.into_body().into_data_stream();
    let first = stream.next().await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&first).contains("fixture "));
    let mut rest = Vec::new();
    while let Some(chunk) = stream.next().await {
        rest.extend_from_slice(&chunk.unwrap());
    }
    assert!(
        String::from_utf8_lossy(&rest).contains("answer")
            && String::from_utf8_lossy(&rest).contains("[DONE]")
    );
    let claude_req=Request::builder().method("POST").uri("/v1/messages").header("content-type","application/json")
        .body(Body::from(json!({"model":"muse-chat","max_tokens":100,"messages":[{"role":"user","content":[
            {"type":"text","text":"vision-test"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgpmaXh0dXJl"}}
        ]}]}).to_string())).unwrap();
    let message = request_json(
        &state,
        router_ingress_request(claude_req, "web-claude-image", Some("web-claude")).await,
        StatusCode::OK,
    )
    .await;
    assert!(message.to_string().contains("fixture answer"));
    let url = "data:image/png;base64,iVBORw0KGgpmaXh0dXJl";
    for (path, body) in [
        (
            "/v1/chat/completions",
            json!({"model":"muse-chat","messages":[{"role":"user","content":[{"type":"text","text":"vision-test"},{"type":"image_url","image_url":{"url":url}},{"type":"image_url","image_url":{"url":url}}]}]}),
        ),
        (
            "/v1/responses",
            json!({"model":"muse-chat","input":[{"role":"user","content":[{"type":"input_text","text":"vision-test"},{"type":"input_image","image_url":url}]}]}),
        ),
    ] {
        let vision = submit(&state, path, "chat-vision", body, StatusCode::OK).await;
        assert!(vision.to_string().contains("fixture answer"));
    }
    submit(&state,"/v1/chat/completions","reject-url",json!({"model":"muse-chat","messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"https://example.invalid/image"}}]}]}),StatusCode::BAD_REQUEST).await;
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
    let mut alias = json!({"prompt":"compatible","model":"muse-image-2.0"});
    let image = submit(
        &state,
        "/v1/images/generations",
        "alias",
        alias.clone(),
        StatusCode::OK,
    )
    .await;
    alias["model"] = json!("muse-image");
    assert_eq!(
        image["id"],
        submit(
            &state,
            "/v1/images/generations",
            "alias",
            alias,
            StatusCode::OK
        )
        .await["id"]
    );
    let implicit = submit(
        &state,
        "/v1/images/generations",
        "alias",
        json!({"prompt":"compatible"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(implicit["id"], image["id"]);
    let content = picture["data"][0]["url"].as_str().unwrap();
    let db = state.config_dir.join("muse-media.sqlite");
    let original: String = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT original FROM submission WHERE id=? AND settled=1",
            [picture["id"].as_str().unwrap()],
            |r| r.get(0),
        )
        .unwrap();
    let log: crate::domain::usage::store::UsageLog = serde_json::from_str(&original).unwrap();
    let prior = state
        .usage_snapshot()
        .await
        .request_detail(&log.request_id)
        .unwrap();
    assert_eq!(prior.image_count, Some(1));
    assert_eq!(prior.value_resources.unwrap().quantities["image.output"], 1);
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE submission SET settled=0 WHERE id=?",
            [picture["id"].as_str().unwrap()],
        )
        .unwrap();
    state.reconcile_muse_jobs(None).await.unwrap();
    let after = state
        .usage_snapshot()
        .await
        .request_detail(&log.request_id)
        .unwrap();
    assert_eq!(prior.usage_revision, after.usage_revision);
    let invalid = submit(
        &state,
        "/v1/images/generations",
        "bad-size",
        json!({"prompt":"picture","size":"1024x1024"}),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert!(invalid.to_string().contains("media"));
    let async_image = submit(
        &state,
        "/v1/images/generations",
        "async",
        json!({"prompt":"draw","async":true}),
        StatusCode::ACCEPTED,
    )
    .await;
    let path = format!("/v1/muse/media/{}", async_image["id"].as_str().unwrap());
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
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
        b"\x89PNG\r\n\x1a\nfixture"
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
        "/v1/videos",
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
    // Simulate a fresh process after a transient read failure. The failed
    // generation cannot be resubmitted or charged against the status request.
    let resumed = submit(
        &state,
        "/v1/videos",
        "recoverable",
        json!({"prompt":"recoverable"}),
        StatusCode::ACCEPTED,
    )
    .await;
    let id = resumed["id"].as_str().unwrap();
    let path = format!("/v1/videos/{id}");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let released: bool = rusqlite::Connection::open(&db)
                .unwrap()
                .query_row(
                    "SELECT process='' AND thread IS NOT NULL FROM jobs WHERE id=?",
                    [id],
                    |r| r.get(0),
                )
                .unwrap();
            if released {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let waiting = signed_catalog_get(&state, "web-a", &path, StatusCode::OK).await;
    assert_eq!(waiting["error"]["code"], "muse_media_pending");
    assert!(waiting["retry_after"].as_u64().unwrap() > 0);
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute("UPDATE recovery SET next_ms=0 WHERE id=?", [id])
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
    let original: String = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT original FROM submission WHERE id=? AND settled=1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    let original: crate::domain::usage::store::UsageLog = serde_json::from_str(&original).unwrap();
    let usage = state
        .usage_snapshot()
        .await
        .request_detail(&original.request_id)
        .unwrap();
    assert_eq!(usage.media_task_id.as_deref(), Some(id));
    assert_eq!(usage.attempt_count, 1);
    assert_eq!(usage.media_status.as_deref(), Some("completed"));
    assert_eq!(
        usage.value_resources.unwrap().quantities["video.output_millisecond"],
        3750
    );
    assert_eq!(usage.video_duration_seconds, Some(4));
    let again = submit(
        &state,
        "/v1/videos",
        "recoverable",
        json!({"prompt":"recoverable"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(again["id"], id);
    assert_eq!(
        state
            .usage_snapshot()
            .await
            .request_detail(&original.request_id)
            .unwrap()
            .usage_revision,
        usage.usage_revision
    );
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
    for (prompt, reason) in [
        ("refusal-test", "muse_media_refused"),
        ("quota-test", "muse_media_quota_exhausted"),
    ] {
        let input = json!({"model":"muse-video-2.0","prompt":prompt});
        let task = submit(
            &state,
            "/v1/videos",
            prompt,
            input.clone(),
            StatusCode::ACCEPTED,
        )
        .await;
        let path = format!("/v1/videos/{}", task["id"].as_str().unwrap());
        let terminal = tokio::time::timeout(std::time::Duration::from_secs(8), async {
            loop {
                let doc = signed_catalog_get(&state, "web-a", &path, StatusCode::OK).await;
                if doc["status"] != "in_progress" {
                    break doc;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(terminal["status"], "failed");
        assert_eq!(terminal["error"]["code"], reason);
        let again = submit(&state, "/v1/videos", prompt, input, StatusCode::OK).await;
        assert_eq!(again["id"], task["id"]);
        assert_eq!(again["error"]["code"], reason);
        assert!(again["recovery_attempts"].is_null());
    }
    submit(
        &state,
        "/v1/videos",
        "cooldown",
        json!({"prompt":"new"}),
        StatusCode::TOO_MANY_REQUESTS,
    )
    .await;
    submit(
        &state,
        "/v1/images/generations",
        "still-image",
        json!({"prompt":"still available"}),
        StatusCode::OK,
    )
    .await;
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
    // Hold the per-account queue until the original Share is revoked.
    let guard = state
        .account_refresh_locks
        .lock(ProviderType::MuseWeb, &account.id)
        .await;
    let plan = state
        .provider_runtime_plan(AppKind::Codex, "web-b-provider")
        .await
        .unwrap();
    let ctx = crate::domain::usage::store::UsageLogContext {
        quota_app: Some(AppKind::Codex),
        share_id: Some("web-b".into()),
        user_email: Some("owner@example.com".into()),
        ..Default::default()
    };
    let queued = state.run_muse_browser(
        &account,
        json!({"action":"text","prompt":"wait-to-submit"}),
        None,
        Some((&ctx, &plan, "muse-chat", None, None)),
    );
    tokio::pin!(queued);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(30), &mut queued)
            .await
            .is_err()
    );
    state
        .mutate_shares_immediate(|shares| shares.pause("web-b").unwrap())
        .await
        .unwrap();
    drop(guard);
    assert_eq!(queued.await.err().unwrap().status, 403);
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

// Use the same tariff as the signed Share fixtures, with an explicit alias.
// A Usage row alone is insufficient proof that the ledger settled the attempt.
async fn meter_muse_share(state: &ServerState, id: &str) {
    use crate::clients::router::client::RouterShareCapabilities;
    use crate::domain::usage::value_pricing::{
        PricingSnapshot, UnpricedUsage, ValueQuota, TARIFF_POLICY,
    };
    use crate::repository::server_sqlite::value_quota as ledger;
    let config = state.config_snapshot().await;
    state
        .record_router_quota_capability(
            &config,
            RouterShareCapabilities {
                share_contract_version: 12,
                capabilities: vec![
                    "usdEquivalentQuotaV1".into(),
                    "quotaUnitConversionV1".into(),
                ],
            },
        )
        .await;
    let scope = ledger::Scope {
        router_url: config.router_api_base().unwrap().into(),
        installation_id: TEST_INSTALLATION_ID.into(),
        share_id: id.into(),
        email: "owner@example.com".into(),
        entitlement_id: None,
    };
    let fixture: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/share-value-pricing-v1.json"
    ))
    .unwrap();
    let mut pricing: PricingSnapshot = serde_json::from_value(fixture["snapshot"].clone()).unwrap();
    pricing
        .exact_aliases
        .insert("muse-spark-1.3".into(), "text-model".into());
    let revision = pricing.revision().unwrap();
    ledger::install_snapshot(
        &state.config_dir,
        &scope,
        &revision,
        &pricing,
        crate::infra::time::now_ms() as i64,
    )
    .unwrap();
    ledger::activate_snapshot(&state.config_dir, &scope, &revision).unwrap();
    let share = state.shares.read().await.get(id).unwrap().clone();
    let grant = &share.user_grants[&scope.email];
    let mut policy = grant.policy.clone();
    policy.value_quota = Some(ValueQuota {
        limit_usd_micros: "10000000".into(),
        tariff_policy_id: TARIFF_POLICY.into(),
        unpriced_usage: UnpricedUsage::Reject,
    });
    let preview = state
        .preview_share_value_quota(
            id,
            share.config_revision,
            [(scope.email.clone(), policy.clone())].into(),
        )
        .await
        .unwrap();
    assert_eq!(preview["ready"], true, "{preview}");
    let patch=serde_json::from_value(json!({
        "editContext":{"operationId":format!("meter-{id}"),"expectedConfigRevision":share.config_revision},
        "userGrantEdits":{(&scope.email):{"expectedRevision":grant.revision,"policy":policy}},
        "userQuotaConversions":{(&scope.email):{"credential":preview["rows"][0]["conversionCredential"]}}
    })).unwrap();
    state
        .apply_share_settings_patch_immediate(id, patch)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn muse_signed_disconnects_and_http_401_with_execution_evidence_settle_once() {
    use futures_util::StreamExt;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let sends = Arc::new(AtomicUsize::new(0));
    let mints = Arc::new(AtomicUsize::new(0));
    let counter = sends.clone();
    let handler = move |Json(doc): Json<Value>| {
        counter.fetch_add(1, Ordering::SeqCst);
        async move {
            let usage = json!({"input_tokens":3,"output_tokens":2,"total_tokens":5});
            if doc["stream"] == true {
                let mut data=String::from("event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"reply\",\"output_index\":0,\"content_index\":0}\n\n");
                if doc["input"] == "muse-after" {
                    let done = json!({"type":"response.completed","response":{"id":"resp_stream","model":"muse-spark-1.3","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"reply"}]}],"usage":usage}});
                    data.push_str(&format!("event: response.completed\ndata: {done}\n\n"));
                }
                // No EOF. Dropping the downstream body must make progress on its own.
                let chunks = futures_util::stream::once(async move {
                    Ok::<_, std::io::Error>(bytes::Bytes::from(data))
                })
                .chain(futures_util::stream::pending());
                return (
                    [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    Body::from_stream(chunks),
                )
                    .into_response();
            }
            let mut failure = json!({"response":{"status":"failed","error":{"code":401,"message":"private_error"}}});
            if doc["input"] == "muse-output" {
                failure["response"]["output"] = json!([{"type":"message","content":[{"type":"output_text","text":"private_text"}]}]);
            } else {
                failure["response"]["usage"] = usage;
            }
            (StatusCode::UNAUTHORIZED, Json(failure)).into_response()
        }
    };
    let issued = mints.clone();
    let upstream = Router::new()
        .route("/v1/responses", post(handler.clone()))
        .route("/muse-code/search", post(handler))
        .route(
            "/key",
            post(move || {
                issued.fetch_add(1, Ordering::SeqCst);
                async { Json(json!({"api_key":"unexpected","is_subs_active":true})) }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let state = catalog_test_state("muse-settlement");
    configure_test_router(&state).await;
    let mut config = state.config_snapshot().await;
    config.router.url = Some("http://127.0.0.1:9".into());
    config.owner.email = Some("owner@example.com".into());
    state.replace_config(config).await.unwrap();
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    for id in [
        "muse-after",
        "muse-before",
        "muse-measured",
        "muse-output",
        "muse-search",
    ] {
        let account=state.mutate_accounts_immediate(|store|store.upsert(serde_json::from_value(json!({
            "id":id,"providerType":"muse_oauth","accessToken":id,"raw":{"museScopePrivateKey":id,"museDeviceAccessToken":"dca:fixture","testMuseMintUrl":format!("{origin}/key")}
        })).unwrap())).await.unwrap();
        let search = id == "muse-search";
        if search {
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
        } else {
            install_muse_binding(
                &state,
                id,
                AppKind::Codex,
                ProviderType::MuseOAuth,
                id,
                account.auth_identity_generation,
                &origin,
            )
            .await;
            meter_muse_share(&state, id).await;
        }
        let stream = matches!(id, "muse-before" | "muse-after");
        let body = if search {
            json!({"query":"fixture"})
        } else {
            json!({"model":"muse-spark-1.3","input":id,"stream":stream,"max_output_tokens":32})
        };
        let request = Request::builder()
            .method("POST")
            .uri(if search {
                "/muse-code/search"
            } else {
                "/v1/responses"
            })
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let before = sends.load(Ordering::SeqCst);
        let response = app_router(state.clone())
            .oneshot(router_ingress_request(request, id, Some(id)).await)
            .await
            .unwrap();
        let status = response.status();
        if stream && status == StatusCode::OK {
            let mut frames = response.into_body().into_data_stream();
            let stop = if id == "muse-after" {
                "response.completed"
            } else {
                "response.output_text.delta"
            };
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let mut received = String::new();
                while !received.contains(stop) {
                    let bytes = frames.next().await.expect("missing Muse frame").unwrap();
                    received.push_str(std::str::from_utf8(&bytes).unwrap());
                }
            })
            .await
            .unwrap();
            drop(frames);
        } else {
            let bytes = axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap();
            let error = String::from_utf8_lossy(&bytes);
            assert!(
                !stream && status == StatusCode::UNAUTHORIZED && !error.contains("private_"),
                "{id}: {status}, {error}"
            );
        }
        state.drain_usage_finalizers().await;
        assert_eq!(sends.load(Ordering::SeqCst), before + 1, "{id}");
        assert_eq!(mints.load(Ordering::SeqCst), 0, "{id}");
        let logs = state
            .usage_snapshot()
            .await
            .latest_filtered(Default::default());
        let rows = logs
            .iter()
            .filter(|l| l.share_id.as_deref() == Some(id))
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 1, "{id}");
        let row = rows[0];
        assert_eq!(row.attempt_count, 1, "{id}");
        if stream {
            assert_eq!(
                row.stream_status.as_deref(),
                Some(if id == "muse-before" {
                    "client_cancelled"
                } else {
                    "completed"
                }),
                "{id}"
            );
        } else {
            assert_eq!(row.status_code, 401);
            assert_eq!(
                row.failure_kind.as_deref(),
                Some(if id == "muse-output" {
                    "upstream_outcome_unknown"
                } else {
                    "muse_response_failed"
                })
            );
        }
        let measured = matches!(id, "muse-after" | "muse-measured" | "muse-search");
        if measured {
            assert_eq!(row.total_tokens, Some(5), "{id}");
        }
        if !search {
            let report = state
                .value_quota_breakdown(id, "owner@example.com")
                .await
                .unwrap();
            assert_eq!(report["rows"][0]["attempts"], 1, "{id} {report}");
            if measured {
                assert_eq!(
                    report["status"]["observedPicos"], "39000000",
                    "{id} {report}"
                );
                assert_eq!(report["status"]["pendingRiskPicos"], "0", "{id} {report}");
            } else {
                assert_ne!(report["status"]["pendingRiskPicos"], "0", "{id} {report}");
            }
        }
    }
    server.abort();
}
