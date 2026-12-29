const CODEX_IMAGES_POLICY_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

#[derive(Clone)]
struct CodexImagesPolicyCapture {
    path: String,
    headers: HeaderMap,
    body: Value,
}

struct CodexImagesPolicyUpstream {
    endpoint: String,
    captures: std::sync::Arc<std::sync::Mutex<Vec<CodexImagesPolicyCapture>>>,
    task: tokio::task::JoinHandle<()>,
}

async fn codex_images_policy_upstream(
    status: StatusCode,
    payload: String,
) -> CodexImagesPolicyUpstream {
    codex_images_policy_fixture(status, payload, None, None).await
}

async fn codex_images_policy_fixture(
    status: StatusCode,
    payload: String,
    rejected_token: Option<String>,
    driver_response: Option<Bytes>,
) -> CodexImagesPolicyUpstream {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let captures = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let shared = captures.clone();
    let app = axum::Router::new().fallback(axum::routing::post(
        move |uri: axum::http::Uri, headers: HeaderMap, body: Bytes| {
            let shared = shared.clone();
            let payload = payload.clone();
            let rejected_token = rejected_token.clone();
            let driver_response = driver_response.clone();
            async move {
                let rejected = rejected_token.as_deref().is_some_and(|token| {
                    headers
                        .get("authorization")
                        .and_then(|value| value.to_str().ok())
                        == Some(token)
                });
                let request_index = shared.lock().unwrap().len();
                let discovery = matches!(payload.as_str(), "bridge_discovery" | "bridge_local_copy");
                let bridge = payload == "bridge_fixture" || discovery;
                let is_driver = bridge && request_index == 1;
                let payload = if is_driver {
                    codex_images_policy_response()
                } else if discovery && request_index == 2 {
                    image_tool_fixture(false)
                } else if payload == "bridge_local_copy" && request_index == 3 {
                    image_tool_fixture(true)
                } else if bridge && request_index > 1 {
                    let text=json!({"id":"msg_next","type":"message","status":"completed",
                        "role":"assistant","content":[{"type":"output_text","text":"plain answer","annotations":[]}]});
                    [
                        json!({"type":"response.created","response":{"id":"resp_next","status":"in_progress","output":[]}}),
                        json!({"type":"response.output_item.added","output_index":0,"item":{"id":"msg_next","type":"message","role":"assistant","status":"in_progress","content":[]}}),
                        json!({"type":"response.output_item.done","output_index":0,"item":text}),
                        json!({"type":"response.completed","response":{"id":"resp_next","status":"completed","output":[text],
                            "usage":{"input_tokens":7,"output_tokens":5,"total_tokens":12}}})
                    ].into_iter().map(|v|format!("data: {v}\n\n")).collect()
                } else if bridge {
                    let model = serde_json::from_slice::<Value>(&body).unwrap()["model"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    chat_bridge_fixture().replace("gpt-6.2-sol", &model)
                } else {
                    payload
                };
                shared.lock().unwrap().push(CodexImagesPolicyCapture {
                    path: uri.path().to_string(),
                    headers,
                    body: serde_json::from_slice(&body).unwrap(),
                });
                if rejected {
                    return Response::builder()
                        .status(StatusCode::UNAUTHORIZED)
                        .body(Body::from("unauthorized"))
                        .unwrap();
                }
                if let Some(bytes) = driver_response.filter(|_| is_driver) {
                    let frames = futures_util::stream::unfold(bytes, |mut rest| async move {
                        if rest.is_empty() {
                            return None;
                        }
                        let frame = rest.split_to(rest.len().min(16 * 1024));
                        Some((Ok::<_, std::convert::Infallible>(frame), rest))
                    });
                    return Response::builder()
                        .status(status)
                        .header(CONTENT_TYPE, "text/event-stream")
                        .body(Body::from_stream(frames))
                        .unwrap();
                }
                Response::builder()
                    .status(status)
                    .header(
                        CONTENT_TYPE,
                        if payload.starts_with('{') {
                            "application/json"
                        } else {
                            "text/event-stream"
                        },
                    )
                    .body(Body::from(payload))
                    .unwrap()
            }
        },
    ));
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    CodexImagesPolicyUpstream {
        endpoint,
        captures,
        task,
    }
}

fn codex_images_policy_response() -> String {
    format!(
        "data: {}\n\n",
        json!({"type":"response.completed","response":{
        "status":"completed","output":[{"type":"image_generation_call","id":"image-1",
        "result":CODEX_IMAGES_POLICY_PNG,"output_format":"png"}],
        "usage":{"input_tokens":3,"output_tokens":5,"total_tokens":8}}})
    )
}

#[tokio::test]
async fn codex_images_policy_bridge_default_override_and_single_match_wire_and_usage() {
    use crate::domain::providers::runtime::RuntimeModelPolicy;
    for (index, configured, single, expected) in [
        (0, None, None, "gpt-6.2-sol"),
        (1, Some("gpt-6.2-astra"), None, "gpt-6.2-astra"),
        (2, Some("gpt-6.2-astra"), Some("gpt-5.5"), "gpt-5.5"),
    ] {
        let upstream =
            codex_images_policy_upstream(StatusCode::OK, codex_images_policy_response()).await;
        let name = format!("image-policy-bridge-{index}");
        let (state, mut execution) =
            codex_bridge_test_context(&name, upstream.endpoint.clone()).await;
        let plan = std::sync::Arc::make_mut(&mut execution.plan);
        if let Some(model) = configured {
            plan.driver_options
                .insert("codexImageResponsesModel".into(), json!(model));
        }
        if let Some(model) = single {
            plan.model_policy = RuntimeModelPolicy::Single {
                upstream_model: model.into(),
            };
        }
        let prepared =
            codex_images_generation_request(br#"{"model":"gpt-image-2","prompt":"a blue circle"}"#)
                .unwrap();
        let response = forward_codex_images_request(
            state.clone(),
            execution,
            HeaderMap::new(),
            prepared,
            UsageLogContext::default(),
            None,
            None,
        )
        .await
        .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["data"][0]["b64_json"],
            CODEX_IMAGES_POLICY_PNG
        );
        let requests = upstream.captures.lock().unwrap().clone();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].path, "/v1/responses");
        assert_eq!(requests[0].body["model"], expected);
        assert_eq!(requests[0].body["tools"][0]["model"], "gpt-image-2");
        assert!(requests[0].body.pointer("/reasoning/effort").is_none());
        assert!(requests[0]
            .headers
            .get(CODEX_RESPONSES_LITE_HEADER)
            .is_none());
        let usage = state.usage.read().await;
        let log = usage.logs.last().unwrap();
        assert_eq!(log.actual_model.as_deref(), Some(expected));
        assert_eq!(log.requested_model.as_deref(), Some("gpt-image-2"));
        assert_eq!(log.stream_status.as_deref(), Some("completed"));
        assert_eq!(log.total_tokens, Some(8));
        upstream.task.abort();
    }
}

#[tokio::test]
async fn codex_images_policy_direct_generation_and_edit_preserve_modes_inputs_and_usage() {
    use crate::domain::providers::runtime::RuntimeModelPolicy;
    for edit in [false, true] {
        for json_upstream in [false, true] {
            for stream in [false, true] {
                let prefix = if edit {
                    "image_edit"
                } else {
                    "image_generation"
                };
                let image = json!({"b64_json":CODEX_IMAGES_POLICY_PNG,"output_format":"png"});
                let usage = json!({"input_tokens":3,"output_tokens":5,"total_tokens":8});
                let payload = if json_upstream {
                    json!({"created":1700000000,"data":[image],"usage":usage}).to_string()
                } else {
                    format!(
                        "event: {prefix}.completed\ndata: {}\n\n",
                        json!({"type":format!("{prefix}.completed"),
                        "created_at":1700000000,"b64_json":CODEX_IMAGES_POLICY_PNG,"output_format":"png","usage":usage})
                    )
                };
                let upstream = codex_images_policy_upstream(StatusCode::OK, payload).await;
                let name = format!("image-policy-direct-{edit}-{json_upstream}-{stream}");
                let (state, mut execution) =
                    codex_bridge_test_context(&name, upstream.endpoint.clone()).await;
                let plan = std::sync::Arc::make_mut(&mut execution.plan);
                plan.driver_options
                    .insert("codexImageTransport".into(), json!("images"));
                plan.model_policy = RuntimeModelPolicy::Single {
                    upstream_model: "gpt-6.2-sol".into(),
                };
                let input = json!({"model":"gpt-image-2","prompt":"a blue circle","quality":"high","stream":stream,
                    "image":format!("data:image/png;base64,{CODEX_IMAGES_POLICY_PNG}"),
                    "mask":format!("data:image/png;base64,{CODEX_IMAGES_POLICY_PNG}")});
                let prepared = if edit {
                    codex_images_edit_request_from_value(input).unwrap()
                } else {
                    codex_images_generation_request(input.to_string().as_bytes()).unwrap()
                };
                let response = forward_codex_images_request(
                    state.clone(),
                    execution,
                    HeaderMap::new(),
                    prepared,
                    UsageLogContext::default(),
                    None,
                    None,
                )
                .await
                .unwrap();
                let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                    .await
                    .unwrap();
                if stream {
                    assert!(String::from_utf8_lossy(&body)
                        .contains(&format!("event: {prefix}.completed")));
                } else {
                    assert_eq!(
                        serde_json::from_slice::<Value>(&body).unwrap()["data"][0]["b64_json"],
                        CODEX_IMAGES_POLICY_PNG
                    );
                }
                let requests = upstream.captures.lock().unwrap().clone();
                assert_eq!(
                    requests.len(),
                    1,
                    "direct generation must never replay through Responses"
                );
                assert_eq!(
                    requests[0].path,
                    if edit {
                        "/v1/images/edits"
                    } else {
                        "/v1/images/generations"
                    }
                );
                assert_eq!(requests[0].body["model"], "gpt-image-2");
                for key in ["stream", "n", "response_format"] {
                    assert!(requests[0].body.get(key).is_none());
                }
                assert_eq!(requests[0].headers["accept"], "application/json");
                assert!(uuid::Uuid::parse_str(
                    requests[0].headers["x-codex-image-turn-id"]
                        .to_str()
                        .unwrap()
                )
                .is_ok());
                assert_eq!(requests[0].body["quality"], "high");
                assert!(requests[0].body.get("reasoning").is_none());
                assert!(requests[0].body.get("tools").is_none());
                assert_eq!(
                    requests[0].headers["authorization"],
                    format!("Bearer {name}-access-token")
                );
                assert_eq!(
                    requests[0].headers["chatgpt-account-id"],
                    format!("{name}-workspace")
                );
                if edit {
                    assert_eq!(
                        requests[0].body["images"][0]["image_url"],
                        format!("data:image/png;base64,{CODEX_IMAGES_POLICY_PNG}")
                    );
                    assert_eq!(
                        requests[0].body["mask"]["image_url"],
                        format!("data:image/png;base64,{CODEX_IMAGES_POLICY_PNG}")
                    );
                }
                let usage = state.usage.read().await;
                let log = usage.logs.last().unwrap();
                assert_eq!(log.actual_model.as_deref(), Some("gpt-image-2"));
                assert_eq!(
                    log.actual_model_source.as_deref(),
                    Some("codex_images_direct")
                );
                assert_eq!(log.image_count, Some(1));
                assert_eq!(log.total_tokens, Some(8));
                upstream.task.abort();
            }
        }
    }
}

#[tokio::test]
async fn codex_images_policy_fresh_missing_catalog_rejects_before_generation() {
    let upstream =
        codex_images_policy_upstream(StatusCode::OK, codex_images_policy_response()).await;
    let (state, execution) =
        codex_bridge_test_context("image-policy-catalog", upstream.endpoint.clone()).await;
    let stored = execution.runtime_stored_view();
    super::super::codex_models::update_manifest_models(&stored, br#"{"models":[]}"#);
    let prepared = codex_images_generation_request(br#"{"prompt":"blue"}"#).unwrap();
    let error = forward_codex_images_request(
        state,
        execution,
        HeaderMap::new(),
        prepared,
        UsageLogContext::default(),
        None,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(error.status, StatusCode::BAD_REQUEST);
    assert!(error.message.contains("current model catalog"));
    assert!(upstream.captures.lock().unwrap().is_empty());
    upstream.task.abort();
}

#[test]
fn codex_images_policy_rejections_distinguish_text_image_and_unrelated_errors() {
    let mut prepared = codex_images_generation_request(br#"{"prompt":"blue"}"#).unwrap();
    for structured in [false, true] {
        let message =
            "The 'gpt-6.2-sol' model is not supported when using Codex with a ChatGPT account.";
        let body = if structured {
            json!({"error":{"code":"model_not_found","subreason":"model_not_in_accessible_catalog","message":message}})
        } else {
            json!({"detail":message})
        };
        assert!(codex_images_text_driver_rejected(
            body.to_string().as_bytes(),
            &prepared
        ));
    }
    for message in [
        "The 'gpt-image-2' model is not supported",
        "The 'gpt-5.4-mini' model is not supported",
        "Invalid size",
    ] {
        assert!(!codex_images_text_driver_rejected(
            json!({"detail":message}).to_string().as_bytes(),
            &prepared
        ));
    }
    prepared.transport = CodexImageTransport::Images;
    assert!(!codex_images_text_driver_rejected(
        br#"{"detail":"The 'gpt-6.2-sol' model is not supported"}"#,
        &prepared
    ));
}

#[tokio::test]
async fn codex_images_policy_direct_401_refreshes_once_without_changing_path_or_account() {
    let name = "image-policy-direct-refresh";
    let token = signed_openai_access_token(&format!("{name}-workspace")).await;
    let refresh = spawn_test_codex_refresh_endpoint(token.clone()).await;
    let payload = format!(
        "data: {}\n\n",
        json!({"type":"image_generation.completed",
        "b64_json":CODEX_IMAGES_POLICY_PNG,"output_format":"png"})
    );
    let upstream = codex_images_policy_fixture(
        StatusCode::OK,
        payload,
        Some(format!("Bearer {name}-access-token")),
        None,
    )
    .await;
    let (state, mut execution) = codex_bridge_test_context(name, upstream.endpoint.clone()).await;
    configure_codex_refresh_test_account(&state, name, refresh.url.clone()).await;
    std::sync::Arc::make_mut(&mut execution.plan)
        .driver_options
        .insert("codexImageTransport".into(), json!("images"));
    let response = forward_codex_images_request(
        state,
        execution,
        HeaderMap::new(),
        codex_images_generation_request(br#"{"prompt":"blue"}"#).unwrap(),
        UsageLogContext::default(),
        None,
        None,
    )
    .await
    .unwrap();
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["data"][0]["b64_json"],
        CODEX_IMAGES_POLICY_PNG
    );
    assert_eq!(
        refresh.requests.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    let captures = upstream.captures.lock().unwrap();
    assert_eq!(captures.len(), 2);
    assert!(captures
        .iter()
        .all(|request| request.path == "/v1/images/generations"
            && request.body["model"] == "gpt-image-2"));
    assert_eq!(
        captures[1].headers["authorization"],
        format!("Bearer {token}")
    );
    upstream.task.abort();
    refresh.server.abort();
}

#[tokio::test]
async fn codex_images_policy_http_rejection_preserves_body_and_never_replays() {
    for direct in [false, true] {
        let payload = json!({"detail":"The 'gpt-6.2-sol' model is not supported when using Codex with a ChatGPT account.",
            "error":{"code":"model_not_found","subreason":"model_not_in_accessible_catalog",
            "message":"The 'gpt-6.2-sol' model is not supported when using Codex with a ChatGPT account."}}).to_string();
        let upstream = codex_images_policy_upstream(StatusCode::BAD_REQUEST, payload.clone()).await;
        let (state, mut execution) = codex_bridge_test_context(
            &format!("image-policy-no-replay-{direct}"),
            upstream.endpoint.clone(),
        )
        .await;
        if direct {
            std::sync::Arc::make_mut(&mut execution.plan)
                .driver_options
                .insert("codexImageTransport".into(), json!("images"));
        }
        let response = forward_codex_images_request(
            state.clone(),
            execution,
            HeaderMap::new(),
            codex_images_generation_request(br#"{"prompt":"blue"}"#).unwrap(),
            UsageLogContext::default(),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), payload.as_bytes());
        assert_eq!(upstream.captures.lock().unwrap().len(), 1);
        let usage = state.usage.read().await;
        let log = usage.logs.last().unwrap();
        assert_eq!(
            log.error_message
                .as_deref()
                .unwrap()
                .starts_with("image_text_model_unavailable:"),
            !direct
        );
        upstream.task.abort();
    }
}

#[test]
fn codex_images_policy_stream_model_rejection_is_request_scoped() {
    let mut parser = CodexImagesResponseParser::new();
    parser.text_driver = Some("gpt-6.2-sol".into());
    let value = json!({"type":"response.failed","response":{"status":"failed","error":{
        "code":"model_not_found","subreason":"model_not_in_accessible_catalog",
        "message":"The 'gpt-6.2-sol' model is not supported when using Codex with a ChatGPT account."}}});
    let parsed = parser
        .push(format!("data: {value}\n\n").as_bytes())
        .unwrap();
    let CodexImagesProtocolEvent::Failed(error) = &parsed.events[0] else {
        panic!("expected model rejection");
    };
    assert_eq!(error.code, "image_text_model_unavailable");
    assert!(error.provider_outcome().is_none());
    let rendered: Value = serde_json::from_slice(&render_codex_images_error(false, error)).unwrap();
    assert_eq!(rendered["error"]["type"], "invalid_request_error");
}

#[test]
fn codex_images_policy_direct_terminal_and_resource_evidence_are_strict() {
    let completed = format!(
        "data: {}\n\n",
        json!({"type":"image_generation.completed","b64_json":CODEX_IMAGES_POLICY_PNG})
    );
    for bad in [
        "data: [DONE]\n\n".to_string(),
        "data: {\"type\":\"image_edit.completed\",\"b64_json\":\"aA==\"}\n\n".to_string(),
        format!("{completed}{completed}"),
        format!("{completed}data: {{\"type\":\"error\",\"error\":{{\"message\":\"late failure\"}}}}\n\n"),
    ] {
        let mut parser = CodexImagesResponseParser::for_request(CodexImageTransport::Images, CodexImagesOperation::Generation);
        assert!(parser.push(bad.as_bytes()).is_err());
    }
    let mut parser = CodexImagesResponseParser::for_request(
        CodexImageTransport::Images,
        CodexImagesOperation::Generation,
    );
    parser.push(b": keepalive\n\n").unwrap();
    assert!(parser.finish().is_err());
    for boundary in 0..=completed.len() {
        let mut parser = CodexImagesResponseParser::for_request(
            CodexImageTransport::Images,
            CodexImagesOperation::Generation,
        );
        let first = parser.push(&completed.as_bytes()[..boundary]).unwrap();
        let second = parser.push(&completed.as_bytes()[boundary..]).unwrap();
        assert_eq!(first.events.len() + second.events.len(), 1);
        parser.finish().unwrap();
    }
    let mut observer = crate::domain::usage::value_pricing::ResourceUsageObserver::default();
    observer.observe(&json!({"type":"image_generation.partial_image","b64_json":"partial"}));
    assert!(observer.usage().is_none());
    for _ in 0..2 {
        observer.observe(
            &json!({"type":"image_generation.completed","b64_json":CODEX_IMAGES_POLICY_PNG}),
        );
    }
    assert_eq!(observer.usage().unwrap().quantities["image.output"], 1);
}

#[test]
fn codex_images_policy_direct_json_requires_eof_and_one_document() {
    let json =
        json!({"data":[{"b64_json":CODEX_IMAGES_POLICY_PNG}],"created":1700000000}).to_string();
    let mut parser = CodexImagesResponseParser::for_request(
        CodexImageTransport::Images,
        CodexImagesOperation::Generation,
    );
    assert!(parser.push(json.as_bytes()).unwrap().events.is_empty());
    assert_eq!(parser.finish().unwrap().events.len(), 1);
    let mut parser = CodexImagesResponseParser::for_request(
        CodexImageTransport::Images,
        CodexImagesOperation::Generation,
    );
    parser.push(json.as_bytes()).unwrap();
    assert!(parser.push(b"{}").is_err());
}

#[derive(Clone, Copy, Debug)]
enum HostedImageAccess {
    Legacy,
    Denied,
    Explicit,
    AutoInject,
}

async fn codex_hosted_image_share(
    name: &str,
    endpoint: String,
    access: HostedImageAccess,
) -> ServerState {
    codex_hosted_image_share_with_transport(name, endpoint, access, false).await
}

async fn codex_hosted_image_share_with_transport(
    name: &str,
    endpoint: String,
    access: HostedImageAccess,
    upstream_ws: bool,
) -> ServerState {
    use crate::domain::sharing::capabilities::{
        OperationBinding, ShareCapabilityPolicy, ShareOperation,
    };

    let auto_inject = matches!(access, HostedImageAccess::AutoInject);
    let state = forwarder_test_state(name);
    let mut config = state.config_snapshot().await;
    config.router.domain = Some("router.test".into());
    config.router.url = Some("http://127.0.0.1:9".into());
    config.router.identity = Some(crate::domain::settings::config::RouterIdentity {
        installation_id: "codex-image-fixture".into(),
        public_key: "fixture".into(),
        private_key: "fixture".into(),
        control_secret: Some("codex-image-fixture-control".into()),
    });
    state.replace_config(config.clone()).await.unwrap();
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    let (state, execution) = codex_bridge_test_context_with_state(state, name, endpoint).await;
    if auto_inject {
        record_share_router_capabilities(
            &state,
            14,
            &[
                "usdEquivalentQuotaV1",
                "resourceValueQuotaV2",
                "codexHostedToolsV1",
                "codexImagesV1",
                "codexChatBridgeV1",
                "codexImageHistoryV1",
                "shareGrantCapabilitiesV1",
            ],
        )
        .await;
    }

    let mut provider = execution.stored.provider.clone();
    let provider_id = provider.id.clone();
    let meta = provider.meta.as_mut().unwrap();
    meta.codex_chat_image_auto_inject = Some(auto_inject);
    meta.codex_upstream_websocket_enabled = upstream_ws.then_some(true);
    meta.codex_image_generation_enabled = None;
    let config_dir = state.config_dir.clone();
    state
        .try_mutate_providers_immediate(move |providers| {
            providers.upsert(AppKind::Codex, provider);
            providers.promote_to_s2(&config_dir)
        })
        .await
        .unwrap()
        .unwrap();
    state
        .override_provider_runtime_endpoint_for_test(
            AppKind::Codex,
            &provider_id,
            execution.plan.endpoint.clone(),
        )
        .await
        .unwrap();
    let plan = state
        .providers_snapshot()
        .await
        .runtime_plan(AppKind::Codex, &provider_id)
        .unwrap();
    if auto_inject {
        install_codex_hosted_image_tariff(
            &state,
            &config,
            &crate::domain::sharing::capability_intent::binding_fingerprint(&plan),
        );
    }
    let share = serde_json::from_value(json!({
        "id":"hosted-image-share", "app":"codex", "ownerEmail":"image-owner@example.test",
        "providerId":execution.stored.provider.id, "providerType":"codex_oauth",
        "enabled":true, "status":"active", "autoStart":true, "freeAccess":false,
        "tunnelSubdomain":"hosted-image", "previousResponseCacheEnabled":auto_inject,
        "bindings":[{"app":"codex","providerId":execution.stored.provider.id,"providerType":"codex_oauth"}]
    })).unwrap();
    state
        .mutate_shares_immediate(move |shares| {
            shares.upsert(share).unwrap();
            let share = shares
                .shares
                .iter_mut()
                .find(|s| s.id == "hosted-image-share")
                .unwrap();
            let allowed_operations = match access {
                // Create the historical record from the start. Saved Shares cannot downgrade.
                HostedImageAccess::Legacy => {
                    share.grant_capabilities = None;
                    return;
                }
                HostedImageAccess::Denied => return,
                HostedImageAccess::AutoInject => vec![ShareOperation::ImageGenerate],
                HostedImageAccess::Explicit => {
                    vec![ShareOperation::ImageGenerate, ShareOperation::ImageEdit]
                }
            };
            let fingerprint = crate::domain::sharing::capability_intent::grant_binding_fingerprint(
                share,
                AppKind::Codex,
                &plan,
            );
            let operation_bindings = allowed_operations
                .iter()
                .map(|op| {
                    (
                        *op,
                        vec![OperationBinding {
                            app: "codex".into(),
                            fingerprint: fingerprint.clone(),
                        }],
                    )
                })
                .collect();
            let grant = share
                .user_grants
                .get_mut("image-owner@example.test")
                .unwrap();
            if auto_inject {
                grant.policy.value_quota = Some(
                    serde_json::from_value(json!({
                        "limitUsdMicros":"100000000","tariffPolicyId":"api-equivalent-v2"
                    }))
                    .unwrap(),
                );
            }
            grant.policy.allowed_operations = Some(allowed_operations.clone());
            share.grant_capabilities = Some(BTreeMap::from([(
                grant.email.clone(),
                ShareCapabilityPolicy {
                    allowed_operations,
                    operation_bindings,
                    ..Default::default()
                },
            )]));
        })
        .await
        .unwrap();
    state
}

async fn codex_hosted_image_request(
    state: &ServerState,
    path: &str,
    body: Value,
    lite: bool,
) -> Response {
    codex_image_request_with_headers(state, path, body, lite, &HeaderMap::new()).await
}

async fn codex_image_request_with_headers(
    state: &ServerState,
    path: &str,
    body: Value,
    lite: bool,
    client: &HeaderMap,
) -> Response {
    let body = serde_json::to_vec(&body).unwrap();
    let mut request = axum::http::Request::post(path);
    for name in [
        "user-agent",
        "originator",
        "x-codex-turn-metadata",
        "session-id",
        "thread-id",
        "x-tokenswitch-ingress-body-limit",
    ] {
        if let Some(value) = client.get(name) {
            request = request.header(name, value);
        }
    }
    request.headers_mut().unwrap().extend(signed_share_post(
        "codex-image-fixture-control",
        "codex-image-fixture",
        "hosted-image-share",
        "hosted-image",
        "image-owner@example.test",
        path,
        &body,
    ));
    if lite {
        request = request.header(CODEX_RESPONSES_LITE_HEADER, "true");
    }
    send_fixture_request(state, request.body(Body::from(body)).unwrap()).await
}

#[tokio::test]
async fn codex_images_default_on_still_requires_user_permission_before_generation() {
    let upstream =
        codex_images_policy_upstream(StatusCode::OK, codex_images_policy_response()).await;
    for access in [HostedImageAccess::Denied, HostedImageAccess::Legacy] {
        let state = codex_hosted_image_share(
            &format!("images-default-{access:?}"),
            upstream.endpoint.clone(),
            access,
        )
        .await;
        for (path, body) in [
            (
                "/v1/images/generations",
                json!({"model":"gpt-image-2","prompt":"test"}),
            ),
            (
                "/v1/images/edits",
                json!({"model":"gpt-image-2","prompt":"test","image":format!("data:image/png;base64,{CODEX_IMAGES_POLICY_PNG}")}),
            ),
            (
                "/v1/responses",
                json!({"model":"gpt-6.2-sol","input":"test","tools":[{"type":"image_generation","action":"generate"}]}),
            ),
            (
                "/v1/chat/completions",
                json!({"model":"gpt-6.2-sol","messages":[{"role":"user","content":"test"}],"tools":[{"type":"image_generation","action":"generate"}]}),
            ),
        ] {
            let response = codex_hosted_image_request(&state, path, body, false).await;
            assert_eq!(
                response.status(),
                StatusCode::FORBIDDEN,
                "{access:?} {path}"
            );
        }
    }
    assert!(upstream.captures.lock().unwrap().is_empty());
    upstream.task.abort();
}

#[tokio::test]
async fn codex_hosted_image_chat_delivers_streamed_and_buffered_outputs() {
    let partial = json!({
        "type":"response.image_generation_call.partial_image","item_id":"image-1",
        "output_index":0,"partial_image_b64":CODEX_IMAGES_POLICY_PNG,"output_format":"png"
    });
    let item = json!({
        "type":"response.output_item.done","output_index":0,
        "item":{"id":"image-1","type":"image_generation_call","status":"completed",
            "result":CODEX_IMAGES_POLICY_PNG,"output_format":"png"}
    });
    let created = json!({"type":"response.created","response":{"id":"resp_coded_image","model":"gpt-6.2-sol","status":"in_progress"}});
    let sse = format!(
        "data: {created}\n\ndata: {partial}\n\ndata: {item}\n\n{}",
        codex_images_policy_response()
    );
    let upstream = codex_images_policy_upstream(StatusCode::OK, sse).await;
    let state = codex_hosted_image_share(
        "hosted-chat-bridge",
        upstream.endpoint.clone(),
        HostedImageAccess::Explicit,
    )
    .await;

    for stream in [false, true] {
        let response = codex_hosted_image_request(
            &state,
            "/v1/chat/completions",
            json!({
                "model":"gpt-6.2-sol","messages":[{"role":"user","content":"draw a blue circle"}],
                "tools":[{"type":"image_generation","output_format":"png"}],
                "tool_choice":{"type":"image_generation"},"stream":stream
            }),
            false,
        )
        .await;
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        if stream {
            let data = String::from_utf8_lossy(&body);
            assert_eq!(data.matches("data:image/png;base64,").count(), 1, "{data}");
            assert!(data.contains("\"images\""), "{data}");
            assert_eq!(data.matches("data: [DONE]").count(), 1, "{data}");
        } else {
            let value: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                value["choices"][0]["message"]["images"][0]["image_url"]["url"],
                format!("data:image/png;base64,{CODEX_IMAGES_POLICY_PNG}")
            );
            assert_eq!(value["choices"][0]["finish_reason"], "stop");
            assert_eq!(value["usage"]["total_tokens"], 8);
        }
        let usage = state.usage.read().await;
        let log = usage.logs.last().unwrap();
        assert_eq!(
            log.value_resources.as_ref().unwrap().quantities["image.output"],
            1
        );
    }
    let requests = upstream.captures.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(
        |request| request.body["tools"][0]["type"] == "image_generation"
            && request.body["tool_choice"]["type"] == "image_generation"
    ));
    upstream.task.abort();
}

#[tokio::test]
async fn codex_hosted_image_forced_lite_is_rejected_before_generation() {
    let upstream =
        codex_images_policy_upstream(StatusCode::OK, codex_images_policy_response()).await;
    let state = codex_hosted_image_share(
        "hosted-lite-refusal",
        upstream.endpoint.clone(),
        HostedImageAccess::Explicit,
    )
    .await;
    let response = codex_hosted_image_request(&state, "/v1/responses", json!({
        "model":"gpt-6.2-astra","input":[{"type":"additional_tools","tools":[{"type":"image_generation"}]}],
        "tool_choice":"required", "stream":true
    }), true).await;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("/v1/images/generations"));
    assert!(upstream.captures.lock().unwrap().is_empty());
    upstream.task.abort();
}

#[tokio::test]
async fn codex_hosted_image_forced_lite_websocket_returns_error_without_sending_create() {
    use std::sync::atomic::Ordering;

    let upstream = spawn_test_codex_upstream(TestCodexWebSocketBehavior::Complete).await;
    let (state, execution) = codex_bridge_test_context(
        "hosted-lite-websocket",
        format!("http://{}", upstream.address),
    )
    .await;
    let (address, bridge) = spawn_test_responses_bridge(
        state.clone(),
        execution.clone(),
        format!("ws://{}/ws", upstream.address),
        None,
        "hosted-lite-websocket",
    )
    .await;
    let mut body = json!({
        "model":"gpt-6.2-astra","input":"draw a circle",
        "client_metadata":{(CODEX_RESPONSES_LITE_WS_METADATA):"true"},
        "tools":[{"type":"image_generation"}],"tool_choice":"required"
    });
    let fallback = prepare_codex_http_fallback_target(
        &state,
        &execution,
        &body,
        None,
        None,
        &super::super::codex_request_policy::extract_intent(&body),
    )
    .await;
    let Err(error) = fallback else {
        panic!("Lite fallback accepted a forced image tool");
    };
    assert_eq!(error.status, StatusCode::BAD_REQUEST);
    assert!(error.message.contains("/v1/images/generations"));

    let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://{address}/bridge"))
        .await
        .unwrap();
    body["type"] = json!("response.create");
    socket
        .send(TungsteniteMessage::Text(body.to_string()))
        .await
        .unwrap();
    let message = tokio::time::timeout(Duration::from_secs(2), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let event: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
    assert_eq!(event["error"]["type"], "invalid_request_error");
    assert!(event["error"]["message"]
        .as_str()
        .unwrap()
        .contains("/v1/images/generations"));
    assert_eq!(upstream.websocket_requests.load(Ordering::SeqCst), 0);
    assert_eq!(upstream.http_requests.load(Ordering::SeqCst), 0);
    socket.close(None).await.unwrap();
    bridge.abort();
    upstream.server.abort();
}

#[tokio::test]
async fn codex_hosted_image_permission_refusal_is_scoped_to_the_current_credential() {
    let upstream = codex_images_policy_upstream(StatusCode::FORBIDDEN,
        json!({"error":{"code":"permission_denied","param":"image_generation","message":"Workspace cannot generate images"}}).to_string()).await;
    let state = codex_hosted_image_share(
        "hosted-image-entitlement",
        upstream.endpoint.clone(),
        HostedImageAccess::Explicit,
    )
    .await;
    let request = json!({
        "model":"gpt-6.2-sol","messages":[{"role":"user","content":"draw"}],
        "tools":[{"type":"image_generation"}],"tool_choice":{"type":"image_generation"}
    });
    for _ in 0..2 {
        let response =
            codex_hosted_image_request(&state, "/v1/chat/completions", request.clone(), false)
                .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
    }
    assert_eq!(upstream.captures.lock().unwrap().len(), 1);

    let mut other_model = request.clone();
    other_model["model"] = json!("gpt-6.2-astra");
    let response =
        codex_hosted_image_request(&state, "/v1/chat/completions", other_model, false).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(upstream.captures.lock().unwrap().len(), 2);

    state
        .mutate_accounts_immediate(|accounts| {
            let account = accounts
                .accounts
                .iter_mut()
                .find(|account| account.id == "hosted-image-entitlement-account")
                .unwrap();
            account.token_refresh_generation += 1;
        })
        .await
        .unwrap();
    let response = codex_hosted_image_request(&state, "/v1/chat/completions", request, false).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(upstream.captures.lock().unwrap().len(), 3);
    upstream.task.abort();
}

fn install_codex_hosted_image_tariff(
    state: &ServerState,
    config: &crate::domain::settings::config::ServerConfig,
    fingerprint: &str,
) {
    use crate::domain::usage::value_pricing::PricingSnapshot;
    use crate::repository::server_sqlite::value_quota as ledger;

    let scope = ledger::Scope {
        router_url: config.router_api_base().unwrap().into(),
        installation_id: "codex-image-fixture".into(),
        share_id: "hosted-image-share".into(),
        email: "image-owner@example.test".into(),
        entitlement_id: None,
    };
    let mut snapshot: PricingSnapshot = serde_json::from_value(json!({
        "schemaVersion":2,"tariffPolicyId":"api-equivalent-v2","currency":"USD","exactAliases":{},
        "models":{"gpt-6.2-sol":{"contextInputBasis":"rawInput","longContextThreshold":null,
            "longContextInclusive":false,
            "rates":{"standard/base":{"input":"1000000","output":"1000000","cacheRead":null,
                "cacheWrite5m":null,"cacheWrite1h":null,"cacheWritePolicy":"unavailable"}},
            "resources":{"image.output":"1000000000"}}}
    }))
    .unwrap();
    use crate::domain::usage::value_pricing::codex_tools::{billing_binding, verification_key};
    let resources = &mut snapshot.models.get_mut("gpt-6.2-sol").unwrap().resources;
    let binding = billing_binding(&scope.installation_id, fingerprint);
    for surface in ["http", "ws", "images-bridge"] {
        for (suffix, price) in [
            ("1024x1024/medium", "180000000000"),
            ("reference/high/plain", "19992000000"),
        ] {
            let key = format!("image.output/codex-v1/{surface}/gpt-image-2/{suffix}");
            let marker = if suffix.starts_with("reference") {
                verification_key(&binding, &key)
            } else {
                key.replace("/codex-v1/", "/codex-bounded-v1/")
            };
            resources.insert(marker, "0".into());
            resources.insert(key, price.into());
        }
    }
    snapshot.models.insert(
        "gpt-6.3-astra".into(),
        snapshot.models["gpt-6.2-sol"].clone(),
    );
    let revision = snapshot.revision().unwrap();
    ledger::install_snapshot(&state.config_dir, &scope, &revision, &snapshot, 1).unwrap();
    ledger::activate_snapshot(&state.config_dir, &scope, &revision).unwrap();
}

#[tokio::test]
async fn codex_hosted_image_auto_injection_uses_fresh_evidence_and_share_tariff() {
    let upstream =
        codex_images_policy_upstream(StatusCode::OK, codex_images_policy_response()).await;
    let state = codex_hosted_image_share(
        "hosted-autoinject",
        upstream.endpoint.clone(),
        HostedImageAccess::AutoInject,
    )
    .await;

    let request = json!({
        "model":"gpt-6.2-sol","messages":[{"role":"user","content":"draw a circle"}],"stream":false
    });
    let mut explicit = request.clone();
    explicit["tools"] =
        json!([{"type":"image_generation","action":"generate","output_format":"png"}]);
    // The Router Share probe already omits max_tool_calls. Exercise the final
    // paid request, not just the direct provider diagnostic.
    explicit["tool_choice"] = json!({"type":"image_generation"});
    explicit["parallel_tool_calls"] = json!(false);
    for body in [explicit, request] {
        let response =
            codex_hosted_image_request(&state, "/v1/chat/completions", body, false).await;
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body["choices"][0]["message"]["images"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    let native = json!({"model":"gpt-6.2-sol","input":"draw a circle","stream":false});
    let response = codex_hosted_image_request(&state, "/v1/responses", native, false).await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let log = state.usage.read().await.logs.last().unwrap().clone();
    let summary = log.resolved_image_summary().unwrap();
    assert_eq!(summary.trigger, "auto");
    assert_eq!(summary.entry, "chat");
    assert_eq!(summary.transport, "http");
    assert_eq!(summary.status, "completed");
    assert_eq!(summary.output_count, Some(1));
    assert_eq!(log.attempt_count, 1);
    let captures = upstream.captures.lock().unwrap();
    assert_eq!(captures.len(), 3);
    assert_eq!(captures[2].body["tools"], captures[1].body["tools"]);
    assert_eq!(captures[0].body["tool_choice"]["type"], "image_generation");
    for capture in captures.iter() {
        assert!(capture.body.get("max_tool_calls").is_none());
        assert_eq!(capture.body["parallel_tool_calls"], false);
    }
    assert_eq!(
        captures[1].body["tools"],
        json!([{"type":"image_generation","action":"generate","output_format":"png","model":"gpt-image-2","size":"1024x1024","quality":"medium"}])
    );
    upstream.task.abort();
}

#[tokio::test]
async fn codex_image_share_generation_does_not_require_or_grant_edit() {
    let upstream =
        codex_images_policy_upstream(StatusCode::OK, codex_images_policy_response()).await;
    let state = codex_hosted_image_share(
        "hosted-generate-only",
        upstream.endpoint.clone(),
        HostedImageAccess::AutoInject,
    )
    .await;
    let mut explicit = json!({"model":"gpt-6.2-sol","input":"test","stream":false,
        "tools":[{"type":"image_generation","action":"generate"}],
        "tool_choice":{"type":"image_generation"},"max_tool_calls":1});
    let capped = codex_hosted_image_request(&state, "/v1/responses", explicit.clone(), false).await;
    assert_eq!(capped.status(), StatusCode::BAD_REQUEST);
    explicit.as_object_mut().unwrap().remove("max_tool_calls");
    explicit["tools"][0]["action"] = json!("edit");
    let denied = codex_hosted_image_request(&state, "/v1/responses", explicit, false).await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert!(upstream.captures.lock().unwrap().is_empty());
    let body = json!({"model":"gpt-image-2","prompt":"test","n":1,"quality":"medium",
        "size":"1024x1024","output_format":"png","response_format":"b64_json","stream":false});
    let response = codex_hosted_image_request(&state, "/v1/images/generations", body, false).await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap()["data"][0]["b64_json"],
        CODEX_IMAGES_POLICY_PNG
    );
    let captures = upstream.captures.lock().unwrap();
    assert_eq!(captures.len(), 1);
    assert!(captures[0].body.get("max_tool_calls").is_none());
    assert_eq!(captures[0].body["parallel_tool_calls"], false);
    upstream.task.abort();
}

#[tokio::test]
async fn codex_hosted_image_multiple_outputs_are_charged_and_quarantined() {
    let images: Vec<_> = ["img_one", "img_two"]
        .into_iter()
        .map(|id| {
            json!({
                "id": id, "type":"image_generation_call", "status":"completed",
                "result":CODEX_IMAGES_POLICY_PNG, "output_format":"png"
            })
        })
        .collect();
    let payload = format!(
        "data: {}\n\ndata: {}\n\n",
        json!({"type":"response.output_item.done","output_index":0,"item":images[0]}),
        json!({"type":"response.completed","response":{"id":"resp_multi","status":"completed",
            "model":"gpt-6.2-sol", "output":images, "usage":{"input_tokens":3,"output_tokens":5}}})
    );
    let upstream = codex_images_policy_upstream(StatusCode::OK, payload).await;
    let state = codex_hosted_image_share(
        "hosted-serial-overrun",
        upstream.endpoint.clone(),
        HostedImageAccess::AutoInject,
    )
    .await;
    let body = json!({"model":"gpt-6.2-sol","input":"test","stream":false,
        "tools":[{"type":"image_generation","action":"generate"}]});
    let response = codex_hosted_image_request(&state, "/v1/responses", body.clone(), false).await;
    assert_eq!(response.status(), StatusCode::OK);
    let _ = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let report = state
        .value_quota_breakdown("hosted-image-share", "image-owner@example.test")
        .await
        .unwrap();
    // Two distinct images and eight text tokens. The repeated item is counted once.
    assert_eq!(
        report["rows"][0]["confirmedPicos"], "360008000000",
        "{report}"
    );
    let log = state.usage.read().await.logs.last().unwrap().clone();
    let summary = log.resolved_image_summary().unwrap();
    assert_eq!(summary.output_count, Some(2));
    assert!(summary.spec_mismatch);
    let refused = codex_hosted_image_request(&state, "/v1/responses", body, false).await;
    assert_eq!(refused.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(upstream.captures.lock().unwrap().len(), 1);
    upstream.task.abort();
}

#[tokio::test]
async fn hosted_image_edit_completes_with_three_cents_and_projects_the_owner_difference() {
    use crate::domain::sharing::capabilities::ShareOperation;
    let payload = format!(
        "data: {}\n\n",
        json!({"type":"response.completed","response":{
        "status":"completed","id":"resp_edit","model":"gpt-6.2-sol",
        "output":[{"type":"image_generation_call","id":"edit_1","status":"completed","result":CODEX_IMAGES_POLICY_PNG,"output_format":"png"}],
        "usage":{"input_tokens":3,"output_tokens":5},"tool_usage":{"image_gen":{"input_tokens":2000,"output_tokens":8000}}}})
    );
    let upstream = codex_images_policy_upstream(StatusCode::OK, payload).await;
    let state = codex_hosted_image_share(
        "hosted-three-cents",
        upstream.endpoint.clone(),
        HostedImageAccess::AutoInject,
    )
    .await;
    let email = "image-owner@example.test";
    state
        .mutate_shares_immediate(|store| {
            let share = store
                .shares
                .iter_mut()
                .find(|s| s.id == "hosted-image-share")
                .unwrap();
            let grant = share.user_grants.get_mut(email).unwrap();
            grant.policy.value_quota.as_mut().unwrap().limit_usd_micros = "30000".into();
            grant
                .policy
                .allowed_operations
                .as_mut()
                .unwrap()
                .push(ShareOperation::ImageEdit);
            let policy = share
                .grant_capabilities
                .as_mut()
                .unwrap()
                .get_mut(email)
                .unwrap();
            policy.allowed_operations.push(ShareOperation::ImageEdit);
            let bindings = policy.operation_bindings[&ShareOperation::ImageGenerate].clone();
            policy
                .operation_bindings
                .insert(ShareOperation::ImageEdit, bindings);
        })
        .await
        .unwrap();
    let body = json!({"model":"gpt-image-2","prompt":"edit this pixel","image":format!("data:image/png;base64,{CODEX_IMAGES_POLICY_PNG}")});
    let response =
        codex_hosted_image_request(&state, "/v1/images/edits", body.clone(), false).await;
    let status = response.status();
    let payload = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&payload)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&payload).unwrap()["data"][0]["b64_json"],
        CODEX_IMAGES_POLICY_PNG
    );
    let report = state
        .value_quota_breakdown("hosted-image-share", email)
        .await
        .unwrap();
    assert_eq!(
        report["rows"][0]["confirmedPicos"], "30000000000",
        "{report}"
    );
    assert_eq!(
        report["rows"][0]["absorbedPicos"], "170000000000",
        "{report}"
    );
    let refused = codex_hosted_image_request(&state, "/v1/images/edits", body, false).await;
    assert_ne!(refused.status(), StatusCode::OK);
    let calls = upstream.captures.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].body.get("max_tool_calls").is_none());
    assert_eq!(calls[0].body["parallel_tool_calls"], false);
    assert_eq!(calls[0].body["tools"][0]["quality"], "medium");
    upstream.task.abort();
}

#[tokio::test]
async fn codex_image_probe_is_offline_until_run_and_pins_the_selected_mode() {
    for mode in ["images", "images-bridge", "chat"] {
        let payload = if mode == "images" {
            json!({"data":[{"b64_json":CODEX_IMAGES_POLICY_PNG,"output_format":"png"}],"usage":{"input_tokens":3,"output_tokens":5,"total_tokens":8}}).to_string()
        } else {
            format!(
                "data: {}\n\n{}",
                json!({"type":"response.created","response":{"id":"resp_test","model":"gpt-6.2-sol","status":"in_progress"}}),
                codex_images_policy_response()
            )
        };
        let upstream = codex_images_policy_upstream(StatusCode::OK, payload).await;
        let (state, execution) = codex_bridge_test_context(
            &format!("codex-image-test-{mode}"),
            upstream.endpoint.clone(),
        )
        .await;
        let mut execution = execution;
        // Like production, the health check has a reasoning suffix.
        std::sync::Arc::make_mut(&mut execution.plan).test_model = Some("gpt-5.6-luna@low".into());
        let before = execution.plan.driver_options.clone();
        super::super::codex_models::update_manifest_models(
            &execution.runtime_stored_view(),
            br#"{"models":[{"slug":"gpt-6.2-sol"},{"slug":"gpt-5.6-luna"}]}"#,
        );
        let info = Box::pin(codex_image_probe(
            state.clone(),
            execution.clone(),
            mode,
            None,
            false,
        ))
        .await
        .unwrap();
        assert_eq!(info["mode"], mode);
        assert!(upstream.captures.lock().unwrap().is_empty());
        let result = Box::pin(codex_image_probe(
            state.clone(),
            execution.clone(),
            mode,
            None,
            true,
        ))
        .await
        .unwrap();
        assert_eq!(result["ok"], true, "{mode} {result}");
        assert_eq!(result["width"], 1);
        assert_eq!(result["specMismatch"], true);
        assert_eq!(result["format"], "png");
        if mode == "chat" {
            assert_eq!(info["model"], "gpt-5.6-luna");
            assert_eq!(result["evidence"], "supported");
            assert!(matches!(
                result["evidenceRemainingMs"].as_i64(),
                Some(1..=1_800_000)
            ));
            let wire = &upstream.captures.lock().unwrap()[0].body;
            assert_eq!(wire["model"], info["model"]);
            assert!(wire.pointer("/reasoning/effort").is_none());
            assert_eq!(wire["tools"][0]["model"], "gpt-image-2");
            assert_eq!(wire["tools"][0]["action"], "generate");
            assert_eq!(wire["tools"][0]["quality"], "medium");
            assert_eq!(wire["tools"][0]["size"], "1024x1024");
            assert_eq!(wire["tool_choice"], json!({"type":"image_generation"}));
            assert_eq!(wire["parallel_tool_calls"], false);
            assert!(wire.get("max_tool_calls").is_none(), "{wire}");
        }
        assert_eq!(execution.plan.driver_options, before);
        let log = state.usage.read().await.logs.last().cloned().unwrap();
        let facts = log.resolved_image_summary().unwrap();
        assert_eq!(facts.transport, if mode == "chat" { "http" } else { mode });
        assert_eq!(facts.status, "completed", "{mode}");
        assert!(facts.is_test);
        assert_eq!(facts.output_count, Some(1));
        assert!(log.share_id.is_none());
        assert_eq!(upstream.captures.lock().unwrap().len(), 1);
        upstream.task.abort();
    }
}

#[tokio::test]
async fn codex_image_probe_distinguishes_upstream_rejection_from_no_image() {
    let upstream = codex_images_policy_upstream(
        StatusCode::BAD_REQUEST,
        json!({"detail":"Unsupported parameter: max_tool_calls"}).to_string(),
    )
    .await;
    let (state, execution) =
        codex_bridge_test_context("codex-image-probe-400", upstream.endpoint.clone()).await;
    super::super::codex_models::update_manifest_models(
        &execution.runtime_stored_view(),
        br#"{"models":[{"slug":"gpt-6.2-sol"}]}"#,
    );
    let result = Box::pin(codex_image_probe(
        state.clone(),
        execution,
        "chat",
        None,
        true,
    ))
    .await
    .unwrap();
    assert_eq!(result["status"], 400);
    assert_eq!(result["ok"], false);
    assert_eq!(result["error"], "unsupported_parameter");
    assert_eq!(result["param"], "max_tool_calls");
    assert_eq!(result["evidence"], "unknown");
    assert!(result.get("preview").is_none());
    assert!(!result.to_string().contains("Unsupported parameter:"));
    assert_eq!(upstream.captures.lock().unwrap().len(), 1);
    let usage = state.usage.read().await;
    let log = usage.logs.last().unwrap();
    assert_eq!(result["requestId"], log.request_id);
    assert_eq!(
        log.error_message.as_deref(),
        Some("unsupported_parameter (max_tool_calls)")
    );
    upstream.task.abort();
}

#[test]
fn codex_image_probe_exposes_only_known_error_fields() {
    let bad_request = StatusCode::BAD_REQUEST;
    for (status, body, code, param) in [
        (
            bad_request,
            json!({"error":{"code":null, "type":"invalid_request_error",
            "message":"Unknown parameter: 'tools[0].quality'."}}),
            "unsupported_parameter",
            Some("tools[0].quality"),
        ),
        (
            bad_request,
            json!({"error":{"code":"model_not_found","param":"model"}}),
            "model_not_found",
            Some("model"),
        ),
        (
            bad_request,
            json!({"error":{"code":"private_code","param":"private_field",
            "message":"private text"}}),
            "image_request_rejected",
            None,
        ),
        (
            bad_request,
            json!({"detail":"Unsupported parameter: secret.value"}),
            "unsupported_parameter",
            None,
        ),
        (
            bad_request,
            codex_probe_response_body(bad_request, b"Unsupported parameter: max_tool_calls"),
            "unsupported_parameter",
            Some("max_tool_calls"),
        ),
        (
            StatusCode::TOO_MANY_REQUESTS,
            json!({}),
            "rate_limit_exceeded",
            None,
        ),
        (
            StatusCode::BAD_GATEWAY,
            Value::Null,
            "image_request_failed",
            None,
        ),
        (
            StatusCode::OK,
            json!({"choices":[{"message":{"content":"text"}}]}),
            "missing_final_image",
            None,
        ),
        (
            StatusCode::OK,
            json!({"error":{"code":"permission_denied"}}),
            "permission_denied",
            None,
        ),
        (StatusCode::OK, Value::Null, "invalid_image_response", None),
    ] {
        assert_eq!(codex_probe_failure(status, &body), (code, param));
    }
}

#[tokio::test]
async fn codex_image_entry_switches_are_independent_and_legacy_opt_out_is_preserved() {
    let (_, mut execution) =
        codex_bridge_test_context("codex-image-modes", "http://127.0.0.1:1".into()).await;
    let plan = std::sync::Arc::make_mut(&mut execution.plan);
    let original = plan.driver_options.clone();
    assert_eq!(codex_chat_images(plan), CodexChatImageMode::Auto);
    assert_eq!(plan.driver_options, original);
    plan.driver_options
        .insert("codexChatImageAutoInject".into(), json!(false));
    assert_eq!(codex_chat_images(plan), CodexChatImageMode::Explicit);
    plan.driver_options
        .insert("codexChatImageAutoInject".into(), json!(true));
    assert_eq!(codex_chat_images(plan), CodexChatImageMode::Auto);
    plan.driver_options
        .insert("codexImageGenerationEnabled".into(), json!(false));
    assert!(!codex_images_api(plan));
    assert_eq!(codex_chat_images(plan), CodexChatImageMode::Disabled);
    plan.driver_options
        .insert("codexChatImageMode".into(), json!("explicit"));
    assert!(!codex_images_api(plan));
    assert_eq!(codex_chat_images(plan), CodexChatImageMode::Explicit);
    plan.driver_options
        .insert("codexImagesApiEnabled".into(), json!(true));
    plan.driver_options
        .insert("codexChatImageMode".into(), json!("disabled"));
    assert!(codex_images_api(plan));
    assert_eq!(codex_chat_images(plan), CodexChatImageMode::Disabled);
}

#[tokio::test]
async fn codex_image_chat_selection_cannot_override_policy_or_stale_catalog() {
    use crate::domain::providers::runtime::RuntimeModelPolicy;
    let (state, mut execution) =
        codex_bridge_test_context("image-policy-selection", "http://127.0.0.1:1".into()).await;
    let probe = |execution: ProviderExecution, model| {
        Box::pin(codex_image_probe(
            state.clone(),
            execution,
            "chat",
            model,
            false,
        ))
    };
    assert_eq!(
        probe(execution.clone(), None).await.unwrap_err().message,
        "image_test_catalog_unavailable"
    );
    let stored = execution.runtime_stored_view();
    super::super::codex_models::update_manifest_models(
        &stored,
        br#"{"models":[{"slug":"allowed"},{"slug":"denied"}]}"#,
    );
    assert_eq!(
        probe(execution.clone(), None).await.unwrap_err().message,
        "image_test_model_missing"
    );
    std::sync::Arc::make_mut(&mut execution.plan).model_policy = RuntimeModelPolicy::Passthrough {
        request_filter: Some(
            serde_json::from_value(json!({"mode":"allowlist","models":["allowed"]})).unwrap(),
        ),
    };
    let menu = codex_image_models(&state, &execution, false).await.unwrap();
    assert_eq!(menu["models"], json!(["allowed"]));
    assert!(menu["preferred"].is_null());
    assert_eq!(
        probe(execution.clone(), Some("denied"))
            .await
            .unwrap_err()
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        probe(execution.clone(), Some("allowed")).await.unwrap()["model"],
        "allowed"
    );
    std::sync::Arc::make_mut(&mut execution.plan).model_policy = RuntimeModelPolicy::Single {
        upstream_model: "denied".into(),
    };
    assert_eq!(
        probe(execution.clone(), Some("allowed"))
            .await
            .unwrap_err()
            .message,
        "image_test_fixed_model"
    );
    assert_eq!(
        probe(execution.clone(), None).await.unwrap()["model"],
        "denied"
    );
    super::super::codex_models::update_manifest_models(&stored, br#"{"models":[]}"#);
    let err = Box::pin(codex_image_probe(
        state,
        execution,
        "chat",
        Some("denied"),
        true,
    ))
    .await
    .unwrap_err();
    assert_eq!(err.message, "image_test_model_missing");
}

#[tokio::test]
async fn codex_hosted_image_auto_scope_and_rollback_are_transport_specific() {
    use super::super::codex_hosted_images::{auto_inject, record};
    let name = "hosted-image-ws";
    let state = codex_hosted_image_share(
        name,
        "http://127.0.0.1:1".into(),
        HostedImageAccess::AutoInject,
    )
    .await;
    let providers = state.providers_snapshot().await;
    let stored = providers
        .providers
        .iter()
        .find(|s| s.provider.id == format!("{name}-provider"))
        .unwrap()
        .clone();
    let plan = providers
        .runtime_plan(AppKind::Codex, &stored.provider.id)
        .unwrap();
    let execution = ProviderExecution {
        stored,
        plan,
        quota_source_fence: None,
        codex_quota_target: None,
        grok_wire: None,
        unsaved_draft: false,
    };
    let accounts = state.accounts_snapshot().await;
    let mut context = UsageLogContext {
        operation: InferenceOperation::Responses,
        quota_app: Some(AppKind::Codex),
        share_id: Some("hosted-image-share".into()),
        user_email: Some("image-owner@example.test".into()),
        ..Default::default()
    };
    let ws = CodexImageOperation::HostedWebSocket;
    let http = CodexImageOperation::HostedHttp;
    let base = json!({"model":"gpt-6.2-sol","input":"test","tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}],"parallel_tool_calls":true});
    let mut body = base.clone();
    let scope = CodexImageScope::new(
        &execution.plan,
        &accounts,
        ws,
        &["gpt-6.2-sol", "gpt-image-2", "generate", ""],
    )
    .unwrap();
    record(&state, Some(scope.clone()), ImageObservation::Supported).await;
    let accounts = state.accounts_snapshot().await;
    assert!(scope
        .observed(
            &accounts,
            super::super::codex_hosted_images::now_ms() + 1_800_001
        )
        .is_none());
    assert!(matches!(
        auto_inject(&state, &execution, &accounts, &context, &mut body, http).await,
        Err("missing_evidence")
    ));
    assert_eq!(body, base);
    let (_, patch) = auto_inject(&state, &execution, &accounts, &context, &mut body, ws)
        .await
        .unwrap();
    assert!(body.get("max_tool_calls").is_none());
    assert_eq!(body["parallel_tool_calls"], false);
    assert_eq!(body["tools"][0], base["tools"][0]);
    assert_eq!(body["tools"][1]["model"], "gpt-image-2");
    for frame in [
        TungsteniteMessage::Text(
            json!({"type":"response.create","response":base,"event_id":"keep"}).to_string(),
        ),
        TungsteniteMessage::Binary(
            serde_json::to_vec(
                &json!({"type":"response.create","model":"gpt-6.2-sol","input":"test"}),
            )
            .unwrap(),
        ),
    ] {
        let binary = matches!(frame, TungsteniteMessage::Binary(_));
        let result = codex_image_tool_frame(frame, &body).unwrap();
        assert_eq!(matches!(result, TungsteniteMessage::Binary(_)), binary);
        assert_eq!(responses_websocket_http_body(&result).unwrap(), body);
    }
    // A WS-only proof never enables native HTTP. The independent fallback
    // may offer a private function with its own authorization and price.
    context.request_id = Some("req_turn_http_fallback".into());
    let intent = super::super::codex_request_policy::extract_intent(&base);
    for verified in [false, true] {
        if verified {
            let scope = CodexImageScope::new(
                &execution.plan,
                &accounts,
                http,
                &["gpt-6.2-sol", "gpt-image-2", "generate", ""],
            )
            .unwrap();
            record(&state, Some(scope), ImageObservation::Supported).await;
        }
        let prepared = prepare_codex_http_fallback_target_with_client_headers(
            &state,
            &execution,
            &body,
            None,
            None,
            &intent,
            &[],
            true,
            Some((&context, Some(&patch))),
        )
        .await
        .unwrap();
        let wire: Value = serde_json::from_slice(&prepared.body).unwrap();
        assert_eq!(
            super::super::codex_hosted_images::requested(&wire),
            verified
        );
        assert_eq!(prepared.codex_hosted_image_scope.is_some(), verified);
        assert!(wire.get("max_tool_calls").is_none());
        // Native hosted tools must serialize. A bridge fallback restores
        // the caller's original choice for ordinary functions.
        if verified {
            assert_eq!(wire["parallel_tool_calls"], false);
        } else {
            assert_eq!(wire["parallel_tool_calls"], base["parallel_tool_calls"]);
        }
        assert_eq!(prepared.chat_bridge.is_some(), !verified);
        if !verified {
            assert_eq!(wire["tools"][1]["name"], "tokenswitch_generate_image");
        }
        let summary = prepared.codex_generation_facts.unwrap().image_summary;
        assert!(summary.is_some());
        if let Some(summary) = summary {
            assert_eq!(
                (summary.transport.as_str(), summary.trigger.as_str()),
                ("http", "auto")
            );
        }
    }
    patch.restore(&mut body);
    assert_eq!(body, base);
    for (key, value) in [
        ("tool_choice", json!("none")),
        ("max_tool_calls", json!(1)),
        ("previous_response_id", json!("resp_x")),
        ("tools", json!([{"type":"web_search"}])),
        ("tools", json!([{"type":"image_generation"}])),
        (
            "tools",
            json!([{"type":"function","name":"image_gen.imagegen"}]),
        ),
        ("reasoning", json!({"effort":"low"})),
        ("model", json!("other")),
        ("input", json!([{"type":"input_file","file_id":"file_x"}])),
    ] {
        let mut candidate = base.clone();
        candidate[key] = value;
        let original = candidate.clone();
        assert!(
            auto_inject(&state, &execution, &accounts, &context, &mut candidate, ws)
                .await
                .is_err()
        );
        assert_eq!(candidate, original);
    }
    context.user_email = Some("unsigned@example.test".into());
    assert!(
        auto_inject(&state, &execution, &accounts, &context, &mut body, ws)
            .await
            .is_err()
    );
    assert_eq!(body, base);
}

#[test]
fn codex_image_history_requires_a_receipt_and_deduplicates_outputs() {
    use crate::domain::usage::{store::UsageLog, value_pricing::ResourceUsageObserver};
    let mut log = UsageLog::new(
        AppKind::Codex,
        "p".into(),
        "p".into(),
        ProviderType::CodexOAuth,
        200,
        1,
        Default::default(),
        Default::default(),
    );
    log.operation = InferenceOperation::Responses;
    assert!(!super::super::codex_hosted_images::observed_output(
        &json!({"type":"response.output_item.done","item":{"type":"image_generation_call","status":"completed","result":"invalid"}})
    ));
    let mut observer = ResourceUsageObserver::default();
    observer.observe(
        &json!({"type":"response.completed","response":{"status":"completed","output":[
        {"type":"function_call","name":"image_gen.imagegen","id":"f"},
        {"type":"message","content":[{"type":"input_image","image_url":"private"}]}]}}),
    );
    log.value_resources = observer.usage();
    assert!(log.resolved_image_summary().is_none());
    observer.observe(&json!({"type":"response.image_generation_call.partial_image","partial_image_b64":CODEX_IMAGES_POLICY_PNG}));
    log.value_resources = observer.usage();
    assert_eq!(log.resolved_image_summary().unwrap().status, "unknown");
    let item = json!({"type":"image_generation_call","status":"completed","id":"same","result":CODEX_IMAGES_POLICY_PNG});
    observer.observe(&json!({"type":"response.output_item.done","item":item}));
    observer.observe(
        &json!({"type":"response.completed","response":{"status":"completed","output":[item]}}),
    );
    log.value_resources = observer.usage();
    let image = log.resolved_image_summary().unwrap();
    assert_eq!(image.trigger, "observed");
    assert_eq!(image.output_count, Some(1));
    assert_eq!(image.status, "completed");
    assert!(!serde_json::to_string(&image)
        .unwrap()
        .contains(CODEX_IMAGES_POLICY_PNG));
    log.stream_status = Some("client_cancelled".into());
    assert_eq!(log.resolved_image_summary().unwrap().status, "cancelled");
    log.provider_type = ProviderType::Codex;
    assert!(log.resolved_image_summary().is_none());
}

fn chat_bridge_fixture() -> String {
    let item = json!({"type":"function_call","name":"tokenswitch_generate_image","status":"completed","id":"fc_123","call_id":"call_one","arguments":"{\"prompt\":\"a blue moon\"}"});
    [
        json!({"type":"response.created","response":{"id":"resp_text","status":"in_progress","output":[]}}),
        json!({"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","name":"tokenswitch_generate_image","id":"fc_123","call_id":"call_one","arguments":""}}),
        json!({"type":"response.function_call_arguments.delta","item_id":"fc_123","output_index":0,"delta":"private_fragment"}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":{"id":"resp_text","object":"response","status":"completed","model":"gpt-6.2-sol","output":[item],"tool_usage":{"image_gen":{"input_tokens":0,"output_tokens":0}},"usage":{"input_tokens":7,"output_tokens":5,"total_tokens":12}}})
    ].into_iter().map(|v|format!("data: {v}\n\n")).collect()
}

fn chat_image_incidents(state: &ServerState) -> Vec<Value> {
    crate::repository::server_sqlite::capability_context::incidents(
        &state.config_dir,
        "http://127.0.0.1:9",
        "codex-image-fixture",
        "hosted-image-share",
    )
    .unwrap()
}

async fn assert_chat_image_followup(state: &ServerState) {
    let response = codex_hosted_image_request(state, "/v1/responses",
        json!({"model":"gpt-6.3-astra","input":[{"role":"user","content":"say hello"}],"stream":false}), true).await;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let text = std::str::from_utf8(&body).unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("plain answer"), "{text}");
    assert!(chat_image_incidents(state).is_empty());
}

#[tokio::test]
async fn codex_chat_bridge_lite_executes_one_paid_stage_without_exposing_private_calls() {
    for stream in [false, true] {
        let upstream = codex_images_policy_upstream(StatusCode::OK, "bridge_fixture".into()).await;
        let state = codex_hosted_image_share(
            &format!("bridge-lite-{stream}"),
            upstream.endpoint.clone(),
            HostedImageAccess::AutoInject,
        )
        .await;
        if stream {
            state
                .mutate_shares_immediate(|shares| {
                    shares
                        .shares
                        .iter_mut()
                        .find(|s| s.id == "hosted-image-share")
                        .unwrap()
                        .user_grants
                        .get_mut("image-owner@example.test")
                        .unwrap()
                        .policy
                        .value_quota
                        .as_mut()
                        .unwrap()
                        .limit_usd_micros = "10000".into();
                })
                .await
                .unwrap();
        }
        let original = json!({"type":"additional_tools","role":"developer","tools":[{"type":"function","name":"shell","parameters":{"type":"object"}}]});
        let body = json!({"model":"gpt-6.2-sol","reasoning":{"effort":"max"},"stream":stream,
            "input":[original,{"type":"message","role":"user","content":"draw a blue moon"}]});
        let response = codex_hosted_image_request(&state, "/v1/responses", body, true).await;
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let wire = String::from_utf8(bytes.to_vec()).unwrap();
        assert_eq!(status, StatusCode::OK, "{wire}");
        assert!(
            !wire.contains("private_fragment")
                && !wire.contains("tokenswitch_generate_image")
                && !wire.contains("call_one"),
            "{wire}"
        );
        assert!(wire.contains(CODEX_IMAGES_POLICY_PNG), "{wire}");
        if stream {
            assert!(wire.contains("response.output_item.done"));
        }
        let report = state
            .value_quota_breakdown("hosted-image-share", "image-owner@example.test")
            .await
            .unwrap();
        let log = state.usage.read().await.logs.last().unwrap().clone();
        let summary = log.resolved_image_summary().unwrap();
        assert_eq!(summary.status, "completed", "{summary:?} {report}");
        assert_eq!(summary.execution_mode.as_deref(), Some("bridge"));
        assert_eq!(summary.output_count, Some(1));
        assert!(chat_image_incidents(&state).is_empty());
        assert_eq!(state.previous_response_cache_stats().current_entries, 0);
        let synced = crate::state::share_request_log_entry(&state, &log)
            .await
            .unwrap()
            .image_summary
            .unwrap();
        assert_eq!(synced.download_available, Some(true));
        assert_eq!(synced.chat_protocol.as_deref(), Some("lite"));
        assert_eq!(
            report["rows"][0]["confirmedPicos"],
            if stream {
                "10000000000"
            } else {
                "180020000000"
            },
            "{report}"
        );
        let path = format!("/v1/images/files/chat-{}", log.request_id);
        let mut req = axum::http::Request::get(&path);
        req.headers_mut().unwrap().extend(signed_share_request(
            "codex-image-fixture-control",
            "codex-image-fixture",
            "hosted-image-share",
            "hosted-image",
            "image-owner@example.test",
            "GET",
            &path,
            b"",
        ));
        let file = send_fixture_request(&state, req.body(Body::empty()).unwrap()).await;
        let status = file.status();
        let data = axum::body::to_bytes(file.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::OK, "{data:?}");
        assert_eq!(STANDARD.encode(data), CODEX_IMAGES_POLICY_PNG);
        let scope = crate::image_store::chat_scope(
            "hosted-image-share",
            "image-owner@example.test",
            &log.request_id,
        )
        .unwrap();
        assert!(state
            .chat_image(scope, crate::image_store::ImageCapabilityRead::Body)
            .await
            .unwrap()
            .is_some());
        for (s, u) in [
            ("hosted-image-share", "other@example.test"),
            ("other", "image-owner@example.test"),
        ] {
            let key = crate::image_store::chat_scope(s, u, &log.request_id).unwrap();
            assert!(state
                .chat_image(key, crate::image_store::ImageCapabilityRead::Body)
                .await
                .unwrap()
                .is_none());
        }
        let captures = upstream.captures.lock().unwrap();
        assert_eq!(captures.len(), 2);
        assert_eq!(captures[0].body["reasoning"]["effort"], "max");
        assert_eq!(
            captures[0].body["input"][0]["tools"][0]["name"],
            "tokenswitch_generate_image"
        );
        assert_eq!(captures[0].body["input"][1]["tools"], original["tools"]);
        assert!(captures[0]
            .headers
            .contains_key(CODEX_RESPONSES_LITE_HEADER));
        assert!(!captures[1]
            .headers
            .contains_key(CODEX_RESPONSES_LITE_HEADER));
        assert_eq!(
            captures[1].body["input"][0]["content"][0]["text"],
            "a blue moon"
        );
        assert_eq!(captures[1].body["tools"][0]["type"], "image_generation");
        assert!(captures[1].body["reasoning"].get("effort").is_none());
        assert!(captures[1].body.get("max_tool_calls").is_none());
        upstream.task.abort();
    }
}

#[tokio::test]
async fn codex_chat_bridge_lite_accepts_fragmented_large_image_and_settles_once() {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::ImageEncoder;

    // A valid 1024x1024 PNG whose Base64 spans the text decoder's 2 MiB cutoff.
    let mut png = Vec::new();
    PngEncoder::new_with_quality(
        &mut png,
        CompressionType::Uncompressed,
        FilterType::NoFilter,
    )
    .write_image(
        &vec![255; 1024 * 1024 * 2],
        1024,
        1024,
        image::ExtendedColorType::La8,
    )
    .unwrap();
    let encoded = STANDARD.encode(&png);
    assert!(encoded.len() > 2 * 1024 * 1024);
    let item = json!({"type":"image_generation_call","id":"ig_large","status":"completed",
        "output_format":"png","result":encoded});
    let driver = [
        json!({"type":"response.created","response":{"id":"resp_large","status":"in_progress"}}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":{"id":"resp_large","status":"completed",
            "output":[item],"usage":{"input_tokens":3,"output_tokens":5,"total_tokens":8}}}),
    ]
    .into_iter()
    .map(|event| format!("data: {event}\n\n"))
    .collect::<String>();
    let upstream = codex_images_policy_fixture(
        StatusCode::OK,
        "bridge_fixture".into(),
        None,
        Some(Bytes::from(driver)),
    )
    .await;
    let state = codex_hosted_image_share(
        "bridge-large",
        upstream.endpoint.clone(),
        HostedImageAccess::AutoInject,
    )
    .await;
    let body = json!({"model":"gpt-6.3-astra","reasoning":{"effort":"max"},"stream":true,
        "input":[{"role":"user","content":"draw a blue moon"}]});
    let response = codex_hosted_image_request(&state, "/v1/responses", body, true).await;
    assert_eq!(response.status(), StatusCode::OK);
    let wire = axum::body::to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap();
    let wire = std::str::from_utf8(&wire).unwrap();
    let log = state.usage.read().await.logs.last().unwrap().clone();
    let summary = log.resolved_image_summary().unwrap();
    assert_eq!(summary.status, "completed", "{summary:?}");
    assert_eq!(summary.output_count, Some(1));
    assert!(wire.contains(&encoded));
    assert!(!wire.contains("tokenswitch_generate_image"));
    let synced = crate::state::share_request_log_entry(&state, &log)
        .await
        .unwrap();
    assert_eq!(synced.image_summary.unwrap().download_available, Some(true));
    let path = format!("/v1/images/files/chat-{}", log.request_id);
    let mut download = axum::http::Request::get(&path);
    download.headers_mut().unwrap().extend(signed_share_request(
        "codex-image-fixture-control",
        "codex-image-fixture",
        "hosted-image-share",
        "hosted-image",
        "image-owner@example.test",
        "GET",
        &path,
        b"",
    ));
    let file = send_fixture_request(&state, download.body(Body::empty()).unwrap()).await;
    assert_eq!(file.status(), StatusCode::OK);
    let data = axum::body::to_bytes(file.into_body(), png.len())
        .await
        .unwrap();
    assert!(data.as_ref() == png.as_slice());
    let report = state
        .value_quota_breakdown("hosted-image-share", "image-owner@example.test")
        .await
        .unwrap();
    // Astra has 12 text tokens. Sol has 8 text tokens and one image.
    let rows = report["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for (model, amount) in [
        ("gpt-6.3-astra", "12000000"),
        ("gpt-6.2-sol", "180008000000"),
    ] {
        let row = rows.iter().find(|row| row["model"] == model).unwrap();
        assert_eq!(row["attempts"], 1);
        assert_eq!(row["confirmedPicos"], amount);
        assert_eq!(row["conservativePicos"], "0");
    }
    assert_eq!(report["status"]["usedPicos"], "180020000000");
    assert_chat_image_followup(&state).await;
    let captures = upstream.captures.lock().unwrap();
    assert_eq!(captures.len(), 3);
    assert_eq!(captures[0].body["model"], "gpt-6.3-astra");
    assert_eq!(captures[1].body["model"], "gpt-6.2-sol");
    assert_eq!(captures[2].body["model"], "gpt-6.3-astra");
    upstream.task.abort();
}

#[tokio::test]
async fn codex_chat_bridge_capability_rechecks_only_proven_legacy_image_echoes() {
    use crate::repository::server_sqlite;
    for case in [
        "verified",
        "foreign_binding",
        "foreign_scope",
        "no_grant",
        "no_receipt",
        "pending_stage",
        "wrong_window",
        "extra_image",
        "wrong_result",
        "other_incident",
    ] {
        let upstream = codex_images_policy_upstream(StatusCode::OK, "bridge_fixture".into()).await;
        let state = codex_hosted_image_share(
            &format!("bridge-legacy-{case}"),
            upstream.endpoint.clone(),
            HostedImageAccess::AutoInject,
        )
        .await;
        let response = codex_hosted_image_request(
            &state,
            "/v1/responses",
            json!({"model":"gpt-6.3-astra","input":"draw a moon","stream":true}),
            true,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let mut log = state.usage.read().await.logs.last().unwrap().clone();
        assert!(chat_image_incidents(&state).is_empty());
        if matches!(case, "extra_image" | "wrong_result") {
            let usage = log.value_resources.as_mut().unwrap();
            if case == "extra_image" {
                usage.quantities.insert("image.output".into(), 2);
            } else {
                usage
                    .codex_receipt
                    .as_mut()
                    .unwrap()
                    .image_result
                    .as_mut()
                    .unwrap()
                    .bytes += 1;
            }
            log.usage_revision += 1;
            server_sqlite::upsert_usage_log(&state.config_dir, &log, None, None).unwrap();
            assert_eq!(
                chat_image_incidents(&state)[0]["resource"],
                "image.output",
                "{case}"
            );
            upstream.task.abort();
            continue;
        }
        let db =
            rusqlite::Connection::open(server_sqlite::database_path(&state.config_dir)).unwrap();
        // Recreate the old Client's incident, without changing the paid request.
        db.execute(
            "DELETE FROM meta WHERE key='codex_chat_image_review_v1'",
            [],
        )
        .unwrap();
        assert_eq!(db.execute(
            "INSERT INTO share_capability_incidents
             SELECT scope,binding,request_id,'image.output',?1 FROM share_capability_admissions WHERE attempt=1",
            [log.created_at_ms as i64]).unwrap(), 1);
        match case {
            "foreign_binding" => db.execute("UPDATE share_capability_admissions SET binding='other' WHERE attempt=?1", [u32::MAX]).unwrap(),
            "foreign_scope" => db.execute("UPDATE share_capability_admissions SET scope=json_set(scope,'$[3]','other@example.test') WHERE attempt=?1", [u32::MAX]).unwrap(),
            "no_grant" => db.execute("UPDATE share_capability_admissions SET plan_json=json_remove(plan_json,'$.operations') WHERE attempt=?1", [u32::MAX]).unwrap(),
            "no_receipt" => db.execute("DELETE FROM value_quota_revisions WHERE attempt_id=?1", [u32::MAX.to_string()]).unwrap(),
            "pending_stage" => db.execute("UPDATE value_quota_attempts SET metering_status='pending' WHERE attempt_id=?1", [u32::MAX.to_string()]).unwrap(),
            "wrong_window" => db.execute("UPDATE value_quota_attempts SET window_id='other' WHERE attempt_id=?1", [u32::MAX.to_string()]).unwrap(),
            "other_incident" => db.execute("INSERT INTO share_capability_incidents SELECT scope,binding,request_id,'tool.web_search',detected_at_ms FROM share_capability_incidents", []).unwrap(),
            _ => 0,
        };
        assert!(!chat_image_incidents(&state).is_empty());
        let before: i64 = db
            .query_row(
                "SELECT sum(usage_picos) FROM value_quota_attempts",
                [],
                |row| row.get(0),
            )
            .unwrap();
        server_sqlite::load_runtime(&state.config_dir).unwrap();
        server_sqlite::load_runtime(&state.config_dir).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT sum(usage_picos) FROM value_quota_attempts",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            before
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM share_capability_incidents WHERE resource='image.output'",
                [],
                |row| row.get::<_, u32>(0)
            )
            .unwrap(),
            1
        );
        let active = chat_image_incidents(&state);
        if case == "verified" {
            assert!(active.is_empty(), "{active:?}");
            let saved: String = db
                .query_row(
                    "SELECT plan_json FROM share_capability_contexts WHERE response_id='resp_text'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            let context: crate::domain::usage::value_pricing::ResourcePlan =
                serde_json::from_str(&saved).unwrap();
            assert!(context.operations.is_empty() && context.quantities.is_empty());
            server_sqlite::upsert_usage_log(&state.config_dir, &log, None, None).unwrap();
            assert_chat_image_followup(&state).await;
            // A new genuine violation in a revision of the same request wins.
            log.usage_revision += 1;
            log.value_resources
                .as_mut()
                .unwrap()
                .codex_receipt
                .as_mut()
                .unwrap()
                .image_tokens = Some((1, 0));
            server_sqlite::upsert_usage_log(&state.config_dir, &log, None, None).unwrap();
            server_sqlite::load_runtime(&state.config_dir).unwrap();
            assert_eq!(chat_image_incidents(&state).len(), 1);
        } else {
            assert_eq!(active.len(), 1, "{case}: {active:?}");
            assert_eq!(
                active[0]["resource"],
                if case == "other_incident" {
                    "tool.web_search"
                } else {
                    "image.output"
                }
            );
            let response = codex_hosted_image_request(
                &state,
                "/v1/responses",
                json!({"model":"gpt-6.3-astra","input":"hello"}),
                true,
            )
            .await;
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{case}");
            let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap();
            assert!(
                std::str::from_utf8(&body)
                    .unwrap()
                    .contains("CAPABILITY_EXECUTION_QUARANTINED"),
                "{case}"
            );
            assert_eq!(upstream.captures.lock().unwrap().len(), 2);
        }
        upstream.task.abort();
    }
}

// Opt-in offline smoke test. The CLI is given a clean home and a fake API
// token. Both the Share ingress and the upstream are local test fixtures.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires python3 and a local official Codex CLI in TOKENSWITCH_TEST_CODEX"]
async fn codex_chat_bridge_stock_cli_lite() {
    for (model, effort, sandbox) in [
        ("gpt-6.2-sol", "max", "workspace-write"),
        ("gpt-6.3-astra", "medium", "workspace-write"),
        ("gpt-6.3-astra", "medium", "read-only"),
    ] {
        let discover = model == "gpt-6.3-astra" && sandbox == "workspace-write";
        let fixture = if discover {
            "bridge_local_copy"
        } else {
            "bridge_fixture"
        };
        let upstream = codex_images_policy_upstream(StatusCode::OK, fixture.into()).await;
        let state = codex_hosted_image_share(
            &format!("stock-cli-{effort}-{sandbox}"),
            upstream.endpoint.clone(),
            HostedImageAccess::AutoInject,
        )
        .await;
        let dir = state.config_dir.join("test-cli-home");
        std::fs::create_dir_all(&dir).unwrap();
        if discover {
            // The simulated upstream below asks the *test* CLI to copy its
            // own one-pixel fixture. No model commands exist in the proxy.
            std::fs::write(dir.join("fixture_copy.py"), r#"import base64, hashlib, json, os, pathlib, time, uuid
cwd = pathlib.Path.cwd()
assert cwd == pathlib.Path(os.environ["CODEX_HOME"]).resolve()
thread = uuid.UUID(os.environ["CODEX_THREAD_ID"])
for _ in range(30):
    files = list(cwd.glob(f"sessions/*/*/*/rollout-*-{thread}.jsonl"))
    if len(files) == 1:
        rows = map(json.loads, files[0].read_text().splitlines())
        images = [v["payload"] for v in rows if v["type"] == "response_item" and
                  v["payload"]["type"] == "image_generation_call" and v["payload"]["status"] == "completed"]
        if images:
            break
    time.sleep(0.1)
else:
    raise RuntimeError("Missing completed test image")
image, = images
target = cwd / ("image-" + uuid.UUID(image["id"].removeprefix("ig_")).hex[:12] + ".png")
with target.open("xb") as f:
    f.write(base64.b64decode(image["result"], validate=True))
data = target.read_bytes()
print(json.dumps(dict(path=str(target), bytes=len(data), sha256=hashlib.sha256(data).hexdigest())))
"#).unwrap();
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        std::fs::write(
            dir.join("config.toml"),
            format!(
                r#"
model = "{model}"
model_reasoning_effort = "{effort}"
model_provider = "tokenswitch"
check_for_update_on_startup = false
[model_providers.tokenswitch]
name = "Share local test"
base_url = "http://{addr}/v1"
wire_api = "responses"
env_key = "TOKENSWITCH_API_KEY"
request_max_retries = 0
stream_max_retries = 0
"#
            ),
        )
        .unwrap();
        let client = state.clone();
        let app = axum::Router::new().route(
            "/v1/responses",
            axum::routing::post(move |headers: HeaderMap, body: Bytes| {
                let client = client.clone();
                async move {
                    let lite = headers
                        .get(CODEX_RESPONSES_LITE_HEADER)
                        .is_some_and(|v| v == "true");
                    let body: Value = serde_json::from_slice(&body).unwrap();
                    codex_image_request_with_headers(&client, "/v1/responses", body, lite, &headers)
                        .await
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let cli = std::env::var("TOKENSWITCH_TEST_CODEX").unwrap();
        let output = tokio::time::timeout(
            Duration::from_secs(50),
            tokio::process::Command::new(cli)
                .env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("HOME", &dir)
                .env("CODEX_HOME", &dir)
                .env("TOKENSWITCH_API_KEY", "local-fixture")
                .env("HTTPS_PROXY", "http://127.0.0.1:9")
                .env("NO_PROXY", "127.0.0.1")
                .current_dir(&dir)
                .kill_on_drop(true)
                .args([
                    "exec",
                    "--json",
                    "--output-last-message",
                    "result.txt",
                    "--skip-git-repo-check",
                    "--sandbox",
                    sandbox,
                    "Please generate an image of a blue moon.",
                ])
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(chat_image_incidents(&state).is_empty());
        server.abort();
        upstream.task.abort();
        let captures = upstream.captures.lock().unwrap();
        assert!(
            output.status.success()
                && stdout.contains("图片已生成")
                && !stdout.contains("tokenswitch_generate_image"),
            "model={model} calls={} {stdout} {stderr}",
            captures.len()
        );
        let save = sandbox == "workspace-write";
        assert_eq!(
            captures.len(),
            2 + usize::from(save) + 2 * usize::from(discover),
            "{stdout}"
        );
        if discover {
            let resumed = captures[3].body["input"].to_string();
            assert!(resumed.contains("custom_tool_call_output"));
            assert!(resumed.contains("Local file delivery is still pending"));
            assert!(!resumed.contains("Router 的 Share"));
            assert!(!stdout.contains("本地保存未核验"));
            let done = captures[4].body["input"].to_string();
            assert!(done.contains("read-back report below"), "{stdout}");
            assert!(!done.contains("CODEX_THREAD_ID"));
            assert!(!done.contains("Local file delivery is still pending"));
            let images = std::fs::read_dir(&dir)
                .unwrap()
                .filter_map(|p| {
                    let p = p.unwrap().path();
                    (p.extension()?.to_str()? == "png").then_some(p)
                })
                .collect::<Vec<_>>();
            assert_eq!(images.len(), 1);
            assert!(resumed.contains(images[0].file_name().unwrap().to_str().unwrap()));
            assert_eq!(
                STANDARD.encode(std::fs::read(&images[0]).unwrap()),
                CODEX_IMAGES_POLICY_PNG
            );
        }
        if save {
            let continuation = captures[2].body.to_string();
            assert!(continuation.contains("CODEX_THREAD_ID"));
            assert!(continuation.contains("Local file delivery is still pending"));
            assert!(!continuation.contains("Router 的 Share"));
            assert!(!stdout.contains("本地保存未执行"), "{stdout}");
            assert_eq!(
                std::fs::read_to_string(dir.join("result.txt"))
                    .unwrap()
                    .trim(),
                "plain answer"
            );
            verify_cli_rollout_image(&dir, &stdout, &continuation);
            assert!(!continuation.contains(CODEX_IMAGES_POLICY_PNG));
            assert!(!continuation.contains("tokenswitch_generate_image"));
            assert!(stdout.contains("plain answer"), "{stdout}");
            assert_eq!(stdout.matches("turn.started").count(), 1);
        }
        assert_eq!(captures[0].body["model"], model);
        assert_eq!(captures[0].body["reasoning"]["effort"], effort);
        assert!(captures[0]
            .headers
            .contains_key(CODEX_RESPONSES_LITE_HEADER));
        assert_eq!(
            captures[0].body["input"][0]["tools"][0]["name"],
            "tokenswitch_generate_image"
        );
        assert_eq!(captures[1].body["model"], "gpt-6.2-sol");
        assert!(captures[1].body["reasoning"].get("effort").is_none());
    }
}

// Read only the isolated fixture's current thread, never the developer's real
// Codex home.
fn verify_cli_rollout_image(home: &std::path::Path, stdout: &str, continuation: &str) {
    use sha2::{Digest, Sha256};
    let thread = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|v| v["type"] == "thread.started")
        .unwrap()["thread_id"]
        .as_str()
        .unwrap()
        .to_owned();
    fn children(path: std::path::PathBuf) -> impl Iterator<Item = std::path::PathBuf> {
        std::fs::read_dir(path).unwrap().map(|f| f.unwrap().path())
    }
    let suffix = format!("-{thread}.jsonl");
    let file = children(home.join("sessions"))
        .flat_map(children)
        .flat_map(children)
        .flat_map(children)
        .find(|p| p.to_string_lossy().ends_with(&suffix))
        .unwrap();
    let rollout = std::fs::read_to_string(file).unwrap();
    let images = rollout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|v| {
            v["type"] == "response_item"
                && v["payload"]["type"] == "image_generation_call"
                && v["payload"]["status"] == "completed"
        })
        .collect::<Vec<_>>();
    assert_eq!(images.len(), 1);
    let image = &images[0]["payload"];
    let data = STANDARD.decode(image["result"].as_str().unwrap()).unwrap();
    assert_eq!(STANDARD.encode(&data), CODEX_IMAGES_POLICY_PNG);
    assert!(continuation.contains(image["id"].as_str().unwrap()));
    assert!(continuation.contains(&hex::encode(Sha256::digest(data))));
}

#[tokio::test]
async fn codex_chat_bridge_unverified_chat_and_responses_handle_text_and_failure() {
    for (path, lite, mode) in [
        ("/v1/chat/completions", false, "bridge_fixture"),
        ("/v1/responses", false, "bridge_fixture"),
        ("/v1/responses", true, "failed"),
        ("/v1/responses", true, "text"),
    ] {
        let payload = match mode {
            "text" => format!(
                "data: {}\n\n",
                json!({"type":"response.completed","response":{"id":"resp","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"plain answer"}]}],"usage":{"input_tokens":7,"output_tokens":5}}})
            ),
            "failed" => chat_bridge_fixture(),
            _ => mode.to_owned(),
        };
        let upstream = codex_images_policy_upstream(StatusCode::OK, payload).await;
        let chat = path.ends_with("completions");
        let state = codex_hosted_image_share(
            &format!("bridge-{mode}-{chat}"),
            upstream.endpoint.clone(),
            HostedImageAccess::AutoInject,
        )
        .await;
        let mut request = json!({"model":"gpt-6.2-sol","stream":false});
        request[if chat { "messages" } else { "input" }] =
            json!([{"role":"user","content":"hello"}]);
        let resp = codex_hosted_image_request(&state, path, request, lite).await;
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let output = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(!output.contains("tokenswitch_generate_image"), "{output}");
        let log = state.usage.read().await.logs.last().unwrap().clone();
        if mode == "text" {
            assert!(
                output.contains("plain answer") && !log.has_observed_image(),
                "{output}"
            );
        } else if mode == "failed" {
            assert!(output.contains("图片生成未完成"), "{output}");
            assert_eq!(log.resolved_image_summary().unwrap().status, "failed");
        } else {
            let document: Value = serde_json::from_str(&output).unwrap();
            if chat {
                let uri = document
                    .pointer("/choices/0/message/images/0/image_url/url")
                    .and_then(Value::as_str)
                    .unwrap();
                assert_eq!(
                    uri,
                    format!("data:image/png;base64,{CODEX_IMAGES_POLICY_PNG}")
                );
            } else {
                assert_eq!(document["output"][0]["result"], CODEX_IMAGES_POLICY_PNG);
            }
            assert_eq!(log.resolved_image_summary().unwrap().status, "completed");
            assert!(chat_image_incidents(&state).is_empty());
        }
        assert_eq!(
            upstream.captures.lock().unwrap().len(),
            if mode == "text" { 1 } else { 2 }
        );
        upstream.task.abort();
    }
}

#[tokio::test]
async fn codex_chat_bridge_preserves_caller_tool_continuations() {
    for stream in [false, true] {
        let item = json!({"type":"function_call","id":"fc_shell","call_id":"call_shell",
            "status":"completed","name":"shell","arguments":"{}"});
        let payload = [
            json!({"type":"response.output_item.done","output_index":0,"item":item}),
            json!({"type":"response.completed","response":{"id":"resp_shell","object":"response",
                "status":"completed","model":"gpt-6.2-sol","output":[item],
                "usage":{"input_tokens":7,"output_tokens":5,"total_tokens":12}}}),
        ]
        .into_iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect();
        let upstream = codex_images_policy_upstream(StatusCode::OK, payload).await;
        let state = codex_hosted_image_share(
            &format!("bridge-shell-{stream}"),
            upstream.endpoint.clone(),
            HostedImageAccess::AutoInject,
        )
        .await;
        for body in [
            json!({"input":[{"role":"user","content":"list files"}]}),
            json!({"previous_response_id":"resp_shell","input":[
                {"type":"function_call_output","call_id":"call_shell","output":"README.md"}
            ]}),
        ] {
            let mut request = body;
            request["model"] = json!("gpt-6.2-sol");
            request["stream"] = json!(stream);
            request["parallel_tool_calls"] = json!(true);
            request["tools"] =
                json!([{"type":"function","name":"shell","parameters":{"type":"object"}}]);
            let response =
                codex_hosted_image_request(&state, "/v1/responses", request, false).await;
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap();
            let wire = String::from_utf8_lossy(&bytes);
            assert_eq!(status, StatusCode::OK, "{wire}");
            assert!(
                wire.contains("call_shell") && !wire.contains("tokenswitch_generate_image"),
                "{wire}"
            );
            assert_eq!(state.previous_response_cache_stats().current_entries, 1);
        }
        let captures = upstream.captures.lock().unwrap();
        assert_eq!(captures.len(), 2);
        assert_eq!(captures[0].body["parallel_tool_calls"], true);
        assert_eq!(
            captures[0].body["tools"][1]["name"],
            "tokenswitch_generate_image"
        );
        let next = &captures[1].body;
        assert_eq!(next["input"][0]["name"], "shell");
        assert_eq!(next["input"][1]["type"], "function_call_output");
        assert!(!next.to_string().contains("tokenswitch_generate_image"));
        upstream.task.abort();
    }
}

#[tokio::test]
async fn codex_chat_bridge_signed_websocket_lite_returns_standard_events() {
    run_codex_image_socket(SocketDelivery::Standard).await;
}

#[tokio::test]
async fn codex_chat_bridge_image_save_socket_resumes_empty_delta() {
    run_codex_image_socket(SocketDelivery::Resume).await;
}

#[tokio::test]
async fn codex_chat_bridge_image_save_socket_keeps_task_across_real_tool_parent() {
    run_codex_image_socket(SocketDelivery::Discovery).await;
}

#[tokio::test]
async fn codex_chat_bridge_image_save_socket_respects_revoked_parent_access() {
    run_codex_image_socket(SocketDelivery::Revoked).await;
}

#[tokio::test]
async fn codex_ws_turn_offered_tool_then_image_then_private_save() {
    run_codex_image_socket(SocketDelivery::SignedPost).await;
}

enum SocketDelivery {
    SignedPost,
    Standard,
    Resume,
    Discovery,
    Revoked,
}

async fn check_signed_image_turns(
    state: &ServerState,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Value>,
) {
    let cli = image_save_cli_headers("workspace-write");
    let meta: Value = serde_json::from_slice(cli["x-codex-turn-metadata"].as_bytes()).unwrap();
    let submit = |n: u64, input: Value, parent: Option<&str>| {
        let mut headers = test_share_headers("hosted-image-share");
        headers.extend(cli.clone());
        let id = session_identity("private_image", n);
        headers.insert(
            "x-tokenswitch-user-email",
            "image-owner@example.test".parse().unwrap(),
        );
        headers.insert("x-tokenswitch-request-id", id.request.parse().unwrap());
        headers.insert("x-tokenswitch-responses-websocket", "1".parse().unwrap());
        let mut request = json!({
            "model":"gpt-6.2-sol","stream":true,"input":input,"reasoning":{"effort":"max"},
            "tools":[{"type":"function","name":"exec_command","parameters":{"type":"object","properties":{}}}],
            "client_metadata":{"x-codex-turn-metadata":meta.to_string(),"turn_id":meta["turn_id"]}
        });
        if let Some(parent) = parent {
            request["previous_response_id"] = json!(parent);
        }
        codex_session::SIGNED.scope(
            id,
            forward_codex_responses(
                state.clone(),
                headers,
                Bytes::from(request.to_string()),
                None,
            ),
        )
    };
    let plain = submit(1, json!([{"role":"user","content":"Hello"}]), None)
        .await
        .unwrap();
    assert_eq!(
        plain
            .extensions()
            .get::<codex_ws_turn::Transfer>()
            .unwrap()
            .0,
        "ws_new"
    );
    let events = post_events(plain).await;
    assert_eq!(events.last().unwrap()["response"]["id"], "resp_plain");
    assert!(rx.try_recv().unwrap()["tools"]
        .to_string()
        .contains("tokenswitch_generate_image"));
    let image = submit(
        2,
        json!([image_save_body()["input"][1]]),
        Some("resp_plain"),
    )
    .await
    .unwrap();
    assert_eq!(
        image
            .extensions()
            .get::<codex_ws_turn::Transfer>()
            .unwrap()
            .0,
        "ws_delta"
    );
    let events = post_events(image).await;
    let delta = rx.try_recv().unwrap();
    assert_eq!(delta["previous_response_id"], "resp_plain");
    assert!(delta["max_tool_calls"].as_u64().is_some_and(|n| n > 0));
    assert!(delta["tools"]
        .to_string()
        .contains("tokenswitch_generate_image"));
    assert_eq!(delta["input"].as_array().unwrap().len(), 1);
    let terminal = events.last().unwrap();
    assert_eq!(terminal["response"]["end_turn"], false, "{terminal}");
    assert_eq!(terminal["response"]["id"], "resp_text");
    assert_eq!(
        events
            .iter()
            .filter(|v| v["type"] == "response.output_item.done"
                && v["item"]["type"] == "image_generation_call")
            .count(),
        1
    );
    assert_eq!(
        rx.try_recv().unwrap()["tools"][0]["type"],
        "image_generation"
    );
    let saved = submit(3, json!([]), Some("resp_text")).await.unwrap();
    let events = post_events(saved).await;
    assert_eq!(events.last().unwrap()["response"]["id"], "resp_saved");
    let follow = rx.try_recv().unwrap();
    assert!(follow.get("previous_response_id").is_none());
    assert!(follow.to_string().contains("CODEX_THREAD_ID"));
    assert!(follow.to_string().contains("./moon.png"));
    assert!(!follow.to_string().contains("tokenswitch_generate_image"));
    assert!(!follow.to_string().contains(CODEX_IMAGES_POLICY_PNG));
    let duplicate = submit(4, json!([]), Some("resp_text")).await.unwrap_err();
    assert_eq!(duplicate.error_code(), "previous_response_not_found");
    assert!(rx.try_recv().is_err());
    assert!(chat_image_incidents(state).is_empty());
    assert!(!state.share_in_flight.has_in_flight("hosted-image-share"));
}

async fn run_codex_image_socket(delivery: SocketDelivery) {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let signed = matches!(delivery, SocketDelivery::SignedPost);
    let save = !matches!(delivery, SocketDelivery::Standard);
    let discovery = matches!(delivery, SocketDelivery::Discovery);
    let revoke = matches!(delivery, SocketDelivery::Revoked);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let send = tx.clone();
    let route = axum::routing::get(move |ws: WebSocketUpgrade| {
        let sender = send.clone();
        async move {
            ws.on_upgrade(move |mut socket| async move {
                while let Some(Ok(message)) = socket.next().await {
                    let Ok(v)=serde_json::from_slice::<Value>(&message.into_data()) else{break};
                    let plain = signed && v["input"][0]["content"] == "Hello";
                    let gen = !plain && v.to_string().contains("tokenswitch_generate_image");
                    let id = if v["generate"] == false { "resp_warm" } else if plain { "resp_plain" } else { "resp_saved" };
                    let probe=discovery && id=="resp_saved" && !v.to_string().contains("custom_tool_call_output");
                    sender.send(v).unwrap();
                    let payload=if gen{chat_bridge_fixture()}else if probe {image_tool_fixture(false)}else if id=="resp_saved" {
                        let text=json!({"id":"msg_ws","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"plain answer"}]});
                        [
                            json!({"type":"response.created","response":{"id":id,"status":"in_progress","output":[]}}),
                            json!({"type":"response.output_item.done","output_index":0,"item":text}),
                            json!({"type":"response.completed","response":{"id":id,"object":"response","status":"completed","model":"gpt-6.2-sol","output":[],"usage":{"input_tokens":7,"output_tokens":5,"total_tokens":12}}})
                        ].into_iter().map(|v|format!("data: {v}\n\n")).collect()
                    }else{
                        [
                            json!({"type":"response.created","response":{"id":id,"status":"in_progress","output":[]}}),
                            json!({"type":"response.completed","response":{"id":id,"object":"response","status":"completed","model":"gpt-6.2-sol","output":[],"usage":{"input_tokens":7,"output_tokens":5,"total_tokens":12}}})
                        ].into_iter().map(|v|format!("data: {v}\n\n")).collect()
                    };
                    for line in payload
                        .lines()
                        .filter_map(|s| s.strip_prefix("data: "))
                    {
                        if socket.send(AxumWsMessage::Text(line.into())).await.is_err() {
                            break;
                        }
                    }
                }
            })
        }
    })
    .post(move |body: Bytes| {
        let sender = tx.clone();
        async move {
            let v: Value = serde_json::from_slice(&body).unwrap();
            sender.send(v).unwrap();
            (
                [(CONTENT_TYPE, "text/event-stream")],
                codex_images_policy_response(),
            )
        }
    });
    let app = axum::Router::new().route("/v1/responses", route);
    let upstream = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = codex_hosted_image_share_with_transport(
        match delivery {
            SocketDelivery::SignedPost => "bridge-ws-signed-post",
            SocketDelivery::Standard => "bridge-ws",
            SocketDelivery::Resume => "bridge-ws-save",
            SocketDelivery::Discovery => "bridge-ws-discovery",
            SocketDelivery::Revoked => "bridge-ws-revoked",
        },
        endpoint,
        HostedImageAccess::AutoInject,
        signed,
    )
    .await;
    if signed {
        check_signed_image_turns(&state, &mut rx).await;
        upstream.abort();
        return;
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/v1/responses", listener.local_addr().unwrap());
    let app = fixture_app_router(&state);
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut req = url.into_client_request().unwrap();
    req.headers_mut().extend(signed_share_request(
        "codex-image-fixture-control",
        "codex-image-fixture",
        "hosted-image-share",
        "hosted-image",
        "image-owner@example.test",
        "GET",
        "/v1/responses",
        b"",
    ));
    let cli = image_save_cli_headers("workspace-write");
    if save {
        req.headers_mut().extend(cli.clone());
    }
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    let mut body = json!({"type":"response.create","model":"gpt-6.2-sol","input":[{"role":"user","content":"moon"}],"reasoning":{"effort":"max"},"client_metadata":{(CODEX_RESPONSES_LITE_WS_METADATA):"true"}});
    if save {
        let meta: Value = serde_json::from_slice(cli["x-codex-turn-metadata"].as_bytes()).unwrap();
        body["input"] = image_save_body()["input"].take();
        body["client_metadata"]["x-codex-turn-metadata"] = json!(meta.to_string());
        body["client_metadata"]["turn_id"] = meta["turn_id"].clone();
        let mut warm = body.clone();
        warm["generate"] = json!(false);
        warm["input"] = json!([]);
        ws.send(TungsteniteMessage::Text(warm.to_string()))
            .await
            .unwrap();
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let v: Value = serde_json::from_slice(&frame.into_data()).unwrap();
            assert!(v["type"] != "error", "{v}");
            if v["type"] == "response.completed" {
                break;
            }
        }
        assert_eq!(rx.try_recv().unwrap()["generate"], false);
        body["previous_response_id"] = json!("resp_warm");
    }
    ws.send(TungsteniteMessage::Text(body.to_string()))
        .await
        .unwrap();
    let mut images = 0;
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let TungsteniteMessage::Text(s) = msg else {
            continue;
        };
        assert!(
            !s.contains("tokenswitch_generate_image") && !s.contains("private_fragment"),
            "{s}"
        );
        let event: Value = serde_json::from_str(&s).unwrap();
        assert!(
            event["type"] != "error" && event["type"] != "response.failed",
            "{s}"
        );
        if event["type"] == "response.output_item.done"
            && event["item"]["type"] == "image_generation_call"
        {
            images += 1;
            assert_eq!(event["item"]["result"], CODEX_IMAGES_POLICY_PNG);
        }
        if event["type"] == "response.completed" {
            assert_eq!(images, 1, "{s}");
            assert_eq!(event["response"]["end_turn"] == false, save, "{s}");
            break;
        }
    }
    if save {
        if revoke {
            state
                .mutate_shares_immediate(|shares| {
                    shares.shares[0].previous_response_cache_enabled = false;
                })
                .await
                .unwrap();
        }
        body["input"] = json!([]);
        body["previous_response_id"] = json!("resp_text");
        ws.send(TungsteniteMessage::Text(body.to_string()))
            .await
            .unwrap();
        let mut returned = false;
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let v: Value = serde_json::from_slice(&frame.into_data()).unwrap();
            if revoke {
                assert_eq!(v["type"], "error", "{v}");
                assert!(v.to_string().contains("previous_response"), "{v}");
                break;
            }
            assert!(
                v["type"] != "error" && v["type"] != "response.failed",
                "{v}"
            );
            if v["type"] == "response.completed" {
                if discovery && !returned {
                    assert_eq!(v["response"]["id"], "resp_probe");
                    assert_eq!(v["response"]["output"][0]["type"], "custom_tool_call");
                    body["previous_response_id"] = json!("resp_probe");
                    body["input"] = json!([image_tool_listing()]);
                    ws.send(TungsteniteMessage::Text(body.to_string()))
                        .await
                        .unwrap();
                    returned = true;
                    continue;
                }
                assert_eq!(v["response"]["id"], "resp_saved");
                assert_eq!(
                    v["response"]["output"][0]["content"][0]["text"],
                    "plain answer"
                );
                assert!(
                    v["response"]["output"][1]
                        .to_string()
                        .contains(if discovery {
                            "本地保存未核验"
                        } else {
                            "本地保存未执行"
                        }),
                    "{v}"
                );
                break;
            }
        }
    }
    ws.close(None).await.unwrap();
    let wire = rx.try_recv().unwrap();
    assert_eq!(
        wire["input"][0]["tools"][0]["name"],
        "tokenswitch_generate_image"
    );
    assert_eq!(
        wire["client_metadata"][CODEX_RESPONSES_LITE_WS_METADATA],
        "true"
    );
    assert_eq!(
        rx.try_recv().unwrap()["tools"][0]["type"],
        "image_generation"
    );
    if save && !revoke {
        let follow = rx.try_recv().unwrap();
        assert!(follow.get("previous_response_id").is_none());
        assert!(follow.to_string().contains("CODEX_THREAD_ID"));
        assert!(follow.to_string().contains("./moon.png"));
        assert!(!follow.to_string().contains("tokenswitch_generate_image"));
        assert!(!follow.to_string().contains(CODEX_IMAGES_POLICY_PNG));
        if discovery {
            let resumed = rx.try_recv().unwrap();
            let context = resumed["input"].to_string();
            assert_eq!(context.matches("CODEX_THREAD_ID").count(), 1, "{context}");
            assert_eq!(context.matches("./moon.png").count(), 1);
            assert_eq!(context.matches("call_probe").count(), 2);
            assert!(!context.contains("tokenswitch_generate_image"));
            assert!(!context.contains(CODEX_IMAGES_POLICY_PNG));
            assert!(!context.contains("下载原图"));
        }
        assert!(chat_image_incidents(&state).is_empty());
        assert!(rx.try_recv().is_err());
        upstream.abort();
        server.abort();
        return;
    }
    assert!(rx.try_recv().is_err());
    if revoke {
        assert!(chat_image_incidents(&state).is_empty());
        upstream.abort();
        server.abort();
        return;
    }
    let report = state
        .value_quota_breakdown("hosted-image-share", "image-owner@example.test")
        .await
        .unwrap();
    let log = state.usage.read().await.logs.last().unwrap().clone();
    let summary = log.resolved_image_summary().unwrap();
    assert_eq!(summary.transport, "ws");
    assert_eq!(summary.status, "completed");
    assert!(chat_image_incidents(&state).is_empty());
    assert_eq!(
        report["rows"][0]["confirmedPicos"], "180020000000",
        "{report}"
    );
    upstream.abort();
    server.abort();
}

fn image_tool_fixture(copy: bool) -> String {
    let (id, input) = if copy {
        (
            "copy",
            "text(await tools.exec_command({cmd:\"python3 -I fixture_copy.py\",login:false}))\n",
        )
    } else {
        ("probe", "text(ALL_TOOLS.map(t=>t.name))\n")
    };
    let response = format!("resp_{id}");
    let call = json!({"id":format!("ctc_{id}"),"type":"custom_tool_call","status":"completed",
        "name":"exec","call_id":format!("call_{id}"),"input":input});
    let mut added = call.clone();
    added["status"] = json!("in_progress");
    added["input"] = json!("");
    [
        json!({"type":"response.created","response":{"id":response,"status":"in_progress","output":[]}}),
        json!({"type":"response.output_item.added","output_index":0,"item":added}),
        json!({"type":"response.custom_tool_call_input.delta","output_index":0,"item_id":call["id"],"delta":input}),
        json!({"type":"response.custom_tool_call_input.done","output_index":0,"item_id":call["id"],"input":input}),
        json!({"type":"response.output_item.done","output_index":0,"item":call}),
        json!({"type":"response.completed","response":{"id":response,"status":"completed","output":[call],
            "usage":{"input_tokens":7,"output_tokens":5,"total_tokens":12}}})
    ].into_iter().map(|v|format!("data: {v}\n\n")).collect()
}

fn image_tool_listing() -> Value {
    json!({"type":"custom_tool_call_output","call_id":"call_probe","id":"ctco_probe",
        "output":[{"type":"input_text","text":"Script completed\nWall time 0.0 seconds\nOutput:\n"},
                  {"type":"input_text","text":"[\"apply_patch\",\"exec_command\",\"view_image\"]"}]})
}

fn image_save_cli_headers(sandbox: &str) -> HeaderMap {
    let thread = uuid::Uuid::new_v4().to_string();
    let meta = json!({"session_id":thread, "thread_id":thread, "turn_id":uuid::Uuid::new_v4().to_string(),
        "thread_source":"user","turn_trigger":"user","request_kind":"turn","sandbox_mode":sandbox});
    let mut headers = HeaderMap::new();
    headers.insert(
        "user-agent",
        "codex-tui/0.177.4 (Ubuntu 22.4.0; x86_64) terminal"
            .parse()
            .unwrap(),
    );
    headers.insert("originator", "codex-tui".parse().unwrap());
    headers.insert("session-id", thread.parse().unwrap());
    headers.insert("thread-id", thread.parse().unwrap());
    headers.insert("x-codex-turn-metadata", meta.to_string().parse().unwrap());
    headers
}

fn image_save_body() -> Value {
    json!({"model":"gpt-6.3-astra","stream":true,"reasoning":{"effort":"medium"},
        "input":[{"type":"additional_tools","role":"developer","tools":[{"type":"namespace","name":"functions",
        "tools":[{"type":"custom","name":"exec","description":"Supports tools.exec_command"}]}]},
        {"type":"message","role":"user","content":[{"type":"input_text","text":"Draw a moon and save it to ./moon.png"}]}]})
}

async fn image_save_turn(
    state: &ServerState,
    mut body: Value,
    headers: &HeaderMap,
    lite: bool,
) -> Value {
    if !lite {
        let tools = body["input"].as_array_mut().unwrap().remove(0);
        body["tools"] = tools["tools"].clone();
    }
    let response =
        codex_image_request_with_headers(state, "/v1/responses", body, lite, headers).await;
    let status = response.status();
    let wire = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let text = std::str::from_utf8(&wire).unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains("tokenswitch_generate_image"));
    text.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.strip_prefix("data:")?).ok())
        .find(|v| v["type"] == "response.completed")
        .unwrap_or_else(|| panic!("missing terminal {text}"))["response"]
        .take()
}

#[tokio::test]
async fn codex_chat_bridge_image_save_survives_tool_discovery_once() {
    for lite in [true, false] {
        let upstream =
            codex_images_policy_upstream(StatusCode::OK, "bridge_discovery".into()).await;
        let state = codex_hosted_image_share(
            &format!("image-discovery-{lite}"),
            upstream.endpoint.clone(),
            HostedImageAccess::AutoInject,
        )
        .await;
        let headers = image_save_cli_headers("danger-full-access");
        let mut request = image_save_body();
        request["input"][1]["content"][0]["text"] = json!("Generate a blue moon.");
        let image = image_save_turn(&state, request.clone(), &headers, lite).await;
        assert_eq!(image["end_turn"], false);
        request["input"]
            .as_array_mut()
            .unwrap()
            .extend(image["output"].as_array().unwrap().iter().cloned());
        let probe = image_save_turn(&state, request.clone(), &headers, lite).await;
        assert_eq!(probe["output"][0]["type"], "custom_tool_call");
        assert!(!probe.to_string().contains("本地保存未执行"));
        request["input"]
            .as_array_mut()
            .unwrap()
            .extend(probe["output"].as_array().unwrap().iter().cloned());
        request["input"]
            .as_array_mut()
            .unwrap()
            .push(image_tool_listing());
        let answer = image_save_turn(&state, request.clone(), &headers, lite).await;
        let replay = image_save_turn(&state, request, &headers, lite).await;
        assert!(chat_image_incidents(&state).is_empty());
        assert_eq!(
            state
                .usage
                .read()
                .await
                .logs
                .iter()
                .filter(|l| l.has_observed_image())
                .count(),
            1
        );
        let captures = upstream.captures.lock().unwrap();
        assert_eq!(captures.len(), 5);
        for capture in &captures[2..=3] {
            let wire = capture.body["input"].to_string();
            assert!(wire.contains("CODEX_THREAD_ID"), "{lite} {wire}");
            assert_eq!(
                wire.matches("Local file delivery is still pending").count(),
                1
            );
            assert!(!wire.contains("下载原图"));
            assert!(!wire.contains("tokenswitch_generate_image"));
            assert!(!wire.contains(CODEX_IMAGES_POLICY_PNG));
        }
        let items = captures[3].body["input"].as_array().unwrap();
        assert_eq!(items[items.len() - 2]["input"], probe["output"][0]["input"]);
        assert_eq!(
            items.last().unwrap()["output"],
            image_tool_listing()["output"]
        );
        assert_eq!(answer["output"][0]["content"][0]["text"], "plain answer");
        assert!(answer.to_string().contains("本地保存未核验"));
        assert!(answer.to_string().contains("下载原图"));
        assert!(!captures[4].body.to_string().contains("CODEX_THREAD_ID"));
        assert!(!replay.to_string().contains("本地保存未执行"));
        upstream.task.abort();
    }
}

#[tokio::test]
async fn codex_chat_bridge_image_save_is_one_shot_and_preserves_local_tool_results() {
    for lite in [true, false] {
        let upstream = codex_images_policy_upstream(StatusCode::OK, "bridge_fixture".into()).await;
        let state = codex_hosted_image_share(
            &format!("image-save-{lite}"),
            upstream.endpoint.clone(),
            HostedImageAccess::AutoInject,
        )
        .await;
        let headers = image_save_cli_headers("workspace-write");
        let mut request = image_save_body();
        let response = image_save_turn(&state, request.clone(), &headers, lite).await;
        assert_eq!(response["end_turn"], false, "{response}");
        let img = &response["output"][0];
        assert_eq!(img["result"], CODEX_IMAGES_POLICY_PNG);
        assert_eq!(response["output"][1]["phase"], "commentary");
        assert!(response["output"][1]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("本地"));
        request["input"]
            .as_array_mut()
            .unwrap()
            .extend(response["output"].as_array().unwrap().iter().cloned());
        // Multiple transport attempts must not cause another save or image.
        for index in 0..2 {
            let answer = image_save_turn(&state, request.clone(), &headers, lite).await;
            assert_ne!(answer["end_turn"], false);
            assert_eq!(answer["output"][0]["content"][0]["text"], "plain answer");
            assert_eq!(answer["usage"]["total_tokens"], 12);
            assert_eq!(answer.to_string().contains("本地保存未执行"), index == 0);
            assert_eq!(answer.to_string().contains("下载原图"), index == 0);
        }
        let input = request["input"].as_array_mut().unwrap();
        input.push(
            json!({"type":"function_call","name":"shell","call_id":"local_1","arguments":"{}"}),
        );
        input.push(json!({"type":"function_call_output","call_id":"local_1","output":"verified ./moon.png"}));
        image_save_turn(&state, request, &headers, lite).await;
        assert!(chat_image_incidents(&state).is_empty());
        let logs = state.usage.read().await;
        assert_eq!(
            logs.logs.iter().filter(|l| l.has_observed_image()).count(),
            1
        );
        drop(logs);
        let captures = upstream.captures.lock().unwrap();
        assert_eq!(captures.len(), 5);
        for (n, capture) in captures[2..].iter().enumerate() {
            let payload = capture.body.to_string();
            assert!(payload.contains(img["id"].as_str().unwrap()));
            assert_eq!(payload.contains("CODEX_THREAD_ID"), n == 0);
            if n == 0 {
                assert!(payload.contains("Local file delivery is still pending"));
                assert!(!payload.contains("下载原图"));
                assert!(capture.body.get("tool_choice").is_none_or(|v| v == "auto"));
            }
            assert!(!payload.contains(CODEX_IMAGES_POLICY_PNG));
            assert!(!payload.contains("tokenswitch_generate_image"));
            assert!(!super::super::codex_hosted_images::requested(&capture.body));
            assert!(payload.contains("./moon.png"));
        }
        assert!(captures[4].body.to_string().contains("verified ./moon.png"));
        upstream.task.abort();
    }
}

#[tokio::test]
async fn codex_chat_bridge_image_save_skips_unsupported_or_exhausted_clients() {
    for case in [
        "read-only",
        "budget",
        "tools",
        "exhausted",
        "title",
        "unknown",
    ] {
        let upstream = codex_images_policy_upstream(StatusCode::OK, "bridge_fixture".into()).await;
        let state = codex_hosted_image_share(
            &format!("image-save-{case}"),
            upstream.endpoint.clone(),
            HostedImageAccess::AutoInject,
        )
        .await;
        let mut headers = image_save_cli_headers(if case == "read-only" {
            case
        } else {
            "danger-full-access"
        });
        let mut body = image_save_body();
        match case {
            "budget" => {
                headers.insert("x-tokenswitch-ingress-body-limit", "60000".parse().unwrap());
            }
            "tools" => {
                body["input"].as_array_mut().unwrap().remove(0);
            }
            "unknown" => {
                headers.remove("originator");
            }
            "title" => {
                let mut meta: Value =
                    serde_json::from_slice(headers["x-codex-turn-metadata"].as_bytes()).unwrap();
                meta["thread_source"] = json!("thread_title");
                headers.insert("x-codex-turn-metadata", meta.to_string().parse().unwrap());
            }
            "exhausted" => state
                .mutate_shares_immediate(|shares| {
                    shares
                        .shares
                        .iter_mut()
                        .find(|s| s.id == "hosted-image-share")
                        .unwrap()
                        .user_grants
                        .get_mut("image-owner@example.test")
                        .unwrap()
                        .policy
                        .value_quota
                        .as_mut()
                        .unwrap()
                        .limit_usd_micros = "10000".into();
                })
                .await
                .unwrap(),
            _ => {}
        }
        let response = image_save_turn(&state, body, &headers, true).await;
        assert_ne!(response["end_turn"], false, "{case} {response}");
        assert_eq!(response["output"][0]["result"], CODEX_IMAGES_POLICY_PNG);
        assert!(response["output"][1]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("下载原图"));
        assert_eq!(upstream.captures.lock().unwrap().len(), 2);
        upstream.task.abort();
    }
}

#[tokio::test]
async fn codex_chat_bridge_image_save_rejects_mismatched_echoes() {
    let upstream = codex_images_policy_upstream(StatusCode::OK, "bridge_fixture".into()).await;
    let state = codex_hosted_image_share(
        "image-save-identity",
        upstream.endpoint.clone(),
        HostedImageAccess::AutoInject,
    )
    .await;
    let headers = image_save_cli_headers("workspace-write");
    let mut request = image_save_body();
    let response = image_save_turn(&state, request.clone(), &headers, true).await;
    request["input"]
        .as_array_mut()
        .unwrap()
        .extend(response["output"].as_array().unwrap().iter().cloned());
    for case in [
        "thread", "id", "result", "prompt", "progress", "new-turn", "valid",
    ] {
        let mut replay = request.clone();
        let mut h = headers.clone();
        match case {
            "thread" => h = image_save_cli_headers("workspace-write"),
            "id" => replay["input"][2]["id"] = json!("ig_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            "result" => replay["input"][2]["result"] = json!("AAAA"),
            "prompt" => replay["input"][1]["content"][0]["text"] = json!("changed request"),
            "progress" => replay["input"][3]["content"][0]["text"] = json!("changed progress"),
            "new-turn" => {
                let mut meta: Value =
                    serde_json::from_slice(headers["x-codex-turn-metadata"].as_bytes()).unwrap();
                meta["turn_id"] = json!(uuid::Uuid::new_v4().to_string());
                h.insert("x-codex-turn-metadata", meta.to_string().parse().unwrap());
            }
            _ => {}
        }
        image_save_turn(&state, replay, &h, true).await;
        let captures = upstream.captures.lock().unwrap();
        let payload = captures.last().unwrap().body.to_string();
        assert_eq!(
            payload.contains("CODEX_THREAD_ID"),
            case == "valid",
            "{case}"
        );
        if matches!(case, "id" | "thread") {
            assert!(payload.contains(CODEX_IMAGES_POLICY_PNG));
        }
        assert!(!payload.contains("tokenswitch_generate_image"), "{case}");
    }
    assert!(chat_image_incidents(&state).is_empty());
    upstream.task.abort();
}
