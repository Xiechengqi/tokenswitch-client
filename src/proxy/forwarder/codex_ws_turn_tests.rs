impl CodexR6Fixture {
    async fn bridged(name: &str, behavior: CodexR6Behavior) -> Self {
        let mut f = Self::with_behavior(name, behavior).await;
        f.save_switches(None, Some(true)).await;
        f
    }

    /// Save the Provider switches as the editor does and use the plan rebuilt
    /// from them. Only the loopback socket address has to be carried over.
    async fn save_switches(&mut self, websocket: Option<bool>, upstream: Option<bool>) {
        let id = self.execution.stored.provider.id.clone();
        let target = id.clone();
        self.state
            .try_mutate_providers_immediate(move |providers| {
                let stored = providers
                    .providers
                    .iter_mut()
                    .find(|p| p.app == AppKind::Codex && p.provider.id == target)
                    .unwrap();
                let meta = stored.provider.meta.get_or_insert_default();
                meta.codex_websocket_enabled = websocket;
                meta.codex_upstream_websocket_enabled = upstream;
                Ok::<_, anyhow::Error>(())
            })
            .await
            .unwrap()
            .unwrap();
        let mut providers = self.state.providers.read().await.clone();
        let mut plan = providers
            .runtime_plan(AppKind::Codex, &id)
            .unwrap()
            .as_ref()
            .clone();
        let url = "testCodexWebsocketUrl";
        plan.driver_options
            .insert(url.into(), self.execution.plan.driver_options[url].clone());
        plan.endpoint = self.execution.plan.endpoint.clone();
        Arc::make_mut(&mut providers.runtime_index).insert_plan_for_test(plan);
        let stored = providers
            .providers
            .iter()
            .find(|p| p.app == AppKind::Codex && p.provider.id == id)
            .unwrap()
            .clone();
        self.execution = ProviderExecution::from_store(&providers, stored).unwrap();
        self.state.replace_provider_store_for_test(providers).await;
    }

    async fn post_key(&self) -> String {
        let context = UsageLogContext {
            share_id: Some(self.share_id.clone()),
            user_email: Some("owner@example.com".into()),
            ..Default::default()
        };
        let session = codex_scoped_cache_key(&self.execution, &context, Some("r6-native-session"));
        let key = prepare_responses_websocket_target_with_client_headers(
            &self.state,
            &self.execution,
            ResponsesWebsocketMode::Codex,
            session.as_deref(),
            None,
            &[],
            Some(&context),
        )
        .await
        .unwrap()
        .pool_key
        .unwrap();
        self.cache_keys.lock().unwrap().push(key.clone());
        key
    }

    fn post_headers(&self, id: &str) -> HeaderMap {
        let mut h = test_share_headers(&self.share_id);
        h.insert("x-tokenswitch-responses-websocket", "1".parse().unwrap());
        h.insert("x-session-affinity", "r6-native-session".parse().unwrap());
        h.insert("x-tokenswitch-request-id", id.parse().unwrap());
        h
    }

    async fn post(&self, h: HeaderMap, mut value: Value) -> Result<Response, ProxyError> {
        let plan = self
            .state
            .providers
            .read()
            .await
            .runtime_plan(AppKind::Codex, &self.execution.stored.provider.id)
            .unwrap();
        assert!(plan
            .driver_options
            .get("testCodexWebsocketUrl")
            .and_then(Value::as_str)
            .is_some_and(|s| s.starts_with("ws://127.0.0.1:")));
        assert!(plan.endpoint.starts_with("http://127.0.0.1:"));
        value.as_object_mut().unwrap().remove("type");
        value["stream"] = json!(true);
        forward_codex_responses(self.state.clone(), h, Bytes::from(value.to_string()), None).await
    }

    fn assert_idle(&self) {
        assert!(!self.state.share_in_flight.has_in_flight(&self.share_id));
        assert_eq!(
            self.state.account_in_flight.snapshot().current(
                ProviderType::CodexOAuth,
                self.execution.managed_account_id().unwrap()
            ),
            0
        );
    }
}

async fn post_events(response: Response) -> Vec<Value> {
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["x-accel-buffering"], "no");
    let body = axum::body::to_bytes(response.into_body(), 2 << 20)
        .await
        .unwrap();
    std::str::from_utf8(&body)
        .unwrap()
        .strip_suffix("\n\n")
        .unwrap()
        .split("\n\n")
        .map(|part| {
            let (name, data) = part
                .strip_prefix("event: ")
                .unwrap()
                .split_once("\ndata: ")
                .unwrap();
            let event: Value = serde_json::from_str(data).unwrap();
            assert_eq!(event["type"], name);
            event
        })
        .collect()
}

fn idle_count(key: &str) -> usize {
    responses_websocket_pool()
        .lock()
        .unwrap()
        .entries
        .get(key)
        .map_or(0, VecDeque::len)
}

pub(crate) async fn signed_turn_fixture() -> (ServerState, String, impl Fn()) {
    let f = CodexR6Fixture::bridged("post-signed", CodexR6Behavior::Complete).await;
    let key = f.post_key().await;
    (f.state.clone(), f.share_id.clone(), move || {
        f.assert_idle();
        assert_eq!(idle_count(&key), 1);
        let handshakes = f.handshakes.lock().unwrap();
        assert_eq!(handshakes.len(), 1);
        assert!(!handshakes[0]
            .keys()
            .any(|k| k.as_str().starts_with("x-tokenswitch-")
                || matches!(k.as_str(), "x-codex-turn-state" | "x-codex-turn-metadata")));
        assert_eq!(
            handshakes[0]["x-client-request-id"],
            handshakes[0]["session_id"]
        );
        let seen = f.observations.lock().unwrap();
        for (i, obs) in seen.iter().enumerate() {
            assert_eq!(obs.connection, 1);
            assert_eq!(obs.body["client_metadata"]["turn"], i.to_string());
            assert_eq!(
                obs.body["input"],
                json!([{"role":"user","content":format!("question {i}")}])
            );
            if i > 0 {
                assert_eq!(obs.body["previous_response_id"], format!("resp_r6_1_{i}"));
            }
        }
    })
}

#[tokio::test]
async fn codex_ws_turn_dead_socket_and_full_history() {
    let f = CodexR6Fixture::bridged("post-dead", CodexR6Behavior::CloseAfterComplete).await;
    let key = f.post_key().await;
    let first = post_events(
        f.post(f.post_headers("req_post_a"), native_create())
            .await
            .unwrap(),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while responses_websocket_pool()
            .lock()
            .unwrap()
            .entries
            .get(&key)
            .is_some_and(|v| v.iter().any(codex_native::connected))
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let error = f
        .post(
            f.post_headers("req_post_b"),
            native_delta(first.last().unwrap()),
        )
        .await
        .unwrap_err();
    assert_eq!(error.status, StatusCode::CONFLICT);
    assert_eq!(error.error_code(), "previous_response_not_found");
    assert_eq!(f.observations.lock().unwrap().len(), 1);
    let events = post_events(
        f.post(f.post_headers("req_post_c"), native_create())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(events.last().unwrap()["type"], "response.completed");
    assert_eq!(f.handshakes.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn codex_ws_turn_fallback_one_usage() {
    let f = CodexR6Fixture::bridged("post-fallback", CodexR6Behavior::Fallback).await;
    let events = post_events(
        f.post(f.post_headers("req_post_fallback"), native_create())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(events.last().unwrap()["type"], "response.completed");
    let logs = f.state.usage_snapshot().await.logs;
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].request_id, "req_post_fallback");
    assert_eq!(f.observations.lock().unwrap()[0].transport, "http");
}

#[tokio::test]
async fn codex_ws_turn_cancel_concurrent() {
    let f = CodexR6Fixture::bridged("post-cancel", CodexR6Behavior::HoldTurn).await;
    let key = f.post_key().await;
    let (a, b) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            f.post(f.post_headers("req_post_left"), native_create()),
            f.post(f.post_headers("req_post_right"), native_create())
        )
    })
    .await
    .unwrap();
    let mut ids = Vec::new();
    for result in [a, b] {
        let mut body = result.unwrap().into_body().into_data_stream();
        let first = body.next().await.unwrap().unwrap();
        let second = body.next().await.unwrap().unwrap();
        let event = |b: &Bytes| {
            serde_json::from_str::<Value>(
                std::str::from_utf8(b)
                    .unwrap()
                    .split_once("data: ")
                    .unwrap()
                    .1,
            )
            .unwrap()
        };
        let id = event(&first)["response"]["id"].clone();
        assert_eq!(event(&second)["delta"], id);
        ids.push(id);
    }
    assert_ne!(ids[0], ids[1]);
    assert_eq!(f.handshakes.lock().unwrap().len(), 2);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let logs = f.state.usage_snapshot().await.logs;
            if f.closed.load(Ordering::SeqCst) == 2
                && logs.len() == 2
                && logs.iter().all(|l| l.status_code == 499)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    f.assert_idle();
    assert_eq!(idle_count(&key), 0);
}

#[tokio::test]
async fn codex_ws_turn_large_slow() {
    let f = CodexR6Fixture::bridged("post-large", CodexR6Behavior::LargeTurn).await;
    f.post_key().await;
    let response = f
        .post(f.post_headers("req_post_large"), native_create())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(f.state.share_in_flight.has_in_flight(&f.share_id));
    let events = post_events(response).await;
    assert_eq!(events.len(), 3);
    assert_eq!(events[1]["delta"], "abc\n".repeat(65536));
    f.assert_idle();
}

#[tokio::test]
async fn codex_ws_turn_handshake_rejection() {
    let f = CodexR6Fixture::bridged("post-reject", CodexR6Behavior::RejectTurn(429)).await;
    let response = f
        .post(f.post_headers("req_post_reject"), native_create())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()["retry-after"], "7");
    assert_eq!(
        serde_json::from_slice::<Value>(
            &axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap()
        )
        .unwrap()["error"]["code"],
        "fixture_rejection"
    );
    assert_eq!(f.state.usage_snapshot().await.logs.len(), 1);
}

#[tokio::test]
async fn codex_ws_turn_exclusions_and_no_session() {
    let mut f = CodexR6Fixture::bridged("post-off", CodexR6Behavior::Complete).await;
    for (i, route) in [
        ProxyRoute::CodexResponses,
        ProxyRoute::CodexResponses,
        ProxyRoute::CodexResponses,
        ProxyRoute::CodexResponsesCompact,
        ProxyRoute::CodexResponses,
    ]
    .into_iter()
    .enumerate()
    {
        let mut h = f.post_headers(&format!("req_post_off_{i}"));
        let mut state = f.state.clone();
        match i {
            0 => f.save_switches(None, None).await,
            1 => {
                f.save_switches(None, Some(true)).await;
                h.remove("x-tokenswitch-responses-websocket");
            }
            2 => {
                h.remove("x-session-affinity");
            }
            4 => {
                (state, _) = codex_key_fixture(f.execution.plan.endpoint.clone()).await;
                h.insert("x-tokenswitch-share-id", "key-share".parse().unwrap());
            }
            _ => {}
        }
        let body = Bytes::from_static(br#"{"model":"gpt-5.4","input":"hello","stream":true}"#);
        let result = forward(state, route, None, h, body).await;
        let _ = collect_response_body(result.unwrap()).await;
        assert_eq!(f.observations.lock().unwrap().len(), i + 1);
    }
    let mut h = f.post_headers("req_post_no_session");
    h.remove("x-session-affinity");
    let mut body = native_create();
    body["previous_response_id"] = json!("missing");
    assert_eq!(
        f.post(h, body).await.unwrap_err().error_code(),
        "previous_response_not_found"
    );
    assert!(f.handshakes.lock().unwrap().is_empty());
    assert!(f
        .observations
        .lock()
        .unwrap()
        .iter()
        .all(|o| o.transport == "http"));
}

#[tokio::test]
async fn codex_ws_turn_parent_scope() {
    let f = CodexR6Fixture::bridged("post-scope", CodexR6Behavior::Complete).await;
    let other = "post-scope-other";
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
            let mut peer = grants["owner@example.com"].clone();
            peer.email = "peer@example.com".into();
            grants.insert(peer.email.clone(), peer);
        })
        .await
        .unwrap();
    f.post_key().await;
    let events = post_events(
        f.post(f.post_headers("req_scope_first"), native_create())
            .await
            .unwrap(),
    )
    .await;
    let delta = native_delta(events.last().unwrap());
    for (i, (k, v)) in [
        ("x-tokenswitch-user-email", "peer@example.com"),
        ("x-tokenswitch-share-id", other),
        ("x-session-affinity", "r6-native-session"),
    ]
    .into_iter()
    .enumerate()
    {
        if i == 2 {
            f.state
                .mutate_accounts_immediate(|accounts| {
                    accounts.accounts[0].access_token = Some("fixture-rotation".into())
                })
                .await
                .unwrap();
            f.restore_loopback_plan().await;
        }
        let mut h = f.post_headers(&format!("req_scope_{i}"));
        h.insert(k, v.parse().unwrap());
        let result = f.post(h, delta.clone()).await.unwrap_err();
        assert_eq!(result.status, StatusCode::CONFLICT);
        assert_eq!(result.error_code(), "previous_response_not_found");
    }
    assert_eq!(f.handshakes.lock().unwrap().len(), 1);
    assert_eq!(f.observations.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn codex_ws_turn_rate_limit_before_and_after_output() {
    for after_text in [false, true] {
        let f = CodexR6Fixture::bridged(
            if after_text {
                "post-late"
            } else {
                "post-early"
            },
            CodexR6Behavior::Window(CodexWindowReply {
                code: "usage_limit_reached",
                wire: CodexWindowWire::WebSocket,
                envelope: CodexWindowEnvelope::Failed,
                after_text,
                absolute: None,
                relative: Some(30),
                header_seconds: None,
            }),
        )
        .await;
        let result = f
            .post(f.post_headers("req_post_error"), native_create())
            .await;
        if after_text {
            let events = post_events(result.unwrap()).await;
            assert_eq!(events.len(), 3);
            assert_eq!(events[2]["type"], "response.failed");
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.status, StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(error.retry_after_seconds(), Some(30));
        }
        assert_eq!(f.observations.lock().unwrap().len(), 1);
        assert_eq!(f.state.usage_snapshot().await.logs.len(), 1);
    }
}

pub(crate) async fn market_turn_fixture() -> (ServerState, String, impl Fn()) {
    let mut f = CodexR6Fixture::bridged("post-market", CodexR6Behavior::Market).await;
    // Token Market admits only creatable profiles, not the legacy fixture one.
    Arc::make_mut(&mut f.execution.plan).profile_id =
        crate::domain::providers::registry::ProfileId::parse("codex.openai_oauth").unwrap();
    f.restore_loopback_plan().await;
    (f.state.clone(), f.share_id.clone(), move || {
        assert!(f.handshakes.lock().unwrap().is_empty());
        let seen = f.observations.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].transport, "http");
    })
}

#[tokio::test]
async fn codex_ws_turn_unauthorized_after_local_refresh() {
    let name = "post-auth";
    let f = CodexR6Fixture::bridged(name, CodexR6Behavior::RejectTurn(401)).await;
    let token = signed_openai_access_token("post-auth-workspace").await;
    let refresh = spawn_test_codex_refresh_endpoint(token).await;
    configure_codex_refresh_test_account(&f.state, name, refresh.url.clone()).await;
    f.restore_loopback_plan().await;
    let response = f
        .post(f.post_headers("req_post_auth"), native_create())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let data = axum::body::to_bytes(response.into_body(), 1024)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&data).unwrap(),
        json!({"error":{"code":"fixture_rejection"}})
    );
    assert_eq!(f.handshakes.lock().unwrap().len(), 2);
    assert!(f.observations.lock().unwrap().is_empty());
    assert_eq!(f.state.usage_snapshot().await.logs.len(), 1);
    refresh.server.abort();
}

fn script(handshake: u16, events: ScriptedEvents) -> CodexR6Behavior {
    CodexR6Behavior::Script { handshake, events }
}

fn script_created(id: &str) -> (u64, Value) {
    (
        0,
        json!({"type":"response.created","response":{"id":id,"status":"in_progress"}}),
    )
}

fn script_failed(id: &str, code: &str) -> Value {
    json!({"type":"response.failed","response":{"id":id,"status":"failed","error":{"code":code,"message":"fixture failure"}}})
}

fn script_error(code: &str) -> Value {
    json!({"type":"error","status":400,"error":{"type":"invalid_request_error","code":code,"message":"fixture failure","param":"input"}})
}

impl CodexR6Fixture {
    async fn tune(&mut self, first_ms: u64) {
        let plan = Arc::make_mut(&mut self.execution.plan);
        plan.transport_policy.stream_first_byte_timeout_ms = Some(first_ms);
        plan.driver_options
            .insert("codexResponsesKeepaliveIntervalMs".into(), json!(5000));
        self.restore_loopback_plan().await;
    }

    async fn assert_one_failure(&self, status: Option<u16>) {
        let logs = self.state.usage_snapshot().await.logs;
        assert_eq!(logs.len(), 1);
        assert_ne!(logs[0].status_code, 200);
        if let Some(status) = status {
            assert_eq!(logs[0].status_code, status);
        }
        self.assert_idle();
    }
}

#[tokio::test]
async fn codex_ws_turn_first_failure_keeps_code_in_stream() {
    let cases: [(&str, ScriptedEvents); 3] = [
        ("context_length_exceeded", |id| {
            vec![(0, script_failed(id, "context_length_exceeded"))]
        }),
        ("invalid_prompt", |id| {
            vec![(0, script_failed(id, "invalid_prompt"))]
        }),
        ("cyber_policy", |id| {
            vec![script_created(id), (0, script_failed(id, "cyber_policy"))]
        }),
    ];
    for (code, events) in cases {
        let f = CodexR6Fixture::bridged(&format!("post-code-{code}"), script(0, events)).await;
        let events = post_events(
            f.post(f.post_headers("req_post_code"), native_create())
                .await
                .unwrap(),
        )
        .await;
        let last = events.last().unwrap();
        assert_eq!(last["type"], "response.failed");
        assert_eq!(last["response"]["error"]["code"], code);
        assert_eq!(last["response"]["error"]["message"], "fixture failure");
        assert_eq!(f.observations.lock().unwrap().len(), 1);
        f.assert_one_failure(None).await;
    }
}

#[tokio::test]
async fn codex_ws_turn_wrapped_rejection_keeps_http_status() {
    let f = CodexR6Fixture::bridged(
        "post-wrapped",
        script(0, |_| vec![(0, script_error("invalid_prompt"))]),
    )
    .await;
    let response = f
        .post(f.post_headers("req_post_wrapped"), native_create())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let data = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&data).unwrap()["error"],
        script_error("invalid_prompt")["error"]
    );
    f.assert_one_failure(Some(400)).await;
}

#[tokio::test]
async fn codex_ws_turn_lifecycle_releases_headers() {
    fn events(id: &str) -> Vec<(u64, Value)> {
        vec![
            script_created(id),
            (
                0,
                json!({"type":"response.output_item.added","output_index":0,"item":{"id":"rs_1","type":"reasoning","summary":[]}}),
            ),
            (0, codex_r6_completed(id)),
        ]
    }
    let run = |handshake: u16| async move {
        // Gate each transport separately, including the HTTP fallback after a 503.
        let release = Arc::new(tokio::sync::Notify::new());
        let mut f = CodexR6Fixture::with_completion_gate(
            &format!("post-release-{handshake}"),
            script(handshake, events),
            Some(release.clone()),
        )
        .await;
        f.save_switches(None, Some(true)).await;
        f.tune(30_000).await;
        let response = tokio::time::timeout(
            Duration::from_secs(4),
            f.post(f.post_headers("req_post_release"), native_create()),
        )
        .await
        .expect("headers must not wait for content")
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let stream = response
            .into_body()
            .into_data_stream()
            .inspect_ok(move |chunk| {
                if chunk.as_ref() == b": keepalive\n\n" {
                    release.notify_one();
                }
            });
        let body = tokio::time::timeout(
            Duration::from_secs(15),
            axum::body::to_bytes(Body::from_stream(stream), 65536),
        )
        .await
        .expect("expected a keepalive followed by the completed turn")
        .unwrap();
        let text = std::str::from_utf8(&body).unwrap();
        let at = |s: &str| text.find(s).unwrap_or_else(|| panic!("{s}: {text}"));
        assert!(at("event: response.created\n") < at("event: response.output_item.added\n"));
        assert!(at("event: response.output_item.added\n") < at(": keepalive\n"));
        assert!(at(": keepalive\n") < at("event: response.completed\n"));
        assert_eq!(text.matches("event: response.created\n").count(), 1);
        let logs = f.state.usage_snapshot().await.logs;
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].status_code, 200);
        f.assert_idle();
    };
    tokio::join!(run(0), run(503));
}

#[tokio::test]
async fn codex_ws_turn_released_turn_still_times_out() {
    fn events(id: &str) -> Vec<(u64, Value)> {
        vec![script_created(id), (60_000, codex_r6_completed(id))]
    }
    let run = |handshake: u16| async move {
        let mut f = CodexR6Fixture::bridged(
            &format!("post-deadline-{handshake}"),
            script(handshake, events),
        )
        .await;
        f.tune(1500).await;
        let events = tokio::time::timeout(Duration::from_secs(20), async {
            post_events(
                f.post(f.post_headers("req_post_deadline"), native_create())
                    .await
                    .unwrap(),
            )
            .await
        })
        .await
        .unwrap();
        assert_eq!(events[0]["type"], "response.created");
        assert!(
            matches!(
                events.last().unwrap()["type"].as_str(),
                Some("error" | "response.failed")
            ),
            "{events:?}"
        );
        assert_eq!(f.observations.lock().unwrap().len(), 1);
        f.assert_one_failure(None).await;
    };
    tokio::join!(run(0), run(503));
}

#[tokio::test]
async fn codex_ws_turn_released_failure_is_never_replayed() {
    fn events(id: &str) -> Vec<(u64, Value)> {
        vec![
            script_created(id),
            (1000, script_failed(id, "server_is_overloaded")),
        ]
    }
    for handshake in [0, 503] {
        let f = CodexR6Fixture::bridged(
            &format!("post-late-capacity-{handshake}"),
            script(handshake, events),
        )
        .await;
        let events = post_events(
            f.post(f.post_headers("req_post_late"), native_create())
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[1]["type"], "response.failed");
        // Every path rewrites capacity codes to the retryable client code.
        assert_eq!(events[1]["response"]["error"]["code"], "server_error");
        assert_eq!(f.observations.lock().unwrap().len(), 1);
        f.assert_one_failure(None).await;
    }
}

#[tokio::test]
async fn codex_ws_turn_canceled_terminal_ends_stream() {
    for kind in ["response.canceled", "response.cancelled"] {
        let f = CodexR6Fixture::bridged(
            &format!("post-{kind}"),
            if kind == "response.canceled" {
                script(0, |id| {
                    vec![
                        script_created(id),
                        (
                            0,
                            json!({"type":"response.canceled","response":{"id":id,"status":"canceled"}}),
                        ),
                    ]
                })
            } else {
                script(0, |id| {
                    vec![
                        script_created(id),
                        (
                            0,
                            json!({"type":"response.cancelled","response":{"id":id,"status":"cancelled"}}),
                        ),
                    ]
                })
            },
        )
        .await;
        let events = tokio::time::timeout(Duration::from_secs(10), async {
            post_events(
                f.post(f.post_headers("req_post_canceled"), native_create())
                    .await
                    .unwrap(),
            )
            .await
        })
        .await
        .unwrap();
        assert_eq!(events.last().unwrap()["type"], kind);
        assert_eq!(f.state.usage_snapshot().await.logs.len(), 1);
        f.assert_idle();
    }
}

#[tokio::test]
async fn codex_ws_turn_fallback_failure_hides_handshake_response() {
    let f = CodexR6Fixture::bridged(
        "post-upgrade-required",
        script(426, |id| {
            vec![
                script_created(id),
                (0, script_failed(id, "usage_limit_reached")),
            ]
        }),
    )
    .await;
    let error = f
        .post(f.post_headers("req_post_426"), native_create())
        .await
        .unwrap_err();
    assert_eq!(error.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(f.observations.lock().unwrap()[0].transport, "http");
    f.assert_one_failure(Some(429)).await;
}

#[tokio::test]
async fn codex_ws_turn_follows_provider_switches_without_restart() {
    let mut f = CodexR6Fixture::with_behavior("post-switch", CodexR6Behavior::Complete).await;
    let approval = |f: &CodexR6Fixture| {
        crate::domain::sharing::capability_intent::binding_fingerprint(&f.execution.plan)
    };
    f.save_switches(None, None).await;
    let unset = approval(&f);
    let transports = |f: &CodexR6Fixture| -> Vec<&'static str> {
        let seen = f.observations.lock().unwrap();
        seen.iter().map(|o| o.transport).collect()
    };
    let mut child = native_create();
    child["previous_response_id"] = json!("resp_unknown");

    let mut expected = Vec::new();
    for (i, (upstream, transport)) in [
        (None, "http"),
        (Some(true), "ws"),
        (Some(false), "http"),
        (Some(true), "ws"),
    ]
    .into_iter()
    .enumerate()
    {
        f.save_switches(None, upstream).await;
        assert_eq!(approval(&f) == unset, transport == "http");
        let key = f.post_key().await;
        let first = f
            .post(f.post_headers(&format!("req_switch_{i}")), native_create())
            .await
            .unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        let _ = collect_response_body(first).await;
        expected.push(transport);
        assert_eq!(transports(&f), expected);
        // Neither path may forward a parent it cannot prove.
        let error = f
            .post(f.post_headers(&format!("req_parent_{i}")), child.clone())
            .await
            .unwrap_err();
        assert_eq!(error.error_code(), "previous_response_not_found");
        assert_eq!(transports(&f), expected);
        assert_eq!(idle_count(&key), usize::from(transport == "ws"));
        f.assert_idle();
    }

    // The accepting switch still wins over a saved upstream switch.
    f.save_switches(Some(false), Some(true)).await;
    let error = f
        .post(f.post_headers("req_switch_refused"), native_create())
        .await
        .unwrap_err();
    assert_eq!(error.status, StatusCode::UPGRADE_REQUIRED);
    assert_eq!(transports(&f), expected);
    f.assert_idle();
}

#[tokio::test]
async fn codex_ws_turn_controls_are_never_json_events() {
    let f = CodexR6Fixture::bridged("post-controls", CodexR6Behavior::Controls).await;
    f.post_key().await;
    let events = post_events(
        f.post(f.post_headers("req_ctrl"), native_create())
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["type"], "response.created");
    assert_eq!(events[1]["type"], "response.completed");
    f.assert_idle();
}

#[tokio::test]
async fn codex_ws_turn_hides_account_events_from_callers() {
    fn private() -> Vec<(u64, Value)> {
        vec![
            (
                0,
                json!({"type":"codex.rate_limits","plan_type":"pro","rate_limits":{"primary":{"used_percent":41,"window_minutes":10080,"reset_after_seconds":3600}},"credits":{"has_credits":true,"unlimited":false,"balance":"12.5"}}),
            ),
            (
                0,
                json!({"type":"responsesapi.websocket_timing","latency_ms":1}),
            ),
            (
                0,
                json!({"type":"response.metadata","metadata":{"openai_chatgpt_moderation_metadata":{}}}),
            ),
            (
                0,
                json!({"type":"codex.response.metadata","headers":{"X-Codex-Primary-Used-Percent":"41","x-codex-credits-balance":"12.5","openai-model":"fixture"}}),
            ),
            (0, json!({"type":"response.future.delta","delta":"private"})),
        ]
    }
    fn success(id: &str) -> Vec<(u64, Value)> {
        let mut events = private();
        events.push(script_created(id));
        events.extend(private());
        events.push((
            0,
            json!({"type":"response.output_text.delta","item_id":"m","output_index":0,"content_index":0,"delta":"hi"}),
        ));
        events.extend(private());
        events.push((0, codex_r6_completed(id)));
        events
    }
    fn rejected(_: &str) -> Vec<(u64, Value)> {
        let mut events = private();
        events.push((0, script_error("invalid_prompt")));
        events
    }
    for (agent, native) in [
        ("OpenAI/Python 2.0.0", false),
        ("my-codex-wrapper/1.0", false),
        (
            "codex_cli_rs/0.144.1 (Ubuntu 22.04.0; x86_64) xterm-256color",
            true,
        ),
    ] {
        let name = format!("post-private-{}", agent.split('/').next().unwrap());
        let f = CodexR6Fixture::bridged(&name, script(0, success)).await;
        let mut headers = f.post_headers("req_post_private");
        headers.insert("user-agent", agent.parse().unwrap());
        let events = post_events(f.post(headers, native_create()).await.unwrap()).await;
        let public: Vec<_> = events
            .iter()
            .filter(|e| e["type"] != "codex.response.metadata")
            .map(|e| e["type"].as_str().unwrap())
            .collect();
        assert_eq!(
            public,
            [
                "response.created",
                "response.output_text.delta",
                "response.completed"
            ],
            "{agent}"
        );
        let metadata: Vec<_> = events
            .iter()
            .filter(|e| e["type"] == "codex.response.metadata")
            .collect();
        assert_eq!(!metadata.is_empty(), native, "{agent}");
        for event in metadata {
            assert_eq!(event["headers"], json!({"openai-model":"fixture"}));
        }
        let logs = f.state.usage_snapshot().await.logs;
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].status_code, 200);
        f.assert_idle();
    }

    // Hidden events are not output: a rejection after them keeps its status.
    let f = CodexR6Fixture::bridged("post-private-reject", script(0, rejected)).await;
    let response = f
        .post(f.post_headers("req_post_private"), native_create())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    f.assert_one_failure(Some(400)).await;
}

fn session_identity(scope: &str, turn: u64) -> codex_session::Identity {
    codex_session::Identity {
        scope: scope.into(),
        turn,
        request: format!("req_{scope}_{turn}"),
    }
}

async fn signed_post(
    f: &CodexR6Fixture,
    id: codex_session::Identity,
    body: Value,
) -> Result<Response, ProxyError> {
    let h = f.post_headers(&id.request);
    codex_session::SIGNED.scope(id, f.post(h, body)).await
}

#[tokio::test]
async fn codex_ws_turn_signed_socket_ownership_and_replay() {
    let f = CodexR6Fixture::bridged("owned-turn", CodexR6Behavior::Complete).await;
    let a = session_identity("first_owner", 1);
    let b = session_identity("second_owner", 1);
    let mut keys = Vec::new();
    for id in [a.clone(), b.clone()] {
        keys.push(codex_session::SIGNED.scope(id.clone(), f.post_key()).await);
        let response = signed_post(&f, id, native_create()).await.unwrap();
        assert_eq!(
            response
                .extensions()
                .get::<codex_ws_turn::Transfer>()
                .unwrap()
                .0,
            "ws_new"
        );
        post_events(response).await;
    }
    assert_ne!(keys[0], keys[1]);
    let child = native_delta(&json!({"response":{"id":"resp_r6_1_1"}}));
    assert_eq!(
        signed_post(&f, b, child.clone()).await.unwrap_err().status,
        409
    );
    assert_eq!(
        signed_post(&f, session_identity("second_owner", 2), child.clone())
            .await
            .unwrap_err()
            .error_code(),
        "previous_response_not_found"
    );
    let response = signed_post(&f, session_identity("first_owner", 2), child)
        .await
        .unwrap();
    assert_eq!(
        response
            .extensions()
            .get::<codex_ws_turn::Transfer>()
            .unwrap()
            .0,
        "ws_delta"
    );
    post_events(response).await;
    assert_eq!(f.handshakes.lock().unwrap().len(), 2);
    assert_eq!(
        f.observations
            .lock()
            .unwrap()
            .iter()
            .map(|obs| obs.connection)
            .collect::<Vec<_>>(),
        vec![1, 2, 1]
    );
    f.assert_idle();
}

#[tokio::test]
async fn codex_ws_turn_signed_interrupt_both_orders() {
    for terminal_first in [false, true] {
        let name = format!("interrupt_{terminal_first}");
        let f = CodexR6Fixture::bridged(&name, CodexR6Behavior::Interrupt(terminal_first)).await;
        let id = session_identity(&name, 1);
        let key = codex_session::SIGNED.scope(id.clone(), f.post_key()).await;
        let response = signed_post(&f, id.clone(), native_create()).await.unwrap();
        let mut stream = response.into_body().into_data_stream();
        let created = stream.next().await.unwrap().unwrap();
        assert!(std::str::from_utf8(&created)
            .unwrap()
            .starts_with("event: response.created"));
        let target = br#"{"response_id":"resp_r6_1_1"}"#;
        for mut wrong in [
            session_identity(&name, 2),
            session_identity("another", 1),
            id.clone(),
        ] {
            wrong.request = "wrong".into();
            assert_eq!(
                codex_session::interrupt(wrong, target).await.unwrap_err(),
                409
            );
        }
        assert_eq!(
            codex_session::interrupt(id.clone(), br#"{"response_id":"old"}"#)
                .await
                .unwrap_err(),
            409
        );
        assert_eq!(
            signed_post(&f, session_identity(&name, 2), native_create())
                .await
                .unwrap_err()
                .status,
            409
        );
        let (ack, done) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(codex_session::interrupt(id.clone(), target), stream.next())
        })
        .await
        .unwrap();
        assert_eq!(ack.unwrap()["type"], "response.interrupt.accepted");
        assert!(std::str::from_utf8(&done.unwrap().unwrap())
            .unwrap()
            .starts_with("event: response.completed"));
        assert!(stream.next().await.is_none());
        assert_eq!(codex_session::interrupt(id, target).await.unwrap_err(), 409);
        assert_eq!(f.state.usage_snapshot().await.logs.len(), 1);
        assert_eq!(f.observations.lock().unwrap().len(), 1);
        assert_eq!(idle_count(&key), 1);
        f.assert_idle();
    }
}

pub(crate) async fn loopback_turn_fixture() -> (ServerState, impl FnOnce()) {
    let f = CodexR6Fixture::bridged("paired-bridge", CodexR6Behavior::Loopback).await;
    (f.state.clone(), move || {
        f.assert_idle();
        assert_eq!(f.handshakes.lock().unwrap().len(), 4);
        let observations = f.observations.lock().unwrap();
        assert_eq!(observations.len(), 80);
        for (i, obs) in observations.iter().enumerate() {
            let conn = i / 20 + 1;
            assert_eq!(obs.connection, conn);
            assert_eq!(obs.transport, "ws");
            let input = obs.body["input"].as_array().unwrap();
            assert_eq!(input.len(), 1);
            if i % 20 == 0 {
                assert!(obs.body["previous_response_id"].is_null());
            } else {
                assert_eq!(
                    obs.body["previous_response_id"],
                    format!("resp_r6_{conn}_{i}")
                );
            }
            if i % 2 == 1 {
                assert_eq!(input[0]["call_id"], format!("call_{i}"));
                assert_eq!(input[0]["type"], "function_call_output");
            } else {
                assert_eq!(input[0]["content"], format!("question {i}"));
            }
        }
    })
}

pub(crate) async fn interrupt_turn_fixture() -> (ServerState, String, impl FnOnce()) {
    let f = CodexR6Fixture::bridged("signed-control", CodexR6Behavior::Interrupt(true)).await;
    (f.state.clone(), f.share_id.clone(), move || {
        f.assert_idle();
        assert_eq!(f.handshakes.lock().unwrap().len(), 1);
        assert_eq!(f.observations.lock().unwrap().len(), 1);
    })
}

#[tokio::test]
async fn codex_ws_turn_idle_probe_and_stale_socket() {
    let f = CodexR6Fixture::bridged("post-probe", CodexR6Behavior::Complete).await;
    let key = f.post_key().await;
    let mut last = native_create();
    for n in 0..2 {
        let events = post_events(
            f.post(f.post_headers(&format!("req_probe_{n}")), last)
                .await
                .unwrap(),
        )
        .await;
        last = native_delta(events.last().unwrap());
        let mut pool = responses_websocket_pool().lock().unwrap();
        let cached = pool.entries.get_mut(&key).unwrap().back_mut().unwrap();
        cached.last_used_at = Instant::now() - Duration::from_secs(31);
    }
    assert_eq!(f.handshakes.lock().unwrap().len(), 1);
    assert_eq!(f.observations.lock().unwrap().len(), 2);
    let mut pooled = acquire_cached_responses_websocket(&Some(key)).0.unwrap();
    pooled.socket.writer.abort();
    tokio::task::yield_now().await;
    assert!(!codex_native::ready(&mut pooled).await);
}

#[tokio::test]
async fn codex_ws_turn_negotiated_handshake_cooldown_is_per_connection() {
    let f = CodexR6Fixture::bridged("post-cooldown", CodexR6Behavior::Fallback).await;
    for (owner, n, expected) in [
        ("cooldown_a", 1, "http_fallback"),
        ("cooldown_a", 2, "http_cooldown"),
        ("cooldown_b", 1, "http_fallback"),
    ] {
        let response = signed_post(&f, session_identity(owner, n), native_create())
            .await
            .unwrap();
        assert_eq!(
            response
                .extensions()
                .get::<codex_ws_turn::Transfer>()
                .unwrap()
                .0,
            expected
        );
        assert_eq!(
            post_events(response).await.last().unwrap()["type"],
            "response.completed"
        );
    }
    assert_eq!(f.handshakes.lock().unwrap().len(), 2);
    assert_eq!(f.observations.lock().unwrap().len(), 3);
    f.assert_idle();
}
