pub(crate) mod media;
pub(crate) mod prompt;
pub(crate) mod responses;
pub(crate) mod sieve;
pub(crate) mod sse;
pub(crate) mod tool_validation;
pub(crate) mod tools;

use crate::proxy::ProxyError;
use async_stream::{stream, try_stream};
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::time::{Duration, Instant};

pub use media::DeepSeekPreparedImage;
pub use tools::DeepSeekToolCall;

use prompt::{compress_prompt, DEFAULT_PROMPT_WEIGHT_LIMIT};
use sieve::{SieveEvent, StreamSieve};
use sse::{
    DeepSeekDelta, DeepSeekSseDecoder, DeepSeekStreamError, StrictLineBuffer, MAX_STREAM_BYTES,
};
use tools::{parse_tool_calls, prepare_tool_contract, random_nonce, DeepSeekToolContract};

static MESSAGE_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

// DeepSeek can leave HTTP open after FINISHED while sending trailing search citations.
const CITATION_TAIL: Duration = Duration::from_millis(750);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeepSeekReviewedModel {
    pub id: &'static str,
    pub display_name: &'static str,
    pub thinking: bool,
    pub search: bool,
}

/// Reviewed Web catalog. `thinking` and `search` describe what an id supports:
/// `-nothinking` forces thinking off and `-search` forces web search on;
/// otherwise thinking follows the request. Flash and Pro are names kept for
/// client compatibility; the Web upstream serves both with the same model.
const DEEPSEEK_REVIEWED_MODELS: &[DeepSeekReviewedModel] = &[
    DeepSeekReviewedModel {
        id: "deepseek-v4-flash",
        display_name: "DeepSeek V4 Flash",
        thinking: true,
        search: false,
    },
    DeepSeekReviewedModel {
        id: "deepseek-v4-pro",
        display_name: "DeepSeek V4 Pro",
        thinking: true,
        search: false,
    },
    DeepSeekReviewedModel {
        id: "deepseek-v4-pro-nothinking",
        display_name: "DeepSeek V4 Pro (No Thinking)",
        thinking: false,
        search: false,
    },
    DeepSeekReviewedModel {
        id: "deepseek-v4-pro-search",
        display_name: "DeepSeek V4 Pro Search",
        thinking: true,
        search: true,
    },
    DeepSeekReviewedModel {
        id: "deepseek-v4-pro-search-nothinking",
        display_name: "DeepSeek V4 Pro Search (No Thinking)",
        thinking: false,
        search: true,
    },
];

pub fn reviewed_model_catalog() -> &'static [DeepSeekReviewedModel] {
    DEEPSEEK_REVIEWED_MODELS
}

#[derive(Debug, Clone)]
pub struct PreparedDeepSeekRequest {
    /// Conversation text that is stable between turns. Incremental prompts are
    /// computed against this body, never against the per-turn suffix.
    pub prompt: String,
    /// Per-turn instruction appended after the body when the prompt is sent.
    pub prompt_suffix: String,
    pub thinking_enabled: bool,
    pub search_enabled: bool,
    pub images: Vec<DeepSeekPreparedImage>,
    pub(crate) tool_contract: Option<DeepSeekToolContract>,
}

impl PreparedDeepSeekRequest {
    pub fn has_tools(&self) -> bool {
        self.tool_contract.is_some()
    }

    pub fn has_images(&self) -> bool {
        !self.images.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DeepSeekCollectedResponse {
    output_tokens: u32,
    pub response_message_id: Option<i64>,
    pub thinking: String,
    pub content: String,
    pub tool_calls: Vec<DeepSeekToolCall>,
}

#[derive(Clone, Default)]
pub struct DeepSeekReadyTracker(Arc<Mutex<Option<i64>>>);

impl DeepSeekReadyTracker {
    pub fn record(&self, message_id: Option<i64>) {
        if let Some(id) = message_id {
            let mut guard = self
                .0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.is_none() {
                *guard = Some(id);
            }
        }
    }

    pub fn get(&self) -> Option<i64> {
        *self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[derive(Clone, Default)]
pub struct DeepSeekOutputEstimate(Arc<AtomicU64>);

impl DeepSeekOutputEstimate {
    fn observe(&self, delta: &DeepSeekDelta) {
        let text = match delta {
            DeepSeekDelta::Thinking(text) | DeepSeekDelta::Content(text) => text,
            DeepSeekDelta::Ready { .. } => return,
        };
        let chars = text.chars().filter(|c| !c.is_whitespace()).count() as u64;
        self.0.fetch_add(chars, Ordering::Relaxed);
    }

    pub fn tokens(&self) -> u32 {
        self.0.load(Ordering::Relaxed).div_ceil(4) as u32
    }
}

pub fn resolve_model(model: &str) -> Result<String, ProxyError> {
    let model = model.trim();
    let resolved = match model {
        "claude-sonnet-4-5" | "claude-sonnet-4-6" | "claude-sonnet-4-7" | "claude-3-5-sonnet" => {
            "deepseek-v4-flash"
        }
        "claude-opus-4-5" | "claude-opus-4-6" | "claude-opus-4-7" | "claude-3-opus" => {
            "deepseek-v4-pro"
        }
        reviewed
            if DEEPSEEK_REVIEWED_MODELS
                .iter()
                .any(|descriptor| descriptor.id == reviewed) =>
        {
            reviewed
        }
        _ => {
            return Err(ProxyError::bad_request(format!(
                "DeepSeek Web model is not in the reviewed catalog: {model}"
            )))
        }
    };
    Ok(resolved.to_string())
}

pub fn map_model(model: &str) -> String {
    resolve_model(model).unwrap_or_else(|_| "deepseek-v4-flash".to_string())
}

pub(crate) fn conversation_tool_nonce(parts: &[&str]) -> String {
    tools::conversation_nonce(parts)
}

pub fn request_scoped_session_id() -> String {
    format!("request:{}", random_nonce())
}

pub fn prepare_request(
    body: &Value,
    resolved_model: &str,
) -> Result<PreparedDeepSeekRequest, ProxyError> {
    prepare_request_inner(body, resolved_model, Vec::new(), BTreeMap::new(), None)
}

/// `tool_nonce` keeps the tool contract (and so the prompt prefix) stable for
/// one conversation; `None` draws a fresh single-use nonce.
pub async fn prepare_request_with_media(
    body: &Value,
    resolved_model: &str,
    tool_nonce: Option<&str>,
) -> Result<PreparedDeepSeekRequest, ProxyError> {
    prepare_request_with_image_offset(body, resolved_model, tool_nonce, 0).await
}

pub(crate) async fn prepare_request_with_image_offset(
    body: &Value,
    resolved_model: &str,
    tool_nonce: Option<&str>,
    image_offset: usize,
) -> Result<PreparedDeepSeekRequest, ProxyError> {
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| ProxyError::bad_request("messages must be an array"))?;
    if messages.len() > 1_024 {
        return Err(ProxyError::bad_request(
            "DeepSeek message history exceeds 1024 entries",
        ));
    }
    let mut images = Vec::new();
    let mut markers = BTreeMap::<(usize, usize, Option<usize>), String>::new();
    let mut total_image_bytes = 0usize;
    let mut image_index = image_offset;

    for (msg_idx, message) in messages.iter().enumerate() {
        if message.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let Some(items) = message.get("content").and_then(Value::as_array) else {
            continue;
        };
        for (item_idx, item) in items.iter().enumerate() {
            match item.get("type").and_then(Value::as_str) {
                Some("image") => {
                    image_index += 1;
                    let prepared = media::resolve_claude_image_block(
                        item,
                        image_index,
                        &mut total_image_bytes,
                    )
                    .await?;
                    markers.insert((msg_idx, item_idx, None), prepared.marker.clone());
                    images.push(prepared);
                }
                Some("tool_result") => {
                    if let Some(nested) = item.get("content").and_then(Value::as_array) {
                        for (sub_idx, sub_item) in nested.iter().enumerate() {
                            if sub_item.get("type").and_then(Value::as_str) == Some("image") {
                                image_index += 1;
                                let prepared = media::resolve_claude_image_block(
                                    sub_item,
                                    image_index,
                                    &mut total_image_bytes,
                                )
                                .await?;
                                markers.insert(
                                    (msg_idx, item_idx, Some(sub_idx)),
                                    prepared.marker.clone(),
                                );
                                images.push(prepared);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if images.iter().map(|image| image.pixels).sum::<u64>() > 32_000_000 {
        return Err(ProxyError::bad_request(
            "DeepSeek image pixel budget exceeded",
        ));
    }
    prepare_request_inner(body, resolved_model, images, markers, tool_nonce)
}

fn prepare_request_inner(
    body: &Value,
    resolved_model: &str,
    images: Vec<DeepSeekPreparedImage>,
    image_markers: BTreeMap<(usize, usize, Option<usize>), String>,
    tool_nonce: Option<&str>,
) -> Result<PreparedDeepSeekRequest, ProxyError> {
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| ProxyError::bad_request("messages must be an array"))?;
    if messages.len() > 1_024 {
        return Err(ProxyError::bad_request(
            "DeepSeek message history exceeds 1024 entries",
        ));
    }
    let (tool_prompt, tool_contract, web_search_tool) =
        prepare_tool_contract(body.get("tools"), body.get("tool_choice"), tool_nonce)?;
    let mut system_parts = Vec::new();
    if let Some(system) = body.get("system") {
        let text = text_from_content(system);
        if !text.trim().is_empty() {
            system_parts.push(text.trim().to_string());
        }
    }
    if let Some(tool_prompt) = tool_prompt {
        system_parts.push(tool_prompt);
    }

    let mut transcript = Vec::new();
    let mut tool_names = BTreeMap::<String, String>::new();
    for (msg_idx, message) in messages.iter().enumerate() {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        let content = message.get("content").unwrap_or(&Value::Null);
        match role {
            "user" => {
                for (item_idx, item) in content_items(content, msg_idx, &image_markers)
                    .into_iter()
                    .enumerate()
                {
                    let _ = item_idx;
                    match item {
                        ContentItem::Text(text) if !text.trim().is_empty() => {
                            transcript.push(format!("User: {}", text.trim()));
                        }
                        ContentItem::ToolResult { id, content } => {
                            let name = tool_names.get(&id).map(String::as_str).unwrap_or("tool");
                            transcript.push(format!("Tool result ({name}): {}", content.trim()));
                        }
                        _ => {}
                    }
                }
            }
            "assistant" => {
                let mut parts = Vec::new();
                let mut calls = Vec::new();
                for item in content_items(content, msg_idx, &image_markers) {
                    match item {
                        ContentItem::Text(text) | ContentItem::Thinking(text)
                            if !text.trim().is_empty() =>
                        {
                            parts.push(text.trim().to_string());
                        }
                        ContentItem::ToolUse { id, name, input } => {
                            tool_names.insert(id, name.clone());
                            calls.push((name, input));
                        }
                        _ => {}
                    }
                }
                if !calls.is_empty() {
                    parts.push(tools::format_dsml_tool_calls(
                        &calls,
                        tool_contract
                            .as_ref()
                            .map(|contract| contract.nonce.as_str()),
                    ));
                }
                if !parts.is_empty() {
                    transcript.push(format!("Assistant: {}", parts.join("\n")));
                }
            }
            _ => {}
        }
    }
    let mut prompt_parts = Vec::new();
    if !system_parts.is_empty() {
        prompt_parts.push(format!(
            "<system>\n{}\n</system>",
            system_parts.join("\n\n")
        ));
    }
    if !transcript.is_empty() {
        prompt_parts.push(transcript.join("\n\n"));
    }
    let prompt = prompt_parts.join("\n\n");
    if prompt.trim().is_empty() {
        return Err(ProxyError::bad_request("text prompt is empty"));
    }
    // The trailer depends on the latest turn only. Keeping it out of the body
    // lets the next turn extend this body as an exact prefix.
    let prompt_suffix = if transcript
        .last()
        .is_some_and(|line| line.starts_with("Tool result"))
    {
        "\n\nContinue from the tool results above. Do not repeat a successful tool call."
            .to_string()
    } else {
        String::new()
    };
    let explicit_thinking = body
        .get("thinking")
        .and_then(Value::as_object)
        .and_then(|thinking| thinking.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| matches!(kind, "enabled" | "adaptive"));
    let nothinking = resolved_model.contains("nothinking");
    let thinking_enabled = !nothinking
        && (explicit_thinking
            || resolved_model.contains("reason")
            || resolved_model.contains("thinking"));
    let search_enabled = resolved_model.contains("search") || web_search_tool;
    Ok(PreparedDeepSeekRequest {
        prompt,
        prompt_suffix,
        thinking_enabled,
        search_enabled,
        images,
        tool_contract,
    })
}

pub fn build_prompt(body: &Value) -> Result<String, ProxyError> {
    let prepared = prepare_request(body, "deepseek-v4-flash")?;
    Ok(compress_prompt(
        &format!("{}{}", prepared.prompt, prepared.prompt_suffix),
        DEFAULT_PROMPT_WEIGHT_LIMIT,
    ))
}

pub fn estimate_billable_user_input_tokens(body: &Value) -> u32 {
    let Some(messages) = body.get("messages").and_then(Value::as_array) else {
        return 0;
    };
    messages
        .iter()
        .rev()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .map(|message| text_from_content(message.get("content").unwrap_or(&Value::Null)))
        .find(|text| !text.trim().is_empty())
        .map(|text| estimate_tokens(&text))
        .unwrap_or(0)
}

pub fn estimate_tokens(text: &str) -> u32 {
    let chars = text
        .chars()
        .filter(|character| !character.is_whitespace())
        .count() as u32;
    if chars == 0 {
        0
    } else {
        chars.div_ceil(4).max(1)
    }
}

fn stream_error_to_proxy_error(error: DeepSeekStreamError) -> ProxyError {
    match error {
        DeepSeekStreamError::CredentialInvalid => {
            ProxyError::deepseek_credential_invalid("completion", "40003")
        }
        DeepSeekStreamError::UserMuted {
            mute_until,
            message,
        } => {
            let now_secs = chrono::Utc::now().timestamp();
            let retry_after = mute_until
                .map(|until| until.saturating_sub(now_secs).max(60) as u64)
                .unwrap_or(300);
            ProxyError::rate_limited(format!("DeepSeek account is muted: {message}"), retry_after)
        }
        DeepSeekStreamError::RateLimited(message) => {
            ProxyError::rate_limited(format!("DeepSeek upstream rate limited: {message}"), 30)
        }
        DeepSeekStreamError::ToastError {
            finish_reason,
            message,
        } => ProxyError::bad_gateway(format!(
            "DeepSeek upstream toast error ({finish_reason}): {message}"
        )),
        DeepSeekStreamError::Protocol(message) => ProxyError::bad_gateway(message),
    }
}

fn response_deltas<S>(
    upstream: S,
    thinking_expected: bool,
    estimate: DeepSeekOutputEstimate,
    ready_tracker: DeepSeekReadyTracker,
) -> impl Stream<Item = Result<DeepSeekDelta, DeepSeekStreamError>> + Send
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send,
{
    try_stream! {
        tokio::pin!(upstream);
        let mut decoder = DeepSeekSseDecoder::new(thinking_expected);
        let mut line_buffer = StrictLineBuffer::default();
        let mut received = 0usize;
        let mut deadline = None;
        loop {
            let item = match deadline {
                None => upstream.next().await,
                Some(end) => tokio::select! {
                    biased;
                    _ = tokio::time::sleep_until(end) => break,
                    item = upstream.next() => item,
                },
            };
            let eof = item.is_none();
            let lines = if let Some(chunk) = item {
                let bytes = chunk.map_err(|e| DeepSeekStreamError::Protocol(format!("DeepSeek upstream stream failed: {}",e.without_url())))?;
                received = received.saturating_add(bytes.len());
                if received > MAX_STREAM_BYTES {
                    Err(DeepSeekStreamError::Protocol("DeepSeek stream exceeds 64 MiB".to_string()))?;
                }
                line_buffer.push(&bytes).map_err(DeepSeekStreamError::Protocol)?
            } else {
                std::mem::take(&mut line_buffer)
                    .finish()
                    .map_err(DeepSeekStreamError::Protocol)?
                    .into_iter()
                    .collect()
            };
            for line in lines {
                let deltas = decoder.consume_line(&line)?;
                if deadline.is_none() && (decoder.finished_marker || decoder.done_marker) {
                    deadline = Some(Instant::now() + CITATION_TAIL);
                }
                for delta in deltas {
                    if let DeepSeekDelta::Ready { response_message_id } = delta {
                        ready_tracker.record(response_message_id);
                    }
                    estimate.observe(&delta);
                    yield delta;
                }
            }
            if eof { break; }
        }
        if decoder.response_message_id.is_some() {
            ready_tracker.record(decoder.response_message_id);
        }
        let has_content = decoder.content_started;
        let citations = decoder.finish()?;
        if !citations.is_empty() {
            let delta = DeepSeekDelta::Content(if has_content { format!("\n\n{citations}") } else { citations });
            estimate.observe(&delta);
            yield delta;
        }
    }
}

pub async fn collect_deepseek_response<S>(
    upstream: S,
    thinking_expected: bool,
    estimate: DeepSeekOutputEstimate,
) -> Result<DeepSeekCollectedResponse, ProxyError>
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send,
{
    let ready = DeepSeekReadyTracker::default();
    let deltas = response_deltas(upstream, thinking_expected, estimate.clone(), ready.clone());
    collect_delta_stream(deltas, &estimate, &ready).await
}

/// Decoded DeepSeek output that can be inspected before it is projected.
pub(crate) type DeepSeekDeltaStream =
    futures_util::stream::BoxStream<'static, Result<DeepSeekDelta, DeepSeekStreamError>>;

pub(crate) fn deepseek_delta_stream<S>(
    upstream: S,
    thinking_expected: bool,
    estimate: DeepSeekOutputEstimate,
    ready_tracker: DeepSeekReadyTracker,
) -> DeepSeekDeltaStream
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
{
    response_deltas(upstream, thinking_expected, estimate, ready_tracker).boxed()
}

pub(crate) enum DeepSeekFirstOutput {
    /// The stream produced thinking, content or an error; nothing was consumed.
    Output(DeepSeekDeltaStream),
    /// A well-formed terminal arrived without any thinking or content.
    Empty,
}

/// Waits for the first output-bearing delta. Only an upstream that completes
/// cleanly with no output is reported as empty; truncation and protocol errors
/// are replayed to the caller unchanged.
pub(crate) async fn await_first_output(mut deltas: DeepSeekDeltaStream) -> DeepSeekFirstOutput {
    let mut buffered = Vec::new();
    loop {
        match deltas.next().await {
            None => return DeepSeekFirstOutput::Empty,
            Some(Ok(delta @ DeepSeekDelta::Ready { .. })) => buffered.push(Ok(delta)),
            Some(item) => {
                buffered.push(item);
                break;
            }
        }
    }
    DeepSeekFirstOutput::Output(futures_util::stream::iter(buffered).chain(deltas).boxed())
}

pub(crate) async fn collect_delta_stream<D>(
    deltas: D,
    estimate: &DeepSeekOutputEstimate,
    ready: &DeepSeekReadyTracker,
) -> Result<DeepSeekCollectedResponse, ProxyError>
where
    D: Stream<Item = Result<DeepSeekDelta, DeepSeekStreamError>>,
{
    tokio::pin!(deltas);
    let mut output = DeepSeekCollectedResponse::default();
    while let Some(delta) = deltas.next().await {
        append_delta(&mut output, delta.map_err(stream_error_to_proxy_error)?);
    }
    if output.response_message_id.is_none() {
        output.response_message_id = ready.get();
    }
    output.output_tokens = estimate.tokens();
    Ok(output)
}

pub fn finalize_collected_response(
    mut collected: DeepSeekCollectedResponse,
    prepared: &PreparedDeepSeekRequest,
) -> Result<DeepSeekCollectedResponse, ProxyError> {
    if let Some(contract) = prepared.tool_contract.as_ref() {
        let (content, calls) = parse_tool_calls(&collected.content, contract)?;
        contract.validate_end(calls.len())?;
        collected.content = content;
        collected.tool_calls = calls;
    }
    Ok(collected)
}

pub fn claude_message_json(
    collected: &DeepSeekCollectedResponse,
    model: &str,
    input_tokens: u32,
) -> Value {
    let mut content = Vec::new();
    if !collected.thinking.is_empty() {
        content.push(json!({"type":"thinking","thinking":collected.thinking}));
    }
    if !collected.content.is_empty() || collected.tool_calls.is_empty() {
        content.push(json!({"type":"text","text":collected.content}));
    }
    for call in &collected.tool_calls {
        content.push(json!({
            "type":"tool_use",
            "id":call.id,
            "name":call.name,
            "input":call.arguments
        }));
    }
    let output_tokens = collected.output_tokens;
    json!({
        "id": next_message_id(),
        "type": "message",
        "role": "assistant",
        "content": content,
        "model": model,
        "stop_reason": if collected.tool_calls.is_empty() {"end_turn"} else {"tool_use"},
        "stop_sequence": null,
        "usage": {"input_tokens": input_tokens, "output_tokens": output_tokens}
    })
}

pub fn collected_response_to_claude_sse(
    collected: &DeepSeekCollectedResponse,
    response_model: &str,
    input_tokens: u32,
) -> Vec<Bytes> {
    let mut output = vec![message_start(response_model, input_tokens)];
    let mut index = 0usize;
    if !collected.thinking.is_empty() {
        output.push(sse_event(
            "content_block_start",
            &json!({
                "type":"content_block_start","index":index,
                "content_block":{"type":"thinking","thinking":""}
            }),
        ));
        output.push(sse_event(
            "content_block_delta",
            &json!({
                "type":"content_block_delta","index":index,
                "delta":{"type":"thinking_delta","thinking":collected.thinking}
            }),
        ));
        output.push(content_block_stop(index));
        index += 1;
    }
    if !collected.content.is_empty() || collected.tool_calls.is_empty() {
        output.push(text_block_start(index));
        if !collected.content.is_empty() {
            output.push(text_delta(index, &collected.content));
        }
        output.push(content_block_stop(index));
        index += 1;
    }
    for call in &collected.tool_calls {
        output.extend(tool_use_block_events(index, call));
        index += 1;
    }
    let output_tokens = collected.output_tokens;
    output.extend(terminal_events(
        if collected.tool_calls.is_empty() {
            "end_turn"
        } else {
            "tool_use"
        },
        output_tokens,
    ));
    output
}

pub fn deepseek_bytes_stream_to_claude_sse<S>(
    upstream: S,
    response_model: String,
    input_tokens: u32,
    thinking_expected: bool,
    estimate: DeepSeekOutputEstimate,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
{
    deepseek_bytes_stream_to_claude_sse_with_tools(
        upstream,
        response_model,
        input_tokens,
        thinking_expected,
        None,
        estimate,
        DeepSeekReadyTracker::default(),
    )
}

pub(crate) fn deepseek_bytes_stream_to_claude_sse_with_tools<S>(
    upstream: S,
    response_model: String,
    input_tokens: u32,
    thinking_expected: bool,
    tool_contract: Option<DeepSeekToolContract>,
    estimate: DeepSeekOutputEstimate,
    ready_tracker: DeepSeekReadyTracker,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send
where
    S: Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static,
{
    let deltas =
        deepseek_delta_stream(upstream, thinking_expected, estimate.clone(), ready_tracker);
    deepseek_deltas_to_claude_sse(
        deltas,
        response_model,
        input_tokens,
        tool_contract,
        estimate,
    )
}

pub(crate) fn deepseek_deltas_to_claude_sse(
    deltas: DeepSeekDeltaStream,
    response_model: String,
    input_tokens: u32,
    tool_contract: Option<DeepSeekToolContract>,
    estimate: DeepSeekOutputEstimate,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send {
    stream! {
        yield Ok(message_start(&response_model, input_tokens));
        let mut thinking_index = None;
        let mut content_index: Option<usize> = None;
        let mut thinking_open = false;
        let mut content_open = false;
        let mut next_index = 0usize;
        let mut saw_tool_calls = false;
        let mut sieve = tool_contract.map(StreamSieve::new);
        let mut deltas = deltas;
        while let Some(item) = deltas.next().await {
            let delta = match item {
                Ok(delta) => delta,
                Err(error) => { yield Err(std::io::Error::other(error.to_string())); return; }
            };
            match delta {
                DeepSeekDelta::Ready { .. } => {}
                DeepSeekDelta::Thinking(text) => {
                    let was_none = thinking_index.is_none();
                    let index = *thinking_index.get_or_insert_with(|| {
                        let index = next_index;
                        next_index += 1;
                        index
                    });
                    if was_none {
                        yield Ok(sse_event("content_block_start", &json!({
                            "type":"content_block_start","index":index,
                            "content_block":{"type":"thinking","thinking":""}
                        })));
                        thinking_open = true;
                    }
                    yield Ok(sse_event("content_block_delta", &json!({
                        "type":"content_block_delta","index":index,
                        "delta":{"type":"thinking_delta","thinking":text}
                    })));
                }
                DeepSeekDelta::Content(text) => {
                    let events = if let Some(sieve) = sieve.as_mut() {
                        match sieve.feed(&text) {
                            Ok(events) => events,
                            Err(error) => {
                                yield Err(std::io::Error::other(error.message));
                                return;
                            }
                        }
                    } else {
                        vec![SieveEvent::Text(text)]
                    };
                    for event in events {
                        match event {
                            SieveEvent::Text(piece) if !piece.is_empty() => {
                                if thinking_open {
                                    yield Ok(content_block_stop(thinking_index.expect("thinking index exists while open")));
                                    thinking_open = false;
                                }
                                let index = match content_index {
                                    Some(idx) if content_open => idx,
                                    _ => {
                                        let idx = next_index;
                                        next_index += 1;
                                        content_index = Some(idx);
                                        content_open = true;
                                        yield Ok(text_block_start(idx));
                                        idx
                                    }
                                };
                                yield Ok(text_delta(index, &piece));
                            }
                            SieveEvent::Text(_) => {}
                            SieveEvent::ToolCalls(calls) => {
                                if thinking_open {
                                    yield Ok(content_block_stop(thinking_index.expect("thinking index exists while open")));
                                    thinking_open = false;
                                }
                                if content_open {
                                    yield Ok(content_block_stop(content_index.expect("content index exists while open")));
                                    content_open = false;
                                }
                                for call in calls {
                                    saw_tool_calls = true;
                                    let idx = next_index;
                                    next_index += 1;
                                    for frame in tool_use_block_events(idx, &call) {
                                        yield Ok(frame);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(sieve) = sieve.as_mut() {
            let tail_events = match sieve.flush() {
                Ok(events) => events,
                Err(error) => {
                    yield Err(std::io::Error::other(error.message));
                    return;
                }
            };
            for event in tail_events {
                match event {
                    SieveEvent::Text(piece) if !piece.is_empty() => {
                        if thinking_open {
                            yield Ok(content_block_stop(thinking_index.expect("thinking index exists while open")));
                            thinking_open = false;
                        }
                        let index = match content_index {
                            Some(idx) if content_open => idx,
                            _ => {
                                let idx = next_index;
                                next_index += 1;
                                content_index = Some(idx);
                                content_open = true;
                                yield Ok(text_block_start(idx));
                                idx
                            }
                        };
                        yield Ok(text_delta(index, &piece));
                    }
                    SieveEvent::Text(_) => {}
                    SieveEvent::ToolCalls(calls) => {
                        if thinking_open {
                            yield Ok(content_block_stop(thinking_index.expect("thinking index exists while open")));
                            thinking_open = false;
                        }
                        if content_open {
                            yield Ok(content_block_stop(content_index.expect("content index exists while open")));
                            content_open = false;
                        }
                        for call in calls {
                            saw_tool_calls = true;
                            let idx = next_index;
                            next_index += 1;
                            for frame in tool_use_block_events(idx, &call) {
                                yield Ok(frame);
                            }
                        }
                    }
                }
            }
        }
        if thinking_open { yield Ok(content_block_stop(thinking_index.expect("thinking index exists while open"))); }
        if content_open { yield Ok(content_block_stop(content_index.expect("content index exists while open"))); }
        if thinking_index.is_none() && content_index.is_none() && !saw_tool_calls {
            yield Ok(text_block_start(0));
            yield Ok(content_block_stop(0));
        }
        let stop_reason = if saw_tool_calls { "tool_use" } else { "end_turn" };
        for event in terminal_events(stop_reason, estimate.tokens()) {
            yield Ok(event);
        }
    }
}

fn tool_use_block_events(index: usize, call: &DeepSeekToolCall) -> [Bytes; 3] {
    [
        sse_event(
            "content_block_start",
            &json!({
                "type":"content_block_start","index":index,
                "content_block":{"type":"tool_use","id":call.id,"name":call.name,"input":{}}
            }),
        ),
        sse_event(
            "content_block_delta",
            &json!({
                "type":"content_block_delta","index":index,
                "delta":{"type":"input_json_delta","partial_json":call.arguments.to_string()}
            }),
        ),
        content_block_stop(index),
    ]
}

fn append_delta(output: &mut DeepSeekCollectedResponse, delta: DeepSeekDelta) {
    match delta {
        DeepSeekDelta::Ready {
            response_message_id,
        } => {
            if output.response_message_id.is_none() {
                output.response_message_id = response_message_id;
            }
        }
        DeepSeekDelta::Thinking(text) => output.thinking.push_str(&text),
        DeepSeekDelta::Content(text) => output.content.push_str(&text),
    }
}

fn message_start(model: &str, input_tokens: u32) -> Bytes {
    sse_event(
        "message_start",
        &json!({
            "type":"message_start",
            "message":{
                "id":next_message_id(),"type":"message","role":"assistant","content":[],
                "model":model,"stop_reason":null,"stop_sequence":null,
                "usage":{"input_tokens":input_tokens,"output_tokens":0}
            }
        }),
    )
}

fn text_block_start(index: usize) -> Bytes {
    sse_event(
        "content_block_start",
        &json!({
            "type":"content_block_start","index":index,
            "content_block":{"type":"text","text":""}
        }),
    )
}

fn text_delta(index: usize, text: &str) -> Bytes {
    sse_event(
        "content_block_delta",
        &json!({
            "type":"content_block_delta","index":index,
            "delta":{"type":"text_delta","text":text}
        }),
    )
}

fn content_block_stop(index: usize) -> Bytes {
    sse_event(
        "content_block_stop",
        &json!({"type":"content_block_stop","index":index}),
    )
}

fn terminal_events(stop_reason: &str, output_tokens: u32) -> [Bytes; 2] {
    [
        sse_event(
            "message_delta",
            &json!({
                "type":"message_delta","delta":{"stop_reason":stop_reason,"stop_sequence":null},
                "usage":{"output_tokens":output_tokens}
            }),
        ),
        sse_event("message_stop", &json!({"type":"message_stop"})),
    ]
}

fn sse_event(event: &str, data: &Value) -> Bytes {
    Bytes::from(format!("event: {event}\ndata: {data}\n\n"))
}

fn next_message_id() -> String {
    let counter = MESSAGE_ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("msg_deepseek_{counter}")
}

enum ContentItem {
    Text(String),
    Thinking(String),
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        content: String,
    },
}

fn content_items(
    content: &Value,
    msg_idx: usize,
    image_markers: &BTreeMap<(usize, usize, Option<usize>), String>,
) -> Vec<ContentItem> {
    match content {
        Value::String(text) => vec![ContentItem::Text(text.clone())],
        Value::Array(items) => items
            .iter()
            .enumerate()
            .filter_map(
                |(item_idx, item)| match item.get("type").and_then(Value::as_str) {
                    Some("text") => item
                        .get("text")
                        .and_then(Value::as_str)
                        .map(|text| ContentItem::Text(text.to_string())),
                    Some("image") => image_markers
                        .get(&(msg_idx, item_idx, None))
                        .map(|marker| ContentItem::Text(marker.clone())),
                    Some("thinking") => item
                        .get("thinking")
                        .and_then(Value::as_str)
                        .map(|text| ContentItem::Thinking(text.to_string())),
                    Some("tool_use") => Some(ContentItem::ToolUse {
                        id: item.get("id")?.as_str()?.to_string(),
                        name: item.get("name")?.as_str()?.to_string(),
                        input: item.get("input").filter(|input| input.is_object())?.clone(),
                    }),
                    Some("tool_result") => {
                        let result_content = tool_result_text(
                            item.get("content").unwrap_or(&Value::Null),
                            msg_idx,
                            item_idx,
                            image_markers,
                        );
                        Some(ContentItem::ToolResult {
                            id: item.get("tool_use_id")?.as_str()?.to_string(),
                            content: result_content,
                        })
                    }
                    _ => None,
                },
            )
            .collect(),
        _ => Vec::new(),
    }
}

fn tool_result_text(
    content: &Value,
    msg_idx: usize,
    item_idx: usize,
    image_markers: &BTreeMap<(usize, usize, Option<usize>), String>,
) -> String {
    match content {
        Value::Array(items) => items
            .iter()
            .enumerate()
            .filter_map(
                |(sub_idx, item)| match item.get("type").and_then(Value::as_str) {
                    Some("text") => item.get("text").and_then(Value::as_str).map(str::to_string),
                    Some("image") => image_markers
                        .get(&(msg_idx, item_idx, Some(sub_idx)))
                        .cloned(),
                    _ => None,
                },
            )
            .collect::<Vec<_>>()
            .join("\n"),
        other => text_from_content(other),
    }
}

fn text_from_content(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| match item.get("type").and_then(Value::as_str) {
                Some("text") => item.get("text").and_then(Value::as_str),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;
    use std::collections::BTreeSet;

    fn parse_claude_sse(text: &str) -> Vec<(String, Value)> {
        text.split("\n\n")
            .filter_map(|frame| {
                let mut event = None;
                let mut data = None;
                for line in frame.lines() {
                    if let Some(value) = line.strip_prefix("event: ") {
                        event = Some(value.to_string());
                    } else if let Some(value) = line.strip_prefix("data: ") {
                        data = serde_json::from_str(value).ok();
                    }
                }
                event.zip(data)
            })
            .collect()
    }

    #[test]
    fn model_resolution_is_reviewed_and_fail_closed() {
        assert_eq!(resolve_model("claude-opus-4-7").unwrap(), "deepseek-v4-pro");
        assert_eq!(
            resolve_model("claude-sonnet-4-7").unwrap(),
            "deepseek-v4-flash"
        );
        assert!(resolve_model("deepseek-future-unreviewed").is_err());
    }

    #[test]
    fn prompt_replays_tool_results_and_binds_tool_nonce() {
        let body = json!({
            "thinking":{"type":"enabled"},
            "tools":[{"name":"read_file","description":"read","input_schema":{"type":"object","properties":{"path":{"type":"string"}}}}],
            "messages":[
                {"role":"user","content":"inspect"},
                {"role":"assistant","content":[{"type":"tool_use","id":"call-a","name":"read_file","input":{"path":"a"}}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"call-a","content":"contents"}]}
            ]
        });
        let prepared = prepare_request(&body, "deepseek-v4-pro").unwrap();
        assert!(prepared.thinking_enabled);
        assert!(prepared.has_tools());
        assert!(prepared
            .prompt
            .contains("Tool result (read_file): contents"));
        assert!(prepared.prompt.contains("nonce=\""));
    }

    #[tokio::test]
    async fn conversation_prompt_body_is_a_prefix_across_tool_turns() {
        let tools = json!([{"name":"read_file","input_schema":{"type":"object"}}]);
        let first = json!({
            "tools": tools,
            "system": "be brief",
            "messages":[{"role":"user","content":"inspect"}]
        });
        let second = json!({
            "tools": tools,
            "system": "be brief",
            "messages":[
                {"role":"user","content":"inspect"},
                {"role":"assistant","content":[
                    {"type":"text","text":"checking"},
                    {"type":"tool_use","id":"call-a","name":"read_file","input":{"path":"a"}}
                ]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"call-a","content":"contents"}]}
            ]
        });
        let a = prepare_request_with_media(&first, "deepseek-v4-pro", Some("n1"))
            .await
            .unwrap();
        let b = prepare_request_with_media(&second, "deepseek-v4-pro", Some("n1"))
            .await
            .unwrap();
        assert!(a.prompt_suffix.is_empty());
        assert!(
            b.prompt.starts_with(&a.prompt),
            "{}\n---\n{}",
            a.prompt,
            b.prompt
        );
        assert!(b.prompt.contains("<|DSML|tool_calls nonce=\"n1\">"));
        assert!(!b.prompt.contains("<tool>"));
        assert!(b.prompt_suffix.contains("Continue from the tool results"));
        // Without a conversation nonce each request draws its own contract.
        let c = prepare_request_with_media(&first, "deepseek-v4-pro", None)
            .await
            .unwrap();
        let d = prepare_request_with_media(&first, "deepseek-v4-pro", None)
            .await
            .unwrap();
        assert_ne!(c.prompt, d.prompt);
    }

    #[tokio::test]
    async fn first_output_peek_reports_only_clean_empty_terminals() {
        let peek = |fixture: &'static str| async move {
            await_first_output(deepseek_delta_stream(
                stream::iter(vec![Ok::<_, reqwest::Error>(Bytes::from_static(
                    fixture.as_bytes(),
                ))]),
                false,
                Default::default(),
                Default::default(),
            ))
            .await
        };
        assert!(matches!(
            peek("event: ready\ndata: {\"response_message_id\":2}\n\ndata: {\"p\":\"response/status\",\"v\":\"FINISHED\"}\n").await,
            DeepSeekFirstOutput::Empty
        ));
        // Truncation is an error to replay, not an empty answer to retry.
        let DeepSeekFirstOutput::Output(mut truncated) =
            peek("event: ready\ndata: {\"response_message_id\":2}\n\n").await
        else {
            panic!("truncation must not be retried as empty");
        };
        assert!(matches!(
            truncated.next().await,
            Some(Ok(DeepSeekDelta::Ready { .. }))
        ));
        assert!(matches!(truncated.next().await, Some(Err(_))));
        let DeepSeekFirstOutput::Output(answer) = peek(concat!(
            "data: {\"p\":\"response/content\",\"v\":\"hi\"}\n",
            "data: {\"p\":\"response/status\",\"v\":\"FINISHED\"}\n"
        ))
        .await
        else {
            panic!("content must be replayed");
        };
        let collected = collect_delta_stream(answer, &Default::default(), &Default::default())
            .await
            .unwrap();
        assert_eq!(collected.content, "hi");
    }

    #[tokio::test]
    async fn strict_stream_preserves_thinking_content_and_search_citations() {
        let fixture = concat!(
            "data: {\"p\":\"response/fragments\",\"v\":[{\"type\":\"THINK\",\"content\":\"why\"}]}\n",
            "data: {\"p\":\"response/fragments\",\"v\":[{\"type\":\"RESPONSE\",\"content\":\"answer\"}]}\n",
            "data: {\"p\":\"response/status\",\"v\":\"FINISHED\"}\n",
            "data: {\"p\":\"response/search_results\",\"v\":[{\"cite_index\":1,\"title\":\"Source\",\"url\":\"https://example.com/a\"}]}\n",
        );
        let result = collect_deepseek_response(
            stream::iter(vec![Ok::<_, reqwest::Error>(Bytes::from_static(
                fixture.as_bytes(),
            ))]),
            true,
            Default::default(),
        )
        .await
        .unwrap();
        assert_eq!(result.thinking, "why");
        assert!(result.content.starts_with("answer"));
        assert!(result
            .content
            .contains("[1]: [Source](https://example.com/a)"));
    }

    #[tokio::test]
    async fn strict_stream_rejects_malformed_truncated_duplicate_and_post_terminal_data() {
        for fixture in [
            "data: not-json\n",
            "data: {\"p\":\"response/content\",\"v\":\"partial\"}\n",
            concat!(
                "data: {\"p\":\"response/status\",\"v\":\"FINISHED\"}\n",
                "data: {\"p\":\"response/status\",\"v\":\"FINISHED\"}\n"
            ),
            concat!(
                "data: [DONE]\n",
                "data: {\"p\":\"response/content\",\"v\":\"late\"}\n"
            ),
        ] {
            let result = collect_deepseek_response(
                stream::iter(vec![Ok::<_, reqwest::Error>(Bytes::copy_from_slice(
                    fixture.as_bytes(),
                ))]),
                false,
                Default::default(),
            )
            .await;
            assert!(result.is_err(), "fixture unexpectedly passed: {fixture}");
        }
    }

    #[tokio::test]
    async fn claude_stream_closes_thinking_before_text_and_never_terminates_truncation() {
        let complete = concat!(
            "data: {\"p\":\"response/fragments\",\"v\":[{\"type\":\"THINK\",\"content\":\"why\"}]}\n",
            "data: {\"p\":\"response/fragments\",\"v\":[{\"type\":\"RESPONSE\",\"content\":\"answer\"}]}\n",
            "data: {\"p\":\"response/status\",\"v\":\"FINISHED\"}\n"
        );
        let output = deepseek_bytes_stream_to_claude_sse(
            stream::iter(vec![Ok::<_, reqwest::Error>(Bytes::from_static(
                complete.as_bytes(),
            ))]),
            "deepseek-v4-pro".to_string(),
            3,
            true,
            Default::default(),
        );
        tokio::pin!(output);
        let mut chunks = Vec::new();
        while let Some(chunk) = output.next().await {
            chunks.push(chunk.unwrap());
        }
        let text = String::from_utf8(chunks.concat()).unwrap();
        let events = parse_claude_sse(&text);
        let thinking_stop = events
            .iter()
            .position(|(event, data)| event == "content_block_stop" && data["index"] == 0)
            .unwrap();
        let text_start = events
            .iter()
            .position(|(event, data)| {
                event == "content_block_start"
                    && data["index"] == 1
                    && data["content_block"]["type"] == "text"
            })
            .unwrap();
        assert!(thinking_stop < text_start);
        assert!(events.iter().any(|(event, _)| event == "message_stop"));

        let truncated = "data: {\"p\":\"response/content\",\"v\":\"partial\"}\n";
        let output = deepseek_bytes_stream_to_claude_sse(
            stream::iter(vec![Ok::<_, reqwest::Error>(Bytes::from_static(
                truncated.as_bytes(),
            ))]),
            "deepseek-v4-flash".to_string(),
            1,
            false,
            Default::default(),
        );
        tokio::pin!(output);
        let mut saw_error = false;
        let mut merged = Vec::new();
        while let Some(chunk) = output.next().await {
            match chunk {
                Ok(chunk) => merged.extend_from_slice(&chunk),
                Err(_) => saw_error = true,
            }
        }
        assert!(saw_error);
        assert!(!String::from_utf8_lossy(&merged).contains("event: message_stop"));
    }

    #[test]
    fn canonical_tool_reply_requires_nonce_allowlist_and_object_arguments() {
        let contract = DeepSeekToolContract {
            nonce: "nonce-a".to_string(),
            allowed_names: BTreeSet::from(["read_file".to_string()]),
            ..Default::default()
        };
        let (content, calls) = parse_tool_calls(
            "before<tool>{\"name\":\"read_file\",\"arguments\":{\"path\":\"a\"},\"_nonce\":\"nonce-a\"}</tool>after",
            &contract,
        )
        .unwrap();
        assert_eq!(content, "beforeafter");
        assert_eq!(calls[0].name, "read_file");
        assert!(parse_tool_calls(
            "<tool>{\"name\":\"read_file\",\"arguments\":{},\"_nonce\":\"wrong\"}</tool>",
            &contract
        )
        .is_err());
    }

    #[tokio::test]
    async fn claude_stream_with_tools_streams_prose_and_dsml_tool_use_in_order() {
        let contract = DeepSeekToolContract {
            nonce: "nonce-stream".to_string(),
            allowed_names: BTreeSet::from(["read_file".to_string()]),
            ..Default::default()
        };
        let fixture = concat!(
            "event: ready\n",
            "data: {\"response_message_id\": 77}\n\n",
            "data: {\"p\":\"response/fragments\",\"v\":[{\"type\":\"RESPONSE\",\"content\":\"Let me check. \"}]}\n",
            "data: {\"v\":\"<|DSML|tool_calls nonce=\\\"nonce-stream\\\"><|DSML|invoke name=\\\"read_file\\\"><|DSML|parameter name=\\\"path\\\" string=\\\"true\\\">a.rs</|DSML|parameter></|DSML|invoke></|DSML|tool_calls>\"}\n",
            "data: {\"p\":\"response/status\",\"v\":\"FINISHED\"}\n"
        );
        let ready = DeepSeekReadyTracker::default();
        let output = deepseek_bytes_stream_to_claude_sse_with_tools(
            stream::iter(vec![Ok::<_, reqwest::Error>(Bytes::from_static(
                fixture.as_bytes(),
            ))]),
            "deepseek-v4-pro".to_string(),
            5,
            false,
            Some(contract),
            Default::default(),
            ready.clone(),
        );
        tokio::pin!(output);
        let mut chunks = Vec::new();
        while let Some(chunk) = output.next().await {
            chunks.push(chunk.unwrap());
        }
        assert_eq!(ready.get(), Some(77));
        let text = String::from_utf8(chunks.concat()).unwrap();
        let events = parse_claude_sse(&text);
        assert!(events.iter().any(|(e, d)| {
            e == "content_block_delta" && d["delta"]["text"] == "Let me check. "
        }));
        assert!(events.iter().any(|(e, d)| {
            e == "content_block_start"
                && d["content_block"]["type"] == "tool_use"
                && d["content_block"]["name"] == "read_file"
        }));
        assert!(events
            .iter()
            .any(|(e, d)| { e == "message_delta" && d["delta"]["stop_reason"] == "tool_use" }));
    }

    #[tokio::test]
    async fn collect_response_maps_200_json_mute_to_429() {
        let fixture = r#"{"code":0,"data":{"biz_code":5,"biz_msg":"user is muted","biz_data":{"mute_until":1900000000}}}"#;
        let error = collect_deepseek_response(
            stream::iter(vec![Ok::<_, reqwest::Error>(Bytes::from_static(
                fixture.as_bytes(),
            ))]),
            false,
            Default::default(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::TOO_MANY_REQUESTS);
    }
}
