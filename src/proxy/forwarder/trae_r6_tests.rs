const TRAE_R6_MODEL: &str = "DeepSeek-V4-Pro-Official";
// Exact synthetic dialect from Hub f7b7578 test_issue_solo_groups.py; this is
// independent of our decoder implementation, not independent vendor evidence.
const TRAE_R6_REFERENCE_DIALECT: &str = "event:progress_notice\ndata:{\"response\":\"fixture \"}\ndata:{\"response\":\"reply\",\"finish_reason\":\"stop\",\"prompt_tokens\":3,\"completion_tokens\":2,\"total_tokens\":5}\ndata:[DONE]\n";

async fn trae_r6_origin() -> (
    String,
    Arc<StdMutex<Vec<Value>>>,
    tokio::task::JoinHandle<()>,
) {
    let (origin, observed, _, task) = trae_r6_origin_mode("normal").await;
    (origin, observed, task)
}

async fn trae_r6_origin_mode(
    mode: &'static str,
) -> (
    String,
    Arc<StdMutex<Vec<Value>>>,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    use axum::response::IntoResponse;
    let observed = Arc::new(StdMutex::new(Vec::new()));
    let captured = observed.clone();
    let refreshes = Arc::new(AtomicUsize::new(0));
    let refresh_count = refreshes.clone();
    let app = axum::Router::new().fallback(axum::routing::post(move |uri: http::Uri, headers: HeaderMap, body: Bytes| {
        let captured = captured.clone();
        let refresh_count = refresh_count.clone();
        async move {
            let efforts = if mode == "limited" { json!(["low"]) } else { json!(["low","medium","high","xhigh"]) };
            let model = json!({"config_name":TRAE_R6_MODEL,"model_name":TRAE_R6_MODEL,
                "display_config":{"display_name":"R6 fixture","model_capability":"reasoning_model"},
                "reasoning_effort_config":{"support_thinking":true,"options":efforts,"default_level":if mode == "limited" {"low"} else {"high"}}});
            if uri.path() == crate::domain::trae::TRAE_MODEL_DETAIL_PATH {
                return axum::Json(json!({"config_info_list":[model]})).into_response();
            }
            if uri.path() == "/api/ide/v1/model_list" {
                return axum::Json(json!({"model_configs":[model]})).into_response();
            }
            if uri.path() == crate::domain::trae::TRAE_EXCHANGE_TOKEN_PATH {
                assert_eq!(mode,"401");
                refresh_count.fetch_add(1,Ordering::SeqCst);
                return axum::Json(json!({"Code":0,"Result":{"Token":"synthetic-access-refreshed","RefreshToken":"synthetic-refresh-rotated","TokenExpireAt":4102444800000_i64,"RefreshExpireAt":4133980800000_i64}})).into_response();
            }
            if uri.path() == crate::domain::trae::TRAE_USER_INFO_PATH {
                assert_eq!(mode,"401");
                return axum::Json(json!({"Code":0,"Result":{"UserID":"fixture-uid","ScreenName":"Fixture","EnterpriseID":""}})).into_response();
            }
            assert!(uri.path() == crate::domain::trae::TRAE_CHAT_PATH || uri.path() == "/api/ide/v1/llm_raw_chat", "unexpected loopback operation: {uri}");
            let index = {
                let mut sent = captured.lock().unwrap();
                let index = sent.len();
                sent.push(serde_json::from_slice::<Value>(&body).unwrap());
                index
            };
            if mode == "401" {
                let expected = if index == 0 {"synthetic-access"} else {"synthetic-access-refreshed"};
                assert!(headers.get("authorization").and_then(|v| v.to_str().ok()).is_some_and(|v| v.ends_with(expected)),"fixed synthetic account token must match the refresh phase");
                if index == 0 {
                    return (StatusCode::UNAUTHORIZED,axum::Json(json!({"code":401,"message":"synthetic token expired"}))).into_response();
                }
            }
            if mode == "refusal" {
                return (StatusCode::UNAUTHORIZED,axum::Json(json!({"error":{"code":4015,"message":"do not reflect"}}))).into_response();
            }
            if mode == "aborted" {
                let stream=async_stream::stream!{
                    yield Ok::<_,std::convert::Infallible>(Bytes::from_static(b"event: output\ndata: {\"response\":\"partial\"}\n\n"));
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    yield Ok(Bytes::from_static(b"event: done\ndata: {\"finish_reason\":\"aborted\",\"usage\":{\"prompt_tokens\":2,\"completion_tokens\":3}}\n\n"));
                };
                return ([(CONTENT_TYPE,"text/event-stream")],Body::from_stream(stream)).into_response();
            }
            if mode == "late" {
                let stream=async_stream::stream!{
                    yield Ok::<_,std::convert::Infallible>(Bytes::from_static(b"event: output\ndata: {\"response\":\"partial\"}\n\n"));
                    tokio::time::sleep(Duration::from_millis(75)).await;
                    yield Ok(Bytes::from_static(b"event: error\ndata: {\"code\":1001}\n\n"));
                };
                return ([(CONTENT_TYPE,"text/event-stream")],Body::from_stream(stream)).into_response();
            }
            if mode == "custom" {
                let name=captured.lock().unwrap()[0]["tools"][0]["function"]["name"].clone();
                let output=if index==0{json!({"tool_calls":[{"id":"call_first","function_call":{"name":name,"arguments":json!({"input":"status"}).to_string()}}]})}else{json!({"response":"ack"})};
                return ([(CONTENT_TYPE,"text/event-stream")],format!("event: output\ndata: {output}\n\nevent: done\ndata: {{}}\n\n")).into_response();
            }
            if mode == "dialect" {
                assert_eq!(headers.get("x-ide-version").and_then(|v|v.to_str().ok()),Some(crate::domain::trae::TRAE_IDE_VERSION));
                return ([(CONTENT_TYPE,"text/event-stream")],TRAE_R6_REFERENCE_DIALECT).into_response();
            }
            ([(CONTENT_TYPE, "text/event-stream")], "event: output\ndata: {\"response\":\"R6_OK\"}\n\nevent: token_usage\ndata: {\"prompt_tokens\":2,\"completion_tokens\":3}\n\nevent: done\ndata: {\"finish_reason\":\"stop\"}\n\n").into_response()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (origin, observed, refreshes, task)
}

fn trae_r6_input(route: ProxyRoute, stream: bool, control: &str) -> (Option<String>, Bytes) {
    let (path, bytes) = r5_timing_input(route, TRAE_R6_MODEL, stream);
    let mut value: Value = serde_json::from_slice(&bytes).unwrap();
    match control {
        "off" => match route {
            ProxyRoute::ClaudeMessages => value["thinking"] = json!({"type":"disabled"}),
            ProxyRoute::Gemini => {
                value["generationConfig"] = json!({"thinkingConfig":{"thinkingBudget":0}})
            }
            ProxyRoute::CodexResponses => value["reasoning"] = json!({"effort":"none"}),
            _ => value["reasoning_effort"] = json!("none"),
        },
        "off_alias" => value["reasoning_effort"] = json!("off"),
        "off_bool" => value["enable_thinking"] = json!(false),
        "high" => match route {
            ProxyRoute::ClaudeMessages => {
                value["thinking"] = json!({"type":"enabled","effort":"high"})
            }
            ProxyRoute::Gemini => {
                value["generationConfig"] = json!({"thinkingConfig":{"thinkingLevel":"high"}})
            }
            ProxyRoute::CodexResponses => value["reasoning"] = json!({"effort":"high"}),
            _ => value["reasoning_effort"] = json!("high"),
        },
        "on_bool" => value["enable_thinking"] = json!(true),
        "bad" => value["enable_thinking"] = json!("fixture-private-marker"),
        "conflict" => {
            value["enable_thinking"] = json!(false);
            value["reasoning_effort"] = json!("high");
        }
        "omitted" => {}
        _ => unreachable!(),
    }
    (path, Bytes::from(value.to_string()))
}

async fn trae_r6_forward(
    state: ServerState,
    route: ProxyRoute,
    id: &str,
    path: Option<String>,
    body: Bytes,
) -> Result<Response, ProxyError> {
    let attempt = claude_timing_attempt(&state, route, id).await;
    forward_with_attempt(state, route, path, HeaderMap::new(), body, attempt).await
}

#[tokio::test]
async fn trae_r6_explicit_off_is_rejected_before_generation_on_all_rails_and_surfaces() {
    for kind in [
        ProviderType::TraeSolo,
        ProviderType::TraeRaw,
        ProviderType::TraeIntl,
    ] {
        for route in [
            ProxyRoute::ClaudeMessages,
            ProxyRoute::CodexChatCompletions,
            ProxyRoute::CodexResponses,
        ] {
            for stream in [false, true] {
                for control in ["off", "off_alias", "off_bool"] {
                    let (origin, captured, server) = trae_r6_origin().await;
                    let state = forwarder_test_state("trae-r6-off");
                    let id = r5_timing_install_trae(&state, kind, route.app(), &origin).await;
                    let (path, body) = trae_r6_input(route, stream, control);
                    match trae_r6_forward(state.clone(), route, &id, path, body).await {
                        Err(error) => {
                            assert_eq!(error.status, StatusCode::BAD_REQUEST);
                            assert!(
                                error.message.contains("explicit reasoning disable"),
                                "{}",
                                error.message
                            );
                        }
                        Ok(response) => {
                            drop(collect_response_body(response).await);
                            panic!("{kind:?} {route:?} stream={stream} {control}: explicit off generated with payload {:?}", captured.lock().unwrap());
                        }
                    }
                    assert!(captured.lock().unwrap().is_empty());
                    let usage = state.usage_snapshot().await;
                    let log = usage
                        .logs
                        .last()
                        .expect("unsupported prepared control must be visible");
                    assert_eq!(log.requested_reasoning_effort.as_deref(), Some("none"));
                    assert_eq!(log.effective_reasoning_effort, None);
                    server.abort();
                }
            }
        }
    }
}

#[tokio::test]
async fn trae_r6_requested_and_effective_diagnostics_match_final_wire_controls() {
    for kind in [
        ProviderType::TraeSolo,
        ProviderType::TraeRaw,
        ProviderType::TraeIntl,
    ] {
        for route in [
            ProxyRoute::ClaudeMessages,
            ProxyRoute::CodexChatCompletions,
            ProxyRoute::CodexResponses,
        ] {
            for stream in [false, true] {
                for (control, expected) in [
                    ("omitted", None),
                    ("high", Some("high")),
                    ("on_bool", Some("medium")),
                    ("bad", None),
                    ("conflict", None),
                ] {
                    let (origin, captured, server) = trae_r6_origin().await;
                    let state = forwarder_test_state("trae-r6-diagnostics");
                    let id = r5_timing_install_trae(&state, kind, route.app(), &origin).await;
                    let (path, body) = trae_r6_input(route, stream, control);
                    let result = trae_r6_forward(state.clone(), route, &id, path, body).await;
                    if matches!(control, "bad" | "conflict") {
                        let error = result.unwrap_err();
                        assert_eq!(error.status, StatusCode::BAD_REQUEST);
                        assert!(!error.message.contains("fixture-private-marker"));
                        assert!(captured.lock().unwrap().is_empty());
                    } else {
                        let response = result.unwrap();
                        assert_eq!(response.status(), StatusCode::OK);
                        let bytes = collect_response_body(response).await;
                        assert!(String::from_utf8_lossy(&bytes).contains("R6_OK"));
                        {
                            let sent = captured.lock().unwrap();
                            assert_eq!(sent.len(), 1);
                            let wire = if kind == ProviderType::TraeSolo {
                                sent[0].get("reasoning_effort_level")
                            } else {
                                sent[0].pointer("/parameters/reasoning_effort_level")
                            };
                            assert_eq!(wire.and_then(Value::as_str), expected);
                        }
                        let usage = state.usage_snapshot().await;
                        let log = usage.logs.last().unwrap();
                        assert_eq!(
                            log.requested_reasoning_effort.as_deref(),
                            expected,
                            "{kind:?} {route:?} {control}"
                        );
                        assert_eq!(
                            log.effective_reasoning_effort.as_deref(),
                            expected,
                            "{kind:?} {route:?} {control}"
                        );
                    }
                    server.abort();
                }
            }
        }
    }
}

#[tokio::test]
async fn trae_r6_diagnostics_survive_one_same_identity_auth_refresh() {
    for kind in [
        ProviderType::TraeSolo,
        ProviderType::TraeRaw,
        ProviderType::TraeIntl,
    ] {
        for route in [
            ProxyRoute::ClaudeMessages,
            ProxyRoute::CodexChatCompletions,
            ProxyRoute::CodexResponses,
        ] {
            for stream in [false, true] {
                let (origin, captured, refreshes, server) = trae_r6_origin_mode("401").await;
                let state = forwarder_test_state("trae-r6-401");
                let id = r5_timing_install_trae(&state, kind, route.app(), &origin).await;
                let (before, _) = state
                    .find_account_for_provider_with_incarnation(kind, "r5-trae-account")
                    .await
                    .unwrap();
                let (path, body) = trae_r6_input(route, stream, "high");
                let response = trae_r6_forward(state.clone(), route, &id, path, body)
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                assert!(
                    String::from_utf8_lossy(&collect_response_body(response).await)
                        .contains("R6_OK")
                );
                assert_eq!(refreshes.load(Ordering::SeqCst), 1);
                {
                    let sent = captured.lock().unwrap();
                    assert_eq!(sent.len(), 2);
                    assert_eq!(
                        sent[0], sent[1],
                        "authentication recovery must retain the same prepared controls"
                    );
                }
                let (account, _) = state
                    .find_account_for_provider_with_incarnation(kind, "r5-trae-account")
                    .await
                    .unwrap();
                assert_eq!(
                    account.auth_identity_generation,
                    before.auth_identity_generation
                );
                assert_eq!(
                    account.token_refresh_generation,
                    before.token_refresh_generation + 1
                );
                assert_eq!(account.raw.as_ref().unwrap()["testTraeAgentOrigin"], origin);
                let usage = state.usage_snapshot().await;
                let log = usage.logs.last().unwrap();
                assert_eq!(log.requested_reasoning_effort.as_deref(), Some("high"));
                assert_eq!(log.effective_reasoning_effort.as_deref(), Some("high"));
                assert_eq!(log.attempt_count, 2);
                server.abort();
            }
        }
    }
}

#[tokio::test]
async fn trae_r6_unsent_unsupported_level_has_no_invented_effective_value() {
    // Only SOLO's reviewed catalog constrains effort levels. The raw catalog
    // confirms exact model names while its effort record is syntax-only.
    for kind in [ProviderType::TraeSolo] {
        for route in [
            ProxyRoute::ClaudeMessages,
            ProxyRoute::CodexChatCompletions,
            ProxyRoute::CodexResponses,
        ] {
            for stream in [false, true] {
                let (origin, captured, _, server) = trae_r6_origin_mode("limited").await;
                let state = forwarder_test_state("trae-r6-unsupported-level");
                let id = r5_timing_install_trae(&state, kind, route.app(), &origin).await;
                let (path, body) = trae_r6_input(route, stream, "high");
                let error = trae_r6_forward(state.clone(), route, &id, path, body)
                    .await
                    .unwrap_err();
                assert_eq!(error.status, StatusCode::BAD_REQUEST);
                assert!(error.message.contains("requested reasoning level"));
                assert!(captured.lock().unwrap().is_empty());
                let usage = state.usage_snapshot().await;
                let log = usage.logs.last().unwrap();
                assert_eq!(log.requested_reasoning_effort.as_deref(), Some("high"));
                assert_eq!(log.effective_reasoning_effort, None);
                server.abort();
            }
        }
    }
}

#[tokio::test]
async fn trae_r6_reference_solo_dialect_does_not_become_unproven_success() {
    for route in [
        ProxyRoute::ClaudeMessages,
        ProxyRoute::CodexChatCompletions,
        ProxyRoute::CodexResponses,
    ] {
        for stream in [false, true] {
            let (origin, captured, _, server) = trae_r6_origin_mode("dialect").await;
            let state = forwarder_test_state("trae-r6-reference-dialect");
            let id =
                r5_timing_install_trae(&state, ProviderType::TraeSolo, route.app(), &origin).await;
            let (path, body) = trae_r6_input(route, stream, "omitted");
            let error = trae_r6_forward(state, route, &id, path, body)
                .await
                .unwrap_err();
            assert_eq!(error.status, StatusCode::BAD_GATEWAY);
            assert_eq!(
                captured.lock().unwrap().len(),
                1,
                "no generation replay or alternate function"
            );
            server.abort();
        }
    }
}

#[tokio::test]
async fn trae_r6_solo_function_entitlement_and_image_boundaries_stay_closed() {
    const PNG: &str="iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";
    for route in [
        ProxyRoute::ClaudeMessages,
        ProxyRoute::CodexChatCompletions,
        ProxyRoute::CodexResponses,
    ] {
        for stream in [false, true] {
            for case in ["fixed_function", "unknown_group_model", "image"] {
                let (origin, captured, server) = trae_r6_origin().await;
                let state = forwarder_test_state("trae-r6-capability-boundaries");
                let id =
                    r5_timing_install_trae(&state, ProviderType::TraeSolo, route.app(), &origin)
                        .await;
                let (mut path, body) = trae_r6_input(route, stream, "omitted");
                let mut value: Value = serde_json::from_slice(&body).unwrap();
                match case {
                    "fixed_function" => value["function"] = json!("solo_agent_remote"),
                    "unknown_group_model" => {
                        value["model"] = json!("qwen3.8-flash");
                        path = path.map(|s| s.replace(TRAE_R6_MODEL, "qwen3.8-flash"));
                    }
                    "image" => match route {
                        ProxyRoute::ClaudeMessages => {
                            value["messages"][0]["content"] = json!([{"type":"image","source":{"type":"base64","media_type":"image/png","data":PNG}}])
                        }
                        ProxyRoute::Gemini => {
                            value["contents"][0]["parts"] =
                                json!([{"inlineData":{"mimeType":"image/png","data":PNG}}])
                        }
                        ProxyRoute::CodexResponses => {
                            value["input"] = json!([{"role":"user","content":[{"type":"input_image","image_url":format!("data:image/png;base64,{PNG}")}]}])
                        }
                        _ => {
                            value["messages"][0]["content"] = json!([{"type":"image_url","image_url":{"url":format!("data:image/png;base64,{PNG}")}}])
                        }
                    },
                    _ => unreachable!(),
                }
                let result =
                    trae_r6_forward(state, route, &id, path, Bytes::from(value.to_string())).await;
                if case == "fixed_function" {
                    let response = result.unwrap();
                    assert_eq!(response.status(), StatusCode::OK);
                    drop(collect_response_body(response).await);
                    let sent = captured.lock().unwrap();
                    assert_eq!(sent.len(), 1);
                    assert_eq!(sent[0]["function"], crate::domain::trae::TRAE_FUNCTION);
                } else {
                    let error = result.unwrap_err();
                    assert!(error.status.is_client_error());
                    if case == "image" {
                        assert!(error.message.to_ascii_lowercase().contains("image"));
                    }
                    assert!(captured.lock().unwrap().is_empty());
                }
                server.abort();
            }
        }
    }
}

fn trae_json_frames(body: &[u8]) -> Vec<Value> {
    std::str::from_utf8(body)
        .unwrap()
        .lines()
        .filter_map(|s| s.strip_prefix("data:"))
        .filter(|s| s.trim() != "[DONE]")
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

#[tokio::test]
async fn trae_namespace_custom_tool_continuation_matches_explicit_history() {
    let route = ProxyRoute::CodexResponses;
    for stream in [true, false] {
        let (origin, captured, _, server) = trae_r6_origin_mode("custom").await;
        let state = forwarder_test_state("trae-custom-context");
        let id = r5_timing_install_trae(&state, ProviderType::TraeSolo, route.app(), &origin).await;
        let tools = json!([{"type":"namespace","name":"functions","tools":[{"type":"custom","name":"exec"}]}]);
        let user = json!({"role":"user","content":[{"type":"input_text","text":"test"}]});
        let first = json!({"model":TRAE_R6_MODEL,"input":[user],"tools":tools,"stream":stream});
        let send = |input: Value| {
            trae_r6_forward(
                state.clone(),
                route,
                &id,
                None,
                Bytes::from(input.to_string()),
            )
        };
        let bytes = collect_response_body(send(first).await.unwrap()).await;
        let reply: Value = if stream {
            let frames = trae_json_frames(&bytes);
            frames.last().unwrap()["response"].clone()
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        assert_eq!(reply.get("usage"), Some(&Value::Null), "{reply}");
        let call = &reply["output"][0];
        assert_eq!(call["type"], "custom_tool_call", "{reply}");
        assert_eq!(call["namespace"], "functions");
        assert_eq!(call["name"], "exec");
        assert_eq!(call["input"], "status");
        let result =
            json!({"type":"custom_tool_call_output","call_id":call["call_id"],"output":"done"});
        for follow in [
            json!({"model":TRAE_R6_MODEL,"input":[result],"tools":tools,"previous_response_id":reply["id"]}),
            json!({"model":TRAE_R6_MODEL,"input":[user,call,result],"tools":tools}),
        ] {
            let next = collect_response_body(send(follow).await.unwrap()).await;
            assert!(String::from_utf8_lossy(&next).contains("ack"));
        }
        let sent = captured.lock().unwrap();
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[1]["messages"], sent[2]["messages"]);
        assert_eq!(sent[1]["messages"][2]["tool_call_id"], "call_first");
        server.abort();
    }
}

#[tokio::test]
async fn trae_aborted_generation_preserves_usage_and_never_commits_a_continuation() {
    for kind in [
        ProviderType::TraeSolo,
        ProviderType::TraeRaw,
        ProviderType::TraeIntl,
    ] {
        for stream in [true, false] {
            let route = ProxyRoute::CodexResponses;
            let label = format!("trae-abort-{kind:?}-{stream}");
            let (origin, sent, refreshes, server) = trae_r6_origin_mode("aborted").await;
            let state = forwarder_test_state(&label);
            let id = r5_timing_install_trae(&state, kind, route.app(), &origin).await;
            let (path, body) = trae_r6_input(route, stream, "omitted");
            let result = trae_r6_forward(state.clone(), route, &id, path, body).await;
            if stream {
                let frames = trae_json_frames(&collect_response_body(result.unwrap()).await);
                assert_eq!(frames.last().unwrap()["type"], "response.failed", "{label}");
                assert!(!frames.iter().any(|f| f["type"] == "response.completed"));
            } else {
                assert_eq!(
                    result.unwrap_err().status,
                    StatusCode::BAD_GATEWAY,
                    "{label}"
                );
            }
            assert_eq!(sent.lock().unwrap().len(), 1, "{label}");
            assert_eq!(refreshes.load(Ordering::SeqCst), 0);
            assert_eq!(state.previous_response_cache_stats().current_entries, 0);
            let usage = state.usage_snapshot().await;
            assert_eq!(usage.logs.len(), 1, "{label}");
            assert_eq!(usage.logs[0].total_tokens, Some(5), "{label}");
            server.abort();
        }
    }
}

#[tokio::test]
async fn trae_no_replay_after_output_or_business_refusal_and_no_failed_cache_entry() {
    let route = ProxyRoute::CodexResponses;
    for (mode, stream) in [("late", true), ("late", false), ("refusal", true)] {
        let (origin, sent, refreshes, server) = trae_r6_origin_mode(mode).await;
        let state = forwarder_test_state("trae-failure");
        let id = r5_timing_install_trae(&state, ProviderType::TraeSolo, route.app(), &origin).await;
        let (path, body) = trae_r6_input(route, stream, "omitted");
        let result = trae_r6_forward(state.clone(), route, &id, path, body).await;
        if mode == "late" && stream {
            let frames = trae_json_frames(&collect_response_body(result.unwrap()).await);
            let failed = frames.last().unwrap();
            assert_eq!(failed["type"], "response.failed");
            assert!(frames[0]["response"]["id"].is_string());
            assert_eq!(failed["response"]["id"], frames[0]["response"]["id"]);
            assert_eq!(failed["response"]["model"], frames[0]["response"]["model"]);
            for (i, v) in frames.iter().enumerate() {
                assert_eq!(v["sequence_number"], i);
            }
        } else {
            let error = result.unwrap_err();
            assert_eq!(
                error.status,
                if mode == "late" {
                    StatusCode::UNAUTHORIZED
                } else {
                    StatusCode::FORBIDDEN
                }
            );
            assert!(!error.message.contains("do not reflect"));
        }
        assert_eq!(sent.lock().unwrap().len(), 1);
        assert_eq!(refreshes.load(Ordering::SeqCst), 0);
        assert_eq!(state.previous_response_cache_stats().current_entries, 0);
        server.abort();
    }
}

#[tokio::test]
async fn trae_stale_401_waiters_reuse_rotated_credential_and_reject_recreated_account() {
    let kind = ProviderType::TraeSolo;
    let (origin, _, refreshes, server) = trae_r6_origin_mode("401").await;
    let state = forwarder_test_state("trae-rejected-generation");
    r5_timing_install_trae(&state, kind, AppKind::Codex, &origin).await;
    let (account, instance) = state
        .find_account_for_provider_with_incarnation(kind, "r5-trae-account")
        .await
        .unwrap();
    let rejected = crate::state::TraeRejectedCredential {
        incarnation: instance,
        token_generation: account.token_refresh_generation,
    };
    let renew = |r| {
        state.refresh_rejected_trae_credential(
            kind,
            &account.id,
            account.auth_identity_generation,
            r,
        )
    };
    let (a, b) = tokio::join!(renew(rejected), renew(rejected));
    a.unwrap();
    b.unwrap();
    renew(rejected).await.unwrap();
    assert!(renew(crate::state::TraeRejectedCredential {
        incarnation: instance + 1,
        ..rejected
    })
    .await
    .is_err());
    let updated = state
        .find_account_for_provider(kind, &account.id)
        .await
        .unwrap();
    assert_eq!(
        updated.token_refresh_generation,
        account.token_refresh_generation + 1
    );
    assert_eq!(
        updated.refresh_token.as_deref(),
        Some("synthetic-refresh-rotated")
    );
    assert_eq!(refreshes.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn trae_chat_usage_is_a_separate_opt_in_frame() {
    let route = ProxyRoute::CodexChatCompletions;
    let (origin, _, server) = trae_r6_origin().await;
    let state = forwarder_test_state("trae-usage");
    let id = r5_timing_install_trae(&state, ProviderType::TraeSolo, route.app(), &origin).await;
    for enabled in [true, false] {
        let request = json!({"model":TRAE_R6_MODEL,"stream":true,"messages":[{"role":"user","content":"hi"}],"stream_options":{"include_usage":enabled}});
        let response = trae_r6_forward(
            state.clone(),
            route,
            &id,
            None,
            Bytes::from(request.to_string()),
        )
        .await
        .unwrap();
        let body = collect_response_body(response).await;
        let frames = trae_json_frames(&body);
        let usage = frames.iter().filter(|f| f.get("usage").is_some()).count();
        assert_eq!(usage, usize::from(enabled), "{frames:?}");
        if enabled {
            assert_eq!(frames.last().unwrap()["choices"], json!([]));
            assert_eq!(frames.last().unwrap()["usage"]["total_tokens"], 5);
        }
    }
    server.abort();
}

// A child process isolates the trusted deployment setting from parallel
// default-deny tests. No credential or test bypass enters the runtime parser.
#[tokio::test]
async fn trae_verified_group_images_and_lines_reach_all_public_clients() {
    use crate::domain::trae::{
        evidence::*, TraeAccountProfile, TRAE_CHAT_PATH, TRAE_MODEL_DETAIL_PATH,
    };
    use axum::response::IntoResponse;
    let row = json!({"name":"VerifiedAgent","display_name":"Verified Agent","status":true,"selectable":true,"multimodal":true});
    if std::env::var_os("TRAE_OFFLINE_CHILD").is_none() {
        let profile = TraeAccountProfile::parse(Some(
            &json!({"uid":"fixture-uid","machineId":"fixture-machine","deviceId":"fixture-device"}),
        ))
        .unwrap();
        let receipt = Receipt {
            binding: binding(&profile, "r5-trae-account", 1),
            model: "VerifiedAgent".into(),
            function: Function::SoloAgentRemote,
            row_sha256: row_digest(&row),
            observed_at_ms: crate::infra::time::now_ms() as i64,
            lines: true,
            images: true,
            omit_config_name_pair_sha256: None,
            stable_session_pair_sha256: None,
            stream_sha256: "c".repeat(64),
        };
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("trae_verified_group_images_and_lines_reach_all_public_clients")
            .env("TRAE_OFFLINE_CHILD", "1")
            .env(
                "TOKENSWITCH_TRAE_SOLO_RECEIPTS",
                serde_json::to_string(&[receipt]).unwrap(),
            )
            .output()
            .unwrap();
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
            "{} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    const PNG:&str="iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=";
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let app = axum::Router::new().fallback(axum::routing::any(
        move |method: http::Method, uri: http::Uri, headers: HeaderMap, body: Bytes| {
            let row = row.clone();
            let seen = seen.clone();
            async move {
                assert_eq!(headers["authorization"], "Cloud-IDE-JWT synthetic-access");
                assert_eq!(
                    headers["x-ide-version"],
                    crate::domain::trae::TRAE_IDE_VERSION
                );
                match uri.path() {
                    TRAE_MODEL_DETAIL_PATH => {
                        axum::Json(json!({"config_info_list":[]})).into_response()
                    }
                    GROUPS_PATH => {
                        assert_eq!(method, http::Method::GET);
                        assert_eq!(uri.query(), Some("functions=solo_agent_remote"));
                        axum::Json(json!({"data":{"list":[{"function":AGENT,"models":[row]}]}}))
                            .into_response()
                    }
                    TRAE_CHAT_PATH => {
                        let payload: Value = serde_json::from_slice(&body).unwrap();
                        assert_eq!(payload["function"], AGENT);
                        assert_eq!(payload["config_name"], "VerifiedAgent");
                        assert!(payload["messages"].to_string().contains(PNG));
                        seen.fetch_add(1, Ordering::SeqCst);
                        (
                            [(CONTENT_TYPE, "text/event-stream")],
                            TRAE_R6_REFERENCE_DIALECT,
                        )
                            .into_response()
                    }
                    _ => panic!("unexpected Trae fixture operation"),
                }
            }
        },
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for route in [
        ProxyRoute::CodexResponses,
        ProxyRoute::CodexChatCompletions,
        ProxyRoute::ClaudeMessages,
    ] {
        let state = forwarder_test_state("trae-verified-rail");
        let id = r5_timing_install_trae(&state, ProviderType::TraeSolo, route.app(), &origin).await;
        for stream in [false, true] {
            let mut request =
                json!({"model":"VerifiedAgent","stream":stream,"function":"caller_override"});
            let url = format!("data:image/png;base64,{PNG}");
            match route {
                ProxyRoute::CodexResponses => {
                    request["input"] =
                        json!([{"role":"user","content":[{"type":"input_image","image_url":url}]}])
                }
                ProxyRoute::CodexChatCompletions => {
                    request["messages"] = json!([{"role":"user","content":[{"type":"image_url","image_url":{"url":url}}]}])
                }
                _ => {
                    request["max_tokens"] = json!(128);
                    request["messages"] = json!([{"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":PNG}}]}]);
                }
            }
            let response = trae_r6_forward(
                state.clone(),
                route,
                &id,
                None,
                Bytes::from(request.to_string()),
            )
            .await
            .unwrap();
            let bytes = collect_response_body(response).await;
            let text = String::from_utf8_lossy(&bytes);
            assert!(text.contains("fixture") && text.contains("reply"), "{text}");
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 6);
    server.abort();
}
