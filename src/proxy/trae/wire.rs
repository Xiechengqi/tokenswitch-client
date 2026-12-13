//! Strict named SSE is the default. An independently verified line contract
//! uses one JSON object per data line, never SSE multiline concatenation.
use super::*;
use crate::proxy::sse_transport::{SseEvent, SseEventDecoder};

#[derive(Debug)]
pub(super) enum Wire {
    Named(SseEventDecoder),
    Lines(Vec<u8>),
}
impl Wire {
    pub(super) fn named() -> Self {
        Self::Named(SseEventDecoder::new(MAX_SSE_EVENT_BYTES))
    }
    pub(super) fn retained_bytes(&self) -> usize {
        match self {
            Self::Named(d) => d.retained_bytes(),
            Self::Lines(b) => b.capacity(),
        }
    }
    pub(super) fn decode(&mut self, chunk: Option<&[u8]>) -> Result<Vec<SseEvent>, ProxyError> {
        match self {
            Self::Named(d) => match chunk {
                Some(b) => d.push(b),
                None => d.finish(),
            }
            .map_err(|e| ProxyError::bad_gateway(format!("invalid Trae SSE: {e}"))),
            Self::Lines(pending) => {
                let mut events = Vec::new();
                for &byte in chunk.unwrap_or(b"\n") {
                    if byte == b'\r' || byte == b'\n' {
                        let line = std::str::from_utf8(pending)
                            .map_err(|_| ProxyError::bad_gateway("Trae line is not UTF-8"))?;
                        if let Some(data) = line.strip_prefix("data:") {
                            events.push(SseEvent {
                                event: Some("line".into()),
                                data: data.trim().as_bytes().to_vec(),
                                has_data: true,
                                id: None,
                                retry: None,
                                comment_lines: 0,
                                unknown_fields: 0,
                            });
                        } else if !line.is_empty()
                            && !line.starts_with(':')
                            && !matches!(
                                line.strip_prefix("event:").map(str::trim),
                                Some("progress_notice" | "output" | "token_usage")
                            )
                        {
                            return Err(ProxyError::bad_gateway("unsupported Trae line field"));
                        }
                        pending.clear();
                    } else {
                        if pending.len() >= MAX_SSE_EVENT_BYTES {
                            return Err(ProxyError::bad_gateway("Trae data line exceeds limit"));
                        }
                        pending.push(byte);
                    }
                }
                Ok(events)
            }
        }
    }
}
