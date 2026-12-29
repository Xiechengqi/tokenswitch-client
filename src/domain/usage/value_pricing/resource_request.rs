//! Protocol facts before transformations. Missing evidence uses an explicit
//! versioned request bound; it is never interpreted as a free resource.
use super::*;
use crate::domain::usage::store::InferenceOperation;
use serde_json::Value;
const TOOL_CALL_BOUND: u64 = 8;
const AUDIO_TOKEN_BOUND: u64 = 128_000;

fn tool_resource(tool: &Value) -> Option<&'static str> {
    let kind = tool.get("type").and_then(Value::as_str).unwrap_or("");
    if kind.starts_with("web_search")
        || ["googleSearch", "google_search", "google_search_retrieval"]
            .iter()
            .any(|key| tool.get(*key).is_some())
    {
        Some("tool.web_search")
    } else if kind.starts_with("web_fetch")
        || ["urlContext", "url_context"]
            .iter()
            .any(|key| tool.get(*key).is_some())
    {
        Some("tool.web_fetch")
    } else if kind.starts_with("file_search") || tool.get("fileSearch").is_some() {
        Some("tool.file_search")
    } else if kind.starts_with("code_interpreter")
        || kind.starts_with("code_execution")
        || ["codeExecution", "code_execution"]
            .iter()
            .any(|key| tool.get(*key).is_some())
    {
        Some("tool.code_execution")
    } else if kind == "computer_use_preview" {
        Some("tool.computer")
    } else if kind == "mcp" {
        Some("tool.mcp")
    } else if kind == "image_generation" {
        Some("image.output")
    } else {
        None
    }
}
fn qualifier(body: &Value, base: &str, fields: &[&str]) -> String {
    let parts: Vec<_> = fields
        .iter()
        .filter_map(|key| body.get(*key).and_then(Value::as_str))
        .filter(|part| {
            !part.is_empty()
                && part.len() <= 40
                && part
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c))
        })
        .collect();
    if parts.is_empty() {
        base.into()
    } else {
        format!("{base}/{}", parts.join("/"))
    }
}
fn audio_input(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str).is_some_and(|kind| {
                matches!(
                    kind,
                    "function"
                        | "custom"
                        | "function_call"
                        | "function_call_output"
                        | "tool_result"
                )
            }) {
                return false;
            }
            if map.get("type").and_then(Value::as_str) == Some("input_audio")
                || map.contains_key("input_audio")
            {
                return true;
            }
            if ["mimeType", "mime_type"].iter().any(|key| {
                map.get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(|mime| mime.starts_with("audio/"))
            }) {
                return true;
            }
            map.iter()
                .filter(|(key, _)| {
                    !matches!(key.as_str(), "parameters" | "input_schema" | "metadata")
                })
                .any(|(_, v)| audio_input(v))
        }
        Value::Array(items) => items.iter().any(audio_input),
        _ => false,
    }
}
fn output_modality(body: &Value, modality: &str) -> bool {
    [
        "/modalities",
        "/generationConfig/responseModalities",
        "/generation_config/response_modalities",
    ]
    .iter()
    .any(|path| {
        body.pointer(path)
            .and_then(Value::as_array)
            .is_some_and(|modes| {
                modes.iter().any(|mode| {
                    mode.as_str()
                        .is_some_and(|mode| mode.eq_ignore_ascii_case(modality))
                })
            })
    })
}
pub fn resource_request_plan(body: &Value, operation: InferenceOperation) -> ResourcePlan {
    build_plan(body, operation, false)
}

pub(crate) fn public_response_plan(body: &Value, operation: InferenceOperation) -> ResourcePlan {
    let mut plan = build_plan(body, operation, true);
    let tool = |kind: &str| {
        body["tools"]
            .as_array()
            .is_some_and(|ts| ts.iter().any(|v| v["type"] == kind))
    };
    let video = tool("video_read")
        || [
            "input_video_reference",
            "video_read_call_output",
            "video_metadata_call_output",
        ]
        .into_iter()
        .any(|kind| crate::domain::usage::openai_media::contains(body, kind))
        || body["input"].as_array().is_some_and(|items| {
            items.iter().any(|it| {
                matches!(
                    it["type"].as_str(),
                    Some("additional_tools" | "configuration_update")
                ) && it["tools"]
                    .as_array()
                    .is_some_and(|ts| ts.iter().any(|t| t["type"] == "video_read"))
            })
        });
    if let Some(limit) = body.get("max_tool_calls").filter(|v| !v.is_null()) {
        if let Some(count) = limit.as_u64().filter(|n| (1..=1024).contains(n)) {
            for (key, qty) in &mut plan.quantities {
                if key.starts_with("tool.") || key.starts_with("image.output") {
                    *qty = count;
                }
            }
        } else {
            plan.invalid_reason = Some("invalid max_tool_calls".into());
        }
    }
    if plan.quantities.contains_key("audio.input_token") {
        plan.public_features.push("audio".into());
    }
    if video {
        plan.public_features.push("video".into());
        // Decoded video may include audio. There is no per-video_read fee.
        plan.quantities
            .entry("audio.input_token".into())
            .or_insert(AUDIO_TOKEN_BOUND);
        plan.requires_v2 = true;
    }
    if tool("clock") || !body["reasoning"]["experimental"]["persistent"].is_null() {
        plan.public_features.push("persistent".into());
    }
    if body["background"] == true {
        plan.public_features.push("background".into());
    }
    plan
}

fn build_plan(body: &Value, operation: InferenceOperation, public: bool) -> ResourcePlan {
    // Native Messages controls live on the root. Unrelated envelope keys
    // must not shadow its tools, including inline changes.
    let body = if public
        || (matches!(operation, InferenceOperation::Messages) && body.get("messages").is_some())
    {
        body
    } else {
        body.get("request")
            .or_else(|| body.get("response"))
            .filter(|value| value.is_object())
            .unwrap_or(body)
    };
    let mut plan = ResourcePlan {
        text_tokens: true,
        requires_v2: false,
        text_output_only: [
            "/generationConfig/responseModalities",
            "/generation_config/response_modalities",
        ]
        .iter()
        .any(|path| {
            body.pointer(path)
                .and_then(Value::as_array)
                .is_some_and(|modes| {
                    !modes.is_empty()
                        && modes.iter().all(|mode| {
                            mode.as_str()
                                .is_some_and(|m| m.eq_ignore_ascii_case("text"))
                        })
                })
        }),
        gemini_image_input: body
            .get("contents")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|content| {
                content
                    .get("role")
                    .and_then(Value::as_str)
                    .is_none_or(|role| role == "user")
            })
            .any(|content| {
                content
                    .get("parts")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .any(|part| {
                        ["inlineData", "inline_data", "fileData", "file_data"]
                            .iter()
                            .any(|key| {
                                part.get(*key).is_some_and(|data| {
                                    data.get("mimeType")
                                        .or_else(|| data.get("mime_type"))
                                        .and_then(Value::as_str)
                                        .is_some_and(|mime| mime.starts_with("image/"))
                                })
                            })
                    })
            }),
        ..Default::default()
    };
    match operation {
        InferenceOperation::ImageGeneration | InferenceOperation::ImageEdit => {
            plan.text_tokens = false;
            plan.requires_v2 = true;
            plan.quantities.insert(
                qualifier(body, "image.output", &["size", "quality"]),
                body.get("n")
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .clamp(1, 100),
            );
        }
        InferenceOperation::VideoGeneration => {
            plan.text_tokens = false;
            plan.requires_v2 = true;
            let seconds = body
                .get("duration")
                .or_else(|| body.get("duration_seconds"))
                .and_then(Value::as_u64)
                .unwrap_or(15)
                .clamp(1, 3600);
            plan.quantities.insert(
                qualifier(body, "video.output_millisecond", &["resolution"]),
                seconds * 1000,
            );
        }
        _ => {}
    }
    for tool in crate::domain::sharing::capability_intent::declared_tools(body) {
        if let Some(resource) = tool_resource(tool) {
            plan.requires_v2 = true;
            if !plan
                .quantities
                .keys()
                .any(|key| key.split('/').next() == Some(resource))
            {
                plan.quantities.insert(
                    if resource == "image.output" {
                        qualifier(tool, resource, &["size", "quality"])
                    } else {
                        resource.into()
                    },
                    TOOL_CALL_BOUND,
                );
            }
        }
    }
    if body.get("web_search_options").is_some_and(|v| !v.is_null()) {
        plan.requires_v2 = true;
        plan.quantities
            .insert("tool.web_search".into(), TOOL_CALL_BOUND);
    }
    let audio = if public
        || (body.get("input").is_some()
            && !body["input"].is_null()
            && matches!(operation, InferenceOperation::Responses))
    {
        crate::domain::usage::openai_media::contains(body, "input_audio")
    } else {
        audio_input(body)
    };
    if audio {
        plan.requires_v2 = true;
        plan.quantities
            .insert("audio.input_token".into(), AUDIO_TOKEN_BOUND);
    }
    if output_modality(body, "audio") || body.get("audio").is_some_and(Value::is_object) {
        plan.requires_v2 = true;
        plan.quantities
            .insert("audio.output_token".into(), AUDIO_TOKEN_BOUND);
    }
    if output_modality(body, "video") {
        plan.requires_v2 = true;
        plan.quantities
            .entry("video.output_millisecond".into())
            .or_insert(15_000);
    }
    if output_modality(body, "image") {
        plan.requires_v2 = true;
        plan.quantities.entry("image.output".into()).or_insert(
            body.pointer("/generationConfig/candidateCount")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .clamp(1, 100),
        );
    }
    for key in [
        "n",
        "duration",
        "duration_seconds",
        "max_tokens",
        "max_output_tokens",
        "max_completion_tokens",
    ] {
        if let Some(value) = body.get(key) {
            let maximum = if key == "n" {
                100
            } else if key.starts_with("duration") {
                3600
            } else {
                u32::MAX as u64
            };
            if value.as_u64().is_none_or(|n| n == 0 || n > maximum) {
                plan.invalid_reason = Some(format!("invalid {key}"));
            }
        }
    }
    if body
        .pointer("/generationConfig/candidateCount")
        .is_some_and(|v| v.as_u64().is_none_or(|n| n == 0 || n > 100))
    {
        plan.invalid_reason = Some("invalid candidateCount".into());
    }
    plan.invalid_reason = plan.invalid_reason.or_else(|| {
        crate::domain::sharing::capability_intent::check_control(body, public).map(str::to_owned)
    });
    plan.operations = crate::domain::sharing::capability_intent::operations(body, operation);
    if plan.gemini_image_input
        && plan
            .operations
            .contains(&crate::domain::sharing::capabilities::ShareOperation::ImageGenerate)
    {
        plan.operations
            .push(crate::domain::sharing::capabilities::ShareOperation::ImageEdit);
    }
    // Every identified operation reserves a native dimension, including control
    // fields outside tools and inherited session declarations.
    for op in &plan.operations {
        if !plan
            .quantities
            .keys()
            .any(|key| key.split('/').next() == Some(op.resource()))
        {
            plan.quantities.insert(
                op.resource().into(),
                match op {
                    crate::domain::sharing::capabilities::ShareOperation::VideoGenerate => 15_000,
                    crate::domain::sharing::capabilities::ShareOperation::AudioGenerate => {
                        AUDIO_TOKEN_BOUND
                    }
                    _ => TOOL_CALL_BOUND,
                },
            );
        }
        plan.requires_v2 = true;
    }
    plan.previous_response_id = body
        .get("previous_response_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    plan.continuation = body
        .get("previous_response_id")
        .is_some_and(|v| !v.is_null());
    if matches!(operation, InferenceOperation::Messages) {
        plan.invalid_reason = plan.invalid_reason.or_else(|| {
            crate::domain::sharing::capability_intent::invalid_claude_changes(body)
                .map(str::to_owned)
        });
        // Reuse the scoped Share admission record written for message_start
        // or the buffered Message. Never accept a caller-selected substitute.
        if body["thread"]["type"] == "continue" {
            plan.continuation = true;
            plan.previous_response_id = body["thread"]["previous_message_id"]
                .as_str()
                .map(str::to_owned);
        }
    }
    if body.get("cachedContent").is_some_and(|v| !v.is_null())
        || body.get("cached_content").is_some_and(|v| !v.is_null())
    {
        plan.continuation = true;
    }

    plan
}

/// Counters are cumulative maxima. Output calls use stable IDs. Both storage
/// and the number of retained IDs are bounded independently of response size.
#[derive(Debug, Clone, Default)]
pub struct ResourceUsageObserver {
    search_results: super::market_search::Results,
    codex_receipt: Option<super::codex_tools::HostedToolReceipt>,
    response_id: Option<String>,
    quantities: BTreeMap<String, u64>,
    items: BTreeMap<String, String>,
    search_ids: std::collections::BTreeSet<String>,
    image_results: std::collections::BTreeSet<String>,
    overflow: bool,
}
impl ResourceUsageObserver {
    pub fn replace_usage(&mut self, usage: Option<ResourceUsage>) {
        *self = Self::default();
        if let Some(usage) = usage {
            self.codex_receipt = usage.codex_receipt;
            self.response_id = usage.response_id;
            self.quantities = usage.quantities;
            self.overflow = usage.estimated;
        }
    }
    fn counter(&mut self, key: &str, count: u64) {
        // A reported zero is no resource; an absent key keeps evidence lean.
        if count == 0 && !self.quantities.contains_key(key) {
            return;
        }
        let old = self.quantities.entry(key.into()).or_default();
        *old = (*old).max(count);
    }
    fn item(&mut self, id: &str, resource: &str) {
        if id.len() > 200 || self.items.len() >= 1024 && !self.items.contains_key(id) {
            self.overflow = true;
            return;
        }
        if let Some(previous) = self.items.insert(id.into(), resource.into()) {
            if previous != resource {
                self.overflow = true;
            }
        }
    }
    pub fn observe(&mut self, value: &Value) {
        self.observe_with_responses_terminal(value, None);
    }

    /// The SSE aggregator unwraps response.completed, and the inner document
    /// need not repeat the event type or object tag. Only pass the terminal
    /// from an accepted Responses aggregate, never HTTP status or EOF.
    pub(crate) fn observe_with_responses_terminal(
        &mut self,
        value: &Value,
        terminal: Option<&str>,
    ) {
        let root = value
            .get("response")
            .or_else(|| value.get("message"))
            .unwrap_or(value);
        if let Some(n) = self.search_results.observe(value, root) {
            self.codex_receipt
                .get_or_insert_with(Default::default)
                .search_actions = Some(n);
        }
        if value["type"]
            .as_str()
            .is_some_and(|kind| kind.starts_with("response.image_generation_call."))
        {
            self.codex_receipt
                .get_or_insert_with(Default::default)
                .image_called = true;
        }
        let completed = match terminal {
            Some("completed") => {
                root.get("object").is_none_or(|v| v == "response")
                    && root.get("status").is_none_or(|s| s == "completed")
            }
            Some(_) => false,
            None => {
                matches!(
                    value["type"].as_str(),
                    Some("response.completed" | "response.done")
                ) && root.get("status").is_none_or(|s| s == "completed")
                    || root["object"] == "response" && root["status"] == "completed"
            }
        };
        if completed || root.get("usage").is_some() && root.get("output").is_some() {
            let receipt = self.codex_receipt.get_or_insert_with(Default::default);
            receipt.inventory_complete |= completed
                && root
                    .get("output")
                    .and_then(Value::as_array)
                    .is_some_and(|items| {
                        items.iter().all(|item| {
                            item["type"].as_str().is_some_and(|kind| {
                                !kind.ends_with("_call")
                                    || item["id"].as_str().is_some_and(|id| !id.is_empty())
                                        && item.get("status").is_none_or(|s| s == "completed")
                                        && (kind != "web_search_call"
                                            || matches!(
                                                item.pointer("/action/type")
                                                    .and_then(Value::as_str),
                                                Some("search" | "open_page" | "find_in_page")
                                            ))
                            })
                        })
                    });
            if let Some(tokens) = root
                .get("usage")
                .and_then(super::codex_tools::driver_tokens)
            {
                receipt.driver = Some(tokens);
            }
        }
        if let Some(image) = root
            .pointer("/tool_usage/image_gen")
            .filter(|v| v.is_object())
        {
            self.codex_receipt
                .get_or_insert_with(Default::default)
                .observe_image_usage(image);
        }
        // Native Images terminals report one result directly, while JSON uses
        // data[]. Partial frames never count and cumulative counters deduplicate.
        if matches!(
            root.get("type").and_then(Value::as_str),
            Some("image_generation.completed" | "image_edit.completed")
        ) && root
            .get("b64_json")
            .and_then(Value::as_str)
            .is_some_and(|image| !image.is_empty())
        {
            self.counter("image.output", 1);
            self.codex_receipt
                .get_or_insert_with(Default::default)
                .inventory_complete = true;
        }
        if let Some(data) = root.get("data").and_then(Value::as_array) {
            let count = data
                .iter()
                .filter(|item| {
                    item.get("b64_json")
                        .or_else(|| item.get("url"))
                        .and_then(Value::as_str)
                        .is_some_and(|image| !image.is_empty())
                })
                .count();
            if count > 0 {
                self.counter("image.output", count as u64);
                self.codex_receipt
                    .get_or_insert_with(Default::default)
                    .inventory_complete = count == data.len();
            }
        }
        if let Some(id) = root
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 256)
        {
            self.response_id = Some(id.into());
        }
        for (path, key) in [
            (
                "/usage/server_tool_use/web_search_requests",
                "tool.web_search",
            ),
            (
                "/usage/server_tool_use/web_fetch_requests",
                "tool.web_fetch",
            ),
            (
                "/usage/output_tokens_details/audio_tokens",
                "audio.output_token",
            ),
            (
                "/usage/completion_tokens_details/audio_tokens",
                "audio.output_token",
            ),
        ] {
            if let Some(n) = root.pointer(path).and_then(Value::as_u64) {
                self.counter(key, n);
            }
        }
        for prefix in [
            "/usage/input_tokens_details",
            "/usage/prompt_tokens_details",
        ] {
            if let Some(total) = root
                .pointer(&format!("{prefix}/audio_tokens"))
                .and_then(Value::as_u64)
            {
                let cached_audio = root
                    .pointer(&format!("{prefix}/cached_tokens_details/audio_tokens"))
                    .and_then(Value::as_u64);
                if total > 0
                    && cached_audio.is_none()
                    && root
                        .pointer(&format!("{prefix}/cached_tokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        > 0
                {
                    self.overflow = true;
                }
                let cached = cached_audio.unwrap_or(0);
                if let Some(fresh) = total.checked_sub(cached) {
                    // An explicit audio zero is evidence even for video input.
                    // Keep it distinct from an absent (unknown) audio count.
                    self.quantities
                        .entry("audio.input_token".into())
                        .and_modify(|n| *n = (*n).max(fresh))
                        .or_insert(fresh);
                } else {
                    self.overflow = true;
                }
            }
        }
        for entry in value.get("item").into_iter().chain(
            root.get("output")
                .and_then(Value::as_array)
                .into_iter()
                .flatten(),
        ) {
            if entry["type"] == "image_generation_call" {
                let receipt = self.codex_receipt.get_or_insert_with(Default::default);
                receipt.image_called = true;
                receipt.image_failed |= entry["status"] == "failed";
                if entry.get("status").is_none_or(|s| s == "completed")
                    && entry["result"].as_str().is_some_and(|s| !s.is_empty())
                {
                    let id = entry["id"]
                        .as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 200)
                        .unwrap_or("$no_id");
                    if self.image_results.len() < 64 && self.image_results.insert(id.into()) {
                        receipt.observe_result(entry);
                    }
                }
            }
            let Some(id) = entry.get("id").and_then(Value::as_str) else {
                continue;
            };
            let resource = match entry.get("type").and_then(Value::as_str).unwrap_or("") {
                "web_search_call" => "tool.web_search",
                "web_fetch_call" => "tool.web_fetch",
                "file_search_call" => "tool.file_search",
                "code_interpreter_call" => "tool.code_execution",
                "shell_call"
                    if matches!(
                        entry.pointer("/environment/type").and_then(Value::as_str),
                        Some("container_auto" | "container_reference")
                    ) =>
                {
                    "tool.code_execution"
                }
                "shell_call" if entry["environment"]["type"] != "local" => {
                    self.codex_receipt
                        .get_or_insert_with(Default::default)
                        .unattributed_shell = true;
                    continue;
                }
                "computer_call" => "tool.computer",
                "mcp_call" => "tool.mcp",
                "image_generation_call" => "image.output",
                _ => continue,
            };
            let final_item = value.get("type").and_then(Value::as_str)
                == Some("response.output_item.done")
                || root.get("output").is_some();
            if entry.get("status").and_then(Value::as_str) == Some("completed")
                || final_item && entry.get("status").is_none()
            {
                self.item(id, resource);
                if resource == "tool.web_search" && !self.overflow {
                    let receipt = self.codex_receipt.get_or_insert_with(Default::default);
                    if entry.pointer("/action/type").and_then(Value::as_str) == Some("search") {
                        self.search_ids.insert(id.to_owned());
                    }
                    receipt.search_actions = Some(
                        receipt
                            .search_actions
                            .unwrap_or_default()
                            .max(self.search_ids.len() as u64),
                    );
                }
            }
        }
        // Anthropic's cumulative server_tool_use counters remain preferred;
        // block IDs provide positive evidence on interrupted streams.
        if let (Some(index), Some(block)) = (
            value.get("index").and_then(Value::as_u64),
            value.get("content_block"),
        ) {
            if block.get("type").and_then(Value::as_str) == Some("server_tool_use") {
                let key = match block.get("name").and_then(Value::as_str) {
                    Some("web_search") => Some("tool.web_search"),
                    Some("web_fetch") => Some("tool.web_fetch"),
                    _ => None,
                };
                if let Some(key) = key {
                    self.item(&format!("anthropic:{index}"), key);
                }
            }
        }
        if let Some(metadata) = root.get("usageMetadata") {
            for (field, key) in [
                ("promptTokensDetails", "audio.input_token"),
                ("candidatesTokensDetails", "audio.output_token"),
            ] {
                for detail in metadata
                    .get(field)
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if detail
                        .get("modality")
                        .and_then(Value::as_str)
                        .is_some_and(|m| m.eq_ignore_ascii_case("audio"))
                    {
                        if let Some(total) = detail.get("tokenCount").and_then(Value::as_u64) {
                            if field == "promptTokensDetails"
                                && metadata
                                    .get("cachedContentTokenCount")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0)
                                    > 0
                                && metadata.get("cacheTokensDetails").is_none()
                            {
                                self.overflow = true;
                            }
                            let cached = if field == "promptTokensDetails" {
                                metadata
                                    .get("cacheTokensDetails")
                                    .and_then(Value::as_array)
                                    .into_iter()
                                    .flatten()
                                    .filter(|item| {
                                        item.get("modality")
                                            .and_then(Value::as_str)
                                            .is_some_and(|m| m.eq_ignore_ascii_case("audio"))
                                    })
                                    .filter_map(|item| {
                                        item.get("tokenCount").and_then(Value::as_u64)
                                    })
                                    .try_fold(0u64, |sum, n| sum.checked_add(n))
                            } else {
                                Some(0)
                            };
                            if let Some(fresh) = cached.and_then(|cached| total.checked_sub(cached))
                            {
                                self.counter(key, fresh);
                            } else {
                                self.overflow = true;
                            }
                        }
                    }
                }
            }
        }
        for candidate in root
            .get("candidates")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(queries) = candidate
                .pointer("/groundingMetadata/webSearchQueries")
                .and_then(Value::as_array)
            {
                self.counter("tool.web_search", queries.len() as u64);
                self.overflow = true;
            }
            if let Some(urls) = candidate
                .pointer("/urlContextMetadata/urlMetadata")
                .and_then(Value::as_array)
            {
                self.counter("tool.web_fetch", urls.len() as u64);
                self.overflow = true;
            }
            for (index, part) in candidate
                .pointer("/content/parts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                let candidate = candidate.get("index").and_then(Value::as_u64).unwrap_or(0);
                if part.get("executableCode").is_some() {
                    self.overflow = true;
                    self.item(
                        &format!("gemini-code:{candidate}:{index}"),
                        "tool.code_execution",
                    );
                }
                if part
                    .pointer("/inlineData/mimeType")
                    .and_then(Value::as_str)
                    .is_some_and(|mime| mime.starts_with("image/"))
                {
                    self.overflow = true;
                    self.item(&format!("gemini-image:{candidate}:{index}"), "image.output");
                }
            }
        }
    }
    pub fn has_positive_usage(&self) -> bool {
        !self.items.is_empty()
            || self.quantities.values().any(|count| *count > 0)
            || self
                .codex_receipt
                .as_ref()
                .is_some_and(|r| r.has_image_usage())
    }
    pub fn usage(&self) -> Option<ResourceUsage> {
        if self.quantities.is_empty()
            && self.items.is_empty()
            && self.response_id.is_none()
            && self.codex_receipt.is_none()
        {
            return None;
        }
        let mut quantities = self.quantities.clone();
        let mut counts = BTreeMap::<String, u64>::new();
        for key in self.items.values() {
            *counts.entry(key.clone()).or_default() += 1;
        }
        for (key, count) in counts {
            let old = quantities.entry(key).or_default();
            *old = (*old).max(count);
        }
        Some(ResourceUsage {
            codex_receipt: self.codex_receipt.clone(),
            response_id: self.response_id.clone(),
            quantities,
            source: "upstream.protocol".into(),
            estimated: self.overflow,
            version: RESOURCE_ESTIMATE_VERSION.into(),
        })
    }
    pub fn retained_bytes(&self) -> usize {
        self.items
            .iter()
            .map(|(k, v)| k.capacity() + v.capacity() + 64)
            .sum::<usize>()
            + self
                .search_ids
                .iter()
                .map(|id| id.capacity() + 48)
                .sum::<usize>()
            + self.image_results.len() * 256
            + self.quantities.len() * 192
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codex_image_aggregation_requires_a_complete_terminal_and_valid_inventory() {
        let complete = |v: &Value, terminal| {
            let mut observer = ResourceUsageObserver::default();
            observer.observe_with_responses_terminal(v, terminal);
            observer
                .usage()
                .and_then(|u| u.codex_receipt)
                .is_some_and(|r| r.inventory_complete)
        };
        let mut doc =
            json!({"status":"completed","output":[],"usage":{"input_tokens":3,"output_tokens":5}});
        assert!(!complete(&doc, None));
        assert!(complete(&doc, Some("completed")));
        doc["object"] = json!("response");
        assert!(complete(&doc, None));
        assert!(!complete(&doc, Some("incomplete")));
        doc["status"] = json!("incomplete");
        assert!(!complete(&doc, Some("completed")));
        doc["status"] = json!("completed");
        doc["output"] = json!([{"type":"image_generation_call","status":"completed"}]);
        assert!(!complete(&doc, Some("completed")));
        doc.as_object_mut().unwrap().remove("output");
        assert!(!complete(&doc, Some("completed")));
    }

    #[test]
    fn typed_tool_media_are_authorized_but_business_data_is_opaque() {
        for ty in ["function_call_output", "custom_tool_call_output"] {
            let body = json!({"input":[{"type":ty,"output":[{"type":"input_audio","audio_url":"data:audio/wav;base64,AA=="}]}]});
            let plan = public_response_plan(&body, InferenceOperation::Responses);
            assert_eq!(plan.public_features, ["audio"]);
            assert!(plan.requires_v2 && plan.quantities.contains_key("audio.input_token"));
            for output in [
                json!({"type":"input_audio"}),
                json!([{"type":"input_text","text":{"input_audio":1}}]),
                json!("input_audio"),
            ] {
                let plan = public_response_plan(
                    &json!({"input":[{"type":ty,"output":output}]}),
                    InferenceOperation::Responses,
                );
                assert!(plan.public_features.is_empty());
            }
        }
        for ty in ["video_read_call_output", "video_metadata_call_output"] {
            let plan = public_response_plan(
                &json!({"input":[{"type":ty}]}),
                InferenceOperation::Responses,
            );
            assert_eq!(plan.public_features, ["video"]);
        }
    }

    #[test]
    fn public_media_and_persistent_controls_stay_profile_scoped() {
        let body = json!({"input":[{"type":"message","content":[{"type":"input_video_reference","id":"v"}]}],
            "tools":[{"type":"video_read"},{"type":"clock"}],"background":true});
        let plan = public_response_plan(&body, InferenceOperation::Responses);
        assert_eq!(plan.public_features, ["video", "persistent", "background"]);
        assert!(plan.invalid_reason.is_none());
        assert_eq!(plan.quantities.len(), 1);
        assert_eq!(plan.quantities["audio.input_token"], AUDIO_TOKEN_BOUND);
        assert!(resource_request_plan(&body, InferenceOperation::Responses)
            .invalid_reason
            .is_some());
        let body = json!({"input":[{"type":"function_call_output","output":{"type":"input_video_reference"}}],"tools":[{"type":"shell","environment":{"type":"local"}}]});
        let plan = public_response_plan(&body, InferenceOperation::Responses);
        assert!(plan.public_features.is_empty() && plan.operations.is_empty());
        let update =
            json!({"input":[{"type":"configuration_update","tools":[{"type":"web_search"}]}]});
        assert!(public_response_plan(&update, InferenceOperation::Responses)
            .quantities
            .contains_key("tool.web_search"));
    }

    #[test]
    fn public_zero_audio_and_unattributed_shell_are_distinct_from_paid_calls() {
        let mut observer = ResourceUsageObserver::default();
        observer.observe(&json!({"object":"response","status":"completed",
            "output":[{"id":"s","type":"shell_call"}],
            "usage":{"input_tokens_details":{"audio_tokens":0,"cached_tokens":7}}}));
        assert!(!observer.has_positive_usage());
        let usage = observer.usage().unwrap();
        assert_eq!(usage.quantities["audio.input_token"], 0);
        assert!(!usage.estimated);
        assert!(usage.codex_receipt.unwrap().unattributed_shell);
        assert!(!usage.quantities.contains_key("tool.code_execution"));
        observer.observe(&json!({"output":[{"id":"s","type":"shell_call","environment":{"type":"container_auto"}}]}));
        assert_eq!(
            observer.usage().unwrap().quantities["tool.code_execution"],
            1
        );
    }
    #[test]
    fn claude_inline_controls_share_the_permission_and_reservation_plan() {
        use crate::domain::sharing::capabilities::ShareOperation;
        let search = json!({"type":"web_search_20250305","name":"web_search"});
        let add = |def: Value| json!({"type":"tool_addition","tool":{"type":"tool_definition","definition":def}});
        let mut body = json!({"messages":[{"role":"system","content":[
            add(search.clone()),
            {"type":"tool_removal","tool":{"type":"tool_reference","name":"web_search"}},
            {"type":"tool_addition","tool":{"type":"tool_reference","name":"web_search"}}
        ]}]});
        let plan = |b: &Value| resource_request_plan(b, InferenceOperation::Messages);
        body["request"] = json!({});
        body["response"] = json!({});
        for _ in 0..2 {
            let p = plan(&body);
            assert_eq!(p.invalid_reason, None);
            assert!(p.requires_v2);
            assert_eq!(p.operations, vec![ShareOperation::WebSearch]);
            assert_eq!(p.quantities["tool.web_search"], TOOL_CALL_BOUND);
            body["tools"] = json!([search]);
        }
        body["tools"] = json!([]);
        assert!(
            resource_request_plan(&body, InferenceOperation::ChatCompletions)
                .operations
                .is_empty()
        );
        body["messages"][0]["role"] = json!("user");
        assert!(plan(&body).operations.is_empty());
        body["messages"][0]["role"] = json!("system");
        body["messages"][0]["content"][0] =
            add(json!({"name":"web_search","input_schema":{"type":"object"}}));
        assert!(plan(&body).quantities.is_empty());
        body["messages"][0]["content"][0] = add(json!({"type":"new_hosted","name":"web_search"}));
        assert!(plan(&body).invalid_reason.is_some());
        body["messages"][0]["content"][0] = add(Value::Null);
        assert!(plan(&body).invalid_reason.is_some());
        body["messages"][0]["content"]
            .as_array_mut()
            .unwrap()
            .remove(0);
        assert!(plan(&body).invalid_reason.is_some());
        body["thread"] = json!({"type":"continue","previous_message_id":"msg_1"});
        body["previous_response_id"] = json!("other");
        let p = plan(&body);
        assert!(p.continuation);
        assert_eq!(p.previous_response_id.as_deref(), Some("msg_1"));
        assert!(p.invalid_reason.is_none());
    }

    #[test]
    fn declarations_require_prices_client_schemas_do_not() {
        let plan = resource_request_plan(
            &json!({"tools":[{"type":"function","name":"find","parameters":{"audio":{"type":"string"}}}]}),
            InferenceOperation::Responses,
        );
        assert!(plan.quantities.is_empty());
        let plan = resource_request_plan(
            &json!({"tools":[{"type":"web_search_preview"}],"modalities":["text","audio"]}),
            InferenceOperation::Responses,
        );
        assert!(plan.requires_v2);
        assert_eq!(plan.quantities["tool.web_search"], 8);
        assert_eq!(plan.quantities["audio.output_token"], AUDIO_TOKEN_BOUND);

        let plan = resource_request_plan(
            &json!({"input":[{"type":"additional_tools","tools":[{
                "type":"image_generation","action":"generate","size":"1024x1024"
            }]}]}),
            InferenceOperation::Responses,
        );
        assert!(plan.requires_v2);
        assert_eq!(plan.quantities["image.output/1024x1024"], TOOL_CALL_BOUND);
        assert_eq!(
            plan.operations,
            vec![crate::domain::sharing::capabilities::ShareOperation::ImageGenerate]
        );
    }
    #[test]
    fn resource_evidence_is_duplicate_safe() {
        let event = json!({"type":"response.output_item.done","item":{"id":"call-1","type":"web_search_call","status":"completed"}});
        let mut observer = ResourceUsageObserver::default();
        observer.observe(&event);
        observer.observe(&event);
        observer.observe(&json!({"usage":{"server_tool_use":{"web_search_requests":2}}}));
        observer.observe(&json!({"usage":{"server_tool_use":{"web_search_requests":1}}}));
        assert_eq!(observer.usage().unwrap().quantities["tool.web_search"], 2);
    }
    #[test]
    fn dimensions_and_audio_components_are_explicit() {
        let plan = resource_request_plan(
            &json!({"n":2,"size":"1024x1024","quality":"high"}),
            InferenceOperation::ImageGeneration,
        );
        assert_eq!(plan.quantities["image.output/1024x1024/high"], 2);
        assert!(!plan.text_tokens);
        let mut observer = ResourceUsageObserver::default();
        observer.observe(&json!({"usage":{"prompt_tokens_details":{"audio_tokens":100,"cached_tokens_details":{"audio_tokens":40}}}}));
        assert_eq!(
            observer.usage().unwrap().quantities["audio.input_token"],
            60
        );
    }
}
