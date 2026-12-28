type NativeClient =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn native_client(address: std::net::SocketAddr) -> NativeClient {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = format!("ws://{address}/responses")
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "x-session-affinity",
        HeaderValue::from_static("r6-native-session"),
    );
    tokio_tungstenite::connect_async(request).await.unwrap().0
}

async fn native_send(client: &mut NativeClient, body: Value) -> Value {
    client
        .send(TungsteniteMessage::Text(body.to_string()))
        .await
        .unwrap();
    loop {
        let event = codex_r4_next_json(client).await;
        if matches!(
            event["type"].as_str(),
            Some("response.completed" | "response.failed" | "response.cancelled" | "error")
        ) {
            return event;
        }
    }
}

fn native_create() -> Value {
    json!({"type":"response.create","model":"gpt-5.4","input":[{"role":"user","content":"first question"}]})
}

fn native_delta(first: &Value) -> Value {
    let id = first["response"]["id"].as_str().unwrap();
    json!({"type":"response.create","model":"gpt-5.4","previous_response_id":id,"input":[{"role":"user","content":"follow up"}]})
}

fn native_miss(event: Value) {
    assert_eq!(event["status"], 409, "{event}");
    assert_eq!(event["error"]["code"], "previous_response_not_found");
    assert_eq!(event["error"]["param"], "previous_response_id");
}

#[tokio::test]
async fn codex_native_delta_latest_model_and_full_recovery() {
    let f = CodexR6Fixture::new("native-delta").await;
    let mut client = native_client(f.address).await;
    let first = native_send(&mut client, native_create()).await;
    let delta = native_delta(&first);
    let mut unknown = delta.clone();
    unknown["previous_response_id"] = json!("unknown");
    native_miss(native_send(&mut client, unknown).await);
    let mut changed = delta.clone();
    changed["model"] = json!("gpt-5.5");
    native_miss(native_send(&mut client, changed).await);
    assert_eq!(f.observations.lock().unwrap().len(), 1);
    let second = native_send(&mut client, delta.clone()).await;
    assert_eq!(second["type"], "response.completed", "{second}");
    native_miss(native_send(&mut client, delta.clone()).await);
    let mut full = native_create();
    full["input"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"user","content":"full retry"}));
    assert_eq!(
        native_send(&mut client, full).await["type"],
        "response.completed"
    );
    assert_eq!(f.state.usage_snapshot().await.logs.len(), 3);
    assert_eq!(f.handshakes.lock().unwrap().len(), 1);
    let seen = f.observations.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(
        seen[1].body["previous_response_id"],
        delta["previous_response_id"]
    );
    assert_eq!(seen[1].body["input"], delta["input"]);
    assert!(seen[2].body.get("previous_response_id").is_none());
}

async fn native_enable_cache(f: &CodexR6Fixture) {
    f.state
        .mutate_shares_immediate(|shares| shares.shares[0].previous_response_cache_enabled = true)
        .await
        .unwrap();
}

#[tokio::test]
async fn codex_native_tool_delta_never_injects_snapshot() {
    let f = CodexR6Fixture::with_behavior("native-tools", CodexR6Behavior::ToolComplete).await;
    native_enable_cache(&f).await;
    let mut client = native_client(f.address).await;
    let first = native_send(&mut client, native_create()).await;
    let mut delta = native_delta(&first);
    delta["input"] = json!([{"type":"function_call_output","call_id":"call_lookup","output":"ok"}]);
    assert_eq!(
        native_send(&mut client, delta.clone()).await["type"],
        "response.completed"
    );
    let seen = f.observations.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].connection, seen[1].connection);
    assert_eq!(seen[1].body["input"], delta["input"]);
    assert_eq!(
        seen[1].body["previous_response_id"],
        first["response"]["id"]
    );
}

#[tokio::test]
async fn codex_native_dead_connection_never_reconnects_or_falls_back() {
    let f = CodexR6Fixture::with_behavior("native-dead", CodexR6Behavior::CloseAfterComplete).await;
    let mut client = native_client(f.address).await;
    let first = native_send(&mut client, native_create()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    native_miss(native_send(&mut client, native_delta(&first)).await);
    assert_eq!(f.observations.lock().unwrap().len(), 1);
    assert_eq!(f.handshakes.lock().unwrap().len(), 1);
    assert_eq!(f.state.usage_snapshot().await.logs.len(), 1);
}

#[tokio::test]
async fn codex_native_failed_turn_invalidates_parent() {
    let f = CodexR6Fixture::with_behavior("native-failed", CodexR6Behavior::FailSecond).await;
    let mut client = native_client(f.address).await;
    let first = native_send(&mut client, native_create()).await;
    let failed = native_send(&mut client, native_delta(&first)).await;
    assert_eq!(failed["type"], "response.failed", "{failed}");
    native_miss(native_send(&mut client, native_delta(&first)).await);
    assert_eq!(f.observations.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn codex_native_cancelled_turn_invalidates_parent() {
    let f = CodexR6Fixture::with_behavior("native-cancelled", CodexR6Behavior::CancelSecond).await;
    let mut client = native_client(f.address).await;
    let first = native_send(&mut client, native_create()).await;
    let cancelled = native_send(&mut client, native_delta(&first)).await;
    assert_eq!(cancelled["type"], "response.cancelled", "{cancelled}");
    native_miss(native_send(&mut client, native_delta(&first)).await);
    assert_eq!(f.observations.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn codex_native_pool_selects_producing_connection() {
    let f = CodexR6Fixture::new("native-pool").await;
    let mut a = native_client(f.address).await;
    let mut b = native_client(f.address).await;
    let first = native_send(&mut a, native_create()).await;
    let second = native_send(&mut b, native_create()).await;
    let scope = UsageLogContext {
        share_id: Some(f.share_id.clone()),
        user_email: Some("owner@example.com".into()),
        ..Default::default()
    };
    let session = codex_scoped_cache_key(&f.execution, &scope, Some("r6-native-session"));
    let key = prepare_responses_websocket_target_with_client_headers(
        &f.state,
        &f.execution,
        ResponsesWebsocketMode::Codex,
        session.as_deref(),
        None,
        &[],
        Some(&scope),
    )
    .await
    .unwrap()
    .pool_key
    .unwrap();
    f.cache_keys
        .lock()
        .unwrap()
        .extend([key.clone(), key.clone()]);
    for (mut client, n) in [(a, 1), (b, 2)] {
        client.close(None).await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while responses_websocket_pool()
                .lock()
                .unwrap()
                .entries
                .get(&key)
                .map(VecDeque::len)
                != Some(n)
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }
    let mut c = native_client(f.address).await;
    for parent in [first, second] {
        assert_eq!(
            native_send(&mut c, native_delta(&parent)).await["type"],
            "response.completed"
        );
    }
    assert_eq!(f.handshakes.lock().unwrap().len(), 2);
    let seen = f.observations.lock().unwrap();
    assert_eq!(seen.len(), 4);
    assert_ne!(seen[0].connection, seen[1].connection);
    assert_eq!(seen[0].connection, seen[2].connection);
    assert_eq!(seen[1].connection, seen[3].connection);
}

#[tokio::test]
async fn codex_native_router_post_rejects_cached_parent_http_keeps_snapshot() {
    let f = CodexR6Fixture::new("native-post").await;
    native_enable_cache(&f).await;
    let scope = UsageLogContext {
        share_id: Some(f.share_id.clone()),
        user_email: Some("owner@example.com".into()),
        ..Default::default()
    };
    let scope = codex_previous_response_cache_scope(&f.state, &f.execution, &scope, None)
        .await
        .unwrap();
    assert!(f.state.cache_previous_response_context(
        scope,
        "cached",
        vec![json!({"type":"function_call","name":"read","arguments":"{}","call_id":"c"})],
        test_now_ms()
    ));
    for router in [true, false] {
        let mut headers = test_share_headers(&f.share_id);
        if router {
            headers.insert(
                "x-tokenswitch-responses-websocket",
                HeaderValue::from_static("1"),
            );
        }
        let result=forward_with_attempt(f.state.clone(),ProxyRoute::CodexResponses,None,headers,
            Bytes::from_static(br#"{"model":"gpt-5.4","previous_response_id":"cached","input":[{"type":"function_call_output","call_id":"c","output":"ok"}],"stream":false}"#),
            ForwardAttemptContext{execution:Some(f.execution.clone()),..Default::default()}).await;
        if router {
            let error = result.unwrap_err();
            assert_eq!(error.status, StatusCode::CONFLICT);
            assert_eq!(error.error_code(), "previous_response_not_found");
            assert!(f.observations.lock().unwrap().is_empty());
        } else {
            let response = result.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            collect_response_body(response).await;
            let seen = f.observations.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0].body["input"][0]["type"], "function_call");
            assert_eq!(seen[0].body["input"][1]["type"], "function_call_output");
            assert!(seen[0].body.get("previous_response_id").is_none());
        }
    }
}

#[tokio::test]
async fn codex_native_pool_isolates_share_user_and_credentials() {
    let f = CodexR6Fixture::new("native-isolation").await;
    let other = "native-other-share";
    install_bound_test_share(
        &f.state,
        other,
        AppKind::Codex,
        ProviderType::CodexOAuth,
        &f.execution.stored.provider.id,
    )
    .await;
    f.state
        .mutate_shares_immediate(|shares| {
            let grants = &mut shares.shares[0].user_grants;
            let mut grant = grants["owner@example.com"].clone();
            grant.email = "peer@example.com".to_string();
            grants.insert(grant.email.clone(), grant);
        })
        .await
        .unwrap();
    let first = f.turn(None, None, "initial").await;
    let first = first.last().unwrap();
    let delta = native_delta(first);
    for (share, user) in [
        (other, "owner@example.com"),
        (f.share_id.as_str(), "peer@example.com"),
    ] {
        let state = f.state.clone();
        let share = share.to_string();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = axum::Router::new().route(
            "/responses",
            axum::routing::get(move |ws: WebSocketUpgrade, mut headers: HeaderMap| {
                let state = state.clone();
                headers.insert(
                    "x-tokenswitch-share-id",
                    HeaderValue::from_str(&share).unwrap(),
                );
                headers.insert("x-tokenswitch-user-email", HeaderValue::from_static(user));
                async move {
                    forward_codex_responses_ws(state, headers, ws)
                        .await
                        .unwrap()
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut client = native_client(address).await;
        native_miss(native_send(&mut client, delta.clone()).await);
        client.close(None).await.unwrap();
        server.abort();
    }
    f.state
        .mutate_accounts_immediate(|accounts| {
            accounts.accounts[0].access_token = Some("fixture-rotated".into());
        })
        .await
        .unwrap();
    let events = f
        .turn(None, first["response"]["id"].as_str(), "rotated")
        .await;
    native_miss(events.last().unwrap().clone());
    assert_eq!(f.observations.lock().unwrap().len(), 1);
    assert_eq!(f.handshakes.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn codex_native_reported_alias_and_mismatch_are_audit_only() {
    for (name, reported, mismatch) in [
        ("native-alias", "gpt-5.4-2026-09-01", false),
        ("native-mismatch", "gpt-5.5", true),
    ] {
        let f = CodexR6Fixture::with_behavior(name, CodexR6Behavior::ReportModel(reported)).await;
        let mut client = native_client(f.address).await;
        let first = native_send(&mut client, native_create()).await;
        let delta = native_delta(&first);
        let second = native_send(&mut client, delta.clone()).await;
        assert_eq!(second["type"], "response.completed");
        let logs = f.state.usage_snapshot().await.logs;
        assert_eq!(logs.len(), 2);
        assert_eq!(logs[0].reported_model.as_deref(), Some(reported));
        assert_eq!(logs[0].reported_model_mismatch, Some(mismatch));
        assert_eq!(f.handshakes.lock().unwrap().len(), 1);
        let seen = f.observations.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].connection, seen[1].connection);
        assert_eq!(seen[0].body["model"], "gpt-5.4");
        assert_eq!(seen[1].body["model"], "gpt-5.4");
        assert_eq!(
            seen[1].body["previous_response_id"],
            first["response"]["id"]
        );
        assert_eq!(seen[1].body["input"], delta["input"]);
    }
}

#[tokio::test]
async fn codex_native_client_prewarm_accepts_empty_and_user_delta() {
    for (name, input) in [
        ("native-warm-empty", json!([])),
        (
            "native-warm-user",
            json!([{"role":"user","content":"follow up"}]),
        ),
    ] {
        let f = CodexR6Fixture::with_behavior(name, CodexR6Behavior::ClientPrewarm).await;
        let mut client = native_client(f.address).await;
        let mut warm = native_create();
        warm["generate"] = json!(false);
        let first = native_send(&mut client, warm.clone()).await;
        assert_eq!(first["type"], "response.completed", "{first}");
        let mut delta = native_delta(&first);
        delta["input"] = input.clone();
        let second = native_send(&mut client, delta).await;
        assert_eq!(second["type"], "response.completed", "{second}");
        assert_eq!(f.handshakes.lock().unwrap().len(), 1);
        let seen = f.observations.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0].transport, "ws");
        assert_eq!(seen[0].body["generate"], false);
        assert_eq!(seen[0].body["input"], warm["input"]);
        assert_eq!(seen[0].connection, seen[1].connection);
        assert_eq!(
            seen[1].body["previous_response_id"],
            first["response"]["id"]
        );
        assert_eq!(seen[1].body["input"], input);
    }
}

#[tokio::test]
async fn codex_native_client_prewarm_never_falls_back_to_http() {
    let f = CodexR6Fixture::with_behavior("native-warm-failure", CodexR6Behavior::Fallback).await;
    let mut warm = native_create();
    warm["generate"] = json!(false);
    let events = f.send_turn(None, None, None, "warm", warm).await;
    assert_eq!(events.last().unwrap()["type"], "error");
    assert_eq!(f.handshakes.lock().unwrap().len(), 1);
    assert!(f.observations.lock().unwrap().is_empty());
}

#[tokio::test]
async fn codex_native_rejection_finishes_timing_before_full_retry() {
    let f = CodexR6Fixture::new("native-timing").await;
    let state = f.state.clone();
    let execution = f.execution.clone();
    let context = UsageLogContext {
        share_id: Some(f.share_id.clone()),
        user_email: Some("owner@example.com".into()),
        ..Default::default()
    };
    let target = prepare_responses_websocket_target_with_client_headers(
        &state,
        &execution,
        ResponsesWebsocketMode::Codex,
        None,
        None,
        &[],
        Some(&context),
    )
    .await
    .unwrap();
    assert!(target.ws_url.starts_with("ws://127.0.0.1:"));
    let (tx, inbound) = tokio::sync::mpsc::channel(1);
    let (outbound, mut rx) = tokio::sync::mpsc::channel(1);
    let downstream = ResponsesClient::Stream {
        id: "timing".into(),
        inbound,
        outbound,
    };
    let slot = TimingSlot::default();
    let timing = slot.clone();
    let bridge = tokio::spawn(async move {
        let options = ResponsesWebsocketBridgeOptions {
            image_peer: None,
            strict_compatibility: false,
            headers: target.headers,
            connect_timeout: Duration::from_secs(2),
            first_byte_timeout: Some(Duration::from_secs(2)),
            stream_idle_timeout: Some(Duration::from_secs(2)),
            ws_url: target.ws_url,
            pool_key: None,
            mode: ResponsesWebsocketMode::Codex,
            grok_session_id: None,
            grok_turn_index: None,
            single_upstream_model: None,
            request_context: context,
            state: state.clone(),
            execution,
        };
        timing
            .run(bridge_responses_websocket_inner(
                downstream,
                options,
                timing.clone(),
            ))
            .await
    });
    let mut missing = native_create();
    missing["previous_response_id"] = json!("missing");
    let budget = RequestMemoryBudget::new(1024 * 1024);
    for body in [missing, native_create()] {
        let raw = body.to_string();
        let memory = budget
            .reserve(RequestMemoryComponent::InboundRaw, raw.len())
            .unwrap();
        tx.send((AxumWsMessage::Text(raw), memory)).await.unwrap();
        loop {
            let write = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .unwrap()
                .unwrap();
            write.delivered.send(()).unwrap();
            let AxumWsMessage::Text(raw) = write.frame else {
                continue;
            };
            let event: Value = serde_json::from_str(&raw).unwrap();
            if event["type"] == "response.created" {
                continue;
            }
            if body.get("previous_response_id").is_some() {
                native_miss(event);
                let snapshot = slot.get().unwrap().request().snapshot();
                assert_eq!(snapshot["result"], "failed");
                assert!(snapshot["milestonesMs"]["send_started"].is_null());
                assert!(f.state.usage_snapshot().await.logs.is_empty());
            } else {
                assert_eq!(event["type"], "response.completed");
            }
            break;
        }
    }
    drop(tx);
    bridge.await.unwrap().unwrap();
    let snapshot = slot.get().unwrap().request().snapshot();
    assert_eq!(snapshot["result"], "complete", "{snapshot}");
    assert!(snapshot["milestonesMs"]["terminal"].is_number());
    let logs = f.state.usage_snapshot().await.logs;
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].stream_status.as_deref(), Some("completed"));
    assert_eq!(f.observations.lock().unwrap().len(), 1);
}
