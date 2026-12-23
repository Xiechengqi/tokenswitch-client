//! Upstream facts only. Never inspect prompt text or infer user intent from a message.
use super::ProxyError;
use axum::http::StatusCode;
use serde_json::Value;

pub(crate) const HEADER: &str = "x-tokenswitch-internal-policy";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Signal {
    Cyber,
    Policy,
    Safety,
    Moderation,
    Prompt,
    Grok,
    Filtered,
    Refusal,
    Ambiguous,
}

impl Signal {
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::Cyber => "cyber_policy",
            Self::Policy => "content_policy_violation",
            Self::Safety => "safety_violation",
            Self::Moderation => "moderation_blocked",
            Self::Prompt => "prompt_blocked",
            Self::Grok => "grok_content_policy",
            Self::Filtered => "content_filter",
            Self::Refusal => "refusal",
            Self::Ambiguous => "ambiguous_rejection",
        }
    }

    pub(super) fn error(code: &str) -> Option<Self> {
        if code.len() > 64 {
            return None;
        }
        Some(
            match code
                .trim()
                .to_ascii_lowercase()
                .replace(['-', '.'], "_")
                .as_str()
            {
                "cyber_policy" => Self::Cyber,
                "content_policy_violation" => Self::Policy,
                "safety_violation" => Self::Safety,
                "moderation_blocked" => Self::Moderation,
                "prompt_blocked" => Self::Prompt,
                "content_filter" | "content_filter_error" => Self::Filtered,
                _ => return None,
            },
        )
    }

    pub(crate) fn failure(code: &str) -> Option<Self> {
        match code {
            "ambiguous_rejection" => Some(Self::Ambiguous),
            _ => Self::error(code),
        }
    }

    // Same private marker convention as the Devin adapter. Only construct this from
    // a parsed error envelope. The exact status and suffix are both checked.
    pub(super) fn into_error(self) -> ProxyError {
        ProxyError::bad_request(format!("[CC_POLICY] {}", self.reason()))
    }

    pub(crate) fn from_error(error: &ProxyError) -> Option<Self> {
        if error.status != StatusCode::BAD_REQUEST {
            return None;
        }
        let suffix = error.message.strip_prefix("[CC_POLICY] ")?;
        let signal = match suffix {
            "refusal" => Self::Refusal,
            "grok_content_policy" => Self::Grok,
            _ => Self::failure(suffix)?,
        };
        (signal.reason() == suffix).then_some(signal)
    }

    pub(super) fn from_envelope(error: &Value) -> Option<Self> {
        let code = error.get("code").and_then(Value::as_str);
        let kind = error.get("type").and_then(Value::as_str);
        let signal = match code {
            Some(code) => match Self::error(code) {
                Some(signal) => signal,
                None => return kind.and_then(Self::error).map(|_| Self::Ambiguous),
            },
            None => Self::error(kind?)?,
        };
        if code.is_some()
            && kind.is_some_and(|k| {
                !matches!(
                    k,
                    "invalid_request_error"
                        | "invalid_request"
                        | "permission_error"
                        | "error"
                        | "bad_request"
                ) && Self::error(k) != Some(signal)
            })
        {
            return Some(Self::Ambiguous);
        }
        Some(signal)
    }

    pub(super) fn http_error(status: StatusCode, bytes: &[u8]) -> Option<Self> {
        if !matches!(status.as_u16(), 400 | 403 | 422) || bytes.len() > 65536 {
            return None;
        }
        let doc: Value = serde_json::from_slice(bytes).ok()?;
        Self::from_envelope(
            doc.pointer("/response/error")
                .or_else(|| doc.get("error"))
                .unwrap_or(&doc),
        )
    }

    /// Called with a native provider document already parsed for usage.
    pub(super) fn document(v: &Value) -> Option<Self> {
        let response = v.get("response").unwrap_or(v);
        if let Some(error) = response.get("error").filter(|e| e.is_object()) {
            return Self::from_envelope(error);
        }
        if let Some(reason) = response
            .pointer("/promptFeedback/blockReason")
            .or_else(|| response.pointer("/prompt_feedback/block_reason"))
            .and_then(Value::as_str)
        {
            return Some(match reason {
                "SAFETY" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "MODEL_ARMOR" | "IMAGE_SAFETY" => {
                    Self::Prompt
                }
                _ => Self::Ambiguous,
            });
        }
        if response
            .pointer("/incomplete_details/reason")
            .and_then(Value::as_str)
            == Some("content_filter")
            || response
                .get("choices")
                .and_then(Value::as_array)
                .is_some_and(|list| list.iter().any(|v| v["finish_reason"] == "content_filter"))
            || response
                .get("candidates")
                .and_then(Value::as_array)
                .is_some_and(|list| {
                    list.iter().any(|v| {
                        super::gemini_semantics::finish_reason(v)
                            .is_some_and(super::gemini_semantics::is_content_filter)
                    })
                })
        {
            return Some(Self::Filtered);
        }
        if response["stop_reason"] == "refusal"
            || response["refusal"].is_string()
            || response["choices"]
                .as_array()
                .is_some_and(|list| list.iter().any(|v| v["message"]["refusal"].is_string()))
            || response["output"].as_array().is_some_and(|list| {
                list.iter().any(|v| {
                    v["content"]
                        .as_array()
                        .is_some_and(|parts| parts.iter().any(|p| p["type"] == "refusal"))
                })
            })
        {
            return Some(Self::Refusal);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn policy_envelopes_do_not_scan_text_or_generic_errors() {
        for (value, expected) in [
            (
                json!({"error":{"code":"cyber_policy"}}),
                Some(Signal::Cyber),
            ),
            (
                json!({"error":{"code":"cyber_policy","type":"invalid_request_error"}}),
                Some(Signal::Cyber),
            ),
            (
                json!({"error":{"code":"cyber_policy","type":"authentication_error"}}),
                Some(Signal::Ambiguous),
            ),
            (
                json!({"error":{"message":"cyber_policy","code":"server_error"}}),
                None,
            ),
            (
                json!({"promptFeedback":{"blockReason":"SAFETY"}}),
                Some(Signal::Prompt),
            ),
            (
                json!({"candidates":[{"finishReason":"SAFETY"}]}),
                Some(Signal::Filtered),
            ),
            (
                json!({"choices":[{"message":{"content":"content_filter"}}]}),
                None,
            ),
            (
                json!({"incomplete_details":{"reason":"max_output_tokens"}}),
                None,
            ),
            (
                json!({"incomplete_details":{"reason":"content_filter"}}),
                Some(Signal::Filtered),
            ),
            (
                json!({"output":[{"content":[{"type":"refusal"}]}]}),
                Some(Signal::Refusal),
            ),
            (json!({"stop_reason":"refusal"}), Some(Signal::Refusal)),
        ] {
            assert_eq!(Signal::document(&value), expected);
        }
        assert_eq!(
            Signal::http_error(
                StatusCode::TOO_MANY_REQUESTS,
                br#"{"error":{"code":"cyber_policy"}}"#
            ),
            None
        );
    }
}
