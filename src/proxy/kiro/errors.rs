//! Map only known vendor codes. Never copy a diagnostic, header or tool argument into an error.
use axum::http::{HeaderMap, StatusCode};
use serde_json::{json, Value};

use crate::proxy::{ProxyError, ProxyRoute};

const CODES: &[&str] = &[
    "INSUFFICIENT_MODEL_CAPACITY",
    "MODEL_TEMPORARILY_UNAVAILABLE",
    "USER_REQUEST_RATE_EXCEEDED",
    "CREDIT_CONSUMPTION_RATE_EXCEEDED",
    "SERVICE_REQUEST_RATE_EXCEEDED",
    "MONTHLY_REQUEST_COUNT",
    "OVERAGE_REQUEST_LIMIT_EXCEEDED",
    "TEMPORARILY_SUSPENDED",
    "TOOL_USE_RESULT_MISMATCH",
    "TOOL_SCHEMA_INVALID",
    "THINKING_SIGNATURE_INVALID",
    "CONTENT_LENGTH_EXCEEDS_THRESHOLD",
];

pub(super) fn known(code: &str) -> Option<&'static str> {
    CODES.iter().copied().find(|candidate| *candidate == code)
}

pub(super) fn reason(value: &Value) -> Option<&'static str> {
    [
        "/reason",
        "/error/reason",
        "/code",
        "/error/code",
        "/__type",
    ]
    .iter()
    .find_map(|field| value.pointer(field)?.as_str().and_then(known))
}

pub(crate) fn event_status(code: &str) -> StatusCode {
    match code {
        "INSUFFICIENT_MODEL_CAPACITY" | "MODEL_TEMPORARILY_UNAVAILABLE" => {
            StatusCode::SERVICE_UNAVAILABLE
        }
        "USER_REQUEST_RATE_EXCEEDED"
        | "CREDIT_CONSUMPTION_RATE_EXCEEDED"
        | "SERVICE_REQUEST_RATE_EXCEEDED"
        | "MONTHLY_REQUEST_COUNT"
        | "OVERAGE_REQUEST_LIMIT_EXCEEDED" => StatusCode::TOO_MANY_REQUESTS,
        "TEMPORARILY_SUSPENDED" => StatusCode::FORBIDDEN,
        "TOOL_USE_RESULT_MISMATCH"
        | "TOOL_SCHEMA_INVALID"
        | "THINKING_SIGNATURE_INVALID"
        | "CONTENT_LENGTH_EXCEEDS_THRESHOLD" => StatusCode::BAD_REQUEST,
        _ => StatusCode::BAD_GATEWAY,
    }
}

pub(crate) fn event_code(message: &str) -> Option<&'static str> {
    message
        .strip_prefix('[')?
        .split_once("] ")
        .and_then(|(code, _)| known(code))
}

pub(crate) fn retry_after(headers: &HeaderMap) -> Option<u64> {
    let now = crate::infra::time::now_ms().min(i64::MAX as u128) as i64;
    let until = super::super::grok::retry_after_until_ms(headers, now)?;
    let seconds = (until.saturating_sub(now).max(0) as u64).div_ceil(1000);
    Some(seconds.clamp(1, 86_400))
}

pub(crate) fn failure(status: StatusCode, headers: &HeaderMap, body: &[u8]) -> ProxyError {
    let code = serde_json::from_slice::<Value>(body)
        .ok()
        .as_ref()
        .and_then(reason)
        .unwrap_or(match status {
            StatusCode::UNAUTHORIZED => "KIRO_AUTHENTICATION_FAILED",
            StatusCode::FORBIDDEN => "KIRO_ACCESS_DENIED",
            StatusCode::TOO_MANY_REQUESTS => "KIRO_RATE_LIMITED",
            StatusCode::BAD_REQUEST => "KIRO_INVALID_REQUEST",
            _ => "KIRO_UPSTREAM_ERROR",
        });
    let message = format!("[{code}] Kiro upstream request failed");
    if status == StatusCode::TOO_MANY_REQUESTS {
        return ProxyError::rate_limited(message, retry_after(headers).unwrap_or(60));
    }
    ProxyError { status, message }
}

pub(crate) fn error_body(route: ProxyRoute, error: &ProxyError) -> Value {
    let message = error.client_message();
    let code = message
        .strip_prefix('[')
        .and_then(|s| s.split_once(']'))
        .map(|p| p.0)
        .unwrap_or("KIRO_UPSTREAM_ERROR");
    let kind = match error.status {
        StatusCode::UNAUTHORIZED => "authentication_error",
        StatusCode::FORBIDDEN => "permission_error",
        StatusCode::TOO_MANY_REQUESTS => "rate_limit_error",
        StatusCode::SERVICE_UNAVAILABLE => "overloaded_error",
        status if status.is_client_error() => "invalid_request_error",
        _ => "api_error",
    };
    let mut value = json!({"error":{"type":kind,"code":code,"message":message}});
    if route == ProxyRoute::ClaudeMessages {
        value["type"] = json!("error");
    }
    value
}
