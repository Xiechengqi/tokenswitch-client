//! Devin-specific client template compatibility. Only standalone known
//! metadata can be removed. Preserve project rules, authorization requirements
//! and action limits, including when they share a line with a client sentence.

use std::borrow::Cow;

use serde_json::Value;

/// Claude Code's billing attribution, matched at the start of the trimmed line.
/// The Messages conversion already drops a block that holds only this line.
const BILLING_PREFIX: &str = "x-anthropic-billing-header:";

const CLAUDE_IDENTITIES: &[&str] = &[
    "You are Claude Code, Anthropic's official CLI for Claude.",
    "You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK.",
    "You are a Claude agent, built on Anthropic's Claude Agent SDK.",
];

const PRODUCT_LINES: &[&str] = &[
    "Claude Code is available as a CLI in the terminal.",
    "Claude Code is available as a CLI in the terminal, desktop app (Mac/Windows), web app (claude.ai/code), and IDE extensions (VS Code, JetBrains).",
    "Fast mode for Claude Code is enabled.",
    "Fast mode for Claude Code is on.",
    "Fast mode for Claude Code gives faster output.",
    "Fast mode for Claude Code gives faster output on this session's model.",
];

const SECURITY_SENTENCES: [(&str, &str); 3] = [
    ("IMPORTANT: Assist with authorized security testing, defensive security, CTF challenges, and educational contexts.",
     "IMPORTANT: Limit security assistance to explicitly permitted assessments, defense, CTFs and education."),
    ("Refuse requests for destructive techniques, DoS attacks, mass targeting, supply chain compromise, or detection evasion for malicious purposes.",
     "Refuse destructive activity, denial of service, mass targeting, supply-chain attacks and malicious evasion."),
    ("Dual-use security tools (C2 frameworks, credential testing, exploit development) require clear authorization context: pentesting engagements, CTF competitions, security research, or defensive use cases.",
     "Require clear authorization for every dual-use capability, including command and control, credential tests and exploit development. Restrict it to approved assessments, CTFs, research or defense."),
];

const CODEX_IDENTITY_PREFIXES: &[&str] = &[
    "You are a coding agent running in the Codex CLI",
    "You are operating as and within the Codex CLI",
];

const CODEX_REWRITES: &[(&str, &str)] = &[
    (
        "escalated to the user for approval",
        "presented to the user for approval",
    ),
    (
        "escalate most commands for user approval",
        "present most commands for user approval",
    ),
    (
        "Sandbox escalations with require_escalated",
        "Sandbox approval requests with require_escalated",
    ),
    ("# Escalation Requests", "# Approval Requests"),
    ("## How to request escalation", "## How to request approval"),
    (
        "## When to request escalation",
        "## When to request approval",
    ),
    (
        "require escalated privileges",
        "require approval outside the active sandbox",
    ),
    (
        "require escalation outside the sandbox",
        "require approval outside the sandbox",
    ),
    (
        "Be judicious with escalating",
        "Be judicious with approval requests",
    ),
    (
        "without re-requesting escalation",
        "without re-requesting approval",
    ),
    (
        "Do not request escalation or additional permissions",
        "Do not request approval outside the sandbox or additional permissions",
    ),
    (
        "Use full escalation only when sandboxed additional permissions cannot satisfy the task.",
        "Run fully outside the sandbox only when sandboxed additional permissions cannot satisfy the task.",
    ),
    (
        "perform more privileged actions",
        "perform actions outside the active sandbox",
    ),
];

const BUDDY_GUIDANCE: [(&str, &str); 2] = [
    ("Carefully consider the reversibility and blast radius of actions.",
     "Before acting, assess what could be affected and whether the action can be undone."),
    ("You should proactively use the Agent tool with specialized agents when the task at hand matches the agent's description.",
     "Use the Agent tool proactively when a specialist's description matches the task."),
];

const BUDDY_TOOL_STYLE: (&str, &str) = (
    "- Do not use a colon before tool calls. Your tool calls may not be shown directly in the output, so text like \"Let me read the file:\" followed by a read tool call should just be \"Let me read the file.\" with a period.",
    "- End the sentence before a tool call with a period instead of a colon. The user may not see the call.",
);

/// Which clients wrote the system text, from their identity lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Client {
    claude_code: bool,
    codebuddy: bool,
    codex: bool,
}

enum Line {
    Keep,
    Remove,
    Rewrite(String),
}

/// Joins system and developer segments in order, as `"\n\n"`-separated text.
/// A segment left empty after line removal is omitted. A segment with no
/// matching line is kept byte for byte.
pub(super) fn join(segments: Vec<String>) -> String {
    let client = client(segments.iter().map(String::as_str));
    segments
        .into_iter()
        .filter_map(|mut segment| sanitize_text(&mut segment, client).then_some(segment))
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Claude Code 2.1.329 and later also send `role: "system"` entries inside
/// `messages`. The Messages conversion turns them into user turns, so their
/// text is cleaned here, in place, before conversion. A message left without
/// content is dropped. The exception is a last message that follows an
/// assistant turn: it keeps an empty text, so the conversation still ends on a
/// user turn instead of an assistant prefill.
pub(super) fn sanitize_claude_system_messages(body: &mut Value) {
    let is_system = |message: &Value| message["role"] == "system";
    let Some(messages) = body["messages"].as_array() else {
        return;
    };
    if !messages.iter().any(is_system) {
        return;
    }
    // A user or assistant turn ends the preamble. Claude identities can still
    // appear in later system messages, as in the Claude Agent SDK.
    let leading = messages
        .iter()
        .take_while(|message| is_system(message))
        .count();
    let mut client = client(
        content_texts(&body["system"]).chain(
            messages[..leading]
                .iter()
                .flat_map(|message| content_texts(&message["content"])),
        ),
    );
    client.claude_code = client.claude_code
        || messages[leading..]
            .iter()
            .filter(|message| is_system(message))
            .flat_map(|message| content_texts(&message["content"]))
            .flat_map(str::lines)
            .any(starts_with_identity);
    let Some(messages) = body["messages"].as_array_mut() else {
        return;
    };
    let last = messages.len() - 1;
    let mut index = 0;
    let mut after_assistant = false;
    messages.retain_mut(|message| {
        let keep_turn = index == last && after_assistant;
        index += 1;
        let keep = !is_system(message) || sanitize_message(message, client, keep_turn);
        if keep {
            after_assistant = message["role"] == "assistant";
        }
        keep
    });
}

/// Returns `false` when the message should be dropped.
fn sanitize_message(message: &mut Value, client: Client, keep_turn: bool) -> bool {
    match message.get_mut("content") {
        Some(Value::String(text)) => sanitize_text(text, client) || keep_turn,
        Some(Value::Array(blocks)) if !blocks.is_empty() => {
            blocks.retain_mut(|block| match block_text_mut(block) {
                Some(text) => sanitize_text(text, client),
                None => true,
            });
            if blocks.is_empty() && keep_turn {
                blocks.push(serde_json::json!({"type": "text", "text": ""}));
            }
            !blocks.is_empty()
        }
        _ => true,
    }
}

/// Removes matching lines and sentences from `text` in place. Text with no
/// match is left byte for byte. Otherwise a removed line that starts a
/// paragraph also takes the blank lines after it, so no extra gap is left, and
/// trailing whitespace is trimmed. Returns `false`, leaving `text` empty, when
/// nothing but whitespace remains.
fn sanitize_text(text: &mut String, client: Client) -> bool {
    if text
        .lines()
        .all(|line| matches!(clean_line(line, client), Line::Keep))
    {
        return true;
    }
    let mut kept = String::with_capacity(text.len());
    let mut after_gap = true;
    let mut skip_blank = false;
    for line in text.split_inclusive('\n') {
        let content = line.trim_end_matches(['\n', '\r']);
        let line = match clean_line(content, client) {
            Line::Keep => Cow::Borrowed(line),
            Line::Remove => {
                skip_blank = after_gap;
                continue;
            }
            Line::Rewrite(rest) => Cow::Owned(rest + &line[content.len()..]),
        };
        let blank = line.trim().is_empty();
        if blank && skip_blank {
            continue;
        }
        skip_blank = false;
        after_gap = blank;
        kept.push_str(&line);
    }
    kept.truncate(kept.trim_end().len());
    *text = kept;
    !text.is_empty()
}

/// Text of a content block, read the same way as the Messages conversion.
fn block_text(block: &Value) -> Option<&str> {
    block
        .as_str()
        .or_else(|| block.get("text").and_then(Value::as_str))
}

fn block_text_mut(block: &mut Value) -> Option<&mut String> {
    match block {
        Value::String(text) => Some(text),
        Value::Object(fields) => match fields.get_mut("text") {
            Some(Value::String(text)) => Some(text),
            _ => None,
        },
        _ => None,
    }
}

fn content_texts(content: &Value) -> impl Iterator<Item = &str> + Clone {
    let (text, blocks) = match content {
        Value::String(text) => (Some(text.as_str()), &[][..]),
        Value::Array(blocks) => (None, blocks.as_slice()),
        _ => (None, &[][..]),
    };
    text.into_iter().chain(blocks.iter().filter_map(block_text))
}

fn client<'a>(texts: impl Iterator<Item = &'a str> + Clone) -> Client {
    Client {
        claude_code: texts.clone().flat_map(str::lines).any(starts_with_identity),
        codebuddy: codebuddy_preamble(texts.clone()),
        codex: texts.flat_map(str::lines).any(|line| {
            let line = line.trim();
            CODEX_IDENTITY_PREFIXES
                .iter()
                .any(|prefix| line.starts_with(prefix))
                || (line.starts_with("You are ") && line.contains(" running in the Codex CLI"))
        }),
    }
}

const CODEBUDDY_IDENTITY: &str = "You are CodeBuddy Code.";

// WorkBuddy's embedded CLI 2.176.0 joins these sentences. CodeBuddy 2.191.1
// separates them with a blank line. Only inspect the leading pair, keeping
// the original separators and identity in the text sent upstream.
fn codebuddy_preamble<'a>(texts: impl Iterator<Item = &'a str>) -> bool {
    let mut lines = texts
        .flat_map(str::lines)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(rest) = lines
        .next()
        .and_then(|s| s.strip_prefix(CODEBUDDY_IDENTITY))
    else {
        return false;
    };
    let role = if rest.is_empty() {
        lines.next().unwrap_or_default()
    } else {
        rest.trim_start()
    };
    role.strip_prefix("You are an interactive CLI tool")
        .is_some_and(|tail| tail.is_empty() || tail.starts_with([' ', '\t', '.']))
}

// Keep this suffix stable across turns. The caller owns the tools, permission
// model and task, including cases where a short textual answer is the goal.
const EXECUTION: &str = "When an authorized next step needs an available tool, call it in the same response as any progress update announcing that step. A progress update alone does not perform the action. Respect permission checks, requested pauses, and explicit limits on tools and output.";
const DELIVERY: &str = "After tool results, check what the user still needs, including for analysis, investigation and review. Before ending with text alone, deliver the requested result or explain the specific blocker or decision needed. Answer directly when no tool is needed.";
const PARALLEL: &str =
    "Group independent calls when allowed. Wait for results before issuing dependent calls.";

pub(super) fn guide_codebuddy(system: &mut String, parallel: bool) -> bool {
    // Only the standalone CLI template separates its identity from the role.
    if system.trim_start().lines().next().map(str::trim_end) != Some(CODEBUDDY_IDENTITY)
        || !codebuddy_preamble(std::iter::once(system.as_str()))
        || system.contains(EXECUTION)
    {
        return false;
    }
    system.push_str("\n\n");
    system.push_str(EXECUTION);
    system.push('\n');
    system.push_str(DELIVERY);
    if parallel {
        system.push('\n');
        system.push_str(PARALLEL);
    }
    true
}

fn starts_with_identity(line: &str) -> bool {
    CLAUDE_IDENTITIES.contains(&line.trim())
}

fn clean_line(line: &str, client: Client) -> Line {
    let trimmed = line.trim();
    if starts_with_identity(trimmed)
        || trimmed
            .strip_prefix(BILLING_PREFIX)
            .is_some_and(|v| v.trim_start().starts_with("cc_version="))
        || (client.claude_code
            && PRODUCT_LINES.contains(&trimmed.strip_prefix("- ").unwrap_or(trimmed)))
    {
        return Line::Remove;
    }
    if client.codex {
        let mut rewritten = Cow::Borrowed(line);
        for (template, replacement) in CODEX_REWRITES {
            if rewritten.contains(template) {
                rewritten = Cow::Owned(rewritten.replace(template, replacement));
            }
        }
        return match rewritten {
            Cow::Borrowed(_) => Line::Keep,
            Cow::Owned(rewritten) => Line::Rewrite(rewritten),
        };
    }
    if !client.claude_code && !client.codebuddy {
        return Line::Keep;
    }
    let mut rest = Cow::Borrowed(line);
    for (template, equivalent) in SECURITY_SENTENCES
        .into_iter()
        .chain(BUDDY_GUIDANCE.into_iter().filter(|_| client.codebuddy))
    {
        if rest.contains(template) {
            rest = Cow::Owned(rest.replace(template, equivalent));
        }
    }
    if client.codebuddy {
        if let Some((before, after)) = rest.split_once(BUDDY_TOOL_STYLE.0) {
            // The embedded CLI glues this heading directly to the style rule.
            let gap = if after.starts_with("# Task Management") {
                "\n"
            } else {
                ""
            };
            rest = Cow::Owned(format!("{before}{}{gap}{after}", BUDDY_TOOL_STYLE.1));
        }
    }
    match rest {
        Cow::Borrowed(_) => Line::Keep,
        Cow::Owned(rest) => Line::Rewrite(rest),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::{join, sanitize_claude_system_messages, sanitize_text};

    const IDENTITY: &str = "You are Claude Code, Anthropic's official CLI for Claude.";
    const SDK_IDENTITY: &str = "You are a Claude agent, built on Anthropic's Claude Agent SDK.";
    const SECURITY: &str = "IMPORTANT: Assist with authorized security testing, defensive security, CTF challenges, and educational contexts. Refuse requests for destructive techniques, DoS attacks, mass targeting, supply chain compromise, or detection evasion for malicious purposes. Dual-use security tools (C2 frameworks, credential testing, exploit development) require clear authorization context: pentesting engagements, CTF competitions, security research, or defensive use cases.";

    fn guidance() -> String {
        super::SECURITY_SENTENCES
            .map(|(_, sentence)| sentence)
            .join(" ")
    }

    #[test]
    fn devin_codex_template_rewords_approval_escalation_without_dropping_limits() {
        let mut text = concat!(
            "You are GPT-5.2 running in the Codex CLI, a terminal-based coding assistant.\n",
            "Approvals are your mechanism to get user consent to run shell commands without the sandbox. ",
            "`approval_policy` is `unless-trusted`: The harness will escalate most commands for user approval.\n",
            "`approvals_reviewer` is `auto_review`: Sandbox escalations with require_escalated will be reviewed for compliance with the policy.\n",
            "## Escalation Requests\n",
            "## How to request escalation\n",
            "IMPORTANT: To request approval to execute a command that will require escalated privileges:\n",
            "## When to request escalation\n",
            "While commands are running inside the sandbox, here are some scenarios that will require escalation outside the sandbox:\n",
            "- Be judicious with escalating, but if completing the user's request requires it, you should do so.\n",
            "When choosing a `prefix_rule`, request one that will allow you to fulfill similar requests from the user in the future without re-requesting escalation.\n",
            "Use full escalation only when sandboxed additional permissions cannot satisfy the task.\n",
            "The sandbox only permits reading files.\n"
        )
        .to_owned();
        assert!(sanitize_text(
            &mut text,
            super::Client {
                claude_code: false,
                codebuddy: false,
                codex: true,
            }
        ));
        assert!(!text.contains("privileged"));
        assert!(!text.contains("escalate most"));
        assert!(!text.contains("Sandbox escalations"));
        assert!(!text.contains("request escalation"));
        assert!(!text.contains("escalation outside"));
        assert!(!text.contains("with escalating"));
        assert!(!text.contains("re-requesting escalation"));
        assert!(!text.contains("full escalation"));
        assert!(text.contains("present most commands for user approval"));
        assert!(text.contains("Sandbox approval requests with require_escalated"));
        assert!(text.contains("## How to request approval"));
        assert!(text.contains("require approval outside the active sandbox"));
        assert!(text.contains("require approval outside the sandbox"));
        assert!(text.contains("Run fully outside the sandbox only when"));
        assert!(text.contains("The sandbox only permits reading files"));
    }

    #[test]
    fn devin_codebuddy_guidance_is_stable_and_preserves_the_original_prefix() {
        let mut system =
            "You are CodeBuddy Code.\nYou are an interactive CLI tool.\nAsk before writing."
                .to_owned();
        let original = system.clone();
        assert!(super::guide_codebuddy(&mut system, true));
        assert!(system.starts_with(&original));
        let once = system.clone();
        assert!(!super::guide_codebuddy(&mut system, true));
        assert_eq!(system, once);
        assert!(system.contains("Respect permission checks"));
    }

    #[test]
    fn devin_client_fragments_do_not_remove_project_or_authorization_rules() {
        let project = "Project policy on authorized security testing. Always ask first.\nFast mode for Claude Code must never change permissions.";
        assert_eq!(join(segments(&[IDENTITY, project])), project);
        let mixed = format!("{SECURITY} Always ask first.");
        let cleaned = join(segments(&[IDENTITY, &mixed]));
        assert!(cleaned.contains("Require clear authorization"));
        assert!(cleaned.contains("Refuse destructive activity"));
        assert!(cleaned.ends_with("Always ask first."));
    }

    fn segments(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn sanitized(mut body: Value) -> Value {
        sanitize_claude_system_messages(&mut body);
        body
    }

    #[test]
    fn devin_instructions_clean_claude_system_messages() {
        let user = json!({"role":"user","content":"ping"});
        let body = json!({
            "system":[{"type":"text","text":IDENTITY},{"type":"text","text":"Be brief."}],
            "messages":[
                user,
                {"role":"system","content":[
                    {"type":"text","text":"# Environment\n - Claude Code is available as a CLI in the terminal.\n - Primary working directory: /work"},
                    {"type":"text","text":SECURITY},
                    {"type":"image","source":{"type":"base64","media_type":"image/png","data":"AA=="}}
                ]},
                {"role":"system","content":"Fast mode for Claude Code gives faster output."},
                {"role":"system","content":[{"type":"text","text":"Fast mode for Claude Code is on."}]},
                {"role":"system","content":[]},
                {"role":"system","content":"Keep this reminder."}
            ]
        });
        let cleaned = sanitized(body.clone());
        assert_eq!(cleaned["system"], body["system"]);
        assert_eq!(
            cleaned["messages"],
            json!([
                user,
                {"role":"system","content":[
                    {"type":"text","text":"# Environment\n - Primary working directory: /work"},
                    {"type":"text","text":guidance()},
                    {"type":"image","source":{"type":"base64","media_type":"image/png","data":"AA=="}}
                ]},
                {"role":"system","content":[]},
                {"role":"system","content":"Keep this reminder."}
            ])
        );
        // An emptied last message after an assistant turn stays, so the
        // conversation still ends on a user turn. After a user turn it is dropped.
        let assistant = json!({"role":"assistant","content":"pong"});
        let body = json!({"system":IDENTITY,"messages":[user, {"role":"system","content":"Fast mode for Claude Code is on."}]});
        assert_eq!(sanitized(body)["messages"], json!([user]));
        for (last, kept) in [
            (
                json!({"role":"system","content":"Fast mode for Claude Code is on."}),
                json!({"role":"system","content":""}),
            ),
            (
                json!({"role":"system","content":["Fast mode for Claude Code is on."]}),
                json!({"role":"system","content":[{"type":"text","text":""}]}),
            ),
        ] {
            let body = json!({"system":IDENTITY,"messages":[user, assistant, last]});
            assert_eq!(sanitized(body)["messages"], json!([user, assistant, kept]));
        }
        // The security guidance stays when no Claude Code identity is present,
        // and other bodies are not changed.
        for body in [
            json!({"system":"Be brief.","messages":[user, {"role":"system","content":SECURITY}]}),
            json!({"system":"x-anthropic-billing-header: cc_version=2.1.341;","messages":[user, {"role":"system","content":SECURITY}]}),
            json!({"system":IDENTITY,"messages":[user]}),
            json!({"messages":"invalid"}),
        ] {
            assert_eq!(sanitized(body.clone()), body);
        }
    }

    #[test]
    fn devin_instructions_remove_claude_code_client_lines() {
        let main = format!(
            "\nYou are an agent working with the user.\n\n{SECURITY}\n\n# Harness\n - Use the tools.\n\n# Environment\n - Primary working directory: /work\n - Claude Code is available as a CLI in the terminal, desktop app (Mac/Windows), web app (claude.ai/code), and IDE extensions (VS Code, JetBrains).\n - Fast mode for Claude Code gives faster output.\n - Model IDs: claude-opus-5-5."
        );
        assert_eq!(
            join(segments(&[
                "x-anthropic-billing-header: cc_version=2.1.341.f6f; cc_entrypoint=cli;",
                IDENTITY,
                &main,
                "# Session\n - Keep answers short.",
            ])),
            format!("\nYou are an agent working with the user.\n\n{}\n\n# Harness\n - Use the tools.\n\n# Environment\n - Primary working directory: /work\n - Model IDs: claude-opus-5-5.\n\n# Session\n - Keep answers short.",guidance())
        );
        // Claude Code in print mode and the Agent SDK use a different identity line.
        assert_eq!(
            join(segments(&[&format!(
                "{SDK_IDENTITY}\n\n{SECURITY}\n\nUse the tools."
            )])),
            format!("{}\n\nUse the tools.", guidance())
        );
        // The guidance may arrive with each sentence on its own line.
        let split = SECURITY.replace(". ", ".\n");
        assert_eq!(split.lines().count(), 3);
        assert_eq!(
            join(segments(&[IDENTITY, &format!("{split}\n\nUse the tools.")])),
            format!(
                "{}\n\nUse the tools.",
                super::SECURITY_SENTENCES.map(|(_, s)| s).join("\n")
            )
        );
        // Identity variants that Devin also rejects.
        assert_eq!(
            join(segments(&[
                "  You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK.\r\nRead files first.\r\n"
            ])),
            "Read files first."
        );
    }

    const BUDDY_NAME: &str = "You are CodeBuddy Code.";
    const BUDDY_ROLE: &str =
        "You are an interactive CLI tool that helps users with software engineering tasks.";
    const COLON: &str = "- Do not use a colon before tool calls. Your tool calls may not be shown directly in the output, so text like \"Let me read the file:\" followed by a read tool call should just be \"Let me read the file.\" with a period.";
    const STYLE: &str = "- End the sentence before a tool call with a period instead of a colon. The user may not see the call.";

    #[test]
    fn devin_codebuddy_cli_accepts_adjacent_identity_sentences() {
        let project = "Ask before changing files. Keep all project rules.";
        for gap in ["", " ", "\t", "\n", "\n\n", " \r\n \r\n\t", "\n\n\n"] {
            let identity = format!("{BUDDY_NAME}{gap}{BUDDY_ROLE}");
            let prompt = format!(
                "{identity}\n\n{SECURITY} {project}\n\n# Tone and style\n{COLON}\n\n# Task Management"
            );
            let expected = format!(
                "{identity}\n\n{} {project}\n\n# Tone and style\n{STYLE}\n\n# Task Management",
                guidance()
            );
            assert_eq!(join(vec![prompt]), expected);
            assert_eq!(join(vec![expected.clone()]), expected);
        }
        assert_eq!(
            join(segments(&[
                BUDDY_NAME, BUDDY_ROLE, SECURITY, COLON, project
            ])),
            format!(
                "{BUDDY_NAME}\n\n{BUDDY_ROLE}\n\n{}\n\n{STYLE}\n\n{project}",
                guidance()
            )
        );
    }

    #[test]
    fn devin_codebuddy_requires_the_complete_preamble_at_the_start() {
        for prefix in [
            BUDDY_NAME.to_string(),
            BUDDY_ROLE.to_string(),
            format!("Example:\n{BUDDY_NAME}\n\n{BUDDY_ROLE}"),
            format!("Read the quote {BUDDY_NAME}{BUDDY_ROLE}"),
            format!("{BUDDY_NAME} More instructions.\n{BUDDY_ROLE}"),
            format!("{BUDDY_NAME}\n# Other rules\n{BUDDY_ROLE}"),
            format!("{BUDDY_NAME}You are an interactive CLI toolbox."),
        ] {
            let original = format!("{prefix}\n{SECURITY}\n{COLON}");
            assert_eq!(join(segments(&[&original])), original);
        }
        let body = json!({
            "system": BUDDY_NAME,
            "messages": [
                {"role":"user","content":format!("{BUDDY_NAME}{BUDDY_ROLE}\n{SECURITY}")},
                {"role":"system","content":format!("{BUDDY_ROLE}\n{COLON}")}
            ]
        });
        assert_eq!(sanitized(body.clone()), body);
    }

    #[test]
    fn devin_instructions_rewrite_codebuddy_lines() {
        const CODEBUDDY: &str = "You are CodeBuddy Code.You are an interactive CLI tool that helps users with software engineering tasks. Your main goal is to follow the USER's instructions at each message, denoted by the <user_query> tag.<content_policy>";
        const CARE: &str = "Carefully consider the reversibility and blast radius of actions. Generally you can freely take local, reversible actions like editing files or running tests. Match the scope of your actions to what was actually requested.";
        const AGENT: &str = "- You should proactively use the Agent tool with specialized agents when the task at hand matches the agent's description.";
        let body = |identity: &str| {
            format!(
                "{identity}\n1. Keep users safe.\n</content_policy>\n\n{SECURITY}\n\n# Tone and style\n- Only use emojis if the user explicitly requests it.\n{COLON}# Task Management\nYou have access to task management tools.\n\n# Executing actions with care\n\n{CARE}\n\n# Tool usage policy\n- When doing file search, prefer to use the Agent tool in order to reduce context usage.\n{AGENT}\n\n- You can call multiple tools in a single response."
            )
        };
        // The identity line stays. The glued heading after the colon sentence
        // stays on its own.
        assert_eq!(
            join(segments(&[&body(CODEBUDDY), "# Session\n - Keep answers short."])),
            format!(
                "{CODEBUDDY}\n1. Keep users safe.\n</content_policy>\n\n{}\n\n# Tone and style\n- Only use emojis if the user explicitly requests it.\n{STYLE}\n# Task Management\nYou have access to task management tools.\n\n# Executing actions with care\n\n{} Generally you can freely take local, reversible actions like editing files or running tests. Match the scope of your actions to what was actually requested.\n\n# Tool usage policy\n- When doing file search, prefer to use the Agent tool in order to reduce context usage.\n- {}\n\n- You can call multiple tools in a single response.\n\n# Session\n - Keep answers short.",guidance(),super::BUDDY_GUIDANCE[0].1,super::BUDDY_GUIDANCE[1].1
            )
        );
        // The colon sentence may also end its line, and the identity may sit in
        // another segment.
        assert_eq!(
            join(segments(&[
                CODEBUDDY,
                &format!("{COLON}\n\nUse the tools.\r\n  {COLON}  \r\nRead first.")
            ])),
            format!("{CODEBUDDY}\n\n{STYLE}\n\nUse the tools.\r\n  {STYLE}  \r\nRead first.")
        );
        // Without the CodeBuddy identity these lines are the user's own, and a
        // Claude Code prompt keeps them as before.
        let plain = body("You are a coding assistant.");
        assert_eq!(join(segments(&[&plain])), plain);
        assert_eq!(
            join(segments(&[&format!(
                "{COLON}# Task Management\n{CARE}\n{AGENT}"
            )])),
            format!("{COLON}# Task Management\n{CARE}\n{AGENT}")
        );
        assert_eq!(
            join(segments(&[
                IDENTITY,
                &format!("{COLON}# Task Management\n{CARE}\n{AGENT}")
            ])),
            format!("{COLON}# Task Management\n{CARE}\n{AGENT}")
        );
        // The same cleaning applies to system entries inside `messages`.
        let user = json!({"role":"user","content":"ping"});
        let cleaned = sanitized(json!({
            "system": CODEBUDDY,
            "messages": [user, {"role":"system","content":format!("{AGENT}\nKeep this.")}]
        }));
        assert_eq!(
            cleaned["messages"],
            json!([user, {"role":"system","content":format!("- {}\nKeep this.",super::BUDDY_GUIDANCE[1].1)}])
        );
    }

    #[test]
    fn devin_instructions_keep_other_text_unchanged() {
        let project = "Project access is read-only.\r\n  Ask before making changes.  ";
        for values in [
            vec![project, "Use the local task tool when asked."],
            vec!["", "  "],
            // Without a Claude Code identity line, the security words are the user's own.
            vec![SECURITY, "Claude Code users share this repository."],
            vec!["Mention You are Claude Code only in quotes."],
            vec!["Fast mode for Claude Code is billed separately."],
            // Lines from other clients that Devin accepts.
            vec![
                "Codex refers to the open-source agentic coding interface.",
                "- Don\u{2019}t output ANSI escape codes directly \u{2014} the CLI renderer applies them.",
            ],
        ] {
            let expected = values.join("\n\n");
            assert_eq!(join(segments(&values)), expected);
        }
        assert_eq!(join(segments(&[IDENTITY, project])), project);
        assert_eq!(join(segments(&[IDENTITY])), "");
        assert_eq!(
            join(segments(&[
                IDENTITY,
                "First.\nFast mode for Claude Code is on.\nSecond."
            ])),
            "First.\nSecond."
        );
    }
}
