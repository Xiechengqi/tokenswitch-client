use std::collections::BTreeMap;

use base64::{engine::general_purpose::STANDARD, Engine};
use prost::Message;
use serde_json::{json, Value};

use crate::domain::devin::wire;

use super::super::{reasoning_bridge, transforms::ResponsesToolContext, ProxyError};
use super::random_id;
use super::request::{encode_tool_id, OutputTools};

const MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_OUTPUT_ITEMS: usize = 512;
const MAX_TOOL_CALLS: usize = 128;

pub(in crate::proxy) struct DevinResponse {
    pub id: String,
    pub model: String,
    created_at: i64,
    items: Vec<Item>,
    calls: BTreeMap<String, usize>,
    active_call: Option<usize>,
    first_staged_item: Option<usize>,
    closed_thinking: BTreeMap<usize, Value>,
    stop: u64,
    usage: Usage,
    bytes_seen: usize,
    first_thinking: Option<std::time::Instant>,
    first_text: Option<std::time::Instant>,
    scope: String,
    compact: bool,
    defer_after_reasoning: bool,
    output_tools: OutputTools,
    tool_context: ResponsesToolContext,
}

enum Item {
    Text(Text),
    Reasoning {
        text: Text,
        signature: Vec<u8>,
        signature_type: String,
    },
    Tool {
        id: String,
        name: String,
        arguments: Text,
        raw_input: Text,
        custom: bool,
    },
}

// This is a boundary check, not cryptographic verification. Only known,
// length-delimited Claude envelopes with a final marker can close early.
#[derive(Message)]
struct SignatureEnvelope {
    #[prost(uint64, tag = "1")]
    version: u64,
    #[prost(bytes = "vec", tag = "2")]
    payload: Vec<u8>,
    #[prost(uint64, tag = "3")]
    trailer: u64,
}

fn complete_signature(signature: &[u8], kind: &str) -> bool {
    if !matches!(kind, "anthropic" | "") || !(88..=128 * 1024).contains(&signature.len()) {
        return false;
    }
    let raw = signature.strip_prefix(b"claude#").unwrap_or(signature);
    let Ok(mut bytes) = STANDARD.decode(raw) else {
        return false;
    };
    if matches!(raw.first(), Some(b'Q' | b'R')) {
        let Ok(inner) = STANDARD.decode(&bytes) else {
            return false;
        };
        bytes = inner;
    }
    if !bytes.ends_with(&[0x18, 1]) {
        return false;
    }
    let Ok(envelope) = SignatureEnvelope::decode(bytes.as_slice()) else {
        return false;
    };
    matches!(envelope.version, 2 | 4)
        && envelope.trailer == 1
        && envelope.payload.len() >= 64
        && envelope.encode_to_vec() == bytes
}

#[derive(Default)]
struct Text {
    value: Vec<u8>,
    sent: usize,
}

impl Text {
    fn append(&mut self, part: &[u8]) -> Result<&str, ProxyError> {
        self.value.extend_from_slice(part);
        let start = self.sent;
        let pending = &self.value[start..];
        let len = match std::str::from_utf8(pending) {
            Ok(_) => pending.len(),
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            Err(_) => return Err(ProxyError::bad_gateway("invalid UTF-8 Devin delta")),
        };
        self.sent += len;
        std::str::from_utf8(&self.value[start..self.sent])
            .map_err(|_| ProxyError::bad_gateway("invalid UTF-8 Devin delta"))
    }

    fn complete(&self) -> Result<&str, ProxyError> {
        std::str::from_utf8(&self.value)
            .map_err(|_| ProxyError::bad_gateway("incomplete UTF-8 Devin delta"))
    }
}

#[derive(Default)]
struct Usage {
    prompt: Option<u64>,
    completion: Option<u64>,
    cached: Option<u64>,
    cache_write: Option<u64>,
    metric_input: Option<u64>,
    metric_output: Option<u64>,
    metric_cached: Option<u64>,
    positive_usage: bool,
    reported_model: Option<String>,
    upstream_id: Option<String>,
    status: Option<u64>,
}

#[derive(Message)]
struct UpstreamHeader {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(string, tag = "2")]
    value: String,
}

fn request_id_digest(bytes: &bytes::Bytes) -> Option<String> {
    use sha2::{Digest, Sha256};
    if bytes.len() > 256 {
        return None;
    }
    let id = match UpstreamHeader::decode(bytes.clone()) {
        Ok(header)
            if matches!(
                header.name.to_ascii_lowercase().as_str(),
                "x-request-id" | "request-id"
            ) =>
        {
            header.value
        }
        Ok(_) => return None,
        Err(_) => std::str::from_utf8(bytes).ok()?.to_owned(),
    };
    // Never retain arbitrary upstream headers or untrusted plaintext identifiers.
    ((8..=128).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')))
    .then(|| hex::encode(&Sha256::digest(id.as_bytes())[..8]))
}

impl Usage {
    fn observe(&mut self, frame: &wire::ChatFrame) -> Result<(), ProxyError> {
        let sum = |values: &[u64]| -> Result<Option<u64>, ProxyError> {
            if values.is_empty() {
                return Ok(None);
            }
            values
                .iter()
                .try_fold(0_u64, |total, value| total.checked_add(*value))
                .map(Some)
                .ok_or_else(|| ProxyError::bad_gateway("invalid Devin usage total"))
        };
        for input in &frame.usage {
            if !input.model.is_empty()
                && input.model.len() <= 128
                && input
                    .model
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.' | b'/'))
            {
                self.reported_model = Some(input.model.clone());
            }
            self.status = input.status.or(self.status);
            if self.upstream_id.is_none() {
                self.upstream_id = input.headers.iter().take(32).find_map(request_id_digest);
            }
            self.positive_usage |= input
                .prompt
                .iter()
                .chain(&input.cache_write)
                .any(|v| *v != 0)
                || input.completion.unwrap_or(0) != 0
                || input.cache_read.unwrap_or(0) != 0;
            self.prompt = sum(&input.prompt)?.or(self.prompt);
            self.completion = input.completion.or(self.completion);
            self.cached = input.cache_read.or(self.cached);
            self.cache_write = sum(&input.cache_write)?.or(self.cache_write);
        }
        for group in frame
            .dimensions
            .iter()
            .filter(|group| group.title.eq_ignore_ascii_case("Token Usage"))
        {
            for metric in &group.metrics {
                let Some(value) = metric.value.as_ref().and_then(|metric| metric.value) else {
                    continue;
                };
                if !value.is_finite() || value < 0.0 || value.fract() != 0.0 {
                    continue;
                }
                self.positive_usage |= value > 0.0;
                match metric.name.as_str() {
                    "input_tokens" => self.metric_input = Some(value as u64),
                    "output_tokens" => self.metric_output = Some(value as u64),
                    "cached_input_tokens" => self.metric_cached = Some(value as u64),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn json(&self, zero_defaults: bool) -> Value {
        let fill = |value: Option<u64>| value.or(zero_defaults.then_some(0));
        let cached = fill(self.cached.or(self.metric_cached));
        let cache_write = fill(self.cache_write);
        let prompt = fill(self.prompt.or(self.metric_input));
        let completion = fill(self.completion.or(self.metric_output));
        let input = prompt.map(|prompt| {
            prompt
                .saturating_add(cached.unwrap_or(0))
                .saturating_add(cache_write.unwrap_or(0))
        });
        json!({
            "input_tokens": input,
            "output_tokens": completion,
            "total_tokens": input.zip(completion).map(|(input, output)| input.saturating_add(output)),
            "input_tokens_details": {"cached_tokens":cached, "cache_write_tokens":cache_write},
            "output_tokens_details": {"reasoning_tokens":0}
        })
    }
}

impl DevinResponse {
    pub fn new(
        model: String,
        compact: bool,
        defer_after_reasoning: bool,
        output_tools: OutputTools,
        tool_context: ResponsesToolContext,
        scope: String,
    ) -> Self {
        Self {
            id: format!("resp_{}", random_id().replace('-', "")),
            model,
            created_at: (crate::infra::time::now_ms() / 1_000) as i64,
            items: Vec::new(),
            calls: BTreeMap::new(),
            active_call: None,
            first_staged_item: None,
            closed_thinking: BTreeMap::new(),
            stop: 0,
            usage: Usage::default(),
            bytes_seen: 0,
            first_thinking: None,
            first_text: None,
            scope,
            compact,
            defer_after_reasoning,
            output_tools,
            tool_context,
        }
    }

    /// Called only after a clean success trailer and HTTP EOF. Missing counts,
    /// malformed streams or a completed tool selection cannot prove zero work.
    pub fn verified_empty(&self) -> bool {
        self.stop == 2
            && self.items.is_empty()
            && !self.compact
            && !self.output_tools.required
            && self.usage.prompt == Some(0)
            && self.usage.completion == Some(0)
            && !self.usage.positive_usage
    }

    pub fn received_frame(&self) -> bool {
        self.bytes_seen != 0
    }

    pub fn audit(
        &self,
        request_id: Option<&str>,
        uid: &str,
        status: http::StatusCode,
        started: std::time::Instant,
    ) {
        let usage = &self.usage;
        let elapsed =
            |at: std::time::Instant| at.saturating_duration_since(started).as_millis() as u64;
        tracing::debug!(target: "tokenswitch_client::request_audit",
            request_id, uid, reported_model = usage.reported_model.as_deref(),
            upstream_id_digest = usage.upstream_id.as_deref(), upstream_status = usage.status,
            status = status.as_u16(), stop = self.stop,
            wire_usage = usage.prompt.is_some() || usage.completion.is_some(),
            metric_usage = usage.metric_input.is_some() || usage.metric_output.is_some(),
            first_thinking_ms = self.first_thinking.map(elapsed),
            first_text_ms = self.first_text.map(elapsed),
            total_ms = started.elapsed().as_millis() as u64,
            "Devin generation outcome");
    }

    pub fn observed_usage(&self) -> Value {
        self.usage.json(false)
    }

    pub fn retained_estimate(&self) -> usize {
        self.bytes_seen
            .saturating_mul(2)
            .saturating_add(self.items.len().saturating_mul(1024))
    }

    pub fn growth_estimate(&self, frame: &wire::ChatFrame) -> Result<usize, ProxyError> {
        let bytes = self
            .bytes_seen
            .saturating_add(frame.encoded_len())
            .saturating_add(5);
        if bytes > MAX_OUTPUT_BYTES {
            return Err(ProxyError::bad_gateway(
                "Devin response exceeded the aggregate limit",
            ));
        }
        Ok(bytes.saturating_mul(3).saturating_add(64 * 1024))
    }

    pub fn start(&self) -> Vec<Value> {
        let response = self.base("in_progress");
        vec![
            json!({"type":"response.created","response":response}),
            json!({"type":"response.in_progress","response":response}),
        ]
    }

    pub fn push(&mut self, frame: wire::ChatFrame) -> Result<Vec<Value>, ProxyError> {
        self.growth_estimate(&frame)?;
        self.bytes_seen += frame.encoded_len() + 5;
        self.usage.observe(&frame)?;
        if frame.stop != 0 {
            if self.stop != 0 && self.stop != frame.stop {
                return Err(ProxyError::bad_gateway("conflicting Devin stop reasons"));
            }
            self.stop = frame.stop;
        }
        let mut events = Vec::new();
        for part in &frame.thinking {
            if !part.is_empty() {
                self.first_thinking
                    .get_or_insert_with(std::time::Instant::now);
                let index = self.text_index(true, &mut events)?;
                let id = self.item_id(index, "rs");
                if let Item::Reasoning { text, .. } = &mut self.items[index] {
                    let delta = text.append(part)?;
                    if !delta.is_empty() {
                        events.push(json!({"type":"response.reasoning_summary_text.delta",
                            "item_id":id,"output_index":index,"summary_index":0,"delta":delta}));
                    }
                }
            }
        }
        let signature_changed = !frame.signature.is_empty() || !frame.signature_type.is_empty();
        let previous_len = self.items.len();
        if signature_changed {
            let index = match self
                .items
                .iter()
                .rposition(|item| matches!(item, Item::Reasoning { .. }))
            {
                Some(index) => index,
                None => self.text_index(true, &mut events)?,
            };
            if self.closed_thinking.contains_key(&index) {
                return Err(ProxyError::bad_gateway(
                    "Devin continued a closed reasoning signature",
                ));
            }
            if let Item::Reasoning {
                signature,
                signature_type,
                ..
            } = &mut self.items[index]
            {
                for chunk in &frame.signature {
                    signature.extend_from_slice(chunk);
                }
                if !frame.signature_type.is_empty() {
                    if !signature_type.is_empty() && signature_type != &frame.signature_type {
                        return Err(ProxyError::bad_gateway(
                            "Devin changed reasoning signature type",
                        ));
                    }
                    *signature_type = frame.signature_type;
                }
            }
        }
        for call in frame.calls {
            self.tool_delta(call)?;
        }
        for part in &frame.text {
            if !part.is_empty() {
                self.first_text.get_or_insert_with(std::time::Instant::now);
                let index = self.text_index(false, &mut events)?;
                let id = self.item_id(index, "msg");
                if let Item::Text(text) = &mut self.items[index] {
                    let delta = text.append(part)?;
                    if !delta.is_empty() {
                        events.push(json!({"type":"response.output_text.delta",
                            "item_id":id,"output_index":index,"content_index":0,"delta":delta}));
                    }
                }
            }
        }
        if self.compact {
            events.clear();
        } else if let Some(first_staged) = self.first_staged_item {
            events.retain(|event| {
                event["output_index"]
                    .as_u64()
                    .is_some_and(|index| index < first_staged as u64)
            });
            if self.defer_after_reasoning && (signature_changed || previous_len != self.items.len())
            {
                self.release_signed_text(first_staged, &mut events)?;
            }
        }
        Ok(events)
    }

    fn release_signed_text(
        &mut self,
        first: usize,
        events: &mut Vec<Value>,
    ) -> Result<(), ProxyError> {
        // Only release an adjacent text block. A pending tool or another
        // reasoning block keeps the suffix staged until the Connect trailer.
        let Some(index) = first.checked_sub(1) else {
            return Ok(());
        };
        let Some(Item::Text(text)) = self.items.get(first) else {
            return Ok(());
        };
        if first + 1 != self.items.len() {
            return Ok(());
        }
        let item = &self.items[index];
        let Item::Reasoning {
            signature,
            signature_type,
            ..
        } = item
        else {
            return Ok(());
        };
        if !complete_signature(signature, signature_type) {
            return Ok(());
        }
        let closed = self.finish_item(item, index, false, "completed", events)?;
        self.start_text(first, false, events);
        if text.sent > 0 {
            let delta = std::str::from_utf8(&text.value[..text.sent])
                .map_err(|_| ProxyError::bad_gateway("invalid Devin text"))?;
            events.push(json!({"type":"response.output_text.delta",
                "item_id":self.item_id(first, "msg"),"output_index":first,"content_index":0,"delta":delta}));
        }
        // Sealing uses a random nonce. The terminal snapshot must reuse exactly
        // the encrypted item that was delivered in output_item.done.
        self.closed_thinking.insert(index, closed);
        self.first_staged_item = None;
        Ok(())
    }

    fn text_index(
        &mut self,
        reasoning: bool,
        events: &mut Vec<Value>,
    ) -> Result<usize, ProxyError> {
        if matches!(
            (reasoning, self.items.last()),
            (true, Some(Item::Reasoning { .. })) | (false, Some(Item::Text(_)))
        ) {
            return Ok(self.items.len() - 1);
        }
        let index = self.next_index()?;
        if self.defer_after_reasoning && matches!(self.items.last(), Some(Item::Reasoning { .. })) {
            // Messages needs the full signature before closing the thinking block.
            self.first_staged_item.get_or_insert(index);
        }
        let item = if reasoning {
            Item::Reasoning {
                text: Text::default(),
                signature: Vec::new(),
                signature_type: String::new(),
            }
        } else {
            Item::Text(Text::default())
        };
        self.items.push(item);
        self.start_text(index, reasoning, events);
        Ok(index)
    }

    fn start_text(&self, index: usize, reasoning: bool, events: &mut Vec<Value>) {
        if reasoning {
            let id = self.item_id(index, "rs");
            events.push(
                json!({"type":"response.output_item.added","output_index":index,
                "item":{"id":id,"type":"reasoning","summary":[]}}),
            );
            events.push(
                json!({"type":"response.reasoning_summary_part.added","output_index":index,
                "item_id":id,"summary_index":0,"part":{"type":"summary_text","text":""}}),
            );
        } else {
            let id = self.item_id(index, "msg");
            events.push(json!({"type":"response.output_item.added","output_index":index,
                "item":{"id":id,"type":"message","status":"in_progress","role":"assistant","content":[]}}));
            events.push(json!({"type":"response.content_part.added","output_index":index,
                "item_id":id,"content_index":0,"part":{"type":"output_text","text":"","annotations":[]}}));
        }
    }

    fn tool_delta(&mut self, call: wire::ToolDelta) -> Result<(), ProxyError> {
        let index = if call.id.is_empty() {
            // On the Devin wire an untagged chunk continues the last addressed call.
            self.active_call.ok_or_else(|| {
                ProxyError::bad_gateway("Devin tool delta has no preceding call ID")
            })?
        } else if let Some(index) = self.calls.get(&call.id) {
            *index
        } else {
            if call.id.len() > 256 {
                return Err(ProxyError::bad_gateway(
                    "Devin tool call ID exceeds 256 bytes",
                ));
            }
            if self.calls.len() >= MAX_TOOL_CALLS {
                return Err(ProxyError::bad_gateway(
                    "Devin returned more than 128 tool calls in one response",
                ));
            }
            let index = self.next_index()?;
            self.first_staged_item.get_or_insert(index);
            self.calls.insert(call.id.clone(), index);
            self.items.push(Item::Tool {
                id: encode_tool_id(&call.id),
                name: String::new(),
                arguments: Text::default(),
                raw_input: Text::default(),
                custom: false,
            });
            index
        };
        self.active_call = Some(index);
        let Item::Tool {
            name,
            arguments,
            raw_input,
            custom,
            ..
        } = &mut self.items[index]
        else {
            return Err(ProxyError::bad_gateway("invalid Devin tool slot"));
        };
        if !call.name.is_empty() {
            if (!name.is_empty() && name != &call.name)
                || !self.output_tools.names.contains(&call.name)
            {
                return Err(ProxyError::bad_gateway(
                    "Devin returned an undeclared or conflicting tool",
                ));
            }
            *name = call.name;
        }
        *custom |= call.custom;
        arguments.append(&call.arguments)?;
        raw_input.append(&call.invalid_json)?;

        // Publish tool items only after the authoritative trailer and full argument validation.
        // Reserve their output slot as soon as the ID appears so mixed text retains ordering.
        Ok(())
    }

    pub fn finish(&self) -> Result<(Value, Vec<Value>), ProxyError> {
        let (status, incomplete_reason) = match self.stop {
            1 | 3 => ("incomplete", Some("max_output_tokens")),
            11 => ("incomplete", Some("content_filter")),
            2 | 4 | 10 => ("completed", None),
            _ => {
                return Err(ProxyError::bad_gateway(
                    "Devin did not report a supported stop reason",
                ))
            }
        };
        if self.items.is_empty() && status == "completed" {
            return Err(ProxyError::bad_gateway(
                "Devin returned an empty completion",
            ));
        }
        if status == "completed"
            && self.calls.is_empty()
            && (self.output_tools.required || self.stop == 10)
        {
            return Err(ProxyError::bad_gateway(
                "Devin did not return the requested tool call",
            ));
        }
        let mut output = Vec::new();
        let mut events = Vec::new();
        if self.compact {
            if status != "completed" || !self.calls.is_empty() {
                return Err(ProxyError::bad_gateway(
                    "Devin compaction did not produce a complete summary",
                ));
            }
            let mut summary = String::new();
            for item in &self.items {
                if let Item::Text(text) = item {
                    summary.push_str(text.complete()?);
                }
            }
            if summary.trim().is_empty() {
                return Err(ProxyError::bad_gateway("Devin compaction summary is empty"));
            }
            let encrypted =
                reasoning_bridge::seal_devin_payload(&self.scope, "compaction", json!(summary))
                    .ok_or_else(|| {
                        ProxyError::bad_gateway("Devin compaction summary exceeded its bound")
                    })?;
            let item = json!({"type":"compaction","id":self.item_id(0,"cmp"),
                "status":"completed","encrypted_content":encrypted});
            events.push(json!({"type":"response.output_item.added","output_index":0,
                "item":{"type":"compaction","id":item["id"],"status":"in_progress"}}));
            events.push(json!({"type":"response.output_item.done","output_index":0,"item":item}));
            output.push(item);
        } else {
            let mut emitted_tool = false;
            for (index, item) in self.items.iter().enumerate() {
                if matches!(item, Item::Tool { .. }) {
                    // Only published calls enter replay. A serial caller returns the first
                    // result before Devin can select its next action.
                    if status != "completed" || (self.output_tools.single_call && emitted_tool) {
                        continue;
                    }
                    emitted_tool = true;
                }
                if let Some(closed) = self.closed_thinking.get(&index) {
                    output.push(closed.clone());
                    continue;
                }
                let staged = self.first_staged_item.is_some_and(|first| index >= first);
                let item = self.finish_item(item, output.len(), staged, status, &mut events)?;
                output.push(item);
            }
        }
        let mut response = self.base(status);
        response["output"] = json!(output);
        response["usage"] = self.usage.json(true);
        if let Some(reason) = incomplete_reason {
            response["incomplete_details"] = json!({"reason":reason});
        }
        let terminal = if incomplete_reason.is_some() {
            "response.incomplete"
        } else {
            "response.completed"
        };
        events.push(json!({"type":terminal,"response":response}));
        Ok((response, events))
    }

    fn finish_item(
        &self,
        item: &Item,
        index: usize,
        staged: bool,
        status: &str,
        events: &mut Vec<Value>,
    ) -> Result<Value, ProxyError> {
        let item = match item {
            Item::Text(text) => {
                let text = text.complete()?;
                let id = self.item_id(index, "msg");
                let part = json!({"type":"output_text","text":text,"annotations":[]});
                if staged {
                    self.start_text(index, false, events);
                    events.push(
                        json!({"type":"response.output_text.delta","output_index":index,
                        "item_id":id,"content_index":0,"delta":text}),
                    );
                }
                events.push(
                    json!({"type":"response.output_text.done","output_index":index,
                    "item_id":id,"content_index":0,"text":text}),
                );
                events.push(
                    json!({"type":"response.content_part.done","output_index":index,
                    "item_id":id,"content_index":0,"part":part}),
                );
                json!({"type":"message","id":id,"status":status,"role":"assistant","content":[part]})
            }
            Item::Reasoning {
                text,
                signature,
                signature_type,
            } => {
                let text = text.complete()?;
                let id = self.item_id(index, "rs");
                let part = json!({"type":"summary_text","text":text});
                if staged {
                    self.start_text(index, true, events);
                    if !text.is_empty() {
                        events.push(json!({"type":"response.reasoning_summary_text.delta","output_index":index,
                            "item_id":id,"summary_index":0,"delta":text}));
                    }
                }
                events.push(
                    json!({"type":"response.reasoning_summary_text.done","output_index":index,
                    "item_id":id,"summary_index":0,"text":text}),
                );
                events.push(
                    json!({"type":"response.reasoning_summary_part.done","output_index":index,
                    "item_id":id,"summary_index":0,"part":part}),
                );
                let mut item = json!({"type":"reasoning","id":id,"summary":[part]});
                if !signature.is_empty() {
                    item["encrypted_content"] = json!(reasoning_bridge::seal_devin_payload(
                        &self.scope,
                        "thinking",
                        json!({"text":text,"signature":STANDARD.encode(signature),"type":signature_type})
                    )
                    .ok_or_else(|| ProxyError::bad_gateway(
                        "Devin reasoning signature exceeded its bound"
                    ))?);
                }
                item
            }
            Item::Tool {
                id,
                name,
                arguments,
                raw_input,
                custom,
            } => {
                if name.is_empty() {
                    return Err(ProxyError::bad_gateway("Devin tool call has no name"));
                }
                let args = arguments.complete()?;
                let raw = raw_input.complete()?;
                let custom_tool = self.tool_context.is_custom_tool_chat_name(name);
                let args = if custom_tool
                    && (*custom || name == "apply_patch")
                    && !raw.is_empty()
                    && args.is_empty()
                {
                    json!({"input":raw}).to_string()
                } else if !raw.is_empty() {
                    return Err(ProxyError::bad_gateway(
                        "Devin returned invalid tool arguments",
                    ));
                } else if args.is_empty() {
                    "{}".into()
                } else {
                    args.into()
                };
                if !serde_json::from_str::<Value>(&args).is_ok_and(|value| value.is_object()) {
                    return Err(ProxyError::bad_gateway(
                        "Devin tool arguments are not a JSON object",
                    ));
                }
                let item_id = self.tool_context.response_item_id(id, name);
                let item = self
                    .tool_context
                    .response_item(&item_id, status, id, name, &args);
                if item["type"] == "apply_patch_call"
                    && !super::apply_patch::structured(&item["operation"])
                {
                    return Err(ProxyError::bad_gateway(
                        "Devin returned an invalid apply_patch operation",
                    ));
                }
                if item["type"] == "custom_tool_call" {
                    let patch = item["name"] == "apply_patch" && item.get("namespace").is_none();
                    if (patch && !item["input"].as_str().is_some_and(super::apply_patch::raw))
                        || (!raw.is_empty() && !*custom && !patch)
                    {
                        return Err(ProxyError::bad_gateway(
                            "Devin returned an invalid custom tool payload",
                        ));
                    }
                }
                let mut started = item.clone();
                started["status"] = json!("in_progress");
                match item["type"].as_str() {
                    Some("function_call") => started["arguments"] = json!(""),
                    Some("custom_tool_call") => started["input"] = json!(""),
                    Some("apply_patch_call") => {
                        started
                            .as_object_mut()
                            .expect("tool item")
                            .remove("operation");
                    }
                    _ => {}
                }
                events.push(json!({"type":"response.output_item.added","output_index":index,"item":started}));
                match item["type"].as_str() {
                    Some("function_call") => {
                        events.push(json!({"type":"response.function_call_arguments.delta",
                            "item_id":item_id,"output_index":index,"delta":args}));
                        events.push(json!({"type":"response.function_call_arguments.done",
                            "item_id":item_id,"output_index":index,"arguments":args}));
                    }
                    Some("custom_tool_call") => {
                        events.push(json!({"type":"response.custom_tool_call_input.delta",
                            "item_id":item_id,"output_index":index,"delta":item["input"]}));
                        events.push(json!({"type":"response.custom_tool_call_input.done",
                            "item_id":item_id,"output_index":index,"input":item["input"]}));
                    }
                    _ => {}
                }
                item
            }
        };
        events.push(json!({"type":"response.output_item.done","output_index":index,"item":item}));
        Ok(item)
    }

    fn base(&self, status: &str) -> Value {
        json!({"id":self.id,"object":"response","created_at":self.created_at,
            "model":self.model,"status":status,"output":[],"error":null,"incomplete_details":null})
    }

    fn next_index(&self) -> Result<usize, ProxyError> {
        if self.items.len() >= MAX_OUTPUT_ITEMS {
            return Err(ProxyError::bad_gateway(
                "Devin returned too many output items",
            ));
        }
        Ok(self.items.len())
    }

    fn item_id(&self, index: usize, prefix: &str) -> String {
        format!("{prefix}_{}_{index}", &self.id[5..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response() -> DevinResponse {
        DevinResponse::new(
            "devin/swe-2".into(),
            false,
            true,
            OutputTools {
                names: ["read".to_owned()].into(),
                required: false,
                single_call: false,
            },
            ResponsesToolContext::default(),
            "test".into(),
        )
    }

    #[test]
    fn devin_split_signature_unblocks_text_once_and_keeps_sealed_identity() {
        let signature = STANDARD.encode(
            SignatureEnvelope {
                version: 4,
                payload: vec![42; 128],
                trailer: 1,
            }
            .encode_to_vec(),
        );
        let split = signature.len() - 4;
        for late in [false, true] {
            let mut stream = response();
            stream
                .push(wire::ChatFrame {
                    thinking: vec!["plan".into()],
                    signature_type: "anthropic".into(),
                    signature: vec![signature[..split].to_owned().into()],
                    ..Default::default()
                })
                .unwrap();
            let mut events = Vec::new();
            for is_text in [late, !late] {
                let frame = if is_text {
                    wire::ChatFrame {
                        text: vec!["hello".into()],
                        ..Default::default()
                    }
                } else {
                    wire::ChatFrame {
                        signature: vec![signature[split..].to_owned().into()],
                        ..Default::default()
                    }
                };
                assert!(events.is_empty());
                events = stream.push(frame).unwrap();
            }
            let closed = events
                .iter()
                .position(|e| e["type"] == "response.output_item.done")
                .unwrap();
            let text = events
                .iter()
                .position(|e| e["type"] == "response.output_text.delta")
                .unwrap();
            assert!(closed < text);
            assert_eq!(events[text]["delta"], "hello");
            assert!(events[closed]["item"]["encrypted_content"].is_string());
            let more = stream
                .push(wire::ChatFrame {
                    text: vec!["!".into()],
                    stop: 2,
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(more[0]["delta"], "!");
            let (out, tail) = stream.finish().unwrap();
            assert_eq!(out["output"][0], events[closed]["item"]);
            assert!(!tail.iter().any(|e| e["output_index"] == 0));
            assert!(stream
                .push(wire::ChatFrame {
                    signature: vec!["extra".into()],
                    ..Default::default()
                })
                .is_err());
        }
    }

    #[test]
    fn devin_raw_patch_requires_the_declared_custom_tool_and_complete_terminal() {
        let patch = "*** Begin Patch\n*** Add File: a\n+line\n*** End Patch";
        for (name, raw, args, stop, valid) in [
            ("apply_patch", patch, "", 10, true),
            ("apply_patch", patch, "{}", 10, false),
            ("apply_patch", "*** Begin Patch", "", 10, false),
            ("other", patch, "", 10, false),
            ("apply_patch", patch, "", 3, true),
        ] {
            let mut stream = response();
            stream.tool_context = crate::proxy::transforms::responses_tool_context(&json!({
                "tools":[{"type":"custom","name":name}]
            }));
            stream.output_tools.names = [name.into()].into();
            let events = stream
                .push(wire::ChatFrame {
                    calls: vec![wire::ToolDelta {
                        id: "fixture-call".into(),
                        name: name.into(),
                        invalid_json: raw.to_owned().into(),
                        arguments: args.to_owned().into(),
                        ..Default::default()
                    }],
                    stop,
                    ..Default::default()
                })
                .unwrap();
            assert!(events.is_empty());
            let result = stream.finish();
            assert_eq!(result.is_ok(), valid);
            if let Ok((out, _)) = result {
                if stop == 3 {
                    assert_eq!(out["output"], json!([]));
                } else {
                    assert_eq!(out["output"][0]["input"], patch);
                }
            }
        }
    }

    #[test]
    fn devin_unknown_signatures_and_tools_stay_staged() {
        let mut stream = response();
        stream
            .push(wire::ChatFrame {
                thinking: vec!["plan".into()],
                signature: vec!["opaque".into()],
                ..Default::default()
            })
            .unwrap();
        let events = stream
            .push(wire::ChatFrame {
                text: vec!["hello".into()],
                stop: 2,
                ..Default::default()
            })
            .unwrap();
        assert!(events.is_empty());
        assert!(stream
            .finish()
            .unwrap()
            .1
            .iter()
            .any(|e| e["delta"] == "hello"));
    }

    #[test]
    fn devin_wire_limits_count_distinct_ids_in_both_tool_modes() {
        for single_call in [false, true] {
            let mut response = DevinResponse::new(
                "devin/swe-2".into(),
                false,
                false,
                OutputTools {
                    names: ["read".to_owned()].into(),
                    required: false,
                    single_call,
                },
                ResponsesToolContext::default(),
                "test".into(),
            );
            let delta = |id: String| wire::ToolDelta {
                id,
                name: "read".into(),
                ..Default::default()
            };
            assert!(response.tool_delta(delta(String::new())).is_err());
            let long_id = "a".repeat(256);
            assert!(response
                .tool_delta(delta(format!("{long_id}a")))
                .unwrap_err()
                .to_string()
                .contains("256 bytes"));
            response.tool_delta(delta(long_id.clone())).unwrap();
            for id in 1..MAX_TOOL_CALLS {
                response.tool_delta(delta(id.to_string())).unwrap();
            }
            response.tool_delta(delta(long_id)).unwrap();
            response.tool_delta(delta(String::new())).unwrap();
            assert!(response
                .tool_delta(delta("one-more".into()))
                .unwrap_err()
                .to_string()
                .contains("128 tool calls"));
        }
    }
}
