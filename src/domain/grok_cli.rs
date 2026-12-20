pub const GROK_CLI_BASE_URL: &str = "https://cli-chat-proxy.grok.com/v1";
pub const GROK_CLI_USER_URL: &str = "https://cli-chat-proxy.grok.com/v1/user?include=subscription";
pub const GROK_CLI_WEEKLY_BILLING_URL: &str =
    "https://cli-chat-proxy.grok.com/v1/billing?format=credits";
pub const GROK_CLI_MONTHLY_BILLING_URL: &str = "https://cli-chat-proxy.grok.com/v1/billing";
pub const GROK_SUBSCRIPTIONS_URL: &str = "https://grok.com/rest/subscriptions";
pub const GROK_TASK_USAGE_URL: &str = "https://grok.com/rest/tasks/usage";
const MINIMUM_GROK_CLI_VERSION: semver::Version = semver::Version::new(1, 0, 13);
pub const DEFAULT_GROK_CLI_VERSION: &str = "1.0.13";
pub const GROK_CLI_CLIENT_IDENTIFIER: &str = "grok-shell";
pub const DEFAULT_GROK_CLI_USER_AGENT: &str = "grok-shell/1.0.13 (linux; x86_64)";
pub const GROK_CLI_TOKEN_AUTH: &str = "xai-grok-cli";

#[cfg(test)]
pub(crate) static GROK_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) fn unified() -> bool {
    std::env::var("TOKENSWITCH_GROK_CLI_PROFILE").is_ok_and(|v| v.trim() == "unified")
}

/// Authentication, quota and media keep their independent identity contracts.
pub(crate) fn inference_identity() -> (String, String, Option<&'static str>) {
    identity_for_mode(unified())
}

fn identity_for_mode(unified: bool) -> (String, String, Option<&'static str>) {
    if unified {
        (
            "2.0.15".to_owned(),
            "Cursor-CLI/unknown".to_owned(),
            Some("headless"),
        )
    } else {
        (grok_cli_version(), grok_cli_user_agent(), None)
    }
}

pub fn grok_cli_version() -> String {
    std::env::var("TOKENSWITCH_GROK_CLI_VERSION")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| {
            value.len() <= 64
                && semver::Version::parse(value)
                    .is_ok_and(|version| version.cmp_precedence(&MINIMUM_GROK_CLI_VERSION).is_ge())
        })
        .unwrap_or_else(|| DEFAULT_GROK_CLI_VERSION.to_string())
}

pub fn grok_cli_user_agent() -> String {
    let version = grok_cli_version();
    if let Some(value) = std::env::var("TOKENSWITCH_GROK_CLI_USER_AGENT")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 256
                && value.strip_prefix("grok-shell/").is_none_or(|suffix| {
                    suffix.split_ascii_whitespace().next() == Some(version.as_str())
                })
                && value
                    .chars()
                    .all(|character| character == '\t' || !character.is_ascii_control())
        })
    {
        return value;
    }
    if version == DEFAULT_GROK_CLI_VERSION {
        DEFAULT_GROK_CLI_USER_AGENT.to_string()
    } else {
        format!("grok-shell/{version} (linux; x86_64)")
    }
}

/// Log only the fixed service host and the version selected for this request.
pub(crate) fn trace_outbound(operation: &'static str, url: &str, cli_version: Option<&str>) {
    let host = match url::Url::parse(url)
        .ok()
        .as_ref()
        .and_then(url::Url::host_str)
    {
        Some("cli-chat-proxy.grok.com") => "cli-chat-proxy.grok.com",
        Some("api.x.ai") => "api.x.ai",
        _ => "custom",
    };
    let version = cli_version
        .filter(|v| v.len() <= 64 && semver::Version::parse(v).is_ok())
        .unwrap_or("unspecified");
    tracing::debug!(
        operation,
        host,
        cli_version = version,
        "Grok outbound request"
    );
}

pub(crate) fn trace_outbound_headers(
    operation: &'static str,
    url: &str,
    headers: &[(String, String)],
) {
    let version = headers
        .iter()
        .rev()
        .find(|(name, _)| name.eq_ignore_ascii_case("x-grok-client-version"));
    trace_outbound(operation, url, version.map(|(_, value)| value.as_str()));
}

pub(crate) fn is_version_gate(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("x-grok-client-version")
        || message.contains("grok-shell@latest")
        || ((message.contains("grok") || message.contains("client version"))
            && [
                "out of date",
                "outdated",
                "too old",
                "minimum version",
                "unsupported version",
                "please update",
                "please upgrade",
            ]
            .iter()
            .any(|marker| message.contains(marker)))
}

/// Never relay vendor diagnostics containing private account or prompt data.
pub(crate) fn version_rejection(body: &[u8]) -> Option<String> {
    if body.len() > 16384 {
        return None;
    }
    let value = serde_json::from_slice::<serde_json::Value>(body).ok();
    let text = std::str::from_utf8(body).ok().filter(|_| value.is_none());
    let messages = ["/error/message", "/error", "/message", "/detail"]
        .into_iter()
        .filter_map(|p| value.as_ref()?.pointer(p)?.as_str())
        .chain(text);
    static MINIMUM: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)(?:update to version|upgrade to version|minimum version(?: is)?|requires version)[: ]+v?(\d{1,5}\.\d{1,5}\.\d{1,5})\b").unwrap()
    });
    for message in messages {
        if !is_version_gate(message) {
            continue;
        }
        let min = MINIMUM
            .captures(message)
            .map(|m| format!(", required >= {}", &m[1]))
            .unwrap_or_default();
        return Some(format!(
            "Grok CLI version rejected (current {}{min}). Review the server CLI profile.",
            inference_identity().0
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct EnvGuard {
        name: &'static str,
        previous: Option<String>,
    }

    impl EnvGuard {
        fn set(name: &'static str, value: &str) -> Self {
            let previous = std::env::var(name).ok();
            std::env::set_var(name, value);
            Self { name, previous }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            if let Some(previous) = self.previous.take() {
                std::env::set_var(self.name, previous);
            } else {
                std::env::remove_var(self.name);
            }
        }
    }

    #[test]
    fn grok_unified_inference_profile_selects_a_consistent_identity() {
        assert_eq!(
            identity_for_mode(true),
            (
                "2.0.15".into(),
                "Cursor-CLI/unknown".into(),
                Some("headless")
            )
        );
        assert_eq!(identity_for_mode(false).2, None);
    }

    #[tokio::test]
    async fn default_identity_meets_reported_upstream_minimum() {
        let _lock = GROK_ENV_LOCK.lock().await;
        let _version = EnvGuard::set("TOKENSWITCH_GROK_CLI_VERSION", "");
        let _user_agent = EnvGuard::set("TOKENSWITCH_GROK_CLI_USER_AGENT", "");
        assert_eq!(grok_cli_version(), "1.0.13");
        assert_eq!(grok_cli_user_agent(), "grok-shell/1.0.13 (linux; x86_64)");
    }

    #[tokio::test]
    async fn version_override_updates_default_user_agent() {
        let _lock = GROK_ENV_LOCK.lock().await;
        let _version = EnvGuard::set("TOKENSWITCH_GROK_CLI_VERSION", "1.0.14");
        let _user_agent = EnvGuard::set("TOKENSWITCH_GROK_CLI_USER_AGENT", "");
        assert_eq!(grok_cli_version(), "1.0.14");
        assert_eq!(grok_cli_user_agent(), "grok-shell/1.0.14 (linux; x86_64)");
    }

    #[tokio::test]
    async fn grok_version_overrides_respect_the_known_minimum() {
        let _lock = GROK_ENV_LOCK.lock().await;
        for invalid in [
            "0.2.111",
            "1.0.12",
            "1.0.13-rc.1",
            "latest",
            "1.0",
            "01.2.3",
        ] {
            let _version = EnvGuard::set("TOKENSWITCH_GROK_CLI_VERSION", invalid);
            assert_eq!(grok_cli_version(), DEFAULT_GROK_CLI_VERSION);
        }
        let _version = EnvGuard::set("TOKENSWITCH_GROK_CLI_VERSION", "1.0.14-rc.1");
        assert_eq!(grok_cli_version(), "1.0.14-rc.1");
    }

    #[tokio::test]
    async fn old_grok_shell_user_agent_cannot_reintroduce_a_rejected_version() {
        let _lock = GROK_ENV_LOCK.lock().await;
        let _version = EnvGuard::set("TOKENSWITCH_GROK_CLI_VERSION", "0.2.111");
        let _agent = EnvGuard::set(
            "TOKENSWITCH_GROK_CLI_USER_AGENT",
            "grok-shell/0.2.111 (linux; x86_64)",
        );
        assert_eq!(grok_cli_user_agent(), DEFAULT_GROK_CLI_USER_AGENT);
    }

    #[tokio::test]
    async fn invalid_header_overrides_fall_back() {
        let _lock = GROK_ENV_LOCK.lock().await;
        let _version = EnvGuard::set("TOKENSWITCH_GROK_CLI_VERSION", "bad version");
        let _user_agent = EnvGuard::set("TOKENSWITCH_GROK_CLI_USER_AGENT", "bad\r\nheader");
        assert_eq!(grok_cli_version(), DEFAULT_GROK_CLI_VERSION);
        assert_eq!(grok_cli_user_agent(), DEFAULT_GROK_CLI_USER_AGENT);
    }
}
