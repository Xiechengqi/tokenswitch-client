use std::io::Read;
use std::time::Duration;

use axum::http::StatusCode;
use bytes::{Buf, Bytes, BytesMut};
use flate2::bufread::GzDecoder;
use prost::Message;
use serde::Deserialize;

use crate::domain::devin::{self, wire};
use crate::state::{PreparedDevinAccount, ValueAttemptGuard};

use super::super::request_memory::{
    RequestMemoryBudget, RequestMemoryComponent, RequestMemoryReservation,
};
use super::super::ProxyError;
use super::UpstreamRejection;

const HEADER_LEN: usize = 5;
const MAX_WIRE_FRAME: usize = 16 * 1024 * 1024;
const MAX_DECODED_FRAME: usize = 64 * 1024 * 1024;
const MAX_CONNECT_ERROR_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::proxy) enum Disposition {
    #[default]
    Stop,
    NotConnected,
    Unavailable,
    VerifiedEmpty,
    AccountLimit {
        delay: Option<u64>,
        period: Option<&'static str>,
    },
    ModelBusy(u64),
}

#[derive(Debug)]
pub(in crate::proxy) struct Failure {
    pub error: ProxyError,
    pub disposition: Disposition,
}

impl From<ProxyError> for Failure {
    fn from(error: ProxyError) -> Self {
        Self {
            error,
            disposition: Disposition::Stop,
        }
    }
}

impl std::ops::Deref for Failure {
    type Target = ProxyError;
    fn deref(&self) -> &Self::Target {
        &self.error
    }
}

fn retry_seconds(value: &str, now: std::time::SystemTime) -> Option<u64> {
    let value = value.trim();
    let seconds = if value.bytes().all(|c| c.is_ascii_digit()) {
        value.parse().ok()?
    } else {
        let delta = httpdate::parse_http_date(value)
            .ok()?
            .duration_since(now)
            .ok()?;
        delta
            .as_secs()
            .saturating_add(u64::from(delta.subsec_nanos() > 0))
    };
    Some(seconds.clamp(1, devin::MAX_RETRY_SECONDS))
}

fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    retry_seconds(
        headers.get(reqwest::header::RETRY_AFTER)?.to_str().ok()?,
        std::time::SystemTime::now(),
    )
}

fn quota_period(message: &str) -> Option<&'static str> {
    let lower = message.to_ascii_lowercase();
    let contains = |word| {
        lower
            .split(|c: char| !c.is_ascii_alphabetic())
            .any(|w| w == word)
    };
    if !contains("exhausted") || !contains("quota") {
        return None;
    }
    ["weekly", "daily"].into_iter().find(|word| contains(word))
}

fn limited(message: &str, delay: Option<u64>) -> Failure {
    let seconds = delay.unwrap_or(15);
    if is_high_demand(message) {
        let seconds = seconds.min(3600);
        Failure {
            error: ProxyError::rate_limited("Devin model is temporarily busy", seconds),
            disposition: Disposition::ModelBusy(seconds),
        }
    } else {
        Failure {
            error: status_error(StatusCode::TOO_MANY_REQUESTS, delay),
            disposition: Disposition::AccountLimit {
                delay,
                period: quota_period(message),
            },
        }
    }
}

#[derive(Deserialize)]
struct ConnectError {
    code: String,
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
struct Trailer {
    error: Option<ConnectError>,
    #[serde(default)]
    metadata: serde_json::Value,
}

struct RequestTrace {
    request_id: Option<String>,
    sent_trace_id: uuid::Uuid,
}

impl RequestTrace {
    fn new(request_id: Option<&str>) -> Self {
        Self {
            request_id: request_id.map(str::to_owned),
            sent_trace_id: uuid::Uuid::new_v4(),
        }
    }

    fn denial(
        &self,
        status: StatusCode,
        http_status: StatusCode,
        headers: &reqwest::header::HeaderMap,
        error: Option<&ConnectError>,
        retry_after: Option<u64>,
    ) -> Failure {
        let code = error.and_then(|e| match e.code.as_str() {
            "permission_denied" => Some("permission_denied"),
            "unauthenticated" => Some("unauthenticated"),
            _ => None,
        });
        let message = error.map_or("", |e| e.message.as_str());
        let reason = if status == StatusCode::UNAUTHORIZED {
            UpstreamRejection::Unauthenticated
        } else if code == Some("permission_denied") {
            UpstreamRejection::from_permission_message(message)
        } else {
            UpstreamRejection::Forbidden
        };
        let failure = if reason == UpstreamRejection::Forbidden
            && code == Some("permission_denied")
            && (is_high_demand(message) || quota_period(message).is_some())
        {
            limited(message, retry_after)
        } else {
            reason.into_error().into()
        };
        // The Sentry trace we sent is available even for an empty HTTP error.
        // A provider trace is recorded separately and only in a recognized format.
        let upstream_trace_id = upstream_trace_id(headers, message);
        tracing::info!(
            target: "tokenswitch_client::request_audit",
            request_id = self.request_id.as_deref(),
            sent_trace_id = %self.sent_trace_id.simple(),
            upstream_trace_id,
            upstream_http_status = http_status.as_u16(),
            upstream_code = code,
            upstream_message_digest = message_digest(message).as_deref(),
            upstream_message_len = message.trim().len(),
            error_code = failure.error_code(),
            "Devin rejected generation"
        );
        failure
    }
}

/// Devin's denial text can echo the request, so the log carries only a short
/// digest. Equal digests across requests identify the same unclassified reason.
fn message_digest(message: &str) -> Option<String> {
    use sha2::{Digest, Sha256};
    let message = message.trim();
    (!message.is_empty()).then(|| hex::encode(&Sha256::digest(message.as_bytes())[..6]))
}

fn is_high_demand(message: &str) -> bool {
    let message = message.trim_start().to_ascii_lowercase();
    [
        "the model is currently in high demand",
        "we are experiencing high demand",
        "high demand:",
    ]
    .iter()
    .any(|prefix| message.starts_with(prefix))
}

fn upstream_trace_id<'a>(
    headers: &'a reqwest::header::HeaderMap,
    message: &'a str,
) -> Option<&'a str> {
    headers
        .get("x-trace-id")
        .and_then(|v| v.to_str().ok())
        .and_then(valid_trace_id)
        .or_else(|| {
            let (_, trace) = message.trim_end().strip_suffix(')')?.rsplit_once(" (")?;
            let (label, id) = trace.split_once(": ")?;
            if !label.eq_ignore_ascii_case("trace id") {
                return None;
            }
            valid_trace_id(id)
        })
}

fn valid_trace_id(id: &str) -> Option<&str> {
    if !matches!(id.len(), 32 | 36) {
        return None;
    }
    uuid::Uuid::try_parse(id)
        .ok()
        .filter(|v| !v.is_nil())
        .map(|_| id)
}

pub(in crate::proxy) async fn send(
    client: &reqwest::Client,
    account: &PreparedDevinAccount,
    body: Bytes,
    idle_timeout: Duration,
    memory: Option<RequestMemoryBudget>,
    attempt: Option<&ValueAttemptGuard>,
    request_id: Option<&str>,
) -> Result<DevinStream, Failure> {
    let trace = RequestTrace::new(request_id);
    let span = super::random_id().replace('-', "");
    if let Some(attempt) = attempt {
        attempt.mark_sent();
    }
    let deadline = tokio::time::Instant::now() + idle_timeout;
    let mut response = tokio::time::timeout_at(
        deadline,
        client
            .post(format!("{}{}", account.rpc_origin, devin::CHAT_PATH))
            .header(
                reqwest::header::AUTHORIZATION,
                account.session.connect_authorization(),
            )
            .header(reqwest::header::CONTENT_TYPE, "application/connect+proto")
            .header(reqwest::header::ACCEPT, "*/*")
            .header("Connect-Protocol-Version", "1")
            .header("Connect-Accept-Encoding", "gzip")
            .header(
                "Sentry-Trace",
                format!("{}-{}-1", trace.sent_trace_id.simple(), &span[..16]),
            )
            .body(body)
            .send(),
    )
    .await
    .map_err(|_| timeout_error())?
    .map_err(|error| {
        if error.is_connect() {
            if let Some(attempt) = attempt {
                attempt.mark_not_sent();
            }
            Failure {
                error: ProxyError::bad_gateway("Devin upstream connection failed"),
                disposition: Disposition::NotConnected,
            }
        } else {
            ProxyError::bad_gateway("Devin could not start the upstream request").into()
        }
    })?;
    let status = response.status();
    if let Some(attempt) = attempt {
        attempt.mark_upstream_status(status.as_u16());
    }
    if status != StatusCode::OK {
        let retry_after = retry_after(response.headers());
        let denial = matches!(
            status,
            StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED | StatusCode::TOO_MANY_REQUESTS
        );
        let error = if denial || (attempt.is_some() && matches!(status.as_u16(), 400..=499 | 529)) {
            tokio::time::timeout_at(
                deadline,
                read_denial_response(&mut response, memory.as_ref(), attempt),
            )
            .await
            .ok()
            .flatten()
        } else {
            None
        };
        if denial {
            if status == StatusCode::TOO_MANY_REQUESTS {
                return Err(limited(
                    error.as_ref().map_or("", |e| &e.message),
                    retry_after,
                ));
            }
            return Err(trace.denial(
                status,
                status,
                response.headers(),
                error.as_ref(),
                retry_after,
            ));
        }
        return Err(Failure {
            error: status_error(status, retry_after),
            disposition: if status == StatusCode::SERVICE_UNAVAILABLE && retry_after.is_none() {
                Disposition::Unavailable
            } else {
                Disposition::Stop
            },
        });
    }
    if !response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| {
            value
                .trim()
                .eq_ignore_ascii_case("application/connect+proto")
        })
    {
        return Err(ProxyError::bad_gateway("Devin returned an unexpected content type").into());
    }
    Ok(DevinStream {
        trace,
        response,
        idle_timeout,
        memory,
        chunk: Bytes::new(),
        chunk_memory: None,
        ended: false,
        capture: Default::default(),
        native_stop: 0,
    })
}

async fn read_denial_response(
    response: &mut reqwest::Response,
    memory: Option<&RequestMemoryBudget>,
    attempt: Option<&ValueAttemptGuard>,
) -> Option<ConnectError> {
    let json = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .map(str::trim)
        .is_some_and(|mime| {
            mime.eq_ignore_ascii_case("application/json")
                || mime.eq_ignore_ascii_case("application/connect+json")
        });
    if !json && attempt.is_none() {
        return None;
    }
    let _reservation = reserve(
        memory,
        RequestMemoryComponent::TransportPending,
        MAX_CONNECT_ERROR_BYTES,
    )
    .ok()?;
    let body = crate::infra::http::read_response_body_limited(response, MAX_CONNECT_ERROR_BYTES)
        .await
        .ok()?;
    if let Some(guard) = attempt {
        guard
            .release_empty_http_error(response.status().as_u16(), &body)
            .await;
    }
    if !json {
        return None;
    }
    // Unary Connect errors can appear directly or under an error field.
    serde_json::from_slice::<ConnectError>(&body)
        .ok()
        .or_else(|| serde_json::from_slice::<Trailer>(&body).ok()?.error)
}

pub(in crate::proxy) fn encode(
    request: &wire::ChatRequest,
    memory: Option<&RequestMemoryBudget>,
) -> Result<Bytes, ProxyError> {
    let len = request.encoded_len();
    if len > MAX_WIRE_FRAME {
        return Err(ProxyError {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            message: "Devin request exceeds the Connect frame limit".into(),
        });
    }
    let guard = reserve(
        memory,
        RequestMemoryComponent::NormalizedBody,
        len + HEADER_LEN,
    )?;
    let mut bytes = BytesMut::with_capacity(len + HEADER_LEN);
    bytes.extend_from_slice(&[0]);
    bytes.extend_from_slice(&(len as u32).to_be_bytes());
    request
        .encode(&mut bytes)
        .map_err(|error| ProxyError::bad_request(error.to_string()))?;
    let bytes = bytes.freeze();
    Ok(match guard {
        Some(guard) => guard.retain_bytes(bytes),
        None => bytes,
    })
}

pub(in crate::proxy) struct DevinStream {
    trace: RequestTrace,
    response: reqwest::Response,
    idle_timeout: Duration,
    memory: Option<RequestMemoryBudget>,
    chunk: Bytes,
    chunk_memory: Option<RequestMemoryReservation>,
    ended: bool,
    pub(in crate::proxy) capture: crate::debug_capture::Capture,
    pub(in crate::proxy) native_stop: u64,
}

impl DevinStream {
    pub async fn next(
        &mut self,
    ) -> Result<Option<(wire::ChatFrame, Option<RequestMemoryReservation>)>, Failure> {
        if self.ended {
            return Ok(None);
        }
        let mut header = [0; HEADER_LEN];
        self.fill(&mut header).await?;
        let flag = header[0];
        if flag & !3 != 0 {
            return Err(ProxyError::bad_gateway("invalid Devin Connect frame flags").into());
        }
        let length = u32::from_be_bytes(header[1..].try_into().expect("four-byte length")) as usize;
        if length > MAX_WIRE_FRAME {
            return Err(
                ProxyError::bad_gateway("Devin Connect frame exceeded its size limit").into(),
            );
        }
        let wire_memory = reserve(
            self.memory.as_ref(),
            RequestMemoryComponent::TransportPending,
            length,
        )?;
        let mut payload = vec![0; length];
        self.fill(&mut payload).await?;
        let mut payload_memory = wire_memory;
        if flag & 1 != 0 {
            let mut decoded = Vec::new();
            let mut guard = reserve(
                self.memory.as_ref(),
                RequestMemoryComponent::TransportPending,
                0,
            )?;
            let mut inflater = GzDecoder::new(payload.as_slice());
            let mut buf = [0u8; 8192];
            loop {
                let amount = inflater
                    .read(&mut buf)
                    .map_err(|_| ProxyError::bad_gateway("invalid compressed Devin frame"))?;
                if amount == 0 {
                    break;
                }
                let new_len = decoded.len() + amount;
                if new_len > MAX_DECODED_FRAME {
                    return Err(ProxyError::bad_gateway(
                        "decompressed Devin frame exceeded its limit",
                    )
                    .into());
                }
                if new_len > decoded.capacity() {
                    let capacity = new_len
                        .max(decoded.capacity().saturating_mul(2))
                        .min(MAX_DECODED_FRAME);
                    resize(guard.as_ref(), capacity)?;
                    decoded.reserve_exact(capacity - decoded.len());
                }
                decoded.extend_from_slice(&buf[..amount]);
            }
            if !inflater.get_ref().is_empty() {
                return Err(ProxyError::bad_gateway(
                    "unexpected bytes after compressed Devin frame",
                )
                .into());
            }
            payload = decoded;
            std::mem::swap(&mut guard, &mut payload_memory);
        }
        if flag & 2 != 0 {
            if !self.chunk.is_empty() || self.read_chunk().await?.is_some() {
                return Err(ProxyError::bad_gateway(
                    "Devin emitted data after its Connect trailer",
                )
                .into());
            }
            // Even a failure trailer is authoritative only at clean HTTP EOF.
            validate_trailer(&payload, &self.trace, self.response.headers())?;
            if self.capture.enabled() {
                self.capture
                    .event("trailer", serde_json::json!({"valid":true,"eof":true}));
            }
            self.ended = true;
            return Ok(None);
        }
        let memory = reserve(
            self.memory.as_ref(),
            RequestMemoryComponent::NormalizedEvent,
            payload.len().saturating_mul(8).saturating_add(1024),
        )?;
        // Decode from owned Bytes so deltas can borrow slices of the same frame allocation.
        let frame = wire::ChatFrame::decode(Bytes::from(payload))
            .map_err(|_| ProxyError::bad_gateway("invalid Devin protobuf frame"))?;
        if self.capture.enabled() {
            if frame.stop != 0 {
                self.native_stop = frame.stop;
            }
            self.capture.event("response-decoded",serde_json::json!({"flag":flag,"length":length,"stop":frame.stop,
                "textBytes":frame.text.iter().map(|b|b.len()).sum::<usize>(),
                "calls":frame.calls.iter().map(|c|serde_json::json!({"id":c.id,"name":c.name,"argumentBytes":c.arguments.len()})).collect::<Vec<_>>(),
                "usage":!frame.usage.is_empty()}));
        }
        drop(payload_memory);
        Ok(Some((frame, memory)))
    }

    async fn fill(&mut self, mut output: &mut [u8]) -> Result<(), ProxyError> {
        while !output.is_empty() {
            if self.chunk.is_empty() {
                self.chunk_memory = None;
                self.chunk = self.read_chunk().await?.ok_or_else(|| {
                    ProxyError::bad_gateway("Devin stream ended without a complete Connect trailer")
                })?;
                self.chunk_memory = reserve(
                    self.memory.as_ref(),
                    RequestMemoryComponent::TransportPending,
                    self.chunk.len(),
                )?;
            }
            let size = output.len().min(self.chunk.len());
            output[..size].copy_from_slice(&self.chunk[..size]);
            self.chunk.advance(size);
            output = &mut output[size..];
        }
        Ok(())
    }

    async fn read_chunk(&mut self) -> Result<Option<Bytes>, ProxyError> {
        let deadline = tokio::time::Instant::now() + self.idle_timeout;
        loop {
            let chunk = tokio::time::timeout_at(deadline, self.response.chunk())
                .await
                .map_err(|_| timeout_error())?
                .map_err(|_| ProxyError::bad_gateway("Devin stream read failed"))?;
            if self.capture.wire() {
                if let Some(b) = &chunk {
                    self.capture.chunk("response-frames", b)
                }
            }
            if chunk.as_ref().is_none_or(|bytes| !bytes.is_empty()) {
                return Ok(chunk);
            }
            // A ready empty DATA frame can win against the timeout without advancing the stream.
            if tokio::time::Instant::now() >= deadline {
                return Err(timeout_error());
            }
        }
    }
}

fn validate_trailer(
    payload: &[u8],
    trace: &RequestTrace,
    headers: &reqwest::header::HeaderMap,
) -> Result<(), Failure> {
    if payload.is_empty() {
        return Ok(());
    }
    if payload.len() > MAX_CONNECT_ERROR_BYTES {
        return Err(
            ProxyError::bad_gateway("Devin Connect trailer exceeded its size limit").into(),
        );
    }
    let trailer = serde_json::from_slice::<Trailer>(payload)
        .map_err(|_| ProxyError::bad_gateway("invalid Devin Connect trailer"))?;
    let Some(error) = trailer.error else {
        return Ok(());
    };
    let delay = retry_after(headers).or_else(|| {
        let (_, values) = trailer
            .metadata
            .as_object()?
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("retry-after"))?;
        let value = values.as_array()?.first()?.as_str()?;
        retry_seconds(value, std::time::SystemTime::now())
    });
    let lower = error.message.to_ascii_lowercase();
    let status = match error.code.as_str() {
        "unauthenticated" => StatusCode::UNAUTHORIZED,
        "permission_denied" => StatusCode::FORBIDDEN,
        "resource_exhausted" => StatusCode::TOO_MANY_REQUESTS,
        "failed_precondition"
            if lower
                .split(|c: char| !c.is_ascii_alphabetic())
                .any(|word| matches!(word, "quota" | "credit" | "credits" | "acu" | "acus")) =>
        {
            StatusCode::TOO_MANY_REQUESTS
        }
        "invalid_argument" if lower.contains("internal error") => StatusCode::BAD_GATEWAY,
        "invalid_argument" | "failed_precondition" => StatusCode::BAD_REQUEST,
        "deadline_exceeded" => StatusCode::GATEWAY_TIMEOUT,
        "unavailable" => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::BAD_GATEWAY,
    };
    if matches!(status, StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED) {
        return Err(trace.denial(status, StatusCode::OK, headers, Some(&error), delay));
    }
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Err(limited(&error.message, delay));
    }
    Err(Failure {
        error: status_error(status, delay),
        disposition: if status == StatusCode::SERVICE_UNAVAILABLE && delay.is_none() {
            Disposition::Unavailable
        } else {
            Disposition::Stop
        },
    })
}

fn timeout_error() -> ProxyError {
    ProxyError {
        status: StatusCode::GATEWAY_TIMEOUT,
        message: "Devin upstream timed out".into(),
    }
}

pub(super) fn status_error(status: StatusCode, retry_after: Option<u64>) -> ProxyError {
    match status {
        StatusCode::TOO_MANY_REQUESTS => ProxyError::rate_limited(
            "Devin reported a rate or usage limit",
            retry_after.unwrap_or(15),
        ),
        StatusCode::BAD_REQUEST | StatusCode::PAYMENT_REQUIRED => ProxyError {
            status,
            message: "Devin rejected the request or selected model".into(),
        },
        StatusCode::GATEWAY_TIMEOUT => timeout_error(),
        StatusCode::SERVICE_UNAVAILABLE => ProxyError {
            status,
            message: "Devin upstream is unavailable".into(),
        },
        _ => ProxyError::bad_gateway("Devin upstream request failed"),
    }
}

pub(in crate::proxy) fn reserve(
    memory: Option<&RequestMemoryBudget>,
    component: RequestMemoryComponent,
    bytes: usize,
) -> Result<Option<RequestMemoryReservation>, ProxyError> {
    memory
        .map(|budget| {
            budget
                .reserve(component, bytes)
                .map_err(|error| error.into_proxy_error())
        })
        .transpose()
}

pub(in crate::proxy) fn resize(
    memory: Option<&RequestMemoryReservation>,
    bytes: usize,
) -> Result<(), ProxyError> {
    if let Some(memory) = memory {
        memory
            .resize(bytes)
            .map_err(|error| error.into_proxy_error())?;
    }
    Ok(())
}

/// A synthetic HTTP body, consumed by the production Connect decoder, without a socket.
pub(in crate::proxy) fn replay_stream(chunks: Vec<Bytes>) -> DevinStream {
    let body = reqwest::Body::wrap_stream(futures_util::stream::iter(
        chunks.into_iter().map(Ok::<_, std::io::Error>),
    ));
    DevinStream {
        trace: RequestTrace::new(None),
        response: reqwest::Response::from(http::Response::new(body)),
        idle_timeout: Duration::from_secs(5),
        memory: None,
        chunk: Bytes::new(),
        chunk_memory: None,
        ended: false,
        capture: Default::default(),
        native_stop: 0,
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::future::ready;
    use std::sync::Mutex;

    use futures_util::{stream, StreamExt};
    use http_body::{Body, Frame};
    use http_body_util::{Full, StreamBody};
    use hyper::server::conn::http2;
    use hyper::service::service_fn;
    use hyper_util::rt::{TokioExecutor, TokioIo};
    use tokio::net::TcpListener;

    use super::*;

    const TRAILER: Bytes = Bytes::from_static(b"\x02\0\0\0\x02{}");

    async fn http2_response<B>(body: B) -> reqwest::Response
    where
        B: Body<Data = Bytes> + Send + 'static,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let body = Mutex::new(Some(body));
            let service = service_fn(move |_| {
                let body = body.lock().unwrap().take().unwrap();
                ready(Ok::<_, Infallible>(hyper::Response::new(body)))
            });
            let _ = http2::Builder::new(TokioExecutor::new())
                .serve_connection(TokioIo::new(socket), service)
                .await;
        });
        let response = crate::infra::http::direct_client_builder()
            .http2_prior_knowledge()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
            .get(url)
            .send()
            .await
            .unwrap();
        assert_eq!(response.version(), reqwest::Version::HTTP_2);
        response
    }

    fn chunks(data: Vec<Bytes>) -> impl Body<Data = Bytes, Error = Infallible> + Send {
        StreamBody::new(stream::iter(
            data.into_iter().map(|data| Ok(Frame::data(data))),
        ))
    }

    fn connect_frame(flag: u8, payload: &[u8]) -> Bytes {
        let mut frame = BytesMut::with_capacity(HEADER_LEN + payload.len());
        frame.extend_from_slice(&[flag]);
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(payload);
        frame.freeze()
    }

    fn devin_stream(response: reqwest::Response) -> DevinStream {
        DevinStream {
            trace: RequestTrace::new(None),
            response,
            idle_timeout: Duration::from_secs(2),
            memory: None,
            chunk: Bytes::new(),
            chunk_memory: None,
            ended: false,
            capture: Default::default(),
            native_stop: 0,
        }
    }

    #[test]
    fn devin_backoff_honors_seconds_dates_and_connect_metadata() {
        assert_eq!(quota_period("Weekly usage quota exhausted"), Some("weekly"));
        assert_eq!(quota_period("daily quota exhausted"), Some("daily"));
        assert_eq!(quota_period("daily high demand"), None);
        let now = std::time::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        assert_eq!(retry_seconds("0", now), Some(1));
        assert_eq!(
            retry_seconds("99999999", now),
            Some(devin::MAX_RETRY_SECONDS)
        );
        assert_eq!(
            retry_seconds(
                &httpdate::fmt_http_date(now + Duration::from_secs(200)),
                now
            ),
            Some(200)
        );
        assert_eq!(retry_seconds("-1", now), None);
        assert_eq!(
            retry_seconds(&httpdate::fmt_http_date(now - Duration::from_secs(1)), now),
            None
        );
        let trace = RequestTrace::new(None);
        for (body, disposition) in [
            (
                r#"{"error":{"code":"resource_exhausted","message":"quota"},"metadata":{"Retry-After":["3601"]}}"#,
                Disposition::AccountLimit {
                    delay: Some(3601),
                    period: None,
                },
            ),
            (
                r#"{"error":{"code":"permission_denied","message":"The model is currently in high demand"}}"#,
                Disposition::ModelBusy(15),
            ),
            (
                r#"{"error":{"code":"unavailable"}}"#,
                Disposition::Unavailable,
            ),
            (
                r#"{"error":{"code":"permission_denied","message":"echo: high demand"}}"#,
                Disposition::Stop,
            ),
        ] {
            assert_eq!(
                validate_trailer(body.as_bytes(), &trace, &Default::default())
                    .unwrap_err()
                    .disposition,
                disposition
            );
        }
    }

    #[test]
    fn devin_denials_only_log_valid_trace_ids_and_classify_known_reasons() {
        let id = "196e8314fdb144e7aebebb85bc85533e";
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-trace-id", "fixture-header-secret".parse().unwrap());
        assert_eq!(
            upstream_trace_id(&headers, &format!("failed (trace ID: {id})")),
            Some(id)
        );
        for message in [
            "fixture-body-secret",
            "failed (trace ID: fixture-body-secret)",
            "failed (trace ID: 00000000000000000000000000000000)",
            "failed (trace ID: 196e8314fdb144e7aebebb85bc85533e) extra",
        ] {
            assert_eq!(upstream_trace_id(&headers, message), None);
        }
        headers.insert(
            "x-trace-id",
            "c18d5dbe-e214-4bf2-8d3f-4a17890ee84f".parse().unwrap(),
        );
        assert_eq!(
            upstream_trace_id(&headers, "fixture-body-secret"),
            Some("c18d5dbe-e214-4bf2-8d3f-4a17890ee84f")
        );
        assert_eq!(message_digest(" \n"), None);
        let digest = message_digest("fixture-body-secret").unwrap();
        assert_eq!(digest.len(), 12);
        assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(message_digest(" fixture-body-secret\n"), Some(digest));
        assert_ne!(
            message_digest("fixture-body-other"),
            message_digest("fixture-body-secret")
        );
        let trace = RequestTrace::new(None);
        for (code, message, expected) in [
            (
                "permission_denied",
                "We are experiencing high demand. Please try again later.",
                "tokenswitch_rate_limited",
            ),
            (
                "permission_denied",
                "Model access is not allowed for this account.",
                "tokenswitch_devin_model_access_denied",
            ),
            (
                "permission_denied",
                "echo: high demand",
                "tokenswitch_devin_upstream_forbidden",
            ),
            (
                "fixture-code-secret",
                "Your request was blocked by our content policy.",
                "tokenswitch_devin_upstream_forbidden",
            ),
        ] {
            let error = ConnectError {
                code: code.into(),
                message: message.into(),
            };
            for http_status in [StatusCode::OK, StatusCode::FORBIDDEN] {
                let failure = trace.denial(
                    StatusCode::FORBIDDEN,
                    http_status,
                    &headers,
                    Some(&error),
                    Some(12),
                );
                assert_eq!(failure.error_code(), expected);
                if failure.status == StatusCode::TOO_MANY_REQUESTS {
                    assert_eq!(failure.retry_after_seconds(), Some(12));
                }
            }
        }
    }

    #[tokio::test]
    async fn devin_connect_trailer_allows_empty_http2_data_before_eof() {
        // A streaming Hyper body sends an empty DATA frame to finish HTTP/2.
        let mut raw = http2_response(chunks(vec![TRAILER])).await;
        assert_eq!(raw.chunk().await.unwrap(), Some(TRAILER));
        assert_eq!(raw.chunk().await.unwrap(), Some(Bytes::new()));
        assert_eq!(raw.chunk().await.unwrap(), None);

        for response in [
            http2_response(Full::new(TRAILER)).await,
            http2_response(chunks(vec![TRAILER])).await,
            http2_response(chunks(vec![TRAILER, Bytes::new(), Bytes::new()])).await,
        ] {
            let mut stream = devin_stream(response);
            assert!(stream.next().await.unwrap().is_none());
            assert!(stream.ended);
        }
    }

    #[tokio::test]
    async fn devin_connect_reads_split_frames_across_empty_http2_data() {
        let text = Bytes::from_static(b"hello");
        let frame = connect_frame(
            0,
            &wire::ChatFrame {
                text: vec![text.clone()],
                ..Default::default()
            }
            .encode_to_vec(),
        );
        let response = http2_response(chunks(vec![
            frame.slice(..3),
            Bytes::new(),
            frame.slice(3..6),
            Bytes::new(),
            frame.slice(6..),
            TRAILER,
        ]))
        .await;
        let mut stream = devin_stream(response);
        let (frame, _) = stream.next().await.unwrap().unwrap();
        assert_eq!(frame.text, [text]);
        assert!(stream.next().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn devin_connect_rejects_nonempty_data_after_trailer() {
        let mut combined = BytesMut::from(TRAILER.as_ref());
        combined.extend_from_slice(b"junk");
        for data in [
            vec![combined.freeze()],
            vec![TRAILER, Bytes::new(), Bytes::from_static(b"junk")],
        ] {
            let mut stream = devin_stream(http2_response(chunks(data)).await);
            let error = stream.next().await.err().unwrap();
            assert_eq!(error.status, StatusCode::BAD_GATEWAY);
            assert!(
                error
                    .message
                    .ends_with("Devin emitted data after its Connect trailer"),
                "{error:?}"
            );
            assert!(!stream.ended);
        }
    }

    #[tokio::test]
    async fn devin_connect_rejects_http2_read_failure_after_empty_data() {
        let (reset, allow_reset) = tokio::sync::oneshot::channel();
        let frames = stream::iter([Ok(Frame::data(TRAILER)), Ok(Frame::data(Bytes::new()))]).chain(
            stream::once(async move {
                allow_reset.await.unwrap();
                Err(std::io::Error::other("fixture stream reset"))
            }),
        );
        let mut stream = devin_stream(http2_response(StreamBody::new(frames)).await);
        // Let the trailer reach the client before the server resets the HTTP/2 stream.
        stream.chunk = stream.response.chunk().await.unwrap().unwrap();
        assert_eq!(stream.chunk, TRAILER);
        let mut read = std::pin::pin!(stream.next());
        assert!(futures_util::poll!(read.as_mut()).is_pending());
        reset.send(()).unwrap();
        let error = read.await.err().unwrap();
        assert_eq!(error.status, StatusCode::BAD_GATEWAY);
        assert!(
            error.message.ends_with("Devin stream read failed"),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn devin_empty_http2_data_does_not_extend_idle_timeout() {
        let empty_frames = stream::unfold(10, |remaining| async move {
            if remaining == 0 {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
            Some((Ok(Frame::data(Bytes::new())), remaining - 1))
        });
        let frames = stream::iter([Ok::<_, Infallible>(Frame::data(TRAILER))]).chain(empty_frames);
        let mut stream = devin_stream(http2_response(StreamBody::new(frames)).await);
        stream.idle_timeout = Duration::from_millis(120);
        let error = stream.next().await.err().unwrap();
        assert_eq!(error.status, StatusCode::GATEWAY_TIMEOUT);
        assert!(!stream.ended);
    }

    #[tokio::test]
    async fn devin_connect_requires_a_valid_success_trailer() {
        for (body, status) in [
            (connect_frame(2, b"{"), StatusCode::BAD_GATEWAY),
            (
                connect_frame(2, br#"{"error":{"code":"unauthenticated"}}"#),
                StatusCode::UNAUTHORIZED,
            ),
            (
                connect_frame(2, br#"{"error":{"code":"resource_exhausted"}}"#),
                StatusCode::TOO_MANY_REQUESTS,
            ),
            (TRAILER.slice(..6), StatusCode::BAD_GATEWAY),
        ] {
            let mut stream = devin_stream(http2_response(Full::new(body)).await);
            let error = stream.next().await.err().unwrap();
            assert_eq!(error.status, status);
            assert!(!stream.ended);
        }
    }
}
