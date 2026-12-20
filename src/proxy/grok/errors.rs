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

pub(crate) fn grok_probe_error(status: StatusCode, headers: &HeaderMap, body: &[u8]) -> String {
    if let Some(detail) = crate::domain::grok_cli::version_rejection(body) {
        return detail;
    }
    let class = classify_grok_error(status, headers, body);
    if let Some(detail) = class.message() {
        return detail.to_owned();
    }
    let payload = (body.len() <= super::MAX_REFUSAL_BODY_BYTES)
        .then(|| serde_json::from_slice::<Value>(body).ok())
        .flatten();
    let code = payload
        .as_ref()
        .and_then(|v| v.pointer("/error/code").or_else(|| v.get("code")))
        .and_then(Value::as_str);
    let reason = match code {
        Some(
            "billing_quota"
            | "insufficient_quota"
            | "billing_hard_limit_reached"
            | "free_usage_exhausted",
        ) => "subscription quota exhausted",
        Some("model_capacity" | "model_overloaded" | "capacity_exceeded") => {
            "model capacity exhausted"
        }
        Some("model_not_found" | "model_not_available" | "unsupported_model") => {
            "model unavailable"
        }
        Some("entitlement_required" | "subscription_required" | "insufficient_entitlement") => {
            "subscription entitlement required"
        }
        Some(
            "invalid_encrypted_content"
            | "invalid_reasoning"
            | "missing_reasoning"
            | "invalid_model_input",
        ) => "incompatible conversation history",
        _ => match status.as_u16() {
            401 => "authentication failed",
            403 => "access forbidden",
            422 => "incompatible request",
            429 => "rate limited",
            _ => "request failed",
        },
    };
    format!("Grok inference {reason} (HTTP {})", status.as_u16())
}

/// Inspect the upstream Responses wire, regardless of the downstream app.
pub(crate) fn verify_grok_probe(body: &[u8], stream: bool) -> Result<(), &'static str> {
    use crate::proxy::response_semantics::{
        classify_json_document, ResponsesSseInspector, SemanticObservation, SemanticTerminal,
    };
    let invalid = "Grok inference did not produce a successful Responses terminal";
    let quality = if stream {
        let mut grok = super::GrokResponsesSseInspector::default();
        let mut inspector = ResponsesSseInspector::with_repeat_guard(true);
        let bytes = grok.push(bytes::Bytes::copy_from_slice(body));
        inspector.push(&bytes).map_err(|_| invalid)?;
        inspector.push(&grok.finish()).map_err(|_| invalid)?;
        inspector.finish().map_err(|_| invalid)?;
        if !matches!(inspector.terminal(), Some(SemanticTerminal::Success)) {
            return Err(invalid);
        }
        grok.finish_quality_observation()
    } else {
        if !matches!(
            classify_json_document(body),
            Ok(SemanticObservation::SuccessTerminal)
        ) {
            return Err(invalid);
        }
        super::grok_quality_observation(body)
    };
    if quality.is_some_and(|o| o.has_terminal && (o.has_tool || o.has_visible_text)) {
        Ok(())
    } else {
        Err("Grok inference completed without visible output or tool calls")
    }
}

#[cfg(test)]
mod probe_tests {
    use super::*;
    #[test]
    fn grok_probes_use_the_upstream_terminal_and_require_output() {
        let text=br#"{"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"ok"}]}]}"#;
        assert!(verify_grok_probe(text, false).is_ok());
        assert!(verify_grok_probe(br#"{"status":"completed","output":[{"type":"function_call","name":"lookup","call_id":"a","arguments":"{}"}]}"#,false).is_ok());
        for body in [
            r#"{"error":{"message":"response.completed"}}"#,
            r#"{"status":"failed"}"#,
            r#"{"status":"completed","output":[]}"#,
            "{}",
            "",
        ] {
            assert!(verify_grok_probe(body.as_bytes(), false).is_err());
        }
        let good = format!(
            "data: {{\"type\":\"response.completed\",\"response\":{}}}\n\n",
            std::str::from_utf8(text).unwrap()
        );
        let failed = "event: response.failed\ndata: {\"type\":\"response.failed\"}\n\n";
        assert!(verify_grok_probe(good.as_bytes(), true).is_ok());
        for stream in [
            "data: [DONE]\n\n".to_owned(),
            format!("{failed}data: [DONE]\n\n"),
            format!("{good}{failed}"),
            format!("{failed}{good}"),
        ] {
            assert!(verify_grok_probe(stream.as_bytes(), true).is_err());
        }
    }
    #[test]
    fn grok_version_gate_shows_only_numeric_minimum() {
        let detail=grok_probe_error(StatusCode::BAD_REQUEST,&HeaderMap::new(),
            br#"{"error":"Your Grok CLI version (0.2.111) is outdated. Please update to version 1.0.46 or later token=private"}"#);
        assert!(detail.contains("1.0.46") && !detail.contains("private"));
    }
}
