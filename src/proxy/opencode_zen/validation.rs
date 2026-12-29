use super::ZenWire;
use crate::proxy::{anthropic_semantics, response_semantics, ProxyError};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

fn invalid() -> ProxyError {
    ProxyError::bad_gateway("OpenCode Zen invalid JSON response or terminal")
}
fn string(value: &Value, field: &str) -> bool {
    value
        .get(field)
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
}
fn function(call: &Value, chat: bool) -> bool {
    let function = if chat {
        call.get("function").unwrap_or(&Value::Null)
    } else {
        call
    };
    string(call, if chat { "id" } else { "call_id" })
        && string(function, "name")
        && super::tool_history::object_arguments(&function["arguments"])
}
fn usage(value: &Value, wire: ZenWire) -> bool {
    let Some(usage) = value.get("usage").filter(|v| !v.is_null()) else {
        return true;
    };
    let required = if wire == ZenWire::Chat {
        ["prompt_tokens", "completion_tokens"]
    } else {
        ["input_tokens", "output_tokens"]
    };
    usage.is_object()
        && required
            .iter()
            .all(|key| usage.get(*key).and_then(Value::as_u64).is_some())
        && usage
            .get("total_tokens")
            .is_none_or(|v| v.as_u64().is_some())
        && [
            "prompt_tokens_details",
            "completion_tokens_details",
            "input_tokens_details",
            "output_tokens_details",
        ]
        .iter()
        .all(|key| {
            usage.get(*key).filter(|v| !v.is_null()).is_none_or(|v| {
                v.is_object()
                    && [
                        "cached_tokens",
                        "reasoning_tokens",
                        "audio_tokens",
                        "accepted_prediction_tokens",
                        "rejected_prediction_tokens",
                    ]
                    .iter()
                    .all(|k| v.get(*k).is_none_or(|n| n.as_u64().is_some()))
            })
        })
}

pub(in crate::proxy) fn validate(value: &Value, wire: ZenWire) -> Result<(), ProxyError> {
    if !value.is_object()
        || value.get("error").is_some_and(|v| !v.is_null())
        || !string(value, "id")
        || !string(value, "model")
        || !usage(value, wire)
    {
        return Err(invalid());
    }
    let valid = match wire {
        ZenWire::Chat => {
            let choice = value.pointer("/choices/0").ok_or_else(invalid)?;
            let message = choice
                .get("message")
                .filter(|v| v.is_object())
                .ok_or_else(invalid)?;
            value
                .get("choices")
                .and_then(Value::as_array)
                .is_some_and(|v| v.len() == 1)
                && message.get("role").and_then(Value::as_str) == Some("assistant")
                && message
                    .get("content")
                    .is_none_or(|v| v.is_null() || v.is_string())
                && [
                    "reasoning_content",
                    "reasoning_text",
                    "reasoning",
                    "refusal",
                ]
                .iter()
                .all(|key| {
                    message
                        .get(*key)
                        .is_none_or(|v| v.is_null() || v.is_string())
                })
                && message
                    .get("function_call")
                    .filter(|v| !v.is_null())
                    .is_none_or(|v| {
                        string(v, "name")
                            && v.get("arguments").and_then(Value::as_str).is_some_and(|a| {
                                serde_json::from_str::<Value>(a).is_ok_and(|v| v.is_object())
                            })
                    })
                && (choice["finish_reason"] != "function_call"
                    || message.get("function_call").is_some_and(Value::is_object))
                && message
                    .get("tool_calls")
                    .filter(|v| !v.is_null())
                    .is_none_or(|v| {
                        v.as_array().is_some_and(|calls| {
                            calls.len() <= 128 && calls.iter().all(|c| function(c, true))
                        })
                    })
                && choice
                    .get("finish_reason")
                    .and_then(Value::as_str)
                    .is_some_and(|s| {
                        matches!(
                            s,
                            "stop" | "length" | "tool_calls" | "function_call" | "content_filter"
                        )
                    })
                && (choice["finish_reason"] != "tool_calls"
                    || message
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .is_some_and(|v| !v.is_empty()))
        }
        ZenWire::Responses => {
            if !matches!(
                response_semantics::classify_value(value),
                response_semantics::SemanticObservation::SuccessTerminal
                    | response_semantics::SemanticObservation::IncompleteTerminal
            ) {
                return Err(invalid());
            }
            value
                .get("output")
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    items.iter().all(|item| {
                        item.get("error").is_none_or(Value::is_null)
                            && item
                                .get("status")
                                .and_then(Value::as_str)
                                .is_none_or(|s| matches!(s, "completed" | "incomplete"))
                            && match item.get("type").and_then(Value::as_str) {
                                Some("message") => {
                                    item.get("role").and_then(Value::as_str) == Some("assistant")
                                        && item
                                            .get("content")
                                            .and_then(Value::as_array)
                                            .is_some_and(|parts| {
                                                parts.iter().all(|part| {
                                                    match part.get("type").and_then(Value::as_str) {
                                                        Some("output_text") => part
                                                            .get("text")
                                                            .is_some_and(Value::is_string),
                                                        Some("refusal") => part
                                                            .get("refusal")
                                                            .is_some_and(Value::is_string),
                                                        _ => false,
                                                    }
                                                })
                                            })
                                }
                                Some("function_call") => function(item, false),
                                Some("reasoning") => {
                                    item.get("summary").is_none_or(|v| v.is_array())
                                }
                                _ => false,
                            }
                    })
                })
        }
        ZenWire::Messages => {
            matches!(
                anthropic_semantics::inspect_json_value_with_timing(value, false, None),
                Ok(anthropic_semantics::AnthropicJsonObservation::Success)
            ) && value
                .get("stop_reason")
                .and_then(Value::as_str)
                .is_some_and(|s| {
                    matches!(
                        s,
                        "end_turn"
                            | "max_tokens"
                            | "stop_sequence"
                            | "tool_use"
                            | "pause_turn"
                            | "refusal"
                            | "model_context_window_exceeded"
                    )
                })
        }
    };
    if valid {
        Ok(())
    } else {
        Err(invalid())
    }
}

pub(in crate::proxy) fn stream_usage(value: &Value) -> Result<(), ProxyError> {
    if let Some(usage) = value.get("usage").filter(|v| !v.is_null()) {
        if !usage.is_object()
            || [
                "prompt_tokens",
                "completion_tokens",
                "input_tokens",
                "output_tokens",
                "total_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
            ]
            .iter()
            .any(|k| usage.get(*k).is_some_and(|n| n.as_u64().is_none()))
        {
            return Err(invalid());
        }
    }
    Ok(())
}

/// A tool emitted on one turn must be suitable for the next turn's history.
/// Messages emits one start per call. Responses may repeat the identity on
/// added, done, and the final document. Arguments stay in request memory
/// only until EOF, under the same limit as pending tool output.
#[derive(Default)]
pub(super) struct NativeCalls {
    calls: BTreeMap<u64, NativeCall>,
    other_items: BTreeSet<u64>,
}

struct NativeCall {
    id: String,
    name: String,
    complete: bool,
    item_id: Option<String>,
    arguments: String,
    arguments_done: bool,
}

fn tool_error() -> ProxyError {
    ProxyError::bad_gateway("OpenCode Zen inconsistent native function call")
}

fn argument_object(text: &str) -> Result<Value, ProxyError> {
    crate::proxy::unique_json::parse(text)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(tool_error)
}

impl NativeCall {
    fn snapshot(&mut self, text: &str) -> Result<(), ProxyError> {
        let current = argument_object(text)?;
        if !self.arguments.is_empty()
            && self.arguments != text
            && argument_object(&self.arguments)? != current
        {
            return Err(tool_error());
        }
        if self.arguments.is_empty() {
            self.arguments = text.to_owned();
        }
        self.arguments_done = true;
        Ok(())
    }
}

// StandardClient includes hosted execution streams for other drivers. Zen
// exposes only reviewed public events and flat, declared function calls.
pub(super) fn response_event(value: &Value, event: Option<&str>) -> Result<(), ProxyError> {
    let kind = value["type"].as_str().or(event);
    let unavailable = || ProxyError::bad_gateway("OpenCode Zen unsupported Responses output event");
    if event.is_some_and(|label| label.starts_with("response.") && Some(label) != kind) {
        return Err(unavailable());
    }
    if !matches!(
        kind,
        None | Some(
            "response.created"
                | "response.queued"
                | "response.in_progress"
                | "response.output_item.added"
                | "response.output_item.done"
                | "response.content_part.added"
                | "response.content_part.done"
                | "response.output_text.delta"
                | "response.output_text.done"
                | "response.output_text.annotation.added"
                | "response.refusal.delta"
                | "response.refusal.done"
                | "response.reasoning_summary_part.added"
                | "response.reasoning_summary_part.done"
                | "response.reasoning_summary_text.delta"
                | "response.reasoning_summary_text.done"
                | "response.reasoning_text.delta"
                | "response.reasoning_text.done"
                | "response.function_call_arguments.delta"
                | "response.function_call_arguments.done"
                | "response.completed"
                | "response.incomplete"
        )
    ) {
        return Err(unavailable());
    }
    let item_event = matches!(
        kind,
        Some("response.output_item.added" | "response.output_item.done")
    );
    let terminal = matches!(kind, Some("response.completed" | "response.incomplete"))
        || (kind.is_none() && matches!(value["status"].as_str(), Some("completed" | "incomplete")));
    if item_event != value.get("item").is_some()
        || value.get("part").is_some_and(|p| {
            !matches!(
                p["type"].as_str(),
                Some("output_text" | "refusal" | "reasoning_text" | "summary_text")
            )
        })
        || !terminal
            && [&value["response"]["output"], &value["output"]]
                .iter()
                .any(|items| !items.is_null() && items.as_array().is_none_or(|a| !a.is_empty()))
    {
        return Err(unavailable());
    }
    for item in value
        .get("item")
        .into_iter()
        .chain(value["response"]["output"].as_array().into_iter().flatten())
        .chain(value["output"].as_array().into_iter().flatten())
    {
        if !matches!(
            item["type"].as_str(),
            Some("message" | "reasoning" | "function_call")
        ) {
            return Err(unavailable());
        }
    }
    Ok(())
}

impl NativeCalls {
    pub(super) fn has_calls(&self) -> bool {
        !self.calls.is_empty()
    }
    pub(super) fn retained_bytes(&self) -> usize {
        self.calls
            .values()
            .map(|c| {
                192 + c.id.capacity()
                    + c.name.capacity()
                    + c.arguments.capacity()
                    + c.item_id.as_ref().map_or(0, String::capacity)
            })
            .sum::<usize>()
            .saturating_add(self.other_items.len().saturating_mul(64))
    }

    pub(super) fn working_bytes(&self) -> usize {
        self.calls
            .values()
            .map(|c| c.arguments.len())
            .max()
            .unwrap_or_default()
            .saturating_mul(128)
    }

    fn bind_item(&mut self, index: u64, item: Option<&Value>) -> Result<(), ProxyError> {
        let Some(value) = item else {
            return Ok(());
        };
        let id = value
            .as_str()
            .filter(|s| super::tool_history::valid_identity(s))
            .ok_or_else(tool_error)?;
        if self
            .calls
            .iter()
            .any(|(i, c)| *i != index && c.item_id.as_deref() == Some(id))
        {
            return Err(tool_error());
        }
        let call = self.calls.get_mut(&index).ok_or_else(tool_error)?;
        if call.item_id.as_deref().is_some_and(|prior| prior != id) {
            return Err(tool_error());
        }
        if call.item_id.is_none() {
            call.item_id = Some(id.into());
        }
        Ok(())
    }

    fn register(
        &mut self,
        index: u64,
        call: &Value,
        complete: bool,
        terminal: bool,
    ) -> Result<(), ProxyError> {
        if self.other_items.contains(&index)
            || (complete
                && call["type"] == "function_call"
                && call.get("status").is_some_and(|s| s != "completed"))
        {
            return Err(tool_error());
        }
        let id_key = if call["type"] == "tool_use" {
            "id"
        } else {
            "call_id"
        };
        let id = call[id_key]
            .as_str()
            .filter(|s| super::tool_history::valid_identity(s))
            .ok_or_else(tool_error)?;
        let name = call["name"].as_str().ok_or_else(tool_error)?;
        if let Some(prior) = self.calls.get_mut(&index) {
            if prior.id != id || prior.name != name || (!terminal && (!complete || prior.complete))
            {
                return Err(tool_error());
            }
            prior.complete |= complete;
        } else {
            if self.calls.len() >= 128 || self.calls.values().any(|p| p.id == id) {
                return Err(tool_error());
            }
            self.calls.insert(
                index,
                NativeCall {
                    id: id.into(),
                    name: name.into(),
                    complete,
                    item_id: None,
                    arguments: String::new(),
                    arguments_done: false,
                },
            );
        }
        if id_key == "call_id" {
            self.bind_item(index, call.get("id"))?;
            let prior = self.calls.get_mut(&index).ok_or_else(tool_error)?;
            if complete {
                prior.snapshot(call["arguments"].as_str().ok_or_else(tool_error)?)?;
            } else if let Some(args) = call.get("arguments") {
                prior.arguments = args.as_str().ok_or_else(tool_error)?.to_owned();
            }
        }
        Ok(())
    }

    pub(super) fn observe(
        &mut self,
        wire: ZenWire,
        v: &Value,
        event: Option<&str>,
        terminal: bool,
    ) -> Result<(), ProxyError> {
        let kind = v["type"].as_str().or(event);
        match wire {
            ZenWire::Messages
                if kind == Some("content_block_start")
                    && v["content_block"]["type"] == "tool_use" =>
            {
                self.register(
                    v["index"].as_u64().ok_or_else(tool_error)?,
                    &v["content_block"],
                    true,
                    false,
                )?;
            }
            ZenWire::Responses
                if matches!(
                    kind,
                    Some("response.output_item.added" | "response.output_item.done")
                ) =>
            {
                let call = &v["item"];
                let index = v["output_index"].as_u64().ok_or_else(tool_error)?;
                if call["type"] != "function_call" {
                    if self.calls.contains_key(&index)
                        || (self.other_items.insert(index) && self.other_items.len() > 256)
                    {
                        return Err(tool_error());
                    }
                } else {
                    let done = kind == Some("response.output_item.done");
                    if done && !function(call, false) {
                        return Err(tool_error());
                    }
                    self.register(index, call, done, false)?;
                }
            }
            ZenWire::Responses
                if matches!(
                    kind,
                    Some(
                        "response.function_call_arguments.delta"
                            | "response.function_call_arguments.done"
                    )
                ) =>
            {
                let index = v["output_index"].as_u64().ok_or_else(tool_error)?;
                self.bind_item(index, v.get("item_id"))?;
                let call = self.calls.get_mut(&index).ok_or_else(tool_error)?;
                if call.complete
                    || call.arguments_done
                    || v.get("call_id").is_some_and(|id| id != &call.id)
                    || v.get("name").is_some_and(|name| name != &call.name)
                {
                    return Err(tool_error());
                }
                if kind == Some("response.function_call_arguments.delta") {
                    call.arguments
                        .push_str(v["delta"].as_str().ok_or_else(tool_error)?);
                } else {
                    call.snapshot(v["arguments"].as_str().ok_or_else(tool_error)?)?;
                }
            }
            ZenWire::Responses if terminal => {
                let doc = v.get("response").unwrap_or(v);
                let mut count = 0;
                for (index, item) in doc["output"].as_array().into_iter().flatten().enumerate() {
                    if item["type"] == "function_call" {
                        self.register(index as u64, item, true, true)?;
                        count += 1;
                    }
                }
                // Some endpoints omit the final output array after item.done.
                // A populated output must agree with every published call.
                if self.calls.values().any(|c| !c.complete)
                    || (doc["output"].as_array().is_some_and(|a| !a.is_empty())
                        && count != self.calls.len())
                {
                    return Err(tool_error());
                }
            }
            _ => {}
        }
        if self
            .calls
            .values()
            .map(|c| c.arguments.len())
            .sum::<usize>()
            > 1024 * 1024
        {
            return Err(tool_error());
        }
        Ok(())
    }
}

/// Validate only protocol-owned call locations, never opaque input/arguments.
pub(in crate::proxy) fn client_tools(
    value: &Value,
    names: &BTreeSet<String>,
) -> Result<(), ProxyError> {
    let check = |name: Option<&str>| {
        if name.is_some_and(|n| names.contains(n)) {
            Ok(())
        } else {
            Err(ProxyError::bad_gateway(
                "OpenCode Zen called a tool unavailable to the client",
            ))
        }
    };
    if let Some(message) = value.pointer("/choices/0/message") {
        for call in message
            .get("tool_calls")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            check(call.pointer("/function/name").and_then(Value::as_str))?;
        }
        if let Some(function) = message.get("function_call").filter(|v| !v.is_null()) {
            check(function.get("name").and_then(Value::as_str))?;
        }
    }
    let item = |item: &Value| {
        match item["type"].as_str() {
            // Custom and namespaced tools are bridged to flat functions.
            // No server-executed tools are enabled on the Zen lane.
            Some("custom_tool_call" | "server_tool_use") => Err(invalid()),
            Some("tool_use" | "function_call") if !item["namespace"].is_null() => Err(invalid()),
            Some("tool_use" | "function_call") => check(item["name"].as_str()),
            _ => Ok(()),
        }
    };
    for pointer in [
        "/output",
        "/response/output",
        "/content",
        "/message/content",
    ] {
        for value in value
            .pointer(pointer)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            item(value)?;
        }
    }
    for pointer in ["/item", "/content_block"] {
        if let Some(value) = value.pointer(pointer) {
            item(value)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn zen_native_calls_do_not_reuse_message_indices_or_accept_incomplete_calls() {
        let mut calls = NativeCalls::default();
        let other =
            json!({"type":"response.output_item.added","output_index":1,"item":{"type":"message"}});
        calls
            .observe(ZenWire::Responses, &other, None, false)
            .unwrap();
        let mut call = json!({"type":"response.output_item.done","output_index":1,"item":{"type":"function_call","name":"echo","call_id":"call1","arguments":"{}"}});
        assert!(calls
            .observe(ZenWire::Responses, &call, None, false)
            .is_err());
        call["output_index"] = json!(2);
        call["item"]["status"] = json!("incomplete");
        assert!(calls
            .observe(ZenWire::Responses, &call, None, false)
            .is_err());
        let doc = json!({"id":"resp_test","model":"test-free","status":"completed","output":[{"type":"message","role":"assistant","content":[]}]});
        response_event(&doc, None).unwrap();
    }

    #[test]
    fn zen_native_calls_bind_unique_ids_to_the_same_index_and_name() {
        let mut seen = NativeCalls::default();
        let call =
            json!({"type":"function_call","name":"lookup","call_id":"call1","arguments":"{}"});
        let added = json!({"type":"response.output_item.added","output_index":0,"item":call});
        seen.observe(ZenWire::Responses, &added, None, false)
            .unwrap();
        let done = json!({"type":"response.output_item.done","output_index":0,"item":call});
        for (key, value) in [("call_id", "call2"), ("name", "other"), ("arguments", "[]")] {
            let mut bad = done.clone();
            bad["item"][key] = json!(value);
            assert!(seen.observe(ZenWire::Responses, &bad, None, false).is_err());
        }
        let mut duplicate = added;
        duplicate["output_index"] = json!(1);
        assert!(seen
            .observe(ZenWire::Responses, &duplicate, None, false)
            .is_err());
        let terminal = json!({"response":{"output":[call]}});
        let empty = json!({"response":{"output":[]}});
        assert!(seen
            .observe(ZenWire::Responses, &empty, None, true)
            .is_err());
        seen.observe(ZenWire::Responses, &done, None, false)
            .unwrap();
        seen.observe(ZenWire::Responses, &terminal, None, true)
            .unwrap();
        assert!(seen
            .observe(ZenWire::Responses, &done, None, false)
            .is_err());
        let mut seen = NativeCalls::default();
        let mut block = json!({"index":0,"content_block":{"type":"tool_use","id":"call1","name":"lookup","input":{}}});
        let event = Some("content_block_start");
        seen.observe(ZenWire::Messages, &block, event, false)
            .unwrap();
        block["index"] = json!(1);
        assert!(seen
            .observe(ZenWire::Messages, &block, event, false)
            .is_err());
        for id in ["ab\nc".to_owned(), "x".repeat(513)] {
            block["content_block"]["id"] = json!(id);
            assert!(seen
                .observe(ZenWire::Messages, &block, event, false)
                .is_err());
        }
        block["content_block"]["id"] = json!("call2");
        seen.observe(ZenWire::Messages, &block, event, false)
            .unwrap();
    }

    #[test]
    fn zen_native_tool_authority_is_flat_and_does_not_extend_to_hosted_calls() {
        let names = BTreeSet::from(["lookup".to_string()]);
        for item in [
            json!({"type":"server_tool_use","name":"lookup"}),
            json!({"type":"custom_tool_call","name":"lookup"}),
            json!({"type":"function_call","name":"lookup","namespace":"different"}),
        ] {
            assert!(client_tools(&json!({"item":item}), &names).is_err());
        }
        let valid = json!({"content_block":{"type":"tool_use","name":"lookup","input":{
            "type":"server_tool_use","namespace":"opaque"}}});
        client_tools(&valid, &names).unwrap();
    }

    #[test]
    fn zen_json_validation_rejects_malformed_success_and_nested_failures() {
        for value in [
            json!({"choices":[{"message":null,"finish_reason":"stop"}]}),
            json!({"id":"c","model":"free","choices":[{"message":{"role":"user","content":"bad"},"finish_reason":"stop"}]}),
            json!({"id":"c","model":"free","choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":-1,"completion_tokens":1}}),
        ] {
            assert!(validate(&value, ZenWire::Chat).is_err());
        }
        assert!(validate(&json!({"id":"r","model":"free","status":"completed","output":[],"response":{"error":{"code":"bad"}}}),ZenWire::Responses).is_err());
        assert!(validate(&json!({"id":"m","model":"free","type":"message","role":"assistant","content":[],"stop_reason":"unknown","usage":{"input_tokens":1,"output_tokens":0}}),ZenWire::Messages).is_err());
        assert!(validate(&json!({"id":"c","model":"free","choices":[{"message":{"role":"assistant","content":null,"refusal":"declined"},"finish_reason":"content_filter"}]}),ZenWire::Chat).is_ok());
    }
}
