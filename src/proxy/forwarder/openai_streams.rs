//! One bounded dispatcher per public Responses connection. Each stream owns
//! the existing single-turn bridge, including its upstream, parent IDs,
//! admission, cancellation, timeouts and terminal accounting.
use super::*;
use crate::proxy::execution::transport::StreamWrite;
use tokio::sync::mpsc;

const MAX_NAMED: usize = 32;
type Frame = (AxumWsMessage, RequestMemoryReservation);

fn route(
    mut frame: AxumWsMessage,
    budget: &RequestMemoryBudget,
) -> Result<(String, Frame), ProxyError> {
    let raw = match &frame {
        AxumWsMessage::Text(t) => t.as_bytes(),
        AxumWsMessage::Binary(b) => b.as_slice(),
        _ => return Err(ProxyError::bad_request("expected response.create")),
    };
    let reserved = budget
        .reserve(RequestMemoryComponent::WebSocketReadQueue, raw.len())
        .map_err(|e| e.into_proxy_error())?;
    let _parsed = budget
        .reserve(
            RequestMemoryComponent::NormalizedBody,
            crate::proxy::request_memory::json_parse_working_bytes(raw),
        )
        .map_err(|e| e.into_proxy_error())?;
    let mut v: Value = serde_json::from_slice(raw)
        .map_err(|_| ProxyError::bad_request("Invalid Responses JSON"))?;
    let outer = v.as_object_mut().and_then(|m| m.remove("stream_id"));
    let inner = v
        .get_mut("response")
        .and_then(Value::as_object_mut)
        .and_then(|m| m.remove("stream_id"));
    if outer.is_some() && inner.is_some() && outer != inner {
        return Err(ProxyError::bad_request("Conflicting stream_id values"));
    }
    let Some(id) = outer.or(inner) else {
        return Ok((String::new(), (frame, reserved)));
    };
    let id = id
        .as_str()
        .filter(|id| {
            (1..=256).contains(&id.len())
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
        .ok_or_else(|| {
            ProxyError::bad_request(
                "stream_id must contain 1-256 letters, digits, underscores, hyphens or periods",
            )
        })?;
    frame = AxumWsMessage::Text(v.to_string());
    Ok((id.to_owned(), (frame, reserved)))
}

fn tag(id: &str, frame: AxumWsMessage) -> Result<AxumWsMessage, ProxyError> {
    let raw = match &frame {
        AxumWsMessage::Text(s) => s.as_bytes(),
        AxumWsMessage::Binary(b) => b.as_slice(),
        _ => return Ok(frame),
    };
    if id.is_empty() && !raw.windows(11).any(|w| w == b"\"stream_id\"") {
        return Ok(frame);
    }
    let mut v: Value = serde_json::from_slice(raw)
        .map_err(|_| ProxyError::bad_gateway("Invalid Responses event"))?;
    let object = v
        .as_object_mut()
        .ok_or_else(|| ProxyError::bad_gateway("Expected Responses event object"))?;
    if id.is_empty() {
        object.remove("stream_id");
    } else {
        object.insert("stream_id".into(), json!(id));
    }
    Ok(AxumWsMessage::Text(v.to_string()))
}

async fn write(socket: &mut WebSocket, frame: AxumWsMessage) -> Result<(), ProxyError> {
    tokio::time::timeout(Duration::from_secs(30), socket.send(frame))
        .await
        .map_err(|_| ProxyError::bad_gateway("Responses downstream stalled"))?
        .map_err(|e| ProxyError::bad_gateway(e.to_string()))
}

async fn reject(socket: &mut WebSocket, id: &str, error: ProxyError) -> Result<(), ProxyError> {
    write(
        socket,
        tag(id, AxumWsMessage::Text(websocket_proxy_error_body(&error)))?,
    )
    .await
}

pub(super) async fn serve(
    mut socket: WebSocket,
    options: ResponsesWebsocketBridgeOptions,
) -> Result<(), ProxyError> {
    let mut streams = BTreeMap::<String, mpsc::Sender<Frame>>::new();
    let mut jobs = FuturesUnordered::new();
    let (outbound, mut events) = mpsc::channel::<StreamWrite>(4);
    let budget = RequestMemoryBudget::new(options.state.request_body_limits.memory_budget_bytes);
    let result = async {
        loop {
            tokio::select! {
                Some((id, result)) = jobs.next(), if !jobs.is_empty() => {
                    streams.remove(&id);
                    if let Err(error) = result {
                        tracing::debug!(%error,"Responses stream ended");
                    }
                }
                _ = options.state.market_workspace.moves.held(), if jobs.is_empty() => break,
                Some(event) = events.recv() => {
                    write(&mut socket, tag(&event.id, event.frame)?).await?;
                    let _ = event.delivered.send(());
                }
                incoming = socket.next() => {
                    let frame = match incoming {
                        None | Some(Ok(AxumWsMessage::Close(_))) => break,
                        Some(Ok(AxumWsMessage::Ping(bytes))) => {
                            write(&mut socket, AxumWsMessage::Pong(bytes)).await?;
                            continue;
                        }
                        Some(Ok(AxumWsMessage::Pong(_))) => continue,
                        Some(Err(e)) => return Err(ProxyError::bad_gateway(e.to_string())),
                        Some(Ok(frame)) => frame,
                    };
                    let (id, frame) = match route(frame, &budget) {
                        Ok(frame) => frame,
                        Err(error) => {
                            reject(&mut socket, "", error).await?;
                            continue;
                        }
                    };
                    if !streams.contains_key(&id) {
                        if !id.is_empty() && streams.keys().filter(|k| !k.is_empty()).count() >= MAX_NAMED {
                            reject(&mut socket, &id, ProxyError::bad_request("Maximum of 32 named streams reached")).await?;
                            continue;
                        }
                        let guard = if id.is_empty() {
                            None
                        } else {
                            match acquire_responses_downstream_connection() {
                                Ok(g) => Some(g),
                                Err(error) => {
                                    reject(&mut socket, &id, error).await?;
                                    continue;
                                }
                            }
                        };
                        let (sender, inbound) = mpsc::channel(2);
                        let client = ResponsesClient::Stream { id: id.clone(), inbound, outbound: outbound.clone() };
                        let stream_id = id.clone();
                        let bridge = bridge_responses_stream(client, options.clone());
                        jobs.push(async move {
                            let _guard = guard;
                            (stream_id, bridge.await)
                        });
                        streams.insert(id.clone(), sender);
                    }
                    if streams[&id].try_send(frame).is_err() {
                        reject(&mut socket, &id, ProxyError::rate_limited("Responses stream busy", 1)).await?;
                    }
                }
            }
        }
        Ok(())
    }.await;
    // Wake blocked reads and writers and allow active guards to record a
    // disconnect. No child task can outlive the physical connection.
    drop(streams);
    drop(events);
    let _ = tokio::time::timeout(Duration::from_secs(5), async {
        while jobs.next().await.is_some() {}
    })
    .await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codex_key_stream_envelopes_are_local_and_bounded() {
        let budget = RequestMemoryBudget::new(1024 * 1024);
        for mut v in [
            json!({"stream_id":"a.1","type":"response.create"}),
            json!({"type":"response.create","response":{"stream_id":"a.1"}}),
        ] {
            let (id, (frame, _)) = route(AxumWsMessage::Text(v.to_string()), &budget).unwrap();
            assert_eq!(id, "a.1");
            let AxumWsMessage::Text(text) = frame else {
                panic!()
            };
            assert!(!text.contains("stream_id"));
            v["stream_id"] = json!("bad id");
            assert!(route(AxumWsMessage::Text(v.to_string()), &budget).is_err());
        }
        for invalid in [json!(""), json!(null), json!(1), json!("x".repeat(257))] {
            assert!(route(
                AxumWsMessage::Text(json!({"stream_id":invalid}).to_string()),
                &budget
            )
            .is_err());
        }
    }
}
