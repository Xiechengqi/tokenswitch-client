//! A signed Router POST owns exactly one create and its bridge future.
use super::*;
use tokio::sync::mpsc;

/// Off unless the Provider opts in. The Responses WebSocket switch only decides
/// whether socket turns are accepted, so it stays a separate precondition.
pub(super) fn enabled(execution: &ProviderExecution) -> bool {
    codex_websocket_enabled(&execution.runtime_stored_view())
        && execution
            .plan
            .driver_options
            .get(crate::domain::providers::runtime::CODEX_UPSTREAM_WEBSOCKET_OPTION)
            == Some(&Value::Bool(true))
}

pub(super) fn eligible(
    route: ProxyRoute,
    headers: &HeaderMap,
    execution: &ProviderExecution,
    context: &UsageLogContext,
) -> bool {
    route == ProxyRoute::CodexResponses
        && headers
            .get("x-tokenswitch-responses-websocket")
            .is_some_and(|v| v == "1")
        && context.share_id.is_some()
        && execution.driver_is("oauth.openai_codex")
        && enabled(execution)
        && !crate::state::token_market::active()
        && codex_scoped_cache_key(execution, context, context.session_id.as_deref()).is_some()
}

pub(super) fn duration(phase: &'static str, start: Instant) {
    metrics::histogram!("tokenswitch_codex_ws_phase_seconds","phase"=>phase)
        .record(start.elapsed().as_secs_f64());
}

pub(super) fn record(result: &'static str) {
    metrics::counter!("tokenswitch_codex_ws_turn_total", "result" => result).increment(1);
}

// Keep POST-only identity and pre-commit errors local to this bridge, including
// its inline HTTP fallback. A native socket can carry many independent turns.
#[derive(Clone, Copy)]
pub(crate) struct Transfer(pub &'static str);
pub(super) fn fallback(source: &'static str) {
    let value = match source {
        "connect_cooldown" => "http_cooldown",
        "connect_timeout" => "http_timeout",
        "message_too_big" => "http_size",
        "socket_capacity" => "http_capacity",
        _ => "http_fallback",
    };
    POST.with(|p| *p.transfer.lock().unwrap() = Transfer(value));
    record("http_fallback");
    if value != "http_fallback" {
        record(value);
    }
}

pub(super) fn transport(cached: bool, delta: bool) {
    let value = if delta {
        "ws_delta"
    } else if cached {
        "ws_reused"
    } else {
        "ws_new"
    };
    POST.with(|p| *p.transfer.lock().unwrap() = Transfer(value));
    record(value);
}
struct Post {
    transfer: StdMutex<Transfer>,
    identity: Option<codex_session::Identity>,
    retained: StdMutex<codex_session::Retained>,
    budget: RequestMemoryBudget,
    committed: AtomicBool,
    removed: AtomicUsize,
    error: StdMutex<Option<ProxyError>>,
    response: StdMutex<Option<Response>>,
}
tokio::task_local! { static POST: Arc<Post>; }

pub(super) fn identity() -> Option<codex_session::Identity> {
    POST.try_with(|p| p.identity.clone()).ok().flatten()
}
pub(super) fn take_retained() -> codex_session::Retained {
    POST.try_with(|p| std::mem::take(&mut *p.retained.lock().unwrap()))
        .unwrap_or_default()
}

pub(super) fn active() -> bool {
    POST.try_with(|_| ()).is_ok()
}
pub(super) fn budget() -> Option<RequestMemoryBudget> {
    POST.try_with(|p| p.budget.clone()).ok()
}
pub(super) fn removed(count: usize) {
    let _ = POST.try_with(|p| p.removed.store(count, Ordering::Relaxed));
}
pub(super) fn before_output() -> bool {
    POST.try_with(|p| !p.committed.load(Ordering::Acquire))
        .unwrap_or(false)
}

pub(super) fn output_started() -> bool {
    active() && !before_output()
}

/// Only the last upstream attempt may describe a failure to the caller.
pub(super) fn begin_attempt() {
    let _ = POST.try_with(|p| {
        p.error.lock().unwrap().take();
        p.response.lock().unwrap().take();
    });
}

pub(super) fn remember_error(error: &ProxyError) {
    if before_output() {
        POST.with(|p| {
            *p.error.lock().unwrap() = Some(ProxyError {
                status: error.status,
                message: error.message.clone(),
            })
        });
    }
}

pub(super) fn upstream_error(
    status: StatusCode,
    mut headers: HeaderMap,
    mut body: Bytes,
    limit: Option<&codex::RateLimit>,
) {
    if let Some(limit) = limit {
        limit.prepare_http_response(&mut headers, &mut body);
    }
    POST.with(|p| {
        let Ok(bytes) = p
            .budget
            .retain_bytes(RequestMemoryComponent::NormalizedEvent, body)
        else {
            return;
        };
        let mut response = Response::new(Body::from(bytes));
        *response.status_mut() = status;
        if let Some(value) = headers.get(CONTENT_TYPE) {
            response.headers_mut().insert(CONTENT_TYPE, value.clone());
        }
        copy_safe_upstream_response_headers(&headers, &mut response);
        *p.response.lock().unwrap() = Some(response);
    });
}

/// The POST bridge still owns the HTTP status until it publishes its first frame.
pub(super) fn context_error(
    status: StatusCode,
    headers: &HeaderMap,
    body: &[u8],
) -> Option<ProxyError> {
    let rejection = context_length::http(status, body)?;
    let error = ProxyError::context_length(&rejection.message);
    if before_output() {
        let mut headers = headers.clone();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let bytes = rejection
            .rewrite(ProxyRoute::CodexResponses)
            .unwrap_or_else(|| Bytes::copy_from_slice(body));
        upstream_error(StatusCode::BAD_REQUEST, headers, bytes, None);
    }
    Some(error)
}

/// A failure that the HTTP path reports with a status. Every other failure
/// stays in-band, so its code and payload reach the client unchanged.
pub(super) async fn failure(
    state: &ServerState,
    execution: &ProviderExecution,
    turn: Option<&ResponsesWebsocketUsageTurn>,
    failure: &SemanticFailure,
    message: &TungsteniteMessage,
) -> Option<ProxyError> {
    let headers = HeaderMap::new();
    let error = if failure.code == "previous_response_not_found" {
        ProxyError::codex_parent_unavailable()
    } else if is_openai_rate_limit_failure(failure) {
        let limit = record_codex_semantic_rate_limit(
            state,
            execution,
            &headers,
            failure,
            turn.and_then(|t| t.request_context.share_id.as_deref()),
            turn.and_then(|t| t.sent_model.as_deref()),
        )
        .await;
        codex::semantic_rate_limit_error(failure, &limit)
    } else if is_openai_capacity_shed_failure(failure) {
        codex_capacity_error(failure, &headers)
    } else {
        // The WebSocket envelope of a plain HTTP rejection.
        let value: Value = serde_json::from_slice(websocket_message_payload(message)?).ok()?;
        if value["type"] != "error" || !value["error"].is_object() {
            return None;
        }
        let status = [&value["status"], &value["status_code"]]
            .into_iter()
            .find_map(Value::as_u64)
            .and_then(|n| StatusCode::from_u16(u16::try_from(n).ok()?).ok())
            .filter(|s| s.is_client_error() || s.is_server_error())?;
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let body = json!({"error": value["error"]}).to_string();
        if failure.code == context_length::CODE {
            return context_error(status, &headers, body.as_bytes());
        }
        upstream_error(status, headers, Bytes::from(body), None);
        ProxyError {
            status,
            message: "Codex upstream rejected the request".into(),
        }
    };
    record_provider_outcome(
        state,
        &execution.runtime_stored_view(),
        provider_outcome_from_status(error.status.as_u16()),
    )
    .await;
    Some(error)
}

fn create(
    body: &[u8],
    budget: &RequestMemoryBudget,
) -> Result<(AxumWsMessage, RequestMemoryReservation), ProxyError> {
    let mut value: Value = serde_json::from_slice(body)
        .map_err(|_| ProxyError::bad_request("Invalid request JSON"))?;
    if !value.is_object() || value["response"].is_object() {
        return Err(ProxyError::bad_request("Expected a Responses POST body"));
    }
    codex_continuation::has_parent(&value)?;
    value["type"] = json!("response.create");
    let memory = budget
        .reserve(
            RequestMemoryComponent::InboundRaw,
            crate::proxy::request_memory::serialized_json_bytes(&value),
        )
        .map_err(|e| e.into_proxy_error())?;
    Ok((AxumWsMessage::Text(value.to_string()), memory))
}

fn encode(
    frame: AxumWsMessage,
    budget: &RequestMemoryBudget,
    lease: Option<&codex_session::Lease>,
    visibility: ResponsesEventVisibility,
) -> Result<Option<(Bytes, bool)>, ProxyError> {
    // A WebSocket control payload can even look like a terminal JSON event.
    let raw = match frame {
        AxumWsMessage::Text(text) => text.into_bytes(),
        AxumWsMessage::Binary(bytes) => bytes,
        AxumWsMessage::Ping(_) | AxumWsMessage::Pong(_) => return Ok(None),
        AxumWsMessage::Close(_) => {
            return Err(ProxyError::bad_gateway("Missing Responses terminal"))
        }
    };
    let mut value: Value = serde_json::from_slice(&raw)
        .map_err(|_| ProxyError::bad_gateway("Invalid Responses event"))?;
    if lease.is_some_and(|l| l.observe(&value)) {
        return Ok(None);
    }
    let kind = value["type"]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains(['\r', '\n']))
        .ok_or_else(|| ProxyError::bad_gateway("Missing Responses event type"))?
        .to_owned();
    // Must agree with the bridge, which settles the turn on the same events.
    let terminal = response_semantics::is_responses_terminal_event(None, &value);
    if !terminal
        && !response_semantics::project_visible_responses_event(visibility, None, &mut value)
    {
        return Ok(None);
    }
    let len = crate::proxy::request_memory::serialized_json_bytes(&value)
        .saturating_add(kind.len())
        .saturating_add(16);
    let memory = budget
        .reserve(RequestMemoryComponent::NormalizedEvent, len)
        .map_err(|e| e.into_proxy_error())?;
    Ok(Some((
        memory.retain_bytes(Bytes::from(format!("event: {kind}\ndata: {value}\n\n"))),
        terminal,
    )))
}

pub(super) async fn forward(
    state: ServerState,
    mut headers: HeaderMap,
    execution: ProviderExecution,
    context: UsageLogContext,
    body: Bytes,
    budget: RequestMemoryBudget,
    guard: Option<ShareInFlightGuard>,
) -> Result<Response, ProxyError> {
    let start = Instant::now();
    let heartbeat = responses_text_keepalive_interval(&execution);
    // The bridge has already read account quota from the frames hidden here.
    let visibility = if is_native_codex_responses_client(&headers) {
        ResponsesEventVisibility::NativeCodexClient
    } else {
        ResponsesEventVisibility::StandardClient
    };
    for name in [
        "x-client-request-id",
        "x-codex-turn-state",
        "x-codex-turn-metadata",
    ] {
        headers.remove(name);
    }
    let options = prepare_responses_bridge(
        &state,
        &headers,
        ProxyRoute::CodexResponses,
        context,
        execution,
    )
    .await?;
    let (input, inbound) = mpsc::channel(1);
    input
        .try_send(create(&body, &budget)?)
        .map_err(|_| ProxyError::bad_gateway("Cannot start Responses turn"))?;
    let (outbound, mut output) = mpsc::channel(1);
    let client = ResponsesClient::Stream {
        id: String::new(),
        inbound,
        outbound,
    };
    let identity = codex_session::identity();
    let (lease, retained) = if let Some(id) = identity.clone() {
        let (lease, retained) = codex_session::Lease::acquire(id, &input, &budget).await?;
        (Some(lease), retained)
    } else {
        (None, Default::default())
    };
    let post = Arc::new(Post {
        transfer: StdMutex::new(Transfer("http_fallback")),
        identity,
        retained: StdMutex::new(retained),
        budget,
        committed: AtomicBool::new(false),
        removed: AtomicUsize::new(0),
        error: StdMutex::new(None),
        response: StdMutex::new(None),
    });
    let bridge = POST.scope(post.clone(), async move {
        let _guard = guard;
        bridge_responses_stream(client, options).await
    });
    let scope = post.clone();
    let events = async_stream::try_stream! {
        let mut bridge = Box::pin(bridge);
        loop {
            let write = tokio::select! {
                biased;
                result = &mut bridge => Err(result.err().unwrap_or_else(|| {
                    ProxyError::bad_gateway("Missing Responses terminal")
                })),
                write = output.recv() => write.ok_or_else(|| ProxyError::bad_gateway("Responses bridge closed")),
            }?;
            let encoded = encode(write.frame, &scope.budget, lease.as_ref(), visibility)?;
            let _ = write.delivered.send(());
            let Some((event, terminal)) = encoded else { continue; };
            if terminal {
                // The next signed POST can arrive as soon as the peer reads
                // this event. Let the bridge release the producer socket first.
                // A terminal can precede the real interrupt ACK. Keep polling the
                // single reader until the ACK or its existing deadline wins.
                let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
                while lease.as_ref().is_some_and(codex_session::Lease::pending) {
                    let Some(control) = (tokio::select! {
                        _ = tokio::time::sleep_until(deadline) => None,
                        _ = &mut bridge => None,
                        item = output.recv() => item,
                    }) else {
                        drop(lease);
                        yield event;
                        return;
                    };
                    if !matches!(encode(control.frame, &scope.budget, lease.as_ref(), visibility), Ok(None)) {
                        drop(lease);
                        yield event;
                        return;
                    }
                    let _ = control.delivered.send(());
                }
                drop(input);
                // Usage is already settled; a slow exit only costs the socket.
                let exit_started = Instant::now();
                let exit = tokio::time::timeout(Duration::from_secs(2), bridge).await;
                duration("release", exit_started);
                drop(lease);
                if exit.is_err() {
                    record("exit_timeout");
                }
                if !scope.committed.load(Ordering::Acquire) {
                    let error = scope.error.lock().unwrap().take();
                    if let Some(error) = error {
                        Err(error)?;
                    }
                    if let Ok(Err(error)) = exit {
                        Err(error)?;
                    }
                }
                yield event;
                break;
            }
            scope.committed.store(true, Ordering::Release);
            yield event;
        }
    };
    let mut events: BoxStream<'static, Result<Bytes, ProxyError>> = Box::pin(events);
    let first = match events.try_next().await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Err(ProxyError::bad_gateway("Empty Responses stream")),
        Err(error) => {
            record("failure_before_headers");
            if error.error_code() == "previous_response_not_found" {
                record("continuation_unavailable");
            }
            if let Some(response) = post.response.lock().unwrap().take() {
                return Ok(response);
            }
            return Err(error);
        }
    };
    duration("headers", start);
    let transfer = *post.transfer.lock().unwrap();
    let stream = async_stream::stream! {
        yield Ok::<Bytes, std::convert::Infallible>(first);
        loop {
            let next = if let Some(interval) = heartbeat {
                match tokio::time::timeout(interval, events.next()).await {
                    Ok(event) => event,
                    Err(_) => {
                        crate::metrics::record_responses_downstream_keepalive("responses");
                        yield Ok(Bytes::from_static(b": keepalive\n\n"));
                        continue;
                    }
                }
            } else {
                events.next().await
            };
            match next {
                Some(Ok(bytes)) => yield Ok(bytes),
                Some(Err(_)) => {
                    record("failure_after_headers");
                    yield Ok(Bytes::from_static(b"event: error\ndata: {\"type\":\"error\",\"error\":{\"code\":\"upstream_error\",\"message\":\"Responses stream interrupted\"}}\n\n"));
                    break;
                }
                None => break,
            }
        }
    };
    let mut response = Response::new(Body::from_stream(stream));
    let count = post.removed.load(Ordering::Relaxed);
    if count > 0 {
        response
            .headers_mut()
            .insert("x-tokenswitch-removed-reasoning", HeaderValue::from(count));
    }
    response.extensions_mut().insert(transfer);
    apply_openai_responses_streaming_headers(&mut response);
    Ok(response)
}
