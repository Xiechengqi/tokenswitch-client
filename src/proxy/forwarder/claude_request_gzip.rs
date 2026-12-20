//! Optional transfer encoding for finalized first-party Claude OAuth JSON.
//! The adapter retains its original bytes for diagnostics and retry decisions.
use super::{Bytes, RequestMemoryBudget, RequestMemoryComponent, StatusCode};
use flate2::{write::GzEncoder, Compression};
use serde_json::Value;
use std::{io::Write, time::Instant};
use tokio::sync::Semaphore;

const MIN_BYTES: usize = 4096;
const SCRATCH: usize = 512 * 1024;
static CPU_SLOTS: Semaphore = Semaphore::const_new(2);

pub(super) fn eligible(endpoint: &str, headers: &[(String, String)], bytes: usize) -> bool {
    bytes >= MIN_BYTES
        && crate::proxy::claude_oauth::is_first_party_anthropic_url(endpoint)
        && url::Url::parse(endpoint)
            .is_ok_and(|url| matches!(url.path(), "/v1/messages" | "/v1/messages/count_tokens"))
        && !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("content-encoding"))
}

fn compress(input: &[u8]) -> Option<Bytes> {
    // The slice stops the encoder as soon as there is no possible size gain.
    let mut buffer = vec![0; input.len().checked_sub(1)?];
    let mut gzip = GzEncoder::new(buffer.as_mut_slice(), Compression::fast());
    gzip.write_all(input).ok()?;
    let spare = gzip.finish().ok()?.len();
    buffer.truncate(buffer.len() - spare);
    Some(Bytes::from(buffer.into_boxed_slice()))
}

pub(super) async fn encode(input: Bytes, budget: Option<&RequestMemoryBudget>) -> Option<Bytes> {
    let Ok(slot) = CPU_SLOTS.try_acquire() else {
        crate::metrics::record_claude_request_gzip("busy");
        return None;
    };
    let scratch = input.len().checked_mul(2)?.checked_add(SCRATCH)?;
    let Some(reservation) =
        budget?.try_reserve_optional(RequestMemoryComponent::TransportPending, scratch)
    else {
        crate::metrics::record_claude_request_gzip("budget");
        return None;
    };
    tokio::task::spawn_blocking(move || {
        let _permit = slot;
        let started = Instant::now();
        let encoded = compress(&input);
        crate::metrics::observe_claude_request_gzip(
            input.len(),
            encoded.as_ref().map_or(input.len(), Bytes::len),
            started.elapsed(),
        );
        crate::metrics::record_claude_request_gzip(if encoded.is_some() {
            "compressed"
        } else {
            "plain"
        });
        let encoded = encoded?;
        reservation.resize(encoded.len()).ok()?;
        Some(reservation.retain_bytes(encoded))
    })
    .await
    .ok()
    .flatten()
}

pub(super) fn explicit_rejection(status: StatusCode, body: &[u8]) -> bool {
    if status == StatusCode::UNSUPPORTED_MEDIA_TYPE {
        return true;
    }
    if status != StatusCode::BAD_REQUEST {
        return false;
    }
    // Gateways may reject the encoding before parsing JSON. Match the
    // whole diagnostic, never a debug field or an echoed tool schema.
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return std::str::from_utf8(body).is_ok_and(encoding_rejection_message);
    };
    let error = value.get("error").unwrap_or(&value);
    if [
        error.get("code"),
        error.get("type"),
        error.pointer("/details/error_code"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .any(|code| {
        matches!(
            code,
            "unsupported_content_encoding"
                | "unsupported_request_encoding"
                | "request_body_encoding_unsupported"
                | "request_body_encoding_invalid"
                | "request_body_encoding_malformed"
        )
    }) {
        return true;
    }
    if error
        .get("type")
        .is_some_and(|kind| kind != "invalid_request_error")
    {
        return false;
    }
    error["message"]
        .as_str()
        .is_some_and(encoding_rejection_message)
}

fn encoding_rejection_message(message: &str) -> bool {
    let text = message.trim();
    if text.len() > 256 {
        return false;
    }
    let lowercase = text.to_ascii_lowercase();
    let message = lowercase.trim_end_matches('.');
    if matches!(
        message,
        "content-encoding is not supported"
            | "content-encoding header is not supported"
            | "header \"content-encoding\" is not supported"
            | "header 'content-encoding' is not supported"
            | "gzip encoding is not supported"
            | "gzip compression is not supported"
    ) {
        return true;
    }
    let Some(subject) = ["unsupported ", "invalid ", "unknown ", "malformed "]
        .iter()
        .find_map(|prefix| message.strip_prefix(prefix))
    else {
        return false;
    };
    ["content-encoding", "content encoding", "request encoding"]
        .iter()
        .filter_map(|header| subject.strip_prefix(header))
        .any(|tail| {
            matches!(
                tail,
                "" | " header"
                    | " gzip"
                    | " \"gzip\""
                    | " 'gzip'"
                    | ": gzip"
                    | ":gzip"
                    | ": \"gzip\""
                    | ": 'gzip'"
                    | " header: gzip"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    const URL: &str = "https://api.anthropic.com/v1/messages";
    #[test]
    fn claude_request_gzip_is_first_party_only() {
        assert!(!eligible(URL, &[], 4095));
        for suffix in ["", "?beta=true", "/count_tokens?beta=true"] {
            assert!(eligible(&format!("{URL}{suffix}"), &[], 4096));
        }
        for url in [
            "http://api.anthropic.com/v1/messages",
            "https://api.anthropic.com:8443/v1/messages",
            "https://api.anthropic.com.invalid/v1/messages",
            "https://api.anthropic.com/v1/models",
        ] {
            assert!(!eligible(url, &[], 4096));
        }
        assert!(!eligible(
            URL,
            &[("Content-Encoding".into(), "br".into())],
            4096
        ));
    }
    #[tokio::test]
    async fn claude_request_gzip_round_trip_and_budget() {
        let budget = RequestMemoryBudget::new(4 * 1024 * 1024);
        let fixture = serde_json::json!({
            "messages": [{"role":"user", "content":"repeat line of code ".repeat(10000)}],
            "stream": true,
        });
        let input = Bytes::from(fixture.to_string());
        let tiny = RequestMemoryBudget::new(8192);
        assert!(encode(input.clone(), Some(&tiny)).await.is_none());
        assert!(!tiny.is_exhausted());
        let start = Instant::now();
        let bytes = encode(input.clone(), Some(&budget)).await.unwrap();
        eprintln!(
            "gzip local debug fixture {} -> {} bytes in {:?}",
            input.len(),
            bytes.len(),
            start.elapsed()
        );
        assert_eq!(budget.snapshot().used_bytes, bytes.len());
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(bytes.as_ref())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, input);
        drop(bytes);
        assert_eq!(budget.snapshot().used_bytes, 0);
        use rand::{RngCore, SeedableRng};
        let mut noise = vec![0; 4096];
        rand::rngs::StdRng::seed_from_u64(44).fill_bytes(&mut noise);
        assert!(compress(&noise).is_none());
    }
    #[test]
    fn claude_request_gzip_only_retries_explicit_encoding_rejection() {
        let message = br#"{"error":{"type":"invalid_request_error","message":"Unsupported Content-Encoding: gzip"}}"#;
        assert!(explicit_rejection(StatusCode::BAD_REQUEST, message));
        for body in [
            r#"{"error":{"message":"Invalid Content-Encoding header"}}"#,
            r#"{"error":{"type":"invalid_request_error","message":"Header \"Content-Encoding\" is not supported"}}"#,
            "Unsupported Content-Encoding: gzip",
            "Unsupported Content-Encoding \"gzip\".",
        ] {
            assert!(
                explicit_rejection(StatusCode::BAD_REQUEST, body.as_bytes()),
                "{body}"
            );
        }
        for body in [
            r#"{"error":{"message":"invalid tool"},"debug":"Unsupported Content-Encoding: gzip"}"#,
            r#"{"error":{"type":"authentication_error","message":"Unsupported Content-Encoding: gzip"}}"#,
            "Unsupported Content-Encoding: gzip\ninvalid tool",
            "Unsupported Content-Encoding.type",
        ] {
            assert!(
                !explicit_rejection(StatusCode::BAD_REQUEST, body.as_bytes()),
                "{body}"
            );
        }
        assert!(explicit_rejection(
            StatusCode::BAD_REQUEST,
            br#"{"error":{"details":{"error_code":"request_body_encoding_unsupported"}}}"#
        ));
        assert!(!explicit_rejection(
            StatusCode::BAD_REQUEST,
            br#"{"error":{"code":"request_body_encoding_unsupported_extra"}}"#
        ));
        assert!(explicit_rejection(StatusCode::UNSUPPORTED_MEDIA_TYPE, b""));
        for status in [200, 401, 403, 429, 500, 502, 529] {
            assert!(!explicit_rejection(
                StatusCode::from_u16(status).unwrap(),
                message
            ));
        }
        for reason in [
            "bad request",
            "invalid content-encoding.type",
            "unsupported content-encoding_enum",
            "unsupported content encoding property",
            "invalid content-encoding: tools.0.input_schema",
            "tool parameter content-encoding is not supported",
            "invalid json",
            "messages.0.content: unsupported content-encoding",
            "unexpected EOF",
            "invalid gzip archive",
        ] {
            assert!(!explicit_rejection(
                StatusCode::BAD_REQUEST,
                serde_json::json!({"error":{"type":"invalid_request_error","message":reason}})
                    .to_string()
                    .as_bytes()
            ));
        }
    }
}
