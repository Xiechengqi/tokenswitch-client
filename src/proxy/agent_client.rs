//! Agent client detection for Usage observation.
//!
//! A pure function of the request headers: it never reads the body, so it runs
//! the same way for every provider and costs nothing on the forward path. The
//! result is what the caller says about itself and only feeds Usage records,
//! the client compatibility view and metrics. Provider request shaping keeps
//! its own content checks (for example Devin's identity-line gate), because a
//! sub-agent request can carry another client's content without its headers.
//!
//! Rules mirror the Router's `agent_detect` fingerprints for the clients both
//! sides know, so the two views agree; WorkBuddy and CodeBuddy are recognised
//! here first because only the Server sees their provider-specific failures.

use axum::http::HeaderMap;

use crate::domain::usage::agent_client::{AgentClient, AgentClientFamily};

/// Codex originators that identify the official Codex clients. ChatGPT desktop
/// originators (`codex_atlas`, `codex_chatgpt_desktop`) are not Codex CLI.
const CODEX_PRODUCTS: &[&str] = &["codex_cli_rs", "codex-tui", "codex_vscode", "codex_exec"];

/// Product names used by the CodeBuddy Code CLI. Matching is ASCII
/// case-insensitive. WorkBuddy embeds the same CLI but names itself first.
const CODEBUDDY_PRODUCTS: &[&str] = &[
    "codebuddy",
    "codebuddy-code",
    "codebuddycode",
    "codebuddy-cli",
    "codebuddy_cli",
];

pub(crate) fn detect(headers: &HeaderMap) -> AgentClient {
    let user_agent = header(headers, "user-agent").unwrap_or_default();
    let products = products(user_agent);
    let product = |names: &[&str]| find_product(&products, names);

    // WorkBuddy sends `WorkBuddy/<app> CLI/<cli>`; the app version is the one
    // that changes the prompt and tool templates users report.
    if let Some(version) = product(&["workbuddy"]) {
        return AgentClient::new(AgentClientFamily::WorkBuddy, Some(version));
    }
    if let Some(version) = product(CODEBUDDY_PRODUCTS) {
        return AgentClient::new(AgentClientFamily::CodeBuddy, Some(version));
    }
    if let Some(version) = product(&["claude-cli"]) {
        let x_app = matches!(header(headers, "x-app"), Some("cli" | "cli-bg"));
        let session = headers.contains_key("x-claude-code-session-id");
        if x_app || session {
            return AgentClient::new(AgentClientFamily::ClaudeCode, Some(version));
        }
    }
    if let Some(client) = codex(headers, user_agent, &products) {
        return client;
    }
    if let Some(version) = opencode_version(user_agent) {
        let session = headers.contains_key("x-opencode-session-id")
            || headers.contains_key("x-session-affinity");
        if session {
            return AgentClient::new(AgentClientFamily::OpenCode, Some(version));
        }
    }
    let grok_identifier = headers.contains_key("x-grok-client-identifier");
    if let Some(version) = product(&["grok-shell"]) {
        if grok_identifier {
            return AgentClient::new(AgentClientFamily::Grok, Some(version));
        }
    }
    if grok_identifier
        && (headers.contains_key("x-grok-conv-id") || headers.contains_key("x-grok-req-id"))
    {
        return AgentClient::new(
            AgentClientFamily::Grok,
            header(headers, "x-grok-client-version"),
        );
    }
    if let Some(version) = product(&["geminicli"]) {
        return AgentClient::new(AgentClientFamily::GeminiCli, Some(version));
    }
    if let Some(version) = product(&["pi"]) {
        if header(headers, "x-stainless-lang") == Some("js") {
            return AgentClient::new(AgentClientFamily::Pi, Some(version));
        }
    }
    if let Some(rest) = user_agent.trim().strip_prefix("antigravity/cli/") {
        let version = rest.split_whitespace().next();
        return AgentClient::new(AgentClientFamily::Agy, version);
    }
    if let Some(client) = freehand(headers, user_agent) {
        return client;
    }
    AgentClient::other()
}

/// FreeHand's own OpenAI-compatible requests (Responses, Chat Completions,
/// model list) send exactly `freehand/<version>`, or a bare `freehand` from
/// the model list when package metadata is missing, and never SDK headers.
/// Its Claude requests go through the Anthropic Python SDK and stay `other`.
/// Mirrors the Router rule `agent_detect::rules::freehand`.
fn freehand(headers: &HeaderMap, user_agent: &str) -> Option<AgentClient> {
    let user_agent = user_agent.trim();
    if headers
        .keys()
        .any(|name| name.as_str().starts_with("x-stainless-"))
    {
        return None;
    }
    if user_agent == "freehand" {
        return (header(headers, "accept") == Some("application/json"))
            .then(|| AgentClient::new(AgentClientFamily::FreeHand, None));
    }
    let version = user_agent.strip_prefix("freehand/")?;
    if version.is_empty() || version.contains(char::is_whitespace) {
        return None;
    }
    let client = AgentClient::new(AgentClientFamily::FreeHand, Some(version));
    client.version.is_some().then_some(client)
}

fn codex(headers: &HeaderMap, user_agent: &str, products: &[(&str, &str)]) -> Option<AgentClient> {
    if let Some(version) = find_product(products, CODEX_PRODUCTS) {
        return Some(AgentClient::new(AgentClientFamily::Codex, Some(version)));
    }
    // Codex desktop and IDE builds name themselves `Codex <surface>` and send
    // the same name as the UA product: `Codex Desktop/1.2 (...)`.
    let originator = header(headers, "originator")?;
    if !originator.starts_with("Codex ") {
        return None;
    }
    let version = user_agent
        .trim()
        .strip_prefix(originator)?
        .strip_prefix('/')?
        .split_whitespace()
        .next();
    Some(AgentClient::new(AgentClientFamily::Codex, version))
}

fn find_product<'a>(products: &[(&'a str, &'a str)], names: &[&str]) -> Option<&'a str> {
    products
        .iter()
        .find(|(name, _)| names.iter().any(|known| name.eq_ignore_ascii_case(known)))
        .map(|(_, version)| *version)
}

/// `opencode/<channel>/<version>/<client>`.
fn opencode_version(user_agent: &str) -> Option<&str> {
    let mut segments = user_agent.trim().strip_prefix("opencode/")?.splitn(3, '/');
    let _channel = segments.next().filter(|channel| !channel.is_empty())?;
    let version = segments.next()?;
    segments.next()?;
    Some(version)
}

/// `name/version` tokens outside parenthesized comments, in order. A token
/// with more than one `/` keeps everything after the first as the version,
/// which version normalization then rejects.
fn products(user_agent: &str) -> Vec<(&str, &str)> {
    let mut products = Vec::new();
    let mut depth = 0usize;
    for token in user_agent.split_whitespace() {
        let outside = depth == 0 && !token.starts_with('(');
        depth = depth
            .saturating_add(token.matches('(').count())
            .saturating_sub(token.matches(')').count());
        if !outside {
            continue;
        }
        if let Some((name, version)) = token.split_once('/') {
            if !name.is_empty() {
                products.push((name, version.trim_end_matches([',', ';'])));
            }
        }
    }
    products
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(*name, HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    fn detected(pairs: &[(&'static str, &str)]) -> (AgentClientFamily, Option<String>) {
        let client = detect(&headers(pairs));
        (client.family, client.version)
    }

    fn some(family: AgentClientFamily, version: &str) -> (AgentClientFamily, Option<String>) {
        (family, Some(version.to_string()))
    }

    #[test]
    fn agent_client_detects_clients_from_recorded_user_agents() {
        use AgentClientFamily::*;
        assert_eq!(
            detected(&[
                ("user-agent", "claude-cli/2.1.341 (external, cli)"),
                ("x-app", "cli"),
            ]),
            some(ClaudeCode, "2.1.341")
        );
        assert_eq!(
            detected(&[
                (
                    "user-agent",
                    "claude-cli/2.1.305 (external, sdk-ts, agent-sdk/0.2.1)"
                ),
                (
                    "x-claude-code-session-id",
                    "11111111-2222-4333-8444-555555555555"
                ),
            ]),
            some(ClaudeCode, "2.1.305")
        );
        assert_eq!(
            detected(&[
                (
                    "user-agent",
                    "codex_cli_rs/0.175.0 (Ubuntu 22.04.0; x86_64) xterm-256color"
                ),
                ("originator", "codex_cli_rs"),
            ]),
            some(Codex, "0.175.0")
        );
        // Shares may drop `originator`; the UA product alone is enough.
        assert_eq!(
            detected(&[(
                "user-agent",
                "codex-tui/0.169.0 (Mac OS 15.1; arm64) iTerm.app"
            )]),
            some(Codex, "0.169.0")
        );
        assert_eq!(
            detected(&[
                ("user-agent", "Codex Desktop/1.4.2 (Mac OS 15.1; arm64)"),
                ("originator", "Codex Desktop"),
            ]),
            some(Codex, "1.4.2")
        );
        assert_eq!(
            detected(&[("user-agent", "WorkBuddy/5.11.3 CLI/2.176.0")]),
            some(WorkBuddy, "5.11.3")
        );
        assert_eq!(
            detected(&[("user-agent", "Mozilla/5.0 WorkBuddy/5.12.3 CLI/2.181.0")]),
            some(WorkBuddy, "5.12.3")
        );
        assert_eq!(
            detected(&[("user-agent", "CodeBuddy-Code/2.176.0 (linux; x64)")]),
            some(CodeBuddy, "2.176.0")
        );
        assert_eq!(
            detected(&[
                ("user-agent", "opencode/latest/1.19.6/cli"),
                ("x-opencode-session-id", "ses_1"),
            ]),
            some(OpenCode, "1.19.6")
        );
        assert_eq!(
            detected(&[
                ("user-agent", "grok-shell/0.1.80 (linux)"),
                ("x-grok-client-identifier", "grok-cli"),
            ]),
            some(Grok, "0.1.80")
        );
        assert_eq!(
            detected(&[("user-agent", "GeminiCLI/0.9.0 (linux; x64)")]),
            some(GeminiCli, "0.9.0")
        );
        assert_eq!(
            detected(&[
                ("user-agent", "pi/0.42.1 (linux; node/v22.3.0; x64)"),
                ("x-stainless-lang", "js"),
            ]),
            some(Pi, "0.42.1")
        );
        assert_eq!(
            detected(&[(
                "user-agent",
                "antigravity/cli/1.5.20 (aidev_client; os_type=linux; arch=x64)"
            )]),
            some(Agy, "1.5.20")
        );
    }

    /// FreeHand 0.1.5 (microsoft/FreeHand `src/freehand/runtime/agent.py:715`,
    /// `runtime/providers.py:694-697`, `runtime/auth.py:36-40,122-123`).
    #[test]
    fn agent_client_detects_freehand_openai_compatible_requests() {
        use AgentClientFamily::*;
        assert_eq!(
            detected(&[
                ("user-agent", "freehand/0.1.5"),
                ("session_id", "3f2a8c1e-5b7d-4e9a-8c21-6d4f0b9a7e13"),
            ]),
            some(FreeHand, "0.1.5")
        );
        assert_eq!(
            detected(&[("user-agent", "freehand"), ("accept", "application/json")]),
            (FreeHand, None)
        );
        for pairs in [
            // Claude requests go through the Anthropic Python SDK.
            vec![
                ("user-agent", "Anthropic/Python 1.13.0"),
                ("x-stainless-lang", "python"),
            ],
            vec![
                ("user-agent", "freehand/0.1.5"),
                ("x-stainless-lang", "python"),
            ],
            vec![("user-agent", "freehand")],
            vec![("user-agent", "Freehand/0.1.5")],
            vec![("user-agent", "freehand/0.1.5 python-requests/2.32")],
            vec![("user-agent", "freehand/dev")],
            vec![("user-agent", "freehand/0.1.5/extra")],
        ] {
            assert_eq!(detected(&pairs), (Other, None), "{pairs:?}");
        }
    }

    #[test]
    fn agent_client_keeps_unknown_or_weak_signals_as_other() {
        use AgentClientFamily::*;
        for pairs in [
            vec![],
            vec![("user-agent", "curl/8.5.0")],
            vec![("user-agent", "OpenAI/Python 1.40.0")],
            vec![
                ("user-agent", "Anthropic/JS 0.30.0"),
                ("x-stainless-lang", "js"),
            ],
            // A Claude CLI UA without its client headers is not Claude Code.
            vec![("user-agent", "claude-cli/2.1.341 (external, cli)")],
            // An OpenCode UA without its session headers is not OpenCode.
            vec![("user-agent", "opencode/latest/1.19.6/cli")],
            vec![("user-agent", "grok-shell/0.1.80")],
            // Products inside a comment are ignored.
            vec![("user-agent", "Mozilla/5.0 (compatible; WorkBuddy/5.11.3)")],
            vec![
                ("originator", "codex_atlas"),
                ("user-agent", "codex_atlas/1.0"),
            ],
        ] {
            assert_eq!(detected(&pairs), (Other, None), "{pairs:?}");
        }
    }

    #[test]
    fn agent_client_drops_versions_that_are_not_version_strings() {
        use AgentClientFamily::*;
        assert_eq!(
            detected(&[("user-agent", "WorkBuddy/dev-build CLI/2.176.0")]),
            (WorkBuddy, None)
        );
        assert_eq!(
            detected(&[("user-agent", &format!("WorkBuddy/1.{}", "9".repeat(40)))]),
            (WorkBuddy, None)
        );
        assert_eq!(
            detected(&[("user-agent", "workbuddy/5.11.3/extra")]),
            (WorkBuddy, None)
        );
    }
}
