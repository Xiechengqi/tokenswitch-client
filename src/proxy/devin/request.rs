use std::collections::BTreeSet;

use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use serde_json::{json, Value};

use crate::domain::devin::{
    catalog::{DevinCatalog, DEFAULT_OUTPUT_LIMIT},
    wire,
};
use crate::state::PreparedDevinAccount;

use super::super::{
    reasoning_bridge,
    transforms::{self, ResponsesToolContext},
    ProxyError, ProxyRoute,
};
use super::random_id;

pub(in crate::proxy) struct PreparedRequest {
    pub wire: wire::ChatRequest,
    pub model: String,
    pub stream: bool,
    pub include_usage: bool,
    pub compact: bool,
    pub output_tools: OutputTools,
    pub tool_context: ResponsesToolContext,
    pub history: Vec<Value>,
}

#[derive(Clone)]
pub(in crate::proxy) struct OutputTools {
    pub names: BTreeSet<String>,
    pub required: bool,
    pub single_call: bool,
}

/// Cleans Claude Code system messages in `source` in place, then converts it.
pub(in crate::proxy) fn normalize(
    source: &mut Value,
    route: ProxyRoute,
) -> Result<Value, ProxyError> {
    if !source.is_object() {
        return Err(ProxyError::bad_request(
            "Devin request must be a JSON object",
        ));
    }
    let mut result = match route {
        ProxyRoute::ClaudeMessages => {
            super::instructions::sanitize_claude_system_messages(source);
            transforms::anthropic_to_openai_responses_with_instructions(source)
        }
        ProxyRoute::CodexChatCompletions => transforms::openai_chat_to_responses(source),
        ProxyRoute::CodexResponses | ProxyRoute::CodexResponsesCompact => {
            let mut body = source.clone();
            omit_optional_cached_web_search(&mut body);
            Ok(body)
        }
        _ => return Err(ProxyError::bad_request("unsupported Devin route")),
    }
    .map_err(|error| ProxyError::bad_request(error.to_string()))?;
    if result
        .get("tools")
        .is_some_and(|tools| !tools.is_null() && !tools.is_array())
    {
        return Err(ProxyError::bad_request("Devin tools must be an array"));
    }
    for field in [
        "reasoning_effort",
        "temperature",
        "top_p",
        "max_output_tokens",
    ] {
        if result.get(field).is_none() {
            if let Some(value) = source.get(field) {
                result[field] = value.clone();
            }
        }
    }
    if route == ProxyRoute::ClaudeMessages {
        let effort = source
            .pointer("/output_config/effort")
            .or_else(|| source.get("output_effort"));
        if let Some(effort) = effort {
            result["reasoning_effort"] = effort.clone();
        }
    }
    Ok(result)
}

fn omit_optional_cached_web_search(body: &mut Value) {
    if !body
        .get("tool_choice")
        .is_none_or(|choice| choice == "auto")
    {
        return;
    }
    let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) else {
        return;
    };
    // Codex fallback metadata advertises the default cached search alongside its client tools.
    let default_cached_search = |tool: &Value| {
        tool.as_object().is_some_and(|fields| fields.len() == 2)
            && tool["type"] == "web_search"
            && tool["external_web_access"] == false
    };
    if tools.iter().any(|tool| !default_cached_search(tool)) {
        tools.retain(|tool| !default_cached_search(tool));
    }
}

pub(in crate::proxy) fn prepare(
    mut input: Value,
    source: &Value,
    route: ProxyRoute,
    account: &PreparedDevinAccount,
    requested_model: &str,
    scope: &str,
    start_session_turn: impl FnOnce() -> (uuid::Uuid, u32),
) -> Result<PreparedRequest, ProxyError> {
    let stream = source["stream"].as_bool().unwrap_or(false);
    let compact = route == ProxyRoute::CodexResponsesCompact
        || super::super::codex_compaction::body_has_compaction_trigger(&input);
    let include_usage = source
        .pointer("/stream_options/include_usage")
        .and_then(Value::as_bool)
        == Some(true);
    let (model, uid, images, max_tokens) =
        model_for_request(&account.catalog, &input, requested_model)?;
    let history = input_items(input["input"].take())?;
    let hosted_tool_search = history.iter().any(|item| {
        matches!(
            item["type"].as_str(),
            Some("tool_search_call" | "tool_search_output")
        ) && item
            .get("execution")
            .is_some_and(|execution| execution != "client")
    });
    input["input"] = json!(history);
    if hosted_tool_search
        || transforms::response_tools_from_request(&input)
            .into_iter()
            .any(|tool| match tool["type"].as_str() {
                Some("tool_search") => tool["execution"] != "client",
                None
                | Some("function" | "custom" | "namespace" | "apply_patch" | "local_shell") => {
                    false
                }
                _ => true,
            })
    {
        return Err(ProxyError::bad_request(
            "Devin supports tools executed by the client",
        ));
    }
    let output_tool_context = transforms::responses_tool_context(&input);
    // Grok's tool-search lowering sets its own parallel policy. Devin follows the caller's.
    let single_call = input["parallel_tool_calls"] == false;
    // Reuse the existing Responses conversion for namespace, custom and built-in client tools.
    let mut lowered = input;
    transforms::normalize_grok_responses_tool_compatibility(&mut lowered)
        .map_err(|error| ProxyError::bad_request(error.to_string()))?;
    if let Some(object) = lowered.as_object_mut() {
        // Normalization already applied explicit resets. An empty list produced by
        // dropping deferred tools must not hide declarations that are already available.
        if object
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        {
            object.remove("tools");
        }
    }
    let wire_tools = transforms::responses_tool_context(&lowered);
    // Responses Lite declarations are part of the input that is split out for replay.
    let declarations: Vec<_> = transforms::response_tools_from_request(&lowered)
        .into_iter()
        .cloned()
        .collect();
    let lowered_history = input_items(lowered["input"].take())?;
    lowered["input"] = json!([]);
    if !declarations.is_empty() {
        lowered["tools"] = Value::Array(declarations);
    }
    let base_chat = transforms::openai_responses_to_chat_with_context(
        &lowered,
        transforms::ReasoningEffortMode::Passthrough,
        &wire_tools,
    )
    .map_err(|error| ProxyError::bad_request(error.to_string()))?;
    let mut messages = base_chat["messages"]
        .as_array()
        .cloned()
        .unwrap_or_default();

    let mut batch = Vec::new();
    for item in lowered_history {
        let ty = item["type"].as_str();
        match ty {
            Some("compaction_trigger") if compact => {}
            Some("compaction") => {
                append_segment(&mut messages, &mut batch, &wire_tools)?;
                let plain = open_payload(&item, scope, "compaction")?;
                let summary = plain
                    .as_str()
                    .ok_or_else(|| ProxyError::bad_request("invalid Devin compaction summary"))?;
                messages.push(json!({"role":"user","content":format!("Summary of earlier conversation:\n{summary}")}));
            }
            Some("reasoning")
                if item["encrypted_content"]
                    .as_str()
                    .is_some_and(|value| value.starts_with("devin:")) =>
            {
                append_segment(&mut messages, &mut batch, &wire_tools)?;
                let plain = open_payload(&item, scope, "thinking")?;
                let text = plain["text"]
                    .as_str()
                    .ok_or_else(|| ProxyError::bad_request("invalid Devin reasoning replay"))?;
                messages.push(json!({"role":"assistant","content":null,
                    "reasoning_content":text,"devin_reasoning":plain}));
            }
            _ => batch.push(item),
        }
    }
    append_segment(&mut messages, &mut batch, &wire_tools)?;
    if compact {
        messages.push(json!({
            "role":"user",
            "content":"Summarize the conversation for the assistant that will continue it. Preserve user goals, constraints, decisions, files, code identifiers, tool results, and unresolved work. Output only the summary."
        }));
    }
    let (mut system, prompts) = prompts(messages, images)?;
    let (definitions, output_tools) =
        tool_definitions(&base_chat, &output_tool_context, compact, single_call)?;
    if single_call && !definitions.is_empty() {
        if !system.is_empty() {
            system.push_str("\n\n");
        }
        system.push_str("Make at most one tool call per turn. Wait for its result before choosing another tool call.");
    }
    let temperature = number_control(&base_chat, "temperature", 2.0)?.unwrap_or(1.0);
    let top_p = number_control(&base_chat, "top_p", 1.0)?.unwrap_or(f64::from(0.95_f32));
    let (session_id, turn) = start_session_turn();
    let mut tail = prompts.iter().rev();
    let boundary = if tail.next().is_some_and(|prompt| prompt.source == 1)
        && (turn == 0 || tail.next().is_none_or(|prompt| prompt.source != 1))
    {
        14
    } else {
        0
    };
    let session_id = session_id.to_string();
    Ok(PreparedRequest {
        model,
        stream,
        include_usage,
        compact,
        output_tools,
        tool_context: output_tool_context,
        history,
        wire: wire::ChatRequest {
            metadata: wire::ClientMetadata::new(&account.session, &account.fingerprint),
            system,
            prompts,
            mode: 5,
            completion: wire::CompletionConfig {
                stream: 1,
                max_tokens,
                fixed_limit: 400,
                temperature: Some(temperature),
                top_k: 40,
                top_p,
            },
            tools: definitions,
            session: wire::Session {
                id: session_id.clone(),
                turn,
                mode: 4,
                boundary,
            },
            cascade_id: session_id,
            chat_type: 1,
            model_uid: uid,
        },
    })
}

pub(in crate::proxy) fn input_items(input: Value) -> Result<Vec<Value>, ProxyError> {
    match input {
        Value::Array(items) if items.len() <= 4096 => Ok(items),
        Value::Array(_) => Err(ProxyError::bad_request("too many Devin history items")),
        Value::String(text) => Ok(vec![json!({
            "type":"message","role":"user","content":[{"type":"input_text","text":text}]
        })]),
        Value::Object(_) => Ok(vec![input]),
        Value::Null => Ok(Vec::new()),
        _ => Err(ProxyError::bad_request("invalid Devin input")),
    }
}

fn model_for_request(
    catalog: &DevinCatalog,
    input: &Value,
    requested: &str,
) -> Result<(String, String, bool, u64), ProxyError> {
    let (model, explicit) = catalog
        .resolve(requested)
        .map_err(|error| ProxyError::bad_request(error.to_string()))?;
    let effort = input
        .pointer("/reasoning/effort")
        .or_else(|| input.get("reasoning_effort"))
        .or_else(|| input.pointer("/reasoning/budget_tokens"));
    let effort = match effort {
        Some(Value::String(value)) => Some(match value.as_str() {
            "off" | "disabled" => "none",
            other => other,
        }),
        Some(Value::Number(budget)) => Some(match budget.as_u64() {
            Some(0) => "none",
            Some(1..=4096) => "low",
            Some(4097..=16384) => "medium",
            Some(_) => "high",
            _ => return Err(ProxyError::bad_request("invalid Devin reasoning budget")),
        }),
        Some(Value::Null) | None => None,
        _ => return Err(ProxyError::bad_request("invalid Devin reasoning effort")),
    };
    let uid = model
        .uid(explicit.or(effort))
        .map_err(|error| ProxyError::bad_request(error.to_string()))?;
    let limit = DEFAULT_OUTPUT_LIMIT.min(model.context_window.unwrap_or(DEFAULT_OUTPUT_LIMIT));
    let max_tokens = match input
        .get("max_output_tokens")
        .filter(|value| !value.is_null())
    {
        Some(value) => value
            .as_u64()
            .filter(|count| *count > 0)
            .ok_or_else(|| {
                ProxyError::bad_request("Devin max_output_tokens must be a positive integer")
            })?
            .min(limit),
        None => limit,
    };
    Ok((model.id.clone(), uid.into(), model.images, max_tokens))
}

fn number_control(input: &Value, field: &str, max: f64) -> Result<Option<f64>, ProxyError> {
    input
        .get(field)
        .filter(|value| !value.is_null())
        .map(|value| {
            value
                .as_f64()
                .filter(|number| (0.0..=max).contains(number))
                .ok_or_else(|| ProxyError::bad_request(format!("invalid Devin {field}")))
        })
        .transpose()
}

fn append_segment(
    messages: &mut Vec<Value>,
    batch: &mut Vec<Value>,
    tools: &ResponsesToolContext,
) -> Result<(), ProxyError> {
    if batch.is_empty() {
        return Ok(());
    }
    let mut chat = transforms::openai_responses_to_chat_with_context(
        &json!({"input": std::mem::take(batch)}),
        transforms::ReasoningEffortMode::Passthrough,
        tools,
    )
    .map_err(|error| ProxyError::bad_request(error.to_string()))?;
    if let Some(Value::Array(next)) = chat.get_mut("messages") {
        messages.append(next);
    }
    Ok(())
}

fn prompts(
    messages: Vec<Value>,
    accepts_images: bool,
) -> Result<(String, Vec<wire::Prompt>), ProxyError> {
    let mut system = Vec::new();
    let mut prompts: Vec<wire::Prompt> = Vec::new();
    let mut seen_calls = BTreeSet::new();
    let mut resolved_calls = BTreeSet::new();
    for message in messages {
        let role = message["role"].as_str().unwrap_or("user");
        let (text, images) = content(&message["content"], accepts_images)?;
        let source = match role {
            "system" | "developer" => {
                if !images.is_empty() {
                    return Err(ProxyError::bad_request(
                        "Devin instructions must contain text",
                    ));
                }
                system.push(text);
                continue;
            }
            "user" => 1,
            "assistant" => 2,
            "tool" => 4,
            _ => return Err(ProxyError::bad_request("unsupported Devin message role")),
        };
        let mut prompt = wire::Prompt {
            id: random_id(),
            source,
            text: Some(text),
            images,
            ..Default::default()
        };
        if source == 4 {
            let id = message["tool_call_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| ProxyError::bad_request("Devin tool result requires a call ID"))?;
            let upstream_id = decode_tool_id(id);
            if !seen_calls.contains(&upstream_id) || !resolved_calls.insert(upstream_id.clone()) {
                return Err(ProxyError::bad_request(
                    "Devin tool result has no unresolved matching call",
                ));
            }
            prompt.result_id = upstream_id;
        }
        if source == 2 {
            prompt.thinking = message["reasoning_content"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            if let Some(signed) = message.get("devin_reasoning") {
                prompt.signature = STANDARD
                    .decode(signed["signature"].as_str().unwrap_or_default())
                    .map_err(|_| ProxyError::bad_request("invalid Devin reasoning signature"))?;
                prompt.signature_type = signed["type"].as_str().unwrap_or_default().into();
            }
            if let Some(calls) = message["tool_calls"].as_array() {
                for call in calls {
                    let id = call["id"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .ok_or_else(|| ProxyError::bad_request("Devin tool call requires an ID"))?;
                    let id = decode_tool_id(id);
                    if !seen_calls.insert(id.clone()) {
                        return Err(ProxyError::bad_request("duplicate Devin tool call ID"));
                    }
                    let name = call
                        .pointer("/function/name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                        .ok_or_else(|| {
                            ProxyError::bad_request("Devin tool call requires a name")
                        })?;
                    let arguments = call
                        .pointer("/function/arguments")
                        .and_then(Value::as_str)
                        .unwrap_or("{}");
                    prompt.calls.push(wire::ToolCall {
                        id,
                        name: name.into(),
                        arguments: arguments.into(),
                    });
                }
            }
            if let Some(previous) = prompts.last_mut().filter(|p| {
                p.source == 2
                    && p.text.as_deref() == Some("")
                    && p.calls.is_empty()
                    && p.images.is_empty()
            }) {
                if prompt.thinking.is_empty() && prompt.signature.is_empty() {
                    previous.text = prompt.text;
                    previous.images = prompt.images;
                    previous.calls = prompt.calls;
                    continue;
                }
            }
        }
        prompts.push(prompt);
    }
    if prompts.is_empty() {
        return Err(ProxyError::bad_request(
            "Devin requires a conversation input",
        ));
    }
    Ok((super::instructions::join(system), prompts))
}

fn content(value: &Value, accepts_images: bool) -> Result<(String, Vec<wire::Image>), ProxyError> {
    match value {
        Value::String(text) => Ok((text.clone(), Vec::new())),
        Value::Null => Ok((String::new(), Vec::new())),
        Value::Array(parts) => {
            let mut text = String::new();
            let mut images = Vec::new();
            for part in parts {
                match part["type"].as_str() {
                    Some("text" | "input_text" | "output_text") => {
                        text.push_str(part["text"].as_str().unwrap_or_default())
                    }
                    Some("image_url" | "input_image") => {
                        if !accepts_images {
                            return Err(ProxyError::bad_request(
                                "selected Devin model does not advertise image input",
                            ));
                        }
                        let url = part
                            .pointer("/image_url/url")
                            .or_else(|| part.get("image_url"))
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let (mime, data) = url
                            .strip_prefix("data:")
                            .and_then(|url| url.split_once(";base64,"))
                            .ok_or_else(|| {
                                ProxyError::bad_request("Devin image input requires base64 data")
                            })?;
                        if !matches!(
                            mime,
                            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                        ) || data.is_empty()
                            || STANDARD.decode(data).is_err()
                        {
                            return Err(ProxyError::bad_request("invalid Devin image input"));
                        }
                        images.push(wire::Image {
                            base64_data: data.into(),
                            mime_type: mime.into(),
                        });
                    }
                    _ => return Err(ProxyError::bad_request("unsupported Devin content part")),
                }
            }
            Ok((text, images))
        }
        object @ Value::Object(_) => Ok((object.to_string(), Vec::new())),
        _ => Err(ProxyError::bad_request("unsupported Devin message content")),
    }
}

fn tool_definitions(
    chat: &Value,
    context: &ResponsesToolContext,
    compact: bool,
    single_call: bool,
) -> Result<(Vec<wire::Tool>, OutputTools), ProxyError> {
    let choice = &chat["tool_choice"];
    let selected = choice.pointer("/function/name").and_then(Value::as_str);
    let required = !compact && (selected.is_some() || choice == "required");
    let mut names = BTreeSet::new();
    let mut definitions = Vec::new();
    if !compact && choice != "none" {
        for tool in chat["tools"].as_array().into_iter().flatten() {
            let function = &tool["function"];
            let name = function["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .ok_or_else(|| ProxyError::bad_request("invalid Devin tool definition"))?;
            if selected.is_some_and(|selected| selected != name) {
                continue;
            }
            if !names.insert(name.to_owned()) || names.len() > 128 {
                return Err(ProxyError::bad_request(
                    "duplicate or excessive Devin tool definitions",
                ));
            }
            let description = function["description"].as_str().unwrap_or_default();
            let description = if context.matches_namespaced_custom_tool(name, "functions", "exec") {
                // Describe the client runtime without its embedded tool reference, which
                // Devin rejects as an MCP configuration error.
                "Provide JavaScript source in the input string. Code runs in Codex's tool runtime. \
                 For example, const result = await tools.exec_command({cmd: \"pwd\"}); \
                 text(result.output); \
                 Continue an existing command with tools.write_stdin({session_id, chars: \"\"}). \
                 All calls use the active Codex sandbox and approval settings."
                    .into()
            } else {
                match (name, description) {
                    (
                        "exec_command",
                        "Runs a command in a PTY, returning output or a session ID for ongoing interaction."
                        | "Runs a command in a bash shell, returning output or a session ID for ongoing interaction.",
                    ) => "Run a command in the local Codex shell. Returns its output or a session ID for further interaction.".into(),
                    (
                        "write_stdin",
                        "Writes characters to an existing unified exec session and returns recent output.",
                    ) => "Send input to an active Codex shell session. Use an empty string to poll for output.".into(),
                    ("TaskOutput", _) => description.replace(
                        "Takes a task_id parameter identifying the task",
                        "Takes a taskId parameter identifying the task",
                    ),
                    _ => description.to_owned(),
                }
            };
            definitions.push(wire::Tool {
                name: name.into(),
                description: super::tools::sanitize_description(description),
                parameters: function
                    .get("parameters")
                    .filter(|value| value.is_object())
                    .map(|value| value.to_string().into_bytes())
                    .unwrap_or_else(|| br#"{"type":"object","properties":{}}"#.to_vec()),
            });
        }
    }
    if required && names.is_empty() {
        return Err(ProxyError::bad_request("required Devin tool is undeclared"));
    }
    Ok((
        definitions,
        OutputTools {
            names,
            required,
            single_call,
        },
    ))
}

const TOOL_ID_PREFIX: &str = "tsdevin_";

pub(super) fn encode_tool_id(id: &str) -> String {
    if !id.starts_with(TOOL_ID_PREFIX)
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return id.into();
    }
    format!("{TOOL_ID_PREFIX}{}", URL_SAFE_NO_PAD.encode(id))
}

fn decode_tool_id(id: &str) -> String {
    id.strip_prefix(TOOL_ID_PREFIX)
        .and_then(|value| URL_SAFE_NO_PAD.decode(value).ok())
        .and_then(|value| String::from_utf8(value).ok())
        .filter(|value| !value.is_empty() && encode_tool_id(value) == id)
        .unwrap_or_else(|| id.into())
}

fn open_payload(item: &Value, scope: &str, kind: &str) -> Result<Value, ProxyError> {
    item["encrypted_content"]
        .as_str()
        .and_then(|value| reasoning_bridge::open_devin_payload(value, scope, kind))
        .ok_or_else(|| {
            ProxyError::bad_request("Devin continuation payload does not match this binding")
        })
}
