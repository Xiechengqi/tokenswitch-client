// The upstream is account B. Reject any sealed input B cannot open, even
// when it survives a repair (notably a compaction from account A).
#[derive(Clone, Copy, Debug)]
enum SealedWire {
    Http,
    Stream,
    Fallback,
    Metered,
    Late,
    Always,
}

fn sealed_fixture_rejects(behavior: CodexR6Behavior, body: &Value) -> bool {
    match behavior {
        CodexR6Behavior::Sealed(SealedWire::Always) => return true,
        CodexR6Behavior::Sealed(_) | CodexR6Behavior::Market => {}
        _ => return false,
    }
    body.get("response").unwrap_or(body)["input"]
        .as_array()
        .is_some_and(|items| {
            items.iter().any(|item| {
                item["encrypted_content"]
                    .as_str()
                    .is_some_and(|text| !text.starts_with('B'))
            })
        })
}

fn sealed_fixture_error() -> Value {
    json!({"code":"invalid_encrypted_content","type":"invalid_request_error","message":"The encrypted content for item rs_1 could not be verified."})
}

fn sealed_fixture_http(behavior: CodexR6Behavior) -> Response {
    if matches!(
        behavior,
        CodexR6Behavior::Sealed(SealedWire::Stream | SealedWire::Fallback | SealedWire::Late)
    ) {
        let prefix = if matches!(behavior, CodexR6Behavior::Sealed(SealedWire::Late)) {
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"sent\"}\n\n"
        } else {
            ""
        };
        let failed = json!({"type":"response.failed","response":{"id":"resp_rejected","status":"failed","error":sealed_fixture_error(),"output":[],"usage":null}});
        (
            [(CONTENT_TYPE, "text/event-stream")],
            format!("{prefix}data: {failed}\n\n"),
        )
            .into_response()
    } else {
        (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error":sealed_fixture_error()})),
        )
            .into_response()
    }
}

fn sealed_fixture_body() -> Value {
    json!({"model":"gpt-5.4","prompt_cache_key":"thread-67","input":[
        {"type":"reasoning","id":"rs_1","encrypted_content":"A1","summary":[]},
        {"type":"function_call","call_id":"call_1","name":"read","arguments":"{}"},
        {"type":"function_call_output","call_id":"call_1","output":"ok"},
        {"type":"message","role":"user","content":"continue"}
    ]})
}

fn sealed_assert_replay(f: &CodexR6Fixture) {
    let seen = f.observations.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].connection, seen[1].connection);
    assert_eq!(
        seen[0].headers["authorization"],
        seen[1].headers["authorization"]
    );
    assert_eq!(
        seen[0].headers.get("chatgpt-account-id"),
        seen[1].headers.get("chatgpt-account-id")
    );
    let mut expected = seen[0].body.clone();
    let removed = expected["input"].as_array_mut().unwrap().remove(0);
    assert_eq!(removed["type"], "reasoning");
    assert_eq!(expected, seen[1].body);
}

async fn sealed_post(f: &CodexR6Fixture, body: Value) -> Result<Response, ProxyError> {
    forward_codex_responses(
        f.state.clone(),
        test_share_headers(&f.share_id),
        Bytes::from(body.to_string()),
        None,
    )
    .await
}

#[tokio::test]
async fn sealed_history_oauth_http_repairs_once_then_keeps_new_reasoning() {
    for wire in [SealedWire::Http, SealedWire::Stream] {
        for stream in [false, true] {
            let f = CodexR6Fixture::with_behavior(
                &format!("sealed-{wire:?}-{stream}").to_lowercase(),
                CodexR6Behavior::Sealed(wire),
            )
            .await;
            let mut body = sealed_fixture_body();
            body["stream"] = json!(stream);
            let response = sealed_post(&f, body.clone()).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["x-tokenswitch-removed-reasoning"], "1");
            let result = String::from_utf8(collect_response_body(response).await).unwrap();
            assert!(result.contains("hello") && !result.contains("invalid_encrypted_content"));
            sealed_assert_replay(&f);
            let logs = f.state.usage_snapshot().await.logs;
            assert_eq!(logs.len(), 1);
            assert_eq!(logs[0].status_code, 200);
            assert_eq!(logs[0].total_tokens, Some(3));
            body["input"]
                .as_array_mut()
                .unwrap()
                .push(json!({"type":"reasoning","summary":[],"encrypted_content":"B2"}));
            let next = sealed_post(&f, body).await.unwrap();
            assert_eq!(next.headers()["x-tokenswitch-removed-reasoning"], "1");
            let _ = collect_response_body(next).await;
            let seen = f.observations.lock().unwrap();
            assert_eq!(seen.len(), 3);
            let last = seen[2].body["input"].as_array().unwrap();
            assert!(!last.iter().any(|i| i["encrypted_content"] == "A1"));
            assert!(last.iter().any(|i| i["encrypted_content"] == "B2"));
        }
    }
}

#[tokio::test]
async fn sealed_history_native_socket_and_http_fallback_hide_the_rejection() {
    for wire in [SealedWire::Http, SealedWire::Fallback] {
        let f = CodexR6Fixture::with_behavior(
            &format!("socket-{wire:?}").to_lowercase(),
            CodexR6Behavior::Sealed(wire),
        )
        .await;
        let mut body = sealed_fixture_body();
        body["type"] = json!("response.create");
        let events = f.send_turn(None, None, None, "sealed-socket", body).await;
        assert_eq!(events.last().unwrap()["type"], "response.completed");
        assert!(!events
            .iter()
            .any(|v| v["type"] == "error" || v["type"] == "response.failed"));
        sealed_assert_replay(&f);
        assert_eq!(f.state.usage_snapshot().await.logs.len(), 1);
    }
}

#[tokio::test]
async fn sealed_history_never_replays_late_or_twice_and_preserves_compaction() {
    for (name, wire, compact, n) in [
        ("late", SealedWire::Late, false, 1),
        ("twice", SealedWire::Always, false, 2),
        ("compact", SealedWire::Http, true, 2),
        ("compact-only", SealedWire::Http, true, 1),
        ("compact-stream", SealedWire::Stream, true, 1),
    ] {
        let f = CodexR6Fixture::with_behavior(name, CodexR6Behavior::Sealed(wire)).await;
        let mut body = sealed_fixture_body();
        body["stream"] = json!(true);
        if compact && n == 1 {
            body["input"].as_array_mut().unwrap().remove(0);
        }
        if compact {
            body["input"]
                .as_array_mut()
                .unwrap()
                .push(json!({"type":"compaction","encrypted_content":"A2"}));
        }
        let response = sealed_post(&f, body).await;
        if compact {
            let error = response.unwrap_err();
            assert_eq!(error.status, StatusCode::BAD_REQUEST);
            assert_eq!(error.error_code(), "conversation_history_unreadable");
            assert!(!error.retryable());
            assert!(error.client_message().contains("请新开一段对话。"));
            assert!(error.client_message().contains("Start a new conversation."));
            if n == 2 {
                sealed_assert_replay(&f);
            }
        } else if let Ok(response) = response {
            let _ = collect_response_body(response).await;
        }
        assert_eq!(f.observations.lock().unwrap().len(), n);
    }
}

#[tokio::test]
async fn sealed_history_public_key_zero_cache_and_account_isolation() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (state, execution) =
        codex_key_fixture(format!("http://{}", listener.local_addr().unwrap())).await;
    let seen = Arc::new(StdMutex::new(Vec::new()));
    let capture = seen.clone();
    let route = axum::routing::post(
        move |headers: HeaderMap, axum::Json(body): axum::Json<Value>| {
            let capture = capture.clone();
            async move {
                assert_eq!(headers["authorization"], "Bearer fixture-only-key");
                let denied =
                    sealed_fixture_rejects(CodexR6Behavior::Sealed(SealedWire::Http), &body);
                capture.lock().unwrap().push(body);
                if denied {
                    sealed_fixture_http(CodexR6Behavior::Sealed(SealedWire::Http))
                } else {
                    axum::Json(codex_r6_completed("r")["response"].clone()).into_response()
                }
            }
        },
    );
    let server = tokio::spawn(async move {
        axum::serve(listener, axum::Router::new().route("/v1/responses", route))
            .await
            .unwrap()
    });
    let mut history = sealed_reasoning::History::default();
    let mut ctx = UsageLogContext {
        share_id: Some("unseen-share".into()),
        ..Default::default()
    };
    // Invalid JSON would fail if a miss so much as tried to parse the request.
    let mut miss = Bytes::from_static(b"encrypted_content");
    let pointer = miss.as_ptr();
    history.filter_bytes(&execution, &ctx, &mut miss).unwrap();
    assert_eq!(miss.as_ptr(), pointer);
    let bytes = Bytes::from(sealed_fixture_body().to_string());
    let response = forward_with_attempt(
        state,
        ProxyRoute::CodexResponses,
        None,
        codex_key_headers(false),
        bytes.clone(),
        ForwardAttemptContext {
            execution: Some(execution.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["x-tokenswitch-removed-reasoning"], "1");
    let _ = collect_response_body(response).await;
    server.abort();
    assert_eq!(seen.lock().unwrap().len(), 2);
    ctx.share_id = Some("key-share".into());
    let mut original = execution.clone();
    original.stored.resource.credential_generation += 1;
    let mut body = bytes.clone();
    history.filter_bytes(&original, &ctx, &mut body).unwrap();
    assert_eq!(body, bytes);
    history.filter_bytes(&execution, &ctx, &mut body).unwrap();
    assert_ne!(body, bytes);
}

#[tokio::test]
async fn sealed_history_releases_the_first_hold_before_the_next_send() {
    for surface in ["ws", "http"] {
        let f = CodexR6Fixture::with_behavior(
            &format!("sealed-quota-{surface}"),
            CodexR6Behavior::Sealed(SealedWire::Metered),
        )
        .await;
        f.state
            .configure_value_quota_router_for_test("sealed-quota")
            .await;
        let scope = install_hosted_search_fixture(
            &f.state,
            &f.share_id,
            AppKind::Codex,
            &f.execution.stored.provider.id,
            "gpt-5.4",
            surface,
            None,
        )
        .await;
        let mut body = sealed_fixture_body();
        body["tools"] = json!([{"type":"web_search"}]);
        for run in 1..=2 {
            if surface == "ws" {
                body["type"] = json!("response.create");
                let events = f
                    .send_turn(None, None, None, "sealed-quota", body.clone())
                    .await;
                assert_eq!(events.last().unwrap()["type"], "response.completed");
            } else {
                body["stream"] = json!(true);
                let r = sealed_post(&f, body.clone()).await.unwrap();
                assert_eq!(r.status(), StatusCode::OK);
                let _ = collect_response_body(r).await;
            }
            let report = f
                .state
                .value_quota_breakdown(&scope.share_id, &scope.email)
                .await
                .unwrap();
            assert_eq!(
                report["rows"][0]["confirmedPicos"],
                (3_000_000 * run).to_string()
            );
            assert_eq!(f.observations.lock().unwrap().len(), run + 1);
        }
    }
}

#[tokio::test]
async fn sealed_history_signed_socket_reports_removal_and_never_replays_a_plain_input() {
    let f = CodexR6Fixture::bridged("sealed-post", CodexR6Behavior::Sealed(SealedWire::Http)).await;
    let r = f
        .post(f.post_headers("req_sealed_post"), sealed_fixture_body())
        .await
        .unwrap();
    assert_eq!(r.headers()["x-tokenswitch-removed-reasoning"], "1");
    let events = post_events(r).await;
    assert_eq!(events.last().unwrap()["type"], "response.completed");
    sealed_assert_replay(&f);
    let plain =
        CodexR6Fixture::with_behavior("sealed-plain", CodexR6Behavior::Sealed(SealedWire::Always))
            .await;
    let r = sealed_post(
        &plain,
        json!({"model":"gpt-5.4","input":"encrypted content could not be verified"}),
    )
    .await
    .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_eq!(plain.observations.lock().unwrap().len(), 1);
}
