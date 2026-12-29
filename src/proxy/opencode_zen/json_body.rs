//! A few gateways answer a stream request with a single JSON document.
//! Translate only a complete, bounded, validated document at transport EOF.
use super::{validate_json, ZenWire};
use crate::proxy::ProxyError;
use serde_json::{json, Value};

// Also used for an SSE data frame carrying a complete Chat document. Only
// the bare JSON transport may supply a synthetic [DONE] at verified EOF.
pub(super) fn chat_chunk(mut doc: Value) -> Result<Value, ProxyError> {
    validate_json(&doc, ZenWire::Chat)?;
    let invalid = || ProxyError::bad_gateway("OpenCode Zen invalid JSON response");
    let choice = &mut doc["choices"][0];
    if !choice["index"].is_null() && choice["index"].as_u64() != Some(0) {
        return Err(invalid());
    }
    let mut message = choice["message"].take();
    if let Some(calls) = message.get_mut("tool_calls").and_then(Value::as_array_mut) {
        for (i, call) in calls.iter_mut().enumerate() {
            if !call["index"].is_null() && call["index"].as_u64() != Some(i as u64) {
                return Err(invalid());
            }
            call["index"] = i.into();
        }
    }
    let mut chunk = json!({"id":doc["id"],"object":"chat.completion.chunk","model":doc["model"],
        "choices":[{"index":0,"delta":message,"finish_reason":doc["choices"][0]["finish_reason"]}]});
    for key in ["usage", "created", "service_tier", "system_fingerprint"] {
        if let Some(v) = doc.get_mut(key) {
            chunk[key] = v.take();
        }
    }
    Ok(chunk)
}

pub(super) fn events(mut doc: Value, wire: ZenWire) -> Result<Vec<u8>, ProxyError> {
    let invalid = || ProxyError::bad_gateway("OpenCode Zen invalid JSON response");
    let mut data = Vec::new();
    let mut push = |event: Value| -> Result<(), ProxyError> {
        data.extend_from_slice(b"data: ");
        serde_json::to_writer(&mut data, &event).map_err(|_| invalid())?;
        data.extend_from_slice(b"\n\n");
        if data.len() > 1024 * 1024 {
            return Err(invalid());
        }
        Ok(())
    };
    if super::errors::failed_document(&doc) {
        push(doc)?;
        return Ok(data);
    }
    super::usage::Counters::default().report(wire, &mut doc, "json")?;
    match wire {
        ZenWire::Chat => {
            push(chat_chunk(doc)?)?;
            data.extend_from_slice(b"data: [DONE]\n\n");
        }
        ZenWire::Messages => {
            validate_json(&doc, wire)?;
            let mut start = doc.clone();
            start["content"] = json!([]);
            start["stop_reason"] = Value::Null;
            start["stop_sequence"] = Value::Null;
            push(json!({"type":"message_start","message":start}))?;
            for (index, block) in doc["content"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .enumerate()
            {
                let mut start = block.clone();
                let delta = match block["type"].as_str() {
                    Some("text") => {
                        start["text"] = json!("");
                        json!({"type":"text_delta","text":block["text"]})
                    }
                    Some("thinking")
                        if block["thinking"].is_string() && block["signature"].is_string() =>
                    {
                        start["thinking"] = json!("");
                        start
                            .as_object_mut()
                            .ok_or_else(invalid)?
                            .remove("signature");
                        json!({"type":"thinking_delta","thinking":block["thinking"]})
                    }
                    Some("tool_use") => {
                        start["input"] = json!({});
                        json!({"type":"input_json_delta","partial_json":block["input"].to_string()})
                    }
                    _ => return Err(invalid()),
                };
                push(json!({"type":"content_block_start","index":index,"content_block":start}))?;
                push(json!({"type":"content_block_delta","index":index,"delta":delta}))?;
                if block["type"] == "thinking" {
                    push(
                        json!({"type":"content_block_delta","index":index,"delta":{"type":"signature_delta","signature":block["signature"]}}),
                    )?;
                }
                push(json!({"type":"content_block_stop","index":index}))?;
            }
            push(
                json!({"type":"message_delta","delta":{"stop_reason":doc["stop_reason"],"stop_sequence":doc["stop_sequence"]},"usage":doc["usage"]}),
            )?;
            push(json!({"type":"message_stop"}))?;
        }
        ZenWire::Responses => {
            validate_json(&doc, wire)?;
            let mut start = doc.clone();
            start["output"] = json!([]);
            start["status"] = json!("in_progress");
            start["usage"] = Value::Null;
            start["incomplete_details"] = Value::Null;
            let mut sequence = 0;
            let mut emit = |mut v: Value| {
                v["sequence_number"] = json!(sequence);
                sequence += 1;
                push(v)
            };
            emit(json!({"type":"response.created","response":start}))?;
            for (i, item) in doc["output"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .enumerate()
            {
                let id = item["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(invalid)?;
                let mut initial = item.clone();
                initial["status"] = json!("in_progress");
                let message = item["type"] == "message";
                if message {
                    initial["content"] = json!([])
                } else if item["type"] == "reasoning" {
                    initial = json!({"id":id,"type":"reasoning","summary":[]});
                } else if item["type"] == "function_call" {
                    initial["arguments"] = json!("")
                } else {
                    return Err(invalid());
                }
                emit(json!({"type":"response.output_item.added","output_index":i,"item":initial}))?;
                if message {
                    for (j, part) in item["content"]
                        .as_array()
                        .ok_or_else(invalid)?
                        .iter()
                        .enumerate()
                    {
                        let (name, key) = if part["type"] == "refusal" {
                            ("refusal", "refusal")
                        } else {
                            ("output_text", "text")
                        };
                        let mut initial = part.clone();
                        initial[key] = json!("");
                        let frame = |name: &str| json!({"type":name,"item_id":id,"output_index":i,"content_index":j});
                        let mut add = frame("response.content_part.added");
                        add["part"] = initial;
                        emit(add)?;
                        let mut delta = frame(&format!("response.{name}.delta"));
                        delta["delta"] = part[key].clone();
                        emit(delta)?;
                        let mut done = frame(&format!("response.{name}.done"));
                        done[key] = part[key].clone();
                        emit(done)?;
                        let mut end = frame("response.content_part.done");
                        end["part"] = part.clone();
                        emit(end)?;
                    }
                } else if item["type"] == "reasoning" {
                    for (j, part) in item["summary"].as_array().into_iter().flatten().enumerate() {
                        if part["type"] != "summary_text" || !part["text"].is_string() {
                            return Err(invalid());
                        }
                        emit(
                            json!({"type":"response.reasoning_summary_part.added","item_id":id,"output_index":i,"summary_index":j,"part":{"type":"summary_text","text":""}}),
                        )?;
                        emit(
                            json!({"type":"response.reasoning_summary_text.delta","item_id":id,"output_index":i,"summary_index":j,"delta":part["text"]}),
                        )?;
                        emit(
                            json!({"type":"response.reasoning_summary_text.done","item_id":id,"output_index":i,"summary_index":j,"text":part["text"]}),
                        )?;
                        emit(
                            json!({"type":"response.reasoning_summary_part.done","item_id":id,"output_index":i,"summary_index":j,"part":part}),
                        )?;
                    }
                } else {
                    emit(
                        json!({"type":"response.function_call_arguments.delta","item_id":id,"output_index":i,"delta":item["arguments"]}),
                    )?;
                    emit(
                        json!({"type":"response.function_call_arguments.done","item_id":id,"output_index":i,"arguments":item["arguments"]}),
                    )?;
                }
                emit(json!({"type":"response.output_item.done","output_index":i,"item":item}))?;
            }
            emit(
                json!({"type":if doc["status"]=="incomplete" {"response.incomplete"} else {"response.completed"},"response":doc}),
            )?;
        }
    }
    Ok(data)
}
