//! A signed Router POST owns exactly one create and its bridge future.
use super::*;
use tokio::sync::mpsc;

/// Off unless the Provider opts in. The Responses WebSocket switch only decides
/// whether socket turns are accepted, so it stays a separate precondition.
fn enabled(execution: &ProviderExecution) -> bool {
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

pub(super) fn record(result: &'static str) {
    metrics::counter!("tokenswitch_codex_ws_turn_total", "result" => result).increment(1);
}

// Keep POST-only identity and pre-commit errors local to this bridge, including
// its inline HTTP fallback. A native socket can carry many independent turns.
struct Post {
    budget: RequestMemoryBudget,
    committed: AtomicBool,
    error: StdMutex<Option<ProxyError>>,
    response: StdMutex<Option<Response>>,
}
tokio::task_local! { static POST: Arc<Post>; }

pub(super) fn active() -> bool {
    POST.try_with(|_| ()).is_ok()
}
pub(super) fn budget() -> Option<RequestMemoryBudget> {
    POST.try_with(|p| p.budget.clone()).ok()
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

fn encode(frame: AxumWsMessage, budget: &RequestMemoryBudget) -> Result<(Bytes, bool), ProxyError> {
    let raw = frame.into_data();
    let value: Value = serde_json::from_slice(&raw)
        .map_err(|_| ProxyError::bad_gateway("Invalid Responses event"))?;
    let kind = value["type"]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains(['\r', '\n']))
        .ok_or_else(|| ProxyError::bad_gateway("Missing Responses event type"))?;
    // Must agree with the bridge, which settles the turn on the same events.
    let terminal = response_semantics::is_responses_terminal_event(None, &value);
    let len = crate::proxy::request_memory::serialized_json_bytes(&value)
        .saturating_add(kind.len())
        .saturating_add(16);
    let memory = budget
        .reserve(RequestMemoryComponent::NormalizedEvent, len)
        .map_err(|e| e.into_proxy_error())?;
    Ok((
        memory.retain_bytes(Bytes::from(format!("event: {kind}\ndata: {value}\n\n"))),
        terminal,
    ))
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
    let heartbeat = responses_text_keepalive_interval(&execution);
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
    let post = Arc::new(Post {
        budget,
        committed: AtomicBool::new(false),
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
            let (event, terminal) = encode(write.frame, &scope.budget)?;
            let _ = write.delivered.send(());
            if terminal {
                // The next signed POST can arrive as soon as the peer reads
                // this event. Let the bridge release the producer socket first.
                drop(input);
                // Usage is already settled; a slow exit only costs the socket.
                let exit = tokio::time::timeout(Duration::from_secs(2), bridge).await;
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
            if error.error_code() == "previous_response_not_found" {
                record("continuation_unavailable");
            }
            if let Some(response) = post.response.lock().unwrap().take() {
                return Ok(response);
            }
            return Err(error);
        }
    };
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
                    yield Ok(Bytes::from_static(b"event: error\ndata: {\"type\":\"error\",\"error\":{\"code\":\"upstream_error\",\"message\":\"Responses stream interrupted\"}}\n\n"));
                    break;
                }
                None => break,
            }
        }
    };
    let mut response = Response::new(Body::from_stream(stream));
    apply_openai_responses_streaming_headers(&mut response);
    Ok(response)
}
