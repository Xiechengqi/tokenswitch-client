// Repository-owned formal-driver receipts, not live vendor acceptance.
async fn install_zen_test_execution(
    state: &ServerState,
    app: AppKind,
    origin: &str,
    fixed: bool,
) -> proxy::provider_ops::ProviderExecution {
    let settings = if fixed {
        json!({"modelMapping":{"mode":"single","upstreamModel":"chat-free"},"testModel":"wrong-global-model"})
    } else {
        json!({})
    };
    let stored = state
        .upsert_provider_draft_command(crate::domain::providers::credentials::ProviderWriteDraft {
            app,
            provider: Provider {
                id: format!("zen-{}", app.as_str()),
                name: "Zen test".into(),
                settings_config: settings,
                category: None,
                meta: None,
                extra: Default::default(),
            },
            profile_id: Some(
                crate::domain::providers::registry::ProfileId::parse(format!(
                    "{}.opencode_zen",
                    app.as_str()
                ))
                .unwrap(),
            ),
            custom_binding: None,
            expected_revision: None,
            client_request_id: None,
            credential_patches: Default::default(),
        })
        .await
        .unwrap()
        .unwrap();
    let store = state.providers_snapshot().await;
    let mut execution = proxy::provider_ops::ProviderExecution::from_store(&store, stored).unwrap();
    std::sync::Arc::make_mut(&mut execution.plan)
        .driver_options
        .insert("testZenOrigin".into(), json!(origin));
    execution
}

#[test]
fn opencode_zen_formal_test_uses_fixed_policy_and_complete_json_and_sse() {
    // Match the debug server's worker stack, independently of the larger stack
    // the full libtest fixture suite requests via RUST_MIN_STACK.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(8 * 1024 * 1024)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        tokio::spawn(Box::pin(zen_formal_probe_regression()))
            .await
            .unwrap();
    });
}

async fn zen_formal_probe_regression() {
    use crate::proxy::opencode_zen as zen;
    let _lock = zen::CATALOG_TEST_LOCK.lock().await;
    zen::store_catalog(
        vec!["chat-free".into()],
        chrono::Utc::now().timestamp_millis(),
    );
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = calls.clone();
    let mode = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
    let upstream_mode = mode.clone();
    let app = axum::Router::new().fallback(axum::routing::post(move |headers:HeaderMap, body:Bytes| {
        count.fetch_add(1,std::sync::atomic::Ordering::SeqCst);
        let mode = upstream_mode.load(std::sync::atomic::Ordering::SeqCst);
        async move {
            assert_eq!(headers["authorization"], "Bearer public");
            let sent:Value=serde_json::from_slice(&body).unwrap();
            assert_eq!(sent["model"],"chat-free");
            assert_eq!(sent["max_completion_tokens"],256);
            if mode == 3 {
                return Response::builder()
                    .status(429)
                    .header("retry-after", "3")
                    .header("x-request-id", "zen-probe-limit")
                    .body(Body::from("private-upstream-body"))
                    .unwrap();
            }
            if sent["stream"] == true {
                let first = "data: {\"id\":\"c\",\"model\":\"chat-free\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"pong\"},\"finish_reason\":null}]}\n\n";
                let last = "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"},\"finish_reason\":\"length\"}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"},\"finish_reason\":\"length\"}],\"usage\":{\"prompt_tokens\":2,\"completion_tokens\":256}}\n\ndata: [DONE]\n\n";
                let body = Body::from_stream(async_stream::stream! {
                    yield Ok::<Bytes,std::io::Error>(Bytes::from_static(first.as_bytes()));
                    if mode == 2 { std::future::pending::<()>().await; }
                    if mode == 0 { yield Ok(Bytes::from_static(last.as_bytes())); }
                });
                Response::builder().header("content-type","text/event-stream").body(body).unwrap()
            } else {
                let payload=if mode == 0 {json!({"id":"c","model":"chat-free","choices":[{"index":0,"message":{"role":"assistant","content":"pong"},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":1}})} else {json!({"id":"c","model":"chat-free","choices":[{"message":null,"finish_reason":"stop"}]})};
                Response::builder().header("content-type","application/json").body(Body::from(payload.to_string())).unwrap()
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    // This fixture leaves 429 cooldowns on loopback ports that another test
    // may bind next; clear them before the ports are released.
    let cooldowns = zen::guard_loopback_cooldowns(&origin, "chat-free");
    let retry_app = app.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let state = provider_api_test_state("zen-formal");
    for app in [AppKind::Claude, AppKind::Codex] {
        let execution = install_zen_test_execution(&state, app, &origin, true).await;
        assert_eq!(execution.plan.test_model.as_deref(), Some("chat-free"));
        let mut query = TestProviderQuery {
            app,
            model: Some("wrong-requested-model".into()),
            network: Some(false),
            timeout_ms: Some(2000),
            test_prompt: Some("ping".into()),
            stream: Some(false),
        };
        let before = calls.load(std::sync::atomic::Ordering::SeqCst);
        let dry = test_provider_inner(&state, execution.clone(), &query)
            .await
            .unwrap();
        assert!(dry.ok);
        assert!(!dry.network_checked);
        assert_eq!(dry.model, "chat-free");
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), before);
        query.network = Some(true);
        for stream in [false, true] {
            query.stream = Some(stream);
            let result = test_provider_inner(&state, execution.clone(), &query)
                .await
                .unwrap();
            assert!(result.ok, "{app:?}/{stream}: {}", result.message);
            assert!(result.network_checked);
            assert_eq!(result.model, "chat-free");
            assert_eq!(result.network_stream_completed, stream.then_some(true));
        }
        mode.store(1, std::sync::atomic::Ordering::SeqCst);
        for stream in [false, true] {
            query.stream = Some(stream);
            let result = test_provider_inner(&state, execution.clone(), &query)
                .await
                .unwrap();
            assert!(!result.ok, "malformed probe accepted");
        }
        mode.store(2, std::sync::atomic::Ordering::SeqCst);
        query.stream = Some(true);
        // The probe deadline also covers setup and the pending usage write.
        // Keep the normal loopback budget so the stalled SSE body is exercised.
        let mut events = state.subscribe_events();
        let result = test_provider_inner(&state, execution, &query)
            .await
            .unwrap();
        assert!(!result.ok);
        assert_eq!(result.outcome, ProviderOperationOutcome::Timeout);
        let request_id = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            let mut created = None;
            loop {
                let event = events.recv().await.unwrap();
                if event.app != Some(app) {
                    continue;
                }
                if event.event_type == "usage.created" {
                    created = event.id;
                } else if event.event_type == "usage.updated" && event.id == created {
                    break event.id.expect("probe usage must have a request ID");
                }
            }
        })
        .await
        .expect("probe timeout must abort body draining and settle cancellation");
        let usage = state.usage_snapshot().await;
        let log = usage.find_request(&request_id).unwrap().unwrap();
        assert_eq!(log.stream_status.as_deref(), Some("client_cancelled"));
        assert!(
            log.first_token_ms.is_some(),
            "{app:?} never received SSE content"
        );
        assert!(usage
            .logs
            .iter()
            .all(|log| log.stream_status.as_deref() != Some("pending")));
        mode.store(0, std::sync::atomic::Ordering::SeqCst);
    }
    // A plain upstream 429 and the shared local cooldown must both reach the
    // Web API as rateLimit, without inferring quota exhaustion or replaying.
    mode.store(3, std::sync::atomic::Ordering::SeqCst);
    let before = calls.load(std::sync::atomic::Ordering::SeqCst);
    for app in [AppKind::Claude, AppKind::Codex] {
        let execution = install_zen_test_execution(&state, app, &origin, true).await;
        let result = test_provider_inner(
            &state,
            execution,
            &TestProviderQuery {
                app,
                model: None,
                network: Some(true),
                timeout_ms: Some(2_000),
                test_prompt: Some("ping".into()),
                stream: Some(false),
            },
        )
        .await
        .unwrap();
        assert!(!result.ok);
        assert_eq!(result.outcome, ProviderOperationOutcome::RateLimit);
        assert_eq!(result.network_status_code, Some(429));
        assert!(!result.message.contains("private-upstream-body"));
        assert!(!result.message.contains("quota"));
        if app == AppKind::Claude {
            assert!(result.message.contains("upstream rate_limit: HTTP 429"));
            assert!(result.message.contains("zen-probe-limit"));
        } else {
            assert!(result.message.contains("cooling down"));
        }
        let web_result = crate::api::invoke::handlers::map_provider_test_to_stream_check_result(
            &result,
            &Default::default(),
        );
        assert!(!web_result.success);
        assert_eq!(
            web_result.error_category.as_deref(),
            Some(if app == AppKind::Claude {
                "rateLimit"
            } else {
                "zenLocalCooldown"
            })
        );
        assert!(matches!(result.retry_after_seconds, Some(1..=4)));
        assert_eq!(web_result.retry_after_seconds, result.retry_after_seconds);
        assert_eq!(web_result.message, result.message);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), before + 1);
    }
    // Exercise the orchestration used by manual and scheduled Web model tests,
    // including a nonzero global retry setting and a subsequent local cooldown.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let retry_origin = format!("http://{}", listener.local_addr().unwrap());
    let retry_cooldowns = zen::guard_loopback_cooldowns(&retry_origin, "chat-free");
    let retry_server = tokio::spawn(async move {
        axum::serve(listener, retry_app).await.unwrap();
    });
    let execution = install_zen_test_execution(&state, AppKind::Claude, &retry_origin, true).await;
    let mut store = state.providers_snapshot().await;
    std::sync::Arc::make_mut(&mut store.runtime_index)
        .insert_plan_for_test((*execution.plan).clone());
    state.replace_provider_store_for_test(store).await;
    let config = crate::domain::providers::runtime::ProviderHealthCheckConfig {
        max_retries: 3,
        ..Default::default()
    };
    let before = calls.load(std::sync::atomic::Ordering::SeqCst);
    for message in ["upstream rate_limit: HTTP 429", "cooling down"] {
        let checked = crate::api::provider_health_scheduler::probe_provider_and_record(
            &state,
            &execution.stored,
            &config,
            "tokenswitch-manual",
            crate::api::provider_health_scheduler::ProviderProbeTarget::TestModel,
        )
        .await
        .unwrap();
        assert!(!checked.result.success);
        assert_eq!(checked.result.http_status, Some(429));
        assert_eq!(
            checked.result.error_category.as_deref(),
            Some(if message.contains("cooling down") {
                "zenLocalCooldown"
            } else {
                "rateLimit"
            })
        );
        assert!(matches!(checked.result.retry_after_seconds, Some(1..=4)));
        assert_eq!(checked.result.retry_count, 0);
        if message.contains("cooling down") {
            assert!(checked.snapshot.is_none());
            let usage = state.usage_snapshot().await;
            let last = usage
                .provider_health
                .get(execution.stored.app, &execution.stored.provider.id)
                .unwrap();
            assert_eq!(last.consecutive_failures, 1);
            assert_eq!(last.error_category.as_deref(), Some("rateLimit"));
        } else {
            let last = checked.snapshot.as_ref().unwrap();
            assert!(!last.confirmation_pending);
            assert!((1000..=4000).contains(&(last.stale_at_ms - last.checked_at_ms)));
        }
        assert!(checked.result.message.contains(message));
        assert!(!checked.result.message.contains("private-upstream-body"));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), before + 1);
    }
    drop((cooldowns, retry_cooldowns));
    retry_server.abort();
    server.abort();
    zen::clear_catalog();
}

#[tokio::test]
async fn opencode_zen_test_without_model_is_configuration_error_without_network() {
    let state = provider_api_test_state("zen-no-test-model");
    let execution =
        install_zen_test_execution(&state, AppKind::Codex, "http://127.0.0.1:9", false).await;
    assert!(execution.plan.test_model.is_none());
    let result = test_provider_inner(
        &state,
        execution,
        &TestProviderQuery {
            app: AppKind::Codex,
            model: None,
            network: Some(true),
            timeout_ms: Some(10),
            test_prompt: None,
            stream: Some(true),
        },
    )
    .await
    .unwrap();
    assert!(!result.ok);
    assert!(!result.network_checked);
    assert_eq!(result.outcome, ProviderOperationOutcome::InvalidConfig);
}

#[tokio::test]
async fn opencode_zen_free_limit_maps_to_specific_web_diagnostic() {
    let state = provider_api_test_state("zen-free-limit-web");
    let execution =
        install_zen_test_execution(&state, AppKind::Codex, "http://127.0.0.1:9", false).await;
    let mut response = test_provider_inner(
        &state,
        execution,
        &TestProviderQuery {
            app: AppKind::Codex,
            model: Some("hy4-flash-free".into()),
            network: Some(false),
            timeout_ms: None,
            test_prompt: None,
            stream: Some(false),
        },
    )
    .await
    .unwrap();
    response.ok = false;
    response.network_checked = true;
    response.network_status_code = Some(429);
    response.outcome = ProviderOperationOutcome::RateLimit;
    response.network_error =
        Some("OpenCode Zen upstream rate_limit: HTTP 429; category=free_usage_limit".into());
    response.retry_after_seconds = Some(43200);
    let result = crate::api::invoke::handlers::map_provider_test_to_stream_check_result(
        &response,
        &Default::default(),
    );
    assert_eq!(result.error_category.as_deref(), Some("zenFreeUsageLimit"));
    assert_eq!(result.retry_after_seconds, Some(43200));
    assert!(!result.success);
    for status in [401, 403] {
        response.outcome = ProviderOperationOutcome::Auth;
        response.network_status_code = Some(status);
        response.network_error = Some(format!("OpenCode Zen upstream forbidden: HTTP {status}"));
        let result = crate::api::invoke::handlers::map_provider_test_to_stream_check_result(
            &response,
            &Default::default(),
        );
        assert_eq!(result.error_category.as_deref(), Some("upstream"));
    }
}

#[tokio::test]
async fn opencode_zen_manual_tool_probe_uses_two_formal_turns_without_changing_health() {
    use crate::proxy::opencode_zen as zen;
    let _lock = zen::CATALOG_TEST_LOCK.lock().await;
    zen::clear_catalog();
    zen::store_catalog(
        vec!["chat-free".into()],
        chrono::Utc::now().timestamp_millis(),
    );
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = calls.clone();
    let app=axum::Router::new().fallback(axum::routing::post(move |body:Bytes|{
        count.fetch_add(1,std::sync::atomic::Ordering::SeqCst);
        async move{
            let sent:Value=serde_json::from_slice(&body).unwrap();
            let messages=sent["messages"].as_array().unwrap();
            let (msg,reason)=if let Some(result)=messages.iter().find(|m|m["role"]=="tool"){
                assert_eq!(result["tool_call_id"],"c123");
                (json!({"role":"assistant","content":result["content"]}),"stop")
            }else{
                let prompt=messages.iter().find(|m|m["role"]=="user").unwrap()["content"].to_string();
                let token=prompt.split("with token ").nth(1).unwrap().split('.').next().unwrap();
                let args=json!({"token":token});
                (json!({"role":"assistant","content":null,"tool_calls":[{"type":"function","id":"c123","function":{"name":"echo_probe","arguments":args.to_string()}}]}),"tool_calls")
            };
            Json(json!({"id":"chat-probe","object":"chat.completion","model":"chat-free","choices":[{"index":0,"message":msg,"finish_reason":reason}],"usage":{"prompt_tokens":20,"completion_tokens":12}}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = provider_api_test_state("zen-manual-roundtrip");
    for app in [AppKind::Claude, AppKind::Codex] {
        let execution = install_zen_test_execution(&state, app, &origin, true).await;
        let mut store = state.providers_snapshot().await;
        std::sync::Arc::make_mut(&mut store.runtime_index)
            .insert_plan_for_test((*execution.plan).clone());
        state.replace_provider_store_for_test(store).await;
        let result = zen_tool_probe::run(&state, &execution.stored, &Default::default(), false)
            .await
            .unwrap();
        assert_eq!(result["success"], true, "{app:?} {result}");
        assert_eq!(result["modelUsed"], "chat-free");
        assert!(state
            .usage_snapshot()
            .await
            .provider_health
            .get(app, &execution.stored.provider.id)
            .is_none());
    }
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 4);
    server.abort();
    zen::clear_catalog();
}

#[tokio::test]
async fn opencode_zen_image_invoke_sends_both_cards_once_without_changing_health() {
    use crate::proxy::opencode_zen as zen;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let _lock = zen::CATALOG_TEST_LOCK.lock().await;
    zen::clear_catalog();
    zen::store_catalog_payload(&json!([{
        "id":"chat-free", "cost":{"input":0,"output":0},
        "api":{"chat-completions":{"base_url":"https://opencode.ai/inference/openai/v1"}},
        "modalities":{"input":["text","image/png"]}
    }]));
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let app = axum::Router::new().fallback(axum::routing::post(move |Json(sent): Json<Value>| {
        count.fetch_add(1, Ordering::SeqCst);
        async move {
            assert_eq!(sent["model"], "chat-free");
            assert_eq!(sent["max_completion_tokens"], 512);
            // Derive the answer only from the forwarded pixels, in wire order.
            let mut answer = String::new();
            for message in sent["messages"].as_array().unwrap() {
                for part in message["content"].as_array().into_iter().flatten() {
                    if part["type"] != "image_url" {
                        continue;
                    }
                    assert_eq!(message["role"], "user");
                    let data = part["image_url"]["url"].as_str().unwrap()
                        .strip_prefix("data:image/png;base64,").unwrap();
                    let raw = base64::engine::general_purpose::STANDARD.decode(data).unwrap();
                    let image = image::load_from_memory_with_format(&raw, image::ImageFormat::Png)
                        .unwrap().to_rgb8();
                    for i in 0..6 {
                        answer.push(match image.get_pixel(i * 64 + 32, 48).0 {
                            [255, 0, 0] => 'R',
                            [0, 180, 0] => 'G',
                            [0, 0, 255] => 'B',
                            [255, 255, 0] => 'Y',
                            _ => panic!("unexpected color in diagnostic"),
                        });
                    }
                }
            }
            assert_eq!(answer.len(), 12);
            Json(json!({"id":"chat-probe","object":"chat.completion","model":"chat-free",
                "choices":[{"index":0,"message":{"role":"assistant","content":answer},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":20,"completion_tokens":12}}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = provider_api_test_state("zen-manual-png");
    for app in [AppKind::Claude, AppKind::Codex] {
        let execution = install_zen_test_execution(&state, app, &origin, true).await;
        let mut store = state.providers_snapshot().await;
        Arc::make_mut(&mut store.runtime_index).insert_plan_for_test((*execution.plan).clone());
        state.replace_provider_store_for_test(store).await;
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-tokenswitch-web-user-email",
            "owner@example.com".parse().unwrap(),
        );
        let invoke = |headers, tools| {
            let args = json!({"appType":app.as_str(),"providerId":execution.stored.provider.id,
                "zenImageProbe":true, "zenToolProbe":tools});
            Box::pin(crate::api::web_invoke_compat(
                State(state.clone()),
                headers,
                Path("model_test_provider".into()),
                Bytes::from(args.to_string()),
            ))
        };
        assert!(invoke(HeaderMap::new(), false).await.is_err());
        assert!(invoke(headers.clone(), true).await.is_err());
        let Json(result) = invoke(headers, false).await.unwrap();
        assert_eq!(result["success"], true, "{app:?} {result}");
        assert_eq!(result["modelUsed"], "chat-free");
        assert!(state
            .usage_snapshot()
            .await
            .provider_health
            .get(app, &execution.stored.provider.id)
            .is_none());
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    server.abort();
    zen::clear_catalog();
}

#[tokio::test]
async fn opencode_zen_probe_preserves_late_sse_rejection() {
    use crate::proxy::opencode_zen as zen;
    let _lock = zen::CATALOG_TEST_LOCK.lock().await;
    zen::clear_catalog();
    zen::store_catalog(
        vec!["chat-free".into()],
        chrono::Utc::now().timestamp_millis(),
    );
    let app = axum::Router::new().fallback(axum::routing::post(|| async {
        let frames = concat!(
            "data: {\"id\":\"c\",\"model\":\"chat-free\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"partial\"},\"finish_reason\":null}]}\n\n",
            "event: error\ndata: {\"error\":{\"type\":\"rate_limit_error\",\"message\":\"private-marker\"}}\n\n"
        );
        Response::builder()
            .header("content-type", "text/event-stream")
            .header("retry-after", "17")
            .body(Body::from(frames))
            .unwrap()
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let cooldowns = zen::guard_loopback_cooldowns(&origin, "chat-free");
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = provider_api_test_state("zen-late-429");
    let app = AppKind::Codex;
    let execution = install_zen_test_execution(&state, app, &origin, true).await;
    let result = test_provider_inner(
        &state,
        execution,
        &TestProviderQuery {
            app,
            model: None,
            network: Some(true),
            timeout_ms: Some(5_000),
            test_prompt: None,
            stream: Some(true),
        },
    )
    .await
    .unwrap();
    assert!(!result.ok);
    assert_eq!(result.network_status_code, Some(429), "{}", result.message);
    assert_eq!(result.retry_after_seconds, Some(17));
    assert!(result.message.contains("SSE mapped to HTTP 429"));
    assert!(!result.message.contains("private-marker"));
    drop(cooldowns);
    server.abort();
    zen::clear_catalog();
}
