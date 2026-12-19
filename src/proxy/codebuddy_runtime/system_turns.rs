//! Keep interleaved instructions where the caller put them.
//!
//! Buddy models (DeepSeek and the other chat-template models behind the Buddy
//! gateway) render every `system` message into one leading system prompt. A
//! client that appends a developer note after each turn (FreeHand's status
//! line, Codex's mid-session developer items, Claude mid-conversation system
//! turns) therefore rewrites the very top of the prompt on every request: the
//! upstream prefix cache only matches the instructions and the notes it has
//! already seen, and the whole conversation after them is billed as new input.
//!
//! Only the leading run of system messages is the system prompt. Every system
//! message after the first non-system message becomes a user turn at the same
//! position, wrapped in a fixed `<system-reminder>` envelope so the model still
//! reads it as an instruction. How a message is rewritten depends only on the
//! messages before it, so an append-only conversation stays append-only on the
//! wire and each request extends the previous one's cached prefix.

use serde_json::{json, Value};

const OPEN: &str = "<system-reminder>\n";
const CLOSE: &str = "\n</system-reminder>";

fn is_instruction_role(role: &str) -> bool {
    role.eq_ignore_ascii_case("system") || role.eq_ignore_ascii_case("developer")
}

/// Demote every instruction message after the first non-instruction message to
/// a user turn. Returns how many messages were rewritten.
pub(super) fn demote_interleaved_system_messages(messages: &mut [Value]) -> usize {
    let mut leading = true;
    let mut demoted = 0;
    for message in messages.iter_mut() {
        let Some(object) = message.as_object_mut() else {
            leading = false;
            continue;
        };
        let instruction = object
            .get("role")
            .and_then(Value::as_str)
            .map(str::trim)
            .is_some_and(is_instruction_role);
        if !instruction {
            leading = false;
            continue;
        }
        if leading {
            continue;
        }
        object.insert("role".to_string(), Value::String("user".to_string()));
        if let Some(content) = object.get_mut("content") {
            wrap_content(content);
        }
        demoted += 1;
    }
    demoted
}

fn wrap_content(content: &mut Value) {
    match content {
        Value::String(text) => *text = format!("{OPEN}{text}{CLOSE}"),
        Value::Array(blocks) => {
            let text_only = blocks.iter().all(|block| {
                block.get("type").and_then(Value::as_str) == Some("text")
                    && block.get("text").is_some_and(Value::is_string)
            });
            if text_only {
                let text = blocks
                    .iter()
                    .filter_map(|block| block.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n");
                *content = Value::String(format!("{OPEN}{text}{CLOSE}"));
            } else {
                blocks.insert(0, json!({"type":"text","text":OPEN.trim_end()}));
                blocks.push(json!({"type":"text","text":CLOSE.trim_start()}));
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roles(messages: &[Value]) -> Vec<&str> {
        messages
            .iter()
            .map(|message| message["role"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn leading_instructions_stay_system_and_later_ones_become_user_turns() {
        let mut messages = vec![
            json!({"role":"system","content":"base"}),
            json!({"role":"developer","content":"policy"}),
            json!({"role":"user","content":"task"}),
            json!({"role":"assistant","tool_calls":[{"id":"a","type":"function","function":{"name":"run","arguments":"{}"}}]}),
            json!({"role":"tool","tool_call_id":"a","content":"done"}),
            json!({"role":"system","content":"[harness] turn 1"}),
            json!({"role":"developer","content":[{"type":"text","text":"one"},{"type":"text","text":"two"}]}),
        ];
        assert_eq!(demote_interleaved_system_messages(&mut messages), 2);
        assert_eq!(
            roles(&messages),
            [
                "system",
                "developer",
                "user",
                "assistant",
                "tool",
                "user",
                "user"
            ]
        );
        assert_eq!(messages[0]["content"], "base");
        assert_eq!(messages[1]["content"], "policy");
        assert_eq!(
            messages[5]["content"],
            "<system-reminder>\n[harness] turn 1\n</system-reminder>"
        );
        assert_eq!(
            messages[6]["content"],
            "<system-reminder>\none\ntwo\n</system-reminder>"
        );
    }

    #[test]
    fn a_conversation_without_a_system_prompt_demotes_every_instruction() {
        let mut messages = vec![
            json!({"role":"user","content":"task"}),
            json!({"role":"system","content":"late"}),
        ];
        assert_eq!(demote_interleaved_system_messages(&mut messages), 1);
        assert_eq!(roles(&messages), ["user", "user"]);
    }

    #[test]
    fn image_blocks_keep_their_parts_inside_the_envelope() {
        let image = json!({"type":"image_url","image_url":{"url":"data:image/png;base64,AA=="}});
        let mut messages = vec![
            json!({"role":"user","content":"task"}),
            json!({"role":"system","content":[{"type":"text","text":"see"},image.clone()]}),
        ];
        demote_interleaved_system_messages(&mut messages);
        assert_eq!(
            messages[1]["content"],
            json!([
                {"type":"text","text":"<system-reminder>"},
                {"type":"text","text":"see"},
                image,
                {"type":"text","text":"</system-reminder>"}
            ])
        );
    }

    #[test]
    fn an_append_only_conversation_stays_append_only_after_demotion() {
        let mut history = vec![
            json!({"role":"system","content":"base"}),
            json!({"role":"user","content":"task"}),
        ];
        let mut previous: Option<Vec<Value>> = None;
        for turn in 0..4 {
            history.push(json!({"role":"assistant","content":format!("step {turn}")}));
            history.push(json!({"role":"system","content":format!("[harness] turn {turn}")}));
            let mut wire = history.clone();
            demote_interleaved_system_messages(&mut wire);
            if let Some(previous) = previous.as_ref() {
                assert_eq!(&wire[..previous.len()], previous.as_slice());
            }
            assert_eq!(roles(&wire)[0], "system");
            assert!(roles(&wire)[1..].iter().all(|role| *role != "system"));
            previous = Some(wire);
        }
    }
}
