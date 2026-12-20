//! Optional diagnostics for lossy OAuth Responses translations. Only fixed
//! field names are safe to emit. Never include user values or tool arguments.
use super::ProxyError;
use axum::http::HeaderMap;
use serde_json::Value;

pub(super) fn strict(headers: &HeaderMap) -> Result<bool, ProxyError> {
    let mut values = headers.get_all("x-codex-strict-compatibility").iter();
    let Some(value) = values.next() else {
        return Ok(false);
    };
    if values.next().is_none() {
        match value
            .to_str()
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Ok("true" | "1") => return Ok(true),
            Ok("false" | "0") => return Ok(false),
            _ => {}
        }
    }
    Err(ProxyError::bad_request(
        "invalid x-codex-strict-compatibility header",
    ))
}

pub(super) fn enabled(strict: bool) -> bool {
    strict || tracing::enabled!(tracing::Level::DEBUG)
}

pub(super) fn check_bytes(raw: &[u8], wire: &[u8], strict: bool) -> Result<(), ProxyError> {
    if !enabled(strict) {
        return Ok(());
    }
    let parse = |bytes: &[u8]| {
        serde_json::from_slice(bytes)
            .map_err(|_| ProxyError::bad_request("invalid Codex request JSON"))
    };
    check(&parse(raw)?, &parse(wire)?, strict)
}

pub(super) fn check(raw: &Value, wire: &Value, strict: bool) -> Result<(), ProxyError> {
    let mut fields = Vec::new();
    for key in [
        "temperature",
        "top_p",
        "frequency_penalty",
        "presence_penalty",
        "logit_bias",
        "logprobs",
        "top_logprobs",
        "n",
        "stop",
        "seed",
        "response_format",
        "prompt_cache_retention",
        "metadata",
        "safety_identifier",
        "user",
        "conversation",
        "background",
        "store",
        "service_tier",
        "parallel_tool_calls",
    ] {
        if !raw[key].is_null() && raw[key] != wire[key] {
            fields.push(key);
        }
    }
    let reference_count = |v: &Value| {
        v["input"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|i| i["type"] == "item_reference")
            .count()
    };
    if reference_count(raw) != reference_count(wire) {
        fields.push("input.item_reference");
    }
    if !raw["stream_options"].is_null() && raw["stream_options"] != wire["stream_options"] {
        fields.push("stream_options");
    }
    if !raw["include"].is_null()
        && !raw["include"].as_array().is_some_and(|items| {
            items
                .iter()
                .all(|item| wire["include"].as_array().is_some_and(|a| a.contains(item)))
        })
    {
        fields.push("include");
    }
    if !raw["tools"].is_null()
        && raw["tools"].as_array().map(Vec::len) != wire["tools"].as_array().map(Vec::len)
    {
        fields.push("tools");
    }
    if !raw["tool_choice"].is_null() && wire["tool_choice"].is_null() {
        fields.push("tool_choice");
    }
    if let Some(format) = raw.pointer("/text/format") {
        if wire.pointer("/text/format") != Some(format) {
            fields.push("text.format");
        }
    }
    if raw
        .pointer("/reasoning/effort")
        .or(raw.get("reasoning_effort"))
        .is_some_and(|v| !v.is_null())
        && wire.pointer("/reasoning/effort").is_none()
    {
        fields.push("reasoning.effort");
    }
    if fields.is_empty() {
        return Ok(());
    }
    tracing::debug!(?fields, strict, "Codex compatibility adjustments");
    if strict {
        return Err(ProxyError::bad_request(format!(
            "{}{}",
            ProxyError::CODEX_UNSUPPORTED_PREFIX,
            fields.join(",")
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn codex_strict_reports_only_static_field_names() {
        let raw = json!({"temperature":0.2,"store":true,"include":["sensitive"],"tools":[{"name":"sensitive"}]});
        let wire = json!({"store":false,"tools":[]});
        check(&raw, &wire, false).unwrap();
        let error = check(&raw, &wire, true).unwrap_err();
        assert_eq!(error.error_code(), "unsupported_feature");
        assert_eq!(
            error.error_details().unwrap()["fields"],
            json!(["temperature", "store", "include", "tools"])
        );
        assert!(!error.message.contains("sensitive"));
        let mut headers = HeaderMap::new();
        assert!(!strict(&headers).unwrap());
        headers.insert("x-codex-strict-compatibility", "true".parse().unwrap());
        assert!(strict(&headers).unwrap());
        headers.append("x-codex-strict-compatibility", "false".parse().unwrap());
        assert!(strict(&headers).is_err());
    }
}
