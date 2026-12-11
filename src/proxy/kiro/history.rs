use super::*;

pub(super) fn prepare_messages(body: &mut Value, kiro: bool) -> Result<(), ProxyError> {
    let messages = body
        .get_mut("messages")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| ProxyError::bad_request("missing messages"))?;
    if messages.is_empty() {
        return Err(ProxyError::bad_request("messages is empty"));
    }
    let mut normalized: Vec<Value> = Vec::new();
    for mut message in messages.drain(..) {
        if let Some(blocks) = message.get_mut("content").and_then(Value::as_array_mut) {
            for block in blocks {
                match block.get("type").and_then(Value::as_str) {
                    Some("server_tool_use") if block["name"] == "web_search" => {
                        *block = json!({"type":"text","text":format!("Previous web search query\n{}", block["input"])});
                    }
                    Some("web_search_tool_result") => {
                        *block = json!({"type":"text","text":format!("Previous web search results\n{}", block["content"])});
                    }
                    _ => {}
                }
            }
        }
        if message.get("role").and_then(Value::as_str) == Some("system") {
            let text = flatten_content_to_text(message.get("content"));
            if text.trim().is_empty() {
                continue;
            }
            message = json!({"role":"user","content":[{
                "type":"text","text":format!("<system-reminder>\n{text}\n</system-reminder>")
            }]});
        }
        if !matches!(
            message.get("role").and_then(Value::as_str),
            Some("user" | "assistant")
        ) {
            continue;
        }
        if let Some(last) = normalized
            .last_mut()
            .filter(|last| message["role"] == "user" && last["role"] == "user")
        {
            let content = &mut last["content"];
            if !content.is_array() {
                *content = Value::Array(content_blocks(content.take()));
            }
            content
                .as_array_mut()
                .expect("user content array")
                .extend(content_blocks(message["content"].take()));
        } else {
            normalized.push(message);
        }
    }
    let last_user = normalized
        .iter()
        .rposition(|m| m["role"] == "user")
        .ok_or_else(|| ProxyError::bad_request("missing user message"))?;
    normalized.truncate(last_user + 1);
    if kiro {
        normalize_tool_call_ids(&mut normalized)?;
        pair_kiro_turns(&mut normalized)?;
    }
    *messages = normalized;
    Ok(())
}

/// Only rewrite ID fields on the outgoing copy of Kiro conversation history.
pub(super) fn normalize_tool_call_ids(messages: &mut [Value]) -> Result<(), ProxyError> {
    // A valid client ID may be identical to the encoding of another ID in this
    // request. Reserve that namespace in either encounter order.
    let mut owners = HashMap::<String, Option<[u8; 32]>>::new();
    let mut pending = HashSet::<String>::new();
    let mut previous_assistant = false;
    for message in messages {
        let assistant = message["role"] == "assistant";
        if assistant && !previous_assistant {
            pending.clear();
        }
        previous_assistant = assistant;
        let Some(blocks) = message.get_mut("content").and_then(Value::as_array_mut) else {
            continue;
        };
        for block in blocks {
            let field = match (assistant, block["type"].as_str()) {
                (true, Some("tool_use")) => "id",
                (false, Some("tool_result")) => "tool_use_id",
                _ => continue,
            };
            let raw = block[field]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    ProxyError::bad_request(
                        "Kiro historical tool call ID must be a nonempty string",
                    )
                })?;
            if raw.len() <= 64
                && raw
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                if raw.len() == 64
                    && raw.starts_with("toolu_")
                    && owners.entry(raw.to_owned()).or_insert(None).is_some()
                {
                    return Err(ProxyError::bad_request(
                        "Kiro historical tool call ID collides with a mapped ID",
                    ));
                }
                continue;
            }
            let digest: [u8; 32] = Sha256::digest(raw.as_bytes()).into();
            let mapped = format!("toolu_{}", hex::encode(&digest[..29]));
            if assistant {
                if owners.insert(mapped.clone(), Some(digest)).is_some() {
                    return Err(ProxyError::bad_request(
                        "Kiro historical tool call has a duplicate or colliding mapped ID",
                    ));
                }
                pending.insert(mapped.clone());
            } else if owners.get(&mapped) != Some(&Some(digest)) || !pending.remove(&mapped) {
                return Err(ProxyError::bad_request(
                    "Kiro historical tool result has no unique adjacent call for its mapped ID",
                ));
            }
            block[field] = Value::String(mapped);
        }
    }
    Ok(())
}

/// Pair results before lifting tool images onto the user message. An old or
/// duplicate result must not attach its screenshots to an unrelated turn.
fn pair_kiro_turns(messages: &mut [Value]) -> Result<(), ProxyError> {
    // Keep fingerprints instead of copies of historical screenshots or tool output.
    fn fingerprint(value: &Value) -> [u8; 32] {
        let mut hash = Sha256::new();
        serde_json::to_writer(&mut hash, value).expect("hash writer is infallible");
        hash.finalize().into()
    }
    let mut pending = Vec::new();
    let mut eligible = HashSet::new();
    let mut previous = HashMap::new();
    let count = messages.len();
    for (index, message) in messages.iter_mut().enumerate() {
        if message["role"] == "assistant" {
            for block in message["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["type"] == "tool_use")
            {
                let id = block["id"].as_str().expect("validated tool call ID");
                if !eligible.insert(id.to_owned()) {
                    return Err(ProxyError::bad_request(
                        "Kiro assistant has duplicate tool call IDs",
                    ));
                }
                pending.push(id.to_owned());
            }
            continue;
        }
        if pending.is_empty()
            && !message["content"]
                .as_array()
                .is_some_and(|items| items.iter().any(|b| b["type"] == "tool_result"))
        {
            continue;
        }
        let items = match message.get_mut("content").map(Value::take) {
            Some(Value::Array(items)) => items,
            Some(Value::String(text)) => vec![json!({"type":"text","text":text})],
            _ => Vec::new(),
        };
        let mut seen = HashSet::new();
        let mut kept = Vec::with_capacity(items.len());
        for mut block in items {
            if block["type"] != "tool_result" {
                kept.push(block);
                continue;
            }
            let id = block["tool_use_id"]
                .as_str()
                .expect("validated tool result ID");
            if !seen.insert(id.to_owned()) {
                continue;
            }
            if eligible.remove(id) {
                previous.insert(id.to_owned(), fingerprint(&block));
                kept.push(block);
            } else if let Some(old) = previous.get_mut(id) {
                let current = fingerprint(&block);
                if *old != current {
                    *old = current;
                    kept.push(json!({"type":"text","text":format!("Updated result for tool call {id}\n{}", flatten_content_to_text(block.get("content")))}));
                    if let Some(Value::Array(parts)) = block.get_mut("content").map(Value::take) {
                        kept.extend(parts.into_iter().filter(|b| b["type"] == "image"));
                    }
                }
            } else if index + 1 == count
                && block["content"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item["type"] == "tool_reference"))
            {
                return Err(ProxyError::bad_request(
                    "tool_reference result must match its tool use",
                ));
            }
        }
        for id in pending.drain(..).filter(|id| eligible.remove(id)) {
            let interrupted = json!({"type":"tool_result","tool_use_id":id,"is_error":true,
                "content":"The tool call was interrupted before a result was available."});
            previous.insert(id, fingerprint(&interrupted));
            kept.push(interrupted);
        }
        message["content"] = Value::Array(kept);
    }
    Ok(())
}

fn content_blocks(content: Value) -> Vec<Value> {
    match content {
        Value::String(text) => vec![json!({"type":"text","text":text})],
        Value::Array(blocks) => blocks,
        _ => Vec::new(),
    }
}

pub(super) fn history_reasoning_content(messages: &[&Value]) -> Option<Value> {
    let mut blocks = messages
        .iter()
        .filter_map(|message| message.get("content")?.as_array())
        .flatten()
        .filter(|block| {
            matches!(
                block.get("type").and_then(Value::as_str),
                Some("thinking" | "redacted_thinking")
            )
        });
    let block = blocks.next()?;
    if blocks.next().is_some() {
        return None;
    }
    if block["type"] == "redacted_thinking" {
        let data = block.get("data")?.as_str()?;
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(data)
            .ok()?;
        return (!decoded.is_empty()).then(|| json!({"redactedContent":data}));
    }
    let text = block.get("thinking")?.as_str()?;
    let signature = block.get("signature")?.as_str()?;
    if text.is_empty()
        || signature.trim().is_empty()
        || matches!(
            signature,
            THINKING_SIGNATURE_FALLBACK | "kiro-rs-thinking-signature"
        )
    {
        return None;
    }
    Some(json!({"reasoningText":{"text":text,"signature":signature}}))
}

pub(super) fn pair_orphaned_tool_uses(
    history: &mut [Value],
    orphaned: &HashSet<String>,
) -> Vec<Value> {
    let mut pending = Vec::new();
    for message in history {
        if let Some(results) = message
            .pointer_mut("/userInputMessage/userInputMessageContext/toolResults")
            .and_then(Value::as_array_mut)
        {
            results.append(&mut pending);
        }
        if let Some(tools) = message
            .pointer("/assistantResponseMessage/toolUses")
            .and_then(Value::as_array)
        {
            for tool in tools {
                if let Some(id) = tool
                    .get("toolUseId")
                    .and_then(Value::as_str)
                    .filter(|id| orphaned.contains(*id))
                {
                    pending.push(json!({"toolUseId":id,"status":"error","isError":true,
                        "content":[{"text":"The tool call was interrupted before a result was available."}]}));
                }
            }
        }
    }
    pending
}

pub(super) fn preserve_resent_tool_results(
    history: &[Value],
    results: &[Value],
    text: &mut String,
) {
    let prior: HashMap<&str, &Value> = history
        .iter()
        .filter_map(|message| {
            message
                .pointer("/userInputMessage/userInputMessageContext/toolResults")?
                .as_array()
        })
        .flatten()
        .filter_map(|result| Some((result.get("toolUseId")?.as_str()?, result)))
        .collect();
    for result in results {
        let Some(id) = result.get("toolUseId").and_then(Value::as_str) else {
            continue;
        };
        if prior.get(id).is_some_and(|old| **old != *result) {
            let updated = flatten_content_to_text(result.get("content"));
            text.push_str(&format!("\nUpdated result for tool call {id}\n{updated}"));
        }
    }
}

pub(super) fn retain_model_reasoning(history: &mut [Value], messages: &[Value], model: &str) {
    let normalized = model.to_ascii_lowercase();
    let keep_prior = normalized.strip_prefix("claude-").is_some_and(|name| {
        let (family, version) = name.split_once('-').unwrap_or((name, ""));
        let mut version = version
            .split('.')
            .filter_map(|part| part.parse::<u32>().ok());
        let version = (version.next().unwrap_or(0), version.next().unwrap_or(0));
        match family {
            "opus" => version >= (4, 5),
            "sonnet" => version >= (4, 6),
            "haiku" => version >= (5, 0),
            "fable" | "mythos" => true,
            _ => family
                .parse::<u32>()
                .is_ok_and(|generation| generation >= 5),
        }
    });
    if keep_prior {
        return;
    }
    let tool_continuation = messages
        .last()
        .and_then(|message| message.get("content"))
        .and_then(Value::as_array)
        .is_some_and(|blocks| {
            !blocks.is_empty() && blocks.iter().all(|block| block["type"] == "tool_result")
        });
    let last_assistant = history
        .iter()
        .rposition(|message| message.get("assistantResponseMessage").is_some());
    for (index, message) in history.iter_mut().enumerate() {
        if !tool_continuation || Some(index) != last_assistant {
            if let Some(assistant) = message
                .get_mut("assistantResponseMessage")
                .and_then(Value::as_object_mut)
            {
                assistant.remove("reasoningContent");
            }
        }
    }
}

pub(crate) fn has_reasoning_signature(body: &Value) -> bool {
    body.pointer("/conversationState/history")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|turn| {
            turn.pointer("/assistantResponseMessage/reasoningContent")
                .is_some()
        })
}

pub(crate) fn strip_reasoning_signatures(body: &mut Value) {
    for turn in body
        .pointer_mut("/conversationState/history")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(assistant) = turn
            .get_mut("assistantResponseMessage")
            .and_then(Value::as_object_mut)
        {
            assistant.remove("reasoningContent");
        }
    }
}
