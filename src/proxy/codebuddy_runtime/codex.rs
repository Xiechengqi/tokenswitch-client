use serde_json::{Map, Value};

use crate::domain::codebuddy::BUDDY_CODEX_CLI_PREAMBLE;
use crate::proxy::ProxyError;

const BUDDY_CODEX_PREAMBLE: &str =
    "You are a helpful coding assistant. You are expected to be precise, safe, and helpful.";

/// Explicitly authorized prompt-compatibility exception for the exact generated
/// Codex CLI 0.161.0 opening paragraph observed to trigger upstream code 11128.
/// Run on Responses instructions before role conversion: input system/developer
/// items, custom instructions, history and tools must never be scanned. This is
/// separate from protocol normalization and does not change outbound identity.
pub(crate) fn normalize_buddy_codex_instructions(input: &mut Value) -> bool {
    let Some(map) = input.as_object_mut() else {
        return false;
    };
    normalize_buddy_codex_instructions_map(map)
}

pub(super) fn normalize_buddy_codex_instructions_map(input: &mut Map<String, Value>) -> bool {
    let Some(Value::String(text)) = input.get_mut("instructions") else {
        return false;
    };
    let Some(suffix) = text.strip_prefix(BUDDY_CODEX_CLI_PREAMBLE) else {
        return false;
    };
    if suffix.is_empty() || suffix.starts_with("\n\n") || suffix.starts_with("\r\n\r\n") {
        // Retain the behavioral expectation and every byte after this paragraph.
        text.replace_range(..BUDDY_CODEX_CLI_PREAMBLE.len(), BUDDY_CODEX_PREAMBLE);
        true
    } else {
        false
    }
}

/// The Buddy Chat upstream does not store a Responses conversation.
pub(crate) fn validate_buddy_response_history(input: &Value) -> Result<(), ProxyError> {
    let present = |field: &str| {
        input
            .get(field)
            .filter(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty()))
    };
    // A well-formed parent is a lost history, not a malformed request. The 409
    // tells the caller to drop the ID and resend the full conversation.
    if present("previous_response_id").is_some_and(Value::is_string) {
        return Err(ProxyError::codex_parent_unavailable());
    }
    for field in ["previous_response_id", "conversation"] {
        if present(field).is_some() {
            return Err(ProxyError::bad_request(format!(
                "Buddy Responses does not support {field}. Send the full conversation in input."
            )));
        }
    }
    validate_buddy_history_items(input).map_err(ProxyError::bad_request)
}

fn validate_buddy_history_items(input: &Value) -> Result<(), String> {
    let items = match input.get("input") {
        Some(Value::Array(items)) => items.as_slice(),
        Some(item @ Value::Object(_)) => std::slice::from_ref(item),
        _ => &[],
    };
    for item in items {
        let id =
            match item.get("type").and_then(Value::as_str) {
                Some("item_reference") => return Err(
                    "Buddy Responses cannot resolve item_reference. Send the full item in input."
                        .into(),
                ),
                Some("function_call" | "custom_tool_call") => {
                    if super::codebuddy_nonempty_string(item.get("name")).is_none() {
                        return Err("Buddy Responses requires a tool call name".into());
                    }
                    item.get("call_id").or_else(|| item.get("id"))
                }
                Some("tool_search_call") => item.get("call_id").or_else(|| item.get("id")),
                // A result's own item ID does not identify the corresponding call.
                Some("function_call_output" | "custom_tool_call_output" | "tool_search_output") => {
                    item.get("call_id")
                }
                _ => continue,
            };
        super::buddy_history_id(id)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn buddy_responses_does_not_synthesize_missing_tool_ids() {
        for kind in [
            "function_call",
            "custom_tool_call",
            "function_call_output",
            "custom_tool_call_output",
            "tool_search_call",
            "tool_search_output",
        ] {
            let mut input = json!({"input":[{"type":kind,"name":"run"}]});
            assert!(validate_buddy_response_history(&input).is_err());
            input["input"][0]["id"] = json!("item");
            assert_eq!(
                validate_buddy_response_history(&input).is_ok(),
                !kind.ends_with("_output")
            );
            input["input"][0]["call_id"] = json!("a");
            assert!(validate_buddy_response_history(&input).is_ok());
        }
    }

    #[test]
    fn buddy_responses_reports_a_parent_as_lost_history() {
        let error = validate_buddy_response_history(
            &json!({"previous_response_id":"resp_1","input":[{"type":"item_reference","id":"a"}]}),
        )
        .unwrap_err();
        assert_eq!(error.status, 409);
        assert_eq!(error.error_code(), "previous_response_not_found");
        assert_eq!(error.error_param(), Some("previous_response_id"));
        for bad in [
            json!({"previous_response_id":7}),
            json!({"conversation":"conv_1"}),
        ] {
            assert_eq!(
                validate_buddy_response_history(&bad).unwrap_err().status,
                400
            );
        }
        for absent in [json!(null), json!(""), json!(" ")] {
            validate_buddy_response_history(&json!({"previous_response_id":absent,"input":"hi"}))
                .unwrap();
        }
    }

    #[test]
    fn buddy_responses_rejects_unresolved_items_before_the_chat_bridge() {
        for item in [
            json!({"type":"item_reference","id":"remote"}),
            json!({"type":"function_call","call_id":"a","arguments":"{}"}),
            json!({"type":"custom_tool_call","call_id":"a","name":""}),
        ] {
            assert!(validate_buddy_response_history(&json!({"input":[item]})).is_err());
        }
    }

    #[test]
    fn buddy_codex_preamble_preserves_context_history_tools_and_behavioral_expectation() {
        for suffix in [
            "",
            "\n\n# AGENTS.md\nPreserve project policy.",
            "\r\n\r\nCustom instructions.",
        ] {
            let mut input = json!({
                "instructions":format!("{BUDDY_CODEX_CLI_PREAMBLE}{suffix}"),
                "input":[
                    {"role":"developer","content":BUDDY_CODEX_CLI_PREAMBLE},
                    {"role":"user","content":BUDDY_CODEX_CLI_PREAMBLE},
                    {"type":"function_call","call_id":"call-1","name":"lookup","arguments":json!({"q":BUDDY_CODEX_CLI_PREAMBLE}).to_string()},
                    {"type":"function_call_output","call_id":"call-1","output":BUDDY_CODEX_CLI_PREAMBLE},
                    {"role":"assistant","content":BUDDY_CODEX_CLI_PREAMBLE}
                ],
                "tools":[{"type":"function","name":"lookup","description":BUDDY_CODEX_CLI_PREAMBLE,"parameters":{"type":"object"}}],
                "stream":true,"reasoning":{"effort":"low"},"max_output_tokens":256
            });
            let mut expected = input.clone();
            expected["instructions"] = json!(format!("{BUDDY_CODEX_PREAMBLE}{suffix}"));
            normalize_buddy_codex_instructions(&mut input);
            assert_eq!(input, expected);
            // Repeated preparation must not remove additional caller text.
            normalize_buddy_codex_instructions(&mut input);
            assert_eq!(input, expected);
        }
    }

    #[test]
    fn buddy_codex_nonleading_partial_or_nonstring_instructions_remain_unchanged() {
        for instructions in [
            Value::Null,
            json!([{"type":"input_text","text":BUDDY_CODEX_CLI_PREAMBLE}]),
            json!(format!(
                "Custom instructions.\n\n{BUDDY_CODEX_CLI_PREAMBLE}"
            )),
            json!(format!(" {BUDDY_CODEX_CLI_PREAMBLE}")),
            json!(format!("{BUDDY_CODEX_CLI_PREAMBLE} This is quoted text.")),
            json!(format!("{BUDDY_CODEX_CLI_PREAMBLE}\nKeep this exact line.")),
            json!(BUDDY_CODEX_CLI_PREAMBLE.replace("Codex CLI", "another CLI")),
            json!("You are Codex, an agent based on GPT-5."),
        ] {
            let mut input = json!({"instructions":instructions,"input":"ping"});
            let expected = input.clone();
            normalize_buddy_codex_instructions(&mut input);
            assert_eq!(input, expected);
        }
        let mut input = json!({"input":[{"role":"system","content":BUDDY_CODEX_CLI_PREAMBLE}]});
        let expected = input.clone();
        normalize_buddy_codex_instructions(&mut input);
        assert_eq!(input, expected);
    }
}
