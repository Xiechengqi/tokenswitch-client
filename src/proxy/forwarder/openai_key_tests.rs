// Local-only public API fixtures. No real credentials or live endpoints.
async fn codex_key_fixture(endpoint: String) -> (ServerState, ProviderExecution) {
    use crate::domain::providers::credentials::{CredentialPatch, ProviderWriteDraft};
    use crate::domain::providers::registry::ProfileId;
    let state = forwarder_test_state("openai-key");
    let settings_config =
        json!({"models":["gpt-5.4","gpt-image-2"],"modelMapping":{"mode":"passthrough"}});
    let patch = CredentialPatch::Replace {
        value: "fixture-only-key".into(),
    };
    let draft = ProviderWriteDraft {
        app: AppKind::Codex,
        provider: Provider {
            id: "key-test-provider".into(),
            name: "Key fixture".into(),
            settings_config,
            category: None,
            meta: None,
            extra: Default::default(),
        },
        profile_id: Some(ProfileId::parse("codex.openai_api_key").unwrap()),
        custom_binding: None,
        expected_revision: None,
        client_request_id: None,
        credential_patches: BTreeMap::from([("/settingsConfig/apiKey".into(), patch)]),
    };
    let stored = state
        .upsert_provider_draft_command(draft)
        .await
        .unwrap()
        .unwrap();
    install_bound_test_share(
        &state,
        "key-share",
        AppKind::Codex,
        ProviderType::Codex,
        &stored.provider.id,
    )
    .await;
    assert!(endpoint.starts_with("http://127.0.0.1:"));
    let mut providers = state.providers_snapshot().await;
    let mut plan = providers
        .runtime_plan(AppKind::Codex, &stored.provider.id)
        .unwrap()
        .as_ref()
        .clone();
    plan.endpoint = endpoint;
    Arc::make_mut(&mut providers.runtime_index).insert_plan_for_test(plan);
    let execution = ProviderExecution::from_store(&providers, stored).unwrap();
    assert!(openai_key::enabled(&execution));
    state.replace_provider_store_for_test(providers).await;
    (state, execution)
}

#[tokio::test]
async fn openai_wire_obeys_configured_model_restrictions() {
    let (_, execution) = codex_key_fixture("http://127.0.0.1:1".into()).await;
    let mut stored = execution.stored.clone();
    stored.provider.settings_config["models"] = json!([{"upstreamModel":"gpt-6.3-astra","capabilities":{"maxOutputTokens":128,"inputModalities":["text"]}}]);
    let mut request = json!({"model":"gpt-6.3-astra","max_output_tokens":129});
    for ws in [false, true] {
        assert!(openai_key::validate_target(&request, ws, &stored).is_err());
    }
    request["max_output_tokens"] = json!(128);
    assert!(openai_key::validate_target(&request, false, &stored).is_ok());
    request["input"] = json!([{"role":"user","content":[{"type":"input_audio","audio_url":"data:audio/wav;base64,AQI="}]}]);
    assert!(openai_key::validate_target(&request, true, &stored).is_err());
}

#[tokio::test]
async fn codex_key_images_use_public_routes_and_server_credentials() {
    for (model, edit) in [
        ("gpt-image-2", false),
        ("gpt-image-2", true),
        ("gpt-image-2.6-flare", false),
        ("gpt-image-2.6-sunburst", true),
        ("", false),
        ("", true),
    ] {
        let payload=json!({"data":[{"b64_json":CODEX_IMAGES_POLICY_PNG}],"usage":{"input_tokens":3,"output_tokens":5,"total_tokens":8}}).to_string();
        let upstream = codex_images_policy_upstream(StatusCode::OK, payload).await;
        let (state, execution) = codex_key_fixture(upstream.endpoint.clone()).await;
        let mut input = json!({"prompt":"a circle","image":format!("data:image/png;base64,{CODEX_IMAGES_POLICY_PNG}")});
        if !model.is_empty() {
            input["model"] = json!(model);
        }
        let prepared = if edit {
            codex_images_edit_request_from_value(input).unwrap()
        } else {
            codex_images_generation_request(input.to_string().as_bytes()).unwrap()
        };
        let response = forward_codex_images_request(
            state,
            execution,
            HeaderMap::new(),
            prepared,
            UsageLogContext::default(),
            None,
            None,
        )
        .await
        .unwrap();
        let value: Value = serde_json::from_slice(&collect_response_body(response).await).unwrap();
        assert_eq!(value["data"][0]["b64_json"], CODEX_IMAGES_POLICY_PNG);
        let sent = upstream.captures.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0].path,
            if edit {
                "/v1/images/edits"
            } else {
                "/v1/images/generations"
            }
        );
        assert_eq!(sent[0].headers["authorization"], "Bearer fixture-only-key");
        assert!(!sent[0].headers.contains_key("chatgpt-account-id"));
        assert_eq!(
            sent[0].body["model"],
            if model.is_empty() {
                "gpt-image-2.6-flare"
            } else {
                model
            }
        );
        assert!(sent[0].body.get("response_format").is_none());
        assert_eq!(sent[0].body["images"].is_array(), edit);
        upstream.task.abort();
    }
}

#[tokio::test]
async fn codex_key_chat_cache_scopes_explicit_sessions_and_preserves_explicit_keys() {
    let upstream = codex_images_policy_upstream(
        StatusCode::OK,
        codex_r6_completed("r")["response"].to_string(),
    )
    .await;
    let (state, execution) = codex_key_fixture(upstream.endpoint.clone()).await;
    for key in [None, None, Some("caller")] {
        let mut request = json!({"model":"gpt-5.4","messages":[{"role":"user","content":"hello"}]});
        if let Some(key) = key {
            request["prompt_cache_key"] = json!(key);
        }
        let mut headers = test_share_headers("key-share");
        headers.insert("session-id", "session-alpha".parse().unwrap());
        let response = forward_with_attempt(
            state.clone(),
            ProxyRoute::CodexChatCompletions,
            None,
            headers,
            Bytes::from(request.to_string()),
            ForwardAttemptContext {
                execution: Some(execution.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let _ = collect_response_body(response).await;
    }
    let calls = upstream.captures.lock().unwrap();
    assert_eq!(calls.len(), 3);
    let generated = calls[0].body["prompt_cache_key"].as_str().unwrap();
    assert_eq!(generated.len(), 64);
    assert!(!generated.contains("session-alpha"));
    assert_eq!(calls[1].body["prompt_cache_key"], generated);
    assert_eq!(calls[2].body["prompt_cache_key"], "caller");
    upstream.task.abort();
}

fn codex_key_headers(cli: bool) -> HeaderMap {
    let mut headers = test_share_headers("key-share");
    let ua = if cli {
        "codex_cli_rs/0.177.3 (Linux 6.1; x86_64) xterm"
    } else {
        "OpenAI/Python 2.1.0"
    };
    headers.insert("user-agent", ua.parse().unwrap());
    headers
}

#[tokio::test]
async fn codex_key_effort_repair_on_http_and_chat_is_scoped_and_logged() {
    let upstream = codex_images_policy_upstream(
        StatusCode::OK,
        codex_r6_completed("r")["response"].to_string(),
    )
    .await;
    let (state, execution) = codex_key_fixture(upstream.endpoint.clone()).await;
    let cases = [
        ("gpt-6.3-astra", true, "none", Some("low")),
        ("gpt-6.2-sol", true, "none", Some("low")),
        ("gpt-6.2-sol", false, "medium", Some("medium")),
        ("gpt-5.5-pro-2026-04-23", true, "none", Some("medium")),
        ("gpt-6.1-sol", true, "high", Some("high")),
        ("gpt-5.6-luna", true, "none", Some("none")),
        ("gpt-4.1", true, "none", None),
        ("gpt-6.3-astra-healthcare", true, "none", Some("none")),
    ];
    let mut count = 0;
    for route in [
        ProxyRoute::CodexResponses,
        ProxyRoute::CodexResponsesCompact,
        ProxyRoute::CodexChatCompletions,
    ] {
        for (model, cli, requested, expected) in cases {
            let body = if route == ProxyRoute::CodexChatCompletions {
                json!({"model":model, "messages":[{"role":"user","content":"hello"}], "reasoning_effort":requested})
            } else {
                json!({"model":model, "input":"hello", "reasoning":{"effort":requested}})
            };
            let response = forward_with_attempt(
                state.clone(),
                route,
                None,
                codex_key_headers(cli),
                Bytes::from(body.to_string()),
                ForwardAttemptContext {
                    execution: Some(execution.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let _ = collect_response_body(response).await;
            count += 1;
            let logs = state.usage_snapshot().await.logs;
            let log = logs.last().unwrap();
            assert_eq!(
                log.requested_reasoning_effort.as_deref(),
                Some(requested),
                "{model}"
            );
            assert_eq!(
                log.effective_reasoning_effort.as_deref(),
                expected,
                "{model}"
            );
            let sent = upstream.captures.lock().unwrap();
            assert_eq!(sent.len(), count);
            let wire = &sent.last().unwrap().body;
            assert_eq!(wire["model"], model);
            assert_eq!(wire["reasoning"]["effort"].as_str(), expected, "{model}");
            assert!(wire.get("reasoning_effort").is_none());
            if expected.is_none() {
                assert!(wire.get("reasoning").is_none());
            }
        }
    }
    upstream.task.abort();
}

#[tokio::test]
async fn codex_key_websocket_and_handshake_fallback_keep_the_native_contract() {
    for (fallback, cli, negotiated) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (true, true, false),
        (true, false, true),
    ] {
        let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (state, _) =
            codex_key_fixture(format!("http://{}", upstream.local_addr().unwrap())).await;
        let seen = Arc::new(StdMutex::new(Vec::new()));
        let ws_seen = seen.clone();
        let http_seen = seen.clone();
        let router = axum::Router::new().route(
            "/v1/responses",
            axum::routing::get(move |headers: HeaderMap, ws: WebSocketUpgrade| async move {
                assert_eq!(headers["authorization"], "Bearer fixture-only-key");
                assert!(!headers.contains_key("chatgpt-account-id"));
                if fallback && !negotiated {
                    return StatusCode::UPGRADE_REQUIRED.into_response();
                }
                let mut handshake = ws.on_upgrade(move |mut socket| async move {
                    for id in ["r", "r2"] {
                        let Some(Ok(AxumWsMessage::Text(text))) = socket.next().await else {
                            return;
                        };
                        let body: Value = serde_json::from_str(&text).unwrap();
                        ws_seen.lock().unwrap().push(body);
                        socket
                            .send(AxumWsMessage::Text(codex_r6_completed(id).to_string()))
                            .await
                            .unwrap();
                    }
                });
                if negotiated {
                    handshake.headers_mut().insert(
                        "x-codex-websocket-max-message-bytes",
                        HeaderValue::from_static("32"),
                    );
                }
                handshake
            })
            .post(move |headers: HeaderMap, body: Bytes| async move {
                assert_eq!(headers["authorization"], "Bearer fixture-only-key");
                assert!(!headers.contains_key("openai-beta"));
                http_seen
                    .lock()
                    .unwrap()
                    .push(serde_json::from_slice::<Value>(&body).unwrap());
                Response::builder()
                    .header(CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(format!("data: {}\n\n", codex_r6_completed("r"))))
                    .unwrap()
            }),
        );
        let up = tokio::spawn(async move { axum::serve(upstream, router).await.unwrap() });
        let local = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/responses", local.local_addr().unwrap());
        let state_copy = state.clone();
        let proxy = axum::Router::new().route(
            "/responses",
            axum::routing::get(move |ws: WebSocketUpgrade| async move {
                forward_codex_responses_ws(state_copy, codex_key_headers(cli), ws)
                    .await
                    .unwrap()
            }),
        );
        let server = tokio::spawn(async move { axum::serve(local, proxy).await.unwrap() });
        let (mut client, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        let requested = if cli { "none" } else { "high" };
        let request = json!({"type":"response.create","model":"gpt-6.2-sol","input":"hi","store":true,"temperature":0.4,"reasoning":{"effort":requested}});
        client
            .send(TungsteniteMessage::Text(request.to_string()))
            .await
            .unwrap();
        let message = tokio::time::timeout(Duration::from_secs(5), client.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        assert_eq!(event["type"], "response.completed", "{event}");
        // Even a successful HTTP fallback cannot populate a socket's parent list.
        for parent in ["foreign", "r"] {
            let mut follow_up = request.clone();
            follow_up["previous_response_id"] = json!(parent);
            client
                .send(TungsteniteMessage::Text(follow_up.to_string()))
                .await
                .unwrap();
            let frame = tokio::time::timeout(Duration::from_secs(5), client.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let event: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            if fallback || parent == "foreign" {
                assert_eq!(
                    event["error"]["code"], "previous_response_not_found",
                    "{event}"
                );
                assert_eq!(event["error"]["param"], "previous_response_id");
            } else {
                assert_eq!(event["type"], "response.completed", "{event}");
                assert_eq!(event["response"]["id"], "r2");
            }
        }
        let _ = client.close(None).await;
        let expected = if cli { "low" } else { "high" };
        let logs = state.usage_snapshot().await.logs;
        let first = logs.first().unwrap();
        assert_eq!(first.requested_reasoning_effort.as_deref(), Some(requested));
        assert_eq!(first.effective_reasoning_effort.as_deref(), Some(expected));
        let calls = seen.lock().unwrap();
        assert!(calls
            .iter()
            .all(|call| call["reasoning"]["effort"] == expected));
        assert_eq!(calls.len(), if fallback { 1 } else { 2 });
        if !fallback {
            assert_eq!(calls[1]["previous_response_id"], "r");
        }
        assert_eq!(calls[0]["store"], true);
        assert_eq!(calls[0]["temperature"], 0.4);
        assert_eq!(calls[0]["input"], "hi");
        assert_eq!(calls[0]["stream"] == true, fallback);
        assert_eq!(calls[0]["type"] == "response.create", !fallback);
        server.abort();
        up.abort();
    }
}

#[tokio::test]
async fn codex_oauth_native_include_and_sequential_summary_match_ws_and_http() {
    let raw = json!({"model":"gpt-5.4","input":"hello","stream_options":{"include_usage":false,"reasoning_summary_delivery":"sequential_cutoff"},
        "tools":[{"type":"web_search_preview","external_web_access":false}],
        "include":["web_search_call.results","output.encrypted_content","web_search_call.results","other"]});
    let bytes = Bytes::from(raw.to_string());
    let http: Value = serde_json::from_slice(
        &normalize_codex_oauth_responses_body_bytes(&bytes, None, CodexImageToolStripPolicy::Never)
            .unwrap(),
    )
    .unwrap();
    let stored = stored_provider(
        AppKind::Codex,
        ProviderType::CodexOAuth,
        json!({}),
        Some("scope"),
    );
    let (ws, _) = prepare_codex_responses_websocket_request(
        None,
        TungsteniteMessage::Text(json!({"type":"response.create","response":raw}).to_string()),
        &stored,
        crate::domain::providers::model::CodexServiceTier::Standard,
        None,
        &super::super::codex_request_policy::extract_intent(&raw),
        None,
    )
    .await
    .unwrap();
    let frame = responses_websocket_http_body(&ws).unwrap();
    for wire in [&http, &frame] {
        assert_eq!(
            wire["include"],
            json!([
                "reasoning.encrypted_content",
                "web_search_call.results",
                "output.encrypted_content"
            ])
        );
        assert_eq!(
            wire["stream_options"],
            json!({"reasoning_summary_delivery":"sequential_cutoff"})
        );
        assert_eq!(
            wire["tools"][0],
            json!({"type":"web_search","external_web_access":false})
        );
    }
    let compact: Value =
        serde_json::from_slice(&normalize_codex_oauth_compact_body_bytes(&bytes).unwrap()).unwrap();
    assert!(compact.get("stream_options").is_none());
}

#[tokio::test]
async fn codex_key_invalid_effort_and_unscoped_parent_never_reach_upstream() {
    let upstream = codex_images_policy_upstream(
        StatusCode::OK,
        codex_r6_completed("r")["response"].to_string(),
    )
    .await;
    let (state, execution) = codex_key_fixture(upstream.endpoint.clone()).await;
    for fields in [
        json!({"reasoning":{"effort":"none"}}),
        json!({"previous_response_id":"resp_foreign"}),
        json!({"tools":[{"type":"web_search"}]}),
        json!({"tools":[{"type":"shell","environment":{"type":"container_auto"}}]}),
    ] {
        let mut body = fields;
        body["model"] = json!("gpt-6.3-astra");
        body["input"] = json!("hi");
        let response = forward_with_attempt(
            state.clone(),
            ProxyRoute::CodexResponses,
            None,
            codex_key_headers(false),
            Bytes::from(body.to_string()),
            ForwardAttemptContext {
                execution: Some(execution.clone()),
                ..Default::default()
            },
        )
        .await;
        assert!(response.is_err(), "{body}");
    }
    assert!(upstream.captures.lock().unwrap().is_empty());
    upstream.task.abort();
}

#[tokio::test]
async fn codex_key_multiplex_routes_concurrent_turns_and_scopes_parents() {
    let upstream = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (state, _) = codex_key_fixture(format!("http://{}", upstream.local_addr().unwrap())).await;
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let app = axum::Router::new().route(
        "/v1/responses",
        axum::routing::get(move |ws: WebSocketUpgrade| async move {
            ws.on_upgrade(move |mut socket| async move {
                let Some(Ok(AxumWsMessage::Text(frame))) = socket.next().await else {
                    return;
                };
                let body: Value = serde_json::from_str(&frame).unwrap();
                assert!(body.get("stream_id").is_none());
                barrier.wait().await;
                socket
                    .send(AxumWsMessage::Text(
                        codex_r6_completed(body["input"].as_str().unwrap()).to_string(),
                    ))
                    .await
                    .unwrap();
                let _ = socket.next().await;
            })
        }),
    );
    let up = tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });
    let local = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/responses", local.local_addr().unwrap());
    let proxy = axum::Router::new().route(
        "/responses",
        axum::routing::get(move |ws: WebSocketUpgrade| async move {
            forward_codex_responses_ws(state, codex_key_headers(false), ws)
                .await
                .unwrap()
        }),
    );
    let server = tokio::spawn(async move { axum::serve(local, proxy).await.unwrap() });
    let (mut client, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    for id in ["a", "b"] {
        client
            .send(TungsteniteMessage::Text(
                json!({"type":"response.create","stream_id":id,"model":"gpt-6.2-sol","input":id})
                    .to_string(),
            ))
            .await
            .unwrap();
    }
    let mut ids = BTreeSet::new();
    for _ in 0..2 {
        let event = codex_r4_next_json(&mut client).await;
        assert_eq!(event["type"], "response.completed", "{event}");
        assert_eq!(event["stream_id"], event["response"]["id"]);
        ids.insert(event["stream_id"].as_str().unwrap().to_owned());
    }
    assert_eq!(ids.len(), 2);
    client.send(TungsteniteMessage::Text(json!({"type":"response.create","stream_id":"b","previous_response_id":"a","model":"gpt-6.2-sol","input":"follow up"}).to_string())).await.unwrap();
    let event = codex_r4_next_json(&mut client).await;
    assert_eq!(event["stream_id"], "b");
    assert_eq!(event["error"]["code"], "previous_response_not_found");
    let _ = client.close(None).await;
    server.abort();
    up.abort();
}

#[tokio::test]
async fn codex_key_background_receipts_resume_without_second_generation() {
    use crate::repository::server_sqlite::openai_tasks;
    let up = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (state, execution) =
        codex_key_fixture(format!("http://{}", up.local_addr().unwrap())).await;
    state
        .configure_value_quota_router_for_test("background-test")
        .await;
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    let app=axum::Router::new().route("/v1/responses/resp_job",axum::routing::get(|headers:HeaderMap|async move {
        assert_eq!(headers["authorization"],"Bearer fixture-only-key");
        axum::Json(json!({"object":"response","id":"resp_job","model":"gpt-6.3-astra","status":"completed","output":[],"usage":{"input_tokens":12,"output_tokens":6,"total_tokens":18}}))
    }));
    let server = tokio::spawn(async move { axum::serve(up, app).await.unwrap() });
    let context = UsageLogContext {
        share_id: Some("key-share".into()),
        user_email: Some("owner@example.com".into()),
        request_id: Some("background-test".into()),
        operation: InferenceOperation::Responses,
        ..Default::default()
    };
    let binding = openai_background::scope(&state, &execution, &context, false)
        .await
        .unwrap();
    let mut foreign = context.clone();
    foreign.user_email = Some("other@example.com".into());
    assert_ne!(
        openai_background::scope(&state, &execution, &foreign, false)
            .await
            .unwrap(),
        binding
    );
    assert!(openai_background::scope(&state, &execution, &context, true)
        .await
        .is_err());
    let response = http::Response::builder()
        .status(200)
        .body(json!({"id":"resp_job","status":"queued","object":"response"}).to_string())
        .unwrap()
        .into();
    let accepted = openai_background::accepted(
        &state,
        &execution,
        context,
        &binding,
        response,
        None,
        "gpt-6.3-astra",
        None,
    )
    .await
    .unwrap();
    assert_eq!(accepted.status(), StatusCode::OK);
    let now = current_time_ms() as i64;
    assert_eq!(
        openai_tasks::lookup(&state.config_dir, "resp_job", now)
            .unwrap()
            .as_deref(),
        Some("background-test")
    );
    assert_eq!(
        openai_tasks::pending(&state.config_dir, now).unwrap(),
        ["background-test"]
    );
    let pending = state.usage_snapshot().await.logs.pop().unwrap();
    assert!(!pending.needs_restart_recovery());
    assert_eq!(pending.usage_state, UsageState::Pending);
    tokio::join!(
        openai_background::poll_pending(&state),
        openai_background::poll_pending(&state)
    );
    let mut usage = state.usage_snapshot().await;
    assert_eq!(usage.logs.len(), 1);
    let log = usage.logs.pop().unwrap();
    assert_eq!(log.media_status.as_deref(), Some("completed"));
    assert_eq!(log.total_tokens, Some(18));
    assert_eq!(log.usage_revision, pending.usage_revision + 1);
    assert!(openai_tasks::pending(&state.config_dir, now)
        .unwrap()
        .is_empty());
    assert!(
        openai_tasks::lookup(&state.config_dir, "resp_job", now + 90_000_000)
            .unwrap()
            .is_none()
    );
    server.abort();
}

#[tokio::test]
async fn openai_buffered_cancellation_finishes_only_the_existing_read() {
    let (state, execution) = codex_key_fixture("http://127.0.0.1:1".into()).await;
    let (send, wait) = tokio::sync::oneshot::channel();
    let ctx = UsageLogContext {
        request_id: Some("buffered-drop".into()),
        operation: InferenceOperation::Responses,
        ..Default::default()
    };
    let mut read = Box::pin(openai_drain::Buffered::run(
        &state,
        &execution.stored,
        Instant::now(),
        &ctx,
        UsageModelMetadata::default(),
        None,
        (None, None, None),
        Box::pin(async move {
            let document = wait.await.unwrap();
            (http::Response::new(String::new()).into(), document)
        }),
        openai_drain::document_usage,
    ));
    assert!(futures_util::poll!(&mut read).is_pending());
    drop(read);
    send.send(json!({"id":"resp_buffered","model":"gpt-6.3-astra","usage":{"input_tokens":15,"output_tokens":6,"total_tokens":21}})).unwrap();
    state.drain_usage_finalizers().await;
    let usage = state.usage_snapshot().await;
    assert_eq!(usage.logs.len(), 1);
    assert_eq!(usage.logs[0].total_tokens, Some(21));
    assert_eq!(
        usage.logs[0].stream_status.as_deref(),
        Some("client_cancelled")
    );
}

#[tokio::test]
async fn openai_background_stream_records_id_before_delivery_and_settles_once() {
    let (state, execution) = codex_key_fixture("http://127.0.0.1:1".into()).await;
    state
        .configure_value_quota_router_for_test("stream-background")
        .await;
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    let ctx = UsageLogContext {
        is_streaming: true,
        share_id: Some("key-share".into()),
        user_email: Some("owner@example.com".into()),
        request_id: Some("stream-background".into()),
        operation: InferenceOperation::Responses,
        ..Default::default()
    };
    let scope = openai_background::scope(&state, &execution, &ctx, false)
        .await
        .unwrap();
    let created = json!({"type":"response.created","sequence_number":0,"response":{"id":"resp_stream","status":"in_progress"}});
    let done = json!({"type":"response.completed","sequence_number":3,"response":{"id":"resp_stream","status":"completed","model":"gpt-6.3-astra","usage":{"input_tokens":12,"output_tokens":6,"total_tokens":18}}});
    let response = http::Response::builder()
        .header(CONTENT_TYPE, "text/event-stream")
        .body(format!("data: {created}\n\ndata: {done}\n\n"))
        .unwrap()
        .into();
    let accepted = openai_background::accepted(
        &state,
        &execution,
        ctx,
        &scope,
        response,
        None,
        "gpt-6.3-astra",
        None,
    )
    .await
    .unwrap();
    let pending = state.usage_snapshot().await.logs.pop().unwrap();
    assert_eq!(pending.usage_state, UsageState::Pending);
    assert!(pending.is_streaming);
    assert_eq!(pending.media_task_id.as_deref(), Some("resp_stream"));
    let data = axum::body::to_bytes(accepted.into_body(), 65536)
        .await
        .unwrap();
    assert!(std::str::from_utf8(&data)
        .unwrap()
        .contains("response.completed"));
    let usage = state.usage_snapshot().await;
    assert_eq!(usage.logs.len(), 1);
    assert_eq!(usage.logs[0].total_tokens, Some(18));
    assert_eq!(usage.logs[0].usage_revision, pending.usage_revision + 1);
}

#[tokio::test]
async fn openai_background_resume_uses_one_scoped_get_with_cursor() {
    let up = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (state, mut exec) = codex_key_fixture(format!("http://{}", up.local_addr().unwrap())).await;
    state
        .configure_value_quota_router_for_test("resume-get")
        .await;
    let mut providers = state.providers_snapshot().await;
    providers
        .rebuild_runtime_index(&state.accounts_snapshot().await)
        .unwrap();
    let plan = providers
        .runtime_plan(AppKind::Codex, "key-test-provider")
        .unwrap()
        .clone();
    state.replace_provider_store_for_test(providers).await;
    let cmd = |action: &str, policy: Value| {
        serde_json::from_value(json!({
            "providerId":"key-test-provider","providerRevision":plan.provider_revision,
            "runtimeFingerprint":plan.runtime_fingerprint,"action":action,"policy":policy
        }))
        .unwrap()
    };
    let status = state
        .openai_account_command(cmd("status", Value::Null))
        .await
        .unwrap();
    state
        .openai_account_command(cmd(
            "policy",
            json!({"revision":status["policy"]["revision"],
        "scope":status["policy"]["rows"][0]["scope"],"allow":{"background":true}}),
        ))
        .await
        .unwrap();
    let endpoint = exec.plan.endpoint.clone();
    exec.plan = plan;
    Arc::make_mut(&mut exec.plan)
        .driver_options
        .insert("testOpenAiResponsesOrigin".into(), json!(endpoint));
    assert!(openai_key::endpoint(&exec)
        .unwrap()
        .starts_with("http://127.0.0.1:"));
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = reads.clone();
    let app=axum::Router::new().route("/v1/responses/resp_resume",axum::routing::get(move |uri:http::Uri,headers:HeaderMap|async move {
        assert_eq!(headers["authorization"],"Bearer fixture-only-key");
        assert_eq!(uri.query(),Some("stream=true&starting_after=8"));
        count.fetch_add(1,std::sync::atomic::Ordering::SeqCst);
        let done=json!({"type":"response.completed","sequence_number":9,"response":{"id":"resp_resume","status":"completed","model":"gpt-5.4","usage":{"input_tokens":3,"output_tokens":4,"total_tokens":7}}});
        ([(CONTENT_TYPE,"text/event-stream")],format!("data: {done}\n\n"))
    }));
    let server = tokio::spawn(async move { axum::serve(up, app).await.unwrap() });
    let ctx = UsageLogContext {
        is_streaming: true,
        share_id: Some("key-share".into()),
        user_email: Some("owner@example.com".into()),
        request_id: Some("resume-get".into()),
        operation: InferenceOperation::Responses,
        ..Default::default()
    };
    let scope = openai_background::scope(&state, &exec, &ctx, true)
        .await
        .unwrap();
    let created = json!({"type":"response.created","sequence_number":0,"response":{"id":"resp_resume","status":"in_progress"}});
    let response = http::Response::builder()
        .header(CONTENT_TYPE, "text/event-stream")
        .body(format!("data: {created}\n\n"))
        .unwrap()
        .into();
    drop(
        openai_background::accepted(
            &state,
            &exec,
            ctx.clone(),
            &scope,
            response,
            None,
            "gpt-5.4",
            None,
        )
        .await
        .unwrap(),
    );
    let mut other = ctx.clone();
    other.user_email = Some("foreign@example.com".into());
    let query = Some("stream=true&starting_after=8");
    assert!(
        openai_background::lookup(&state, &exec, &other, "resp_resume", Method::GET, query)
            .await
            .is_err()
    );
    let resumed = openai_background::lookup(&state, &exec, &ctx, "resp_resume", Method::GET, query)
        .await
        .unwrap();
    let data = axum::body::to_bytes(resumed.into_body(), 65536)
        .await
        .unwrap();
    assert!(std::str::from_utf8(&data)
        .unwrap()
        .contains("response.completed"));
    let usage = state.usage_snapshot().await;
    assert_eq!(usage.logs.len(), 1);
    assert_eq!(usage.logs[0].total_tokens, Some(7));
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn codex_key_feature_policy_is_scoped_revocable_and_fenced() {
    // Only status and local policy actions are permitted in this fixture.
    let (state, _) = codex_key_fixture("http://127.0.0.1:1".into()).await;
    state
        .configure_value_quota_router_for_test("policy-test")
        .await;
    let mut providers = state.providers_snapshot().await;
    providers
        .rebuild_runtime_index(&state.accounts_snapshot().await)
        .unwrap();
    let plan = providers
        .runtime_plan(AppKind::Codex, "key-test-provider")
        .unwrap()
        .clone();
    state.replace_provider_store_for_test(providers).await;
    let command = |action: &str, policy: Value| {
        serde_json::from_value(json!({
            "providerId":"key-test-provider", "providerRevision":plan.provider_revision,
            "runtimeFingerprint":plan.runtime_fingerprint, "action":action, "policy":policy
        }))
        .unwrap()
    };
    let status = state
        .openai_account_command(command("status", Value::Null))
        .await
        .unwrap();
    let change = |status: &Value, enabled| {
        command(
            "policy",
            json!({
                "revision":status["policy"]["revision"],"scope":status["policy"]["rows"][0]["scope"],
                "allow":{"background":enabled}
            }),
        )
    };
    let config = state.config_snapshot().await;
    let share = state.shares.read().await.get("key-share").unwrap().clone();
    let allowed = |runtime, user: &str, feature: &str| {
        crate::state::openai_account::access::permitted(
            &state.config_dir,
            &config,
            runtime,
            &share,
            user,
            &[feature.into()],
        )
    };
    let user = "owner@example.com";
    assert!(!allowed(&plan, user, "background"));
    state
        .openai_account_command(change(&status, true))
        .await
        .unwrap();
    assert!(allowed(&plan, user, "background"));
    assert!(!allowed(&plan, user, "audio"));
    assert!(!allowed(&plan, "other@example.com", "background"));
    let mut rotated = plan.as_ref().clone();
    if let crate::domain::providers::runtime::RuntimeAuthRef::StaticCredential {
        credential_generation,
        ..
    } = &mut rotated.auth_ref
    {
        *credential_generation += 1;
    }
    assert!(!allowed(&rotated, user, "background"));
    assert!(state
        .openai_account_command(change(&status, false))
        .await
        .is_err());
    let updated = state
        .openai_account_command(command("status", Value::Null))
        .await
        .unwrap();
    state
        .openai_account_command(change(&updated, false))
        .await
        .unwrap();
    assert!(!allowed(&plan, user, "background"));
}

#[tokio::test]
async fn openai_steering_separates_automatic_successor_usage_and_failed_ack() {
    for accepted in [false, true] {
        let up = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = up.local_addr().unwrap();
        let (state, execution) =
            codex_bridge_test_context("steering-successor", format!("http://{address}")).await;
        let worker = tokio::spawn(async move {
            let (tcp, _) = up.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let _create = ws.next().await.unwrap().unwrap();
            let created = |id: &str| {
                TungsteniteMessage::Text(json!({"type":"response.created","response":{"id":id,"model":"gpt-6.3-astra","status":"in_progress"}}).to_string())
            };
            let completed = |id: &str, n: u64| {
                TungsteniteMessage::Text(json!({"type":"response.completed","response":{"id":id,"model":"gpt-6.3-astra","status":"completed","output":[],"usage":{"input_tokens":10,"output_tokens":n,"total_tokens":10+n}}}).to_string())
            };
            ws.send(created("resp_a")).await.unwrap();
            let received = ws.next().await.unwrap().unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(received.to_text().unwrap()).unwrap()["type"],
                "response.steer"
            );
            let ack = if accepted {
                json!({"type":"response.steer.accepted","steer":{"previous_response_id":"resp_a","id":"s1"}})
            } else {
                json!({"type":"response.steer.failed","error":{"code":"invalid_request_error"}})
            };
            ws.send(TungsteniteMessage::Text(ack.to_string()))
                .await
                .unwrap();
            ws.send(completed("resp_a", 2)).await.unwrap();
            if accepted {
                ws.send(created("resp_b")).await.unwrap();
                ws.send(completed("resp_b", 5)).await.unwrap();
            }
            let _ = ws.close(None).await;
        });
        let (addr, bridge) = spawn_test_responses_bridge_with_timeouts(
            state.clone(),
            execution,
            format!("ws://{address}"),
            None,
            "steering",
            Some(Duration::from_secs(8)),
            Some(Duration::from_secs(8)),
        )
        .await;
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/bridge"))
            .await
            .unwrap();
        ws.send(TungsteniteMessage::Text(
            json!({"type":"response.create","model":"gpt-6.3-astra","input":"hi"}).to_string(),
        ))
        .await
        .unwrap();
        let mut completed = 0;
        for _ in 0..if accepted { 5 } else { 3 } {
            let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let event: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
            if event["type"] == "response.created" && event["response"]["id"] == "resp_a" {
                ws.send(TungsteniteMessage::Text(json!({"type":"response.steer","previous_response_id":"resp_a","input":"continue"}).to_string())).await.unwrap();
            } else if event["type"] == "response.completed" {
                completed += 1;
            } else {
                assert_ne!(event["type"], "error", "{event}");
            }
        }
        assert_eq!(completed, if accepted { 2 } else { 1 });
        worker.await.unwrap();
        let logs = state.usage_snapshot().await.logs;
        assert_eq!(logs.len(), 2);
        assert_ne!(logs[0].request_id, logs[1].request_id);
        assert_eq!(logs[0].output_tokens, Some(2));
        if accepted {
            assert_eq!(logs[1].output_tokens, Some(5));
        }
        bridge.abort();
    }
}
