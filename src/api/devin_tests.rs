use prost::Message;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::domain::devin::{self, wire};

const DEVIN_SWE_21_FIXTURE: &[u8] = b"\x0a\x19\x0a\x07SWE-2.1\x28\x01\xb2\x01\x0bswe-2-1-low\x0a\x19\x0a\x07SWE-2.1\x28\x01\xb2\x01\x0bswe-2-1-max";

#[derive(Default)]
struct DevinFixture {
    requests: Mutex<Vec<wire::ChatRequest>>,
    unavailable: std::sync::atomic::AtomicBool,
    catalog: Mutex<Bytes>,
    status: Mutex<Bytes>,
    catalog_requests: AtomicUsize,
    catalog_unavailable: AtomicBool,
    catalog_limited: AtomicBool,
}

fn connect_frame(flag: u8, protobuf: &[u8]) -> Bytes {
    let mut response = Vec::with_capacity(5 + protobuf.len());
    response.push(flag);
    response.extend((protobuf.len() as u32).to_be_bytes());
    response.extend_from_slice(protobuf);
    Bytes::from(response)
}

fn text_frame(text: &'static [u8]) -> Bytes {
    connect_frame(
        0,
        &wire::ChatFrame {
            text: vec![Bytes::from_static(text)],
            ..Default::default()
        }
        .encode_to_vec(),
    )
}

async fn install_devin_fixture(state: &ServerState, origin: &str) -> String {
    install_devin_fixture_with_settings(
        state,
        origin,
        json!({"modelMapping":{"mode":"passthrough"}}),
    )
    .await
}

async fn install_devin_fixture_with_settings(
    state: &ServerState,
    origin: &str,
    settings: Value,
) -> String {
    configure_test_router(state).await;
    let mut config = state.config_snapshot().await;
    config.router.url = Some("http://127.0.0.1:9".into());
    config.owner.email = Some("owner@example.com".into());
    state.replace_config(config).await.unwrap();
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();

    let account_id = devin::account_id("devin-user", "devin-org");
    let input = serde_json::from_value(json!({
        "id":account_id,
        "providerType":"devin_oauth",
        "accessToken":"devin-session-token$fixture",
        "profile":{"userId":"devin-user","organizationId":"devin-org",
            "sub":account_id,"deviceFingerprint":"a".repeat(732)},
        "raw":{"testDevinRpcOrigin":origin},
    }))
    .unwrap();
    state
        .mutate_accounts_immediate(|accounts| accounts.upsert(input))
        .await
        .unwrap();
    for app in [AppKind::Claude, AppKind::Codex] {
        let provider_id = format!("devin-{}", app.as_str());
        let stored_id = provider_id.clone();
        let bound_id = account_id.clone();
        let settings = settings.clone();
        state
            .mutate_providers_immediate(move |providers| {
                providers.upsert_with_resource(
                    app,
                    serde_json::from_value(json!({
                        "id":stored_id,
                        "name":"Devin fixture",
                        "settingsConfig":settings,
                        "meta":{
                            "providerType":"devin_oauth",
                            "authBinding":{"source":"managed_account","authProvider":"devin_oauth",
                                "accountId":bound_id,"authIdentityGeneration":1}
                        }
                    }))
                    .unwrap(),
                    crate::domain::providers::store::ProviderResourceMetadata {
                        profile_id: Some(
                            ProfileId::parse(format!("{}.devin_oauth", app.as_str())).unwrap(),
                        ),
                        profile_schema_revision: Some(1),
                        revision: 1,
                        ..Default::default()
                    },
                )
            })
            .await
            .unwrap();
        configure_test_share_binding(
            state,
            &format!("share-devin-{}", app.as_str()),
            app,
            provider_id,
            ProviderType::DevinOAuth,
        )
        .await;
    }
    account_id
}

async fn serve_devin_fixture() -> (String, Arc<DevinFixture>, tokio::task::JoinHandle<()>) {
    // Repeated field 1, containing label(1), multimodal(5), and UID(22).
    serve_devin_fixture_with_catalog(
        b"\x0a\x15\x0a\x05SWE-2\x28\x01\xb2\x01\x09swe-2-low\x0a\x16\x0a\x05SWE-2\x28\x01\xb2\x01\x0aswe-2-high",
        &["swe-2-high"],
    ).await
}

async fn serve_devin_fixture_with_catalog(
    catalog: &'static [u8],
    expected_uids: &'static [&'static str],
) -> (String, Arc<DevinFixture>, tokio::task::JoinHandle<()>) {
    let observations = Arc::new(DevinFixture {
        catalog: Mutex::new(Bytes::from_static(catalog)),
        // Day 50%, week 0%, both windows present.
        status: Mutex::new(Bytes::from_static(b"\x0a\x06\x6a\x04\x70\x32\x78\x00")),
        ..Default::default()
    });
    let shared_catalog = observations.clone();
    let shared_status = observations.clone();
    let shared = observations.clone();
    let routes = Router::new()
        .route(devin::CATALOG_PATH, post(move |headers: HeaderMap, body: Bytes| {
            let shared = shared_catalog.clone();
            async move {
                assert_eq!(headers["authorization"], "Basic devin-session-token$fixture-devin-session-token$fixture");
                assert_eq!(headers["content-type"], "application/proto");
                let metadata = wire::MetadataRequest::decode(body).unwrap().metadata;
                assert_eq!(metadata.fingerprint, "a".repeat(732));
                shared.catalog_requests.fetch_add(1, Ordering::Relaxed);
                if shared.catalog_limited.load(Ordering::Relaxed) {
                    return StatusCode::TOO_MANY_REQUESTS.into_response();
                }
                if shared.catalog_unavailable.load(Ordering::Relaxed) {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                shared.catalog.lock().unwrap().clone().into_response()
            }
        }))
        .route(devin::STATUS_PATH, post(move |headers: HeaderMap| {
            let shared = shared_status.clone();
            async move {
                assert!(headers["authorization"].to_str().unwrap().contains("$fixture"));
                shared.status.lock().unwrap().clone()
            }
        }))
        .route(devin::CHAT_PATH, post(move |headers: HeaderMap, body: Bytes| {
            let shared = shared.clone();
            async move {
                assert_eq!(headers["authorization"], "Basic devin-session-token$fixture-devin-session-token$fixture");
                assert_eq!(headers["content-type"], "application/connect+proto");
                assert_eq!(body[0], 0);
                assert_eq!(u32::from_be_bytes(body[1..5].try_into().unwrap()) as usize, body.len()-5);
                let decoded = wire::ChatRequest::decode(body.slice(5..)).unwrap();
                assert_eq!(decoded.metadata.session_token, "devin-session-token$fixture");
                assert!(expected_uids.contains(&decoded.model_uid.as_str()), "{}", decoded.model_uid);
                let token_limit = decoded.completion.max_tokens;
                let control = decoded.prompts.last().and_then(|prompt| prompt.text.as_deref()).unwrap_or_default().to_owned();
                let patch = decoded.tools.iter().any(|tool| tool.name.contains("apply_patch"))
                    && !decoded.prompts.iter().any(|prompt| prompt.source == 4);
                let codex_exec = decoded.tools.iter().any(|tool| tool.name == "functions__exec");
                // Devin's observed reactions to Claude Code system lines (2026-12-10).
                // Its matching ignores case, so the fixture does too.
                let system = decoded.system.to_lowercase();
                let fixture_identity = system.contains("fixture-identity-marker")
                    || system.contains("you are claude code");
                let fixture_instructions = system.contains("fixture-workflow-marker")
                    || ["built on anthropic's claude agent sdk", "claude code is available as a cli", "authorized security testing", "destructive techniques, dos attacks", "dual-use security tools"]
                        .iter()
                        .any(|line| system.contains(line))
                    // CodeBuddy Code prompt sentences, rejected in WorkBuddy's
                    // CodeBuddy prompt. Claude Code replays that kept the first
                    // two returned 200, so the fixture keys them on the identity.
                    || (system.contains("you are codebuddy code")
                        && ["do not use a colon before tool calls", "carefully consider the reversibility and blast radius of actions", "proactively use the agent tool with specialized agents"]
                            .iter()
                            .any(|line| system.contains(line)));
                // A tool description sentence that Devin reports as an MCP
                // configuration issue, whatever the tool is called (2026-12-10).
                let fixture_codex_approval = [
                    "escalated to the user for approval",
                    "escalate most commands for user approval",
                    "sandbox escalations with require_escalated",
                    "require escalated privileges",
                    "require escalation outside the sandbox",
                    "use full escalation only when sandboxed additional permissions cannot satisfy the task.",
                ]
                .iter()
                .any(|line| system.contains(line));
                let fixture_tool_configuration = decoded.tools.iter().any(|tool| {
                    tool.description.to_lowercase().contains(
                        "reads a file from the local filesystem. you can access any file directly by using this tool.",
                    )
                });
                shared.requests.lock().unwrap().push(decoded);
                if control == "retry" && !shared.unavailable.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                if control == "busy" {
                    return (StatusCode::TOO_MANY_REQUESTS, [("retry-after","48")],
                        Json(json!({"code":"resource_exhausted","message":"The model is currently in high demand."}))).into_response();
                }
                if control == "unauthorized" {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                if fixture_identity || control == "unknown-forbidden" {
                    return (StatusCode::FORBIDDEN, Json(json!({"error":{
                        "code":"permission_denied", "message":"fixture-upstream-details (trace ID: 196e8314fdb144e7aebebb85bc85533e)"
                    }}))).into_response();
                }
                if fixture_instructions || fixture_codex_approval {
                    return (StatusCode::FORBIDDEN, Json(json!({"code":"permission_denied",
                        "message":"Your request was blocked by our content policy. fixture-upstream-details"
                    }))).into_response();
                }
                if control == "opaque-forbidden" {
                    return (StatusCode::FORBIDDEN, "fixture-upstream-details").into_response();
                }
                if control == "tool-configuration" || fixture_tool_configuration {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({"code":"permission_denied","message":"Unable to process request due to an MCP configuration issue. fixture-upstream-details"})),
                    ).into_response();
                }
                if control == "model-forbidden" {
                    return (
                        StatusCode::FORBIDDEN,
                        Json(json!({"code":"permission_denied","message":"This account cannot use the requested model"})),
                    ).into_response();
                }
                let mut frames = Vec::new();
                if control == "empty-then-ok" && !shared.unavailable.swap(true,Ordering::SeqCst) {
                    frames.push(connect_frame(0, &wire::ChatFrame {
                        stop:2,usage:vec![wire::WireUsage { prompt:vec![0],completion:Some(0),..Default::default()}],
                        ..Default::default()
                    }.encode_to_vec()));
                } else if control == "usage-then-fail" {
                    frames.push(connect_frame(0, &wire::ChatFrame {
                        usage: vec![wire::WireUsage {prompt: vec![17], completion: Some(3),
                            cache_read:Some(4),cache_write:vec![2],..Default::default()}],
                        ..Default::default()
                    }.encode_to_vec()));
                } else if patch {
                    frames.push(text_frame(b"Preparing a change."));
                    let call = wire::ChatFrame {
                        calls: vec![wire::ToolDelta { id:"devin/call".into(), name:"tokenswitch_apply_patch".into(),
                            arguments:Bytes::from_static(br#"{"operation":{"type":"create_file","path":"example.txt","diff":"+example"}}"#),
                            ..Default::default()
                        }],
                        stop: 10,
                        ..Default::default()
                    };
                    frames.push(connect_frame(0, &call.encode_to_vec()));
                } else if control == "read the fixture" && codex_exec {
                    frames.push(connect_frame(0, &wire::ChatFrame {
                        calls: vec![wire::ToolDelta {
                            id: "devin/read-fixture".into(),
                            name: "functions__exec".into(),
                            arguments: Bytes::from_static(br#"{"input":"text((await tools.exec_command({cmd:'cat probe.txt'})).output)"}"#),
                            ..Default::default()
                        }],
                        stop: 10,
                        ..Default::default()
                    }.encode_to_vec()));
                } else if matches!(control.as_str(), "read both fixtures" | "left fixture result") && codex_exec {
                    frames.push(connect_frame(0, &wire::ChatFrame {
                        thinking: vec![Bytes::from_static(b"Looking up the fixtures.")],
                        signature: vec![Bytes::from_static(b"fixture-signature")],
                        signature_type: "anthropic".into(), ..Default::default()
                    }.encode_to_vec()));
                    let mut calls = Vec::new();
                    if control == "read both fixtures" {
                        calls.push(wire::ToolDelta {
                            id: "devin/left".into(), name: "functions__exec".into(),
                            arguments: Bytes::from_static(br#"{"input":"left"}"#), ..Default::default()
                        });
                    }
                    calls.push(wire::ToolDelta {
                        id: "devin/right".into(), name: "functions__exec".into(),
                        arguments: Bytes::from_static(br#"{"input":"#), ..Default::default()
                    });
                    frames.push(connect_frame(0, &wire::ChatFrame { calls, ..Default::default() }.encode_to_vec()));
                    frames.push(connect_frame(0, &wire::ChatFrame {
                        calls: vec![wire::ToolDelta {
                            arguments: Bytes::from_static(br#""right"}"#), ..Default::default()
                        }],
                        stop: 10, ..Default::default()
                    }.encode_to_vec()));
                } else if matches!(control.as_str(), "content-policy-after-output" | "unknown-after-output" | "unauthenticated-after-output") {
                    frames.push(text_frame(b"partial answer"));
                } else if control == "fixture file contents" {
                    frames.push(connect_frame(0, &wire::ChatFrame {
                        text: vec![Bytes::from_static(b"fixture file contents")],
                        stop: 2,
                        ..Default::default()
                    }.encode_to_vec()));
                } else if control == "content-policy" {
                    // The upstream returns a Connect error without any inference frames.
                } else if control == "task-output" {
                    frames.push(connect_frame(0, &wire::ChatFrame {
                        calls: vec![wire::ToolDelta {
                            id: "devin/task-output".into(),
                            name: "TaskOutput".into(),
                            arguments: Bytes::from_static(br#"{"task_id":"fixture-task"}"#),
                            ..Default::default()
                        }],
                        stop: 10,
                        ..Default::default()
                    }.encode_to_vec()));
                } else if control == "signed-thinking" {
                    frames.push(connect_frame(0, &wire::ChatFrame {
                        thinking: vec![Bytes::from_static(b"Reviewing the request.")],
                        ..Default::default()
                    }.encode_to_vec()));
                    frames.push(text_frame(b"hello"));
                    frames.push(connect_frame(0, &wire::ChatFrame {
                        signature: vec![Bytes::from_static(b"fixture-signature")],
                        signature_type: "anthropic".into(),
                        stop: 2,
                        ..Default::default()
                    }.encode_to_vec()));
                } else if control == "partial-tool" {
                    frames.push(connect_frame(0, &wire::ChatFrame {
                        calls: vec![wire::ToolDelta { id:"partial".into(), name:"write_note".into(),
                            arguments:Bytes::from_static(br#"{"note":"#),
                            ..Default::default()
                        }],
                        stop: 3,
                        ..Default::default()
                    }.encode_to_vec()));
                } else {
                    let (stop, output_tokens) = if token_limit == 1 {
                        frames.push(text_frame(b"h"));
                        (3, 1)
                    } else {
                        frames.push(text_frame(b"hello \xe4\xbd"));
                        frames.push(text_frame(b"\xa0"));
                        (2, 2)
                    };
                    if control != "truncate" {
                        frames.push(connect_frame(0, &wire::ChatFrame {
                            stop,
                            usage: vec![wire::WireUsage { prompt:vec![5],completion:Some(output_tokens),
                                cache_read:Some(3), cache_write:vec![1], ..Default::default() }],
                            ..Default::default()
                        }.encode_to_vec()));
                    }
                }
                if control == "usage-then-fail" {
                    frames.push(connect_frame(2, br#"{"error":{"code":"unavailable","message":"temporary"}}"#));
                } else if control == "trailer-error" {
                    frames.push(connect_frame(2, br#"{"error":{"code":"resource_exhausted","message":"quota"}}"#));
                } else if matches!(control.as_str(), "content-policy" | "content-policy-after-output") {
                    frames.push(connect_frame(2, br#"{"error":{"code":"permission_denied","message":"Your request was blocked by our content policy. fixture-upstream-details"}}"#));
                } else if control == "unknown-after-output" {
                    frames.push(connect_frame(2, br#"{"error":{"code":"permission_denied","message":"fixture-upstream-details"}}"#));
                } else if control == "unauthenticated-after-output" {
                    frames.push(connect_frame(2, br#"{"error":{"code":"unauthenticated","message":"fixture-upstream-details"}}"#));
                } else if control != "truncate" {
                    frames.push(connect_frame(2, b"{}"));
                }
                if control == "trailing-data" {
                    frames.push(text_frame(b"invalid trailing text"));
                }
                let chunks = frames.into_iter().flat_map(|bytes| {
                    let first = bytes.slice(..3);
                    let second = bytes.slice(3..);
                    [Ok::<_, std::convert::Infallible>(first), Ok(second)]
                }).collect::<Vec<_>>();
                Response::builder().header("content-type", "application/connect+proto")
                    .body(Body::from_stream(futures_util::stream::iter(chunks))).unwrap()
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    (origin, observations, server)
}

async fn call_devin(
    state: &ServerState,
    app: AppKind,
    path: &str,
    body: Value,
    status: StatusCode,
) -> String {
    call_devin_as(
        state,
        &format!("share-devin-{}", app.as_str()),
        "owner@example.com",
        path,
        &[],
        body,
        status,
    )
    .await
}

async fn call_devin_as(
    state: &ServerState,
    share_id: &str,
    user: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Value,
    status: StatusCode,
) -> String {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("content-type", "application/json");
    for &(name, value) in headers {
        req = req.header(name, value);
    }
    let req = signed_catalog_request(
        req.body(Body::from(body.to_string())).unwrap(),
        &unique_test_ingress_request_id("devin-test"),
        Some(share_id),
        crate::clients::router::ingress::SIGNATURE_VERSION_V2,
        chrono::Utc::now().timestamp_millis(),
        "share--client.router.test",
        user,
    )
    .await;
    let response = app_router(state.clone()).oneshot(req).await.unwrap();
    let actual = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert_eq!(actual, status, "{text}");
    text
}

fn devin_events(body: &str) -> Vec<Value> {
    body.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|line| *line != "[DONE]")
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test]
async fn devin_model_picker_refresh_reads_exact_uids_for_the_selected_account() {
    let state = catalog_test_state("devin-model-picker");
    let (origin, upstream, server) =
        serve_devin_fixture_with_catalog(DEVIN_SWE_21_FIXTURE, &[]).await;
    let account_id = install_devin_fixture(&state, &origin).await;
    state
        .push_session(Session {
            token: "catalog-admin".into(),
        })
        .await;
    let request = |generation, force_refresh, authenticated| {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/web-api/invoke/fetch_devin_account_models")
            .header("content-type", "application/json");
        if authenticated {
            request = request.header("authorization", "Bearer catalog-admin");
        }
        request
            .body(Body::from(
                json!({
                    "accountId": account_id,
                    "authIdentityGeneration": generation,
                    "forceRefresh": force_refresh,
                })
                .to_string(),
            ))
            .unwrap()
    };
    request_json(&state, request(1, false, false), StatusCode::UNAUTHORIZED).await;
    request_json(&state, request(2, true, true), StatusCode::CONFLICT).await;
    for _ in 0..2 {
        let value = request_json(&state, request(1, false, true), StatusCode::OK).await;
        assert_eq!(
            value["models"],
            json!([
                {"id":"swe-2-1-low","displayName":"SWE-2.1","effort":"low","defaultUid":"swe-2-1-low","defaultSource":"variant_preference"},
                {"id":"swe-2-1-max","displayName":"SWE-2.1","effort":"max","defaultUid":"swe-2-1-low","defaultSource":"variant_preference"},
            ])
        );
        assert_eq!(value["source"], devin::catalog::LIVE_SOURCE);
        assert_eq!(value["stale"], false);
        assert!(!value.to_string().contains("$fixture"));
    }
    assert_eq!(upstream.catalog_requests.load(Ordering::Relaxed), 1);
    upstream.catalog_unavailable.store(true, Ordering::Relaxed);
    let fallback = request_json(&state, request(1, true, true), StatusCode::OK).await;
    assert_eq!(fallback["source"], devin::catalog::STALE_SOURCE);
    assert_eq!(fallback["models"][1]["id"], "swe-2-1-max");
    assert_eq!(fallback["stale"], true);
    let still_live = request_json(&state, request(1, false, true), StatusCode::OK).await;
    assert_eq!(still_live["source"], devin::catalog::LIVE_SOURCE);
    assert_eq!(still_live["fetchedAtMs"], fallback["fetchedAtMs"]);
    assert_eq!(still_live["models"][1]["id"], "swe-2-1-max");
    upstream.catalog_unavailable.store(false, Ordering::Relaxed);
    *upstream.catalog.lock().unwrap() = Bytes::new();
    let empty = request_json(&state, request(1, true, true), StatusCode::OK).await;
    assert_eq!(empty["models"], json!([]));
    assert_eq!(empty["stale"], false);
    assert_eq!(upstream.catalog_requests.load(Ordering::Relaxed), 3);
    assert!(upstream.requests.lock().unwrap().is_empty());
    server.abort();
}

#[tokio::test]
async fn devin_catalog_and_model_capacity_do_not_cool_the_account() {
    let state = catalog_test_state("devin-limit-scope");
    let (origin, upstream, server) =
        serve_devin_fixture_with_catalog(DEVIN_SWE_21_FIXTURE, &["swe-2-1-low", "swe-2-1-max"])
            .await;
    let id = install_devin_fixture(&state, &origin).await;
    upstream.catalog_limited.store(true, Ordering::Relaxed);
    for _ in 0..2 {
        let runtime = state
            .prepare_devin_account(&id, 1, std::time::Duration::from_secs(5), true)
            .await
            .unwrap();
        assert!(runtime.catalog.stale());
        assert_eq!(runtime.catalog.source, devin::catalog::STATIC_SOURCE);
    }
    assert_eq!(upstream.catalog_requests.load(Ordering::Relaxed), 1);
    for (model, text, status) in [
        ("missing", "unknown", StatusCode::SERVICE_UNAVAILABLE),
        ("swe-2-1-max", "busy", StatusCode::TOO_MANY_REQUESTS),
        (
            "devin/swe-2-1:max",
            "blocked",
            StatusCode::TOO_MANY_REQUESTS,
        ),
        ("devin/swe-2-1(low)", "ok", StatusCode::OK),
    ] {
        call_devin(
            &state,
            AppKind::Codex,
            "/v1/responses",
            json!({
                "model":model,"input":text,"session_id":"capacity-test"
            }),
            status,
        )
        .await;
    }
    assert!(state
        .find_account_by_id(&id)
        .await
        .unwrap()
        .rate_limited_until
        .is_none());
    let calls = upstream.requests.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].model_uid, "swe-2-1-low");
    assert_eq!(calls[1].session.turn, 1);
    server.abort();
}

#[tokio::test]
async fn devin_only_retries_proven_zero_work_on_the_same_turn() {
    let state = catalog_test_state("devin-verified-empty");
    let (origin, upstream, server) = serve_devin_fixture().await;
    let id = install_devin_fixture(&state, &origin).await;
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","input":"empty-then-ok"}),
        StatusCode::OK,
    )
    .await;
    {
        let calls = upstream.requests.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].encode_to_vec(), calls[1].encode_to_vec());
    }
    use crate::domain::accounts::store::{devin_quota_deadline, AccountQuota, AccountQuotaTier};
    let mut account = state.find_account_by_id(&id).await.unwrap();
    let now = 1_800_000_000_000;
    account.quota_refreshed_at = Some(now);
    account.quota_next_refresh_at = None;
    account.quota = Some(AccountQuota {
        success: true,
        tiers: [("daily", 5000), ("weekly", 20000)]
            .into_iter()
            .map(|(name, delay)| AccountQuotaTier {
                name: name.into(),
                source: Some("devin_user_status".into()),
                utilization: Some(1.0),
                resets_at: Some(now + delay),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    });
    assert_eq!(devin_quota_deadline(&account, now, None), Some(now + 20000));
    assert_eq!(
        devin_quota_deadline(&account, now, Some("daily")),
        Some(now + 5000)
    );
    account.quota.as_mut().unwrap().tiers[0].resets_at = Some(now + 9 * 86_400_000);
    assert_eq!(devin_quota_deadline(&account, now, Some("daily")), None);
    account.quota_refreshed_at = Some(now - 4_000_000);
    assert_eq!(devin_quota_deadline(&account, now, None), None);
    server.abort();
}

#[tokio::test]
async fn devin_failed_first_batch_preserves_observed_usage_without_replay() {
    let state = catalog_test_state("devin-usage-error");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    for stream in [true, false] {
        call_devin(
            &state,
            AppKind::Codex,
            "/v1/responses",
            json!({
                "model":"devin/swe-2","input":"usage-then-fail","stream":stream
            }),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await;
    }
    assert_eq!(upstream.requests.lock().unwrap().len(), 2);
    let logs = state
        .query_usage(|store| {
            store.select_logs(&crate::domain::usage::history::UsageSelection::default())
        })
        .await
        .unwrap();
    assert_eq!(logs.len(), 2);
    for log in logs {
        assert_eq!(log.attempt_count, 1);
        assert_eq!(log.status_code, 503);
        assert_eq!(log.input_tokens, Some(17));
        assert_eq!(log.output_tokens, Some(3));
        assert_eq!(log.cache_read_tokens, Some(4));
        assert_eq!(log.cache_creation_tokens, Some(2));
    }
    server.abort();
}

#[tokio::test]
async fn devin_signed_effort_selects_only_an_advertised_uid_in_the_requested_lane() {
    let state = catalog_test_state("devin-effort-selection");
    // The regular lane lacks a disabled UID. Only the fast lane offers one.
    let (origin, upstream, server) = serve_devin_fixture_with_catalog(
        b"\x0a\x0c\xb2\x01\x09gpt-5-low\x0a\x0d\xb2\x01\x0agpt-5-high\x0a\x12\xb2\x01\x0fgpt-5-none-fast",
        &["gpt-5-low", "gpt-5-high", "gpt-5-none-fast"],
    ).await;
    install_devin_fixture(&state, &origin).await;
    for (model, top, update, requested, effective, uid) in [
        ("gpt-5", None, None, None, "high", "gpt-5-high"),
        ("gpt-5", Some("off"), None, Some("none"), "low", "gpt-5-low"),
        (
            "gpt-5",
            Some("medium"),
            None,
            Some("medium"),
            "low",
            "gpt-5-low",
        ),
        (
            "gpt-5",
            Some("low"),
            Some("high"),
            Some("high"),
            "high",
            "gpt-5-high",
        ),
        (
            "gpt-5",
            Some("high"),
            Some("none"),
            Some("none"),
            "low",
            "gpt-5-low",
        ),
        (
            "gpt-5-low",
            None,
            Some("high"),
            Some("low"),
            "low",
            "gpt-5-low",
        ),
        (
            "gpt-5-fast",
            Some("minimal"),
            None,
            Some("minimal"),
            "none",
            "gpt-5-none-fast",
        ),
    ] {
        let mut body = json!({"model":model,"input":[{"role":"user","content":"start"}]});
        if let Some(top) = top {
            body["reasoning_effort"] = json!(top);
        }
        if let Some(update) = update {
            body["input"].as_array_mut().unwrap().push(json!({
                "type":"configuration_update","reasoning":{"effort":update}
            }));
        }
        call_devin(
            &state,
            AppKind::Codex,
            "/v1/responses",
            body,
            StatusCode::OK,
        )
        .await;
        let calls = std::mem::take(&mut *upstream.requests.lock().unwrap());
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].model_uid, uid);
        let usage = state.usage_snapshot().await;
        let log = usage.logs.last().unwrap();
        assert_eq!(
            log.requested_reasoning_effort.as_deref(),
            requested,
            "{uid}"
        );
        assert_eq!(
            log.effective_reasoning_effort.as_deref(),
            Some(effective),
            "{uid}"
        );
    }
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"gpt-5","input":[{"role":"user","content":"start"},
                {"type":"configuration_update","reasoning":{"effort":"unknown"}}]
        }),
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert!(upstream.requests.lock().unwrap().is_empty());
    server.abort();
}

#[tokio::test]
async fn devin_per_turn_effort_and_late_directives_preserve_order() {
    let state = catalog_test_state("devin-turn-controls");
    let (origin, upstream, server) =
        serve_devin_fixture_with_catalog(DEVIN_SWE_21_FIXTURE, &["swe-2-1-low", "swe-2-1-max"])
            .await;
    install_devin_fixture(&state, &origin).await;
    call_devin(&state,AppKind::Claude,"/v1/messages",json!({
        "model":"swe-2-1","max_tokens":64,"output_config":{"effort":"low"},
        "messages":[{"role":"user","content":"start"},
            {"role":"system","content":"Keep the result short.","output_config":{"effort":"max"}}]
    }),StatusCode::OK).await;
    for (path, body) in [
        (
            "/v1/responses",
            json!({"model":"swe-2-1(low)","input":[
            {"role":"developer","content":"prefix"},{"role":"user","content":"start"},
            {"role":"developer","content":"late"},{"role":"user","content":"next"}]}),
        ),
        (
            "/v1/chat/completions",
            json!({"model":"swe-2-1:low","messages":[
            {"role":"system","content":"prefix"},{"role":"user","content":"start"},
            {"role":"developer","content":"late"},{"role":"user","content":"next"}]}),
        ),
    ] {
        call_devin(&state, AppKind::Codex, path, body, StatusCode::OK).await;
    }
    let calls = upstream.requests.lock().unwrap();
    assert_eq!(calls[0].model_uid, "swe-2-1-max");
    for call in &calls[1..] {
        assert_eq!(call.model_uid, "swe-2-1-low");
        assert_eq!(call.system, "prefix");
        assert_eq!(
            call.prompts
                .iter()
                .filter_map(|p| p.text.as_deref())
                .collect::<Vec<_>>(),
            ["start", "late", "next"]
        );
    }
    server.abort();
}

#[tokio::test]
async fn devin_tool_images_stay_attached_to_parallel_results_and_replay() {
    let state = catalog_test_state("devin-tool-images");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let first = call_devin(&state,AppKind::Codex,"/v1/responses",json!({
        "model":"devin/swe-2","input":[
            {"role":"user","content":"read both"},
            {"type":"function_call","name":"read","call_id":"a","arguments":"{}"},
            {"type":"function_call","name":"read","call_id":"b","arguments":"{}"},
            {"type":"function_call_output","call_id":"b","output":[{"type":"input_image","image_url":"data:image/png;base64,Yg=="}]},
            {"type":"function_call_output","call_id":"a","output":[{"type":"input_image","image_url":"data:image/png;base64,YQ=="}]}
        ]
    }),StatusCode::OK).await;
    let first: Value = serde_json::from_str(&first).unwrap();
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2","previous_response_id":first["id"],"input":"continue"
        }),
        StatusCode::OK,
    )
    .await;
    call_devin(&state,AppKind::Claude,"/v1/messages",json!({
        "model":"devin/swe-2","max_tokens":80,"messages":[
            {"role":"user","content":"read"},
            {"role":"assistant","content":[{"type":"tool_use","id":"a","name":"read","input":{}}]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":"a","content":[
                {"type":"image","source":{"type":"base64","media_type":"image/png","data":"YQ=="}}]}]}]
    }),StatusCode::OK).await;
    for (index, request) in upstream.requests.lock().unwrap().iter().enumerate() {
        assert!(request
            .prompts
            .iter()
            .filter(|p| p.source != 4)
            .all(|p| p.images.is_empty()));
        let results: Vec<_> = request.prompts.iter().filter(|p| p.source == 4).collect();
        assert_eq!(results.len(), if index == 2 { 1 } else { 2 });
        for result in results {
            assert_eq!(result.images.len(), 1);
            assert_eq!(
                result.images[0].base64_data,
                if result.result_id == "a" {
                    "YQ=="
                } else {
                    "Yg=="
                }
            );
        }
    }
    server.abort();
}

#[tokio::test]
async fn devin_quota_refresh_replaces_the_displayed_plan_period() {
    let state = catalog_test_state("devin-plan-period");
    let (origin, upstream, server) = serve_devin_fixture().await;
    let account_id = install_devin_fixture(&state, &origin).await;
    let shares = state.shares.read().await;
    let share_revisions = [AppKind::Claude, AppKind::Codex].map(|app| {
        let id = format!("share-devin-{}", app.as_str());
        let revision = shares.get(&id).unwrap().config_revision;
        (app, id, revision)
    });
    drop(shares);
    state
        .push_session(Session {
            token: "quota-admin".into(),
        })
        .await;
    let request = |command| {
        Request::builder()
            .method(Method::POST)
            .uri(format!("/web-api/invoke/{command}"))
            .header("content-type", "application/json")
            .header("authorization", "Bearer quota-admin")
            .body(Body::from(
                json!({
                    "accountId": account_id,
                    "authProvider": "devin_oauth",
                    "authIdentityGeneration": 1,
                    "force": true,
                })
                .to_string(),
            ))
            .unwrap()
    };

    // Status response with Pro, two plan timestamps, and two full quota windows.
    let first_period = b"\x0a\x1d\x6a\x1b\x0a\x05\x12\x03Pro\
        \x12\x06\x08\x80\x9c\xb8\xd8\x06\x1a\x06\x08\x80\xd9\xdb\xd9\x06\x70\x64\x78\x64";
    let renewed_period = b"\x0a\x1d\x6a\x1b\x0a\x05\x12\x03Pro\
        \x12\x06\x08\x80\xd9\xdb\xd9\x06\x1a\x06\x08\x80\x96\xff\xda\x06\x70\x64\x78\x64";
    let inverted_period = b"\x0a\x1d\x6a\x1b\x0a\x05\x12\x03Pro\
        \x12\x06\x08\x80\xd9\xdb\xd9\x06\x1a\x06\x08\x80\x9c\xb8\xd8\x06\x70\x64\x78\x64";
    let missing_period = b"\x0a\x0d\x6a\x0b\x0a\x05\x12\x03Pro\x70\x64\x78\x64";

    for (fixture, start, end) in [
        (
            first_period.as_slice(),
            Some("2026-12-01T00:00:00Z"),
            Some("2027-01-01T00:00:00Z"),
        ),
        (
            renewed_period.as_slice(),
            Some("2027-01-01T00:00:00Z"),
            Some("2027-02-01T00:00:00Z"),
        ),
        (
            inverted_period.as_slice(),
            Some("2027-01-01T00:00:00Z"),
            None,
        ),
        (missing_period.as_slice(), None, None),
    ] {
        *upstream.status.lock().unwrap() = Bytes::from_static(fixture);
        let refreshed = request_json(&state, request("refresh_oauth_quota"), StatusCode::OK).await;
        let cached = request_json(&state, request("get_cached_oauth_quota"), StatusCode::OK).await;
        for response in [refreshed, cached] {
            let quota = &response["quota"];
            assert_eq!(quota["success"], true);
            assert_eq!(quota["credentialMessage"], "Pro");
            assert_eq!(quota["tiers"][0]["utilization"].as_f64(), Some(0.0));
            assert_eq!(quota["tiers"][1]["utilization"].as_f64(), Some(0.0));
            assert_eq!(quota["subscription"]["periodStartAt"].as_str(), start);
            assert_eq!(quota["subscription"]["periodEndAt"].as_str(), end);
            assert!(quota["subscription"]["expiresAt"].is_null());
        }
        let shares = state.shares.read().await;
        for (app, id, revision) in &share_revisions {
            let share = shares.get(id).unwrap();
            assert_eq!(share.config_revision, *revision);
            let snapshot = share.runtime_snapshot.as_ref().unwrap();
            for provider in [
                &snapshot["upstreamProvider"],
                &snapshot["appRuntimes"][app.as_str()],
                &snapshot["appProviders"][app.as_str()][0],
            ] {
                assert_eq!(provider["quota"]["plan"], "Pro");
                assert_eq!(provider["quota"]["planPeriodEndAt"].as_str(), end);
                assert!(provider["quota"].get("subscriptionPeriodEnd").is_none());
                assert!(provider.get("subscriptionExpiresAt").is_none());
            }
        }
    }
    server.abort();
}

#[tokio::test]
async fn devin_default_models_route_admin_tests_and_share_probes_to_their_own_uids() {
    use crate::api::provider_health_scheduler::{probe_provider_and_record, ProviderProbeTarget};
    use crate::domain::providers::runtime::{ProviderHealthCheckConfig, RuntimeModelPolicy};

    let state = catalog_test_state("devin-default-models");
    let (origin, upstream, server) =
        serve_devin_fixture_with_catalog(DEVIN_SWE_21_FIXTURE, &["swe-2-1-low", "swe-2-1-max"])
            .await;
    install_devin_fixture_with_settings(&state, &origin, json!({})).await;
    for (app, path, body) in [
        (
            AppKind::Claude,
            "/v1/messages",
            json!({
                "model":"swe-2-1-low", "messages":[{"role":"user","content":"ping"}], "max_tokens":32
            }),
        ),
        (
            AppKind::Codex,
            "/v1/responses",
            json!({
                "model":"swe-2-1-low", "input":"ping", "max_output_tokens":1, "stream":true
            }),
        ),
    ] {
        let provider_id = format!("devin-{}", app.as_str());
        let plan = state
            .provider_runtime_plan(app, &provider_id)
            .await
            .unwrap();
        assert_eq!(
            plan.model_policy,
            RuntimeModelPolicy::Single {
                upstream_model: "swe-2-1-max".into()
            }
        );
        assert_eq!(plan.test_model.as_deref(), Some("swe-2-1-low"));
        let stored = crate::api::providers::resolve_provider_by_key(&state, app, &provider_id)
            .await
            .unwrap();
        let config = ProviderHealthCheckConfig::default();
        let manual = probe_provider_and_record(
            &state,
            &stored,
            &config,
            "tokenswitch-manual",
            ProviderProbeTarget::TestModel,
        )
        .await
        .unwrap();
        assert!(manual.result.success, "{:?}", manual.result);
        assert_eq!(manual.result.model_used, "swe-2-1-low");
        assert!(manual.snapshot.is_none());
        let health = probe_provider_and_record(
            &state,
            &stored,
            &config,
            "tokenswitch-scheduled",
            ProviderProbeTarget::ShareRoute,
        )
        .await
        .unwrap();
        assert!(health.result.success, "{:?}", health.result);
        assert_eq!(health.result.model_used, "swe-2-1-max");
        assert!(health.snapshot.is_some());
        let body = call_devin(&state, app, path, body, StatusCode::OK).await;
        if app == AppKind::Codex {
            let events = devin_events(&body);
            let terminal = events.last().unwrap();
            assert_eq!(terminal["type"], "response.incomplete", "{body}");
            assert_eq!(
                terminal["response"]["incomplete_details"]["reason"],
                "max_output_tokens"
            );
            assert_eq!(terminal["response"]["usage"]["output_tokens"], 1);
        }
    }
    let requests = upstream.requests.lock().unwrap();
    let models_and_limits: Vec<_> = requests
        .iter()
        .map(|request| (request.model_uid.as_str(), request.completion.max_tokens))
        .collect();
    assert_eq!(
        models_and_limits,
        [
            ("swe-2-1-low", 1),
            ("swe-2-1-max", 1),
            ("swe-2-1-max", 32),
            ("swe-2-1-low", 1),
            ("swe-2-1-max", 1),
            ("swe-2-1-max", 1),
        ]
    );
    server.abort();
}

#[tokio::test]
async fn devin_signed_usd_requests_settle_the_selected_uid_and_enforce_the_limit() {
    use crate::clients::router::client::RouterShareCapabilities;
    use crate::domain::usage::value_pricing::{
        PricingSnapshot, UnpricedUsage, ValueQuota, TARIFF_POLICY,
    };
    use crate::repository::server_sqlite::value_quota as ledger;

    let state = catalog_test_state("devin-usd");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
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
        share_id: "share-devin-codex".into(),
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
        .insert("swe-2-high".into(), "text-model".into());
    let revision = pricing.revision().unwrap();
    let now = crate::infra::time::now_ms() as i64;
    ledger::install_snapshot(&state.config_dir, &scope, &revision, &pricing, now).unwrap();
    ledger::activate_snapshot(&state.config_dir, &scope, &revision).unwrap();
    let share = state
        .shares
        .read()
        .await
        .get(&scope.share_id)
        .unwrap()
        .clone();
    let grant = &share.user_grants[&scope.email];
    let mut policy = grant.policy.clone();
    policy.value_quota = Some(ValueQuota {
        limit_usd_micros: "60".into(),
        tariff_policy_id: TARIFF_POLICY.into(),
        unpriced_usage: UnpricedUsage::Reject,
    });
    let preview = state
        .preview_share_value_quota(
            &share.id,
            share.config_revision,
            [(scope.email.clone(), policy.clone())].into(),
        )
        .await
        .unwrap();
    assert_eq!(preview["ready"], true, "{preview}");
    let patch = serde_json::from_value(json!({
        "editContext": {
            "operationId": "devin-usd-fixture",
            "expectedConfigRevision": share.config_revision
        },
        "userGrantEdits": {
            (&scope.email): {"expectedRevision": grant.revision, "policy": policy}
        },
        "userQuotaConversions": {
            (&scope.email): {"credential": preview["rows"][0]["conversionCredential"]}
        }
    }))
    .unwrap();
    state
        .apply_share_settings_patch_immediate(&share.id, patch)
        .await
        .unwrap()
        .unwrap();

    for stream in [false, true] {
        call_devin(
            &state,
            AppKind::Codex,
            "/v1/responses",
            json!({
                "model":"auto","input":"metered generation","max_output_tokens":32,"stream":stream,
                "tool_choice":"auto","tools":[
                    {"type":"function","name":"read_fixture","parameters":{"type":"object"}},
                    {"type":"web_search","external_web_access":false}
                ]
            }),
            StatusCode::OK,
        )
        .await;
    }
    let breakdown = state
        .value_quota_breakdown(&scope.share_id, &scope.email)
        .await
        .unwrap();
    assert_eq!(breakdown["rows"][0]["model"], "swe-2-high", "{breakdown}");
    assert_eq!(breakdown["rows"][0]["attempts"], 2, "{breakdown}");
    assert_eq!(
        breakdown["status"]["observedPicos"], "103800000",
        "{breakdown}"
    );
    assert_eq!(breakdown["status"]["pendingRiskPicos"], "0", "{breakdown}");

    let error = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"auto","input":"exhausted generation","max_output_tokens":32
        }),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert!(error.contains("value_quota_exhausted"), "{error}");
    assert_eq!(upstream.requests.lock().unwrap().len(), 2);
    server.abort();
}

#[tokio::test]
async fn devin_signed_shares_use_account_catalog_and_generate_on_each_surface() {
    let state = catalog_test_state("devin-surfaces");
    let (origin, upstream, server) = serve_devin_fixture().await;
    let account = install_devin_fixture(&state, &origin).await;
    let listing = signed_catalog_get(
        &state,
        "share-devin-codex",
        "/v1/models?app=codex",
        StatusCode::OK,
    )
    .await;
    assert_eq!(listing["source"], "devin_cli_model_configs");
    let row = listing["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "devin/swe-2")
        .unwrap();
    assert_eq!(row["reasoningEfforts"], json!(["low", "high"]));
    assert_eq!(row["defaultUid"], "swe-2-high");
    assert_eq!(row["defaultReasoningEffort"], "high");
    assert_eq!(row["selection"], "variant_preference");
    assert!(!listing.to_string().contains("$fixture"));
    let grok_request = signed_catalog_request(
        Request::builder()
            .uri("/v1/models?app=codex")
            .header("user-agent", "grok-shell/0.1.80 (linux)")
            .header("x-grok-client-identifier", "grok-cli")
            .body(Body::empty())
            .unwrap(),
        &unique_test_ingress_request_id("devin-grok-models"),
        Some("share-devin-codex"),
        crate::clients::router::ingress::SIGNATURE_VERSION_V2,
        chrono::Utc::now().timestamp_millis(),
        "share--client.router.test",
        "owner@example.com",
    )
    .await;
    let grok_listing = request_json(&state, grok_request, StatusCode::OK).await;
    let grok_row = grok_listing["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "devin/swe-2")
        .unwrap();
    assert_eq!(grok_row["model"], "devin/swe-2");
    assert_eq!(grok_row["name"], "devin/swe-2");
    assert_eq!(grok_row["api_backend"], "responses");
    assert_eq!(grok_row["supported_in_api"], true);
    assert_eq!(grok_row["reasoning_efforts"][1], json!({"value":"high"}));
    let manifest = signed_catalog_get(
        &state,
        "share-devin-codex",
        "/v1/models?client_version=0.175.0&expectedProviderId=devin-codex",
        StatusCode::OK,
    )
    .await;
    assert!(manifest.get("data").is_none());
    let model = &manifest["models"][0];
    assert_eq!(model["slug"], "devin/swe-2");
    assert_eq!(model["shell_type"], "shell_command");
    assert_eq!(model["use_responses_lite"], true);
    assert_eq!(model["tool_mode"], "code_mode_only");
    assert_eq!(model["default_reasoning_level"], "high");
    assert_eq!(model["input_modalities"], json!(["text", "image"]));
    assert!(!manifest.to_string().contains("$fixture"));
    signed_catalog_get(
        &state,
        "share-devin-codex",
        "/v1/models?client_version=0.175.0&expectedProviderId=other-provider",
        StatusCode::CONFLICT,
    )
    .await;
    for (app, path, input) in [
        (
            AppKind::Claude,
            "/v1/messages",
            json!({"messages":[{"role":"user","content":"ping"}],"max_tokens":32,
                "metadata":{"user_id":"user_fixture_account__session_claude-thread"}}),
        ),
        (
            AppKind::Codex,
            "/v1/responses",
            json!({"input":"ping","max_output_tokens":32,"prompt_cache_key":"responses-thread"}),
        ),
        (
            AppKind::Codex,
            "/v1/chat/completions",
            json!({"messages":[{"role":"user","content":"ping"}],"max_tokens":32,"conversation_id":"chat-thread"}),
        ),
    ] {
        for streamed in [false, true] {
            let mut input = input.clone();
            input["model"] = json!("devin/swe-2");
            input["stream"] = json!(streamed);
            let body = call_devin(&state, app, path, input, StatusCode::OK).await;
            if streamed {
                let events = devin_events(&body);
                match path {
                    "/v1/messages" => assert_eq!(
                        events
                            .iter()
                            .filter(|event| event["type"] == "message_stop")
                            .count(),
                        1,
                        "{body}"
                    ),
                    "/v1/responses" => assert_eq!(
                        events
                            .iter()
                            .filter(|event| event["type"] == "response.completed")
                            .count(),
                        1,
                        "{body}"
                    ),
                    _ => assert_eq!(body.matches("data: [DONE]").count(), 1, "{body}"),
                }
                assert!(body.contains("你"), "{body}");
            } else {
                assert!(body.contains("hello 你"), "{body}");
                let value: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(
                    value["usage"]["output_tokens"]
                        .as_u64()
                        .or_else(|| value["usage"]["completion_tokens"].as_u64()),
                    Some(2)
                );
            }
        }
    }
    let account = state.find_account_by_id(&account).await.unwrap();
    let quota = crate::clients::oauth::quota::refresh_account_quota(
        &state.http_client().await,
        &account,
        crate::infra::time::now_ms() as i64,
        true,
        60_000,
        3_000,
    )
    .await
    .unwrap();
    let crate::clients::oauth::quota::QuotaRefreshResult::Updated { update, .. } = quota else {
        panic!("missing quota update")
    };
    assert_eq!(update.quota.unwrap().tiers[1].utilization, Some(1.0));
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 6);
    for pair in requests.chunks_exact(2) {
        assert_eq!(pair[0].session.id, pair[1].cascade_id);
        assert_eq!((pair[0].session.turn, pair[1].session.turn), (0, 1));
    }
    server.abort();
}

#[tokio::test]
async fn devin_scopes_the_upstream_session_to_the_conversation_and_signed_binding() {
    const SHARE: &str = "share-devin-codex";
    const OTHER_SHARE: &str = "share-devin-second";
    const OWNER: &str = "owner@example.com";
    const THREAD: &str = "8176cf8a-feff-44c1-8e3e-b10f6d737ae1";
    let state = catalog_test_state("devin-session-identity");
    let (origin, upstream, server) = serve_devin_fixture().await;
    let account_id = install_devin_fixture(&state, &origin).await;
    state
        .mutate_shares_immediate(|store| {
            let share = store
                .shares
                .iter_mut()
                .find(|share| share.id == SHARE)
                .unwrap();
            share.free_access = true;
            share.previous_response_cache_enabled = false;
        })
        .await
        .unwrap();

    let send = |share, user, headers, mut body: Value| {
        let upstream = &upstream;
        let state = &state;
        body["model"] = json!("devin/swe-2");
        if body["input"].is_null() {
            body["input"] = json!("ping");
        }
        async move {
            call_devin_as(
                state,
                share,
                user,
                "/v1/responses",
                headers,
                body,
                StatusCode::OK,
            )
            .await;
            let requests = upstream.requests.lock().unwrap();
            let request = requests.last().unwrap();
            assert_eq!(request.session.id, request.cascade_id);
            (
                uuid::Uuid::parse_str(&request.session.id).unwrap(),
                request.session.turn,
            )
        }
    };
    let (first, turn) = send(
        SHARE,
        OWNER,
        &[
            ("session-id", "parent"),
            ("thread-id", THREAD),
            ("x-client-request-id", "request-1"),
        ],
        json!({"prompt_cache_key":"shared-prefix"}),
    )
    .await;
    assert_eq!(turn, 0);
    assert_ne!(first.to_string(), THREAD);
    let next = send(
        SHARE,
        OWNER,
        &[("x-client-request-id", "request-2")],
        json!({"sessionId":THREAD, "prompt_cache_key":"different-prefix", "stream":true,
            "input":[{"role":"user","content":"one"},{"role":"user","content":"two"}]}),
    )
    .await;
    assert_eq!(next, (first, 1));
    assert_eq!(upstream.requests.lock().unwrap()[1].session.boundary, 0);

    let other_thread = send(
        SHARE,
        OWNER,
        &[("session-id", "parent"), ("thread-id", "child")],
        json!({"prompt_cache_key":"shared-prefix"}),
    )
    .await;
    let other_user = send(
        SHARE,
        "reader@example.com",
        &[],
        json!({"session_id":THREAD}),
    )
    .await;
    for (id, turn) in [other_thread, other_user] {
        assert_ne!(id, first);
        assert_eq!(turn, 0);
    }
    let request_only = &[("x-client-request-id", "request-without-session")][..];
    let (anonymous, _) = send(SHARE, OWNER, request_only, json!({})).await;
    let (fresh, turn) = send(
        SHARE,
        OWNER,
        request_only,
        json!({"session_id":"invalid id"}),
    )
    .await;
    assert_ne!(anonymous, fresh);
    assert_eq!(turn, 0);

    state
        .mutate_accounts_immediate(move |store| {
            store
                .accounts
                .iter_mut()
                .find(|a| a.id == account_id)
                .unwrap()
                .token_refresh_generation += 1;
        })
        .await
        .unwrap();
    let (rotated, turn) = send(SHARE, OWNER, &[], json!({"session_id":THREAD})).await;
    assert_ne!(rotated, first);
    assert_eq!(turn, 0);
    // A Provider can publish one Share at a time. Rebind it to isolate the Share dimension.
    assert!(state
        .delete_share_immediate(SHARE)
        .await
        .unwrap()
        .unwrap()
        .is_some());
    configure_test_share_binding(
        &state,
        OTHER_SHARE,
        AppKind::Codex,
        "devin-codex".into(),
        ProviderType::DevinOAuth,
    )
    .await;
    let (rebound, turn) = send(OTHER_SHARE, OWNER, &[], json!({"session_id":THREAD})).await;
    assert_ne!(rebound, rotated);
    assert_eq!(turn, 0);
    server.abort();
}

#[tokio::test]
async fn devin_responses_can_replay_one_binding_and_compact() {
    let state = catalog_test_state("devin-replay");
    let (origin, upstream, server) = serve_devin_fixture().await;
    let account_id = install_devin_fixture(&state, &origin).await;
    let first = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","input":"first","stream":false}),
        StatusCode::OK,
    )
    .await;
    let first: Value = serde_json::from_str(&first).unwrap();
    let second = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","previous_response_id":first["id"],"input":"second",
            "prompt_cache_key":"cache-hint-only"}),
        StatusCode::OK,
    )
    .await;
    let second: Value = serde_json::from_str(&second).unwrap();
    call_devin(
        &state, AppKind::Codex, "/v1/responses",
        json!({"model":"devin/swe-2","previous_response_id":second["id"],"input":"third","stream":true}),
        StatusCode::OK,
    ).await;
    {
        let requests = upstream.requests.lock().unwrap();
        for (turn, request) in requests.iter().enumerate() {
            assert_eq!(request.session.id, requests[0].session.id);
            assert_eq!(request.cascade_id, requests[0].session.id);
            assert_eq!(request.session.turn, turn as u32);
        }
        let prompts = &requests[1].prompts;
        assert_eq!(prompts.len(), 3);
        assert_eq!(prompts[0].text.as_deref(), Some("first"));
        assert_eq!(prompts[1].text.as_deref(), Some("hello 你"));
    }
    let compacted = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses/compact",
        json!({"model":"devin/swe-2","session_id":"compact-thread","input":"some conversation"}),
        StatusCode::OK,
    )
    .await;
    let compacted: Value = serde_json::from_str(&compacted).unwrap();
    assert_eq!(compacted["object"], "response.compaction");
    let capsule = &compacted["output"][0];
    assert_eq!(capsule["type"], "compaction");
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","session_id":"compact-thread","input":[capsule,{"role":"user","content":"continue"}]}),
        StatusCode::OK,
    )
    .await;
    assert!(upstream.requests.lock().unwrap().last().unwrap().prompts[0]
        .text
        .as_deref()
        .unwrap()
        .contains("hello 你"));
    state
        .mutate_accounts_immediate(|store| {
            let account = store
                .accounts
                .iter_mut()
                .find(|entry| entry.id == account_id)
                .unwrap();
            account.token_refresh_generation += 1;
        })
        .await
        .unwrap();
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2","previous_response_id":first["id"],"input":"stale continuation"
        }),
        StatusCode::CONFLICT,
    )
    .await;
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    assert_eq!(requests[3].session.id, requests[4].cascade_id);
    assert_ne!(requests[3].session.id, requests[0].session.id);
    assert_eq!((requests[3].session.turn, requests[4].session.turn), (0, 1));
    server.abort();
}

#[tokio::test]
async fn devin_trailer_failure_never_retries_after_stream_output_or_marks_success() {
    let state = catalog_test_state("devin-errors");
    let (origin, upstream, server) = serve_devin_fixture().await;
    let id = install_devin_fixture(&state, &origin).await;
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","input":"retry"}),
        StatusCode::OK,
    )
    .await;
    {
        let requests = upstream.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].encode_to_vec(), requests[1].encode_to_vec());
        assert_eq!(requests[1].session.turn, 0);
    }
    for command in ["truncate", "trailing-data"] {
        let body = call_devin(
            &state,
            AppKind::Codex,
            "/v1/responses",
            json!({"model":"devin/swe-2","input":command,"stream":true}),
            StatusCode::OK,
        )
        .await;
        assert_eq!(body.matches("event: response.failed").count(), 1, "{body}");
        assert!(!body.contains("response.completed"), "{body}");
    }
    let body = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","input":"trailer-error","stream":true}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(body.matches("event: response.failed").count(), 1, "{body}");
    assert!(!body.contains("response.completed"), "{body}");
    assert_eq!(upstream.requests.lock().unwrap().len(), 5);
    assert!(state
        .find_account_by_id(&id)
        .await
        .unwrap()
        .rate_limited_until
        .is_some());
    state
        .mutate_accounts_immediate(|store| {
            store
                .accounts
                .iter_mut()
                .find(|account| account.id == id)
                .unwrap()
                .rate_limited_until = None;
        })
        .await
        .unwrap();
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","input":"unauthorized"}),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert!(state.find_account_by_id(&id).await.unwrap().needs_relogin);
    assert_eq!(upstream.requests.lock().unwrap().len(), 6);
    server.abort();
}

#[tokio::test]
async fn devin_signed_reasoning_preserves_claude_block_order_and_original_history() {
    let state = catalog_test_state("devin-signed-thinking");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let body = call_devin(
        &state,
        AppKind::Claude,
        "/v1/messages",
        json!({
            "model":"devin/swe-2","max_tokens":64,"stream":true,
            "messages":[{"role":"user","content":"signed-thinking"}]
        }),
        StatusCode::OK,
    )
    .await;
    let events = devin_events(&body);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["content_block"]["type"] == "thinking")
            .count(),
        1
    );
    let signature_index = events
        .iter()
        .position(|event| event["delta"]["type"] == "signature_delta")
        .unwrap();
    let signature_event = &events[signature_index];
    assert_eq!(events[signature_index + 1]["type"], "content_block_stop");
    assert_eq!(
        events[signature_index + 1]["index"],
        signature_event["index"]
    );
    assert_eq!(events[signature_index + 2]["content_block"]["type"], "text");
    call_devin(&state, AppKind::Claude, "/v1/messages", json!({
        "model":"devin/swe-2","max_tokens":64,
        "messages":[
            {"role":"user","content":"signed-thinking"},
            {"role":"assistant","content":[
                {"type":"thinking","thinking":"Reviewing the request.","signature":signature_event["delta"]["signature"]},
                {"type":"text","text":"hello"}
            ]},
            {"role":"user","content":"continue"}
        ]
    }), StatusCode::OK).await;
    assert!(upstream.requests.lock().unwrap()[1]
        .prompts
        .iter()
        .any(|prompt| {
            prompt.signature == b"fixture-signature" && prompt.signature_type == "anthropic"
        }));

    let response = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2","input":"signed-thinking"
        }),
        StatusCode::OK,
    )
    .await;
    let mut response: Value = serde_json::from_str(&response).unwrap();
    let mut reasoning = response["output"][0].take();
    reasoning["summary"] = json!([{"type":"summary_text","text":"client-supplied summary"}]);
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2","input":[reasoning,{"role":"user","content":"continue"}]
        }),
        StatusCode::OK,
    )
    .await;
    assert!(upstream.requests.lock().unwrap()[3]
        .prompts
        .iter()
        .any(|prompt| {
            prompt.thinking == "Reviewing the request." && prompt.signature == b"fixture-signature"
        }));
    server.abort();
}

#[tokio::test]
async fn devin_incomplete_tools_are_omitted_from_chat_and_responses() {
    let state = catalog_test_state("devin-partial-tool");
    let (origin, _, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let chat = call_devin(
        &state,
        AppKind::Codex,
        "/v1/chat/completions",
        json!({
            "model":"devin/swe-2","messages":[{"role":"user","content":"partial-tool"}],
            "tools":[{"type":"function","function":{"name":"write_note"}}]
        }),
        StatusCode::OK,
    )
    .await;
    let chat: Value = serde_json::from_str(&chat).unwrap();
    assert_eq!(chat["choices"][0]["finish_reason"], "length");
    assert!(chat["choices"][0]["message"].get("tool_calls").is_none());

    let responses = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2","input":"partial-tool","stream":true,
            "tools":[{"type":"function","name":"write_note"}]
        }),
        StatusCode::OK,
    )
    .await;
    let events = devin_events(&responses);
    assert!(events
        .iter()
        .all(|event| event["type"] != "response.output_item.added"));
    let incomplete = events
        .iter()
        .find(|event| event["type"] == "response.incomplete")
        .unwrap();
    assert_eq!(incomplete["response"]["output"], json!([]));
    server.abort();
}

#[tokio::test]
async fn devin_authorization_is_admin_bound_single_use_and_replaceable() {
    let state = catalog_test_state("devin-oauth-flow");
    let first = crate::clients::oauth::devin::DevinAuthorization::new_manual();
    let id = first.state().to_owned();
    state
        .start_devin_login("owner-one".into(), first, None, 1_000)
        .await;
    assert!(state
        .take_devin_authorization("owner-two", &id, 1_001)
        .await
        .is_none());
    assert!(state
        .take_devin_authorization("owner-one", &id, 1_001)
        .await
        .is_some());
    assert!(state
        .take_devin_authorization("owner-one", &id, 1_001)
        .await
        .is_none());
    let next = crate::clients::oauth::devin::DevinAuthorization::new_manual();
    let next_id = next.state().to_owned();
    state
        .start_devin_login("owner-one".into(), next, None, 1_002)
        .await;
    assert!(state
        .close_devin_login("owner-one", &id, 1_003)
        .await
        .is_none());
    assert!(state
        .take_devin_authorization("owner-one", &next_id, 301_002)
        .await
        .is_none());
}

#[tokio::test]
async fn devin_responses_lite_exec_round_trips_with_and_without_server_replay() {
    let state = catalog_test_state("devin-responses-lite");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let declarations = json!({
        "type":"additional_tools", "role":"developer",
        "tools":[{"type":"namespace","name":"functions","tools":[
            {"type":"custom","name":"exec","description":"Original Codex tool reference"},
            {"type":"function","name":"wait","description":"Wait for an active tool call","parameters":{"type":"object"}}
        ]}]
    });
    let user = json!({"role":"user","content":"read the fixture"});
    for store in [false, true] {
        let first = call_devin(
            &state,
            AppKind::Codex,
            "/v1/responses",
            json!({
                "model":"devin/swe-2","input":[declarations,user],
                "parallel_tool_calls":false,"stream":true,"store":store
            }),
            StatusCode::OK,
        )
        .await;
        let events = devin_events(&first);
        let terminal = events.last().unwrap();
        assert_eq!(terminal["type"], "response.completed");
        let call = &terminal["response"]["output"][0];
        assert_eq!(call["type"], "custom_tool_call");
        assert_eq!(call["name"], "exec");
        assert_eq!(call["namespace"], "functions");
        assert!(call["input"].as_str().unwrap().contains("cat probe.txt"));
        let output = json!({
            "type":"custom_tool_call_output","call_id":call["call_id"],"output":"fixture file contents"
        });
        let input = if store {
            json!({"input":[output],"previous_response_id":terminal["response"]["id"]})
        } else {
            json!({"input":[declarations,user,call,output],"store":false})
        };
        let mut input = input;
        input["model"] = json!("devin/swe-2");
        input["stream"] = json!(true);
        let next = call_devin(
            &state,
            AppKind::Codex,
            "/v1/responses",
            input,
            StatusCode::OK,
        )
        .await;
        let events = devin_events(&next);
        let terminal = events.last().unwrap();
        assert_eq!(terminal["type"], "response.completed");
        assert_eq!(
            terminal["response"]["output"][0]["content"][0]["text"],
            "fixture file contents"
        );
    }
    for (index, request) in upstream.requests.lock().unwrap().iter().enumerate() {
        let [exec, wait] = request.tools.as_slice() else {
            panic!("expected the inline tools on each upstream request");
        };
        assert_eq!(exec.name, "functions__exec");
        assert!(exec.description.contains("Codex's tool runtime"));
        assert!(!exec.description.contains("Original Codex tool reference"));
        let schema: Value = serde_json::from_slice(&exec.parameters).unwrap();
        assert_eq!(schema["properties"]["input"]["type"], "string");
        assert_eq!(wait.name, "functions__wait");
        assert_eq!(wait.description, "Wait for an active tool call");
        if index % 2 == 1 {
            assert!(request
                .prompts
                .iter()
                .flat_map(|prompt| &prompt.calls)
                .any(|call| { call.name == "functions__exec" && call.id == "devin/read-fixture" }));
            assert!(request.prompts.iter().any(|prompt| prompt.source == 4
                && prompt.result_id == "devin/read-fixture"
                && prompt.text.as_deref() == Some("fixture file contents")));
        }
    }
    assert_eq!(upstream.requests.lock().unwrap().len(), 4);
    server.abort();
}

#[tokio::test]
async fn devin_serial_tool_calls_continue_one_at_a_time_and_parallel_calls_keep_their_ids() {
    let state = catalog_test_state("devin-tool-call-batch");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let declarations = json!({"type":"additional_tools","role":"developer","tools":[
        {"type":"namespace","name":"functions","tools":[{"type":"custom","name":"exec"}]},
        {"type":"tool_search","execution":"client"}
    ]});
    let history = vec![
        declarations,
        json!({"role":"user","content":"read both fixtures"}),
    ];
    let route = "/v1/responses";
    for store in [false, true] {
        let mut body = json!({
            "model":"devin/swe-2","instructions":"Fixture instructions.","input":history,
            "parallel_tool_calls":false,"stream":true,"store":store
        });
        for (expected, result) in [
            ("left", "left fixture result"),
            ("right", "fixture file contents"),
        ] {
            let events = devin_events(
                &call_devin(&state, AppKind::Codex, route, body.clone(), StatusCode::OK).await,
            );
            let terminal = events.last().unwrap();
            assert_eq!(terminal["type"], "response.completed", "{terminal}");
            let published = terminal["response"]["output"].as_array().unwrap();
            let [reasoning, call] = published.as_slice() else {
                panic!("expected signed reasoning and one tool call: {published:?}");
            };
            assert!(reasoning["encrypted_content"].is_string());
            assert_eq!(call["type"], "custom_tool_call");
            assert_eq!(call["namespace"], "functions");
            assert_eq!(call["name"], "exec");
            assert_eq!(call["input"], expected);
            let done: Vec<_> = events
                .iter()
                .filter(|e| {
                    e["type"] == "response.output_item.done"
                        && e["item"]["type"] == "custom_tool_call"
                })
                .collect();
            assert_eq!(done.len(), 1);
            assert_eq!(done[0]["item"], *call);
            assert_eq!(done[0]["output_index"], 1);
            let output =
                json!({"type":"custom_tool_call_output","call_id":call["call_id"],"output":result});
            if store {
                body["previous_response_id"] = terminal["response"]["id"].clone();
                body["input"] = json!([output]);
            } else {
                body["input"].as_array_mut().unwrap().extend([
                    reasoning.clone(),
                    call.clone(),
                    output,
                ]);
            }
        }
        body["stream"] = json!(false);
        let final_response: Value = serde_json::from_str(
            &call_devin(&state, AppKind::Codex, route, body, StatusCode::OK).await,
        )
        .unwrap();
        assert_eq!(
            final_response["output"][0]["content"][0]["text"],
            "fixture file contents"
        );
        let requests = upstream.requests.lock().unwrap();
        let second = &requests[requests.len() - 2];
        assert!(second.system.starts_with("Fixture instructions.\n\n"));
        assert!(second.system.contains("at most one tool call per turn"));
        assert!(second
            .prompts
            .iter()
            .any(|p| p.signature == b"fixture-signature"));
        let calls: Vec<_> = second
            .prompts
            .iter()
            .flat_map(|p| &p.calls)
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(calls, ["devin/left"]);
        let last = requests.last().unwrap();
        let results: Vec<_> = last
            .prompts
            .iter()
            .filter(|p| p.source == 4)
            .map(|p| p.result_id.as_str())
            .collect();
        assert_eq!(results, ["devin/left", "devin/right"]);
    }
    for parallel in [Some(true), None] {
        let mut body = json!({"model":"devin/swe-2","instructions":"Fixture instructions.","input":history,"stream":true});
        if let Some(parallel) = parallel {
            body["parallel_tool_calls"] = json!(parallel);
        }
        let events =
            devin_events(&call_devin(&state, AppKind::Codex, route, body, StatusCode::OK).await);
        let terminal = events.last().unwrap();
        assert_eq!(terminal["type"], "response.completed", "{terminal}");
        let output = terminal["response"]["output"].as_array().unwrap();
        let [reasoning, left, right] = output.as_slice() else {
            panic!("expected signed reasoning and both calls: {output:?}");
        };
        assert!(reasoning["encrypted_content"].is_string());
        assert_eq!(left["input"], "left");
        assert_eq!(right["input"], "right");
        assert_ne!(left["call_id"], right["call_id"]);
        assert_eq!(
            upstream.requests.lock().unwrap().last().unwrap().system,
            "Fixture instructions."
        );
    }
    server.abort();
}

#[tokio::test]
async fn devin_grok_shell_responses_stream_uses_the_codex_surface() {
    let state = catalog_test_state("devin-grok-shell-stream");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let body = call_devin_as(
        &state,
        "share-devin-codex",
        "owner@example.com",
        "/v1/responses",
        &[
            ("user-agent", "grok-shell/0.1.80 (linux)"),
            ("x-grok-client-identifier", "grok-cli"),
        ],
        json!({
            "model":"devin/swe-2",
            "input":"fixture",
            "reasoning":{"effort":"high"},
            "stream":true,
            "store":false
        }),
        StatusCode::OK,
    )
    .await;
    let events = devin_events(&body);
    assert_eq!(events.first().unwrap()["type"], "response.created");
    assert_eq!(events.last().unwrap()["type"], "response.completed");
    assert_eq!(upstream.requests.lock().unwrap().len(), 1);
    server.abort();
}

#[tokio::test]
async fn devin_codex_177_compatibility_filters_tools_media_and_orphan_results() {
    let state = catalog_test_state("devin-codex-177-compat");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let instructions = concat!(
        "You are GPT-5.2 running in the Codex CLI, a terminal-based coding assistant.\n",
        "Approvals are your mechanism to get user consent to run shell commands without the sandbox. ",
        "`approval_policy` is `unless-trusted`: The harness will escalate most commands for user approval.\n",
        "## Escalation Requests\n",
        "IMPORTANT: To request approval to execute a command that will require escalated privileges:\n",
        "While commands are running inside the sandbox, here are some scenarios that will require escalation outside the sandbox:\n",
        "Use full escalation only when sandboxed additional permissions cannot satisfy the task.\n",
        "Filesystem sandboxing defines which files can be read or written. `sandbox_mode` is `read-only`."
    );
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2",
            "instructions":instructions,
            "tool_choice":{"type":"function","namespace":"mcp__codex_app","name":"automation_update"},
            "input":[
                {"type":"additional_tools","role":"developer","tools":[
                    {"type":"namespace","name":"mcp__codex_app","tools":[
                        {"type":"function","name":"automation_update","description":"Recurring automation","parameters":{"type":"object"}},
                        {"type":"function","name":"read_resource","description":"Read a resource","parameters":{"type":"object"}}
                    ]}
                ]},
                {"type":"function_call_output","call_id":"call_missing","output":""},
                {"type":"message","role":"user","content":[
                    {"type":"input_file","filename":"notes.pdf","file_data":"JVBERi0="},
                    {"type":"input_image","image_url":"https://example.invalid/remote.png"},
                    {"type":"input_text","text":"fixture"}
                ]}
            ]
        }),
        StatusCode::OK,
    )
    .await;
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2",
            "input":[{"type":"message","role":"user","content":[
                {"type":"input_file","filename":"notes.pdf","file_data":"JVBERi0="}
            ]}]
        }),
        StatusCode::BAD_REQUEST,
    )
    .await;

    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert!(request
        .tools
        .iter()
        .all(|tool| !tool.name.contains("automation_update")));
    assert_eq!(request.tools.len(), 1);
    assert_eq!(request.tools[0].name, "mcp__codex_app__read_resource");
    assert!(!request.system.contains("escalate most commands"));
    assert!(!request.system.contains("escalated privileges"));
    assert!(!request.system.contains("escalation outside the sandbox"));
    assert!(request
        .system
        .contains("present most commands for user approval"));
    assert!(request
        .system
        .contains("require approval outside the active sandbox"));
    assert!(request.system.contains("`sandbox_mode` is `read-only`"));
    assert!(request.prompts.iter().any(|prompt| prompt.source == 1
        && prompt.text.as_deref().is_some_and(|text| text
            .contains("Tool result for unavailable call call_missing")
            && text.contains("{}"))));
    assert!(request.prompts.iter().any(|prompt| prompt.source == 1
        && prompt.text.as_deref() == Some("fixture")
        && prompt.images.is_empty()));
    server.abort();
}

#[tokio::test]
async fn devin_inline_tools_obey_resets_selection_and_local_execution() {
    let state = catalog_test_state("devin-inline-tool-policy");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let input = json!([
        {"type":"additional_tools","role":"developer","tools":[
            {"type":"function","name":"read_fixture","description":"Inline description","parameters":{"type":"object"}},
            {"type":"function","name":"list_fixtures","parameters":{"type":"object"}}
        ]},
        {"role":"user","content":"fixture"}
    ]);
    for controls in [
        json!({"tools":[]}),
        json!({"tools":null}),
        json!({"tool_choice":"none"}),
    ] {
        let mut body = json!({"model":"devin/swe-2","input":input});
        body.as_object_mut()
            .unwrap()
            .extend(controls.as_object().unwrap().clone());
        call_devin(
            &state,
            AppKind::Codex,
            "/v1/responses",
            body,
            StatusCode::OK,
        )
        .await;
    }
    let mut selected = input.clone();
    selected[1]["content"] = json!("read the fixture");
    let body = json!({
        "model":"devin/swe-2","input":selected,
        "tools":[{"type":"function","name":"read_fixture","description":"Top-level description","parameters":{"type":"object"}}],
        "tool_choice":"auto"
    });
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        body,
        StatusCode::OK,
    )
    .await;
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2","input":input,
            "tools":[{"type":"function","name":"deferred_fixture","defer_loading":true,"parameters":{"type":"object"}}]
        }),
        StatusCode::OK,
    )
    .await;
    let hosted = json!({"model":"devin/swe-2","input":[
        {"type":"additional_tools","role":"developer","tools":[{"type":"tool_search","execution":"server"}]},
        {"role":"user","content":"fixture"}
    ]});
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        hosted,
        StatusCode::BAD_REQUEST,
    )
    .await;
    for (execution, status) in [
        ("client", StatusCode::OK),
        ("server", StatusCode::BAD_REQUEST),
    ] {
        call_devin(
            &state,
            AppKind::Codex,
            "/v1/responses",
            json!({"model":"devin/swe-2","tools":[{"type":"tool_search","execution":"client"}],"input":[
                {"type":"tool_search_call","call_id":"search_fixture","execution":execution,"arguments":{"query":"fixture"}},
                {"type":"tool_search_output","call_id":"search_fixture","execution":execution,"status":"completed",
                 "tools":[{"type":"function","name":"discovered_fixture","parameters":{"type":"object"}}]},
                {"role":"user","content":"fixture"}
            ]}),
            status,
        )
        .await;
    }
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 6);
    assert!(requests[..3].iter().all(|r| r.tools.is_empty()));
    assert_eq!(requests[3].tools.len(), 2);
    assert_eq!(requests[3].tools[0].description, "Top-level description");
    assert_eq!(requests[4].tools.len(), 2);
    assert_eq!(requests[4].tools[0].description, "Inline description");
    assert_eq!(requests[5].tools.len(), 2);
    assert_eq!(requests[5].tools[1].name, "discovered_fixture");
    server.abort();
}

#[tokio::test]
async fn devin_codex_fallback_accepts_client_tools_with_default_cached_search() {
    let state = catalog_test_state("devin-codex-fallback-search");
    let (origin, upstream, server) =
        serve_devin_fixture_with_catalog(DEVIN_SWE_21_FIXTURE, &["swe-2-1-max"]).await;
    install_devin_fixture_with_settings(&state, &origin, json!({})).await;
    let command_parameters = json!({
        "type":"object","properties":{"cmd":{"type":"string"},"tty":{"type":"boolean"}},
        "required":["cmd"]
    });
    let stdin_parameters = json!({
        "type":"object","properties":{"session_id":{"type":"number"},"chars":{"type":"string"}},
        "required":["session_id"]
    });
    let request = json!({
        "model":"gpt-6.1-sol",
        "input":[
            {"type":"additional_tools","role":"developer","tools":[
                {"type":"namespace","name":"functions","tools":[{"type":"custom","name":"exec"}]}
            ]},
            {"role":"user","content":"fixture"}
        ],
        "stream":true,
        "tool_choice":"auto",
        "tools":[
            {"type":"function","name":"exec_command","parameters":command_parameters,
             "description":"Runs a command in a PTY, returning output or a session ID for ongoing interaction."},
            {"type":"function","name":"write_stdin","parameters":stdin_parameters,
             "description":"Writes characters to an existing unified exec session and returns recent output."},
            {"type":"web_search","external_web_access":false}
        ]
    });
    let response = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        request.clone(),
        StatusCode::OK,
    )
    .await;
    assert_eq!(
        devin_events(&response).last().unwrap()["type"],
        "response.completed"
    );

    for denied in [
        ("/tool_choice", json!("required")),
        ("/tool_choice", json!({"type":"web_search"})),
        ("/tools/2/external_web_access", json!(true)),
        (
            "/tools/2",
            json!({"type":"web_search","external_web_access":false,
            "filters":{"allowed_domains":["example.test"]}}),
        ),
        (
            "/tools",
            json!([{"type":"web_search","external_web_access":false}]),
        ),
    ] {
        let mut body = request.clone();
        *body.pointer_mut(denied.0).unwrap() = denied.1;
        call_devin(
            &state,
            AppKind::Codex,
            "/v1/responses",
            body,
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.model_uid, "swe-2-1-max");
    assert_eq!(
        request
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["exec_command", "write_stdin", "functions__exec"]
    );
    assert_eq!(
        request.tools[0].description,
        "Run a command in the local Codex shell. Returns its output or a session ID for further interaction."
    );
    assert_eq!(
        request.tools[1].description,
        "Send input to an active Codex shell session. Use an empty string to poll for output."
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&request.tools[0].parameters).unwrap(),
        command_parameters
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&request.tools[1].parameters).unwrap(),
        stdin_parameters
    );
    server.abort();
}

#[tokio::test]
async fn devin_request_rejections_have_a_stable_scope_in_http_and_sse() {
    let state = catalog_test_state("devin-request-rejections");
    let (origin, upstream, server) = serve_devin_fixture().await;
    let account = install_devin_fixture(&state, &origin).await;
    for (input, code, scope) in [
        (
            "content-policy",
            "tokenswitch_devin_content_policy_blocked",
            Some("request"),
        ),
        (
            "tool-configuration",
            "tokenswitch_devin_tool_configuration_rejected",
            Some("request"),
        ),
        (
            "model-forbidden",
            "tokenswitch_devin_model_access_denied",
            Some("provider_account"),
        ),
        (
            "unknown-forbidden",
            "tokenswitch_devin_upstream_forbidden",
            None,
        ),
        (
            "opaque-forbidden",
            "tokenswitch_devin_upstream_forbidden",
            None,
        ),
    ] {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/v1/responses")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"model":"devin/swe-2","input":input,"stream":true}).to_string(),
            ))
            .unwrap();
        let request =
            router_ingress_request(request, "devin-test", Some("share-devin-codex")).await;
        let response = app_router(state.clone()).oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(response.headers()["x-tokenswitch-error-code"], code);
        assert_eq!(
            response
                .headers()
                .get("x-tokenswitch-error-scope")
                .and_then(|v| v.to_str().ok()),
            scope
        );
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let response: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(response["error"]["code"], code);
        assert_eq!(response["error"]["details"]["retryable"], false);
        assert!(!response.to_string().contains("fixture-upstream-details"));
    }
    let body = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","input":"content-policy-after-output","stream":true}),
        StatusCode::OK,
    )
    .await;
    let events = devin_events(&body);
    assert!(events
        .iter()
        .any(|event| event["type"] == "response.output_text.delta"));
    let terminal = events.last().unwrap();
    assert_eq!(terminal["type"], "response.failed");
    assert_eq!(
        terminal["response"]["error"]["code"],
        "tokenswitch_devin_content_policy_blocked"
    );
    assert_eq!(terminal["response"]["error"]["scope"], "request");
    assert_eq!(terminal["response"]["error"]["retryable"], false);
    assert!(!body.contains("fixture-upstream-details"));
    assert_eq!(upstream.requests.lock().unwrap().len(), 6);
    assert!(
        !state
            .accounts_snapshot()
            .await
            .find_for_provider(ProviderType::DevinOAuth, Some(&account))
            .unwrap()
            .needs_relogin
    );
    server.abort();
}

#[tokio::test]
async fn devin_claude_rejections_preserve_the_system_blocks_and_the_actual_cause() {
    const PROJECT_RULE: &str = "Project access is read-only.\r\n  Ask before making changes.  ";
    let state = catalog_test_state("devin-claude-rejections");
    let (origin, upstream, server) = serve_devin_fixture().await;
    let account = install_devin_fixture(&state, &origin).await;
    let cases = [
        (
            "fixture-identity-marker",
            "ping",
            "tokenswitch_devin_upstream_forbidden",
            None,
        ),
        (
            "fixture-workflow-marker",
            "ping",
            "tokenswitch_devin_content_policy_blocked",
            Some("request"),
        ),
        (
            "ordinary system",
            "content-policy",
            "tokenswitch_devin_content_policy_blocked",
            Some("request"),
        ),
        (
            "ordinary system",
            "tool-configuration",
            "tokenswitch_devin_tool_configuration_rejected",
            Some("request"),
        ),
        (
            "ordinary system",
            "model-forbidden",
            "tokenswitch_devin_model_access_denied",
            Some("provider_account"),
        ),
        (
            "ordinary system",
            "opaque-forbidden",
            "tokenswitch_devin_upstream_forbidden",
            None,
        ),
    ];
    for (system, input, code, scope) in cases {
        for stream in [false, true] {
            let body = json!({"model":"devin/swe-2","max_tokens":128000,"stream":stream,
                "system":[
                    {"type":"text","text":"x-anthropic-billing-header: fixture"},
                    {"type":"text","text":system},
                    {"type":"text","text":PROJECT_RULE,"cache_control":{"type":"ephemeral"}}
                ],
                "messages":[{"role":"user","content":input}]});
            let req = Request::post("/v1/messages")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let req =
                router_ingress_request(req, "devin-claude-denial", Some("share-devin-claude"))
                    .await;
            let response = app_router(state.clone()).oneshot(req).await.unwrap();
            let status = if scope == Some("request") {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::FORBIDDEN
            };
            assert_eq!(response.status(), status);
            assert_eq!(response.headers()["x-tokenswitch-error-code"], code);
            assert_eq!(
                response
                    .headers()
                    .get("x-tokenswitch-error-scope")
                    .and_then(|v| v.to_str().ok()),
                scope
            );
            assert_eq!(response.headers()["x-should-retry"], "false");
            let id = response.headers()["x-tokenswitch-request-id"]
                .to_str()
                .unwrap()
                .to_owned();
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["type"], "error");
            assert_eq!(body["error"]["code"], code);
            assert_eq!(
                body["error"]["type"],
                if status == StatusCode::BAD_REQUEST {
                    "invalid_request_error"
                } else {
                    "permission_error"
                }
            );
            assert_eq!(body["request_id"], id);
            if code == "tokenswitch_devin_upstream_forbidden" {
                let message = body["error"]["message"].as_str().unwrap();
                assert!(message.contains(&id));
                assert!(message.contains("signing in again will not resolve it"));
            }
            assert_eq!(body["error"]["details"]["retryable"], false);
            assert!(!body.to_string().contains("fixture-"));
            let events = state.audit_log().read_batch(None, 256).unwrap().events;
            let terminal = events
                .iter()
                .find(|e| {
                    e.request_id.as_ref() == Some(&id) && e.event == "inference.request.rejected"
                })
                .unwrap();
            assert_eq!(terminal.stage.as_deref(), Some("upstream_response"));
            assert_eq!(terminal.error_code.as_deref(), Some(code));
            assert_eq!(terminal.status_code, Some(status.as_u16()));
            assert_eq!(terminal.upstream_status, Some(403));
            let requests = upstream.requests.lock().unwrap();
            assert_eq!(
                requests.last().unwrap().system,
                format!("{system}\n\n{PROJECT_RULE}")
            );
        }
    }
    let account = state.find_account_by_id(&account).await.unwrap();
    assert!(!account.needs_relogin && account.rate_limited_until.is_none());
    assert_eq!(upstream.requests.lock().unwrap().len(), cases.len() * 2);
    server.abort();
}

#[tokio::test]
async fn devin_claude_stream_rejection_settles_once_after_delivered_text() {
    check_devin_claude_stream_rejection(true).await;
}

#[tokio::test]
async fn devin_claude_stream_rejection_settles_when_audit_collection_is_off() {
    check_devin_claude_stream_rejection(false).await;
}

async fn check_devin_claude_stream_rejection(audit_enabled: bool) {
    let state = catalog_test_state("devin-claude-late-rejection");
    let (origin, upstream, server) = serve_devin_fixture().await;
    let account = install_devin_fixture(&state, &origin).await;
    state.audit_log().set_enabled(audit_enabled);
    for (input, code, status, error_type) in [
        (
            "content-policy-after-output",
            "tokenswitch_devin_content_policy_blocked",
            400,
            "invalid_request_error",
        ),
        (
            "unknown-after-output",
            "tokenswitch_devin_upstream_forbidden",
            403,
            "permission_error",
        ),
        (
            "unauthenticated-after-output",
            "tokenswitch_devin_upstream_unauthenticated",
            401,
            "authentication_error",
        ),
    ] {
        let req = Request::post("/v1/messages")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"model":"devin/swe-2","max_tokens":64,"stream":true,
                "messages":[{"role":"user","content":input}]})
                .to_string(),
            ))
            .unwrap();
        let request_id = unique_test_ingress_request_id("devin-claude-late-error");
        let req = router_ingress_request_with_version_at(
            req,
            &request_id,
            Some("share-devin-claude"),
            crate::clients::router::ingress::SIGNATURE_VERSION_V2,
            chrono::Utc::now().timestamp_millis(),
        )
        .await;
        let response = app_router(state.clone()).oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        // A CLI stops reading as soon as it sees the terminal event, before polling EOF.
        let mut chunks = response.into_body().into_data_stream();
        let mut body = String::new();
        while let Some(bytes) = futures_util::StreamExt::next(&mut chunks).await {
            body.push_str(std::str::from_utf8(&bytes.unwrap()).unwrap());
            if body.contains("event: error\n") {
                break;
            }
        }
        drop(chunks);
        let events = devin_events(&body);
        assert!(events
            .iter()
            .any(|e| e["type"] == "content_block_delta" && e["delta"]["text"] == "partial answer"));
        let terminal = events.last().unwrap();
        assert_eq!(terminal["type"], "error");
        assert_eq!(terminal["error"]["code"], code);
        assert_eq!(terminal["error"]["type"], error_type);
        assert_eq!(terminal["error"]["status"], status);
        assert_eq!(terminal["error"]["retryable"], false);
        assert_eq!(events.iter().filter(|e| e["type"] == "error").count(), 1);
        assert!(!body.contains("message_stop") && !body.contains("fixture-upstream-details"));
        let audit = state.audit_log().read_batch(None, 128).unwrap().events;
        let mut request_events = audit
            .iter()
            .filter(|e| e.request_id.as_ref() == Some(&request_id));
        if audit_enabled {
            let event = request_events
                .find(|e| e.event == "inference.request.rejected")
                .unwrap();
            assert_eq!(event.error_code.as_deref(), Some(code));
            assert_eq!(event.status_code, Some(status));
            assert_eq!(
                event.upstream_status,
                Some(if status == 400 { 403 } else { status })
            );
            assert_eq!(event.stage.as_deref(), Some("upstream_response"));
            assert_eq!(event.stream_status.as_deref(), Some("failed"));
        } else {
            assert!(request_events.next().is_none());
        }
        if code == "tokenswitch_devin_upstream_forbidden" {
            assert!(terminal["error"]["message"]
                .as_str()
                .unwrap()
                .contains(&request_id));
        }
        let usage_failure = if status == 401 {
            "upstream_outcome_unknown"
        } else {
            code
        };
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let id = request_id.clone();
                let log = state
                    .query_usage(move |usage| usage.find_request(&id))
                    .await
                    .unwrap();
                if log.is_some_and(|log| {
                    log.status_code == status && log.failure_kind.as_deref() == Some(usage_failure)
                }) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Share usage must retain the terminal outcome");
        let account = state.find_account_by_id(&account).await.unwrap();
        assert_eq!(account.needs_relogin, status == 401);
    }
    assert_eq!(upstream.requests.lock().unwrap().len(), 3);
    server.abort();
}

#[tokio::test]
async fn devin_claude_messages_completes_a_client_tool_round_trip() {
    const PROJECT_RULE: &str = "  Project template revision 999.\r\nAccess is read-only.";
    const TASK_RULE: &str = "Use the local task tool when asked.";
    let system = format!("{PROJECT_RULE}\n\n{TASK_RULE}");
    let state = catalog_test_state("devin-claude-tool-result");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let mut request = json!({"model":"devin/swe-2","max_tokens":64,
        "system":system,
        "tools":[{"name":"TaskOutput","description":"Read the local task result.",
            "input_schema":{"type":"object","properties":{"task_id":{"type":"string"}},"required":["task_id"]}}],
        "messages":[{"role":"user","content":"task-output"}]});
    let first = call_devin(
        &state,
        AppKind::Claude,
        "/v1/messages",
        request.clone(),
        StatusCode::OK,
    )
    .await;
    let first: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(first["stop_reason"], "tool_use");
    let call = first["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["type"] == "tool_use")
        .unwrap();
    assert_eq!(call["name"], "TaskOutput");
    assert_eq!(call["input"], json!({"task_id":"fixture-task"}));
    request["messages"].as_array_mut().unwrap().extend([
        json!({"role":"assistant", "content":first["content"]}),
        json!({"role":"user", "content":[{"type":"tool_result","tool_use_id":call["id"],"content":"fixture task completed"}]})
    ]);
    request["stream"] = json!(true);
    request["system"] = json!([
        {"type":"text","text":PROJECT_RULE},
        {"type":"text","text":TASK_RULE}
    ]);
    request["tool_choice"] = json!({"type":"auto","disable_parallel_tool_use":true});
    let second = call_devin(
        &state,
        AppKind::Claude,
        "/v1/messages",
        request,
        StatusCode::OK,
    )
    .await;
    let events = devin_events(&second);
    assert_eq!(events.last().unwrap()["type"], "message_stop");
    assert!(events.iter().any(
        |event| event["type"] == "message_delta" && event["delta"]["stop_reason"] == "end_turn"
    ));
    let text: String = events
        .iter()
        .filter(|event| event["delta"]["type"] == "text_delta")
        .filter_map(|event| event["delta"]["text"].as_str())
        .collect();
    assert_eq!(text, "hello 你");
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].system, system);
    assert_eq!(
        requests[1].system,
        format!(
            "{system}\n\nMake at most one tool call per turn. Wait for its result before choosing another tool call."
        )
    );
    assert!(requests[1].prompts.iter().any(|p| p.source == 4
        && p.result_id == "devin/task-output"
        && p.text.as_deref() == Some("fixture task completed")));
    server.abort();
}

/// Claude Code system lines that Devin rejects are removed before the request
/// is sent. The fixture rejects them the way Devin did on 2026-12-10.
#[tokio::test]
async fn devin_claude_code_requests_omit_client_lines_that_devin_rejects() {
    const SECURITY: &str = "IMPORTANT: Assist with authorized security testing, defensive security, CTF challenges, and educational contexts. Refuse requests for destructive techniques, DoS attacks, mass targeting, supply chain compromise, or detection evasion for malicious purposes. Dual-use security tools (C2 frameworks, credential testing, exploit development) require clear authorization context: pentesting engagements, CTF competitions, security research, or defensive use cases.";
    let main = format!(
        "\nYou are an agent working with the user toward their goals.\n\n{SECURITY}\n\n# Environment\n - Primary working directory: /work\n - Claude Code is available as a CLI in the terminal, desktop app (Mac/Windows), web app (claude.ai/code), and IDE extensions (VS Code, JetBrains).\n - Fast mode for Claude Code gives faster output on this session's model."
    );
    let expected = "You are an agent working with the user toward their goals.\n\nIMPORTANT: Limit security assistance to explicitly permitted assessments, defense, CTFs and education. Refuse destructive activity, denial of service, mass targeting, supply-chain attacks and malicious evasion. Require clear authorization for every dual-use capability, including command and control, credential tests and exploit development. Restrict it to approved assessments, CTFs, research or defense.\n\n# Environment\n - Primary working directory: /work";
    let environment =
        "# Environment\nYou have been invoked in the following environment:\n - Platform: linux";
    let state = catalog_test_state("devin-claude-code-identity");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    for (entrypoint, identity) in [
        (
            "cli",
            "You are Claude Code, Anthropic's official CLI for Claude.",
        ),
        (
            "sdk-cli",
            "You are a Claude agent, built on Anthropic's Claude Agent SDK.",
        ),
    ] {
        for stream in [false, true] {
            let billing = format!(
                "x-anthropic-billing-header: cc_version=2.1.341.f6f; cc_entrypoint={entrypoint};"
            );
            let request = json!({"model":"devin/swe-2","max_tokens":64,"stream":stream,
            "system":[
                {"type":"text","text":billing},
                {"type":"text","text":identity},
                {"type":"text","text":main,"cache_control":{"type":"ephemeral"}}
            ],
            "messages":[
                {"role":"user","content":[{"type":"text","text":"ping"}]},
                {"role":"system","content":[
                    {"type":"text","text":format!("{environment}\n - Fast mode for Claude Code is enabled.")}
                ]}
            ]});
            let body = call_devin(
                &state,
                AppKind::Claude,
                "/v1/messages",
                request,
                StatusCode::OK,
            )
            .await;
            if stream {
                assert_eq!(devin_events(&body).last().unwrap()["type"], "message_stop");
            } else {
                let body: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(body["stop_reason"], "end_turn");
            }
            let requests = upstream.requests.lock().unwrap();
            let sent = requests.last().unwrap();
            assert_eq!(sent.system, expected);
            assert!(sent
                .prompts
                .iter()
                .any(|prompt| prompt.text.as_deref() == Some(environment)));
            assert!(sent.prompts.iter().all(|prompt| {
                !prompt
                    .text
                    .as_deref()
                    .unwrap_or_default()
                    .contains("Claude Code")
            }));
        }
    }
    server.abort();
}

const BUDDY_READ: &str = "Reads a file from the local filesystem. You can access any file directly by using this tool.\nAssume this tool is able to read all files on the machine.\n\nUsage:\n- The file_path parameter must be an absolute path, not a relative path";
const BUDDY_COLON: &str = "- Do not use a colon before tool calls. Your tool calls may not be shown directly in the output, so text like \"Let me read the file:\" followed by a read tool call should just be \"Let me read the file.\" with a period.";
const BUDDY_SECURITY: &str = "IMPORTANT: Assist with authorized security testing, defensive security, CTF challenges, and educational contexts. Refuse requests for destructive techniques, DoS attacks, mass targeting, supply chain compromise, or detection evasion for malicious purposes. Dual-use security tools (C2 frameworks, credential testing, exploit development) require clear authorization context: pentesting engagements, CTF competitions, security research, or defensive use cases.";
const BUDDY_STYLE: &str = "- End the sentence before a tool call with a period instead of a colon. The user may not see the call.";

#[tokio::test]
async fn devin_workbuddy_requests_rewrite_tool_and_prompt_sentences_that_devin_rejects() {
    let identity = "You are CodeBuddy Code.You are an interactive CLI tool that helps users with software engineering tasks.<content_policy>";
    let system = format!(
        "{identity}\n1. Keep users safe.\n</content_policy>\n\n{BUDDY_SECURITY}\n\n# Tone and style\n{BUDDY_COLON}# Task Management\nUse the task tools.\n\n# Executing actions with care\n\nCarefully consider the reversibility and blast radius of actions. Match the scope of your actions to what was actually requested.\n\n# Tool usage policy\n- You should proactively use the Agent tool with specialized agents when the task at hand matches the agent's description.\n- Call tools in parallel."
    );
    let expected = format!(
        "{identity}\n1. Keep users safe.\n</content_policy>\n\nIMPORTANT: Limit security assistance to explicitly permitted assessments, defense, CTFs and education. Refuse destructive activity, denial of service, mass targeting, supply-chain attacks and malicious evasion. Require clear authorization for every dual-use capability, including command and control, credential tests and exploit development. Restrict it to approved assessments, CTFs, research or defense.\n\n# Tone and style\n{BUDDY_STYLE}\n# Task Management\nUse the task tools.\n\n# Executing actions with care\n\nBefore acting, assess what could be affected and whether the action can be undone. Match the scope of your actions to what was actually requested.\n\n# Tool usage policy\n- Use the Agent tool proactively when a specialist's description matches the task.\n- Call tools in parallel."
    );
    let parameters = json!({"type":"object","properties":{"file_path":{"type":"string"}},"required":["file_path"]});
    // WorkBuddy sends its connector tools under bare names. Devin accepts
    // `automation_update`, so it is kept.
    let tools = json!([
        {"type":"function","function":{"name":"Read","description":BUDDY_READ,"parameters":parameters}},
        {"type":"function","function":{"name":"automation_update","description":"Create or update an automation.","parameters":{"type":"object","properties":{}}}},
        {"type":"function","function":{"name":"present_files","description":"Present files to the user.","parameters":{"type":"object","properties":{}}}},
    ]);
    let state = catalog_test_state("devin-workbuddy-tools");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    for stream in [false, true] {
        let body = call_devin_as(
            &state,
            "share-devin-codex",
            "owner@example.com",
            "/v1/chat/completions",
            &[("user-agent", "WorkBuddy/5.11.3 CLI/2.176.0")],
            json!({"model":"devin/swe-2","stream":stream,"tools":tools,"messages":[
                {"role":"system","content":system},
                {"role":"user","content":"ping"}
            ]}),
            StatusCode::OK,
        )
        .await;
        if !stream {
            let body: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(body["choices"][0]["finish_reason"], "stop", "{body}");
        }
        let requests = upstream.requests.lock().unwrap();
        let sent = requests.last().unwrap();
        assert_eq!(sent.system, expected);
        let [read, automation, present] = sent.tools.as_slice() else {
            panic!("expected every declared tool");
        };
        assert_eq!(read.name, "Read");
        assert_eq!(
            read.description,
            BUDDY_READ.replacen(
                "You can access any file directly by using this tool.",
                "Any file can be accessed directly with this tool.",
                1
            )
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&read.parameters).unwrap(),
            parameters
        );
        assert_eq!(automation.name, "automation_update");
        assert_eq!(automation.description, "Create or update an automation.");
        assert_eq!(present.name, "present_files");
        assert_eq!(present.description, "Present files to the user.");
    }
    // Usage records the client the request reported, without its raw UA.
    let logs = state
        .query_usage(|usage| {
            usage.select_logs(&crate::domain::usage::history::UsageSelection::default())
        })
        .await
        .unwrap();
    assert_eq!(logs.len(), 2);
    for log in logs {
        assert_eq!(log.client_family.as_deref(), Some("workbuddy"));
        assert_eq!(log.client_version.as_deref(), Some("5.11.3"));
        let stored = serde_json::to_string(&log).unwrap();
        assert!(!stored.contains("CLI/2.176.0"), "{stored}");
    }
    server.abort();
}

/// Standalone CodeBuddy CLI 2.191.1, recorded 2026-12-15. Only the relevant
/// template sentences and tool names are from the capture. Schemas are synthetic.
#[tokio::test]
async fn devin_codebuddy_chat_preserves_tools_and_round_trips_results() {
    let state = catalog_test_state("devin-codebuddy-chat");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let identity = "You are CodeBuddy Code.\n\nYou are an interactive CLI tool that helps users with software engineering tasks.";
    let system = format!(
        "{identity}\n\n<content_policy>\nKeep users safe.\n</content_policy>\n\n{BUDDY_SECURITY} Ask before writing.\n\n# Tone and style\n{BUDDY_COLON}\n\n# Task Management"
    );
    let tools: Vec<_> = [
        "Read",
        "Write",
        "Edit",
        "Bash",
        "Glob",
        "Grep",
        "EnterPlanMode",
        "ExitPlanMode",
        "TaskCreate",
        "TaskGet",
        "TaskUpdate",
        "WebFetch",
        "WebSearch",
        "TaskStop",
        "TaskOutput",
        "DeferExecuteTool",
        "SendMessage",
        "ViewImage",
        "WaitForMcpServers",
        "Agent",
        "TaskList",
        "Skill",
        "ToolSearch",
    ]
    .into_iter()
    .map(|name| {
        let (description, key) = match name {
            "Read" => (BUDDY_READ, "file_path"),
            "TaskOutput" => ("Get the task result.", "task_id"),
            _ => ("Fixture tool.", "input"),
        };
        json!({"type":"function","function":{"name":name,"description":description,
            "parameters":{"type":"object","properties":{(key):{"type":"string"}},
                "required":[key],"additionalProperties":false}}})
    })
    .collect();
    let headers = [("user-agent", "CLI/2.191.1 CodeBuddy/2.191.1")];
    let send = |body| {
        call_devin_as(
            &state,
            "share-devin-codex",
            "owner@example.com",
            "/v1/chat/completions",
            &headers,
            body,
            StatusCode::OK,
        )
    };
    let mut body = json!({
        "model":"devin/swe-2", "tools":tools, "stream":false,
        "messages":[{"role":"system","content":system},{"role":"user","content":"task-output"}]
    });
    let first: Value = serde_json::from_str(&send(body.clone()).await).unwrap();
    let choice = &first["choices"][0];
    assert_eq!(choice["finish_reason"], "tool_calls");
    let call = &choice["message"]["tool_calls"][0];
    assert_eq!(call["function"]["name"], "TaskOutput");
    // User and tool data can contain the exact same phrases as the template.
    let result = format!("{BUDDY_COLON}\n{BUDDY_SECURITY}");
    body["messages"].as_array_mut().unwrap().extend([
        choice["message"].clone(),
        json!({"role":"tool","tool_call_id":call["id"],"content":result}),
    ]);
    body["stream"] = json!(true);
    let follow_up = send(body).await;
    assert_eq!(follow_up.matches("data: [DONE]").count(), 1);
    assert!(devin_events(&follow_up)
        .iter()
        .any(|event| event["choices"][0]["finish_reason"] == "stop"));

    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for sent in requests.iter() {
        assert!(sent.system.starts_with(identity));
        assert!(sent
            .system
            .contains("<content_policy>\nKeep users safe.\n</content_policy>"));
        assert!(sent.system.contains("Require clear authorization"));
        assert!(sent.system.contains("Refuse destructive activity"));
        assert!(sent.system.contains(&format!(
            "Ask before writing.\n\n# Tone and style\n{BUDDY_STYLE}\n\n# Task Management"
        )));
        assert_eq!(
            sent.system.matches("When an authorized next step").count(),
            1
        );
        assert!(sent.system.contains("Before ending with text alone"));
        assert!(sent.system.contains("Group independent calls"));
        assert_eq!(sent.tools.len(), tools.len());
        for (wire, original) in sent.tools.iter().zip(&tools) {
            let function = &original["function"];
            assert_eq!(wire.name, function["name"]);
            assert_eq!(
                serde_json::from_slice::<Value>(&wire.parameters).unwrap(),
                function["parameters"]
            );
            if wire.name != "Read" {
                assert_eq!(wire.description, function["description"]);
            }
        }
    }
    assert!(requests[1].prompts.iter().any(|p| p.source == 4
        && p.result_id == "devin/task-output"
        && p.text.as_deref() == Some(result.as_str())));
    server.abort();
}

#[tokio::test]
async fn devin_codebuddy_guidance_respects_client_and_tool_policy() {
    let state = catalog_test_state("devin-codebuddy-guidance");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let intro = "You are CodeBuddy Code.\n\nYou are an interactive CLI tool that helps users with software engineering tasks.";
    let ua = "CLI/2.191.2 CodeBuddy/2.191.2";
    let mut base = json!({
        "model":"devin/swe-2",
        "messages":[{"role":"system","content":intro},{"role":"user","content":"Pause and wait for permission."}],
        "tools":[]
    });
    for name in ["Read", "Glob"] {
        base["tools"].as_array_mut().unwrap().push(json!({"type":"function","function":{
            "name":name,"description":"Read only.","parameters":{"type":"object","properties":{}}
        }}));
    }
    for (agent, system, patch, guided, parallel) in [
        (ua, intro, json!({"parallel_tool_calls":false}), true, false),
        (ua, intro, json!({"tool_choice":"auto"}), true, true),
        (ua, intro, json!({"tool_choice":"none"}), false, false),
        (ua, intro, json!({"tools":[]}), false, false),
        (ua, "Different system", json!({}), false, false),
        ("Other/1", intro, json!({}), true, true),
    ] {
        let mut body = base.clone();
        body["messages"][0]["content"] = json!(system);
        body.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let reply = call_devin_as(
            &state,
            "share-devin-codex",
            "owner@example.com",
            "/v1/chat/completions",
            &[("user-agent", agent)],
            body,
            StatusCode::OK,
        )
        .await;
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(reply["choices"][0]["finish_reason"], "stop");
        let sent = upstream.requests.lock().unwrap();
        let wire = sent.last().unwrap();
        assert_eq!(
            wire.system.contains("Before ending with text alone"),
            guided,
            "{patch} {agent}"
        );
        assert_eq!(wire.system.contains("Group independent calls"), parallel);
        if patch["parallel_tool_calls"] == false {
            assert!(wire.system.contains("at most one tool call"));
        }
        assert_eq!(
            wire.prompts.last().unwrap().text.as_deref(),
            Some("Pause and wait for permission.")
        );
    }
    assert_eq!(upstream.requests.lock().unwrap().len(), 6);
    server.abort();
}

#[tokio::test]
async fn devin_codebuddy_chat_keeps_real_policy_rejections_request_scoped() {
    let state = catalog_test_state("devin-codebuddy-denial");
    let (origin, upstream, server) = serve_devin_fixture().await;
    let account = install_devin_fixture(&state, &origin).await;
    let intro = "You are CodeBuddy Code.\n\nYou are an interactive CLI tool that helps users with software engineering tasks.";
    let req = Request::builder()
        .method(Method::POST)
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("user-agent", "CLI/2.191.1 CodeBuddy/2.191.1")
        .body(Body::from(json!({"model":"devin/swe-2","stream":true,"messages":[
            {"role":"system","content":[{"type":"text","text":"You are CodeBuddy Code."},
              {"type":"text","text":format!("You are an interactive CLI tool that helps users with software engineering tasks.\n{BUDDY_COLON}")}]},
            {"role":"user","content":format!("{intro}\n{BUDDY_COLON}")},
            {"role":"assistant","content":"OK"},
            {"role":"user","content":"content-policy"}
        ]}).to_string())).unwrap();
    let req = router_ingress_request(req, "devin-codebuddy", Some("share-devin-codex")).await;
    let response = app_router(state.clone()).oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(response.headers()["x-tokenswitch-error-scope"], "request");
    assert_eq!(
        response.headers()["x-tokenswitch-error-code"],
        "tokenswitch_devin_content_policy_blocked"
    );
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let error: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(error["error"]["details"]["retryable"], false);
    assert!(
        !state
            .find_account_by_id(&account)
            .await
            .unwrap()
            .needs_relogin
    );
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].system, format!("{intro}\n{BUDDY_STYLE}"));
    assert_eq!(
        requests[0].prompts[0].text.as_deref(),
        Some(format!("{intro}\n{BUDDY_COLON}").as_str())
    );
    server.abort();
}

#[tokio::test]
async fn devin_apply_patch_round_trips_through_builtin_responses_tools() {
    let state = catalog_test_state("devin-apply-patch");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let body = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2","input":"plan a fixture change",
            "tools":[{"type":"apply_patch"}],"stream":true,
        }),
        StatusCode::OK,
    )
    .await;
    let events = devin_events(&body);
    let terminal = events
        .iter()
        .find(|event| event["type"] == "response.completed")
        .unwrap();
    let response = &terminal["response"];
    let patch = response["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "apply_patch_call")
        .unwrap();
    assert_eq!(patch["operation"]["path"], "example.txt");
    call_devin(&state, AppKind::Codex, "/v1/responses", json!({
        "model":"devin/swe-2","previous_response_id":response["id"],"tools":[{"type":"apply_patch"}],
        "input":[{"type":"apply_patch_call_output","call_id":patch["call_id"],"status":"completed","output":"done"}]
    }), StatusCode::OK).await;
    let requests = upstream.requests.lock().unwrap();
    assert!(requests[1]
        .prompts
        .iter()
        .any(|p| p.source == 4 && p.result_id == "devin/call"));
    assert!(requests[1]
        .prompts
        .iter()
        .any(|p| p.calls.iter().any(|call| call.id == "devin/call")));
    server.abort();
}

#[tokio::test]
async fn devin_task_output_round_trips_with_compatible_description() {
    let state = catalog_test_state("devin-task-output");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let description = "Retrieves task output. Takes a task_id parameter identifying the task.";
    let parameters = json!({
        "type":"object",
        "properties":{
            "task_id":{"type":"string"},
            "block":{"type":"boolean"},
            "timeout":{"type":"number"},
        },
        "required":["task_id"],
        "additionalProperties":false,
    });
    let tools = json!([
        {"type":"function","name":"TaskOutput","description":description,"parameters":parameters},
        {"type":"function","name":"inspect_task","description":description,"parameters":parameters},
    ]);
    let user_item = json!({"role":"user","content":"task-output"});
    let body = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","input":[user_item],"tools":tools,"store":false,"stream":true}),
        StatusCode::OK,
    )
    .await;
    let events = devin_events(&body);
    let terminal = events
        .iter()
        .find(|event| event["type"] == "response.completed")
        .unwrap();
    let call = terminal["response"]["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call")
        .unwrap();
    assert_eq!(call["name"], "TaskOutput");
    let args: Value = serde_json::from_str(call["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(args, json!({"task_id":"fixture-task"}));
    assert!(events.iter().any(
        |event| event["type"] == "response.function_call_arguments.done"
            && event["arguments"] == call["arguments"]
    ));

    let follow_up = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2","tools":tools,"store":false,"stream":true,
            "input":[user_item,call,{"type":"function_call_output","call_id":call["call_id"],"output":"fixture output"}],
        }),
        StatusCode::OK,
    )
    .await;
    assert!(devin_events(&follow_up)
        .iter()
        .any(|event| event["type"] == "response.completed"));

    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests.iter() {
        let [task_output, other] = request.tools.as_slice() else {
            panic!("expected both declared tools");
        };
        assert_eq!(task_output.name, "TaskOutput");
        assert_eq!(
            task_output.description,
            "Retrieves task output. Takes a taskId parameter identifying the task."
        );
        let wire_schema: Value = serde_json::from_slice(&task_output.parameters).unwrap();
        assert_eq!(wire_schema, parameters);
        assert_eq!(other.name, "inspect_task");
        assert_eq!(other.description, description);
    }
    let prompts = &requests[1].prompts;
    assert!(prompts.iter().flat_map(|prompt| &prompt.calls).any(|call| {
        call.id == "devin/task-output"
            && call.name == "TaskOutput"
            && serde_json::from_str::<Value>(&call.arguments).unwrap() == args
    }));
    assert!(prompts.iter().any(|prompt| prompt.source == 4
        && prompt.result_id == "devin/task-output"
        && prompt.text.as_deref() == Some("fixture output")));
    server.abort();
}

/// Opt-in end-to-end check. Both CLIs use isolated homes, synthetic credentials,
/// the candidate signed ingress and a loopback Connect server.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires TOKENSWITCH_TEST_CLAUDE_CLI and TOKENSWITCH_TEST_CODEX_CLI"]
async fn released_agents_stream_through_signed_devin_share() {
    let state = catalog_test_state("released-agents-devin");
    let (origin, observations, upstream) =
        serve_devin_fixture_with_catalog(DEVIN_SWE_21_FIXTURE, &["swe-2-1-low", "swe-2-1-max"])
            .await;
    install_devin_fixture(&state, &origin).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let bound = state.clone();
    let ingress = Router::new().fallback(axum::routing::any(move |request: Request| {
        let bound = bound.clone();
        async move {
            let share = match request.uri().path() {
                "/v1/messages" | "/v1/messages/count_tokens" => "share-devin-claude",
                "/v1/responses" | "/v1/models" => "share-devin-codex",
                _ => return StatusCode::NOT_FOUND.into_response(),
            };
            let signed = router_ingress_request(request, "released-agents", Some(share)).await;
            app_router(bound).oneshot(signed).await.unwrap()
        }
    }));
    let gateway = tokio::spawn(async move { axum::serve(listener, ingress).await.unwrap() });
    for (name, var) in [
        ("claude", "TOKENSWITCH_TEST_CLAUDE_CLI"),
        ("codex", "TOKENSWITCH_TEST_CODEX_CLI"),
    ] {
        let home = state.config_dir.join(name);
        std::fs::create_dir(&home).unwrap();
        let mut cmd = tokio::process::Command::new(std::env::var(var).expect("CLI path"));
        cmd.env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("TERM", "dumb")
            .env("DISABLE_TELEMETRY", "1")
            .env("DISABLE_AUTOUPDATER", "1")
            .current_dir(&home)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        if name == "claude" {
            cmd.env("ANTHROPIC_BASE_URL", &base)
                .env("ANTHROPIC_AUTH_TOKEN", "fixture-key")
                .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
                .args([
                    "-p",
                    "ping",
                    "--permission-mode",
                    "dontAsk",
                    "--no-session-persistence",
                    "--strict-mcp-config",
                    "--max-turns",
                    "2",
                    "--model",
                    "swe-2-1-max",
                ]);
        } else {
            std::fs::write(home.join("config.toml"),format!(
                "model_provider = \"fixture\"\nmodel = \"devin/swe-2-1\"\nmodel_reasoning_effort = \"max\"\n[model_providers.fixture]\nname = \"Fixture\"\nbase_url = \"{base}/v1\"\nenv_key = \"TEST_API_KEY\"\nwire_api = \"responses\"\nrequest_max_retries = 0\nstream_max_retries = 0\n"
            )).unwrap();
            cmd.env("CODEX_HOME", &home)
                .env("TEST_API_KEY", "fixture-key")
                .args([
                    "exec",
                    "--ephemeral",
                    "--skip-git-repo-check",
                    "--sandbox",
                    "read-only",
                    "ping",
                ]);
        }
        let output = tokio::time::timeout(Duration::from_secs(45), cmd.output())
            .await
            .unwrap()
            .unwrap();
        assert!(
            output.status.success(),
            "{name} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("hello 你"),
            "{name}"
        );
    }
    let calls = observations.requests.lock().unwrap();
    assert!(calls.len() >= 2);
    assert!(calls.iter().any(|c| c.model_uid == "swe-2-1-max"));
    gateway.abort();
    upstream.abort();
}

/// Opt-in regression for an installed release. All inputs are synthetic. The
/// gateway signs the request in-process, and the upstream is a loopback fixture.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "set TOKENSWITCH_TEST_PI_CLI to an installed Pi release binary"]
async fn released_pi_cli_streams_through_signed_devin_share() {
    let binary = std::env::var("TOKENSWITCH_TEST_PI_CLI").expect("Pi binary path");
    let state = catalog_test_state("pi-devin-share");
    let (origin, observations, upstream) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let bound = state.clone();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = calls.clone();
    let ingress = Router::new().fallback(axum::routing::any(move |request: Request| {
        let bound = bound.clone();
        let captured = captured.clone();
        async move {
            let path = request.uri().path().to_owned();
            let share = match path.as_str() {
                "/v1/messages" => "share-devin-claude",
                "/v1/responses" | "/v1/chat/completions" => "share-devin-codex",
                _ => return StatusCode::NOT_FOUND.into_response(),
            };
            let signed = router_ingress_request(request, "pi-cli", Some(share)).await;
            let response = app_router(bound).oneshot(signed).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert!(response.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with("text/event-stream"));
            captured.lock().unwrap().push(path);
            response
        }
    }));
    let gateway = tokio::spawn(async move { axum::serve(listener, ingress).await.unwrap() });
    for (api, path, url) in [
        ("openai-responses", "/v1/responses", format!("{base}/v1")),
        (
            "openai-completions",
            "/v1/chat/completions",
            format!("{base}/v1"),
        ),
        ("anthropic-messages", "/v1/messages", base),
    ] {
        let home = state.config_dir.join(api);
        std::fs::create_dir(&home).unwrap();
        let settings = json!({"providers": {"fixture": {
            "baseUrl":url, "api":api, "apiKey":"pi-fixture",
            "models":[{"id":"devin/swe-2","name":"Test","contextWindow":32768,"maxTokens":128}]
        }}});
        std::fs::write(home.join("models.json"), settings.to_string()).unwrap();
        let mut cmd = tokio::process::Command::new(&binary);
        cmd.env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("HOME", &home)
            .env("PI_CODING_AGENT_DIR", &home)
            .current_dir(&home)
            .args([
                "--offline",
                "--no-session",
                "--no-tools",
                "--no-extensions",
                "--no-skills",
                "--no-mcp",
                "--no-context-files",
                "--no-prompt-templates",
                "--no-themes",
                "--provider",
                "fixture",
                "--model",
                "devin/swe-2",
                "--print",
                "ping",
            ])
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(30), cmd.output())
            .await
            .unwrap()
            .unwrap();
        assert!(
            output.status.success(),
            "{api}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "hello 你",
            "{api}"
        );
        assert_eq!(std::mem::take(&mut *calls.lock().unwrap()), [path]);
    }
    assert_eq!(observations.requests.lock().unwrap().len(), 3);
    gateway.abort();
    upstream.abort();
}

#[tokio::test]
async fn debug_capture_signed_codebuddy_share_roundtrip() {
    let state = catalog_test_state("debug-capture");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let app = app_router(state.clone());
    // The owner reaches the debug API through a Router-signed window.
    let send = |method: Method, path: String, body: Value| {
        let req = Request::builder()
            .method(method)
            .uri(format!("/web-api/debug/{path}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let router = app.clone();
        async move {
            let req = signed_catalog_request(
                req,
                &unique_test_ingress_request_id("debug-capture"),
                None,
                crate::clients::router::ingress::SIGNATURE_VERSION_V2,
                chrono::Utc::now().timestamp_millis(),
                "client.router.test",
                "owner@example.com",
            )
            .await;
            let r = router.oneshot(req).await.unwrap();
            let status = r.status();
            let bytes = axum::body::to_bytes(r.into_body(), 1024 * 1024)
                .await
                .unwrap();
            assert_eq!(
                status,
                StatusCode::OK,
                "{}",
                String::from_utf8_lossy(&bytes)
            );
            serde_json::from_slice::<Value>(&bytes).unwrap()
        }
    };
    let unauthorized = Request::builder()
        .uri("/web-api/debug/status")
        .body(Body::empty())
        .unwrap();
    assert!(!app
        .clone()
        .oneshot(unauthorized)
        .await
        .unwrap()
        .status()
        .is_success());
    let stranger = signed_catalog_request(
        Request::builder()
            .uri("/web-api/debug/status")
            .body(Body::empty())
            .unwrap(),
        &unique_test_ingress_request_id("debug-capture"),
        None,
        crate::clients::router::ingress::SIGNATURE_VERSION_V2,
        chrono::Utc::now().timestamp_millis(),
        "client.router.test",
        "other@example.com",
    )
    .await;
    assert_eq!(
        app.clone().oneshot(stranger).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let sid = uuid::Uuid::new_v4().to_string();
    send(
        Method::POST,
        "sessions".into(),
        json!({"sessionId":sid,"shareId":"share-devin-codex",
       "level":"wire","clientFamily":"codebuddy","durationSeconds":60,"retentionSeconds":60,
       "maxRequests":1,"maxStorageMiB":3}),
    )
    .await;
    let body =
        json!({"model":"devin/swe-2","stream":true,"messages":[{"role":"user","content":"hello"}]});
    call_devin_as(
        &state,
        "share-devin-codex",
        "owner@example.com",
        "/v1/chat/completions",
        &[("user-agent", "CLI/2.191.1 CodeBuddy/2.191.1")],
        body,
        StatusCode::OK,
    )
    .await;
    let rows = send(
        Method::GET,
        format!("sessions/{sid}/requests/wait?timeout=3"),
        Value::Null,
    )
    .await;
    assert_eq!(rows[0]["captureComplete"], true, "{rows}");
    assert_eq!(rows[0]["summary"]["finishReason"], "stop", "{rows}");
    let id = rows[0]["requestId"].as_str().unwrap();
    let replay = send(Method::POST, format!("requests/{id}/replay"), json!({})).await;
    assert_eq!(replay["finishReason"], "stop", "{replay}");
    let bundle = send(Method::GET, format!("requests/{id}/export"), Value::Null).await;
    assert!(!bundle.to_string().contains("devin-session-token"));
    assert_eq!(upstream.requests.lock().unwrap().len(), 1);
    send(Method::DELETE, format!("sessions/{sid}"), Value::Null).await;
    server.abort();
}
