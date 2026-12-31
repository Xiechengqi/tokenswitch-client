/// Delay in milliseconds before each event, built from the response ID.
type ScriptedEvents = fn(&str) -> Vec<(u64, Value)>;

fn codex_r6_script_stream(
    events: Vec<(u64, Value)>,
    release_completion: Option<Arc<tokio::sync::Notify>>,
) -> impl futures_util::Stream<Item = Value> {
    async_stream::stream! {
        for (delay, event) in events {
            if event["type"] == "response.completed" {
                if let Some(release) = &release_completion {
                    release.notified().await;
                }
            }
            tokio::time::sleep(Duration::from_millis(delay)).await;
            yield event;
        }
    }
}

#[derive(Clone, Copy)]
enum CodexR6Behavior {
    Complete,
    Sealed(SealedWire),
    ToolComplete,
    ReportModel(&'static str),
    ClientPrewarm,
    CloseAfterComplete,
    LargeTurn,
    HoldTurn,
    Controls,
    Loopback,
    Interrupt(bool),
    RejectTurn(u16),
    FailSecond,
    CancelSecond,
    HostedSearch {
        fallback: bool,
    },
    Window(CodexWindowReply),
    Billing {
        code: &'static str,
        failed: bool,
    },
    InvalidImage {
        placement: usize,
        sse: bool,
        fallback: bool,
    },
    UnauthorizedOnce,
    Fallback,
    /// Token Market admission needs the committed SQLite authority.
    Market,
    /// Timed events. A nonzero handshake status moves the turn to HTTP.
    Script {
        handshake: u16,
        events: ScriptedEvents,
    },
}

#[derive(Clone, Copy, Debug)]
enum CodexWindowWire {
    Raw429,
    Stream,
    Aggregate,
    WebSocket,
    Fallback,
}

#[derive(Clone, Copy, Debug)]
enum CodexWindowEnvelope {
    Error,
    Failed,
    BodyError,
    InlineError,
}

#[derive(Clone, Copy)]
struct CodexWindowReply {
    code: &'static str,
    wire: CodexWindowWire,
    envelope: CodexWindowEnvelope,
    after_text: bool,
    absolute: Option<i64>,
    relative: Option<i64>,
    header_seconds: Option<u64>,
}

impl CodexWindowReply {
    fn event(self) -> Value {
        let mut error = json!({"code":self.code,"message":"window exhausted"});
        if self.code == codex::SHARING_LIMIT {
            error["type"] = json!("invalid_request_error");
        }
        if let Some(at) = self.absolute {
            error["resets_at"] = json!(at);
        }
        if let Some(seconds) = self.relative {
            error["resets_in_seconds"] = json!(seconds);
        }
        if let Some(seconds) = self.header_seconds {
            error["retry_after"] = json!(seconds);
            error["retry_after_ms"] = json!(seconds * 1000);
            error["headers"] = json!({"Retry-After": seconds.to_string()});
        }
        match self.envelope {
            CodexWindowEnvelope::Error => json!({"type":"error","error":error}),
            CodexWindowEnvelope::Failed => {
                json!({"type":"response.failed","response":{"id":"resp_window","status":"failed","error":error}})
            }
            CodexWindowEnvelope::BodyError => json!({
                "type":"error","status":if self.code==codex::SHARING_LIMIT {400} else {429},"headers":{"Retry-After":"2"},"retry_after_ms":2000,
                "body":{"error":error,"headers":{"retry-after-ms":"2000"},"retry_after":2}
            }),
            CodexWindowEnvelope::InlineError => {
                error["type"] = json!("error");
                error
            }
        }
    }

    fn events(self) -> Vec<Value> {
        let mut events = vec![json!({"type":"response.created","response":{"id":"resp_window"}})];
        if self.after_text {
            events.push(json!({"type":"response.output_text.delta","delta":"written"}));
        }
        events.push(self.event());
        events
    }

    fn http_reply(self) -> Response {
        let mut response = if matches!(self.wire, CodexWindowWire::Raw429) {
            (StatusCode::TOO_MANY_REQUESTS, axum::Json(self.event())).into_response()
        } else {
            let mut events = self.events();
            let terminal = format!("data: {}\n\n", events.pop().unwrap());
            let (left, right) = terminal.split_at(terminal.len() / 2);
            let mut chunks = events
                .into_iter()
                .map(|event| format!("data: {event}\n\n"))
                .collect::<Vec<_>>();
            chunks.extend([left.to_owned(), right.to_owned()]);
            let stream = futures_util::stream::iter(chunks).then(|chunk| async move {
                tokio::time::sleep(Duration::from_millis(5)).await;
                Ok::<_, std::convert::Infallible>(chunk)
            });
            (
                [(CONTENT_TYPE, "text/event-stream")],
                Body::from_stream(stream),
            )
                .into_response()
        };
        if let Some(seconds) = self.header_seconds {
            response.headers_mut().insert("retry-after", seconds.into());
        }
        response
    }
}

fn codex_r6_invalid_image(placement: usize) -> Value {
    let error = json!({"code":"invalid_value", "type":"invalid_request_error", "param":"input", "message":"The image data you provided does not represent a valid image. Please check your input and try again. Our servers are currently overloaded."});
    match placement {
        0 => json!({"type":"error", "error":error}),
        1 => json!({"type":"response.failed", "response":{"status":"failed", "error":error}}),
        2 => {
            json!({"type":"response.failed", "response":{"status":"failed", "status_details":{"error":error}}})
        }
        _ => error,
    }
}

fn codex_r6_completed(id: &str) -> Value {
    json!({"type":"response.completed","response":{"id":id,"object":"response","model":"gpt-5.4","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"hello"}]}],"usage":{"input_tokens":1,"output_tokens":2,"total_tokens":3}}})
}

// Synthetic upstreams; exercise the public forwarding function after the
// trusted Router ingress boundary, never a fabricated caller-selected binding.
#[derive(Clone)]
struct CodexR6Observation {
    connection: usize,
    transport: &'static str,
    headers: HeaderMap,
    body: Value,
}

struct CodexR6Fixture {
    state: ServerState,
    execution: ProviderExecution,
    behavior: CodexR6Behavior,
    share_id: String,
    address: std::net::SocketAddr,
    observations: Arc<StdMutex<Vec<CodexR6Observation>>>,
    cache_keys: StdMutex<Vec<String>>,
    handshakes: Arc<StdMutex<Vec<HeaderMap>>>,
    closed: Arc<AtomicUsize>,
    server: tokio::task::JoinHandle<()>,
    upstream: tokio::task::JoinHandle<()>,
}

impl Drop for CodexR6Fixture {
    fn drop(&mut self) {
        let mut pool = responses_websocket_pool()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for key in self.cache_keys.lock().unwrap().iter() {
            drop(pool.acquire(key));
        }
        self.server.abort();
        self.upstream.abort();
    }
}

impl CodexR6Fixture {
    async fn new(name: &str) -> Self {
        Self::with_behavior(name, CodexR6Behavior::Complete).await
    }

    async fn with_behavior(name: &str, behavior: CodexR6Behavior) -> Self {
        Self::with_completion_gate(name, behavior, None).await
    }

    async fn with_completion_gate(
        name: &str,
        behavior: CodexR6Behavior,
        release_completion: Option<Arc<tokio::sync::Notify>>,
    ) -> Self {
        let observations = Arc::new(StdMutex::new(Vec::new()));
        let observed = observations.clone();
        let http_observed = observations.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_address = listener.local_addr().unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let handshakes = Arc::new(StdMutex::new(Vec::new()));
        let captured_handshakes = handshakes.clone();
        let closed = Arc::new(AtomicUsize::new(0));
        let ws_closed = closed.clone();
        let http_calls = Arc::new(AtomicUsize::new(0));
        let ws_release = release_completion.clone();
        let ws_route = axum::routing::get(move |ws: WebSocketUpgrade, headers: HeaderMap| {
            let release = ws_release.clone();
            let observed = observed.clone();
            let closed = ws_closed.clone();
            captured_handshakes.lock().unwrap().push(headers.clone());
            let connection = connections.fetch_add(1, Ordering::SeqCst) + 1;
            async move {
                if let CodexR6Behavior::RejectTurn(status) = behavior {
                    return (
                        StatusCode::from_u16(status).unwrap(),
                        [("retry-after", "7")],
                        axum::Json(json!({"error":{"code":"fixture_rejection"}})),
                    )
                        .into_response();
                }
                if let CodexR6Behavior::Script {
                    handshake: status @ 1..,
                    ..
                } = behavior
                {
                    return (
                        StatusCode::from_u16(status).unwrap(),
                        axum::Json(json!({"error":{"code":"fixture_handshake"}})),
                    )
                        .into_response();
                }
                if matches!(behavior, CodexR6Behavior::UnauthorizedOnce) && connection == 1 {
                    return (StatusCode::UNAUTHORIZED, "expired token").into_response();
                }
                if matches!(
                    behavior,
                    CodexR6Behavior::Fallback
                        | CodexR6Behavior::Sealed(SealedWire::Fallback)
                        | CodexR6Behavior::HostedSearch { fallback: true }
                        | CodexR6Behavior::Window(CodexWindowReply {
                            wire: CodexWindowWire::Fallback,
                            ..
                        })
                        | CodexR6Behavior::InvalidImage { fallback: true, .. }
                ) {
                    return (StatusCode::SERVICE_UNAVAILABLE, "handshake unavailable")
                        .into_response();
                }
                ws.on_upgrade(move |mut socket| async move {
                    while let Some(Ok(message)) = socket.next().await {
                        let payload = match message {
                            AxumWsMessage::Text(text) => text.into_bytes(),
                            AxumWsMessage::Binary(bytes) => bytes,
                            AxumWsMessage::Close(_) => break,
                            _ => continue,
                        };
                        let body: Value = serde_json::from_slice(&payload).unwrap();
                        let denied = sealed_fixture_rejects(behavior,&body);
                        let index = {
                            let mut observations = observed.lock().unwrap();
                            observations.push(CodexR6Observation {
                                connection, transport: "ws", headers: headers.clone(), body,
                            });
                            observations.len()
                        };
                        let id = format!("resp_r6_{connection}_{index}");
                        if denied {
                            let event=json!({"type":"error","status":400,"error":sealed_fixture_error()});
                            if socket.send(AxumWsMessage::Text(event.to_string())).await.is_err(){return;}
                            continue;
                        }
                        if let CodexR6Behavior::Script { events, .. } = behavior {
                            let events = codex_r6_script_stream(events(&id), release.clone());
                            tokio::pin!(events);
                            while let Some(event) = events.next().await {
                                if socket.send(AxumWsMessage::Text(event.to_string())).await.is_err() { return; }
                            }
                            continue;
                        }
                        if matches!(behavior,CodexR6Behavior::Controls | CodexR6Behavior::Loopback) {
                            for frame in [AxumWsMessage::Ping(vec![]),AxumWsMessage::Pong(vec![0xff]),AxumWsMessage::Ping(br#"{"type":"response.failed"}"#.to_vec())] {
                                if socket.send(frame).await.is_err(){return;}
                            }
                        }
                        if let CodexR6Behavior::Interrupt(terminal_first) = behavior {
                            socket.send(AxumWsMessage::Text(json!({"type":"response.created","response":{"id":id}}).to_string())).await.unwrap();
                            let frame = socket.next().await.unwrap().unwrap();
                            let control:Value = serde_json::from_slice(&frame.into_data()).unwrap();
                            assert_eq!(control["type"],"response.interrupt");
                            assert_eq!(control["response_id"],id);
                            let mut pair = [json!({"type":"response.interrupt.accepted","response_id":id}), codex_r6_completed(&id)];
                            if terminal_first { pair.reverse(); }
                            for item in pair {socket.send(AxumWsMessage::Text(item.to_string())).await.unwrap();}
                            continue;
                        }
                        let events = match behavior {
                            CodexR6Behavior::Loopback=>{
                                let mut done=codex_r6_completed(&id);
                                let mut rows=vec![json!({"type":"response.created","response":{"id":id,"status":"in_progress"}})];
                                if index%2==1 {
                                    let item=json!({"type":"function_call","id":format!("fc_{index}"),"call_id":format!("call_{index}"),"name":"lookup","arguments":"{}","status":"completed"});
                                    rows.push(json!({"type":"response.output_item.done","output_index":0,"item":item}));
                                    done["response"]["output"]=json!([item]);
                                }
                                rows.push(done);
                                rows
                            }
                            CodexR6Behavior::HoldTurn => vec![
                                json!({"type":"response.created","response":{"id":id}}),
                                json!({"type":"response.output_text.delta","delta":id}),
                            ],
                            CodexR6Behavior::LargeTurn => vec![
                                json!({"type":"response.created","response":{"id":id}}),
                                json!({"type":"response.output_text.delta","delta":"abc\n".repeat(65536)}),
                                codex_r6_completed(&id),
                            ],
                            CodexR6Behavior::CancelSecond if index == 2 => vec![
                                json!({"type":"response.cancelled","response":{"id":id,"status":"cancelled"}}),
                            ],
                            CodexR6Behavior::FailSecond if index == 2 => vec![
                                json!({"type":"response.failed","response":{"id":id,"status":"failed","error":{"code":"invalid_request_error","message":"fixture failure"}}}),
                            ],
                            CodexR6Behavior::Window(reply) => reply.events(),
                            CodexR6Behavior::InvalidImage { placement, .. } => vec![codex_r6_invalid_image(placement)],
                            CodexR6Behavior::Billing { code, failed } => vec![
                                json!({"type":"response.created","response":{"id":"resp_billing"}}),
                                codex_billing_fixture_event(code, failed),
                            ],
                            _ => vec![json!({"type":"response.created","response":{"id":id,"status":"in_progress"}}), codex_r6_completed_for_behavior(&id, behavior, index)],
                        };
                        for event in events {
                            if socket.send(AxumWsMessage::Text(event.to_string())).await.is_err() { return; }
                        }
                        if matches!(behavior, CodexR6Behavior::CloseAfterComplete | CodexR6Behavior::Window(_) | CodexR6Behavior::InvalidImage { .. } | CodexR6Behavior::Billing { .. }) {
                            let _ = socket.send(AxumWsMessage::Close(None)).await;
                            return;
                        }
                    }
                closed.fetch_add(1,Ordering::SeqCst);
                }).into_response()
            }
        });
        let route = ws_route.post(move |headers: HeaderMap, body: Bytes| {
            let release = release_completion.clone();
            let observed = http_observed.clone();
            let call = http_calls.fetch_add(1, Ordering::SeqCst) + 1;
            async move {
                let body: Value = serde_json::from_slice(&body).unwrap();
                let denied = sealed_fixture_rejects(behavior, &body);
                observed.lock().unwrap().push(CodexR6Observation {
                    connection: 0,
                    transport: "http",
                    headers,
                    body,
                });
                if denied {
                    return sealed_fixture_http(behavior);
                }
                if matches!(behavior, CodexR6Behavior::UnauthorizedOnce) && call == 1 {
                    return (
                        StatusCode::UNAUTHORIZED,
                        axum::Json(
                            json!({"error":{"code":"token_expired","message":"expired token"}}),
                        ),
                    )
                        .into_response();
                }
                match behavior {
                    CodexR6Behavior::Window(reply) => reply.http_reply(),
                    CodexR6Behavior::Script { events, .. } => (
                        [(CONTENT_TYPE, "text/event-stream")],
                        Body::from_stream(
                            codex_r6_script_stream(events("resp_r6_http"), release).map(|event| {
                                Ok::<_, std::convert::Infallible>(format!("data: {event}\n\n"))
                            }),
                        ),
                    )
                        .into_response(),
                    CodexR6Behavior::InvalidImage {
                        placement,
                        sse: true,
                        ..
                    } => (
                        [(CONTENT_TYPE, "text/event-stream")],
                        format!(
                            "event: {}\ndata: {}\n\n",
                            if placement == 0 {
                                "error"
                            } else {
                                "response.failed"
                            },
                            codex_r6_invalid_image(placement)
                        ),
                    )
                        .into_response(),
                    CodexR6Behavior::InvalidImage { placement, .. } => (
                        StatusCode::BAD_REQUEST,
                        axum::Json(codex_r6_invalid_image(placement)),
                    )
                        .into_response(),
                    _ => (
                        [(CONTENT_TYPE, "text/event-stream")],
                        format!(
                            "event: response.completed\ndata: {}\n\ndata: [DONE]\n\n",
                            codex_r6_completed_for_behavior("resp_r6_http", behavior, call)
                        ),
                    )
                        .into_response(),
                }
            }
        });
        let app = axum::Router::new().fallback_service(route);
        let upstream = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let state = forwarder_test_state(name);
        let hosted = matches!(
            behavior,
            CodexR6Behavior::HostedSearch { .. } | CodexR6Behavior::Sealed(SealedWire::Metered)
        );
        let committed = hosted || matches!(behavior, CodexR6Behavior::Market);
        if committed {
            crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
        }
        let endpoint = format!("http://{upstream_address}");
        let (state, execution) =
            codex_bridge_test_context_with_state(state, name, endpoint.clone()).await;
        if committed {
            let dir = state.config_dir.clone();
            state
                .try_mutate_providers_immediate(move |providers| providers.promote_to_s2(&dir))
                .await
                .unwrap()
                .unwrap();
            state
                .override_provider_runtime_endpoint_for_test(
                    AppKind::Codex,
                    &execution.stored.provider.id,
                    endpoint,
                )
                .await
                .unwrap();
        }
        let mut providers = state.providers.read().await.clone();
        let mut plan = providers
            .runtime_plan(AppKind::Codex, &execution.stored.provider.id)
            .unwrap()
            .as_ref()
            .clone();
        plan.driver_options.insert(
            "testCodexWebsocketUrl".into(),
            json!(format!("ws://{upstream_address}/responses")),
        );
        Arc::make_mut(&mut providers.runtime_index).insert_plan_for_test(plan);
        let execution =
            ProviderExecution::from_store(&providers, execution.stored.clone()).unwrap();
        state.replace_provider_store_for_test(providers).await;
        let share_id = if matches!(behavior, CodexR6Behavior::Loopback) {
            "queue-0".into()
        } else {
            format!("{name}-share")
        };
        if !hosted {
            install_bound_test_share(
                &state,
                &share_id,
                AppKind::Codex,
                ProviderType::CodexOAuth,
                &execution.stored.provider.id,
            )
            .await;
        }
        let bound_state = state.clone();
        let bound_share = share_id.clone();
        let bound_provider = execution.stored.provider.id.clone();
        let expected_ws_url = format!("ws://{upstream_address}/responses");
        let app = axum::Router::new().route(
            "/responses",
            axum::routing::get(move |ws: WebSocketUpgrade, mut headers: HeaderMap| {
                let state = bound_state.clone();
                let share = bound_share.clone();
                let provider = bound_provider.clone();
                let expected_ws_url = expected_ws_url.clone();
                async move {
                    // Account writes rebuild the index. Never let a fixture
                    // silently fall through to a production endpoint.
                    {
                        let providers = state.providers.read().await;
                        let plan = providers.runtime_plan(AppKind::Codex, &provider).unwrap();
                        assert_eq!(
                            plan.driver_options
                                .get("testCodexWebsocketUrl")
                                .and_then(Value::as_str),
                            Some(expected_ws_url.as_str())
                        );
                    }

                    // Fixed server-side fixture identity represents verified
                    // ingress. Client headers never choose this Share/user.
                    headers.insert(
                        "x-tokenswitch-share-id",
                        HeaderValue::from_str(&share).unwrap(),
                    );
                    headers.insert(
                        "x-tokenswitch-user-email",
                        HeaderValue::from_static("owner@example.com"),
                    );
                    match forward_codex_responses_ws(state, headers, ws).await {
                        Ok(response) => response,
                        Err(error) => {
                            (error.status, error.client_message().to_string()).into_response()
                        }
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            state,
            execution,
            behavior,
            share_id,
            address,
            observations,
            cache_keys: StdMutex::new(Vec::new()),
            handshakes,
            closed,
            server,
            upstream,
        }
    }

    async fn turn(&self, beta: Option<&str>, previous: Option<&str>, trace: &str) -> Vec<Value> {
        self.turn_with_exclude(beta, None, None, previous, trace)
            .await
    }

    async fn turn_with_exclude(
        &self,
        beta: Option<&str>,
        exclude: Option<&str>,
        stream_fields: Option<&str>,
        previous: Option<&str>,
        trace: &str,
    ) -> Vec<Value> {
        let mut body = json!({"type":"response.create","model":"gpt-5.4","input":"hello"});
        if let Some(previous) = previous {
            body["previous_response_id"] = json!(previous);
        }
        if matches!(self.behavior, CodexR6Behavior::ToolComplete) {
            body["tools"] = json!([{"type":"function","name":"lookup","parameters":{"type":"object","properties":{"id":{"type":"string"}}}}]);
        }

        self.send_turn(beta, exclude, stream_fields, trace, body)
            .await
    }

    async fn restore_loopback_plan(&self) {
        // Restore only this synthetic Provider's authored loopback plan after
        // a credential write rebuilt runtime plans. Production code receives
        // its binding through the normal Router Share selector below.
        let mut providers = self.state.providers.read().await.clone();
        Arc::make_mut(&mut providers.runtime_index)
            .insert_plan_for_test(self.execution.plan.as_ref().clone());
        self.state.replace_provider_store_for_test(providers).await;
    }

    async fn send_turn(
        &self,
        beta: Option<&str>,
        exclude: Option<&str>,
        stream_fields: Option<&str>,
        trace: &str,
        body: Value,
    ) -> Vec<Value> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        self.restore_loopback_plan().await;
        let mut request = format!("ws://{}/responses", self.address)
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        headers.insert(
            "x-session-affinity",
            HeaderValue::from_static("r6-native-session"),
        );
        headers.insert("x-client-request-id", HeaderValue::from_str(trace).unwrap());
        if let Some(beta) = beta {
            headers.insert(
                "x-codex-beta-features",
                HeaderValue::from_str(beta).unwrap(),
            );
        }
        if let Some(exclude) = exclude {
            headers.insert(
                super::super::codex_negotiation::EXCLUDE_HEADER,
                HeaderValue::from_str(exclude).unwrap(),
            );
        }
        if let Some(fields) = stream_fields {
            headers.insert(
                super::super::codex_negotiation::STREAM_HEADER,
                HeaderValue::from_str(fields).unwrap(),
            );
        }
        let scope = UsageLogContext {
            share_id: Some(self.share_id.clone()),
            user_email: Some("owner@example.com".to_string()),
            ..Default::default()
        };
        let upstream_session =
            codex_scoped_cache_key(&self.execution, &scope, Some("r6-native-session"));
        let client_headers = codex_responses_client_headers(headers).unwrap();
        let cleanup = prepare_responses_websocket_target_with_client_headers(
            &self.state,
            &self.execution,
            ResponsesWebsocketMode::Codex,
            upstream_session.as_deref(),
            None,
            &client_headers,
            Some(&scope),
        )
        .await
        .unwrap();
        if let Some(key) = cleanup.pool_key {
            self.cache_keys.lock().unwrap().push(key);
        }
        let (mut client, _) = tokio::time::timeout(
            Duration::from_secs(3),
            tokio_tungstenite::connect_async(request),
        )
        .await
        .unwrap()
        .unwrap();
        client
            .send(TungsteniteMessage::Text(body.to_string()))
            .await
            .unwrap();
        let mut events = Vec::new();
        loop {
            let next = tokio::time::timeout(Duration::from_secs(3), client.next())
                .await
                .unwrap_or_else(|error| panic!("downstream event deadline: trace={trace}, generations={}, handshakes={}: {error}", self.observations.lock().unwrap().len(), self.handshakes.lock().unwrap().len()));
            let Some(Ok(message)) = next else { break };
            if matches!(message, TungsteniteMessage::Close(_)) {
                break;
            }
            let payload = message.into_data();
            if let Ok(event) = serde_json::from_slice::<Value>(&payload) {
                let done = matches!(
                    event["type"].as_str(),
                    Some("response.completed" | "response.failed" | "error")
                );
                events.push(event);
                if done {
                    break;
                }
            }
        }
        let _ = client.close(None).await;
        tokio::time::timeout(Duration::from_secs(3), async {
            while self.state.share_in_flight.has_in_flight(&self.share_id) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        // Authentication recovery can change the credential digest; only
        // clean entries owned by this fixture, under the final identity too.
        if let Ok(target) = prepare_responses_websocket_target_with_client_headers(
            &self.state,
            &self.execution,
            ResponsesWebsocketMode::Codex,
            upstream_session.as_deref(),
            None,
            &client_headers,
            Some(&scope),
        )
        .await
        {
            if let Some(key) = target.pool_key {
                self.cache_keys.lock().unwrap().push(key);
            }
        }
        events
    }
}

#[tokio::test]
async fn codex_r6_native_entry_reuses_only_matching_handshake_options() {
    let fixture = CodexR6Fixture::new("r6-codex-native-handshake").await;
    for (index, beta) in [
        Some("feature-a"),
        Some("feature-b"),
        Some("feature-b"),
        None,
        Some("feature-a"),
    ]
    .into_iter()
    .enumerate()
    {
        let events = fixture.turn(beta, None, &format!("trace-{index}")).await;
        assert_eq!(events.last().unwrap()["type"], "response.completed");
        let observations = fixture.observations.lock().unwrap();
        let last = observations.last().unwrap();
        assert_eq!(
            last.headers
                .get("x-codex-beta-features")
                .and_then(|value| value.to_str().ok()),
            beta,
            "upstream used the wrong handshake on turn {index}"
        );
        assert_eq!(last.body["model"], "gpt-5.4");
    }
    let observations = fixture.observations.lock().unwrap();
    assert_eq!(observations.len(), 5);
    let ids: Vec<_> = observations.iter().map(|value| value.connection).collect();
    assert_ne!(ids[0], ids[1]);
    assert_eq!(
        ids[1], ids[2],
        "diagnostic request IDs must not fragment reuse"
    );
    assert_ne!(ids[3], ids[0]);
    assert_ne!(ids[3], ids[1]);
    assert_eq!(
        ids[0], ids[4],
        "matching options may reuse their original idle socket"
    );
}

#[tokio::test]
async fn codex_r6_native_entry_rejects_known_continuation_with_changed_handshake() {
    let fixture = CodexR6Fixture::new("r6-codex-continuation-options").await;
    let first = fixture.turn(Some("feature-a"), None, "first").await;
    let id = first.last().unwrap()["response"]["id"].as_str().unwrap();
    let second = fixture.turn(Some("feature-b"), Some(id), "second").await;
    assert!(
        second.iter().any(|event| event["type"] == "error"),
        "{second:?}"
    );
    assert_eq!(
        second.last().unwrap()["error"]["code"],
        "previous_response_not_found"
    );
    assert!(!second
        .iter()
        .any(|event| event["type"] == "response.completed"));
    assert_eq!(
        fixture.observations.lock().unwrap().len(),
        1,
        "changed continuation must not submit another generation"
    );
    let third = fixture.turn(Some("feature-a"), None, "third").await;
    assert_eq!(third.last().unwrap()["type"], "response.completed");
    let observations = fixture.observations.lock().unwrap();
    assert_eq!(observations[0].connection, observations[1].connection);
}

#[tokio::test]
async fn codex_r6_native_exclusion_changes_and_omission_have_distinct_handshakes() {
    let fixture = CodexR6Fixture::new("r6-codex-exclude-ws").await;
    for (index, (exclude, stream_fields)) in [
        (Some(" tools, usage.attribution, tools "), None),
        (Some("usage.attribution,tools"), None),
        (None, None),
        (Some("  "), Some("  ")),
        (Some("tools"), None),
        (Some("tools"), Some("Delta.Sequence_Number")),
        (
            Some("tools"),
            Some("delta.sequence_number,delta.sequence_number"),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let events = fixture
            .turn_with_exclude(
                None,
                exclude,
                stream_fields,
                None,
                &format!("trace-{index}"),
            )
            .await;
        assert_eq!(events.last().unwrap()["type"], "response.completed");
        assert_eq!(
            events.last().unwrap()["response"]["usage"]["input_tokens"],
            1
        );
        assert_eq!(
            events.last().unwrap()["response"]["usage"]["output_tokens"],
            2
        );
    }
    let observations = fixture.observations.lock().unwrap();
    let actual: Vec<_> = observations
        .iter()
        .map(|entry| {
            entry
                .headers
                .get("x-codex-exclude")
                .map(|value| value.to_str().unwrap())
        })
        .collect();
    assert_eq!(
        actual,
        [
            Some("tools,usage.attribution"),
            Some("tools,usage.attribution"),
            None,
            None,
            Some("tools"),
            Some("tools"),
            Some("tools")
        ]
    );
    for (index, observation) in observations.iter().enumerate() {
        assert_eq!(
            observation
                .headers
                .get("x-codex-exclude-stream-fields")
                .map(|value| value.to_str().unwrap()),
            (index >= 5).then_some("delta.sequence_number"),
        );
    }
    assert_ne!(observations[4].connection, observations[5].connection);
    assert_eq!(observations[5].connection, observations[6].connection);
    assert_eq!(observations[0].connection, observations[1].connection);
    assert_eq!(observations[2].connection, observations[3].connection);
    assert_ne!(observations[0].connection, observations[2].connection);
    assert_ne!(observations[0].connection, observations[4].connection);
}

#[tokio::test]
async fn codex_r6_http_exclusion_is_managed_bounded_and_keeps_usage() {
    let fixture = CodexR6Fixture::new("r6-codex-exclude-http").await;
    for (exclude, expected) in [
        (
            Some(" usage.attribution,tools,tools "),
            Some("tools,usage.attribution"),
        ),
        (None, None),
        (Some("  "), None),
    ] {
        let mut headers = HeaderMap::new();
        if let Some(value) = exclude {
            headers.insert("x-codex-exclude", HeaderValue::from_str(value).unwrap());
        }
        let response = forward_with_attempt(
            fixture.state.clone(),
            ProxyRoute::CodexResponses,
            None,
            headers,
            Bytes::from_static(br#"{"model":"gpt-5.4","input":"hi","stream":false}"#),
            ForwardAttemptContext {
                execution: Some(fixture.execution.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["usage"]["input_tokens"], 1, "{value}");
        assert_eq!(value["usage"]["output_tokens"], 2, "{value}");
        let observations = fixture.observations.lock().unwrap();
        assert_eq!(
            observations
                .last()
                .unwrap()
                .headers
                .get("x-codex-exclude")
                .map(|v| v.to_str().unwrap()),
            expected
        );
    }
    let before = fixture.observations.lock().unwrap().len();
    for invalid in ["usage", "output", "unknown"] {
        let mut headers = HeaderMap::new();
        headers.insert("x-codex-exclude", HeaderValue::from_str(invalid).unwrap());
        let error = forward_with_attempt(
            fixture.state.clone(),
            ProxyRoute::CodexResponses,
            None,
            headers,
            Bytes::from_static(br#"{"model":"gpt-5.4","input":"hi"}"#),
            ForwardAttemptContext {
                execution: Some(fixture.execution.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
    }
    assert_eq!(fixture.observations.lock().unwrap().len(), before);
    assert!(
        super::super::account_headers::account_header_override_blocked(
            "X-Codex-Exclude",
            ProviderType::CodexOAuth
        )
    );
    let logs = fixture.state.usage_snapshot().await.logs;
    assert_eq!(logs.iter().filter(|log| log.status_code == 200).count(), 3);
    assert!(logs
        .iter()
        .filter(|log| log.status_code == 200)
        .all(|log| log.input_tokens == Some(1) && log.output_tokens == Some(2)));
}

#[tokio::test]
async fn codex_r6_fallback_preserves_final_negotiation_and_root_usage() {
    let fixture =
        CodexR6Fixture::with_behavior("r6-codex-exclude-fallback", CodexR6Behavior::Fallback).await;
    let events = fixture
        .turn_with_exclude(
            Some("feature-a"),
            Some("tools, usage.attribution"),
            Some("Delta.Sequence_Number"),
            None,
            "fallback-trace",
        )
        .await;
    assert_eq!(
        events.last().unwrap()["type"],
        "response.completed",
        "{events:?}"
    );
    assert_eq!(
        events.last().unwrap()["response"]["usage"]["total_tokens"],
        3
    );
    let observations = fixture.observations.lock().unwrap();
    assert_eq!(observations.len(), 1);
    let last = &observations[0];
    assert_eq!(last.transport, "http");
    assert_eq!(last.headers["x-codex-exclude"], "tools,usage.attribution");
    assert_eq!(
        last.headers["x-codex-exclude-stream-fields"],
        "delta.sequence_number"
    );
    assert_eq!(last.headers["x-codex-beta-features"], "feature-a");
}

#[tokio::test]
async fn codex_r6_bad_image_with_overload_words_never_replays_http_or_ws() {
    for (placement, sse) in
        (0..3).flat_map(|placement| [false, true].map(move |sse| (placement, sse)))
    {
        let fixture = CodexR6Fixture::with_behavior(
            &format!("r6-codex-bad-image-{placement}-{sse}"),
            CodexR6Behavior::InvalidImage {
                placement,
                sse,
                fallback: false,
            },
        )
        .await;
        let result = forward_with_attempt(
            fixture.state.clone(),
            ProxyRoute::CodexResponses,
            None,
            HeaderMap::new(),
            Bytes::from_static(br#"{"model":"gpt-5.4","input":"hi"}"#),
            ForwardAttemptContext {
                execution: Some(fixture.execution.clone()),
                ..Default::default()
            },
        )
        .await;
        match result {
            Err(error) => assert!(
                error.status.is_client_error() || error.status.is_server_error(),
                "{error:?}"
            ),
            Ok(response) => {
                let status = response.status();
                let body = collect_response_body(response).await;
                let value: Value = serde_json::from_slice(&body).unwrap();
                assert!(
                    !status.is_success()
                        || value["error"].is_object()
                        || value["response"]["status"] == "failed",
                    "{status}: {value}"
                );
                assert_ne!(value["type"], "response.completed");
            }
        }
        assert_eq!(fixture.observations.lock().unwrap().len(), 1);
        let events = fixture.turn(None, None, "bad-image").await;
        assert!(
            !events
                .iter()
                .any(|event| event["type"] == "response.completed"),
            "{events:?}"
        );
        let observations = fixture.observations.lock().unwrap();
        assert_eq!(
            observations.len(),
            2,
            "no WS-to-HTTP replay on deterministic input failure"
        );
        assert_eq!(observations[1].transport, "ws");
    }
}

#[tokio::test]
async fn codex_r6_bad_image_fallback_sse_does_not_retry_its_overload_diagnostic() {
    for placement in 0..3 {
        let fixture = CodexR6Fixture::with_behavior(
            &format!("r6-bad-image-fallback-{placement}"),
            CodexR6Behavior::InvalidImage {
                placement,
                sse: true,
                fallback: true,
            },
        )
        .await;
        let events = fixture.turn(None, None, "fallback-bad-image").await;
        assert!(
            !events
                .iter()
                .any(|event| event["type"] == "response.completed"),
            "{events:?}"
        );
        let observations = fixture.observations.lock().unwrap();
        assert_eq!(observations.len(), 1);
        assert_eq!(observations[0].transport, "http");
    }
}

#[tokio::test]
async fn codex_r6_same_account_401_rebuild_keeps_exclusion_and_final_handshake_key() {
    for websocket in [false, true] {
        let name = format!("r6-codex-exclude-401-{websocket}");
        let fixture = CodexR6Fixture::with_behavior(&name, CodexR6Behavior::UnauthorizedOnce).await;
        let token = signed_openai_access_token(&format!("{name}-workspace")).await;
        let refresh = spawn_test_codex_refresh_endpoint(token.clone()).await;
        configure_codex_refresh_test_account(&fixture.state, &name, refresh.url.clone()).await;
        if websocket {
            let events = fixture
                .turn_with_exclude(
                    Some("feature-a"),
                    Some(" usage.attribution, tools "),
                    Some("Delta.Sequence_Number"),
                    None,
                    "refresh-trace",
                )
                .await;
            assert_eq!(
                events.last().unwrap()["type"],
                "response.completed",
                "{events:?}"
            );
            let again = fixture
                .turn_with_exclude(
                    Some("feature-a"),
                    Some("tools,usage.attribution"),
                    Some("Delta.Sequence_Number"),
                    None,
                    "another-trace",
                )
                .await;
            assert_eq!(again.last().unwrap()["type"], "response.completed");
            let observations = fixture.observations.lock().unwrap();
            assert_eq!(observations.len(), 2);
            assert_eq!(
                observations[0].connection, observations[1].connection,
                "refreshed final identity must match the next entry"
            );
            let handshakes = fixture.handshakes.lock().unwrap();
            assert_eq!(
                handshakes.len(),
                2,
                "one failed handshake followed by one reusable connection"
            );
            for headers in handshakes.iter() {
                assert_eq!(headers["x-codex-exclude"], "tools,usage.attribution");
                assert_eq!(
                    headers["x-codex-exclude-stream-fields"],
                    "delta.sequence_number"
                );
            }
            assert_ne!(
                handshakes[0]["authorization"],
                handshakes[1]["authorization"]
            );
            assert_eq!(handshakes[1]["authorization"], format!("Bearer {token}"));
        } else {
            let mut headers = HeaderMap::new();
            headers.insert(
                "x-codex-exclude",
                HeaderValue::from_static(" usage.attribution, tools "),
            );
            headers.insert(
                "x-codex-exclude-stream-fields",
                HeaderValue::from_static("Delta.Sequence_Number"),
            );
            let response = forward_with_attempt(
                fixture.state.clone(),
                ProxyRoute::CodexResponses,
                None,
                headers,
                Bytes::from_static(br#"{"model":"gpt-5.4","input":"hi","stream":false}"#),
                ForwardAttemptContext {
                    execution: Some(fixture.execution.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let body = collect_response_body(response).await;
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap()["usage"]["total_tokens"],
                3
            );
            let observations = fixture.observations.lock().unwrap();
            assert_eq!(observations.len(), 2);
            for entry in observations.iter() {
                assert_eq!(entry.headers["x-codex-exclude"], "tools,usage.attribution");
                assert_eq!(
                    entry.headers["x-codex-exclude-stream-fields"],
                    "delta.sequence_number"
                );
            }
            assert_eq!(
                observations[1].headers["authorization"],
                format!("Bearer {token}")
            );
        }
        assert_eq!(refresh.requests.load(Ordering::SeqCst), 1);
        refresh.server.abort();
    }
}

fn codex_r6_completed_for_behavior(
    id: &str,
    behavior: CodexR6Behavior,
    generation: usize,
) -> Value {
    let mut event = codex_r6_completed(id);
    if let CodexR6Behavior::ReportModel(model) = behavior {
        event["response"]["model"] = json!(model);
    }
    if matches!(behavior, CodexR6Behavior::ClientPrewarm) && generation == 1 {
        event["response"]["output"] = json!([]);
    }
    if matches!(behavior, CodexR6Behavior::ToolComplete) {
        event["response"]["output"].as_array_mut().unwrap().insert(0,json!({"id":"fc_lookup","type":"function_call","call_id":"call_lookup","name":"lookup","arguments":"{\"id\":\"business-id\"}","status":"completed"}));
    }
    if matches!(behavior, CodexR6Behavior::HostedSearch { .. }) && generation == 2 {
        let output = event["response"]["output"].as_array_mut().unwrap();
        for id in ["ws_first", "ws_second"] {
            output.push(json!({"type":"web_search_call","id":id,"status":"completed","action":{"type":"search","query":"example"}}));
        }
    }
    event
}

fn codex_r6_assert_tool_and_usage(response: &Value) {
    let output = response["output"].as_array().unwrap();
    let tool = output
        .iter()
        .find(|item| item["type"] == "function_call")
        .expect("excluded tools definitions must not remove generated calls");
    assert_eq!(tool["call_id"], "call_lookup");
    assert_eq!(tool["name"], "lookup");
    assert_eq!(
        serde_json::from_str::<Value>(tool["arguments"].as_str().unwrap()).unwrap(),
        json!({"id":"business-id"})
    );
    assert_eq!(response["usage"]["input_tokens"], 1);
    assert_eq!(response["usage"]["output_tokens"], 2);
}

#[tokio::test]
async fn codex_r6_exclusion_preserves_generated_tools_and_usage_on_all_transports() {
    let fixture =
        CodexR6Fixture::with_behavior("r6-codex-exclude-tools", CodexR6Behavior::ToolComplete)
            .await;
    for stream in [false, true] {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-codex-exclude",
            HeaderValue::from_static("tools,usage.attribution"),
        );
        let body = json!({"model":"gpt-5.4","input":"hi","stream":stream,"tools":[{"type":"function","name":"lookup","parameters":{"type":"object","properties":{"id":{"type":"string"}}}}]});
        let response = forward_with_attempt(
            fixture.state.clone(),
            ProxyRoute::CodexResponses,
            None,
            headers,
            Bytes::from(body.to_string()),
            ForwardAttemptContext {
                execution: Some(fixture.execution.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let bytes = collect_response_body(response).await;
        let response = if stream {
            String::from_utf8(bytes.to_vec())
                .unwrap()
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .filter_map(|raw| serde_json::from_str::<Value>(raw.trim()).ok())
                .find(|event| event["type"] == "response.completed")
                .unwrap()["response"]
                .clone()
        } else {
            serde_json::from_slice::<Value>(&bytes).unwrap()
        };
        codex_r6_assert_tool_and_usage(&response);
    }
    let events = fixture
        .turn_with_exclude(
            None,
            Some("tools,usage.attribution"),
            None,
            None,
            "tool-trace",
        )
        .await;
    codex_r6_assert_tool_and_usage(&events.last().unwrap()["response"]);
}

fn codex_billing_fixture_event(code: &str, failed: bool) -> Value {
    let mut error = json!({"code":code, "message":"fixture limit"});
    if matches!(code, "turn_rate_limit_exceeded" | "model_at_capacity") {
        error["retry_after"] = json!(7);
    }
    if code == "subscription_sharing_usage_limit_exceeded" {
        error["type"] = json!("invalid_request_error");
    }
    if codex::usage_window_code(code).is_some() {
        error["resets_in_seconds"] = json!(9);
    }

    if failed {
        json!({"type":"response.failed","response":{"id":"resp_billing","status":"failed","error":error}})
    } else {
        json!({"type":"error","error":error})
    }
}

#[tokio::test]
async fn codex_billing_failures_preserve_reason_and_single_send_on_http_and_ws() {
    for (code, retry) in [
        ("insufficient_quota", None),
        ("credit_balance_exhausted", None),
        ("turn_rate_limit_exceeded", Some(7)),
        ("model_at_capacity", Some(7)),
        ("model_is_at_capacity", Some(60)),
        ("usage_limit_reached", Some(9)),
        ("subscription_sharing_usage_limit_exceeded", Some(9)),
    ] {
        for failed in [false, true] {
            for after_text in [false, true] {
                let mut events =
                    vec![json!({"type":"response.created","response":{"id":"resp_billing"}})];
                if after_text {
                    events.push(
                        json!({"type":"response.output_text.delta","delta":"already generated"}),
                    );
                }
                events.push(codex_billing_fixture_event(code, failed));
                let wire = events
                    .iter()
                    .map(|event| format!("data: {event}\n\n"))
                    .collect();
                let upstream = spawn_test_overflow_upstream(vec![TestOverflowReply {
                    status: StatusCode::OK,
                    content_type: "text/event-stream",
                    body: wire,
                }])
                .await;
                let (state, execution) = codex_bridge_test_context(
                    &format!("billing-{code}-{failed}-{after_text}"),
                    format!("http://{}", upstream.address),
                )
                .await;
                let result = forward_with_attempt(
                    state.clone(),
                    ProxyRoute::CodexResponses,
                    None,
                    HeaderMap::new(),
                    Bytes::from_static(br#"{"model":"gpt-5.4","input":"ping","stream":true}"#),
                    ForwardAttemptContext {
                        execution: Some(execution),
                        ..Default::default()
                    },
                )
                .await;
                if after_text {
                    let response = result.unwrap();
                    assert_eq!(response.status(), StatusCode::OK);
                    let events = r8_sse_payloads(&collect_response_body(response).await);
                    assert!(events.iter().any(|e| e["delta"] == "already generated"));
                    assert!(
                        events.iter().any(|e| e["type"] == "response.failed"
                            && e["response"]["error"]["code"] == code),
                        "{events:?}"
                    );
                } else {
                    let error = result.unwrap_err();
                    assert_eq!(error.status, StatusCode::TOO_MANY_REQUESTS);
                    assert_eq!(error.error_code(), code);
                    assert_eq!(error.retryable(), retry.is_some());
                    assert_eq!(error.retry_after_seconds(), retry);
                }
                if after_text {
                    assert_eq!(
                        state
                            .usage_snapshot()
                            .await
                            .logs
                            .last()
                            .unwrap()
                            .status_code,
                        429
                    );
                }
                let account = state
                    .find_account_by_id(&format!("billing-{code}-{failed}-{after_text}-account"))
                    .await
                    .unwrap();
                assert_eq!(
                    account.rate_limited_until.is_some(),
                    codex::usage_window_code(code).is_some(),
                    "{code}"
                );
                assert_eq!(upstream.requests.lock().unwrap().len(), 1);
                upstream.server.abort();
            }
            let fixture = CodexR6Fixture::with_behavior(
                &format!("billing-ws-{code}-{failed}"),
                CodexR6Behavior::Billing { code, failed },
            )
            .await;
            let events = fixture.turn(None, None, "billing-test").await;
            assert!(
                events.iter().any(|e| e
                    .pointer("/error/code")
                    .or_else(|| e.pointer("/response/error/code"))
                    == Some(&json!(code))),
                "{events:?}"
            );
            if let Some(retry) = retry {
                let e = events.iter().find_map(|e| {
                    e.pointer("/error/retry_after")
                        .or_else(|| e.pointer("/response/error/retry_after"))
                });
                assert_eq!(e.and_then(Value::as_u64), Some(retry), "{events:?}");
            }
            assert_eq!(fixture.observations.lock().unwrap().len(), 1);
        }
    }
}

#[tokio::test]
async fn codex_window_reset_is_shared_by_client_and_account() {
    use CodexWindowEnvelope::*;
    use CodexWindowWire::*;
    for (case, absolute_offset, relative, header_seconds, seconds) in [
        ("absolute", Some(300), None, None, 300),
        ("relative", None, Some(77), None, 77),
        ("both", Some(300), Some(1), Some(2), 300),
        ("expired", Some(-12), Some(77), Some(2), 77),
        ("header", Some(-10), None, Some(14), 14),
        ("default", None, None, None, 60),
    ] {
        for envelope in [Error, Failed] {
            for wire in [Raw429, Stream, Aggregate, WebSocket, Fallback] {
                let start = crate::infra::time::now_ms() as i64;
                let reset_ms = absolute_offset.map(|sec| (start / 1_000 + sec) * 1_000);
                let reply = CodexWindowReply {
                    code: "usage_limit_reached",
                    wire,
                    envelope,
                    after_text: false,
                    relative,
                    header_seconds,
                    absolute: reset_ms.map(|at| {
                        if matches!(envelope, Failed) {
                            at
                        } else {
                            at / 1_000
                        }
                    }),
                };
                codex_assert_window_reply(case, reply, reset_ms.filter(|at| *at > start), seconds)
                    .await;
            }
        }
    }
    for wire in [Stream, Aggregate, WebSocket, Fallback] {
        let at = crate::infra::time::now_ms() as i64 + 300_000;
        let reply = CodexWindowReply {
            code: "usage_limit_reached",
            wire,
            envelope: Failed,
            after_text: true,
            absolute: Some(at),
            relative: Some(1),
            header_seconds: Some(2),
        };
        codex_assert_window_reply("after-text", reply, Some(at), 300).await;
    }
    for wire in [WebSocket, Fallback] {
        for envelope in [BodyError, InlineError] {
            for after_text in [false, true] {
                let at = crate::infra::time::now_ms() as i64 + 300_000;
                let reply = CodexWindowReply {
                    code: "usage_limit_reached",
                    wire,
                    envelope,
                    after_text,
                    absolute: Some(at),
                    relative: Some(1),
                    header_seconds: Some(2),
                };
                codex_assert_window_reply("wrapper", reply, Some(at), 300).await;
            }
        }
    }
}

#[tokio::test]
async fn codex_wire_subscription_sharing_fallback_and_ws_envelopes() {
    use CodexWindowWire::*;
    for wire in [Raw429, Aggregate, WebSocket, Fallback] {
        let at = crate::infra::time::now_ms() as i64 + 300_000;
        let reply = CodexWindowReply {
            code: codex::SHARING_LIMIT,
            wire,
            envelope: CodexWindowEnvelope::BodyError,
            after_text: true,
            absolute: Some(at),
            relative: Some(1),
            header_seconds: Some(2),
        };
        codex_assert_window_reply("sharing", reply, Some(at), 300).await;
    }
}

async fn codex_assert_window_reply(
    case: &str,
    reply: CodexWindowReply,
    exact: Option<i64>,
    seconds: i64,
) {
    let name = format!(
        "window-{case}-{:?}-{:?}-{}",
        reply.wire, reply.envelope, reply.after_text
    );
    let fixture = CodexR6Fixture::with_behavior(&name, CodexR6Behavior::Window(reply)).await;
    let before = crate::infra::time::now_ms() as i64;
    let wait = if matches!(
        reply.wire,
        CodexWindowWire::WebSocket | CodexWindowWire::Fallback
    ) {
        let events = fixture.turn(None, None, &name).await;
        if reply.after_text {
            assert!(
                events.iter().any(|e| e["delta"] == "written"),
                "{name}: {events:?}"
            );
        }
        let event = events.last().unwrap();
        let error = match reply.envelope {
            CodexWindowEnvelope::Error => &event["error"],
            CodexWindowEnvelope::Failed => &event["response"]["error"],
            CodexWindowEnvelope::BodyError => &event["body"]["error"],
            CodexWindowEnvelope::InlineError => event,
        };
        assert_eq!(error["code"], reply.code, "{name}: {events:?}");
        if reply.code == codex::SHARING_LIMIT
            && matches!(reply.envelope, CodexWindowEnvelope::BodyError)
        {
            assert_eq!(event["status"], 429);
            assert_eq!(error["type"], "rate_limit_error");
        }
        if reply.header_seconds.is_some() {
            let advertised = error["retry_after"].as_i64().unwrap();
            assert_eq!(
                error["headers"]["Retry-After"],
                advertised.to_string(),
                "{name}"
            );
            assert_eq!(error["retry_after_ms"], advertised * 1000, "{name}");
            if matches!(reply.envelope, CodexWindowEnvelope::BodyError) {
                assert_eq!(
                    event["headers"]["Retry-After"],
                    advertised.to_string(),
                    "{name}"
                );
                assert_eq!(event["retry_after_ms"], advertised * 1000, "{name}");
                assert_eq!(
                    event["body"]["headers"]["retry-after-ms"],
                    (advertised * 1000).to_string(),
                    "{name}"
                );
                assert_eq!(event["body"]["retry_after"], advertised, "{name}");
            }
        }
        Some(
            error["retry_after"]
                .as_i64()
                .unwrap_or_else(|| panic!("{name}: {events:?}")),
        )
    } else {
        let stream = matches!(reply.wire, CodexWindowWire::Stream);
        let result = forward_with_attempt(
            fixture.state.clone(),
            ProxyRoute::CodexResponses,
            None,
            HeaderMap::new(),
            Bytes::from(json!({"model":"gpt-5.4","input":"hi","stream":stream}).to_string()),
            ForwardAttemptContext {
                execution: Some(fixture.execution.clone()),
                ..Default::default()
            },
        )
        .await;
        if matches!(reply.wire, CodexWindowWire::Raw429) {
            let response = result.unwrap();
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            Some(
                response.headers()["retry-after"]
                    .to_str()
                    .unwrap()
                    .parse::<i64>()
                    .unwrap(),
            )
        } else if stream && reply.after_text {
            let response = result.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let events = r8_sse_payloads(&collect_response_body(response).await);
            assert!(events.iter().any(|e| e["delta"] == "written"));
            assert!(events
                .iter()
                .any(|e| e.pointer("/response/error/code") == Some(&json!(reply.code))));
            None
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.error_code(), reply.code, "{name}: {error:?}");
            Some(error.retry_after_seconds().unwrap() as i64)
        }
    };
    let after = crate::infra::time::now_ms() as i64;
    let until = fixture
        .state
        .find_account_by_id(&format!("{name}-account"))
        .await
        .unwrap()
        .rate_limited_until
        .unwrap();
    if let Some(at) = exact {
        assert_eq!(until, at, "{name}");
    } else {
        assert!(
            (before + seconds * 1_000..=after + seconds * 1_000).contains(&until),
            "{name}: {until}"
        );
    }
    if let Some(wait) = wait {
        assert!(
            until <= after + wait * 1_000 && until > before + (wait - 1) * 1_000,
            "{name}: until={until} wait={wait}"
        );
    }
    assert_eq!(fixture.observations.lock().unwrap().len(), 1, "{name}");
}

async fn install_hosted_search_fixture(
    state: &ServerState,
    share_id: &str,
    app: AppKind,
    provider_id: &str,
    model: &str,
    surface: &str,
    store: Option<&str>,
) -> crate::repository::server_sqlite::value_quota::Scope {
    use crate::domain::sharing::capabilities::{
        OperationBinding, ShareCapabilityPolicy, ShareOperation,
    };
    use crate::domain::sharing::capability_intent::{
        binding_fingerprint, grant_binding_fingerprint,
    };
    use crate::domain::usage::value_pricing::{codex_tools, PricingSnapshot};
    use crate::repository::server_sqlite::value_quota as ledger;

    record_share_router_capabilities(
        state,
        14,
        &[
            "usdEquivalentQuotaV1",
            "resourceValueQuotaV2",
            "shareGrantCapabilitiesV1",
            "codexHostedToolsV1",
        ],
    )
    .await;
    let runtime = state
        .providers_snapshot()
        .await
        .runtime_plan(app, provider_id)
        .unwrap();
    let config = state.config_snapshot().await;
    let scope = ledger::Scope {
        router_url: config.router_api_base().unwrap().into(),
        installation_id: config
            .registered_router_identity()
            .unwrap()
            .installation_id
            .clone(),
        share_id: share_id.into(),
        email: "owner@example.com".into(),
        entitlement_id: None,
    };
    let binding =
        codex_tools::billing_binding(&scope.installation_id, &binding_fingerprint(&runtime));
    let (op, price) = match store {
        Some(id) => {
            use sha2::{Digest, Sha256};
            let user = codex_tools::store_scope(share_id, &scope.email);
            let index = hex::encode(Sha256::digest(id.as_bytes()));
            (
                ShareOperation::FileSearch,
                format!("tool.file_search/codex-v1/{surface}/{user}/{index}"),
            )
        }
        None => (
            ShareOperation::WebSearch,
            format!("tool.web_search/codex-v1/{surface}/web_search"),
        ),
    };
    // A scoped index needs an explicit verification. Web search exercises
    // the signed Router defaults, including WS to HTTP fallback.
    let marker = if store.is_some() {
        codex_tools::verification_key(&binding, &price)
    } else {
        format!("tool.web_search/codex-bounded-v1/{surface}/web_search")
    };
    let tariff: PricingSnapshot = serde_json::from_value(json!({
        "schemaVersion":2, "tariffPolicyId":"api-equivalent-v2", "currency":"USD", "exactAliases":{},
        "models":{(model):{
            "contextInputBasis":"rawInput", "longContextThreshold":null, "longContextInclusive":false,
            "rates":{"standard/base":{"input":"1000000", "output":"1000000", "cacheRead":null,
                "cacheWrite5m":null, "cacheWrite1h":null, "cacheWritePolicy":"unavailable"}},
            "resources":{(price.clone()):"10000000000", (marker):"0"}
        }}
    })).unwrap();
    let revision = tariff.revision().unwrap();
    ledger::install_snapshot(&state.config_dir, &scope, &revision, &tariff, 1).unwrap();
    ledger::activate_snapshot(&state.config_dir, &scope, &revision).unwrap();
    let mut share = bound_test_share(share_id, app, ProviderType::CodexOAuth, provider_id);
    share.tunnel_subdomain = Some(share_id.into());
    let fingerprint = grant_binding_fingerprint(&share, app, &runtime);
    let grant = share.user_grants.get_mut(&scope.email).unwrap();
    grant.policy.value_quota = Some(
        serde_json::from_value(
            // Existing personal grants can still store v1. Hosted requests
            // must price from the active v2 tariff without rewriting the grant.
            json!({"limitUsdMicros":"10000", "tariffPolicyId": if surface == "ws" { "api-equivalent-v1" } else { "api-equivalent-v2" }}),
        )
        .unwrap(),
    );
    grant.policy.allowed_operations = Some(vec![op]);
    share.grant_capabilities = Some(BTreeMap::from([(
        scope.email.clone(),
        ShareCapabilityPolicy {
            allowed_operations: vec![op],
            operation_bindings: BTreeMap::from([(
                op,
                vec![OperationBinding {
                    app: app.as_str().into(),
                    fingerprint,
                }],
            )]),
            ..Default::default()
        },
    )]));
    state
        .mutate_shares_immediate(move |store| store.shares.push(share))
        .await
        .unwrap();
    scope
}

#[tokio::test]
async fn codex_search_grant_preview_requires_the_actual_outbound_tariff() {
    use crate::domain::usage::value_pricing::codex_tools::verification_key;
    use crate::repository::server_sqlite::value_quota as ledger;
    let fixture = CodexR6Fixture::with_behavior(
        "search-price-preview",
        CodexR6Behavior::HostedSearch { fallback: false },
    )
    .await;
    let state = &fixture.state;
    state
        .configure_value_quota_router_for_test("search-price-preview")
        .await;
    let scope = install_hosted_search_fixture(
        state,
        &fixture.share_id,
        AppKind::Codex,
        &fixture.execution.stored.provider.id,
        "gpt-5.4",
        "ws",
        None,
    )
    .await;
    let config_revision = state
        .shares
        .read()
        .await
        .get(&fixture.share_id)
        .unwrap()
        .config_revision;
    let input = json!({"expectedConfigRevision":config_revision,"subject":scope.email});
    let preview = || async {
        let result = state
            .preview_share_permissions(&fixture.share_id, input.clone())
            .await
            .unwrap();
        result["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["operation"] == "tool.web_search")
            .unwrap()
            .clone()
    };
    let actual = preview().await;
    assert_eq!(actual["usdAvailable"], true, "{actual}");
    assert_eq!(actual["codexBilling"][0]["boundedDefaults"], true);
    let binding = actual["codexBilling"][0]["binding"].as_str().unwrap();
    // A verified legacy price alone cannot fund the normalized web_search.
    let (_, current) = ledger::capability_snapshot(&state.config_dir, &scope)
        .unwrap()
        .unwrap();
    let mut changed = (*current).clone();
    let legacy = "tool.web_search/codex-v1/ws/web_search_preview";
    changed.models.get_mut("gpt-5.4").unwrap().resources = BTreeMap::from([
        (legacy.to_owned(), "10000000000".to_owned()),
        (verification_key(binding, legacy), "0".to_owned()),
    ]);
    let revision = changed.revision().unwrap();
    ledger::install_snapshot(&state.config_dir, &scope, &revision, &changed, 2).unwrap();
    ledger::activate_snapshot(&state.config_dir, &scope, &revision).unwrap();
    let old = preview().await;
    assert_eq!(old["usdAvailable"], false, "{old}");
    assert_eq!(old["codexBilling"][0]["status"], "price");

    // A previously text-only personal Share picks up the Router defaults
    // without rewriting its grant. The tariff itself grants no permissions.
    let mut driver = changed.models.remove("gpt-5.4").unwrap();
    driver.resources.clear();
    for surface in ["http", "ws", "images-bridge"] {
        for (path, rate) in [
            ("1024x1024/medium", "200000000000"),
            ("reference/high/plain", "100000000000"),
        ] {
            let key = format!("image.output/codex-v1/{surface}/gpt-image-2/{path}");
            driver
                .resources
                .insert(key.replace("/codex-v1/", "/codex-bounded-v1/"), "0".into());
            driver.resources.insert(key, rate.into());
        }
    }
    driver.resources.insert(
        "tool.web_search/codex-v1/http/web_search".into(),
        "30000000000".into(),
    );
    driver.resources.insert(
        "tool.web_search/codex-bounded-v1/http/web_search".into(),
        "0".into(),
    );
    for model in ["gpt-5.4", "gpt-5.6-luna", "gpt-6.2-sol"] {
        changed.models.insert(model.into(), driver.clone());
    }
    let revision = changed.revision().unwrap();
    ledger::install_snapshot(&state.config_dir, &scope, &revision, &changed, 3).unwrap();
    ledger::activate_snapshot(&state.config_dir, &scope, &revision).unwrap();
    let result = state
        .preview_share_permissions(&fixture.share_id, input.clone())
        .await
        .unwrap();
    let rows = result["rows"].as_array().unwrap();
    let row = |op: &str| rows.iter().find(|r| r["operation"] == op).unwrap();
    for op in ["image.generate", "image.edit", "tool.web_search"] {
        let item = row(op);
        assert_eq!(item["usdAvailable"], true, "{item}");
        assert_eq!(item["codexBilling"][0]["boundedDefaults"], true);
        if op.starts_with("image.") {
            assert_eq!(item["selected"], false);
            assert!(item["codexBilling"][0]["imagePrices"]
                .as_array()
                .unwrap()
                .iter()
                .all(|p| !p["model"].as_str().unwrap().contains('@')));
        }
    }
    let files = row("tool.file_search");
    assert_eq!(files["usdAvailable"], false);
    assert_eq!(
        files["codexBilling"][0]["storeScope"],
        crate::domain::usage::value_pricing::codex_tools::store_scope(
            &fixture.share_id,
            &scope.email
        )
    );
    let code = row("tool.code_execution");
    assert_eq!(code["usdAvailable"], false);
    assert_eq!(code["codexBilling"][0]["status"], "container");
    assert!(fixture.observations.lock().unwrap().is_empty());
}

#[tokio::test]
async fn hosted_search_native_and_handshake_fallback_price_the_actual_transport() {
    for (surface, behavior) in [
        ("ws", CodexR6Behavior::HostedSearch { fallback: false }),
        ("http", CodexR6Behavior::HostedSearch { fallback: true }),
    ] {
        let fixture =
            CodexR6Fixture::with_behavior(&format!("hosted-search-{surface}"), behavior).await;
        let state = &fixture.state;
        state
            .configure_value_quota_router_for_test("hosted-search")
            .await;
        let scope = install_hosted_search_fixture(
            state,
            &fixture.share_id,
            AppKind::Codex,
            &fixture.execution.stored.provider.id,
            "gpt-5.4",
            surface,
            None,
        )
        .await;
        if surface == "ws" {
            let update =
                json!({"type":"session.update","session":{"tools":[{"type":"web_search"}]}});
            let rejected = fixture
                .send_turn(None, None, None, "session-search", update)
                .await;
            assert!(
                rejected.iter().any(|e| e["type"] == "error"),
                "{rejected:?}"
            );
            assert!(fixture.observations.lock().unwrap().is_empty());
        }
        let request = json!({"type":"response.create","model":"gpt-5.4","input":"hello","tools":[{"type":"web_search"}]});
        for (trace, debit, absorbed) in [
            ("unused-search", "3000000", None),
            ("two-searches", "10000000000", Some("10006000000")),
        ] {
            let events = fixture
                .send_turn(None, None, None, trace, request.clone())
                .await;
            assert!(
                events.iter().any(|e| e["type"] == "response.completed"),
                "{surface}: {events:?}"
            );
            let report = state
                .value_quota_breakdown(&scope.share_id, &scope.email)
                .await
                .unwrap();
            assert_eq!(
                report["rows"][0]["confirmedPicos"], debit,
                "{surface}: {report}"
            );
            assert_eq!(
                report["rows"][0]["absorbedPicos"].as_str(),
                absorbed,
                "{surface}: {report}"
            );
        }
        let events = fixture
            .send_turn(None, None, None, "exhausted", request)
            .await;
        assert!(
            events.iter().any(|e| e["type"] == "error"),
            "{surface}: {events:?}"
        );
        {
            let requests = fixture.observations.lock().unwrap();
            assert_eq!(requests.len(), 2, "{surface}");
            for request in requests.iter() {
                assert_eq!(request.transport, surface);
                assert_eq!(request.body["max_tool_calls"], 2);
            }
        }
        record_share_router_capabilities(
            state,
            14,
            &[
                "usdEquivalentQuotaV1",
                "resourceValueQuotaV2",
                "shareGrantCapabilitiesV1",
            ],
        )
        .await;
        let legacy = state
            .value_quota_breakdown(&scope.share_id, &scope.email)
            .await
            .unwrap();
        assert_eq!(legacy["rows"][0]["confirmedPicos"], "10000000000");
        assert!(legacy["rows"][0].get("absorbedPicos").is_none());
    }
}
