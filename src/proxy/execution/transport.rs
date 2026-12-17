use super::super::request_memory::RequestMemoryReservation;
use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, oneshot};

pub(in crate::proxy) struct StreamWrite {
    pub id: String,
    pub frame: Message,
    pub delivered: oneshot::Sender<()>,
}

/// A bridge only sees its own messages. Delivery is committed after the
/// physical socket accepts the write, never merely on queue insertion.
pub(in crate::proxy) enum ResponsesClient {
    Socket(Box<WebSocket>),
    Stream {
        id: String,
        inbound: mpsc::Receiver<(Message, RequestMemoryReservation)>,
        outbound: mpsc::Sender<StreamWrite>,
    },
}

impl ResponsesClient {
    pub(in crate::proxy) async fn next(&mut self) -> Option<Result<Message, axum::Error>> {
        match self {
            Self::Socket(socket) => socket.next().await,
            Self::Stream { inbound, .. } => {
                let (frame, _reservation) = inbound.recv().await?;
                // A physical disconnect closes every sender at once. Discard
                // queued generations instead of starting them during shutdown.
                (!inbound.is_closed()).then_some(Ok(frame))
            }
        }
    }
    pub(in crate::proxy) async fn close(&mut self) -> Result<(), axum::Error> {
        match self {
            Self::Socket(socket) => socket.close().await,
            Self::Stream { inbound, .. } => {
                inbound.close();
                Ok(())
            }
        }
    }
    pub(in crate::proxy) async fn send(&mut self, frame: Message) -> Result<(), axum::Error> {
        match self {
            Self::Socket(socket) => socket.send(frame).await,
            Self::Stream { id, outbound, .. } => {
                if matches!(frame, Message::Close(_)) {
                    return Ok(());
                }
                let (delivered, ack) = oneshot::channel();
                outbound
                    .send(StreamWrite {
                        id: id.clone(),
                        frame,
                        delivered,
                    })
                    .await
                    .map_err(|_| axum::Error::new("downstream closed"))?;
                ack.await.map_err(axum::Error::new)
            }
        }
    }
}

use super::super::ProxyError;

pub(in crate::proxy) enum DownstreamWait<T> {
    Ready(T),
    DownstreamClosed,
}

/// Await a network/backoff future without losing downstream cancellation or
/// WebSocket ping/pong liveness. A second request on the same in-flight turn
/// is rejected explicitly instead of being queued behind an opaque operation.
pub(in crate::proxy) async fn wait_with_downstream_cancellation<T>(
    downstream: &mut ResponsesClient,
    future: impl std::future::Future<Output = T>,
    control_error: impl Fn(&Message) -> Option<String>,
) -> Result<DownstreamWait<T>, ProxyError> {
    tokio::pin!(future);
    loop {
        tokio::select! {
            value = &mut future => return Ok(DownstreamWait::Ready(value)),
            downstream_message = downstream.next() => {
                let Some(message) = downstream_message else {
                    return Ok(DownstreamWait::DownstreamClosed);
                };
                let Ok(message) = message else {
                    return Ok(DownstreamWait::DownstreamClosed);
                };
                match message {
                    Message::Close(_) => return Ok(DownstreamWait::DownstreamClosed),
                    Message::Ping(bytes) => {
                        if downstream.send(Message::Pong(bytes)).await.is_err() {
                            return Ok(DownstreamWait::DownstreamClosed);
                        }
                    }
                    Message::Pong(_) => {}
                    Message::Text(_) | Message::Binary(_) => {
                        if let Some(error_body) = control_error(&message) {
                            if downstream.send(Message::Text(error_body)).await.is_err() {
                                return Ok(DownstreamWait::DownstreamClosed);
                            }
                            continue;
                        }
                        return Err(ProxyError::bad_request(
                            "responses websocket received a request while HTTP fallback was in flight",
                        ));
                    }
                }
            }
        }
    }
}
