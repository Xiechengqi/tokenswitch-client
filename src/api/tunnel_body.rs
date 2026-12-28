//! Read authenticated Router uploads. A slow, progressing transfer has a
//! separate budget from an idle peer. Neither may hold admission indefinitely.
use axum::{
    body::{Body, Bytes},
    http::{header, HeaderMap, StatusCode},
};
use futures_util::StreamExt;
use std::time::Duration;
use tokio::time::{timeout_at, Instant};

#[derive(Clone, Copy)]
pub(super) struct Advertise;

pub(super) const CAPABILITY: &str = "x-tokenswitch-internal-tunnel-body";
pub(super) const ZSTD: &str = "zstd-v1";
const IDLE: Duration = Duration::from_secs(30);
const MIN_TOTAL: Duration = Duration::from_secs(120);
const MAX_COMPRESSIBLE: usize = 10 * 1024 * 1024;

#[derive(Debug, PartialEq)]
pub(super) enum Failure {
    FirstByte,
    Idle,
    Total,
    Read,
    Size,
    Encoding,
}

impl Failure {
    pub(super) fn code(&self) -> &'static str {
        match self {
            Self::FirstByte => "request_body_first_byte_timeout",
            Self::Idle => "request_body_idle_timeout",
            Self::Total => "request_body_timeout",
            Self::Read => "request_body_read_error",
            Self::Size => "request_body_too_large",
            Self::Encoding => "invalid_tunnel_encoding",
        }
    }

    pub(super) fn status(&self) -> StatusCode {
        match self {
            Self::FirstByte | Self::Idle | Self::Total => StatusCode::REQUEST_TIMEOUT,
            Self::Read | Self::Encoding => StatusCode::BAD_REQUEST,
            Self::Size => StatusCode::PAYLOAD_TOO_LARGE,
        }
    }
}

fn decompress(frame: &[u8], size: usize) -> Result<Bytes, Failure> {
    if size > MAX_COMPRESSIBLE
        || frame.len() >= size
        || zstd::zstd_safe::get_frame_content_size(frame)
            .ok()
            .flatten()
            != Some(size as u64)
        || zstd::zstd_safe::find_frame_compressed_size(frame).ok() != Some(frame.len())
    {
        return Err(Failure::Encoding);
    }
    let decoded = zstd::bulk::decompress(frame, size).map_err(|_| Failure::Encoding)?;
    if decoded.len() != size {
        return Err(Failure::Encoding);
    }
    Ok(decoded.into())
}

async fn collect(
    body: Body,
    limit: usize,
    declared: Option<usize>,
    start: Instant,
    total: Duration,
    idle_limit: Duration,
    received: &mut usize,
) -> Result<Bytes, Failure> {
    let hard = start + total;
    let mut idle = start + idle_limit;
    let mut stream = body.into_data_stream();
    let mut first = None;
    let mut data = Vec::new();
    loop {
        // Explicitly check the deadline even for an always-ready stream of
        // empty frames. Empty frames never renew the idle budget.
        let end = hard.min(idle);
        let item = if Instant::now() >= end {
            None
        } else {
            timeout_at(end, stream.next()).await.ok()
        };
        let item = item.ok_or(if hard <= idle {
            Failure::Total
        } else if *received == 0 {
            Failure::FirstByte
        } else {
            Failure::Idle
        })?;
        let Some(chunk) = item else { break };
        let chunk = chunk.map_err(|_| Failure::Read)?;
        if chunk.is_empty() {
            continue;
        }
        *received = received.saturating_add(chunk.len());
        if *received > limit {
            return Err(Failure::Size);
        }
        if declared.is_some_and(|n| *received > n) {
            return Err(Failure::Read);
        }
        idle = Instant::now() + idle_limit;
        if data.is_empty() && first.is_none() {
            first = Some(chunk);
            continue;
        }
        // Keep a single frame zero-copy. For fragmented uploads, cap
        // geometric growth at the admitted wire size.
        let maximum = declared.unwrap_or(limit);
        if *received > data.capacity() {
            let target = (*received)
                .max(data.capacity().saturating_mul(2))
                .min(maximum);
            data.try_reserve_exact(target - data.len())
                .map_err(|_| Failure::Read)?;
        }
        if let Some(previous) = first.take() {
            data.extend_from_slice(&previous);
        }
        data.extend_from_slice(&chunk);
    }
    if declared.is_some_and(|n| *received != n) {
        return Err(Failure::Read);
    }
    Ok(first.unwrap_or_else(|| data.into()))
}

pub(super) async fn read(
    body: Body,
    headers: &mut HeaderMap,
    limit: usize,
    share: bool,
    original_size: Option<usize>,
    permit: Option<std::sync::Arc<crate::infra::resources::Permit>>,
) -> Result<Bytes, Failure> {
    let start = Instant::now();
    let mut received = 0;
    let legacy = Duration::from_secs(
        15 + 2
            * (limit / crate::infra::resources::MIB)
                .saturating_sub(1)
                .min(120) as u64,
    );
    let total = if share && limit > 0 {
        legacy.max(MIN_TOTAL)
    } else {
        legacy
    };
    let result = async {
        let declared = headers
            .get(header::CONTENT_LENGTH)
            .map(|v| {
                v.to_str()
                    .ok()
                    .and_then(|s| s.parse::<usize>().ok())
                    .ok_or(Failure::Read)
            })
            .transpose()?;
        if declared.is_some_and(|n| n > limit) || original_size.is_some_and(|n| n > limit) {
            return Err(Failure::Size);
        }
        if let Some(size) = original_size {
            if !share
                || headers.contains_key(header::CONTENT_ENCODING)
                || size > MAX_COMPRESSIBLE
                || declared.is_none_or(|n| n >= size)
            {
                return Err(Failure::Encoding);
            }
        }
        let idle_limit = if share { IDLE } else { total };
        let data = collect(
            body,
            limit,
            declared,
            start,
            total,
            idle_limit,
            &mut received,
        )
        .await?;
        let Some(size) = original_size else {
            return Ok(data);
        };
        let decoded = tokio::task::spawn_blocking(move || {
            let _hold = permit;
            decompress(&data, size)
        })
        .await
        .map_err(|_| Failure::Encoding)??;
        headers.insert(header::CONTENT_LENGTH, size.into());
        Ok(decoded)
    }
    .await;
    let elapsed = start.elapsed();
    let outcome = result.as_ref().err().map_or("complete", Failure::code);
    let encoding = if original_size.is_some() {
        "zstd"
    } else {
        "identity"
    };
    metrics::histogram!("tokenswitch_tunnel_upload_seconds", "outcome" => outcome, "encoding" => encoding).record(elapsed.as_secs_f64());
    metrics::counter!("tokenswitch_tunnel_upload_bytes_total", "encoding" => encoding)
        .increment(received as u64);
    if result.is_err() || elapsed >= Duration::from_secs(10) {
        tracing::warn!(
            outcome,
            encoding,
            received,
            elapsed_ms = elapsed.as_millis(),
            bytes_per_second = (received as u128 * 1000) / elapsed.as_millis().max(1),
            "router ingress upload"
        );
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spaced(count: usize, delay: u64, empty: bool) -> Body {
        Body::from_stream(async_stream::stream! {
            for i in 0..count {
                tokio::time::sleep(Duration::from_secs(delay)).await;
                yield Ok::<_,std::io::Error>(if empty && i > 0 {Bytes::new()} else {Bytes::from_static(b"123")});
            }
        })
    }

    async fn upload(body: Body) -> Result<Bytes, Failure> {
        read(body, &mut HeaderMap::new(), 1024, true, None, None).await
    }

    #[tokio::test(start_paused = true)]
    async fn progressing_share_upload_outlives_old_deadline_but_never_hard_cap() {
        assert_eq!(upload(spaced(4, 20, false)).await.unwrap().len(), 12);
        assert_eq!(upload(spaced(10, 20, false)).await, Err(Failure::Total));
        assert_eq!(upload(spaced(1, 31, false)).await, Err(Failure::FirstByte));
        assert_eq!(upload(spaced(6, 10, true)).await, Err(Failure::Idle));
    }

    #[tokio::test]
    async fn only_an_actual_overflow_is_a_413() {
        let broken = futures_util::stream::iter([Err::<Bytes, _>(std::io::Error::from(
            std::io::ErrorKind::BrokenPipe,
        ))]);
        assert_eq!(upload(Body::from_stream(broken)).await, Err(Failure::Read));
        assert_eq!(Failure::Read.status(), StatusCode::BAD_REQUEST);
        assert_eq!(upload(Body::from(vec![1; 1025])).await, Err(Failure::Size));
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_LENGTH, "5".parse().unwrap());
        assert_eq!(
            read(Body::from("foo"), &mut headers, 1024, true, None, None).await,
            Err(Failure::Read)
        );
    }

    #[tokio::test]
    async fn single_frame_restores_length_and_rejects_trailing_data_and_bombs() {
        let original = vec![42; 65536];
        let frame = zstd::bulk::compress(&original, 1).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_LENGTH, frame.len().into());
        let send = || Body::from(frame.clone());
        assert_eq!(
            read(send(), &mut headers, 32768, true, Some(65536), None).await,
            Err(Failure::Size)
        );
        assert_eq!(
            read(send(), &mut headers, 65536, true, Some(65536), None)
                .await
                .unwrap(),
            original
        );
        assert_eq!(headers[header::CONTENT_LENGTH], "65536");
        assert_eq!(decompress(&frame, 32768), Err(Failure::Encoding));
        assert_eq!(
            decompress(&frame[..frame.len() - 1], 65536),
            Err(Failure::Encoding)
        );
        assert_eq!(
            decompress(&[frame.clone(), frame].concat(), 65536),
            Err(Failure::Encoding)
        );
    }
}
