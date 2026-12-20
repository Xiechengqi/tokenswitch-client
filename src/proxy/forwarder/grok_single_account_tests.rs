#[tokio::test]
async fn grok_403_is_request_scoped_only_with_content_evidence_on_each_transport() {
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let app = axum::Router::new().fallback(axum::routing::post(move || {
        let n = seen.fetch_add(1, Ordering::SeqCst);
        async move {
            match n {
                0 | 1 => (
                    StatusCode::FORBIDDEN,
                    axum::Json(json!({"error":{"code":"content_policy_violation"}})),
                )
                    .into_response(),
                2 => axum::Json(
                    json!({"id":"resp_ok","object":"response","status":"completed","output":[]}),
                )
                .into_response(),
                _ => (
                    StatusCode::FORBIDDEN,
                    axum::Json(json!({"error":"unclassified"})),
                )
                    .into_response(),
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = forwarder_test_state("grok-403-scope");
    let execution = install_grok_test_execution(
        &state,
        "grok403",
        format!("http://{address}/v1"),
        None,
        "synthetic",
        None,
        &[
            GrokAccountCapability::ImageGeneration,
            GrokAccountCapability::Websocket,
        ],
    )
    .await;
    let account_id = execution.managed_account_id().unwrap();
    let id = &execution.stored.provider.id;
    let handshake = tokio_tungstenite::tungstenite::http::Response::builder()
        .status(403)
        .body(Some(br#"{"error":"Text is sensitive."}"#.to_vec()))
        .unwrap();
    assert_eq!(
        responses_websocket_connect_error(
            &state,
            &execution,
            TungsteniteError::Http(handshake),
            None,
            None
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    let media = forward_grok_media_for_test_surface(
        state.clone(),
        id.clone(),
        Method::POST,
        "/images/generations".into(),
        HeaderMap::from_iter([(CONTENT_TYPE, HeaderValue::from_static("application/json"))]),
        Bytes::from_static(br#"{"prompt":"test","model":"grok-4.5"}"#),
    )
    .await
    .unwrap();
    assert_eq!(media.status(), StatusCode::FORBIDDEN);
    collect_response_body(media).await;
    ensure_grok_account_capability(&state, &execution, GrokAccountCapability::ImageGeneration)
        .await
        .unwrap();
    install_bound_test_share(
        &state,
        "grok-403",
        AppKind::Codex,
        ProviderType::GrokOAuth,
        id,
    )
    .await;
    for (status, limited) in [
        (StatusCode::FORBIDDEN, false),
        (StatusCode::OK, false),
        (StatusCode::FORBIDDEN, true),
    ] {
        let (_, body) = r5_timing_input(ProxyRoute::CodexResponses, "grok-4.6", false);
        let response = Box::pin(forward_for_test_surface(
            state.clone(),
            ProxyRoute::CodexResponses,
            id.clone(),
            None,
            test_share_headers("grok-403"),
            body,
        ))
        .await
        .unwrap();
        assert_eq!(response.status(), status);
        collect_response_body(response).await;
        let account = state.find_account_by_id(account_id).await.unwrap();
        assert!(!account.needs_relogin);
        assert_eq!(account.rate_limited_until.is_some(), limited);
    }
    assert_eq!(count.load(Ordering::SeqCst), 4);
    upstream.abort();
}

#[tokio::test]
async fn grok_compact_http_and_websocket_reject_without_upstream_submission() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let state = forwarder_test_state("grok-compact");
    let execution = install_grok_test_execution(
        &state,
        "grokcompact",
        format!("http://{address}/v1"),
        Some(format!("ws://{address}/v1/responses")),
        "synthetic",
        None,
        &[],
    )
    .await;
    let id = &execution.stored.provider.id;
    install_bound_test_share(
        &state,
        "grok-compact",
        AppKind::Codex,
        ProviderType::GrokOAuth,
        id,
    )
    .await;
    let error = Box::pin(forward_for_test_surface(
        state.clone(),
        ProxyRoute::CodexResponsesCompact,
        id.clone(),
        None,
        test_share_headers("grok-compact"),
        Bytes::from_static(br#"{"model":"grok-4.6","input":"compact"}"#),
    ))
    .await
    .unwrap_err();
    assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(error.error_code(), "tokenswitch_protocol_incompatible");
    let app = axum::Router::new().route(
        "/v1/responses/compact",
        axum::routing::get(move |ws: WebSocketUpgrade, headers: HeaderMap| {
            let state = state.clone();
            async move {
                match forward_responses_ws_for_route(
                    state,
                    headers,
                    ws,
                    ProxyRoute::CodexResponsesCompact,
                )
                .await
                {
                    Ok(response) => response,
                    Err(error) => (error.status, error.error_code()).into_response(),
                }
            }
        }),
    );
    let ingress = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = ingress.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(ingress, app).await.unwrap() });
    let mut request = format!("ws://{addr}/v1/responses/compact")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .extend(test_share_headers("grok-compact"));
    let error = tokio_tungstenite::connect_async(request).await.unwrap_err();
    assert!(
        matches!(error, TungsteniteError::Http(r) if r.status() == StatusCode::UNPROCESSABLE_ENTITY)
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(20), listener.accept())
            .await
            .is_err()
    );
    server.abort();
}

#[tokio::test]
async fn grok_inference_etag_refresh_is_async_and_discards_an_old_token_reply() {
    use tokio::sync::Notify;
    let entered_inference = Arc::new(Notify::new());
    let release_inference = Arc::new(Notify::new());
    let entered_models = Arc::new(Notify::new());
    let release_models = Arc::new(Notify::new());
    let seen = Arc::new(StdMutex::new(Vec::<String>::new()));
    let count = Arc::new(AtomicUsize::new(0));
    let posts = count.clone();
    let pause = entered_inference.clone();
    let resume = release_inference.clone();
    let models_entered = entered_models.clone();
    let models_resume = release_models.clone();
    let observed = seen.clone();
    let app = axum::Router::new()
        .route("/v1/responses", axum::routing::post(move || {
            let first = posts.fetch_add(1, Ordering::SeqCst) == 0;
            let pause = pause.clone();
            let resume = resume.clone();
            async move {
                if first { pause.notify_one(); resume.notified().await; }
                ([("x-models-etag", "v2")], axum::Json(json!({"object":"response", "id":"resp_hint","status":"completed","output":[]})))
            }
        }))
        .route("/v1/models", axum::routing::get(move |headers: HeaderMap| {
            let pause = models_entered.clone();
            let resume = models_resume.clone();
            let observed = observed.clone();
            async move {
                observed.lock().unwrap().push(headers["authorization"].to_str().unwrap().to_string());
                pause.notify_one();
                resume.notified().await;
                ([("etag", "v2")], axum::Json(json!({"data":[{"id":"grok-hint-test","reasoning_efforts":["max"]}]})))
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = forwarder_test_state("grok-hint-wire");
    let mut execution = install_grok_test_execution(
        &state,
        "groketag",
        format!("http://{address}/v1"),
        None,
        "original",
        None,
        &[],
    )
    .await;
    let id = execution.stored.provider.id.clone();
    let mut provider = execution.stored.provider.clone();
    provider.settings_config["testGrokModelsUrl"] = json!(format!("http://{address}/v1/models"));
    state
        .mutate_providers_immediate(move |providers| {
            providers.upsert(AppKind::Codex, provider);
        })
        .await
        .unwrap();
    execution.plan = state
        .provider_runtime_plan(AppKind::Codex, &id)
        .await
        .unwrap();
    install_bound_test_share(
        &state,
        "grok-hint-wire",
        AppKind::Codex,
        ProviderType::GrokOAuth,
        &id,
    )
    .await;
    let infer = || {
        let state = state.clone();
        let id = id.clone();
        async move {
            let (_, body) = r5_timing_input(ProxyRoute::CodexResponses, "grok-4.6", false);
            let response = Box::pin(forward_for_test_surface(
                state,
                ProxyRoute::CodexResponses,
                id,
                None,
                test_share_headers("grok-hint-wire"),
                body,
            ))
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            collect_response_body(response).await;
        }
    };
    let first = tokio::spawn(infer());
    tokio::time::timeout(Duration::from_secs(5), entered_inference.notified())
        .await
        .unwrap();
    let account_id = execution.managed_account_id().unwrap().to_string();
    state
        .mutate_accounts_immediate(move |accounts| {
            let account = accounts
                .accounts
                .iter_mut()
                .find(|a| a.id == account_id)
                .unwrap();
            account.access_token = Some("rotated".into());
            account.token_refresh_generation += 1;
        })
        .await
        .unwrap();
    release_inference.notify_one();
    first.await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), entered_models.notified())
            .await
            .is_err()
    );
    tokio::time::timeout(Duration::from_secs(5), infer())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), entered_models.notified())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), infer())
        .await
        .unwrap();
    release_models.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        while fresh_grok_reasoning_capability(&state, &execution, "grok-hint-test")
            .await
            .is_none()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(*seen.lock().unwrap(), ["Bearer rotated"]);
    assert_eq!(count.load(Ordering::SeqCst), 3);
    server.abort();
}

#[tokio::test]
async fn grok_delayed_credential_cannot_refresh_or_publish_after_rotation() {
    let state = forwarder_test_state("grok-delayed-generation");
    let execution = install_grok_test_execution(
        &state,
        "delayed-generation",
        "http://127.0.0.1:9/v1".into(),
        None,
        "old",
        Some("http://127.0.0.1:9/token".into()),
        &[],
    )
    .await;
    let (provider, id, generation) = execution.managed_account_identity_target().unwrap();
    state
        .mutate_accounts(|accounts| {
            let account = accounts.accounts.iter_mut().find(|a| a.id == id).unwrap();
            account.access_token = Some("replacement".into());
        })
        .await;
    refresh_wire_credential(&state, &execution, provider, id, generation)
        .await
        .unwrap();
    maybe_mark_grok_cooldown(
        &state,
        &execution,
        StatusCode::UNAUTHORIZED,
        &HeaderMap::new(),
        &[],
    )
    .await;
    assert!(state
        .find_account_by_id(id)
        .await
        .unwrap()
        .rate_limited_until
        .is_none());
    state
        .mutate_accounts(|accounts| {
            let account = accounts.accounts.iter_mut().find(|a| a.id == id).unwrap();
            account.token_refresh_generation += 1;
            account.access_token = Some("new".into());
        })
        .await;
    refresh_wire_credential(&state, &execution, provider, id, generation)
        .await
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        "xai-entitlement-status",
        HeaderValue::from_static("blocked"),
    );
    maybe_update_grok_entitlement(&state, &execution, &headers).await;
    maybe_mark_grok_cooldown(&state, &execution, StatusCode::UNAUTHORIZED, &headers, &[]).await;
    maybe_mark_upstream_rate_limited(
        &state,
        &execution,
        StatusCode::TOO_MANY_REQUESTS,
        &headers,
        &[],
        None,
        None,
    )
    .await;
    record_grok_capability_evidence(&state, &execution, GrokAccountCapability::Search).await;
    let account = state.find_account_by_id(id).await.unwrap();
    assert_eq!(account.access_token.as_deref(), Some("new"));
    assert!(account.rate_limited_until.is_none());
    assert!(account.entitlement_status.is_none());
    assert!(
        !crate::domain::accounts::store::grok_account_capability_evidence_present(
            &account,
            GrokAccountCapability::Search
        )
    );
}

#[tokio::test]
async fn grok_native_ws_rejects_unowned_parent_and_keeps_the_socket_usable() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let upstream = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        for i in 1..=2 {
            let bytes = socket.next().await.unwrap().unwrap().into_data();
            let value: Value = serde_json::from_slice(&bytes).unwrap();
            assert!(value.get("client_metadata").is_none());
            assert!(value.get("previous_response_id").is_none());
            let req = &value["response"];
            if i == 1 {
                assert!(req.get("previous_response_id").is_none());
            } else {
                assert_eq!(req["previous_response_id"], "resp_right_1");
            }
            let terminal = json!({"type":"response.completed","response":{"id":format!("resp_right_{i}"),"status":"completed","model":"grok-4.6","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}],"usage":{"input_tokens":1,"output_tokens":1}}});
            socket
                .send(TungsteniteMessage::Text(terminal.to_string()))
                .await
                .unwrap();
        }
    });
    let state = forwarder_test_state("grok-ws-parents");
    let execution = install_grok_test_execution(
        &state,
        "grok-ws-parents",
        format!("http://{addr}/v1"),
        Some(format!("ws://{addr}/ws")),
        "synthetic",
        None,
        &[GrokAccountCapability::Websocket],
    )
    .await;
    let (bridge, server) =
        spawn_test_grok_responses_bridge(state, execution, "grok-parents", Some(1)).await;
    let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{bridge}/bridge"))
        .await
        .unwrap();
    for (previous, expected) in [
        (None, "response.completed"),
        (Some("resp_unknown"), "error"),
        (Some("resp_right_1"), "response.completed"),
    ] {
        let mut turn = json!({"type":"response.create","client_metadata":{"hidden":true},"previous_response_id":"outer","response":{"input":"hello","model":"grok-4.6"}});
        if let Some(parent) = previous {
            turn["response"]["previous_response_id"] = json!(parent);
        }
        client
            .send(TungsteniteMessage::Text(turn.to_string()))
            .await
            .unwrap();
        let bytes = tokio::time::timeout(Duration::from_secs(4), client.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_data();
        let event: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(event["type"], expected, "{event}");
    }
    upstream.await.unwrap();
    server.abort();
}

#[tokio::test]
async fn grok_inline_images_submit_one_media_request_and_project_json_or_sse() {
    let image = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=";
    let upstream = spawn_test_grok_image_upstream(
        "application/json",
        vec![(
            Duration::ZERO,
            Bytes::from(json!({"data":[{"b64_json":image}]}).to_string()),
        )],
    )
    .await;
    let state = forwarder_test_state("grok-inline-images");
    let mut execution =
        grok_image_test_execution(&state, "grok-inline-images", upstream.address).await;
    Arc::make_mut(&mut execution.plan)
        .driver_options
        .insert("testGrokInlineImages".into(), json!(true));
    for chat in [false, true] {
        for stream in [false, true] {
            let mut body = json!({"model":"grok-4.6","tools":[{"type":"image_generation"}],"tool_choice":{"type":"image_generation"},"stream":stream});
            let route = if chat {
                body["messages"] = json!([{"role":"user","content":"draw"}]);
                ProxyRoute::CodexChatCompletions
            } else {
                body["input"] = json!("draw");
                ProxyRoute::CodexResponses
            };
            let response = Box::pin(forward_provider_test(
                state.clone(),
                route,
                execution.clone(),
                None,
                HeaderMap::new(),
                Bytes::from(body.to_string()),
            ))
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers()[CONTENT_TYPE]
                    .to_str()
                    .unwrap()
                    .starts_with("text/event-stream"),
                stream
            );
            let wire = String::from_utf8(collect_response_body(response).await.to_vec()).unwrap();
            assert!(wire.contains(image), "{wire}");
            if chat {
                assert!(wire.contains("data:image/png;base64,"));
                assert_eq!(wire.contains("data: [DONE]"), stream);
            } else {
                assert!(wire.contains("image_generation_call"));
                assert_eq!(wire.contains("event: response.completed"), stream);
            }
            if !stream {
                assert!(serde_json::from_str::<Value>(&wire).is_ok());
            }
        }
    }
    assert_eq!(upstream.accept_encodings.lock().unwrap().len(), 4);
    upstream.server.abort();
}

#[tokio::test]
async fn grok_proxy_compaction_storage_and_context_error_roundtrip() {
    let calls = Arc::new(StdMutex::new(Vec::<Value>::new()));
    let seen = calls.clone();
    let app=axum::Router::new().route("/v1/responses",axum::routing::post(move |axum::Json(body):axum::Json<Value>|{
        let calls=seen.clone();
        async move {
            calls.lock().unwrap().push(body.clone());
            if body["input"]=="too long" {
                return (StatusCode::BAD_REQUEST,[("x-grok-context-window","invalid")],axum::Json(json!({"error":"[input_too_large] (8201 tokens > 8192 tokens)"}))).into_response();
            }
            axum::Json(json!({"object":"response","id":"resp_real","status":"completed","model":"grok-4.6","usage":{"input_tokens":23,"output_tokens":9,"total_tokens":32},"output":[{"role":"assistant","type":"message","content":[{"type":"output_text","text":"summary result"}]}]})).into_response()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    let upstream = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = forwarder_test_state("grok-local-resources");
    let execution =
        install_grok_test_execution(&state, "local-resources", url, None, "synthetic", None, &[])
            .await;
    let id = execution.stored.provider.id.clone();
    install_bound_test_share(
        &state,
        "grok-resources",
        AppKind::Codex,
        ProviderType::GrokOAuth,
        &id,
    )
    .await;
    let headers = test_share_headers("grok-resources");
    let send = |route, body: Value| {
        Box::pin(forward_for_test_surface(
            state.clone(),
            route,
            id.clone(),
            None,
            headers.clone(),
            Bytes::from(body.to_string()),
        ))
    };
    for store in [true, false] {
        assert!(send(ProxyRoute::CodexResponses,json!({"model":"grok-4.6","input":"continue","previous_response_id":"unknown","store":store})).await.is_err());
    }
    for input in [
        json!([{"type":"compaction_trigger"},{"role":"user","content":"after"}]),
        json!([{"type":"compaction_trigger","data":1}]),
        json!([{"type":"compaction_trigger"},{"type":"compaction_trigger"}]),
    ] {
        assert!(send(
            ProxyRoute::CodexResponses,
            json!({"model":"grok-4.6","input":input})
        )
        .await
        .is_err());
    }
    assert!(calls.lock().unwrap().is_empty());
    let compact = send(
        ProxyRoute::CodexResponsesCompact,
        json!({"model":"grok-4.6","input":[{"role":"user","content":"remember me"}]}),
    )
    .await
    .unwrap();
    assert_eq!(compact.status(), StatusCode::OK);
    let compact: Value = serde_json::from_slice(&collect_response_body(compact).await).unwrap();
    assert_eq!(compact["object"], "response.compaction");
    assert_eq!(compact["usage"]["input_tokens"], 23);
    assert!(compact["output"][0]["encrypted_content"]
        .as_str()
        .unwrap()
        .starts_with("tsgc.v1."));
    assert!(!compact.to_string().contains("summary result"));
    let stored = send(
        ProxyRoute::CodexResponses,
        json!({"model":"grok-4.6","input":compact["output"],"store":true}),
    )
    .await
    .unwrap();
    let document: Value = serde_json::from_slice(&collect_response_body(stored).await).unwrap();
    let local = document["id"].as_str().unwrap().to_owned();
    assert!(local.starts_with("resp_tsgr_"));
    let get = |headers, delete| {
        Box::pin(grok_resources::lookup(
            state.clone(),
            headers,
            local.clone(),
            if delete { Method::DELETE } else { Method::GET },
            None,
        ))
    };
    let copy = get(headers.clone(), false).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&collect_response_body(copy).await).unwrap(),
        document
    );
    let mut foreign = headers.clone();
    foreign.insert(
        "x-tokenswitch-user-email",
        HeaderValue::from_static("other@example.com"),
    );
    assert!(get(foreign, true).await.is_err());
    let next = json!({"model":"grok-4.6","input":"continue","previous_response_id":local});
    let mut turn = request_context_from_headers(&headers);
    turn.session_id = grok_resources::session(&headers);
    for binary in [false, true] {
        let expanded = grok_resources::expand_ws(&state, &execution, &turn, &next, None, binary)
            .await
            .unwrap();
        let body = axum_responses_websocket_http_body(&expanded, ResponsesWebsocketMode::Grok)
            .unwrap()
            .unwrap();
        assert!(body.get("previous_response_id").is_none());
        assert_eq!(body["input"].as_array().unwrap().len(), 3);
        assert!(!body.to_string().contains("tsgc.v1."));
        assert!(!body.to_string().contains("resp_tsgr_"));
    }
    turn.session_id = Some("different-session".into());
    assert!(
        grok_resources::expand_ws(&state, &execution, &turn, &next, None, false)
            .await
            .is_err()
    );
    let response = send(ProxyRoute::CodexResponses, next.clone())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    collect_response_body(response).await;
    get(headers.clone(), true).await.unwrap();
    assert!(get(headers.clone(), false).await.is_err());
    assert!(send(ProxyRoute::CodexResponses, next).await.is_err());
    let context = send(
        ProxyRoute::CodexResponses,
        json!({"model":"grok-4.6","input":"too long"}),
    )
    .await
    .unwrap();
    assert_eq!(context.status(), StatusCode::BAD_REQUEST);
    assert_eq!(context.headers()["x-grok-context-window"], "8192");
    let context: Value = serde_json::from_slice(&collect_response_body(context).await).unwrap();
    assert_eq!(context["error"]["code"], "context_length_exceeded");
    let triggered=send(ProxyRoute::CodexResponses,json!({
        "model":"grok-4.6","stream":true,"tools":[{"type":"web_search"}],
        "input":[{"type":"reasoning","encrypted_content":"secret-proof"},
            {"role":"user","content":[{"type":"input_text","text":"keep this"},{"type":"input_image","image_url":"private-image"}]},
            {"type":"compaction_trigger"}]
    })).await.unwrap();
    assert_eq!(triggered.headers()[CONTENT_TYPE], "text/event-stream");
    let stream = String::from_utf8(collect_response_body(triggered).await.to_vec()).unwrap();
    assert_eq!(stream.matches("event: response.completed").count(), 1);
    assert!(stream.contains("tsgc.v1.") && !stream.contains("summary result"));
    let history = calls.lock().unwrap();
    assert_eq!(history.len(), 5);
    assert_eq!(
        history[1]["prompt_cache_key"],
        history[2]["prompt_cache_key"]
    );
    assert_eq!(history[4]["stream"], false);
    assert!(history[4]["tools"].as_array().is_none_or(Vec::is_empty));
    assert!(history[4].to_string().contains("keep this"));
    for secret in ["secret-proof", "private-image", "compaction_trigger"] {
        assert!(!history[4].to_string().contains(secret));
    }
    assert_eq!(history[0]["store"], false);
    assert_eq!(history[1]["store"], false);
    assert!(history[1]["input"].to_string().contains("summary result"));
    assert!(history[2].get("previous_response_id").is_none());
    assert_eq!(history[2]["input"].as_array().unwrap().len(), 3);
    upstream.abort();
}
