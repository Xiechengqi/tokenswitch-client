use axum::http::HeaderMap;
use serde_json::Value;

const CLAUDE_CODE_BETA: &str = "claude-code-20250219";
const HELPER_MODEL: &str = "claude-haiku-4-5-20251001";

const HELPER_CORE_WITH_REDACTION: &str = "oauth-2025-04-20,interleaved-thinking-2025-05-14,redact-thinking-2026-02-12,thinking-token-count-2026-05-13,context-management-2025-06-27,prompt-caching-scope-2026-01-05";
const HELPER_CORE_WITHOUT_REDACTION: &str = "oauth-2025-04-20,interleaved-thinking-2025-05-14,thinking-token-count-2026-05-13,context-management-2025-06-27,prompt-caching-scope-2026-01-05";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClaudeClientClass {
    NativeCli,
    SdkCli,
    VsCode,
    NativeHelper,
    ThirdPartyAnthropic,
}

impl ClaudeClientClass {
    pub(crate) fn is_confirmed_native(self) -> bool {
        !matches!(self, Self::ThirdPartyAnthropic)
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::NativeCli => "native_cli",
            Self::SdkCli => "sdk_cli",
            Self::VsCode => "vscode",
            Self::NativeHelper => "native_helper",
            Self::ThirdPartyAnthropic => "third_party_anthropic",
        }
    }
}

pub(crate) fn detect_claude_client(
    headers: &HeaderMap,
    body: &Value,
    count_tokens: bool,
) -> ClaudeClientClass {
    let user_agent = header(headers, "user-agent").unwrap_or_default();
    let Some(entrypoint) = parse_native_user_agent(user_agent) else {
        return ClaudeClientClass::ThirdPartyAnthropic;
    };
    if !matches!(header(headers, "x-app"), Some("cli" | "cli-bg")) {
        return ClaudeClientClass::ThirdPartyAnthropic;
    }

    if ["user-agent", "x-app"]
        .iter()
        .any(|name| headers.get_all(*name).iter().count() != 1)
        || !declared_entrypoints_match(body, entrypoint)
    {
        return ClaudeClientClass::ThirdPartyAnthropic;
    }
    let metadata = metadata_is_native(body, count_tokens);
    let beta = normalized_beta_header(headers);
    let standard = beta.split(',').any(|item| item == CLAUDE_CODE_BETA) && metadata;
    if standard {
        return match entrypoint {
            "cli" => ClaudeClientClass::NativeCli,
            "sdk-cli" | "sdk-ts" => ClaudeClientClass::SdkCli,
            "claude-vscode" => ClaudeClientClass::VsCode,
            _ => ClaudeClientClass::ThirdPartyAnthropic,
        };
    }

    if metadata
        && !count_tokens
        && ((entrypoint == "cli" && helper_profile_matches(&beta, body))
            || haiku55_helper(headers, body, &beta, user_agent, entrypoint))
    {
        return ClaudeClientClass::NativeHelper;
    }
    ClaudeClientClass::ThirdPartyAnthropic
}

fn parse_native_user_agent(user_agent: &str) -> Option<&str> {
    let user_agent = user_agent.trim();
    let version = user_agent.strip_prefix("claude-cli/")?;
    let (version, details) = version.split_once(" (external, ")?;
    crate::domain::claude_cli::public_cli_version_parts(version)?;
    crate::domain::claude_cli::claude_cli_version_from_user_agent(user_agent)?;
    let details = details.strip_suffix(')')?;
    let entrypoint = details.split(',').next()?.trim();
    matches!(entrypoint, "cli" | "sdk-cli" | "sdk-ts" | "claude-vscode").then_some(entrypoint)
}

fn declared_entrypoints_match(body: &Value, entrypoint: &str) -> bool {
    if let Some(raw) = body
        .pointer("/metadata/user_id")
        .and_then(Value::as_str)
        .filter(|s| s.trim_start().starts_with('{'))
    {
        if raw.len() > 2048 {
            return false;
        }
        let Ok(identity) = serde_json::from_str::<Value>(raw) else {
            return false;
        };
        if identity
            .get("cc_entrypoint")
            .is_some_and(|entry| entry != entrypoint)
        {
            return false;
        }
    }
    body.pointer("/system/0/text")
        .and_then(Value::as_str)
        .and_then(|s| s.strip_prefix("x-anthropic-billing-header:"))
        .is_none_or(|s| {
            s.split(';')
                .filter_map(|f| f.trim().strip_prefix("cc_entrypoint="))
                .all(|v| v == entrypoint)
        })
}

// Helpers omit the usual Claude Code beta. Match the bounded protocol shape,
// never user text, before allowing a native helper to keep its identity.
fn haiku55_helper(
    headers: &HeaderMap,
    body: &Value,
    beta: &str,
    ua: &str,
    entrypoint: &str,
) -> bool {
    // CLI 2.1.355 uses the full output budget for its streaming search
    // subrequest. Keep the small bound for titles and other helpers.
    let measured_search = body["max_tokens"] == 128_000
        && body["stream"] == true
        && body["tool_choice"]["type"] == "auto"
        && body["tools"][0]["type"] == "web_search_20250305"
        && body["tools"][0]["max_uses"] == 8;
    if body["model"] != "claude-haiku-5-5"
        || !(measured_search
            || body["max_tokens"]
                .as_u64()
                .is_some_and(|n| (1..=8192).contains(&n)))
        || body["messages"]
            .as_array()
            .is_none_or(|m| m.len() != 1 || m[0]["role"] != "user")
        || body["metadata"].as_object().is_none_or(|m| m.len() != 1)
        || headers.contains_key("x-stainless-async")
    {
        return false;
    }
    for (key, value) in [
        ("accept", "application/json"),
        ("content-type", "application/json"),
        ("x-stainless-lang", "js"),
        ("x-stainless-runtime", "node"),
        ("x-stainless-retry-count", "0"),
        ("x-stainless-timeout", "600"),
        ("anthropic-version", "2023-06-01"),
        ("anthropic-dangerous-direct-browser-access", "true"),
        ("accept-encoding", "gzip, deflate, br, zstd"),
    ] {
        if header(headers, key) != Some(value) || headers.get_all(key).iter().count() != 1 {
            return false;
        }
    }
    let Some(raw) = body["metadata"]["user_id"].as_str() else {
        return false;
    };
    let Some(identity) = crate::domain::claude_identity::parse_metadata_identity(raw) else {
        return false;
    };
    let Ok(metadata) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    let Some(fields) = metadata.as_object() else {
        return false;
    };
    if header(headers, "x-claude-code-session-id") != Some(&identity.session_id)
        || fields.keys().any(|key| {
            !matches!(
                key.as_str(),
                "device_id" | "account_uuid" | "session_id" | "parent_session_id" | "cc_entrypoint"
            )
        })
    {
        return false;
    }
    if [
        "x-stainless-os",
        "x-stainless-arch",
        "x-stainless-package-version",
        "x-stainless-runtime-version",
        "x-claude-code-session-id",
    ]
    .iter()
    .any(|key| {
        headers.get_all(*key).iter().count() != 1 || header(headers, key).is_none_or(str::is_empty)
    }) || header(headers, "x-client-request-id")
        .is_some_and(|v| uuid::Uuid::parse_str(v).is_err())
        || header(headers, "x-stainless-package-version")
            .and_then(crate::domain::claude_cli::public_cli_version_parts)
            .is_none()
        || header(headers, "x-stainless-runtime-version")
            .and_then(|s| s.strip_prefix('v'))
            .and_then(crate::domain::claude_cli::public_cli_version_parts)
            .is_none()
        || ![
            "interleaved-thinking-2025-05-14",
            "thinking-token-count-2026-05-13",
            "context-management-2025-06-27",
        ]
        .iter()
        .all(|tag| beta.split(',').any(|s| s == *tag))
    {
        return false;
    }
    let Some(billing) = body
        .pointer("/system/0/text")
        .and_then(Value::as_str)
        .and_then(|s| s.strip_prefix("x-anthropic-billing-header:"))
    else {
        return false;
    };
    let field = |key: &str| {
        billing
            .split(';')
            .find_map(|part| part.trim().strip_prefix(key))
    };
    let Some(version) = crate::domain::claude_cli::claude_cli_version_from_user_agent(ua) else {
        return false;
    };
    let version_matches = field("cc_version=").is_some_and(|v| {
        v == version
            || v.strip_prefix(&version)
                .and_then(|suffix| suffix.strip_prefix('.'))
                .is_some_and(|s| s.len() == 3 && s.bytes().all(|c| c.is_ascii_hexdigit()))
    });
    let identity = body.pointer("/system/1/text").and_then(Value::as_str);
    let known_identity = matches!(identity, Some(
        crate::domain::claude_cli::CLAUDE_CODE_IDENTITY_TEXT
        | "You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK."
        | "You are a Claude agent, built on Anthropic's Claude Agent SDK."
    ));
    if field("cc_entrypoint=") != Some(entrypoint) || !version_matches || !known_identity {
        return false;
    }
    match body["tools"].as_array().map(Vec::as_slice) {
        Some([]) => {
            let format = &body["output_config"]["format"];
            let schema = &format["schema"];
            format["type"] == "json_schema"
                && schema["type"] == "object"
                && schema["properties"]
                    .as_object()
                    .is_some_and(|p| p.len() == 1)
                && schema["properties"]["title"]["type"] == "string"
                && schema["required"] == serde_json::json!(["title"])
                && schema["additionalProperties"] == false
        }
        Some([tool]) => {
            tool["name"] == "web_search"
                && tool["type"].as_str().is_some_and(|s| {
                    s.starts_with("web_search_")
                        && s.len() == 19
                        && s[11..].bytes().all(|b| b.is_ascii_digit())
                })
        }
        _ => false,
    }
}

fn metadata_is_native(body: &Value, count_tokens: bool) -> bool {
    if count_tokens {
        return true;
    }
    let Some(metadata) = body.get("metadata").and_then(Value::as_object) else {
        return false;
    };
    metadata
        .get("user_id")
        .and_then(Value::as_str)
        .is_some_and(valid_user_id)
        || metadata
            .get("session_id")
            .or_else(|| metadata.get("sessionId"))
            .and_then(Value::as_str)
            .is_some_and(valid_identifier)
}

fn valid_user_id(value: &str) -> bool {
    crate::domain::claude_identity::parse_metadata_identity(value).is_some()
        || (value.starts_with("user_")
            && value.contains("_account_")
            && crate::domain::claude_identity::session_from_metadata_user_id(value).is_some())
}

fn valid_identifier(value: &str) -> bool {
    crate::domain::claude_identity::valid_session_identifier(value.trim())
}

fn helper_profile_matches(beta: &str, body: &Value) -> bool {
    if body.get("model").and_then(Value::as_str) != Some(HELPER_MODEL) {
        return false;
    }
    let core = beta == HELPER_CORE_WITH_REDACTION
        || beta == HELPER_CORE_WITHOUT_REDACTION
        || helper_trailing_profile(beta, HELPER_CORE_WITH_REDACTION)
        || helper_trailing_profile(beta, HELPER_CORE_WITHOUT_REDACTION)
        || beta == "oauth-2025-04-20,interleaved-thinking-2025-05-14,redact-thinking-2026-02-12,context-management-2025-06-27,prompt-caching-scope-2026-01-05";
    if !core {
        return false;
    }
    let max_tokens = body.get("max_tokens").and_then(Value::as_u64);
    let messages = body.get("messages").and_then(Value::as_array);
    max_tokens.is_some_and(|value| value > 0 && value <= 8_192)
        && messages.is_some_and(|messages| !messages.is_empty())
        && body
            .get("tools")
            .is_none_or(|tools| tools.as_array().is_some_and(|tools| tools.len() <= 2))
}

fn helper_trailing_profile(beta: &str, core: &str) -> bool {
    let Some(trailing) = beta
        .strip_prefix(core)
        .and_then(|value| value.strip_prefix(','))
    else {
        return false;
    };
    matches!(
        trailing,
        "structured-outputs-2025-12-15"
            | "structured-outputs-2025-12-15,fallback-credit-2026-06-01"
            | "advisor-tool-2026-03-01,structured-outputs-2025-12-15,cache-diagnosis-2026-04-07"
    )
}

fn normalized_beta_header(headers: &HeaderMap) -> String {
    headers
        .get_all("anthropic-beta")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(",")
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use serde_json::json;

    fn native_headers(beta: &'static str, entrypoint: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-app", HeaderValue::from_static("cli"));
        headers.insert(
            "user-agent",
            HeaderValue::from_str(&format!("claude-cli/2.1.258 (external, {entrypoint})")).unwrap(),
        );
        headers.insert("anthropic-beta", HeaderValue::from_static(beta));
        headers
    }

    #[test]
    fn standard_native_requires_all_strong_signals() {
        let body = json!({"metadata":{"user_id":"user_a_account__session_abc"}});
        let headers = native_headers(CLAUDE_CODE_BETA, "cli");
        assert_eq!(
            detect_claude_client(&headers, &body, false),
            ClaudeClientClass::NativeCli
        );

        let mut no_x_app = headers.clone();
        no_x_app.remove("x-app");
        assert_eq!(
            detect_claude_client(&no_x_app, &body, false),
            ClaudeClientClass::ThirdPartyAnthropic
        );
        assert_eq!(
            detect_claude_client(&headers, &json!({}), false),
            ClaudeClientClass::ThirdPartyAnthropic
        );
    }

    #[test]
    fn fable52_modern_metadata_recognizes_measured_entrypoints_not_ua_alone() {
        let identity=json!({"device_id":"f".repeat(64),"account_uuid":"", "session_id":"11111111-2222-4333-8444-555555555555"}).to_string();
        let body = json!({"metadata":{"user_id":identity}});
        for entry in ["cli", "sdk-cli", "sdk-ts", "claude-vscode"] {
            let mut headers = native_headers(CLAUDE_CODE_BETA, entry);
            headers.insert("x-app", HeaderValue::from_static("cli-bg"));
            assert!(detect_claude_client(&headers, &body, false).is_confirmed_native());
            headers.remove("anthropic-beta");
            assert_eq!(
                detect_claude_client(&headers, &body, false),
                ClaudeClientClass::ThirdPartyAnthropic
            );
        }
        assert!(
            detect_claude_client(&native_headers(CLAUDE_CODE_BETA, "cli"), &json!({}), true)
                .is_confirmed_native()
        );
        assert!(
            !detect_claude_client(&native_headers(CLAUDE_CODE_BETA, "sdk-py"), &body, false)
                .is_confirmed_native()
        );
    }

    #[test]
    fn user_agent_alone_never_confirms_native() {
        let headers = native_headers("", "cli");
        assert_eq!(
            detect_claude_client(&headers, &json!({}), false),
            ClaudeClientClass::ThirdPartyAnthropic
        );
    }

    #[test]
    fn claude_haiku55_helpers_require_agreeing_identity_headers_and_body() {
        let session = "11111111-2222-4333-8444-555555555555";
        for entry in ["cli", "sdk-ts", "sdk-cli"] {
            let mut headers = native_headers(HELPER_CORE_WITHOUT_REDACTION, entry);
            for (name, value) in [
                ("accept", "application/json"),
                ("content-type", "application/json"),
                ("x-stainless-lang", "js"),
                ("x-stainless-runtime", "node"),
                ("x-stainless-retry-count", "0"),
                ("x-stainless-timeout", "600"),
                ("anthropic-version", "2023-06-01"),
                ("anthropic-dangerous-direct-browser-access", "true"),
                ("accept-encoding", "gzip, deflate, br, zstd"),
                ("x-stainless-package-version", "0.128.0"),
                ("x-stainless-runtime-version", "v26.12.1"),
                ("x-stainless-os", "Linux"),
                ("x-stainless-arch", "x64"),
                ("x-claude-code-session-id", session),
            ] {
                headers.insert(name, value.parse().unwrap());
            }
            headers.insert(
                "user-agent",
                format!("claude-cli/2.1.345 (external, {entry})")
                    .parse()
                    .unwrap(),
            );
            let identity = json!({"device_id":"f".repeat(64),"account_uuid":"","session_id":session,"cc_entrypoint":entry});
            let mut input = json!({"model":"claude-haiku-5-5","max_tokens":1024,"metadata":{"user_id":identity.to_string()},
                "messages":[{"role":"user","content":"title"}],"tools":[],
                "output_config":{"format":{"type":"json_schema","schema":{"type":"object","properties":{"title":{"type":"string"}},"required":["title"],"additionalProperties":false}}},
                "system":[{"type":"text","text":format!("x-anthropic-billing-header: cc_version=2.1.345.abc; cc_entrypoint={entry};")},{"type":"text","text":crate::domain::claude_cli::CLAUDE_CODE_IDENTITY_TEXT}]});
            let class = |body: &Value| detect_claude_client(&headers, body, false);
            assert_eq!(class(&input), ClaudeClientClass::NativeHelper);
            input["output_config"] = Value::Null;
            assert_eq!(class(&input), ClaudeClientClass::ThirdPartyAnthropic);
            input["tools"] = json!([{"name":"web_search","type":"web_search_20250305"}]);
            assert_eq!(class(&input), ClaudeClientClass::NativeHelper);
            input["max_tokens"] = json!(128000);
            assert_eq!(class(&input), ClaudeClientClass::ThirdPartyAnthropic);
            input["stream"] = json!(true);
            input["tool_choice"] = json!({"type":"auto"});
            input["tools"][0]["max_uses"] = json!(8);
            input["system"][1]["text"] =
                json!("You are a Claude agent, built on Anthropic's Claude Agent SDK.");
            assert_eq!(class(&input), ClaudeClientClass::NativeHelper);
            for (path, value) in [
                ("/max_tokens", json!(128001)),
                ("/stream", json!(false)),
                ("/tool_choice/type", json!("any")),
                ("/tools/0/max_uses", json!(9)),
                ("/tools/0/type", json!("web_search_20260101")),
                ("/tools/0/name", json!("other")),
            ] {
                let mut bad = input.clone();
                *bad.pointer_mut(path).unwrap() = value;
                assert_eq!(class(&bad), ClaudeClientClass::ThirdPartyAnthropic);
            }
            for field in ["cc_entrypoint", "session_id", "unexpected"] {
                let mut bad = identity.clone();
                bad[field] = json!("different");
                input["metadata"]["user_id"] = json!(bad.to_string());
                assert_eq!(class(&input), ClaudeClientClass::ThirdPartyAnthropic);
            }
            input["metadata"]["user_id"] = json!(identity.to_string());
            headers.remove("x-stainless-lang");
            assert_eq!(
                detect_claude_client(&headers, &input, false),
                ClaudeClientClass::ThirdPartyAnthropic
            );
        }
    }

    #[test]
    fn exact_markerless_helper_profile_is_confirmed() {
        let headers = native_headers(HELPER_CORE_WITH_REDACTION, "cli");
        let body = json!({
            "model": HELPER_MODEL,
            "max_tokens": 1024,
            "metadata": {"user_id":"user_a_account__session_abc"},
            "messages": [{"role":"user","content":"classify"}]
        });
        assert_eq!(
            detect_claude_client(&headers, &body, false),
            ClaudeClientClass::NativeHelper
        );

        let mut near_miss = headers;
        near_miss.insert(
            "anthropic-beta",
            HeaderValue::from_static("oauth-2025-04-20,interleaved-thinking-2025-05-14"),
        );
        assert_eq!(
            detect_claude_client(&near_miss, &body, false),
            ClaudeClientClass::ThirdPartyAnthropic
        );
    }
}
