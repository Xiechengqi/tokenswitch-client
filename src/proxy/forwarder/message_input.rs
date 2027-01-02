//! Rewrite newer Claude Code input when a Messages upstream says it does not
//! know it: `tool_reference` blocks, `defer_loading` and mid-conversation
//! `role: "system"` messages.
//! Sources: docs/provider/protocol-evidence.md, 2027-01-02 tool search.
use super::{chat_http::Field, chat_http::Fields, image_input, Bytes, StatusCode, Value};
use crate::proxy::anthropic_tool_wire::tool_reference_to_text;
use serde_json::json;

const TOOL_REFERENCE: &str = "tool_reference";
const DEFER_LOADING: &str = "defer_loading";

/// What the error names. Anything vague stays unclaimed and reaches the client.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Claims {
    pub(super) tool_reference: bool,
    pub(super) defer_loading: bool,
    pub(super) system_message: bool,
}

/// What a rewrite actually found in the request.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Replaced {
    pub(super) tool_reference: bool,
    pub(super) defer_loading: bool,
}

impl Replaced {
    pub(super) fn any(self) -> bool {
        self.tool_reference || self.defer_loading
    }
}

pub(super) fn claims(status: StatusCode, error: &Value) -> Claims {
    let mut claims = Claims::default();
    if matches!(status.as_u16(), 400 | 415 | 422) {
        claims.collect(error);
    }
    claims
}

/// Fields the upstream refused and the request really carries.
pub(super) fn rejected(status: StatusCode, error: &Value, wire: &Bytes) -> Fields {
    let mut fields = Fields::new();
    let claims = claims(status, error);
    let tools =
        (claims.tool_reference || claims.defer_loading) && may_contain_tool_references(wire);
    let system = claims.system_message && may_contain_system_message(wire);
    if !tools && !system {
        return fields;
    }
    let Ok(mut body) = serde_json::from_slice::<Value>(wire) else {
        return fields;
    };
    if tools {
        let replaced = replace_tool_references(&mut body);
        if (claims.tool_reference && replaced.tool_reference)
            || (claims.defer_loading && replaced.defer_loading)
        {
            fields.insert(Field::ToolReference);
        }
    }
    if system && replace_system_messages(&mut body) {
        fields.insert(Field::SystemMessage);
    }
    fields
}

impl Claims {
    fn collect(&mut self, error: &Value) {
        match error {
            Value::String(message) => self.read(message),
            Value::Array(items) => items.iter().for_each(|item| self.collect(item)),
            Value::Object(map) => {
                // Pydantic puts the field path beside the message.
                if let (Some(path), Some(message)) = (
                    map.get("loc").and_then(Value::as_array),
                    map.get("msg").and_then(Value::as_str),
                ) {
                    let path = path
                        .iter()
                        .map(|part| {
                            part.as_str()
                                .map_or_else(|| part.to_string(), str::to_string)
                        })
                        .collect::<Vec<_>>()
                        .join(".");
                    self.read(&format!("{path}: {message}"));
                }
                for key in [
                    "error", "message", "detail", "msg", "errors", "metadata", "raw",
                ] {
                    if let Some(value) = map.get(key) {
                        self.collect(value);
                    }
                }
            }
            _ => {}
        }
    }

    fn read(&mut self, message: &str) {
        // One quote style, and no escapes from an error nested as JSON text.
        let message = message
            .to_ascii_lowercase()
            .replace('\\', "")
            .replace(['"', '`'], "'");
        self.tool_reference |= unsupported_content_type(&message, TOOL_REFERENCE)
            || unknown_variant(&message, TOOL_REFERENCE).is_some()
            || message.contains(
                "input tag 'tool_reference' found using 'type' does not match any of the expected tags",
            )
            || image_input::ends_claim(&message, "tool_result contains unsupported content");
        self.defer_loading |= message
            .contains("deferred custom tools are only supported on anthropic models")
            || unknown_field(&message, DEFER_LOADING);
        self.system_message |= message.contains("unexpected role 'system'")
            || unknown_variant(&message, "system").is_some_and(|names| names.contains(&"user"))
            || message.split("messages.").skip(1).any(|rest| {
                let role = rest.trim_start_matches(|c: char| c.is_ascii_digit());
                role.len() < rest.len()
                    && role.starts_with(".role: input should be 'user' or 'assistant'")
            })
            || message
                .split("invalid discriminator value. expected 'user' | 'assistant' at messages.")
                .skip(1)
                .any(|rest| {
                    let role = rest.trim_start_matches(|c: char| c.is_ascii_digit());
                    role.len() < rest.len() && starts_with_word(role, ".role")
                })
            || message
                .split("invalid role:")
                .skip(1)
                .any(|rest| starts_with_word(rest.trim_start_matches([' ', '\'']), "system"))
            || message.contains("角色信息不正确");
    }
}

fn starts_with_word(text: &str, word: &str) -> bool {
    text.strip_prefix(word)
        .is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
}

/// `unsupported content type 'x'`, also with an index as in `content[0] type`.
fn unsupported_content_type(message: &str, kind: &str) -> bool {
    message.split("unsupported content").skip(1).any(|rest| {
        let rest = rest
            .strip_prefix('[')
            .and_then(|rest| rest.split_once(']'))
            .map_or(rest, |(_, rest)| rest);
        rest.strip_prefix(" type")
            .is_some_and(|rest| starts_with_word(rest.trim_start_matches([' ', ':', '\'']), kind))
    })
}

/// The names serde would accept, unless they include the refused one.
fn unknown_variant<'a>(message: &'a str, name: &str) -> Option<Vec<&'a str>> {
    let (_, expected) = message.split_once(&format!("unknown variant '{name}', expected "))?;
    let names = expected.split('\'').skip(1).step_by(2).collect::<Vec<_>>();
    (!names.is_empty() && !names.contains(&name)).then_some(names)
}

/// The field itself is refused, not merely listed among the accepted ones.
fn unknown_field(message: &str, field: &str) -> bool {
    message.match_indices(field).any(|(at, _)| {
        let after = message[at + field.len()..].trim_start_matches(['\'', ':', ' ']);
        let before = message[..at]
            .trim_end_matches(|c: char| {
                c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '[' | ']')
            })
            .trim_end_matches(['\'', ':', ' ']);
        [
            "extra inputs are not permitted",
            "extra fields not permitted",
            "was unexpected",
        ]
        .iter()
        .any(|claim| after.starts_with(claim))
            || [
                "unknown field",
                "unknown parameter",
                "unrecognized field",
                "unexpected field",
            ]
            .iter()
            .any(|claim| before.ends_with(claim))
    })
}

/// Scan for quoted names, so a request without them is never parsed again.
/// Quotes inside JSON strings are escaped and cannot match.
pub(super) fn may_contain_tool_references(wire: &[u8]) -> bool {
    [&b"\"tool_reference\""[..], b"\"defer_loading\""]
        .iter()
        .any(|needle| memchr::memmem::find(wire, needle).is_some())
}

/// The top-level `system` key is in almost every request. Only a role counts.
pub(super) fn may_contain_system_message(wire: &[u8]) -> bool {
    memchr::memmem::find_iter(wire, b"\"system\"").any(|at| {
        wire[..at]
            .trim_ascii_end()
            .strip_suffix(b":")
            .is_some_and(|key| key.trim_ascii_end().ends_with(b"\"role\""))
    })
}

/// Without the references, tools can no longer stay deferred: an upstream that
/// does not know one does not know the other.
pub(super) fn replace_tool_references(body: &mut Value) -> Replaced {
    let mut replaced = Replaced::default();
    for message in array_mut(body, "messages") {
        for part in array_mut(message, "content") {
            if part["type"] == "tool_result" {
                for nested in array_mut(part, "content") {
                    replaced.tool_reference |= tool_reference_to_text(nested);
                }
            } else {
                replaced.tool_reference |= tool_reference_to_text(part);
            }
        }
    }
    for tool in array_mut(body, "tools") {
        if let Some(tool) = tool.as_object_mut() {
            // shift_remove keeps the order of the other keys, and the cache prefix.
            replaced.defer_loading |= tool.shift_remove(DEFER_LOADING).is_some();
        }
    }
    replaced
}

fn array_mut<'a>(value: &'a mut Value, key: &str) -> impl Iterator<Item = &'a mut Value> {
    value
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
}

/// Turn each system message into a reminder in the adjacent user message. It
/// stays where it was: moving it to the top-level `system` would change the
/// start of the prompt and lose the upstream cache.
pub(super) fn replace_system_messages(body: &mut Value) -> bool {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return false;
    };
    if !messages.iter().any(|message| message["role"] == "system") {
        return false;
    }
    // The last message written holds a reminder, so a following user joins it.
    let mut joined = false;
    for mut message in std::mem::take(messages) {
        let system = message["role"] == "system";
        if system {
            let content = reminder(message["content"].take());
            message["role"] = json!("user");
            message["content"] = Value::Array(content);
        }
        let after_user = messages
            .last_mut()
            .filter(|last| message["role"] == "user" && last["role"] == "user");
        match after_user {
            Some(last) if system || joined => {
                let mut content = content_blocks(last["content"].take());
                content.extend(content_blocks(message["content"].take()));
                // Tool results must come first. The sort is stable.
                content.sort_by_key(|block| block["type"] != "tool_result");
                last["content"] = Value::Array(content);
                joined = true;
            }
            _ if system && message["content"] == json!([]) => joined = false,
            _ => {
                messages.push(message);
                joined = system;
            }
        }
    }
    true
}

fn content_blocks(content: Value) -> Vec<Value> {
    match content {
        Value::Array(blocks) => blocks,
        Value::String(text) if !text.trim().is_empty() => vec![json!({"type":"text","text":text})],
        _ => Vec::new(),
    }
}

/// One envelope around all the text. Each block keeps its own `cache_control`.
fn reminder(content: Value) -> Vec<Value> {
    let is_text = |block: &Value| block["type"] == "text";
    let mut blocks = content_blocks(content);
    blocks.retain(|block| {
        !is_text(block)
            || block["text"]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty())
    });
    if let Some(first) = blocks.iter_mut().find(|block| is_text(block)) {
        let text = first["text"].as_str().unwrap_or_default();
        first["text"] = json!(format!("<system-reminder>\n{text}"));
    }
    if let Some(last) = blocks.iter_mut().rfind(|block| is_text(block)) {
        let text = last["text"].as_str().unwrap_or_default();
        last["text"] = json!(format!("{text}\n</system-reminder>"));
    }
    blocks
}
