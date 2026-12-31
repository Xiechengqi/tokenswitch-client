// Included with the signed Share request fixtures.
#[tokio::test]
async fn gemini_native_signed_catalog_paginates_and_projects_model_actions() {
    use std::sync::{Arc, Mutex};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let posts = Arc::new(Mutex::new(Vec::new()));
    let observed = posts.clone();
    let upstream = Router::new().route("/v1beta/models", get(|Query(params):Query<std::collections::HashMap<String,String>>| async move {
        match params.get("pageToken").map(String::as_str) {
            None => Json(json!({"models":[
                {"name":"models/embed-only","supportedGenerationMethods":["embedContent","bidiGenerateContent"]},
                {"name":"models/text","supportedGenerationMethods":["generateContent"],"inputTokenLimit":8192,"outputTokenLimit":2048},
                {"name":"models/deny-first","disabled":true},{"name":"models/deny-last"},
                {"name":"models/same-page"},{"name":"same-page","enabled":false}
            ],"nextPageToken":"next +/"})),
            Some("next +/") => Json(json!({"models":[
                {"name":"models/text","supportedGenerationMethods":["generateContent"],"inputTokenLimit":2048,"outputTokenLimit":8192},
                {"name":"models/count","supportedGenerationMethods":["countTokens"]},{"name":"models/unknown"},
                {"name":"models/embed-only","supportedGenerationMethods":["bidiGenerateContent","embedContent"]},
                {"name":"deny-first"},{"name":"models/deny-last","disabled":true}
            ]})),
            _ => panic!("unexpected page token"),
        }
    })).fallback(post(move |uri:axum::http::Uri| {
        let observed=observed.clone(); async move {
            observed.lock().unwrap().push(uri.path().to_owned());
            Json(json!({"embedding":{"values":[0.25]}}))
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    for profile in ["gemini.custom_http", "gemini.google_api_key"] {
        let state = catalog_test_state(profile);
        crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
        configure_test_router(&state).await;
        let stored = state.upsert_provider_draft_command(crate::domain::providers::credentials::ProviderWriteDraft{
            app:AppKind::Gemini, provider:Provider { id:"bound-gemini".into(),name:"Local Gemini".into(),
                settings_config:json!({"env":{"GOOGLE_GEMINI_BASE_URL":origin},"modelMapping":{"mode":"passthrough"},"models":["configured-only"]}),
                meta:None,category:None,extra:Default::default() },
            profile_id:Some(ProfileId::parse(profile).unwrap()),
            custom_binding:(profile=="gemini.custom_http").then(|| serde_json::from_value(json!({"upstreamProtocol":"gemini_native","authScheme":"api_key"})).unwrap()),
            expected_revision:None,client_request_id:None,
            credential_patches:std::collections::BTreeMap::from([("/settingsConfig/apiKey".into(),CredentialPatch::Replace{value:"catalog-fixture-key".into()})])
        }).await.unwrap().unwrap();
        let mut providers = state.providers_snapshot().await;
        let mut plan = providers
            .runtime_plan(AppKind::Gemini, "bound-gemini")
            .unwrap()
            .as_ref()
            .clone();
        assert_eq!(plan.driver_id.as_str(), "http.gemini_native");
        if profile == "gemini.google_api_key" {
            plan.endpoint = origin.clone();
            Arc::make_mut(&mut providers.runtime_index).insert_plan_for_test(plan);
            state.replace_provider_store_for_test(providers).await;
        } else {
            assert_eq!(plan.endpoint.trim_end_matches('/'), origin);
        }
        configure_test_share_binding(
            &state,
            "gemini-catalog",
            AppKind::Gemini,
            stored.provider.id.clone(),
            stored.provider_type,
        )
        .await;
        let list =
            signed_catalog_get(&state, "gemini-catalog", "/v1beta/models", StatusCode::OK).await;
        let rows = list["models"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        for (id, methods) in [
            ("embed-only", json!(["embedContent"])),
            ("text", json!(["generateContent"])),
            ("count", json!(["countTokens"])),
            ("unknown", json!([])),
        ] {
            let name = format!("models/{id}");
            let row = rows.iter().find(|v| v["name"] == name).unwrap();
            assert_eq!(row["supportedGenerationMethods"], methods);
            if id == "text" {
                assert_eq!(row["inputTokenLimit"], 2048);
                assert_eq!(row["outputTokenLimit"], 2048);
            }
            assert_eq!(
                *row,
                signed_catalog_get(
                    &state,
                    "gemini-catalog",
                    &format!("/v1beta/{name}"),
                    StatusCode::OK
                )
                .await
            );
        }
        for id in ["configured-only", "deny-first", "deny-last", "same-page"] {
            signed_catalog_get(
                &state,
                "gemini-catalog",
                &format!("/v1beta/models/{id}"),
                StatusCode::NOT_FOUND,
            )
            .await;
        }
        let requested = rows
            .iter()
            .find(|r| r["name"] == "models/embed-only")
            .unwrap();
        let path = format!(
            "/v1beta/{}:{}",
            requested["name"].as_str().unwrap(),
            requested["supportedGenerationMethods"][0].as_str().unwrap()
        );
        let req = Request::builder()
            .method(Method::POST)
            .uri(&path)
            .header("content-type", "application/json")
            .body(Body::from(r#"{"content":{"parts":[{"text":"hello"}]}}"#))
            .unwrap();
        let signed =
            router_ingress_request(req, "embed-model-action", Some("gemini-catalog")).await;
        let response = request_json(&state, signed, StatusCode::OK).await;
        assert_eq!(response["embedding"]["values"], json!([0.25]));
    }
    assert_eq!(
        *posts.lock().unwrap(),
        vec!["/v1beta/models/embed-only:embedContent"; 2]
    );
    server.abort();
}

#[tokio::test]
async fn signed_fixed_gemini_model_controls_all_native_actions_and_ledger() {
    use crate::domain::providers::credentials::ProviderWriteDraft;
    use std::sync::{Arc, Mutex};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let posts = Arc::new(Mutex::new(Vec::new()));
    let observed = posts.clone();
    let upstream = Router::new()
        .route("/v1beta/models",get(||async {Json(json!({"models":[{"name":"models/blue+1"},{"name":"models/green"}]}))}))
        .fallback(post(move |uri: axum::http::Uri, Json(body): Json<Value>| {
            let observed = observed.clone();
            async move {
                let action = uri.path().rsplit_once(':').unwrap().1;
                observed.lock().unwrap().push((uri.to_string(),body));
                let result = json!({"candidates":[{"index":0,"content":{"role":"model","parts":[{"text":"ok"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":2,"candidatesTokenCount":1,"totalTokenCount":3}});
                match action {
                    "streamGenerateContent" => ([("content-type","text/event-stream")], format!("data: {result}\n\n")).into_response(),
                    "countTokens" => Json(json!({"totalTokens":2})).into_response(),
                    "embedContent" => Json(json!({"embedding":{"values":[0.1]}})).into_response(),
                    "batchEmbedContents" => Json(json!({"embeddings":[{"values":[0.1]}]})).into_response(),
                    _ => Json(result).into_response(),
                }
            }
        }));
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let state = catalog_test_state("fixed-native");
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    configure_test_router(&state).await;
    let stored = state.upsert_provider_draft_command(ProviderWriteDraft {
        app:AppKind::Gemini, provider:Provider { id:"fixed-native".into(),name:"native".into(),
            settings_config:json!({"env":{"GOOGLE_GEMINI_BASE_URL":origin},"modelMapping":{"mode":"single","upstreamModel":"models/blue+1"}}),
            meta:None,category:None,extra:Default::default() },
        profile_id:Some(ProfileId::parse("gemini.custom_http").unwrap()),
        custom_binding:Some(serde_json::from_value(json!({"upstreamProtocol":"gemini_native","authScheme":"api_key"})).unwrap()),
        expected_revision:None,client_request_id:None,credential_patches:std::collections::BTreeMap::from([
            ("/settingsConfig/apiKey".into(),CredentialPatch::Replace{value:"fixture".into()})])
    }).await.unwrap().unwrap();
    configure_test_share_binding(
        &state,
        "native-share",
        AppKind::Gemini,
        stored.provider.id,
        stored.provider_type,
    )
    .await;
    let list = signed_catalog_get(&state, "native-share", "/v1beta/models", StatusCode::OK).await;
    assert_eq!(list["models"].as_array().unwrap().len(), 1);
    assert_eq!(list["models"][0]["name"], "models/blue+1");
    let content = json!({"parts":[{"text":"hi"}]});
    for (n, (action, body)) in [
        ("generateContent", json!({"contents":[content]})),
        ("streamGenerateContent", json!({"contents":[content]})),
        (
            "countTokens",
            json!({"generateContentRequest":{"model":"models/green","contents":[content]}}),
        ),
        (
            "embedContent",
            json!({"model":"models/green","content":content}),
        ),
        (
            "batchEmbedContents",
            json!({"requests":[{"model":"models/green","content":content},{"content":content}]}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!(
                "/v1/models/green:{action}?alt=sse&key=downstream-only"
            ))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let request_id = unique_test_ingress_request_id("fixed-gemini");
        let req = router_ingress_request_with_version_at(
            req,
            &request_id,
            Some("native-share"),
            crate::clients::router::ingress::SIGNATURE_VERSION_V2,
            chrono::Utc::now().timestamp_millis(),
        )
        .await;
        let response = app_router(state.clone()).oneshot(req).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        let (url, sent) = {
            let calls = posts.lock().unwrap();
            assert_eq!(calls.len(), n + 1);
            calls.last().unwrap().clone()
        };
        let query = if action == "streamGenerateContent" {
            "?alt=sse"
        } else {
            ""
        };
        assert_eq!(url, format!("/v1beta/models/blue%2B1:{action}{query}"));
        match action {
            "embedContent" => assert_eq!(sent["model"], "models/blue+1"),
            "batchEmbedContents" => assert!(sent["requests"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["model"] == "models/blue+1")),
            "countTokens" => assert_eq!(sent["generateContentRequest"]["model"], "models/blue+1"),
            _ => {
                assert!(sent.get("model").is_none());
                assert!(sent.get("stream").is_none());
            }
        }
        if action == "countTokens" {
            let log = state
                .query_usage(move |usage| usage.find_request(&request_id))
                .await
                .unwrap();
            assert!(
                log.is_none(),
                "token counting should not create an inference record"
            );
            continue;
        }
        let log = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let id = request_id.clone();
                if let Some(log) = state
                    .query_usage(move |usage| usage.find_request(&id))
                    .await
                    .unwrap()
                {
                    break log;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the completed Gemini request should publish its own usage record");
        if matches!(action, "embedContent" | "batchEmbedContents") {
            assert_eq!(
                log.outcome,
                crate::domain::usage::store::UsageOutcome::Success,
                "{action}"
            );
            assert_eq!(log.failure_kind, None);
        }
        assert_eq!(log.share_id.as_deref(), Some("native-share"));
        assert_eq!(log.requested_model.as_deref(), Some("green"));
        assert_eq!(log.actual_model.as_deref(), Some("blue+1"));
    }
    server.abort();
}

#[tokio::test]
async fn signed_gemini_transport_failures_keep_supplier_credentials_private() {
    use crate::domain::providers::credentials::ProviderWriteDraft;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use tracing_subscriber::fmt::MakeWriter;

    struct Events(Arc<Mutex<Vec<u8>>>);
    impl<'a> MakeWriter<'a> for Events {
        type Writer = <Mutex<Vec<u8>> as MakeWriter<'a>>::Writer;

        fn make_writer(&'a self) -> Self::Writer {
            self.0.as_ref().make_writer()
        }
    }

    const KEY: &str = "FAKE-SUPPLIER-KEY-R7";
    for scheme in ["query", "api_key"] {
        for failure in ["refused", "disconnect", "body", "before_event", "mid_event"] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let streaming = failure.ends_with("event");
            let state = catalog_test_state("transport-privacy");
            crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
            configure_test_router(&state).await;
            let stored = state.upsert_provider_draft_command(ProviderWriteDraft {
                app: AppKind::Gemini,
                provider: Provider {
                    id:"transport-test".into(), name:"Fixture".into(),
                    settings_config:json!({"env":{"GOOGLE_GEMINI_BASE_URL":format!("http://{addr}/private-origin")},
                        "modelMapping":{"mode":"single","upstreamModel":"relay-model"}}),
                    meta:None, category:None, extra:Default::default()
                },
                profile_id:Some(ProfileId::parse("gemini.custom_http").unwrap()),
                custom_binding:Some(serde_json::from_value(json!({
                    "upstreamProtocol":"gemini_native","authScheme":scheme
                })).unwrap()),
                expected_revision:None, client_request_id:None,
                credential_patches:std::collections::BTreeMap::from([
                    ("/settingsConfig/apiKey".into(),CredentialPatch::Replace{value:KEY.into()})])
            }).await.unwrap().unwrap();
            configure_test_share_binding(
                &state,
                "transport-share",
                AppKind::Gemini,
                stored.provider.id,
                stored.provider_type,
            )
            .await;

            let peer = if failure == "refused" {
                drop(listener);
                None
            } else {
                Some(tokio::spawn(async move {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut data = Vec::new();
                    loop {
                        assert_ne!(socket.read_buf(&mut data).await.unwrap(), 0);
                        let text = String::from_utf8_lossy(&data);
                        if let Some((headers, body)) = text.split_once("\r\n\r\n") {
                            let headers = headers.to_ascii_lowercase();
                            let length = headers
                                .lines()
                                .find_map(|line| line.strip_prefix("content-length: "))
                                .unwrap()
                                .parse::<usize>()
                                .unwrap();
                            if body.len() < length {
                                continue;
                            }
                            let key = KEY.to_ascii_lowercase();
                            assert_eq!(
                                headers
                                    .lines()
                                    .next()
                                    .unwrap()
                                    .contains(&format!("key={key}")),
                                scheme == "query"
                            );
                            assert_eq!(
                                headers.contains(&format!("x-goog-api-key: {key}")),
                                scheme == "api_key"
                            );
                            break;
                        }
                    }
                    if failure == "disconnect" {
                        return;
                    }
                    let mime = if streaming {
                        "text/event-stream"
                    } else {
                        "application/json"
                    };
                    let body = match failure {
                        "body" => "{",
                        "mid_event" => "data: {\"candidates\":[{\"index\":0,\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"partial\"}]}}]}\n\n",
                        _ => "",
                    };
                    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: 4096\r\n\r\n{body}").as_bytes()).await.unwrap();
                    socket.shutdown().await.unwrap();
                }))
            };
            let action = if streaming {
                "streamGenerateContent?alt=sse"
            } else {
                "generateContent"
            };
            let req = Request::builder()
                .method(Method::POST)
                .uri(format!("/v1beta/models/input:{action}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"contents":[{"parts":[{"text":"hi"}]}]}).to_string(),
                ))
                .unwrap();
            let request_id = unique_test_ingress_request_id("transport-privacy");
            let req = router_ingress_request_with_version_at(
                req,
                &request_id,
                Some("transport-share"),
                crate::clients::router::ingress::SIGNATURE_VERSION_V2,
                chrono::Utc::now().timestamp_millis(),
            )
            .await;
            let events = Arc::new(Mutex::new(Vec::<u8>::new()));
            let subscriber = tracing_subscriber::fmt()
                .with_writer(Events(events.clone()))
                .with_ansi(false)
                .with_max_level(tracing::Level::INFO)
                .finish();
            let _capture = tracing::subscriber::set_default(subscriber);
            let response = app_router(state.clone()).oneshot(req).await.unwrap();
            let check = |value: &str| {
                for forbidden in [
                    KEY,
                    "127.0.0.1",
                    &format!(":{}", addr.port()),
                    "private-origin",
                    "/v1beta/models/relay-model",
                    "?key=",
                    " for url (",
                ] {
                    assert!(
                        !value.contains(forbidden),
                        "{scheme}/{failure}: leaked {forbidden}"
                    );
                }
            };
            for value in response.headers().values() {
                check(value.to_str().unwrap());
            }
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 8192)
                .await
                .unwrap();
            let body = std::str::from_utf8(&bytes).unwrap();
            check(body);
            if failure == "mid_event" {
                assert_eq!(status, StatusCode::OK);
                assert!(body.contains("partial") && body.contains("upstream stream error"));
            } else {
                assert_eq!(status, StatusCode::BAD_GATEWAY, "{scheme}/{failure}");
                if matches!(failure, "refused" | "disconnect") {
                    assert_eq!(
                        serde_json::from_str::<Value>(body).unwrap()["error"]["message"],
                        "proxy upstream request failed: error sending request"
                    );
                }
            }
            if let Some(peer) = peer {
                peer.await.unwrap();
            }
            let log = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                loop {
                    let id = request_id.clone();
                    if let Some(log) = state
                        .query_usage(move |usage| usage.find_request(&id))
                        .await
                        .unwrap()
                    {
                        if log.completed_at_ms > 0 {
                            break log;
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            check(log.error_message.as_deref().unwrap_or_default());
            check(&serde_json::to_string(&log).unwrap());
            let entry = crate::state::share_request_log_entry(&state, &log)
                .await
                .unwrap();
            check(&serde_json::to_string(&entry).unwrap());
            let captured = events.lock().unwrap();
            let events = String::from_utf8_lossy(&captured);
            assert!(events.contains(&request_id));
            check(&events);
        }
    }
}
