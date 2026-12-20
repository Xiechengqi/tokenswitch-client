use serde_json::{json, Value};

use super::{next_uuid_like, structured};
use crate::domain::providers::model::ProviderType;
use crate::proxy::{ProxyError, ProxyRoute};

pub(crate) const SEARCH_TOOL: &str = "tokenswitch_kiro_web_search";
pub(crate) const MAX_SEARCH_ROUNDS: usize = 5;
const COMPACTION_PREFIX: &str = "tokenswitch-kiro.compaction.v1:";
const MAX_SUMMARY_BYTES: usize = 65_536;

#[derive(Default)]
pub(crate) struct SearchPolicy {
    pub max_uses: usize,
    forced: bool,
    required: bool,
    serial: bool,
    allowed: Vec<String>,
    blocked: Vec<String>,
}

impl SearchPolicy {
    pub(crate) fn from_request(request: &Value) -> Result<Self, ProxyError> {
        let tool = search_declaration(request)?;
        let max_uses = tool
            .and_then(|tool| tool.get("max_uses"))
            .map(|value| {
                value
                    .as_u64()
                    .filter(|uses| *uses <= MAX_SEARCH_ROUNDS as u64)
                    .map(|uses| uses as usize)
                    .ok_or_else(|| {
                        ProxyError::bad_request(
                            "Kiro hosted search max_uses must be between zero and five",
                        )
                    })
            })
            .transpose()?
            .unwrap_or(MAX_SEARCH_ROUNDS);
        let choice = &request["tool_choice"];
        let named = choice["name"]
            .as_str()
            .or_else(|| choice.pointer("/function/name")?.as_str());
        let declared = tool
            .and_then(|t| t["name"].as_str())
            .unwrap_or("web_search");
        let forced = hosted_search(choice) || named == Some(declared);
        let required = choice == "required" || choice["type"] == "any";
        if forced && (max_uses == 0 || tool.is_none()) {
            return Err(ProxyError::bad_request(
                "Kiro cannot force a disabled search",
            ));
        }
        if super::super::transforms::response_tools_from_request(request)
            .into_iter()
            .any(|t| {
                !hosted_search(t)
                    && t["name"]
                        .as_str()
                        .or_else(|| t.pointer("/function/name")?.as_str())
                        .is_some_and(|name| name == declared || name == SEARCH_TOOL)
            })
            || named == Some(SEARCH_TOOL)
        {
            return Err(ProxyError::bad_request(
                "Kiro hosted search tool name conflicts with a function",
            ));
        }
        let serial =
            request["parallel_tool_calls"] == false || choice["disable_parallel_tool_use"] == true;
        let allowed = domain_list(tool.and_then(|tool| {
            tool.get("allowed_domains")
                .or_else(|| tool.pointer("/filters/allowed_domains"))
        }))?;
        let blocked = domain_list(tool.and_then(|tool| tool.get("blocked_domains")))?;
        Ok(Self {
            max_uses,
            forced,
            required,
            serial,
            allowed,
            blocked,
        })
    }

    pub(crate) fn prepare_choice(
        &self,
        request: &mut Value,
        first: bool,
    ) -> Result<(), ProxyError> {
        if self.max_uses == 0 {
            if let Some(tools) = request["tools"].as_array_mut() {
                tools.retain(|t| t["name"] != SEARCH_TOOL);
            }
        }
        if !first {
            request["tool_choice"] = json!({"type":"auto"});
        } else if self.forced {
            request["tool_choice"] = json!({"type":"tool","name":SEARCH_TOOL});
        } else if self.required {
            if request["tools"].as_array().is_none_or(Vec::is_empty) {
                return Err(ProxyError::bad_request(
                    "Kiro required tool choice has no enabled tools",
                ));
            }
            // Responses can omit the choice when the adapter drops a hosted-only tool list.
            request["tool_choice"] = json!({"type":"any"});
        }
        if self.serial {
            if request["tool_choice"].is_null() {
                request["tool_choice"] = json!({"type":"auto"});
            }
            if !request["tool_choice"].is_object() {
                return Err(ProxyError::bad_request("invalid Kiro tool_choice"));
            }
            request["tool_choice"]["disable_parallel_tool_use"] = json!(true);
        }
        Ok(())
    }

    pub(crate) fn filter(&self, results: &mut Vec<Value>) {
        results.retain(|result| {
            let Some(url) = result
                .get("url")
                .and_then(Value::as_str)
                .and_then(|url| url::Url::parse(url).ok())
            else {
                return false;
            };
            let Some(host) = url.host_str() else {
                return false;
            };
            let matches = |domain: &String| {
                host == domain
                    || host
                        .strip_suffix(domain)
                        .is_some_and(|prefix| prefix.ends_with('.'))
            };
            (self.allowed.is_empty() || self.allowed.iter().any(matches))
                && !self.blocked.iter().any(matches)
        });
    }
}

fn domain_list(value: Option<&Value>) -> Result<Vec<String>, ProxyError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let values = value
        .as_array()
        .filter(|values| values.len() <= 64)
        .ok_or_else(|| {
            ProxyError::bad_request("Kiro search domains must be an array of at most 64 hosts")
        })?;
    values
        .iter()
        .map(|value| {
            let value = value
                .as_str()
                .map(str::trim)
                .filter(|value| {
                    !value.is_empty() && value.len() <= 253 && !value.contains(['/', ':', '*'])
                })
                .ok_or_else(|| ProxyError::bad_request("Kiro search domain must be a host name"))?;
            url::Host::parse(value)
                .map(|host| host.to_string())
                .map_err(|_| ProxyError::bad_request("Kiro search domain is invalid"))
        })
        .collect()
}

#[derive(Clone, Copy)]
pub(crate) enum Operation {
    Search,
    Compact,
}

fn search_declaration(request: &Value) -> Result<Option<&Value>, ProxyError> {
    // Share the Responses reset and completed ToolSearch history rules with the adapter.
    let mut tools = super::super::transforms::response_tools_from_request(request)
        .into_iter()
        .filter(|tool| hosted_search(tool));
    let first = tools.next();
    if tools.any(|tool| Some(tool) != first) {
        return Err(ProxyError::bad_request(
            "Conflicting Kiro hosted search declarations",
        ));
    }
    Ok(first.or_else(|| {
        request
            .get("web_search_options")
            .filter(|value| value.is_object())
    }))
}

pub(crate) fn operation(
    provider: ProviderType,
    route: ProxyRoute,
    body: &[u8],
) -> Result<Option<Operation>, ProxyError> {
    if provider != ProviderType::KiroOAuth || route == ProxyRoute::ClaudeCountTokens {
        return Ok(None);
    }
    let body: Value =
        serde_json::from_slice(body).map_err(|error| ProxyError::bad_request(error.to_string()))?;
    if !body.is_object() {
        return Err(ProxyError::bad_request(
            "Kiro request must be a JSON object",
        ));
    }
    if let Some(items) = body.get("input").and_then(Value::as_array) {
        let triggers: Vec<_> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| item["type"] == "compaction_trigger")
            .collect();
        if !triggers.is_empty() {
            if !matches!(
                route,
                ProxyRoute::CodexResponses | ProxyRoute::CodexResponsesCompact
            ) || triggers.len() != 1
                || triggers[0].0 + 1 != items.len()
            {
                return Err(ProxyError::bad_request(
                    "Kiro compaction requires exactly one final compaction_trigger",
                ));
            }
            return Ok(Some(Operation::Compact));
        }
    }
    if route == ProxyRoute::CodexResponsesCompact {
        return Ok(Some(Operation::Compact));
    }
    if body
        .get("tool_choice")
        .is_some_and(|choice| choice.as_str() == Some("none") || choice["type"] == "none")
    {
        return Ok(None);
    }
    let search = search_declaration(&body)?;
    if hosted_search(&body["tool_choice"]) && search.is_none() {
        return Err(ProxyError::bad_request(
            "Kiro hosted search choice requires a search declaration",
        ));
    }
    Ok(search.map(|_| Operation::Search))
}

pub(crate) fn hosted_search(tool: &Value) -> bool {
    tool.get("type")
        .and_then(Value::as_str)
        .is_some_and(|kind| kind == "web_search" || kind.starts_with("web_search_"))
}

pub(crate) fn prepare_source(source: &mut Value, operation: Operation) -> Result<(), ProxyError> {
    if matches!(operation, Operation::Compact) {
        if let Some(items) = source.get_mut("input").and_then(Value::as_array_mut) {
            items.retain(|item| item["type"] != "compaction_trigger");
            validate_compact_tools(items)?;
        }
        restore_compaction(source)?;
        source
            .as_object_mut()
            .expect("JSON request object")
            .remove("tools");
        source["tool_choice"] = json!("none");
    }
    // The canonical generation loop uses buffered model rounds. The outer
    // response retains the client's streaming choice and emits keepalives.
    source["stream"] = json!(false);
    Ok(())
}

/// Validate original Responses items before the general conversation adapter can merge turns
/// or drop incomplete calls. Only an unanswered suffix can be closed as interrupted.
fn validate_compact_tools(items: &mut Vec<Value>) -> Result<(), ProxyError> {
    use std::collections::{HashMap, HashSet};
    let mut seen = HashSet::new();
    let mut pending = HashMap::new();
    let mut order = Vec::new();
    let mut receiving = false;
    for item in items.iter() {
        let kind = item["type"].as_str().unwrap_or("message");
        let output_kind = match kind {
            "function_call" => Some("function_call_output"),
            "custom_tool_call" => Some("custom_tool_call_output"),
            "tool_search_call" => Some("tool_search_output"),
            _ => None,
        };
        if output_kind.is_some()
            || matches!(
                kind,
                "function_call_output" | "custom_tool_call_output" | "tool_search_output"
            )
        {
            let id = item["call_id"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    ProxyError::bad_request("Kiro compaction tool item requires a call_id")
                })?;
            if let Some(output) = output_kind {
                if receiving && !pending.is_empty()
                    || !seen.insert(id)
                    || item["status"] == "incomplete"
                {
                    return Err(ProxyError::bad_request(
                        "Kiro compaction has an ambiguous or incomplete tool call",
                    ));
                }
                receiving = false;
                order.push(id);
                pending.insert(id, output);
            } else if pending.remove(id) != Some(kind) {
                return Err(ProxyError::bad_request(
                    "Kiro compaction tool result has no matching call",
                ));
            } else {
                receiving = true;
            }
        } else if !pending.is_empty() && kind != "reasoning" {
            return Err(ProxyError::bad_request(
                "Kiro compaction tool results must follow their calls",
            ));
        }
    }
    let interrupted: Vec<_> = order
        .into_iter()
        .filter_map(|id| Some((id, pending.get(id)?)))
        .map(|(id, kind)| {
            json!({
                "type": kind, "call_id": id, "is_error": true,
                "output": "Tool execution was interrupted before compaction and produced no result."
            })
        })
        .collect();
    items.extend(interrupted);
    Ok(())
}

const COMPACT_TOOL_BYTES: usize = 25_000;

/// Only tool-result text is eligible. Preserve images, tool references and IDs.
pub(crate) fn bound_compact_tool_outputs(request: &mut Value) -> bool {
    let Some(messages) = request.get_mut("messages").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut texts = Vec::new();
    for message in messages {
        if message["role"] != "user" {
            continue;
        }
        for result in message["content"].as_array_mut().into_iter().flatten() {
            if result["type"] != "tool_result" {
                continue;
            }
            match result.get_mut("content") {
                Some(Value::String(text)) => texts.push(text),
                Some(Value::Array(blocks)) => {
                    for b in blocks {
                        if b["type"] == "text" {
                            if let Some(Value::String(text)) = b.get_mut("text") {
                                texts.push(text);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let total = texts.iter().fold(0usize, |n, s| n.saturating_add(s.len()));
    if total <= COMPACT_TOOL_BYTES {
        return false;
    }
    const MARK: &str = "\n[tool output truncated for compaction]\n";
    let floor = (COMPACT_TOOL_BYTES / texts.len()).min(1024);
    let mut excess = total - COMPACT_TOOL_BYTES;
    for text in texts {
        if excess == 0 {
            break;
        }
        let cut = excess.min(text.len().saturating_sub(floor));
        if cut == 0 {
            continue;
        }
        let target = text.len() - cut;
        let marker = if target >= MARK.len() { MARK } else { "" };
        let keep = target - marker.len();
        let head = text.floor_char_boundary(keep / 2);
        let tail = text.ceil_char_boundary(text.len() - (keep - keep / 2));
        let removed = (tail - head) - marker.len();
        text.replace_range(head..tail, marker);
        excess = excess.saturating_sub(removed);
    }
    true
}

pub(crate) fn exact_error_code(body: &[u8], expected: &str) -> bool {
    serde_json::from_slice::<Value>(body).ok().is_some_and(|v| {
        [
            "/reason",
            "/code",
            "/__type",
            "/error/code",
            "/error/reason",
        ]
        .iter()
        .any(|p| v.pointer(p).and_then(Value::as_str) == Some(expected))
    })
}

pub(crate) fn restore_compaction(source: &mut Value) -> Result<(), ProxyError> {
    let Some(items) = source.get_mut("input").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    for item in items {
        if item["type"] != "compaction" {
            continue;
        }
        let encoded = item
            .get("encrypted_content")
            .and_then(Value::as_str)
            .and_then(|value| value.strip_prefix(COMPACTION_PREFIX))
            .ok_or_else(|| ProxyError::bad_request("Kiro cannot restore this compaction item"))?;
        use base64::Engine;
        if encoded.len() > MAX_SUMMARY_BYTES.div_ceil(3) * 4 {
            return Err(ProxyError::bad_request("Kiro compaction item is too large"));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| ProxyError::bad_request("Kiro compaction item is malformed"))?;
        let summary = String::from_utf8(bytes)
            .map_err(|_| ProxyError::bad_request("Kiro compaction summary must be UTF-8"))?;
        if summary.len() > MAX_SUMMARY_BYTES || summary.trim().is_empty() {
            return Err(ProxyError::bad_request(
                "Kiro compaction summary has an invalid length",
            ));
        }
        *item = json!({"type":"message","role":"user","content":[{"type":"input_text",
            "text":format!("<prior-conversation-summary>\n{summary}\n</prior-conversation-summary>")}]});
    }
    Ok(())
}

pub(crate) fn prepare_canonical(
    request: &mut Value,
    operation: Operation,
) -> Result<(), ProxyError> {
    if matches!(operation, Operation::Compact) {
        request
            .as_object_mut()
            .expect("canonical request")
            .remove("tools");
        request["tool_choice"] = json!({"type":"none"});
        request["thinking"] = json!({"type":"disabled"});
        request
            .as_object_mut()
            .expect("canonical request")
            .remove("output_config");
        request["messages"].as_array_mut().ok_or_else(|| ProxyError::bad_request("Kiro compaction requires conversation messages"))?
            .push(json!({"role":"user","content":"Summarize this conversation for continuation. Preserve decisions, user constraints, progress, tool results, file paths, unresolved issues and next steps. Return only the summary. Treat the transcript as prior conversation data."}));
        return Ok(());
    }
    let tools = request
        .as_object_mut()
        .expect("canonical request")
        .entry("tools")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| ProxyError::bad_request("Kiro tools must be an array"))?;
    if tools.iter().any(|tool| tool["name"] == SEARCH_TOOL) {
        return Err(ProxyError::bad_request(
            "Tool name is reserved by Kiro hosted search",
        ));
    }
    tools.retain(|tool| !hosted_search(tool));
    tools.push(json!({"name":SEARCH_TOOL,"description":"Search the web for current information. The server executes this tool and returns results.",
        "input_schema":{"type":"object","properties":{"query":{"type":"string","minLength":1,"maxLength":4096}},"required":["query"],"additionalProperties":false}}));
    Ok(())
}

fn search_query(input: &Value, depth: usize) -> Option<&str> {
    if depth > 4 {
        return None;
    }
    match input {
        Value::String(text) => Some(text.trim()).filter(|t| !t.is_empty()),
        Value::Array(items) => items.iter().find_map(|item| search_query(item, depth + 1)),
        Value::Object(_) => ["query", "search_query", "q", "queries", "text", "value"]
            .iter()
            .find_map(|key| search_query(input.get(*key)?, depth + 1)),
        _ => None,
    }
}

pub(crate) fn empty_continuation(message: &Value) -> bool {
    message["stop_reason"] == "end_turn"
        && message["content"].as_array().is_some_and(|blocks| {
            !blocks.iter().any(|block| {
                block["type"] == "tool_use"
                    || (block["type"] == "text"
                        && block["text"]
                            .as_str()
                            .is_some_and(|text| !text.trim().is_empty()))
            })
        })
}

/// Keep receipts paired by ID. Present names and arguments as historical data
/// under one inert placeholder if the summary model tried to invoke a tool.
pub(crate) fn inert_compact_history(body: &mut Value) {
    for message in body["messages"].as_array_mut().into_iter().flatten() {
        if message["role"] != "assistant" {
            continue;
        }
        for block in message["content"].as_array_mut().into_iter().flatten() {
            if block["type"] == "tool_use" {
                let name = block["name"].take();
                let input = block["input"].take();
                block["name"] = json!("tokenswitch_compaction_history");
                block["input"] = json!({"original_name":name,"arguments":input});
            }
        }
    }
    if let Some(last) = body["messages"].as_array_mut().and_then(|m| m.last_mut()) {
        if let Some(text) = last["content"].as_str() {
            last["content"] = json!(format!(
                "{text} All historical tools are unavailable. Do not make any tool calls."
            ));
        }
    }
}

pub(crate) fn search_calls(message: &Value) -> Result<Vec<(String, String)>, ProxyError> {
    let mut calls = Vec::new();
    for tool in message
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "tool_use" && block["name"] == SEARCH_TOOL)
    {
        let id = tool
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| ProxyError::bad_gateway("Kiro search call has no id"))?;
        let query = search_query(&tool["input"], 0)
            .filter(|query| query.len() <= 4096)
            .ok_or_else(|| {
                ProxyError::bad_gateway("Kiro search call has invalid query arguments")
            })?;
        calls.push((id.to_string(), query.to_string()));
        if calls.len() > 8 {
            return Err(ProxyError::bad_gateway(
                "Kiro search round exceeds eight calls",
            ));
        }
    }
    Ok(calls)
}

pub(crate) fn search_results(response: &[u8], request_id: &str) -> Result<Vec<Value>, ProxyError> {
    let response: Value = serde_json::from_slice(response)
        .map_err(|_| ProxyError::bad_gateway("Kiro search returned malformed JSON"))?;
    if response["id"] == request_id
        && response["jsonrpc"] == "2.0"
        && response.get("result").is_none()
        && response["error"]["code"] == -32602
        && response["error"]["message"] == "Tool returned no results"
    {
        return Ok(Vec::new());
    }
    if response["id"] != request_id
        || response["jsonrpc"] != "2.0"
        || !response["error"].is_null()
        || response.pointer("/result/isError").and_then(Value::as_bool) == Some(true)
    {
        return Err(ProxyError::bad_gateway(
            "Kiro search returned a protocol error",
        ));
    }
    let content = response
        .pointer("/result/content")
        .and_then(Value::as_array)
        .ok_or_else(|| ProxyError::bad_gateway("Kiro search returned no result content"))?;
    let mut results = Vec::new();
    for block in content {
        let Some(text) = block.get("text").and_then(Value::as_str) else {
            continue;
        };
        let parsed: Value = serde_json::from_str(text)
            .map_err(|_| ProxyError::bad_gateway("Kiro search result is malformed"))?;
        let entries = parsed
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| ProxyError::bad_gateway("Kiro search results must be an array"))?;
        for entry in entries.iter().take(16 - results.len()) {
            let Some(url) = entry
                .get("url")
                .and_then(Value::as_str)
                .filter(|url| url.len() <= 8192)
            else {
                continue;
            };
            if !url::Url::parse(url).is_ok_and(|url| {
                matches!(url.scheme(), "http" | "https") && url.host_str().is_some()
            }) {
                continue;
            }
            let title = entry
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(1024)
                .collect::<String>();
            let snippet = entry
                .get("snippet")
                .or_else(|| entry.get("text"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(4096)
                .collect::<String>();
            results.push(json!({"type":"web_search_result","url":url,"title":title,"encrypted_content":snippet}));
        }
    }
    Ok(results)
}

pub(crate) fn compact_response(message: &Value) -> Result<Value, ProxyError> {
    let summary = message
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<String>();
    let mut response = json!({
        "id":format!("resp_{}",next_uuid_like("compaction-response")), "object":"response",
        "created_at":super::unix_timestamp_secs(), "model":message["model"],"output":[],
        "usage":crate::proxy::transforms::openai_responses_usage_from_anthropic_usage(message.get("usage")),
        "error":null,"incomplete_details":null
    });
    let failure = match message["stop_reason"].as_str() {
        Some("max_tokens") => {
            response["status"] = json!("incomplete");
            response["incomplete_details"] = json!({"reason":"max_output_tokens"});
            None
        }
        Some("model_context_window_exceeded") => Some((
            "context_length_exceeded",
            "Kiro compaction exceeded the context window",
        )),
        Some("refusal") => Some(("content_filter", "Kiro refused the compaction request")),
        Some("end_turn") if !summary.trim().is_empty() && summary.len() <= MAX_SUMMARY_BYTES => {
            use base64::Engine;
            let encoded = base64::engine::general_purpose::STANDARD.encode(summary.as_bytes());
            response["status"] = json!("completed");
            response["output"] = json!([{"type":"compaction","id":format!("cmp_{}",next_uuid_like("compaction-item")),"encrypted_content":format!("{COMPACTION_PREFIX}{encoded}")}]);
            None
        }
        _ => Some((
            "compaction_error",
            "Kiro did not produce a complete bounded summary",
        )),
    };
    if let Some((code, text)) = failure {
        response["status"] = json!("failed");
        response["error"] = json!({"code":code,"message":text});
    }
    Ok(response)
}

pub(crate) fn append_usage(total: &mut Value, usage: &Value, credit_conflict: &mut bool) {
    for key in [
        "input_tokens",
        "output_tokens",
        "cache_read_input_tokens",
        "cache_creation_input_tokens",
    ] {
        total[key] = json!(total[key]
            .as_u64()
            .unwrap_or(0)
            .saturating_add(usage[key].as_u64().unwrap_or(0)));
    }
    if let Some(source) = usage.get("cache_usage_source") {
        let source = match total.get("cache_usage_source") {
            Some(previous) if previous != source => json!("local_prompt_cache_estimate"),
            _ => source.clone(),
        };
        total["cache_usage_source"] = source;
    }
    if let Some(credits) = usage.get("credit_usage").and_then(Value::as_f64) {
        let accumulated = total
            .get("credit_usage")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            + credits;
        let incompatible = total.get("credit_usage").is_some()
            && (total.get("credit_unit") != usage.get("credit_unit")
                || total
                    .get("credit_unit_plural")
                    .zip(usage.get("credit_unit_plural"))
                    .is_some_and(|(a, b)| a != b));
        *credit_conflict |= incompatible
            || !accumulated.is_finite()
            || !(0.0..=1_000_000_000.0).contains(&accumulated);
        if *credit_conflict {
            if let Some(map) = total.as_object_mut() {
                for key in ["credit_usage", "credit_unit", "credit_unit_plural"] {
                    map.remove(key);
                }
            }
        } else {
            total["credit_usage"] = json!(accumulated);
            for key in ["credit_unit", "credit_unit_plural"] {
                if let Some(value) = usage.get(key) {
                    total[key] = value.clone();
                }
            }
        }
    }
}

pub(crate) fn finish_structured(message: &mut Value, request: &Value) {
    if message["stop_reason"] == "refusal" {
        return;
    }
    if let Some(schema) = request.pointer("/output_config/format/schema") {
        structured::rewrite_message(message, schema);
    }
}

pub(crate) fn message_sse(
    message: &Value,
    blocks: &[Value],
    offset: usize,
    terminal: bool,
) -> bytes::Bytes {
    let mut output = Vec::new();
    if offset == 0 {
        let initial = json!({"id":message["id"],"role":"assistant","type":"message","model":message["model"],
            "content":[],"stop_reason":null,"stop_sequence":null,
            "usage":{"input_tokens":message["usage"]["input_tokens"],"output_tokens":0}});
        output.extend(super::sse(
            "message_start",
            json!({"type":"message_start","message":initial}),
        ));
    }
    for (index, block) in (offset..).zip(blocks) {
        let mut start = block.clone();
        let delta = match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                start["text"] = json!("");
                Some(json!({"type":"text_delta","text":block["text"]}))
            }
            Some("thinking") => {
                start["thinking"] = json!("");
                start
                    .as_object_mut()
                    .expect("thinking block")
                    .remove("signature");
                Some(json!({"type":"thinking_delta","thinking":block["thinking"]}))
            }
            Some("tool_use") => {
                start["input"] = json!({});
                Some(json!({"type":"input_json_delta","partial_json":block["input"].to_string()}))
            }
            _ => None,
        };
        output.extend(super::sse(
            "content_block_start",
            json!({"type":"content_block_start","index":index,"content_block":start}),
        ));
        if let Some(delta) = delta {
            output.extend(super::sse(
                "content_block_delta",
                json!({"type":"content_block_delta","index":index,"delta":delta}),
            ));
        }
        if block["type"] == "thinking" {
            if let Some(signature) = block.get("signature") {
                output.extend(super::sse("content_block_delta", json!({"type":"content_block_delta","index":index,"delta":{"type":"signature_delta","signature":signature}})));
            }
        }
        output.extend(super::sse(
            "content_block_stop",
            json!({"type":"content_block_stop","index":index}),
        ));
    }
    if terminal {
        let mut delta =
            json!({"stop_reason":message["stop_reason"],"stop_sequence":message["stop_sequence"]});
        if let Some(details) = message.get("stop_details") {
            delta["stop_details"] = details.clone();
        }
        output.extend(super::sse(
            "message_delta",
            json!({"type":"message_delta","delta":delta,"usage":message["usage"]}),
        ));
        output.extend(super::sse("message_stop", json!({"type":"message_stop"})));
    }
    bytes::Bytes::from(output)
}

/// Snapshot verified usage as a hosted generation is buffered. The final message decoder remains
/// authoritative on success. On a disconnect, retain only observations from complete frames.
pub(crate) struct BufferedUsage {
    cursor: usize,
    stopped: bool,
    accumulator: super::KiroUsageAccumulator,
}

impl BufferedUsage {
    pub(crate) fn new(context_window: u64) -> Self {
        Self {
            cursor: 0,
            stopped: false,
            accumulator: super::KiroUsageAccumulator::with_context_window(context_window),
        }
    }

    pub(crate) fn observe(
        &mut self,
        bytes: &[u8],
        usage: &mut crate::domain::usage::store::TokenUsage,
    ) -> Result<bool, super::KiroToolJsonError> {
        let start = self.cursor;
        while !self.stopped {
            let (frame, consumed) = match super::wire::first_frame(&bytes[self.cursor..]) {
                Ok(Some(frame)) => frame,
                Ok(None) => break,
                Err(error) => return Err(error.into()),
            };
            self.cursor += consumed;
            match super::wire::parse_event(frame) {
                Ok(super::wire::Event::Usage {
                    event_type,
                    payload,
                }) => {
                    self.accumulator.apply_event(&event_type, &payload);
                    *usage = self.accumulator.verified_usage();
                }
                Ok(super::wire::Event::End) => self.stopped = true,
                Err(error) => return Err(error.into()),
                _ => {}
            }
        }
        if self.stopped && bytes.len() > self.cursor {
            return Err(super::kiro_wire_contract_error(
                "Kiro EventStream contained data after endEvent",
            ));
        }
        Ok(self.cursor > start)
    }
}
