//! Validate only protocol-owned tool positions. Never interpret tool payloads as messages.
use super::{controls::parameter_error, tool_validation};
use crate::proxy::{transforms::response_input_items, ProxyError, ProxyRoute};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn object_arguments(value: &Value) -> bool {
    // Stream the values as IgnoredAny so a dense argument cannot allocate a second JSON tree.
    value.as_str().is_some_and(|s| {
        s.trim_start().starts_with('{') && serde_json::from_str::<serde::de::IgnoredAny>(s).is_ok()
    })
}

pub(super) fn valid_identity(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 512 && !s.chars().any(char::is_control)
}

fn string<'a>(v: &'a Value, path: &str) -> Result<&'a str, ProxyError> {
    v.as_str()
        .filter(|s| valid_identity(s))
        .ok_or_else(|| parameter_error(path, "requires a nonempty tool identity"))
}

#[derive(Default)]
struct Pairs<'a> {
    pending: BTreeMap<&'a str, (&'static str, String)>,
    seen: BTreeSet<&'a str>,
}

impl<'a> Pairs<'a> {
    fn call(&mut self, id: &'a Value, kind: &'static str, path: String) -> Result<(), ProxyError> {
        let id = string(id, &path)?;
        if self.pending.len() >= 128 {
            return Err(parameter_error(&path, "exceeds 128 parallel tool calls"));
        }
        if !self.seen.insert(id) {
            return Err(parameter_error(&path, "has a duplicate tool call ID"));
        }
        self.pending.insert(id, (kind, path));
        Ok(())
    }
    fn result(&mut self, id: &Value, kind: &str, path: &str) -> Result<(), ProxyError> {
        let id = string(id, path)?;
        if self
            .pending
            .remove(id)
            .is_none_or(|(expected, _)| expected != kind)
        {
            return Err(parameter_error(
                path,
                "requires a matching preceding tool call of the same type",
            ));
        }
        Ok(())
    }
    fn finish(&self) -> Result<(), ProxyError> {
        if let Some((_, path)) = self.pending.values().next() {
            return Err(parameter_error(
                path,
                "requires exactly one tool result before the next turn",
            ));
        }
        Ok(())
    }
}

// Claude requires the results first in the immediate user turn. Sort only
// those blocks after validating the complete set. Preserve every other block
// in order and never synthesize a missing result.
pub(super) fn order_claude_results(request: &mut Value) {
    let Some(messages) = request.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let mut ids = BTreeMap::new();
    for msg in messages {
        if msg["role"] == "assistant" {
            ids.clear();
            for (i, block) in msg["content"].as_array().into_iter().flatten().enumerate() {
                if block["type"] == "tool_use" {
                    if let Some(id) = block["id"].as_str() {
                        ids.insert(id.to_owned(), i);
                    }
                }
            }
        } else if !ids.is_empty() && msg["role"] == "user" {
            if let Some(blocks) = msg.get_mut("content").and_then(Value::as_array_mut) {
                blocks.sort_by_key(|b| {
                    if b["type"] == "tool_result" {
                        b["tool_use_id"]
                            .as_str()
                            .and_then(|id| ids.get(id))
                            .copied()
                            .unwrap_or(usize::MAX)
                    } else {
                        usize::MAX
                    }
                });
            }
            ids.clear();
        }
    }
}

// Generic Responses bridges can turn unrecognized items into empty messages
// or omit them. Only inspect actual history positions, never tool payloads.
fn check_history_part(item: &Value, path: &str) -> Result<(), ProxyError> {
    let kind = item["type"].as_str().unwrap_or_default();
    let base = ["_call_output", "_call", "_tool_result", "_result"]
        .into_iter()
        .find_map(|suffix| kind.strip_suffix(suffix))
        .unwrap_or(kind);
    let hosted = match base {
        "mcp_list_tools" | "mcp_approval_request" | "mcp_approval_response" => Some("mcp"),
        _ => tool_validation::hosted_tool(base),
    };
    if let Some(name) = hosted {
        return Err(parameter_error(
            "input",
            &format!("cannot replay hosted {name} history at {path}"),
        ));
    }
    if kind.ends_with("_call") || kind.ends_with("_call_output") {
        return Err(parameter_error(
            "input",
            &format!("cannot replay this tool call or result at {path}"),
        ));
    }
    let citation = |part: &Value| {
        matches!(
            part["type"].as_str(),
            Some("url_citation" | "file_citation" | "container_file_citation" | "file_path")
        )
    };
    if citation(item)
        || item["annotations"]
            .as_array()
            .is_some_and(|a| a.iter().any(citation))
    {
        return Err(parameter_error(
            "input",
            &format!("cannot preserve hosted tool citations at {path}"),
        ));
    }
    Ok(())
}

pub(super) fn validate(request: &Value, route: ProxyRoute) -> Result<(), ProxyError> {
    let mut pairs = Pairs::default();
    if route == ProxyRoute::CodexResponses {
        for (i, item) in response_input_items(request).iter().enumerate() {
            let path = format!("input[{i}]");
            match item["type"].as_str() {
                Some("function_call" | "custom_tool_call") => {
                    string(&item["name"], &format!("{path}.name"))?;
                    let kind = if item["type"] == "function_call" {
                        if !object_arguments(&item["arguments"]) {
                            return Err(parameter_error(
                                &format!("{path}.arguments"),
                                "requires a JSON object",
                            ));
                        }
                        "function"
                    } else {
                        if !item["input"].is_string() {
                            return Err(parameter_error(
                                &format!("{path}.input"),
                                "requires a string",
                            ));
                        }
                        "custom"
                    };
                    pairs.call(&item["call_id"], kind, path)?;
                }
                Some("tool_search_call") => {
                    tool_validation::require_client_search(item, "input")?;
                    pairs.call(&item["call_id"], "search", path)?;
                }
                Some("tool_search_output") => {
                    tool_validation::require_client_search(item, "input")?;
                    pairs.result(&item["call_id"], "search", &path)?;
                }
                Some("function_call_output" | "custom_tool_call_output") => {
                    if item["output"].is_null() {
                        return Err(parameter_error(&path, "requires a tool result"));
                    }
                    pairs.result(
                        &item["call_id"],
                        if item["type"] == "function_call_output" {
                            "function"
                        } else {
                            "custom"
                        },
                        &path,
                    )?;
                }
                _ => {
                    check_history_part(item, &path)?;
                    if item.get("type").is_none() || item["type"] == "message" {
                        for part in item["content"].as_array().into_iter().flatten() {
                            check_history_part(part, &path)?;
                        }
                    }
                    if item["role"] == "user" {
                        pairs.finish()?;
                    }
                }
            }
        }
    } else {
        for (i, msg) in request["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let path = format!("messages[{i}]");
            if route == ProxyRoute::CodexChatCompletions {
                if msg["role"] == "tool" {
                    if msg["content"].is_null() {
                        return Err(parameter_error(&path, "requires tool result content"));
                    }
                    pairs.result(&msg["tool_call_id"], "function", &path)?;
                    continue;
                }
                pairs.finish()?;
                if let Some(calls) = msg.get("tool_calls").filter(|v| !v.is_null()) {
                    let calls = calls
                        .as_array()
                        .filter(|_| msg["role"] == "assistant")
                        .ok_or_else(|| parameter_error(&path, "requires assistant tool_calls"))?;
                    for (j, call) in calls.iter().enumerate() {
                        let p = format!("{path}.tool_calls[{j}]");
                        string(&call["function"]["name"], &format!("{p}.function.name"))?;
                        if call.get("type").is_some_and(|v| v != "function")
                            || !object_arguments(&call["function"]["arguments"])
                        {
                            return Err(parameter_error(
                                &format!("{p}.function.arguments"),
                                "requires a JSON object",
                            ));
                        }
                        pairs.call(&call["id"], "function", p)?;
                    }
                }
            } else {
                if msg["role"] == "assistant" {
                    pairs.finish()?;
                }
                for (j, block) in msg["content"].as_array().into_iter().flatten().enumerate() {
                    let p = format!("{path}.content[{j}]");
                    match block["type"].as_str() {
                        Some("tool_use") => {
                            string(&block["name"], &format!("{p}.name"))?;
                            if msg["role"] != "assistant" || !block["input"].is_object() {
                                return Err(parameter_error(
                                    &p,
                                    "requires an assistant tool_use with object input",
                                ));
                            }
                            pairs.call(&block["id"], "function", p)?;
                        }
                        Some("tool_result") => {
                            if msg["role"] != "user" {
                                return Err(parameter_error(&p, "requires a user tool result"));
                            }
                            pairs.result(&block["tool_use_id"], "function", &p)?;
                        }
                        _ => {}
                    }
                }
                if msg["role"] == "user" {
                    pairs.finish()?
                }
            }
        }
    }
    pairs.finish()
}

#[test]
fn zen_tool_history_checks_ids_types_and_order_without_scanning_opaque_values() {
    use serde_json::json;
    use ProxyRoute::*;
    let mut request = json!({"input":[{"type":"function_call","call_id":"one","name":"lookup","arguments":"{\"type\":\"image\"}"},{"type":"function_call_output","call_id":"one","output":"ok"}]});
    validate(&request, CodexResponses).unwrap();
    request["input"][1]["type"] = json!("custom_tool_call_output");
    assert!(validate(&request, CodexResponses).is_err());
    assert!(validate(
        &json!({"messages":[{"role":"tool","tool_call_id":"bad","content":"ok"}]}),
        CodexChatCompletions
    )
    .is_err());
    assert!(validate(&json!({"messages":[{"role":"assistant","content":[{"type":"tool_use","name":"lookup","id":"one","input":{}}]},{"role":"user","content":[{"type":"text","text":"next"}]}]}),ClaudeMessages).is_err());
    for arg in ["", "[]", "not-json", "{}{}", "{oops}"] {
        assert!(!object_arguments(&json!(arg)))
    }
}

#[test]
fn zen_claude_tool_result_sort_is_stable_and_does_not_invent_history() {
    let mut req = serde_json::json!({"messages":[
        {"role":"assistant","content":[{"type":"tool_use","id":"one","name":"a","input":{}},{"type":"tool_use","id":"two","name":"b","input":{}}]},
        {"role":"user","content":[{"type":"text","text":"first"},{"type":"tool_result","tool_use_id":"two","content":"2","is_error":true},
            {"type":"text","text":"last"},{"type":"tool_result","tool_use_id":"one","content":"1"}]}]});
    validate(&req, ProxyRoute::ClaudeMessages).unwrap();
    order_claude_results(&mut req);
    let parts = &req["messages"][1]["content"];
    assert_eq!(parts[0]["tool_use_id"], "one");
    assert_eq!(parts[1]["is_error"], true);
    assert_eq!(parts[2]["text"], "first");
    assert_eq!(parts[3]["text"], "last");
}
