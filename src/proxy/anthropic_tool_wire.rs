//! Claude tool-result and tool-name preparation for OpenAI-shaped upstreams.
//!
//! The helpers in this file only understand protocol-owned Claude positions.
//! Tool call arguments and tool output payloads remain opaque user data.

use super::transforms::{anthropic_document_text, titled_document_text};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const OPENAI_TOOL_NAME_MAX_CHARS: usize = 64;
const HASHED_NAME_SUFFIX_CHARS: usize = 12; // "__" plus ten hex characters.
const MAX_COLLISION_ATTEMPTS: u64 = 64;

fn legal_openai_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= OPENAI_TOOL_NAME_MAX_CHARS
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
}

fn hashed_openai_tool_name(original: &str, attempt: u64) -> String {
    let mut digest = Sha256::new();
    digest.update(b"tokenswitch-client:anthropic-openai-tool-name:v1\0");
    digest.update((original.len() as u64).to_be_bytes());
    digest.update(original.as_bytes());
    digest.update(attempt.to_be_bytes());
    let hash = hex::encode(&digest.finalize()[..5]);
    let prefix_len = OPENAI_TOOL_NAME_MAX_CHARS - HASHED_NAME_SUFFIX_CHARS;
    let prefix = original
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '_' | '-') {
                character
            } else {
                '_'
            }
        })
        .take(prefix_len)
        .collect::<String>();
    format!("{prefix}__{hash}")
}

fn insert_name(names: &mut BTreeSet<String>, value: Option<&Value>) {
    if let Some(name) = value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        names.insert(name.to_string());
    }
}

fn collect_block_names(block: &Value, names: &mut BTreeSet<String>) {
    match block.get("type").and_then(Value::as_str) {
        Some("tool_use" | "server_tool_use") => insert_name(names, block.get("name")),
        Some("tool_reference") => insert_name(names, block.get("tool_name")),
        Some("tool_addition" | "tool_removal") => {
            insert_name(names, block.pointer("/tool/name"));
            insert_name(names, block.pointer("/tool/definition/name"));
        }
        _ => {}
    }
    if block.get("type").and_then(Value::as_str) == Some("tool_result") {
        if let Some(parts) = block.get("content").and_then(Value::as_array) {
            for part in parts {
                collect_block_names(part, names);
            }
        }
    }
    if let Some(references) = block
        .pointer("/content/tool_references")
        .and_then(Value::as_array)
    {
        for reference in references {
            collect_block_names(reference, names);
        }
    }
}

fn collect_claude_protocol_tool_names(input: &Value) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    if let Some(tools) = input.get("tools").and_then(Value::as_array) {
        for tool in tools {
            insert_name(&mut names, tool.get("name"));
        }
    }
    if let Some(choice) = input.get("tool_choice") {
        insert_name(&mut names, choice.get("name"));
        insert_name(&mut names, choice.pointer("/function/name"));
    }
    if let Some(messages) = input.get("messages").and_then(Value::as_array) {
        for message in messages {
            if let Some(blocks) = message.get("content").and_then(Value::as_array) {
                for block in blocks {
                    collect_block_names(block, &mut names);
                }
            }
        }
    }
    names
}

fn rewrite_field(value: &mut Value, field: &str, wire_names: &BTreeMap<String, String>) {
    let Some(original) = value.get(field).and_then(Value::as_str) else {
        return;
    };
    let Some(wire) = wire_names.get(original) else {
        return;
    };
    if let Some(object) = value.as_object_mut() {
        object.insert(field.to_string(), Value::String(wire.clone()));
    }
}

fn tool_loaded_text(name: &str) -> String {
    format!("Tool loaded: {name}")
}

/// For a Messages upstream that does not know the block. Names stay as sent.
pub(crate) fn tool_reference_to_text(block: &mut Value) -> bool {
    let known = block.get("type").and_then(Value::as_str) == Some("tool_reference")
        && block.get("tool_name").is_some_and(Value::is_string);
    if known {
        materialize_tool_reference(block, &BTreeMap::new());
    }
    known
}

fn materialize_tool_reference(block: &mut Value, wire_names: &BTreeMap<String, String>) {
    let Some(original) = block.get("tool_name").and_then(Value::as_str) else {
        return;
    };
    let wire = wire_names.get(original).map_or(original, String::as_str);
    let mut text = tool_loaded_text(wire);
    if wire != original {
        text.push_str(&format!(" (listed as {original})"));
    }
    let cache_control = block.get("cache_control").cloned();
    *block = json!({"type":"text","text":text});
    if let Some(cache_control) = cache_control {
        block["cache_control"] = cache_control;
    }
}

fn rewrite_block_names(block: &mut Value, wire_names: &BTreeMap<String, String>) {
    match block.get("type").and_then(Value::as_str) {
        Some("tool_use" | "server_tool_use") => rewrite_field(block, "name", wire_names),
        Some("tool_reference") => materialize_tool_reference(block, wire_names),
        Some("tool_addition" | "tool_removal") => {
            if let Some(tool) = block.get_mut("tool") {
                rewrite_field(tool, "name", wire_names);
                if let Some(definition) = tool.get_mut("definition") {
                    rewrite_field(definition, "name", wire_names);
                }
            }
        }
        _ => {}
    }
    if block.get("type").and_then(Value::as_str) == Some("tool_result") {
        if let Some(parts) = block.get_mut("content").and_then(Value::as_array_mut) {
            for part in parts {
                rewrite_block_names(part, wire_names);
            }
        }
    }
    if let Some(references) = block
        .pointer_mut("/content/tool_references")
        .and_then(Value::as_array_mut)
    {
        for reference in references {
            rewrite_block_names(reference, wire_names);
        }
    }
}

/// Rewrite only Claude protocol tool identities that an OpenAI-shaped upstream
/// cannot accept. The returned map is wire-name -> original client name, the
/// same direction used by the Claude response restoration patcher.
pub(crate) fn rewrite_claude_tools_for_openai(input: &mut Value) -> BTreeMap<String, String> {
    let names = collect_claude_protocol_tool_names(input);
    let mut original_to_wire = BTreeMap::new();
    let mut used_wire = BTreeSet::new();
    for original in &names {
        if legal_openai_tool_name(original) {
            continue;
        }
        let mut selected = None;
        for attempt in 0..MAX_COLLISION_ATTEMPTS {
            let candidate = hashed_openai_tool_name(original, attempt);
            if !names.contains(&candidate) && !used_wire.contains(&candidate) {
                used_wire.insert(candidate.clone());
                selected = Some(candidate);
                break;
            }
        }
        let Some(candidate) = selected else {
            // A 40-bit collision sixty-four times is already implausible; fall
            // back to the last deterministic spelling rather than dropping the tool.
            let candidate = hashed_openai_tool_name(original, MAX_COLLISION_ATTEMPTS);
            original_to_wire.insert(original.clone(), candidate.clone());
            continue;
        };
        original_to_wire.insert(original.clone(), candidate);
    }

    if let Some(tools) = input.get_mut("tools").and_then(Value::as_array_mut) {
        for tool in tools {
            rewrite_field(tool, "name", &original_to_wire);
        }
    }
    if let Some(choice) = input.get_mut("tool_choice") {
        rewrite_field(choice, "name", &original_to_wire);
        if let Some(function) = choice.get_mut("function") {
            rewrite_field(function, "name", &original_to_wire);
        }
    }
    if let Some(messages) = input.get_mut("messages").and_then(Value::as_array_mut) {
        for message in messages {
            if let Some(blocks) = message.get_mut("content").and_then(Value::as_array_mut) {
                for block in blocks {
                    rewrite_block_names(block, &original_to_wire);
                }
            }
        }
    }

    original_to_wire
        .into_iter()
        .map(|(original, wire)| (wire, original))
        .collect()
}

fn compact_json(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn block_text_fragments(block: &Value, depth: usize) -> Vec<String> {
    if depth > 16 {
        return vec![compact_json(block)];
    }
    match block {
        Value::String(text) => return vec![text.clone()],
        Value::Array(items) => {
            return items
                .iter()
                .flat_map(|item| block_text_fragments(item, depth + 1))
                .collect();
        }
        Value::Object(_) => {}
        other => return vec![compact_json(other)],
    }

    match block.get("type").and_then(Value::as_str) {
        Some("text" | "input_text" | "output_text") => vec![block
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()],
        Some("tool_reference") => vec![tool_loaded_text(
            block
                .get("tool_name")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        )],
        Some("search_result") => match block.get("content").and_then(Value::as_array) {
            Some(items) => {
                let body = items
                    .iter()
                    .flat_map(|item| block_text_fragments(item, depth + 1))
                    .collect::<Vec<_>>()
                    .join("\n");
                let mut lines = Vec::new();
                for key in ["title", "source"] {
                    if let Some(value) = block
                        .get(key)
                        .and_then(Value::as_str)
                        .filter(|value| !value.is_empty())
                    {
                        lines.push(value.to_string());
                    }
                }
                if !body.is_empty() {
                    lines.push(body);
                }
                if lines.is_empty() {
                    vec![String::new()]
                } else {
                    vec![lines.join("\n")]
                }
            }
            None => vec![compact_json(block)],
        },
        Some("document") => match block.pointer("/source/type").and_then(Value::as_str) {
            Some("text") => vec![anthropic_document_text(block)],
            Some("content") => match block.pointer("/source/content").and_then(Value::as_array) {
                Some(items) => vec![titled_document_text(
                    block,
                    &items
                        .iter()
                        .flat_map(|item| block_text_fragments(item, depth + 1))
                        .collect::<Vec<_>>()
                        .join("\n"),
                )],
                None => vec![compact_json(block)],
            },
            _ => vec![compact_json(block)],
        },
        _ => vec![compact_json(block)],
    }
}

fn pure_chat_text_content(value: &Value) -> bool {
    match value {
        Value::String(_) => true,
        Value::Array(items) => items.iter().all(|item| {
            item.get("type").and_then(Value::as_str) == Some("text")
                && item.get("text").and_then(Value::as_str).is_some()
        }),
        _ => false,
    }
}

/// Render a Claude tool-result content value as strict Chat tool content.
/// Already valid string/text-only content is cloned unchanged; every repaired
/// array contains only `type:text` parts and preserves block order.
pub(crate) fn chat_tool_result_content(value: &Value) -> Value {
    if pure_chat_text_content(value) {
        return value.clone();
    }
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .flat_map(|item| block_text_fragments(item, 0))
                .map(|text| json!({"type":"text","text":text}))
                .collect(),
        ),
        Value::Null => Value::Null,
        other => Value::Array(vec![json!({"type":"text","text":compact_json(other)})]),
    }
}

/// Render a Claude tool result as the single readable string used by the
/// Responses function_call_output compatibility path.
pub(crate) fn responses_tool_result_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .flat_map(|item| block_text_fragments(item, 0))
            .collect::<Vec<_>>()
            .join("\n"),
        other => compact_json(other),
    }
}

/// Gemini function responses can carry arbitrary JSON, but Claude-only block
/// variants are not meaningful there. Arrays therefore use the same readable
/// text rendering while scalar results keep their existing shape.
pub(crate) fn gemini_tool_result_content(value: &Value) -> Value {
    match value {
        Value::Array(_) => chat_tool_result_content(value),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hashed_names_are_stable_bounded_and_collision_ready() {
        let long = format!("mcp__{}__tool", "a".repeat(100));
        let first = hashed_openai_tool_name(&long, 0);
        assert_eq!(first, hashed_openai_tool_name(&long, 0));
        assert!(first.chars().count() <= OPENAI_TOOL_NAME_MAX_CHARS);
        assert!(legal_openai_tool_name(&first));
        assert_ne!(first, hashed_openai_tool_name(&long, 1));
        let suffix = first.rsplit_once("__").unwrap().1;
        assert_eq!(suffix.len(), 10);
        assert!(suffix.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn rewrite_covers_declarations_choice_history_and_references() {
        let long = format!("mcp__{}__lookup", "x".repeat(70));
        let dotted = "mcp__server.lookups__get";
        let mut input = json!({
            "tools":[{"name":long,"input_schema":{"type":"object"}},{"name":dotted,"input_schema":{"type":"object"}}],
            "tool_choice":{"type":"tool","name":long},
            "messages":[
                {"role":"assistant","content":[{"type":"tool_use","id":"a","name":long,"input":{}}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"a","content":[
                    {"type":"tool_reference","tool_name":long},
                    {"type":"tool_reference","tool_name":dotted}
                ]}]}
            ]
        });
        let aliases = rewrite_claude_tools_for_openai(&mut input);
        assert_eq!(aliases.len(), 2);
        let long_wire = input["tools"][0]["name"].as_str().unwrap().to_string();
        let dotted_wire = input["tools"][1]["name"].as_str().unwrap().to_string();
        assert_eq!(input["tool_choice"]["name"], long_wire);
        assert_eq!(input["messages"][0]["content"][0]["name"], long_wire);
        assert_eq!(
            input["messages"][1]["content"][0]["content"][0]["text"],
            format!("Tool loaded: {long_wire} (listed as {long})")
        );
        assert_eq!(
            input["messages"][1]["content"][0]["content"][1]["text"],
            format!("Tool loaded: {dotted_wire} (listed as {dotted})")
        );
        assert_eq!(
            aliases.get(&long_wire).map(String::as_str),
            Some(long.as_str())
        );
        assert_eq!(aliases.get(&dotted_wire).map(String::as_str), Some(dotted));
    }

    #[test]
    fn undeclared_history_names_are_rewritten_identically_across_requests() {
        let long = format!("mcp__{}__lookup", "y".repeat(70));
        let make = |tools: Value| json!({"tools":tools,"messages":[{"role":"assistant","content":[{"type":"tool_use","id":"a","name":long,"input":{}}]}]});
        let mut first = make(json!([]));
        let mut second = make(json!([{"name":"unrelated","input_schema":{"type":"object"}}]));
        rewrite_claude_tools_for_openai(&mut first);
        rewrite_claude_tools_for_openai(&mut second);
        assert_eq!(
            first["messages"][0]["content"][0]["name"],
            second["messages"][0]["content"][0]["name"]
        );
    }

    #[test]
    fn chat_content_preserves_pure_text_and_repairs_mixed_blocks() {
        let pure = json!({"type":"tool_result","content":[{"type":"text","text":"a","cache_control":{"type":"ephemeral"}}]})["content"].clone();
        assert_eq!(chat_tool_result_content(&pure), pure);
        let mixed = json!([
            {"type":"text","text":"before"},
            {"type":"tool_reference","tool_name":"lookup"},
            {"type":"search_result","source":"s","title":"t","content":[{"type":"text","text":"result"}]},
            {"type":"mystery","value":1}
        ]);
        assert_eq!(
            chat_tool_result_content(&mixed),
            json!([
                {"type":"text","text":"before"},
                {"type":"text","text":"Tool loaded: lookup"},
                {"type":"text","text":"t\ns\nresult"},
                {"type":"text","text":"{\"type\":\"mystery\",\"value\":1}"}
            ])
        );
    }

    #[test]
    fn responses_text_is_readable_and_ordered() {
        let content = json!([
            {"type":"text","text":"before"},
            {"type":"tool_reference","tool_name":"lookup"},
            {"type":"unknown","answer":2}
        ]);
        assert_eq!(
            responses_tool_result_text(&content),
            "before\nTool loaded: lookup\n{\"type\":\"unknown\",\"answer\":2}"
        );
        assert_eq!(responses_tool_result_text(&json!("plain")), "plain");
    }

    #[test]
    fn search_and_document_text_keep_titles_and_sources() {
        let content = json!([
            {"type":"search_result","title":"Example","source":"https://example.test/a","content":[{"type":"text","text":"body"}]},
            {"type":"search_result","content":[{"type":"text","text":"body only"}]},
            {"type":"document","title":"notes.txt","source":{"type":"text","data":"file body"}},
            {"type":"document","title":"bundle","source":{"type":"content","content":[{"type":"text","text":"first"},{"type":"text","text":"second"}]}}
        ]);
        assert_eq!(
            responses_tool_result_text(&content),
            "Example\nhttps://example.test/a\nbody\nbody only\nFile: notes.txt\nfile body\nFile: bundle\nfirst\nsecond"
        );
    }
}
