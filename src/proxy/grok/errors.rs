use super::{HeaderMap, StatusCode, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GrokError {
    Authentication,
    Content,
    Forbidden,
    RateLimit,
    Version,
    Context(Option<u32>),
    Other,
}

impl GrokError {
    pub(crate) fn message(self) -> Option<&'static str> {
        match self {
            Self::Context(_) => Some("The prompt is too long for this model's context window"),
            Self::Version => {
                Some("Grok CLI version rejected by upstream. Update the server CLI profile.")
            }
            Self::Content => Some("Grok rejected the request under its content policy"),
            _ => None,
        }
    }
}

pub(crate) fn classify_grok_error(
    status: StatusCode,
    headers: &HeaderMap,
    body: &[u8],
) -> GrokError {
    match status {
        StatusCode::UNAUTHORIZED => return GrokError::Authentication,
        StatusCode::TOO_MANY_REQUESTS => return GrokError::RateLimit,
        StatusCode::FORBIDDEN if super::is_content_refusal(headers, body) => {
            return GrokError::Content
        }
        _ => (),
    }
    if (status.is_client_error() || status.is_server_error())
        && body.len() <= super::MAX_REFUSAL_BODY_BYTES
    {
        let payload = serde_json::from_slice::<Value>(body).ok();
        let text = std::str::from_utf8(body).ok().filter(|_| payload.is_none());
        let messages = ["/error/message", "/error", "/message", "/detail"]
            .into_iter()
            .filter_map(|ptr| payload.as_ref()?.pointer(ptr)?.as_str())
            .chain(text);
        for msg in messages {
            if status == StatusCode::BAD_REQUEST
                && msg.to_ascii_lowercase().contains("[input_too_large]")
            {
                static COUNTS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
                    regex::Regex::new(r"\(([0-9]+)\s+tokens\s*>\s*([0-9]+)\s+tokens\)").unwrap()
                });
                let stated = COUNTS.captures(msg).and_then(|c| {
                    let actual = c[1].parse::<u64>().ok()?;
                    let limit = c[2].parse::<u32>().ok()?;
                    (limit > 0 && actual > u64::from(limit)).then_some(limit)
                });
                let mut values = headers.get_all("x-grok-context-window").iter();
                let header = values
                    .next()
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
                    .filter(|s| s.bytes().all(|b| b.is_ascii_digit()) && values.next().is_none())
                    .and_then(|s| s.parse::<u32>().ok())
                    .filter(|n| *n > 0);
                return GrokError::Context(header.or(stated));
            }
            if crate::proxy::forwarder::is_grok_cli_version_gate_message(msg) {
                return GrokError::Version;
            }
        }
    }
    if status == StatusCode::FORBIDDEN {
        GrokError::Forbidden
    } else {
        GrokError::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn grok_context_window_requires_the_specific_400_and_valid_numbers() {
        let error = br#"{"error":{"message":"[input_too_large] long request"}}"#;
        let mut headers = HeaderMap::new();
        for raw in ["0", "-100", "2, 5", "12345.0", "4294967296"] {
            headers.insert("x-grok-context-window", HeaderValue::from_static(raw));
            assert_eq!(
                classify_grok_error(StatusCode::BAD_REQUEST, &headers, error),
                GrokError::Context(None)
            );
        }
        headers.insert("x-grok-context-window", HeaderValue::from_static("8192"));
        assert_eq!(
            classify_grok_error(StatusCode::BAD_REQUEST, &headers, error),
            GrokError::Context(Some(8192))
        );
        assert_eq!(
            classify_grok_error(StatusCode::BAD_REQUEST, &headers, b"input_too_large"),
            GrokError::Other
        );
        assert_eq!(
            classify_grok_error(StatusCode::UNAUTHORIZED, &headers, error),
            GrokError::Authentication
        );
        assert_eq!(
            classify_grok_error(StatusCode::TOO_MANY_REQUESTS, &headers, error),
            GrokError::RateLimit
        );
        headers.append("x-grok-context-window", HeaderValue::from_static("9000"));
        assert_eq!(
            classify_grok_error(StatusCode::BAD_REQUEST, &headers, error),
            GrokError::Context(None)
        );
        assert_eq!(
            classify_grok_error(
                StatusCode::BAD_REQUEST,
                &headers,
                b"[input_too_large] (8 tokens > 10 tokens)"
            ),
            GrokError::Context(None)
        );
    }
}
