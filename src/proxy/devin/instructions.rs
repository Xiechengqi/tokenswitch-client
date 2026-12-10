//! Claude Code and CodeBuddy Code client lines that Devin rejects in the
//! system text.
//!
//! Devin ends a generation with Connect `permission_denied` when the system text
//! carries some client sentences. Devin's own matching ignores case and
//! surrounding text, so a matching line is removed in full rather than partly
//! rewritten. The one exception is a CodeBuddy sentence that its template glues
//! to the next heading: only that sentence is removed. This module matches the
//! exact sentences that each client sends, only when that client's identity line
//! is present, and leaves every other line unchanged. The bisection is recorded
//! in `docs/provider/protocol-evidence.md`.

use std::borrow::Cow;

use serde_json::Value;

/// Claude Code's billing attribution, matched at the start of the trimmed line.
/// The Messages conversion already drops a block that holds only this line.
const BILLING_PREFIX: &str = "x-anthropic-billing-header:";

/// Claude Code identity lines, matched at the start of the trimmed line.
const IDENTITY_PREFIXES: &[&str] = &[
    "You are Claude Code",
    "You are a Claude agent, built on Anthropic's Claude Agent SDK",
];

/// Claude Code product lines, matched anywhere in the line. Like the security
/// guidance, they are removed only when an identity line is present.
const CLIENT_FRAGMENTS: &[&str] = &[
    "Claude Code is available as a CLI",
    "Fast mode for Claude Code",
];

/// Claude Code's security guidance, matched anywhere in the line. CodeBuddy Code
/// sends the same guidance. It is removed only when an identity line shows that
/// one of these clients wrote the system text, so the same words written by a
/// user stay in place.
const CLAUDE_CODE_SECURITY_FRAGMENTS: &[&str] = &[
    "authorized security testing",
    "destructive techniques, DoS attacks",
    "Dual-use security tools",
];

/// CodeBuddy Code's identity, matched at the start of the trimmed line. WorkBuddy
/// runs CodeBuddy Code, which sends this prompt in print mode and to subagents.
/// Devin accepts the line itself, so it is kept and only enables the CodeBuddy
/// removals below.
const CODEBUDDY_IDENTITY_PREFIX: &str = "You are CodeBuddy Code";

/// CodeBuddy Code prompt lines that Devin rejects, matched anywhere in the line.
/// Each fills one line of the rendered prompt. The security guidance above is
/// removed as well.
const CODEBUDDY_FRAGMENTS: &[&str] = &[
    "Carefully consider the reversibility and blast radius of actions",
    "You should proactively use the Agent tool with specialized agents",
];

/// CodeBuddy Code sentences that Devin rejects, removed from the line on their
/// own. The prompt template glues the next heading to the end of this line.
const CODEBUDDY_SENTENCES: &[&str] = &[
    "- Do not use a colon before tool calls. Your tool calls may not be shown directly in the output, so text like \"Let me read the file:\" followed by a read tool call should just be \"Let me read the file.\" with a period.",
];

/// Which clients wrote the system text, from their identity lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Client {
    claude_code: bool,
    codebuddy: bool,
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
    let client = client(
        content_texts(&body["system"]).chain(
            messages
                .iter()
                .filter(|message| is_system(message))
                .flat_map(|message| content_texts(&message["content"])),
        ),
    );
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

fn content_texts(content: &Value) -> impl Iterator<Item = &str> {
    let (text, blocks) = match content {
        Value::String(text) => (Some(text.as_str()), &[][..]),
        Value::Array(blocks) => (None, blocks.as_slice()),
        _ => (None, &[][..]),
    };
    text.into_iter().chain(blocks.iter().filter_map(block_text))
}

fn client<'a>(texts: impl IntoIterator<Item = &'a str>) -> Client {
    let mut client = Client::default();
    for line in texts.into_iter().flat_map(str::lines) {
        let line = line.trim_start();
        client.claude_code |= starts_with_identity(line);
        client.codebuddy |= line.starts_with(CODEBUDDY_IDENTITY_PREFIX);
    }
    client
}

fn starts_with_identity(line: &str) -> bool {
    IDENTITY_PREFIXES
        .iter()
        .any(|prefix| line.starts_with(prefix))
}

fn clean_line(line: &str, client: Client) -> Line {
    if is_removed(line, client) {
        return Line::Remove;
    }
    if !client.codebuddy {
        return Line::Keep;
    }
    let mut rest = Cow::Borrowed(line);
    for sentence in CODEBUDDY_SENTENCES {
        if rest.contains(sentence) {
            rest = Cow::Owned(rest.replace(sentence, ""));
        }
    }
    match rest {
        Cow::Borrowed(_) => Line::Keep,
        Cow::Owned(rest) if rest.trim().is_empty() => Line::Remove,
        Cow::Owned(rest) => Line::Rewrite(rest),
    }
}

fn is_removed(line: &str, client: Client) -> bool {
    let line = line.trim();
    let fragment = |fragments: &[&str]| fragments.iter().any(|fragment| line.contains(fragment));
    line.starts_with(BILLING_PREFIX)
        || starts_with_identity(line)
        || (client.claude_code && fragment(CLIENT_FRAGMENTS))
        || ((client.claude_code || client.codebuddy) && fragment(CLAUDE_CODE_SECURITY_FRAGMENTS))
        || (client.codebuddy && fragment(CODEBUDDY_FRAGMENTS))
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::{join, sanitize_claude_system_messages};

    const IDENTITY: &str = "You are Claude Code, Anthropic's official CLI for Claude.";
    const SDK_IDENTITY: &str = "You are a Claude agent, built on Anthropic's Claude Agent SDK.";
    const SECURITY: &str = "IMPORTANT: Assist with authorized security testing, defensive security, CTF challenges, and educational contexts. Refuse requests for destructive techniques, DoS attacks, mass targeting, supply chain compromise, or detection evasion for malicious purposes. Dual-use security tools (C2 frameworks, credential testing, exploit development) require clear authorization context: pentesting engagements, CTF competitions, security research, or defensive use cases.";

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
            "\nYou are an agent working with the user.\n\n# Harness\n - Use the tools.\n\n# Environment\n - Primary working directory: /work\n - Model IDs: claude-opus-5-5.\n\n# Session\n - Keep answers short."
        );
        // Claude Code in print mode and the Agent SDK use a different identity line.
        assert_eq!(
            join(segments(&[&format!(
                "{SDK_IDENTITY}\n\n{SECURITY}\n\nUse the tools."
            )])),
            "Use the tools."
        );
        // The guidance may arrive with each sentence on its own line.
        let split = SECURITY.replace(". ", ".\n");
        assert_eq!(split.lines().count(), 3);
        assert_eq!(
            join(segments(&[IDENTITY, &format!("{split}\n\nUse the tools.")])),
            "Use the tools."
        );
        // Identity variants that Devin also rejects.
        assert_eq!(
            join(segments(&[
                "  You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK.\r\nRead files first.\r\n"
            ])),
            "Read files first."
        );
    }

    #[test]
    fn devin_instructions_remove_codebuddy_lines() {
        const CODEBUDDY: &str = "You are CodeBuddy Code.You are an interactive CLI tool that helps users with software engineering tasks. Your main goal is to follow the USER's instructions at each message, denoted by the <user_query> tag.<content_policy>";
        const COLON: &str = "- Do not use a colon before tool calls. Your tool calls may not be shown directly in the output, so text like \"Let me read the file:\" followed by a read tool call should just be \"Let me read the file.\" with a period.";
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
                "{CODEBUDDY}\n1. Keep users safe.\n</content_policy>\n\n# Tone and style\n- Only use emojis if the user explicitly requests it.\n# Task Management\nYou have access to task management tools.\n\n# Executing actions with care\n\n# Tool usage policy\n- When doing file search, prefer to use the Agent tool in order to reduce context usage.\n\n- You can call multiple tools in a single response.\n\n# Session\n - Keep answers short."
            )
        );
        // The colon sentence may also end its line, and the identity may sit in
        // another segment.
        assert_eq!(
            join(segments(&[
                CODEBUDDY,
                &format!("{COLON}\n\nUse the tools.\r\n  {COLON}  \r\nRead first.")
            ])),
            format!("{CODEBUDDY}\n\nUse the tools.\r\nRead first.")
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
            json!([user, {"role":"system","content":"Keep this."}])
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
