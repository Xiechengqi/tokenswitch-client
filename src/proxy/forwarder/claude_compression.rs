//! Pull-driven decoding. Dropping the downstream body drops every codec and
//! the upstream HTTP body, without a background task or an unbounded queue.
use super::{ProxyError, RequestMemoryBudget, RequestMemoryComponent, StreamReadError};
use crate::proxy::{anthropic_semantics::MAX_EVENT_BYTES, sse_transport::SseEventDecoder};
use async_compression::tokio::bufread::{
    BrotliDecoder, DeflateDecoder, GzipDecoder, ZlibDecoder, ZstdDecoder,
};
use bytes::Bytes;
use futures_util::{stream::BoxStream, StreamExt, TryStreamExt};
use std::{io, pin::Pin};
use tokio::io::{AsyncRead, AsyncReadExt, BufReader};
use tokio_util::io::{ReaderStream, StreamReader};

type Input = BoxStream<'static, io::Result<Bytes>>;
type Reader = Pin<Box<dyn AsyncRead + Send>>;

fn limited(
    input: Input,
    mut remaining: usize,
    budget: Option<RequestMemoryBudget>,
    component: RequestMemoryComponent,
) -> Input {
    input
        .and_then(move |chunk| {
            let result = (|| {
                remaining = remaining.checked_sub(chunk.len()).ok_or_else(|| {
                    io::Error::other(ProxyError::bad_gateway(
                        "Claude compressed stream exceeded the per-layer byte limit",
                    ))
                })?;
                match &budget {
                    Some(b) => b
                        .retain_bytes(component, chunk)
                        .map_err(|e| io::Error::other(e.into_proxy_error())),
                    None => Ok(chunk),
                }
            })();
            std::future::ready(result)
        })
        .boxed()
}

fn layer(input: Input, coding: String) -> Input {
    async_stream::try_stream! {
        let mut source = StreamReader::new(input);
        // Require a clean end of the compressed representation, including
        // trailers. Otherwise a short inner layer could hide an outer error.
        macro_rules! members {
            ($decoder:expr) => {{
                let mut decoder = $decoder;
                decoder.multiple_members(true);
                Box::pin(decoder) as Reader
            }};
        }
        let decoder = match coding.as_str() {
            "gzip" | "x-gzip" => members!(GzipDecoder::new(source)),
            "br" => members!(BrotliDecoder::new(source)),
            "zstd" => members!(ZstdDecoder::with_params(source, &[async_compression::zstd::DParameter::window_log_max(26)])),
            "deflate" => {
                // Both RFC 1950 wrapped deflate and raw deflate are in use.
                // Decide before releasing output, even for a split header.
                let mut prefix = [0; 2];
                source.read_exact(&mut prefix).await?;
                let zlib = prefix[0] & 15 == 8 && prefix[0] >> 4 <= 7
                    && u16::from_be_bytes(prefix).is_multiple_of(31);
                let source = BufReader::new(std::io::Cursor::new(prefix).chain(source));
                if zlib { members!(ZlibDecoder::new(source)) }
                else { members!(DeflateDecoder::new(source)) }
            }
            _ => Err(io::Error::other("unrecognized Claude stream coding"))?,
        };
        let mut output = ReaderStream::with_capacity(decoder, 16 * 1024);
        while let Some(chunk) = output.try_next().await? {
            yield chunk;
        }
    }.boxed()
}

fn decode_error(error: io::Error) -> StreamReadError {
    if let Some(cause) = error.into_inner() {
        let cause = match cause.downcast::<ProxyError>() {
            Ok(error) => return StreamReadError::Normalization(*error),
            Err(cause) => cause,
        };
        if let Ok(error) = cause.downcast::<reqwest::Error>() {
            return StreamReadError::Upstream(*error);
        }
    }
    StreamReadError::Normalization(ProxyError::bad_gateway(
        "invalid or truncated compressed Claude event stream",
    ))
}

#[derive(serde::Deserialize)]
struct EventType {
    #[serde(rename = "type")]
    kind: String,
}

pub(super) fn decode(
    wire: BoxStream<'static, Result<Bytes, reqwest::Error>>,
    codings: Vec<String>,
    limit: usize,
    budget: Option<RequestMemoryBudget>,
) -> Result<BoxStream<'static, Result<Bytes, StreamReadError>>, ProxyError> {
    let mut input = limited(
        wire.map_err(io::Error::other).boxed(),
        limit,
        budget.clone(),
        RequestMemoryComponent::TransportPending,
    );
    for coding in codings.into_iter().rev() {
        input = limited(
            layer(input, coding),
            limit,
            budget.clone(),
            RequestMemoryComponent::DecodedBody,
        );
    }
    let pending = budget
        .as_ref()
        .map(|b| {
            b.reserve(RequestMemoryComponent::StreamRetainedState, 0)
                .map_err(|e| e.into_proxy_error())
        })
        .transpose()?;
    // The forwarder commits a Thread as soon as message_stop is observed.
    // Delay just the chunk completing a terminal until the codecs check EOF.
    Ok(async_stream::try_stream! {
        let mut events = SseEventDecoder::new(MAX_EVENT_BYTES);
        let mut terminal = None;
        while let Some(chunk) = input.try_next().await.map_err(decode_error)? {
            if terminal.is_some() {
                if chunk.iter().any(|byte| !byte.is_ascii_whitespace()) {
                    Err(StreamReadError::Normalization(ProxyError::bad_gateway("unexpected data after compressed Claude terminal")))?;
                }
                continue;
            }
            let frames = events.push(&chunk).map_err(|_| StreamReadError::Normalization(
                ProxyError::bad_gateway("invalid or oversized compressed Claude SSE event")
            ))?;
            if let Some(charge) = &pending {
                charge.resize(events.retained_bytes()).map_err(|e| StreamReadError::Normalization(e.into_proxy_error()))?;
            }
            let at_end = frames.iter().any(|frame| {
                // The downstream inspector rejects a declared event whose data.type
                // disagrees. Only data-only events need a JSON lookup here.
                frame.has_data && match frame.event.as_deref() {
                    Some(event) => matches!(event, "message_stop" | "error"),
                    None => match serde_json::from_slice::<EventType>(&frame.data) {
                        Ok(event) => matches!(event.kind.as_str(), "message_stop" | "error"),
                        // Match the inspector's last-value behavior on duplicate keys.
                        Err(_) => serde_json::from_slice::<serde_json::Value>(&frame.data)
                            .is_ok_and(|value| matches!(value["type"].as_str(), Some("message_stop" | "error"))),
                    },
                }
            });
            if at_end { terminal = Some(chunk); } else { yield chunk; }
        }
        if let Some(chunk) = terminal { yield chunk; }
    }.boxed())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{
        write::{DeflateEncoder, GzEncoder, ZlibEncoder},
        Compression,
    };
    use std::io::Write;

    #[tokio::test]
    async fn flush_delivers_before_eof_and_truncated_trailer_never_publishes_stop() {
        for truncate in [false, true] {
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            let first = b"data: {\"type\":\"message_start\"}\n\n";
            let last = b"data: {\"type\":\"message_stop\"}\n\n";
            encoder.write_all(first).unwrap();
            encoder.flush().unwrap();
            let n = encoder.get_ref().len();
            encoder.write_all(last).unwrap();
            let mut body = encoder.finish().unwrap();
            if truncate {
                body.pop();
            }
            let tail = body.split_off(n);
            let (send, recv) = tokio::sync::oneshot::channel::<()>();
            let wire = async_stream::stream! {
                yield Ok(Bytes::from(body));
                recv.await.unwrap();
                yield Ok(Bytes::from(tail));
            };
            let mut stream = decode(wire.boxed(), vec!["gzip".into()], 1024, None).unwrap();
            let initial =
                tokio::time::timeout(std::time::Duration::from_secs(2), stream.try_next())
                    .await
                    .expect("first event must not wait for EOF")
                    .unwrap()
                    .unwrap();
            assert_eq!(&initial[..], first);
            send.send(()).unwrap();
            if truncate {
                assert!(matches!(
                    stream.try_next().await,
                    Err(StreamReadError::Normalization(_))
                ));
            } else {
                assert_eq!(&stream.try_next().await.unwrap().unwrap()[..], last);
                assert!(stream.try_next().await.unwrap().is_none());
            }
        }
    }

    #[tokio::test]
    async fn fragmented_deflate_and_intermediate_layer_limit() {
        let event = b"data: {\"type\":\"ping\"}\n\n";
        let mut raw = DeflateEncoder::new(Vec::new(), Compression::fast());
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::fast());
        raw.write_all(event).unwrap();
        zlib.write_all(event).unwrap();
        for bytes in [raw.finish().unwrap(), zlib.finish().unwrap()] {
            let wire = futures_util::stream::iter(
                bytes.into_iter().map(|byte| Ok(Bytes::from(vec![byte]))),
            );
            let result = decode(wire.boxed(), vec!["deflate".into()], 1024, None)
                .unwrap()
                .try_collect::<Vec<_>>()
                .await
                .unwrap()
                .concat();
            assert_eq!(result, event);
        }
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        gzip.write_all(&[0; 4096]).unwrap();
        let wire = futures_util::stream::iter([Ok(Bytes::from(gzip.finish().unwrap()))]);
        let result = decode(wire.boxed(), vec!["br".into(), "gzip".into()], 512, None)
            .unwrap()
            .try_next()
            .await;
        assert!(
            matches!(result, Err(StreamReadError::Normalization(e)) if e.message.contains("per-layer"))
        );
    }
}
