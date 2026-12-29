use super::{CooldownScope, LaneProfile};
use crate::proxy::ProxyError;
use http::{HeaderMap, StatusCode};
use serde_json::Value;

pub(super) const GATE_GUIDANCE: &str =
    "Zen free chat models require the OpenCode client. Waiting does not grant access. Do not retry automatically.";

// The upstream refusal and its local cooldown carry the same instruction.
// A normal 429, even with a long Retry-After, remains a transient limit.
pub(in crate::proxy) enum FreeLaneGate {
    Upstream,
    LocalCooldown,
}

pub(in crate::proxy) fn free_lane_gate(message: &str) -> Option<FreeLaneGate> {
    if message.starts_with("OpenCode Zen upstream request_gate: ")
        && message.contains("; category=free_lane_gate;")
    {
        Some(FreeLaneGate::Upstream)
    } else if message.starts_with("OpenCode Zen public lane is cooling down; category=local_cooldown; scope=request_profile; cause=free_lane_gate;") {
        Some(FreeLaneGate::LocalCooldown)
    } else {
        None
    }
}

// Only the driver creates these envelopes. Never match a marker inside a user
// message, a third-party error body, or an upstream request identifier.
pub(crate) fn diagnostic_category(message: &str) -> Option<&'static str> {
    if message.starts_with("OpenCode Zen public lane is cooling down; category=local_cooldown;") {
        return Some("local_cooldown");
    }
    if message.starts_with("OpenCode Zen admission ")
        && message.ends_with("; category=local_capacity")
    {
        return Some("local_capacity");
    }
    if message == "OpenCode Zen probe output budget is insufficient; category=probe_budget" {
        return Some("probe_budget");
    }
    if !message.starts_with("OpenCode Zen upstream ") {
        return None;
    }
    match message
        .split("; ")
        .find_map(|s| s.strip_prefix("category="))?
    {
        "free_lane_gate" if matches!(free_lane_gate(message), Some(FreeLaneGate::Upstream)) => {
            Some("free_lane_gate")
        }
        "free_usage_limit" => Some("free_usage_limit"),
        "free_tier_gate" => Some("free_tier_gate"),
        "region_rejected" => Some("region_rejected"),
        "front_proxy_refused" => Some("front_proxy_refused"),
        _ => None,
    }
}

pub(in crate::proxy) fn cooldown_cause(message: &str) -> Option<&'static str> {
    if diagnostic_category(message) != Some("local_cooldown") {
        return None;
    }
    message.split("; ").find_map(|field| match field {
        "cause=free_lane_gate" if free_lane_gate(message).is_some() => Some("free_lane_gate"),
        "cause=upstream_rate_limit" => Some("rate_limit"),
        "cause=upstream_access_rejected" => Some("access"),
        _ => None,
    })
}

pub(in crate::proxy) fn audit_rejection(
    error: &ProxyError,
) -> Option<crate::logging::AuditRejection> {
    let message = error.client_message();
    let reason = diagnostic_category(message).or_else(|| {
        if !message.starts_with("OpenCode Zen upstream ") {
            return None;
        }
        match error.status.as_u16() {
            401 | 403 => Some("access"),
            429 => Some("rate_limit"),
            _ => None,
        }
    })?;
    let source = match reason {
        "probe_budget" | "local_capacity" | "local_cooldown" => reason,
        _ if message
            .split_once(": ")
            .is_some_and(|(_, text)| text.starts_with("SSE mapped to HTTP ")) =>
        {
            "upstream_sse"
        }
        _ => "upstream_http",
    };
    Some(crate::logging::AuditRejection {
        source,
        reason: cooldown_cause(message).unwrap_or(reason),
        wait_seconds: error.retry_after_seconds(),
        retryable: error.retryable(),
    })
}

pub(in crate::proxy) struct UpstreamFailure {
    pub(in crate::proxy) error: ProxyError,
    pub(in crate::proxy) scope: CooldownScope,
}

#[derive(Default)]
pub(super) struct ResponseHints {
    request_id: Option<String>,
    pub(super) retry_after: Option<u64>,
}

impl From<&HeaderMap> for ResponseHints {
    fn from(headers: &HeaderMap) -> Self {
        let request_id = ["x-request-id", "request-id", "cf-ray"]
            .iter()
            .find_map(|name| headers.get(*name).and_then(|v| v.to_str().ok()))
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 128
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            })
            .map(str::to_owned);
        let retry_after = headers
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| retry_delay(v, std::time::SystemTime::now()));
        Self {
            request_id,
            retry_after,
        }
    }
}

fn retry_delay(value: &str, now: std::time::SystemTime) -> Option<u64> {
    let seconds = if !value.is_empty() && value.bytes().all(|c| c.is_ascii_digit()) {
        value.parse::<u64>().unwrap_or(u64::MAX)
    } else {
        let delay = httpdate::parse_http_date(value)
            .ok()?
            .duration_since(now)
            .unwrap_or_default();
        delay
            .as_secs()
            .saturating_add(u64::from(delay.subsec_nanos() != 0))
    };
    Some(seconds.min(86_400))
}

fn parameter_category(code: &str) -> Option<&'static str> {
    match code {
        "context_length_exceeded" | "context_window_exceeded" | "max_tokens_exceeded" => {
            Some("context_limit")
        }
        "unsupported_parameter" | "invalid_parameter" | "invalid_request_error" => {
            Some("parameter_rejected")
        }
        _ => None,
    }
}

/// Look only at the response envelope. Never infer a failure from a tool
/// argument, message text, or another user-controlled nested object.
fn error_detail(value: &Value) -> Option<&Value> {
    value
        .pointer("/response/error")
        .filter(|v| !v.is_null())
        .or_else(|| value.get("error").filter(|v| !v.is_null()))
}

pub(super) fn failed_document(value: &Value) -> bool {
    error_detail(value).is_some()
        || matches!(value["type"].as_str(), Some("error" | "response.failed"))
        || value["status"] == "failed"
        || value["response"]["status"] == "failed"
}

impl ResponseHints {
    fn failure(
        &self,
        status: StatusCode,
        detail: &Value,
        fallback_category: Option<&str>,
        stream: bool,
    ) -> UpstreamFailure {
        let kind = detail["type"].as_str().unwrap_or("");
        let code = detail["code"].as_str().unwrap_or(kind);
        let parameter = parameter_category(code).or_else(|| parameter_category(kind));
        let request_gate = status == StatusCode::TOO_MANY_REQUESTS
            && kind == "FreeUsageLimitError"
            && detail["message"]
                .as_str()
                .is_some_and(|m| m.contains("Free models work in OpenCode (https://opencode.ai)"));
        let scope = if request_gate {
            CooldownScope::RequestProfile
        } else if matches!(status.as_u16(), 401 | 403) {
            CooldownScope::Origin
        } else {
            CooldownScope::Model
        };
        let category = if request_gate {
            Some("free_lane_gate")
        } else {
            [kind, code]
                .into_iter()
                .find_map(|field| match field {
                    "FreeUsageLimitError" => Some("free_usage_limit"),
                    "FreeTierError" => Some("free_tier_gate"),
                    "RegionError" | "unsupported_country" | "region_not_supported" => {
                        Some("region_rejected")
                    }
                    _ => None,
                })
                .or(fallback_category)
                .or(parameter)
        };
        let class = if request_gate {
            "request_gate"
        } else {
            super::classify_upstream_status(status.as_u16())
        };
        let source = if stream { "SSE mapped to HTTP" } else { "HTTP" };
        let mut message = format!(
            "OpenCode Zen upstream {class}: {source} {}",
            status.as_u16()
        );
        if let Some(id) = &self.request_id {
            message.push_str(&format!("; request_id={id}"));
        }
        if let Some(category) = category {
            message.push_str(&format!("; category={category}"));
        }
        if request_gate {
            message.push_str("; ");
            message.push_str(GATE_GUIDANCE);
        }
        if let Some(seconds) = self.retry_after {
            message = format!("{}{seconds}]{message}", ProxyError::RETRY_AFTER_PREFIX);
        }
        let status = match status.as_u16() {
            401 | 403 | 429 => status,
            400 | 413 | 422 if parameter.is_some() && category == parameter => {
                StatusCode::BAD_REQUEST
            }
            503 if stream => StatusCode::SERVICE_UNAVAILABLE,
            _ => StatusCode::BAD_GATEWAY,
        };
        UpstreamFailure {
            error: ProxyError { status, message },
            scope,
        }
    }

    pub(super) fn stream_failure(
        &self,
        event: Option<&str>,
        value: &Value,
    ) -> Option<UpstreamFailure> {
        if !failed_document(value) && !matches!(event, Some("error" | "response.failed")) {
            return None;
        }
        let detail = error_detail(value).unwrap_or(value);
        // Error text is private and cannot establish quota or access scope.
        let status = [detail["code"].as_str(), detail["type"].as_str()]
            .into_iter()
            .flatten()
            .find_map(|code| {
                Some(match code {
                    "rate_limit_error"
                    | "rate_limit_exceeded"
                    | "insufficient_quota"
                    | "too_many_requests"
                    | "FreeUsageLimitError"
                    | "FreeTierError" => StatusCode::TOO_MANY_REQUESTS,
                    "authentication_error" | "invalid_api_key" => StatusCode::UNAUTHORIZED,
                    "permission_error"
                    | "permission_denied"
                    | "RegionError"
                    | "unsupported_country"
                    | "region_not_supported" => StatusCode::FORBIDDEN,
                    "overloaded_error" => StatusCode::SERVICE_UNAVAILABLE,
                    _ if parameter_category(code).is_some() => StatusCode::BAD_REQUEST,
                    _ => return None,
                })
            })
            .unwrap_or(StatusCode::BAD_GATEWAY);
        Some(self.failure(status, detail, None, true))
    }
}

pub(in crate::proxy) fn http_failure(
    status: StatusCode,
    headers: &HeaderMap,
    body: Option<&[u8]>,
) -> UpstreamFailure {
    let bytes = body.unwrap_or_default();
    let parsed = serde_json::from_slice::<Value>(bytes).ok();
    // Diagnostic prose and arbitrary request identifiers are not evidence of a
    // quota, region or access restriction. Only decode typed fields.
    let detail = parsed
        .as_ref()
        .map(|doc| error_detail(doc).unwrap_or(doc))
        .unwrap_or(&Value::Null);
    let start = bytes.trim_ascii_start();
    let category = (start
        .get(..14)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"<!doctype html"))
        || start
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"<html")))
    .then_some("front_proxy_refused");
    ResponseHints::from(headers).failure(status, detail, category, false)
}

pub(in crate::proxy) struct Generation {
    pub(in crate::proxy) plain_reasoning: Option<super::catalog::PlainReasoningField>,
    pub(in crate::proxy) origin: String,
    pub(in crate::proxy) model: String,
    pub(in crate::proxy) profile: LaneProfile,
    pub(in crate::proxy) request_id: String,
}

impl Generation {
    pub(super) fn observe(&self, failure: &UpstreamFailure) {
        super::observe_lane_error(
            &self.origin,
            &self.model,
            self.profile,
            failure.scope,
            &self.request_id,
            &failure.error,
        );
    }
}

#[test]
fn zen_error_categories_do_not_trust_unstructured_text_or_request_ids() {
    let mut headers = HeaderMap::new();
    headers.insert("x-request-id", "FreeTierError".parse().unwrap());
    let error = http_failure(
        StatusCode::TOO_MANY_REQUESTS,
        &headers,
        Some(br#"{"error":{"message":"RegionError FreeUsageLimitError private"}} "#),
    );
    assert!(!error.error.message.contains("category="));
    assert!(!error.error.message.contains("private"));
    let error = http_failure(StatusCode::FORBIDDEN, &headers, Some(b" <HTML>private"));
    assert!(error.error.message.contains("category=front_proxy_refused"));
}

#[test]
fn zen_retry_after_preserves_long_waits_and_rounds_http_dates_up() {
    use std::time::{Duration, UNIX_EPOCH};
    let now = UNIX_EPOCH + Duration::from_millis(1_800_000_000_999);
    for seconds in [0, 3599, 3600, 3823, 86400, 86401] {
        let expected = Some(seconds.min(86400));
        let date = httpdate::fmt_http_date(now + Duration::from_secs(seconds));
        assert_eq!(retry_delay(&date, now), expected);
        assert_eq!(retry_delay(&seconds.to_string(), now), expected);
    }
    assert_eq!(retry_delay("999999999999999999999", now), Some(86_400));
    assert_eq!(retry_delay("-1", now), None);
    assert_eq!(retry_delay("+300", now), None);
    assert_eq!(retry_delay("invalid", now), None);
    assert_eq!(ResponseHints::default().retry_after, None);
}

#[test]
fn zen_diagnostics_only_accept_driver_envelopes_and_same_typed_sse_rejections() {
    let detail = serde_json::json!({"error":{"type":"FreeUsageLimitError",
        "message":"Free models work in OpenCode (https://opencode.ai)"}});
    let hints = ResponseHints {
        request_id: None,
        retry_after: Some(3823),
    };
    let rejected = hints.stream_failure(Some("error"), &detail).unwrap().error;
    assert_eq!(
        diagnostic_category(rejected.client_message()),
        Some("free_lane_gate")
    );
    assert_eq!(rejected.status, 429);
    assert_eq!(rejected.retry_after_seconds(), Some(3823));
    assert!(!rejected.retryable());
    assert_eq!(
        diagnostic_category("private; category=free_lane_gate;"),
        None
    );
    assert_eq!(
        diagnostic_category(
            "OpenCode Zen upstream rate_limit: HTTP 429; request_id=free_lane_gate"
        ),
        None
    );
    let denied = http_failure(
        StatusCode::FORBIDDEN,
        &HeaderMap::new(),
        Some(detail.to_string().as_bytes()),
    );
    assert_ne!(
        diagnostic_category(denied.error.client_message()),
        Some("free_lane_gate")
    );
}
