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
