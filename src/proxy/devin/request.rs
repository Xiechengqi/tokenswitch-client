use std::collections::{BTreeMap, BTreeSet};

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

impl PreparedRequest {
    pub(in crate::proxy) fn guide_codebuddy(&mut self, source: &Value) -> bool {
        if self.compact
            || self.wire.tools.is_empty()
            || self.output_tools.required
            || !(source["tool_choice"].is_null() || source["tool_choice"] == "auto")
            || !(source["response_format"].is_null() || source["response_format"]["type"] == "text")
        {
            return false;
        }
        super::instructions::guide_codebuddy(
            &mut self.wire.system,
            !self.output_tools.single_call && self.wire.tools.len() > 1,
        )
    }
}

#[derive(Clone)]
pub(in crate::proxy) struct OutputTools {
    pub names: BTreeSet<String>,
    pub required: bool,
    pub single_call: bool,
}

pub(in crate::proxy) struct Normalized {
    pub input: Value,
    images: BTreeMap<String, Vec<Value>>,
}

impl Normalized {
    pub fn retained_bytes(&self) -> usize {
        std::iter::once(&self.input)
            .chain(self.images.values().flatten())
            .map(super::super::request_memory::retained_json_bytes)
            .sum()
    }
}

/// Keep media tied to the call ID before shared bridges split it into a
/// separate user message. Never infer a tool association from user text.
fn take_tool_images(
    images: &mut BTreeMap<String, Vec<Value>>,
    item: &mut Value,
    id_field: &str,
    payload: &str,
) -> Result<(), ProxyError> {
    use super::super::tool_media::{extract_tool_media, ToolMediaScope};
    let Some(value) = item.get(payload) else {
        item[payload] = Value::String("{}".into());
        return Ok(());
    };
    if value.is_null() || value.as_str().is_some_and(|text| text.trim().is_empty()) {
        item[payload] = Value::String("{}".into());
        return Ok(());
    }
    let extracted = extract_tool_media(value, ToolMediaScope::AllSupported);
    let value = if let Some(extracted) = extracted {
        let id = item[id_field]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| ProxyError::bad_request("Devin tool image requires a call ID"))?;
        let parts = extracted
            .media
            .iter()
            .map(|part| {
                part.to_chat_part()
                    .filter(|part| part["type"] == "image_url")
                    .ok_or_else(|| ProxyError::bad_request("unsupported Devin tool result media"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if parts.len() > 32 || images.insert(decode_tool_id(id), parts).is_some() {
            return Err(ProxyError::bad_request(
                "duplicate or excessive Devin tool images",
            ));
        }
        extracted.sanitized
    } else if value.is_array() || value.is_object() {
        value.clone()
    } else {
        return Ok(());
    };
    // Preserve business JSON even when the bridge expects only text parts.
    let text = match value.as_array() {
        Some(parts)
            if !parts.is_empty()
                && parts.iter().all(|v| {
                    matches!(
                        v["type"].as_str(),
                        Some("text" | "input_text" | "output_text")
                    ) && v["text"].is_string()
                }) =>
        {
            parts
                .iter()
                .filter_map(|v| v["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        }
        _ => super::super::tool_media::sanitized_tool_text(&value),
    };
    item[payload] = Value::String(if text.trim().is_empty() {
        "{}".into()
    } else {
        text
    });
    Ok(())
}

fn image_payload(part: &Value) -> Option<(String, String)> {
    if let Some(data) = part
        .get("data")
        .and_then(Value::as_str)
        .filter(|data| !data.is_empty())
    {
        return Some((
            part.get("mime_type")
                .and_then(Value::as_str)
                .unwrap_or("image/png")
                .to_string(),
            data.to_string(),
        ));
    }
    for (container, data_key, mime_key) in [
        ("source", "data", "media_type"),
        ("inline_data", "data", "mime_type"),
    ] {
        if let Some(data) = part
            .get(container)
            .and_then(|value| value.get(data_key))
            .and_then(Value::as_str)
            .filter(|data| !data.is_empty())
        {
            return Some((
                part.get(container)
                    .and_then(|value| value.get(mime_key))
                    .and_then(Value::as_str)
                    .unwrap_or("image/png")
                    .to_string(),
                data.to_string(),
            ));
        }
    }
    let url = part
        .pointer("/image_url/url")
        .or_else(|| part.get("image_url"))
        .or_else(|| part.get("url"))
        .or_else(|| part.get("uri"))
        .or_else(|| part.get("file_uri"))
        .or_else(|| part.get("fileUri"))
        .and_then(Value::as_str)?;
    let (mime, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
    if data.is_empty() {
        return None;
    }
    Some((mime.to_string(), data.to_string()))
}

fn unsendable_user_part(part: &Value) -> bool {
    match part["type"].as_str() {
        Some(
            "document" | "input_file" | "file" | "input_audio" | "audio" | "video" | "input_video",
        ) => true,
        Some("image" | "image_url" | "input_image") => image_payload(part).is_none(),
        _ => false,
    }
}

fn validate_user_content(item: &mut Value) -> Result<(), ProxyError> {
    if item["role"] != "user" {
        return Ok(());
    }
    let Some(parts) = item.get_mut("content").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    if !parts.iter().any(unsendable_user_part) {
        return Ok(());
    }
    let sendable = parts.iter().any(|p| match p["type"].as_str() {
        Some("text" | "input_text" | "output_text") => p["text"]
            .as_str()
            .is_some_and(|text| !text.trim().is_empty()),
        Some("image" | "image_url" | "input_image") => image_payload(p).is_some(),
        _ => false,
    });
    if !sendable {
        return Err(ProxyError::bad_request(
            "Devin user turn contains only unsupported media",
        ));
    }
    parts.retain(|p| !unsendable_user_part(p));
    Ok(())
}

pub(in crate::proxy) fn normalize(
    source: &mut Value,
    route: ProxyRoute,
) -> Result<Normalized, ProxyError> {
    if !source.is_object() {
        return Err(ProxyError::bad_request(
            "Devin request must be a JSON object",
        ));
    }
    let claude_effort = (route == ProxyRoute::ClaudeMessages).then(|| claude_effort(source));
    let mut images = BTreeMap::new();
    if matches!(
        route,
        ProxyRoute::ClaudeMessages | ProxyRoute::CodexChatCompletions
    ) {
        let mut leading = true;
        for message in source
            .get_mut("messages")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            validate_user_content(message)?;
            if route == ProxyRoute::ClaudeMessages {
                if message["role"] == "user" {
                    for block in message
                        .get_mut("content")
                        .and_then(Value::as_array_mut)
                        .into_iter()
                        .flatten()
                    {
                        if block["type"] == "tool_result" {
                            take_tool_images(&mut images, block, "tool_use_id", "content")?;
                        }
                    }
                }
            } else {
                match message["role"].as_str() {
                    Some("system" | "developer") => {
                        if !leading {
                            message["role"] = json!("user");
                        }
                    }
                    Some("tool") => {
                        leading = false;
                        take_tool_images(&mut images, message, "tool_call_id", "content")?;
                    }
                    _ => leading = false,
                }
            }
        }
    }
    let mut result = match route {
        ProxyRoute::ClaudeMessages => {
            super::instructions::sanitize_claude_system_messages(source);
            super::super::server_tools::rewrite_request(source);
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
    if matches!(
        route,
        ProxyRoute::CodexResponses | ProxyRoute::CodexResponsesCompact
    ) {
        transforms::fold_configuration_updates(&mut result)
            .map_err(|error| ProxyError::bad_request(error.to_string()))?;
    }
    if let Some(effort) = claude_effort {
        // The generic bridge supplies a synthetic default and discards per-turn
        // directives. Devin must use the actual control, or the catalog default.
        if let Some(reasoning) = result.get_mut("reasoning").and_then(Value::as_object_mut) {
            reasoning.remove("effort");
        }
        result["reasoning_effort"] = effort;
    }
    Ok(Normalized {
        input: result,
        images,
    })
}

fn claude_effort(body: &Value) -> Value {
    let thinking = body.pointer("/thinking/type").and_then(Value::as_str);
    if thinking == Some("disabled") {
        return json!("none");
    }
    if thinking != Some("between_tools") {
        if let Some(control) = body["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .filter(|m| m["role"] == "system")
            .filter_map(|m| m.pointer("/output_config/effort")?.as_str())
            .find_map(crate::domain::devin::catalog::canonical_effort)
        {
            return json!(control);
        }
    }
    [
        "/output_config/effort",
        "/output_effort",
        "/reasoning_effort",
        "/thinking/budget_tokens",
    ]
    .into_iter()
    .find_map(|path| body.pointer(path).filter(|v| !v.is_null()))
    .cloned()
    .unwrap_or(Value::Null)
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

fn is_codex_app_automation(namespace: Option<&str>, name: &str) -> bool {
    (namespace.is_some_and(|namespace| namespace.eq_ignore_ascii_case("mcp__codex_app"))
        && name.eq_ignore_ascii_case("automation_update"))
        || name.eq_ignore_ascii_case("mcp__codex_app__automation_update")
}

fn filter_tool_array(tools: &mut Vec<Value>) {
    for tool in tools.iter_mut() {
        let namespace = tool.get("name").and_then(Value::as_str);
        if tool.get("type").and_then(Value::as_str) == Some("namespace")
            && namespace.is_some_and(|name| name.eq_ignore_ascii_case("mcp__codex_app"))
        {
            for key in ["tools", "children"] {
                if let Some(children) = tool.get_mut(key).and_then(Value::as_array_mut) {
                    children.retain(|child| {
                        child
                            .get("name")
                            .and_then(Value::as_str)
                            .is_none_or(|name| !name.eq_ignore_ascii_case("automation_update"))
                    });
                }
            }
        }
    }
    tools.retain(|tool| {
        if tool.get("type").and_then(Value::as_str) == Some("namespace")
            && tool
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| name.eq_ignore_ascii_case("mcp__codex_app"))
        {
            return ["tools", "children"].iter().any(|key| {
                tool.get(*key)
                    .and_then(Value::as_array)
                    .is_some_and(|children| !children.is_empty())
            });
        }
        let namespace = tool.get("namespace").and_then(Value::as_str);
        tool.get("name")
            .and_then(Value::as_str)
            .is_none_or(|name| !is_codex_app_automation(namespace, name))
    });
}

/// Drop the Codex App automation declaration before tool identity conversion.
/// Devin rejects that MCP automation surface; other tools in the namespace stay visible.
fn filter_codex_app_automation(input: &mut Value) {
    if let Some(tools) = input.get_mut("tools").and_then(Value::as_array_mut) {
        filter_tool_array(tools);
    }
    for item in input
        .get_mut("input")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if matches!(
            item.get("type").and_then(Value::as_str),
            Some("additional_tools" | "tool_search_output")
        ) {
            if let Some(tools) = item.get_mut("tools").and_then(Value::as_array_mut) {
                filter_tool_array(tools);
            }
        }
    }
    let filtered_choice = input
        .get("tool_choice")
        .and_then(Value::as_object)
        .is_some_and(|choice| {
            let namespace = choice
                .get("namespace")
                .or_else(|| {
                    choice
                        .get("function")
                        .and_then(|function| function.get("namespace"))
                })
                .and_then(Value::as_str);
            choice
                .get("name")
                .or_else(|| {
                    choice
                        .get("function")
                        .and_then(|function| function.get("name"))
                })
                .and_then(Value::as_str)
                .is_some_and(|name| is_codex_app_automation(namespace, name))
        });
    if filtered_choice {
        input.as_object_mut().unwrap().remove("tool_choice");
    }
}

pub(in crate::proxy) fn prepare(
    normalized: Normalized,
    source: &Value,
    route: ProxyRoute,
    account: &PreparedDevinAccount,
    requested_model: &str,
    scope: &str,
    start_session_turn: impl FnOnce(&str) -> Result<(uuid::Uuid, u32), ProxyError>,
) -> Result<PreparedRequest, ProxyError> {
    let Normalized {
        mut input,
        images: mut tool_images,
    } = normalized;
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
    filter_codex_app_automation(&mut input);
    let output_tool_context = transforms::responses_tool_context(&input);
    // Grok's tool-search lowering sets its own parallel policy. Devin follows the caller's.
    let single_call = input["parallel_tool_calls"] == false;
    // Reuse the existing Responses conversion for namespace, custom and built-in client tools.
    let mut lowered = input;
    // Keep original Responses input for previous_response_id replay.
    for item in lowered["input"].as_array_mut().into_iter().flatten() {
        validate_user_content(item)?;
        if matches!(
            item["type"].as_str(),
            Some(
                "function_call_output"
                    | "custom_tool_call_output"
                    | "apply_patch_call_output"
                    | "local_shell_call_output"
            )
        ) {
            take_tool_images(&mut tool_images, item, "call_id", "output")?;
            transforms::normalize_responses_tool_result_error(item);
        }
    }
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
    let (mut system, prompts) = prompts(messages, images, tool_images)?;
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
    let (session_id, turn) = start_session_turn(&uid)?;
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

pub(in crate::proxy) fn requested_effort(
    input: &Value,
) -> Result<Option<&'static str>, ProxyError> {
    let effort = input
        .pointer("/reasoning/effort")
        .filter(|v| !v.is_null())
        .or_else(|| input.get("reasoning_effort").filter(|v| !v.is_null()))
        .or_else(|| input.pointer("/reasoning/budget_tokens"));
    let effort = match effort {
        Some(Value::String(value)) => Some(
            crate::domain::devin::catalog::canonical_effort(value)
                .ok_or_else(|| ProxyError::bad_request("invalid Devin reasoning effort"))?,
        ),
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
    Ok(effort)
}

fn model_for_request(
    catalog: &DevinCatalog,
    input: &Value,
    requested: &str,
) -> Result<(String, String, bool, u64), ProxyError> {
    let (model, explicit) = catalog.resolve(requested).map_err(|error| {
        if catalog.stale() {
            ProxyError {
                status: http::StatusCode::SERVICE_UNAVAILABLE,
                message: "Devin model discovery is temporarily unavailable".into(),
            }
        } else {
            ProxyError::bad_request(error.to_string())
        }
    })?;
    let effort = requested_effort(input)?;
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
    mut tool_images: BTreeMap<String, Vec<Value>>,
) -> Result<(String, Vec<wire::Prompt>), ProxyError> {
    let mut system = Vec::new();
    let mut prompts: Vec<wire::Prompt> = Vec::new();
    let mut seen_calls = BTreeSet::new();
    let mut resolved_calls = BTreeSet::new();
    let mut image_count = 0usize;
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
                if prompts.is_empty() {
                    system.push(text);
                    continue;
                }
                // A later directive belongs at this point in the transcript.
                1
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
            if !seen_calls.contains(&upstream_id) {
                // Compacted or truncated client histories can carry a result whose
                // matching call is no longer present. Preserve it as explicit user
                // context instead of rejecting the whole continuation.
                prompt.source = 1;
                prompt.result_id = String::new();
                let original = prompt.text.take().unwrap_or_default();
                prompt.text = Some(format!(
                    "Tool result for unavailable call {upstream_id}:\n{original}"
                ));
                if let Some(parts) = tool_images.remove(&upstream_id) {
                    let (_, images) = content(&Value::Array(parts), accepts_images)?;
                    prompt.images.extend(images);
                }
                image_count += prompt.images.len();
                if image_count > 32 {
                    return Err(ProxyError::bad_request("too many Devin images"));
                }
                prompts.push(prompt);
                continue;
            }
            if !resolved_calls.insert(upstream_id.clone()) {
                return Err(ProxyError::bad_request(
                    "Devin tool result has no unresolved matching call",
                ));
            }
            if let Some(parts) = tool_images.remove(&upstream_id) {
                let (_, images) = content(&Value::Array(parts), accepts_images)?;
                prompt.images.extend(images);
            }
            prompt.result_id = upstream_id;
        }
        image_count += prompt.images.len();
        if image_count > 32 {
            return Err(ProxyError::bad_request("too many Devin images"));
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
    if !tool_images.is_empty() {
        return Err(ProxyError::bad_request("unmatched Devin tool result image"));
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
                    Some("image" | "image_url" | "input_image") => {
                        if !accepts_images {
                            return Err(ProxyError::bad_request(
                                "selected Devin model does not advertise image input",
                            ));
                        }
                        let (mime, data) = image_payload(part).ok_or_else(|| {
                            ProxyError::bad_request("Devin image input requires base64 data")
                        })?;
                        if !matches!(
                            mime.as_str(),
                            "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                        ) || data.len() > 16 * 1024 * 1024
                            || STANDARD.decode(&data).is_err()
                        {
                            return Err(ProxyError::bad_request("invalid Devin image input"));
                        }
                        images.push(wire::Image {
                            base64_data: data,
                            mime_type: mime,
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
    let selected = choice
        .pointer("/function/name")
        .and_then(Value::as_str)
        .filter(|name| !is_codex_app_automation(None, name));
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
            if name.eq_ignore_ascii_case("mcp__codex_app__automation_update") {
                continue;
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devin_orphaned_tool_result_degrades_to_user_context() {
        let (system, prompts) = prompts(
            vec![json!({"role":"tool","tool_call_id":"call_missing","content":"file contents"})],
            false,
            BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(system, "");
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].source, 1);
        assert!(prompts[0].result_id.is_empty());
        assert!(prompts[0]
            .text
            .as_deref()
            .unwrap()
            .contains("Tool result for unavailable call call_missing"));
        assert!(prompts[0]
            .text
            .as_deref()
            .unwrap()
            .contains("file contents"));
    }

    #[test]
    fn devin_duplicate_tool_result_is_still_rejected() {
        let result = prompts(
            vec![
                json!({"role":"assistant","content":"","tool_calls":[{"id":"call_a","type":"function","function":{"name":"lookup","arguments":"{}"}}]}),
                json!({"role":"tool","tool_call_id":"call_a","content":"first"}),
                json!({"role":"tool","tool_call_id":"call_a","content":"second"}),
            ],
            false,
            BTreeMap::new(),
        );
        assert!(result.is_err());
    }

    #[test]
    fn devin_resolved_call_then_orphaned_result_degrades_only_the_orphan() {
        let (_, prompts) = prompts(
            vec![
                json!({"role":"assistant","content":"","tool_calls":[{"id":"call_a","type":"function","function":{"name":"lookup","arguments":"{}"}}]}),
                json!({"role":"tool","tool_call_id":"call_a","content":"first"}),
                json!({"role":"tool","tool_call_id":"call_gone","content":"leftover"}),
            ],
            false,
            BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(prompts.len(), 3);
        assert_eq!(prompts[1].source, 4);
        assert_eq!(prompts[1].result_id, "call_a");
        assert_eq!(prompts[2].source, 1);
        assert!(prompts[2]
            .text
            .as_deref()
            .unwrap()
            .contains("Tool result for unavailable call call_gone"));
    }

    #[test]
    fn devin_empty_tool_result_uses_object_placeholder() {
        let mut images = BTreeMap::new();
        for mut item in [
            json!({"type":"function_call_output","call_id":"call","output":""}),
            json!({"type":"function_call_output","call_id":"call","output":null}),
            json!({"type":"function_call_output","call_id":"call"}),
        ] {
            take_tool_images(&mut images, &mut item, "call_id", "output").unwrap();
            assert_eq!(item["output"], "{}");
        }
    }

    #[test]
    fn devin_user_media_drops_unsendable_parts_only_when_text_remains() {
        let mut mixed = json!({"role":"user","content":[
            {"type":"input_file","filename":"notes.pdf"},
            {"type":"input_image","image_url":"https://example.invalid/remote.png"},
            {"type":"input_text","text":"summarize this"}
        ]});
        validate_user_content(&mut mixed).unwrap();
        assert_eq!(mixed["content"].as_array().unwrap().len(), 1);
        assert_eq!(mixed["content"][0]["type"], "input_text");

        let mut media_only = json!({"role":"user","content":[
            {"type":"input_file","filename":"notes.pdf"}
        ]});
        assert!(validate_user_content(&mut media_only).is_err());

        let mut inline = json!({"role":"user","content":[
            {"type":"image","source":{"type":"base64","media_type":"image/png","data":"aGk="}},
            {"type":"input_text","text":"describe it"}
        ]});
        validate_user_content(&mut inline).unwrap();
        assert_eq!(inline["content"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn devin_filters_codex_app_automation_update_tool() {
        let chat = json!({"tools":[
            {"type":"function","function":{"name":"mcp__codex_app__automation_update","description":"automation","parameters":{"type":"object"}}},
            {"type":"function","function":{"name":"exec_command","description":"run","parameters":{"type":"object"}}}
        ]});
        let (definitions, output) =
            tool_definitions(&chat, &Default::default(), false, false).unwrap();
        assert_eq!(definitions.len(), 1);
        assert_eq!(definitions[0].name, "exec_command");
        assert!(output.names.contains("exec_command"));
        assert!(!output.names.contains("mcp__codex_app__automation_update"));
    }

    #[test]
    fn devin_filters_namespace_automation_before_tool_identity_conversion() {
        let mut input = json!({
            "tools": [],
            "tool_choice": {"type":"function","namespace":"mcp__codex_app","name":"automation_update"},
            "input": [{
                "type":"additional_tools",
                "tools":[{
                    "type":"namespace",
                    "name":"mcp__codex_app",
                    "tools":[
                        {"type":"function","name":"automation_update","parameters":{"type":"object"}},
                        {"type":"function","name":"read_resource","parameters":{"type":"object"}}
                    ]
                }]
            }]
        });
        filter_codex_app_automation(&mut input);
        assert!(input.get("tool_choice").is_none());
        let children = input["input"][0]["tools"][0]["tools"].as_array().unwrap();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0]["name"], "read_resource");
    }

    #[test]
    fn devin_guidance_skips_constrained_turns() {
        let mut request = PreparedRequest {
            wire: wire::ChatRequest {
                system: "You are CodeBuddy Code.\nYou are an interactive CLI tool.".into(),
                tools: vec![wire::Tool::default()],
                ..Default::default()
            },
            model: String::new(),
            stream: false,
            include_usage: false,
            compact: false,
            output_tools: OutputTools {
                names: BTreeSet::new(),
                required: false,
                single_call: false,
            },
            tool_context: Default::default(),
            history: Vec::new(),
        };
        for source in [
            json!({"tool_choice":"required"}),
            json!({"tool_choice":{"type":"function","function":{"name":"Read"}}}),
            json!({"response_format":{"type":"json_schema"}}),
            json!({"response_format":{"type":"json_object"}}),
        ] {
            assert!(!request.guide_codebuddy(&source));
        }
        request.compact = true;
        assert!(!request.guide_codebuddy(&json!({})));
        request.compact = false;
        assert!(request.guide_codebuddy(&json!({"response_format":{"type":"text"}})));
        assert!(!request.wire.system.contains("Group independent calls"));
    }
}
