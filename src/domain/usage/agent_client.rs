//! Agent client identity recorded on Usage logs.
//!
//! A client is the agent program that sent a request (Claude Code, Codex CLI,
//! WorkBuddy and so on), told apart from the App surface it used. The identity
//! comes from request headers that the caller reports about itself, so it is
//! observation only: it never takes part in authorization, routing, quota or
//! billing. Only the family and a normalized version are stored; the raw
//! `User-Agent` is never persisted.
//!
//! Family keys match `assets/contract/agent-clients.json` and, where the Router
//! knows the client, its `agent_detect` keys.

use serde::Serialize;

/// Longest stored version string.
pub const CLIENT_VERSION_MAX_LEN: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub enum AgentClientFamily {
    #[serde(rename = "claude-code")]
    ClaudeCode,
    #[serde(rename = "codex")]
    Codex,
    #[serde(rename = "workbuddy")]
    WorkBuddy,
    #[serde(rename = "codebuddy")]
    CodeBuddy,
    #[serde(rename = "opencode")]
    OpenCode,
    #[serde(rename = "grok")]
    Grok,
    #[serde(rename = "gemini-cli")]
    GeminiCli,
    #[serde(rename = "pi")]
    Pi,
    #[serde(rename = "agy")]
    Agy,
    #[serde(rename = "freehand")]
    FreeHand,
    /// Any request whose headers match no known client, including SDKs and
    /// plain HTTP tools such as curl.
    #[serde(rename = "other")]
    Other,
}

impl AgentClientFamily {
    pub const ALL: [AgentClientFamily; 11] = [
        AgentClientFamily::ClaudeCode,
        AgentClientFamily::Codex,
        AgentClientFamily::WorkBuddy,
        AgentClientFamily::CodeBuddy,
        AgentClientFamily::OpenCode,
        AgentClientFamily::Grok,
        AgentClientFamily::GeminiCli,
        AgentClientFamily::Pi,
        AgentClientFamily::Agy,
        AgentClientFamily::FreeHand,
        AgentClientFamily::Other,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            AgentClientFamily::ClaudeCode => "claude-code",
            AgentClientFamily::Codex => "codex",
            AgentClientFamily::WorkBuddy => "workbuddy",
            AgentClientFamily::CodeBuddy => "codebuddy",
            AgentClientFamily::OpenCode => "opencode",
            AgentClientFamily::Grok => "grok",
            AgentClientFamily::GeminiCli => "gemini-cli",
            AgentClientFamily::Pi => "pi",
            AgentClientFamily::Agy => "agy",
            AgentClientFamily::FreeHand => "freehand",
            AgentClientFamily::Other => "other",
        }
    }

    /// Exact stored key. Unknown keys, for example from a newer binary, are
    /// read as `None` and shown as unknown rather than rejected.
    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|family| family.as_str() == raw)
    }
}

impl std::fmt::Display for AgentClientFamily {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentClient {
    pub family: AgentClientFamily,
    pub version: Option<String>,
}

impl AgentClient {
    pub fn other() -> Self {
        Self {
            family: AgentClientFamily::Other,
            version: None,
        }
    }

    /// `version` is normalized; one that cannot be stored safely is dropped.
    pub fn new(family: AgentClientFamily, version: Option<&str>) -> Self {
        Self {
            family,
            version: version.and_then(normalize_client_version),
        }
    }
}

/// A version is kept only when it starts with an ASCII digit, has at most
/// [`CLIENT_VERSION_MAX_LEN`] characters and uses `[0-9A-Za-z.+-]`. Anything
/// else is dropped instead of truncated, so a stored value is always a real
/// version string and never arbitrary header text.
pub fn normalize_client_version(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let valid = !raw.is_empty()
        && raw.len() <= CLIENT_VERSION_MAX_LEN
        && raw.starts_with(|ch: char| ch.is_ascii_digit())
        && raw
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'-'));
    valid.then(|| raw.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_client_family_keys_round_trip() {
        for family in AgentClientFamily::ALL {
            assert_eq!(AgentClientFamily::parse(family.as_str()), Some(family));
            assert_eq!(
                serde_json::to_value(family).unwrap(),
                serde_json::Value::String(family.as_str().into())
            );
        }
        assert_eq!(AgentClientFamily::parse("Claude-Code"), None);
        assert_eq!(AgentClientFamily::parse("future-client"), None);
    }

    #[test]
    fn agent_client_version_keeps_only_bounded_version_strings() {
        for (raw, expected) in [
            ("2.1.341", Some("2.1.341")),
            (" 0.175.0 ", Some("0.175.0")),
            ("5.11.3-beta.1+build.7", Some("5.11.3-beta.1+build.7")),
            ("1.19.6", Some("1.19.6")),
            ("", None),
            ("latest", None),
            ("v1.2.3", None),
            ("1.2.3 (linux)", None),
            ("1.2.3;rm", None),
            ("1.2.3/extra", None),
            ("1.2.\u{0}3", None),
            ("1.2.3é", None),
        ] {
            assert_eq!(
                normalize_client_version(raw).as_deref(),
                expected,
                "{raw:?}"
            );
        }
        let long = format!("1.{}", "0".repeat(CLIENT_VERSION_MAX_LEN));
        assert_eq!(normalize_client_version(&long), None);
        let longest = format!("1.{}", "0".repeat(CLIENT_VERSION_MAX_LEN - 2));
        assert_eq!(normalize_client_version(&longest), Some(longest.clone()));
    }
}
