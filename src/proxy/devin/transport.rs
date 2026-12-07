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

const HEADER_LEN: usize = 5;
const MAX_WIRE_FRAME: usize = 16 * 1024 * 1024;
const MAX_DECODED_FRAME: usize = 64 * 1024 * 1024;

pub(in crate::proxy) async fn send(
    client: &reqwest::Client,
    account: &PreparedDevinAccount,
    body: Bytes,
    idle_timeout: Duration,
    memory: Option<RequestMemoryBudget>,
    attempt: Option<&ValueAttemptGuard>,
) -> Result<DevinStream, ProxyError> {
    let trace = super::random_id().replace('-', "");
    let span = super::random_id().replace('-', "");
    if let Some(attempt) = attempt {
        attempt.mark_sent();
    }
    let response = tokio::time::timeout(
        idle_timeout,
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
            .header("Sentry-Trace", format!("{trace}-{}-1", &span[..16]))
            .body(body)
            .send(),
    )
    .await
    .map_err(|_| timeout_error())?
    .map_err(|error| {
        ProxyError::bad_gateway(if error.is_connect() {
            if let Some(attempt) = attempt {
                attempt.mark_not_sent();
            }
            "Devin upstream connection failed"
        } else {
            "Devin could not start the upstream request"
        })
    })?;
    let status = response.status();
    if let Some(attempt) = attempt {
        attempt.mark_upstream_status(status.as_u16());
    }
    if status != StatusCode::OK {
        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok());
        return Err(status_error(status, retry_after));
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
        return Err(ProxyError::bad_gateway(
            "Devin returned an unexpected content type",
        ));
    }
    Ok(DevinStream {
        response,
        idle_timeout,
        memory,
        chunk: Bytes::new(),
        chunk_memory: None,
        ended: false,
    })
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
    response: reqwest::Response,
    idle_timeout: Duration,
    memory: Option<RequestMemoryBudget>,
    chunk: Bytes,
    chunk_memory: Option<RequestMemoryReservation>,
    ended: bool,
}

impl DevinStream {
    pub async fn next(
        &mut self,
    ) -> Result<Option<(wire::ChatFrame, Option<RequestMemoryReservation>)>, ProxyError> {
        if self.ended {
            return Ok(None);
        }
        let mut header = [0; HEADER_LEN];
        self.fill(&mut header).await?;
        let flag = header[0];
        if flag & !3 != 0 {
            return Err(ProxyError::bad_gateway("invalid Devin Connect frame flags"));
        }
        let length = u32::from_be_bytes(header[1..].try_into().expect("four-byte length")) as usize;
        if length > MAX_WIRE_FRAME {
            return Err(ProxyError::bad_gateway(
                "Devin Connect frame exceeded its size limit",
            ));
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
                    ));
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
                ));
            }
            payload = decoded;
            std::mem::swap(&mut guard, &mut payload_memory);
        }
        if flag & 2 != 0 {
            validate_trailer(&payload)?;
            if !self.chunk.is_empty() || self.read_chunk().await?.is_some() {
                return Err(ProxyError::bad_gateway(
                    "Devin emitted data after its Connect trailer",
                ));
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
        tokio::time::timeout(self.idle_timeout, self.response.chunk())
            .await
            .map_err(|_| timeout_error())?
            .map_err(|_| ProxyError::bad_gateway("Devin stream read failed"))
    }
}

fn validate_trailer(payload: &[u8]) -> Result<(), ProxyError> {
    #[derive(Deserialize)]
    struct Trailer {
        error: Option<ConnectError>,
    }
    #[derive(Deserialize)]
    struct ConnectError {
        code: String,
        #[serde(default)]
        message: String,
    }
    if payload.is_empty() {
        return Ok(());
    }
    if payload.len() > 64 * 1024 {
        return Err(ProxyError::bad_gateway(
            "Devin Connect trailer exceeded its size limit",
        ));
    }
    let trailer = serde_json::from_slice::<Trailer>(payload)
        .map_err(|_| ProxyError::bad_gateway("invalid Devin Connect trailer"))?;
    let Some(error) = trailer.error else {
        return Ok(());
    };
    let lower = error.message.to_ascii_lowercase();
    let status = match error.code.as_str() {
        "unauthenticated" => StatusCode::UNAUTHORIZED,
        "permission_denied" if lower.contains("high demand") => StatusCode::TOO_MANY_REQUESTS,
        "permission_denied" => StatusCode::FORBIDDEN,
        "resource_exhausted" => StatusCode::TOO_MANY_REQUESTS,
        "failed_precondition"
            if ["quota", "credit", "acu", "exhausted"]
                .iter()
                .any(|word| lower.contains(word)) =>
        {
            StatusCode::TOO_MANY_REQUESTS
        }
        "invalid_argument" if lower.contains("internal error") => StatusCode::BAD_GATEWAY,
        "invalid_argument" | "failed_precondition" => StatusCode::BAD_REQUEST,
        "deadline_exceeded" => StatusCode::GATEWAY_TIMEOUT,
        "unavailable" => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::BAD_GATEWAY,
    };
    Err(status_error(status, None))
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
        StatusCode::UNAUTHORIZED => ProxyError {
            status,
            message: "Devin session was rejected; authorize the account again".into(),
        },
        StatusCode::BAD_REQUEST | StatusCode::FORBIDDEN | StatusCode::PAYMENT_REQUIRED => {
            ProxyError {
                status,
                message: "Devin rejected the request or selected model".into(),
            }
        }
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
