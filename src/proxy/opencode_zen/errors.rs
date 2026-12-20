use super::{CooldownScope, LaneProfile};
use crate::proxy::ProxyError;
use http::{HeaderMap, StatusCode};
use serde_json::Value;

pub(super) const GATE_GUIDANCE: &str =
    "Zen requires OpenCode for this free-model request. Do not retry it automatically.";

// The upstream refusal and its local cooldown carry the same instruction.
// A normal 429, even with a long Retry-After, remains a transient limit.
pub(in crate::proxy) fn is_free_lane_gate(message: &str) -> bool {
    (message.starts_with("OpenCode Zen upstream request_gate: ")
        && message.contains("; category=free_lane_gate;"))
        || message.starts_with("OpenCode Zen public lane is cooling down; category=local_cooldown; scope=request_profile; cause=free_lane_gate;")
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
            .and_then(|v| {
                v.parse::<u64>().ok().or_else(|| {
                    httpdate::parse_http_date(v).ok().map(|date| {
                        date.duration_since(std::time::SystemTime::now())
                            .unwrap_or_default()
                            .as_secs()
                    })
                })
            })
            .map(|n| n.min(86400));
        Self {
            request_id,
            retry_after,
        }
    }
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
