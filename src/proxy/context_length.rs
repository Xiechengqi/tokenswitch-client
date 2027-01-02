//! Recognize input rejection only at an upstream error boundary. A generation
//! stopping at the output limit is not evidence that the input was rejected.
use super::{policy::Signal, ProxyRoute};
use axum::http::StatusCode;
use bytes::Bytes;
use serde_json::{json, Value};
use std::borrow::Cow;

pub(super) const CODE: &str = "context_length_exceeded";
/// With less room than this left to answer, the prompt is too long.
pub(super) const MIN_ROOM: u64 = 2048;
const FALLBACK: &str = "Input exceeds the context window of this model.";

fn conflicting(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    [
        "max_tokens",
        "max_completion_tokens",
        "max_output_tokens",
        "max output tokens",
        "max completion tokens",
        "maximum output tokens",
        "maxoutputtokens",
        "maxtokens",
        "maxcompletiontokens",
        "output token limit",
        "per minute",
        "tokens/min",
        "tpm",
        "rate_limit",
        "rate limit",
        "usage_limit",
        "quota",
        "resource_exhausted",
        "insufficient balance",
        "credit_balance",
        "content policy",
        "content filter",
        "content_filter",
        "content_policy",
        "prompt_blocked",
        "permission_denied",
        "permission_error",
        "billing",
        "insufficient credits",
        "system prompt is too long",
        "system prompt too long",
        "field prompt",
        "field 'prompt'",
        "field \"prompt\"",
        "characters",
        "bytes",
        "field length",
        "moderation",
        "safety",
        "request body",
        "payload too large",
        "payload_too_large",
        "string_above_max_length",
        "field too long",
    ]
    .iter()
    .any(|s| lower.contains(s))
}

fn matches_message(message: &str) -> bool {
    // Require the provider's unit or model-specific wording. A bare token
    // limit could also describe an output parameter or a rate limit.
    static MODEL_LIMIT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"\b(?:maximum context length is [0-9]+(?:,[0-9]{3})* tokens\b",
            r"|exceeds (?:the )?(?:model's )?maximum context length\b",
            r"|maximum prompt length is [0-9]+\b",
            r"|exceeds (?:the )?maximum allowed input length of [0-9]+(?:,[0-9]{3})* tokens\b",
            r"|input \([0-9]+ tokens\) is longer than the model's context length \([0-9]+ tokens\)",
            r"|too large for model with [0-9]+ maximum context length\b)",
        ))
        .unwrap()
    });
    let text = message.to_ascii_lowercase();
    text.contains("exceeds the context window")
        || text.contains("maximum context length exceeded")
        || text.contains("context window exceeded")
        || text.contains("contextwindowexceedederror")
        || text.contains("context window exceeds limit")
        || text.contains("exceeds the available context size")
        || text.contains("greater than the context length")
        || text.contains("reduce the length of the messages")
        || text.contains("prompt exceeds max length")
        || text.contains("your request exceeded model token limit")
        || text.contains("range of input length should be [1,")
        || text.contains("prompt is too long")
        || text.contains("prompt too long")
        || (text.contains("the input token count")
            && text.contains("exceeds the maximum number of tokens allowed"))
        || text.contains("input is too long for requested model")
        || MODEL_LIMIT.is_match(&text)
}

/// vLLM blames the output parameter even when the prompt fills the window.
fn without_full_window(message: &str) -> Cow<'_, str> {
    static FULL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i)'max_tokens' or 'max_completion_tokens' is too large: [0-9]+\. ",
            r"This model's maximum context length is ([0-9]+) tokens ",
            r"and your request has ([0-9]+) input tokens\b",
        ))
        .unwrap()
    });
    FULL.replace(message, |found: &regex::Captures| {
        match (found[1].parse::<u64>(), found[2].parse()) {
            (Ok(window), Ok(prompt)) if window.saturating_sub(prompt) < MIN_ROOM => String::new(),
            _ => found[0].to_owned(),
        }
    })
}

fn safe_message(message: &str) -> String {
    static SECRET: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?i)https?://[^\s<>"']+|\bsk-[a-z0-9_-]+|\bAIza[a-z0-9_-]+"#).unwrap()
    });
    crate::logging::redact_sensitive_text(&SECRET.replace_all(message, "[REDACTED]"))
}

fn status_allowed(status: u16) -> bool {
    matches!(status, 400 | 413 | 422)
}

fn classify(value: &Value, mut status: u16) -> Option<String> {
    let response = &value["response"];
    let error = super::response_semantics::nested_non_null_error(response)
        .or_else(|| super::response_semantics::nested_non_null_error(value))
        .or_else(|| value.get("detail"))
        .unwrap_or(value);
    if Signal::document(value).is_some()
        || Signal::from_envelope(value).is_some()
        || Signal::from_envelope(error).is_some()
    {
        return None;
    }
    let mut explicit = false;
    let mut glm = false;
    for envelope in [value, &value["body"], response, error] {
        for field in ["status", "status_code", "code", "type"] {
            let token = &envelope[field];
            if let Some(n) = token.as_u64().or_else(|| token.as_str()?.parse().ok()) {
                if (400..600).contains(&n) && !status_allowed(n as u16) {
                    return None;
                }
                if n == 413 {
                    status = 413;
                }
                glm |= field == "code" && n == 1261;
            }
            if let Some(code) = token.as_str() {
                if conflicting(code) || Signal::failure(code).is_some() {
                    return None;
                }
                explicit |= matches!(code, CODE | "context_window_exceeded");
            }
        }
        if envelope["param"]
            .as_str()
            .is_some_and(|s| !matches!(s, "" | "input" | "messages" | "prompt"))
        {
            return None;
        }
    }
    let message = [
        error.as_str(),
        error["message"].as_str(),
        error["detail"].as_str(),
        value["message"].as_str(),
        value["detail"].as_str(),
    ]
    .into_iter()
    .flatten()
    .find(|s| !s.trim().is_empty())
    .unwrap_or_default();
    if conflicting(&without_full_window(message))
        || (!explicit && !glm && !matches_message(message))
    {
        return None;
    }
    if status == 413 && !explicit {
        let lower = message.to_ascii_lowercase();
        if !lower.contains("token") && !lower.contains("context") {
            return None;
        }
    }
    Some(safe_message(if message.is_empty() {
        FALLBACK
    } else {
        message
    }))
}

// Stream errors have no HTTP status unless a gateway explicitly wraps one.
pub(super) fn event(value: &Value) -> Option<String> {
    if value["error"].is_null()
        && value["response"]["error"].is_null()
        && !matches!(value["type"].as_str(), Some("response.failed" | "error"))
        && value["body"]["error"].is_null()
        && value["status_details"]["error"].is_null()
        && value["response"]["status_details"]["error"].is_null()
    {
        return None;
    }
    classify(value, 400)
}

pub(super) struct Rejection {
    pub message: String,
    document: Value,
}

pub(super) fn http(status: StatusCode, body: &[u8]) -> Option<Rejection> {
    if !status_allowed(status.as_u16()) {
        return None;
    }
    let document = match serde_json::from_slice::<Value>(body) {
        Ok(value) => value,
        Err(_) => {
            let text = std::str::from_utf8(body).ok()?.trim();
            if text.starts_with(['{', '[', '<']) {
                return None;
            }
            Value::String(text.into())
        }
    };
    let message = classify(&document, status.as_u16())?;
    Some(Rejection { message, document })
}

pub(super) fn error(message: &str) -> Value {
    json!({"message":message,"type":"invalid_request_error","code":CODE,"param":"input"})
}

impl Rejection {
    pub(super) fn rewrite(mut self, route: ProxyRoute) -> Option<Bytes> {
        if self.document["error"]["code"] == CODE {
            return None;
        }
        let document = match route {
            ProxyRoute::CodexResponses | ProxyRoute::CodexResponsesCompact => {
                json!({"error":error(&self.message)})
            }
            ProxyRoute::CodexChatCompletions => {
                chat_error(&mut self.document, &self.message);
                self.document
            }
            _ => return None,
        };
        Some(Bytes::from(document.to_string()))
    }
}

pub(super) fn chat_error(document: &mut Value, message: &str) {
    if !document.is_object() {
        *document = json!({});
    }
    if !document["error"].is_object() {
        document["error"] = json!({"message":message});
    }
    document["error"]["code"] = json!(CODE);
}

pub(super) fn failed_event(value: &mut Value, message: &str) {
    if value["type"] != "response.failed" {
        *value =
            json!({"type":"response.failed","response":{"object":"response","status":"failed"}});
    }
    if !value["response"].is_object() {
        value["response"] = json!({"object":"response","status":"failed"});
    }
    value["response"]["error"] = error(message);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_messages_without_standard_code_reject_http_and_stream_input() {
        for message in [
            "This model's maximum context length is 128000 tokens. However, your messages resulted in 130112 tokens. Please reduce the length of the messages.",
            "This endpoint's maximum context length is 128,000 tokens.",
            "Maximum context length is 8192 tokens",
            "This model's maximum context length is 131072 tokens. However, you requested 140012 tokens (136012 in the messages, 4000 in the completion). Please reduce the length of the messages or completion.",
            "Requested token count exceeds the model's maximum context length of 131072 tokens",
            "Input length (265330) exceeds model's maximum context length (262144).",
            "Request exceeds the maximum context length",
            "Request exceeds maximum context length",
            "Context Window exceeded for given call.",
            "litellm.ContextWindowExceededError",
            "The conversation exceeds the context window of this model",
            "Prompt too long",
            "prompt too long; exceeded max context length by 42 tokens",
            "prompt too long; exceeded context length by 42 tokens",
            "This model's maximum prompt length is 131072 but the request contains 537812 tokens",
            "Please reduce the length of the messages or completion",
            "Input length 130112 exceeds the maximum allowed input length of 128000 tokens.",
            "Input length 130112 exceeds maximum allowed input length of 128,000 tokens.",
            "The input (130112 tokens) is longer than the model's context length (128000 tokens).",
            "The request exceeds the available context size, try increasing it",
            "Tokens to keep from the initial prompt is greater than the context length",
            "Invalid params, context window exceeds limit",
            "Prompt contains 140012 tokens, too large for model with 131072 maximum context length",
            "This model's maximum context length is 32768 tokens. However, your request has 40000 input tokens. Please reduce the length of the input messages.",
            "'max_tokens' or 'max_completion_tokens' is too large: 32000. This model's maximum context length is 32768 tokens and your request has 30721 input tokens (32000 > 32768 - 30721).",
        ] {
            for text in [message.to_owned(), message.to_ascii_uppercase()] {
                let document = json!({"error":{"message":text}});
                let rejection = http(StatusCode::BAD_REQUEST, document.to_string().as_bytes())
                    .unwrap_or_else(|| panic!("missed HTTP rejection: {text}"));
                assert_eq!(rejection.message, text);
                let frame = json!({"type":"response.failed","response":document});
                assert_eq!(event(&frame).as_deref(), Some(text.as_str()), "{text}");
            }
        }
    }

    #[test]
    fn generic_limits_and_size_errors_are_not_context_evidence() {
        for message in [
            "Too many tokens",
            "Token limit exceeded",
            "Prompt token count of 3000 exceeds the limit of 2000",
            "This model's maximum context length is unknown",
            "The maximum context length is 128000",
            "System prompt too long",
            "max_tokens is too large. Please reduce the length of the messages or completion.",
            "max_completion_tokens exceeds the model's maximum context length",
            "Rate limit exceeded. Context window exceeded",
            // 2048 tokens are left to answer: the prompt fits.
            "'max_tokens' or 'max_completion_tokens' is too large: 32000. This model's maximum context length is 32768 tokens and your request has 30720 input tokens (32000 > 32768 - 30720).",
            "Rate limit exceeded. 'max_tokens' or 'max_completion_tokens' is too large: 32000. This model's maximum context length is 32768 tokens and your request has 30721 input tokens (32000 > 32768 - 30721).",
        ] {
            let doc = json!({"error":{"message":message}});
            assert!(
                http(StatusCode::BAD_REQUEST, doc.to_string().as_bytes()).is_none(),
                "{message}"
            );
            assert!(event(&doc).is_none(), "{message}");
        }
        for message in [
            "",
            "413",
            "413 status code (no body)",
            "Prompt too long",
            "Please reduce the length of the messages",
        ] {
            assert!(
                http(StatusCode::PAYLOAD_TOO_LARGE, message.as_bytes()).is_none(),
                "{message}"
            );
        }
    }

    #[test]
    fn only_input_rejections_at_reviewed_statuses() {
        for (status, body) in [
            (
                400,
                json!({"error":{"code":"invalid_request_error","message":"max_tokens is too large. This model's maximum context length is 4096 tokens. However, you requested 8192"}}),
            ),
            (
                400,
                json!({"error":{"param":"max_completion_tokens","message":"Input exceeds the context window"}}),
            ),
            (
                400,
                json!({"error":{"message":"max_output_tokens exceeds the context window"}}),
            ),
            (
                400,
                json!({"error":{"code":"rate_limit_exceeded","message":"Prompt exceeds max length"}}),
            ),
            (
                400,
                json!({"detail":"Your request exceeded model token limit per minute"}),
            ),
            (
                400,
                json!({"error":{"type":"insufficient_quota","message":"Prompt exceeds max length"}}),
            ),
            (413, json!({"detail":"Request body too large"})),
            (413, json!({"message":"Prompt exceeds max length"})),
            (
                413,
                json!({"error":"Input is too long for requested model"}),
            ),
            (
                422,
                json!({"error":{"param":"messages[0].content","message":"prompt is too long"}}),
            ),
            (
                422,
                json!({"detail":[{"loc":["body","prompt"],"msg":"prompt is too long"}]}),
            ),
            (
                400,
                json!({"error":{"type":"content_filter_error","message":"prompt is too long"}}),
            ),
            (
                400,
                json!({"error":{"code":"cyber_policy","message":"maximum context length exceeded"}}),
            ),
            (
                400,
                json!({"error":{"code":"invalid_context_length","message":"Invalid context length"}}),
            ),
            (
                400,
                json!({"message":"Unsupported context length parameter"}),
            ),
            (
                400,
                json!({"error":{"code":429,"message":"Prompt exceeds max length"}}),
            ),
            (
                400,
                json!({"error":{"message":"The field name is too long"}}),
            ),
            (400, json!({"error":{"code":"max_tokens_exceeded"}})),
        ] {
            assert!(
                http(
                    StatusCode::from_u16(status).unwrap(),
                    body.to_string().as_bytes()
                )
                .is_none(),
                "{body}"
            );
        }
        for status in [200, 401, 402, 403, 404, 408, 409, 429, 500, 503] {
            assert!(http(
                StatusCode::from_u16(status).unwrap(),
                br#"{"error":{"message":"Prompt exceeds max length"}}"#
            )
            .is_none());
            if status != 200 {
                assert!(event(&json!({"type":"error","status":status,"error":{"message":"Prompt exceeds max length"}})).is_none());
            }
        }
        assert!(event(&json!({"type":"error","body":{"status":429,"error":{"message":"Prompt exceeds max length"}}})).is_none());
        for message in [
            "The field prompt is too long",
            "Prompt is too long: maximum 500 characters",
            "Prompt exceeds max length of 4096 bytes",
        ] {
            assert!(http(StatusCode::BAD_REQUEST, message.as_bytes()).is_none());
        }
        for status in [402, 403, 429] {
            let frame = json!({"type":"error","status":status,"error":{"code":CODE,"message":"Prompt exceeds max length"}});
            assert!(event(&frame).is_none());
            assert!(matches!(
                super::super::response_semantics::classify_value(&frame),
                super::super::response_semantics::SemanticObservation::ErrorFrame(failure) if failure.code != CODE
            ));
        }
        assert!(event(&json!({"type":"response.failed","response":{"status_details":{"error":{"message":"Prompt exceeds max length"}}}})).is_some());
        assert!(
            event(&json!({"type":"response.output_text.delta","delta":"prompt is too long"}))
                .is_none()
        );
        assert!(event(
            &json!({"type":"message_delta","delta":{"stop_reason":"model_context_window_exceeded"}})
        )
        .is_none());
    }

    #[test]
    fn transport_envelopes_and_secret_redaction() {
        for body in [
            json!({"error":"Prompt exceeds max length"}),
            json!({"detail":"prompt is too long"}),
            json!({"detail":{"message":"Input is too long for requested model"}}),
            json!({"response":{"error":{"message":"Your input exceeds the context window of this model."}}}),
            json!({"error":{"code":"context_window_exceeded"}}),
            json!({"error":{"code":1261}}),
            json!({"code":"1261","message":"Prompt exceeds max length"}),
        ] {
            assert!(
                http(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    body.to_string().as_bytes()
                )
                .is_some(),
                "{body}"
            );
        }
        let input = br#"{"error":{"message":"prompt is too long: 20 tokens > 10 maximum https://private.test sk-hidden Bearer abcdefgh"}} "#;
        let rejection = http(StatusCode::PAYLOAD_TOO_LARGE, input).unwrap();
        assert!(rejection
            .message
            .starts_with("prompt is too long: 20 tokens > 10 maximum"));
        for secret in ["private.test", "sk-hidden", "abcdefgh"] {
            assert!(!rejection.message.contains(secret));
        }
    }
}
