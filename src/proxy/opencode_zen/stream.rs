//! Bounded Zen SSE framing and strict upstream terminal validation. The common
//! transformer owns all downstream protocol encoding; this layer restores names
//! before conversion and withholds terminal output until clean transport EOF.
use super::*;
use crate::proxy::streaming::StreamUsageAccumulator;
use crate::proxy::{stream_transforms::StreamEventTransformer, ProxyError, ProxyRoute};
use bytes::Bytes;

const EVENT_LIMIT: usize = 1024 * 1024;

// For mislabeled bodies require a data field within a bounded SSE preamble.
// Inspect in place: the normal decoder still receives every original byte once.
#[derive(Default)]
struct SsePreamble {
    bytes: usize,
    field: Vec<u8>,
    in_value: bool,
}

impl SsePreamble {
    fn saw_data(&mut self, chunk: &[u8]) -> Result<bool, ProxyError> {
        let invalid = || ProxyError::bad_gateway("OpenCode Zen expected an SSE response");
        for &byte in chunk {
            self.bytes += 1;
            if self.bytes > 8192 {
                return Err(invalid());
            }
            match byte {
                b'\r' | b'\n' => {
                    if !self.in_value && !self.field.is_empty() {
                        return Err(invalid());
                    }
                    self.in_value = false;
                    self.field.clear();
                }
                _ if self.in_value => {}
                b':' => match self.field.as_slice() {
                    b"data" => return Ok(true),
                    b"" | b"event" | b"id" | b"retry" => self.in_value = true,
                    _ => return Err(invalid()),
                },
                b'a'..=b'z' if self.field.len() < 5 => self.field.push(byte),
                _ => return Err(invalid()),
            }
        }
        Ok(false)
    }
}

struct ChatCallIdentity {
    wire_index: Option<u64>,
    id: Option<String>,
}

// The same downstream index must reach native Chat, tool-name restoration,
// protocol bridges and buffered aggregation. A later explicit index can bind
// an ID-only call without changing an index already sent to the client.
#[derive(Default)]
struct ChatCallIndices(BTreeMap<u64, ChatCallIdentity>);

impl ChatCallIndices {
    fn normalize(&mut self, call: &mut Value) -> Result<(), ProxyError> {
        let invalid =
            || ProxyError::bad_gateway("OpenCode Zen ambiguous or invalid tool call identity");
        let fields = call.as_object_mut().ok_or_else(invalid)?;
        // Some compatible serializers leave absent optional fields as null.
        fields.retain(|key, value| {
            !(matches!(key.as_str(), "id" | "index" | "type" | "function") && value.is_null())
        });
        if fields.get("id").and_then(Value::as_str) == Some("") {
            fields.remove("id");
        }
        let wire = fields
            .get("index")
            .map(|v| v.as_u64().ok_or_else(invalid))
            .transpose()?;
        let id = fields
            .get("id")
            .map(|v| {
                v.as_str()
                    .filter(|s| super::tool_history::valid_identity(s))
                    .ok_or_else(invalid)
            })
            .transpose()?;
        let indexed = wire.and_then(|i| self.0.iter().find(|(_, c)| c.wire_index == Some(i)));
        let named = id.and_then(|s| self.0.iter().find(|(_, c)| c.id.as_deref() == Some(s)));
        let key = match (indexed, named) {
            (Some((a, _)), Some((b, _))) if a != b => return Err(invalid()),
            (Some((key, _)), _) | (_, Some((key, _))) => Some(*key),
            (None, None)
                if (wire.is_none()
                    && (id.is_none() || self.0.values().any(|c| c.id.is_none())))
                    || (id.is_none() && self.0.values().any(|c| c.wire_index.is_none())) =>
            {
                if self.0.len() != 1 {
                    return Err(invalid());
                }
                self.0.keys().next().copied()
            }
            _ => None,
        };
        let key = match key {
            Some(key) => key,
            None if self.0.len() >= 128 => return Err(invalid()),
            None => wire.filter(|i| !self.0.contains_key(i)).unwrap_or_else(|| {
                (0..=128)
                    .find(|i| !self.0.contains_key(i))
                    .expect("at most 128 tool calls")
            }),
        };
        let identity = self.0.entry(key).or_insert(ChatCallIdentity {
            wire_index: None,
            id: None,
        });
        if wire.zip(identity.wire_index).is_some_and(|(a, b)| a != b)
            || id.zip(identity.id.as_deref()).is_some_and(|(a, b)| a != b)
        {
            return Err(invalid());
        }
        identity.wire_index = identity.wire_index.or(wire);
        if let Some(id) = id {
            if identity.id.is_none() {
                identity.id = Some(id.to_owned());
            } else {
                // Chat clients concatenate string deltas. Repeated full IDs
                // locate a fragment upstream but must be delivered only once.
                fields.remove("id");
            }
        }
        fields.insert("index".into(), key.into());
        Ok(())
    }

    fn retained_bytes(&self) -> usize {
        self.0
            .values()
            .map(|c| 96 + c.id.as_ref().map_or(0, String::capacity))
            .sum()
    }
}

// These two optional input shapes are never a fallback for an arbitrary
// model. The admission snapshot must name the precise Chat field. No signed,
// encrypted or untyped object is turned into replayable reasoning.
fn map_plain_reasoning(delta: &mut Value, field: Option<super::catalog::PlainReasoningField>) {
    use super::catalog::PlainReasoningField::*;
    let Some(field) = field else { return };
    let Some(map) = delta.as_object_mut() else {
        return;
    };
    let raw = map.remove(match field {
        Thinking => "thinking",
        ReasoningDetails => "reasoning_details",
    });
    if crate::proxy::chat_reasoning::select_fields(map).is_some_and(|(_, s)| !s.trim().is_empty()) {
        return;
    }
    let Some(raw) = raw else { return };
    let text = match field {
        Thinking => raw.as_str().map(str::to_owned),
        ReasoningDetails => raw.as_array().and_then(|parts| {
            if parts.len() > 128 {
                return None;
            }
            let mut s = String::new();
            for part in parts {
                if part["type"] != "reasoning.text" || part.as_object()?.len() != 2 {
                    return None;
                }
                s.push_str(part["text"].as_str()?);
            }
            Some(s)
        }),
    };
    if let Some(text) = text.filter(|s| !s.is_empty()) {
        map.insert("reasoning_content".into(), Value::String(text));
    }
}

// Some Chat serializers send null placeholders, or put one complete
// assistant message in an SSE event. Keep strict choice identity and let
// the regular meter, tool checks and [DONE] + EOF handling see one delta.
fn normalize_chat_choice(value: &mut Value, allow_message: bool) -> Result<(), ProxyError> {
    let invalid = |reason: &'static str| {
        ProxyError::bad_gateway(format!(
            "OpenCode Zen invalid single Chat choice or delta; reason={reason}"
        ))
    };
    let choices = value["choices"]
        .as_array()
        .ok_or_else(|| ProxyError::bad_gateway("OpenCode Zen missing Chat choices"))?;
    let choice = match choices.as_slice() {
        [] => return Ok(()),
        [choice] if choice.is_object() => choice,
        [_] => return Err(invalid("choice_type")),
        _ => return Err(invalid("choice_count")),
    };
    if !choice["index"].is_null() && choice["index"].as_u64() != Some(0) {
        return Err(invalid("choice_index"));
    }
    if !choice["message"].is_null() {
        if !allow_message || !choice["delta"].is_null() {
            return Err(invalid("message_conflict"));
        }
        *value =
            super::json_body::chat_chunk(value.take()).map_err(|_| invalid("message_schema"))?;
    }
    let choice = &mut value["choices"][0];
    if choice.get("index").is_some_and(Value::is_null) {
        choice["index"] = Value::from(0);
    }
    if choice["delta"].is_null() {
        // Never discard a payload that sits beside a missing delta.
        if !choice["finish_reason"].is_string()
            || !choice.as_object().is_some_and(|fields| {
                fields.keys().all(|key| {
                    matches!(
                        key.as_str(),
                        "index" | "delta" | "message" | "logprobs" | "finish_reason"
                    )
                })
            })
        {
            return Err(invalid("delta_missing"));
        }
        choice["delta"] = serde_json::json!({});
    }
    if choice["finish_reason"] == "function_call" {
        return Err(invalid("legacy_function"));
    }
    let delta = choice["delta"]
        .as_object_mut()
        .ok_or_else(|| invalid("delta_type"))?;
    if let Some(role) = delta.get("role") {
        if role.is_null() || role == "" {
            delta.remove("role");
        } else if role != "assistant" {
            return Err(invalid("delta_role"));
        }
    }
    if delta.get("function_call").is_some_and(|v| !v.is_null()) {
        return Err(invalid("legacy_function"));
    }
    for (key, reason) in [("content", "delta_content"), ("refusal", "delta_refusal")] {
        if delta
            .get(key)
            .is_some_and(|v| !v.is_null() && !v.is_string())
        {
            return Err(invalid(reason));
        }
    }
    Ok(())
}

pub(in crate::proxy) struct ZenStream {
    wire: ZenWire,
    pending: Vec<u8>,
    deferred_error: Option<ProxyError>,
    // Before delivery this holds only the opening. Once a native Responses
    // call starts it holds the transaction through the authoritative snapshot.
    held: Vec<u8>,
    delivered: bool,
    opening_events: usize,
    rename: BTreeMap<String, String>,
    transformer: StreamEventTransformer,
    responses: crate::proxy::response_semantics::ResponsesSseInspector,
    anthropic: crate::proxy::anthropic_semantics::AnthropicSseInspector,
    call_indices: ChatCallIndices,
    native_calls: super::validation::NativeCalls,
    client_tools: std::collections::BTreeSet<String>,
    chat_tool_calls: Option<super::codex::ChatToolCalls>,
    finish_reason: Option<String>,
    counters: super::usage::Counters,
    omit_updates: bool,
    chat_usage_tail: bool,
    done: bool,
    terminal_candidate: bool,
    pub(in crate::proxy) output: super::evidence::Output,
    pub(in crate::proxy) semantic: bool,
    pub(in crate::proxy) incomplete: bool,
    timing: Option<crate::proxy::request_timing::ForwardTiming>,
    aggregation: Option<super::aggregate::ZenAggregation>,
    aggregate_input_bytes: usize,
    preamble: Option<SsePreamble>,
    json_body: Option<bool>,
    hints: super::errors::ResponseHints,
    generation: Option<super::errors::Generation>,
}

// Inspect the *converted* SSE, since the bridge may suppress reasoning, or
// synthesize an empty protocol opening from an upstream semantic event.
fn delivers_content(frame: &[u8]) -> bool {
    frame
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line.strip_prefix(b"data:")?).ok())
        .any(|v| {
            let nonempty = |s: &Value| s.as_str().is_some_and(|s| !s.trim().is_empty());
            let chat = &v["choices"][0]["delta"];
            nonempty(&chat["content"])
                || nonempty(&chat["refusal"])
                || crate::proxy::chat_reasoning::text(chat).is_some_and(|s| !s.trim().is_empty())
                || matches!(
                    v["type"].as_str(),
                    Some(
                        "response.output_text.delta"
                            | "response.refusal.delta"
                            | "response.reasoning_text.delta"
                            | "response.reasoning_summary_text.delta"
                    )
                ) && nonempty(&v["delta"])
                || ["content_block", "delta"].iter().any(|&field| {
                    let block = &v[field];
                    nonempty(&block["text"]) || nonempty(&block["thinking"])
                })
        })
}

impl ZenStream {
    fn stage(&mut self, frame: Bytes, output: &mut Vec<u8>) -> Result<(), ProxyError> {
        if frame.is_empty() {
            return Ok(());
        }
        let hold = self.terminal_candidate
            || (self.wire == ZenWire::Responses && self.native_calls.has_calls());
        if !hold && (self.delivered || delivers_content(&frame)) {
            if !self.delivered {
                self.delivered = true;
                *output = std::mem::take(&mut self.held);
            }
            output.extend_from_slice(&frame);
            return Ok(());
        }
        // A native Messages call may carry many input_json_delta fragments.
        // These are real, byte-bounded payload, not repeated empty openings.
        if !hold && !self.native_calls.has_calls() {
            self.opening_events += 1;
            if self.opening_events > 256 {
                return Err(ProxyError::bad_gateway(
                    "OpenCode Zen too many opening events",
                ));
            }
        }
        if self.held.len().saturating_add(frame.len()) > EVENT_LIMIT {
            return Err(ProxyError::bad_gateway(
                "OpenCode Zen pending delivery exceeds 1 MiB",
            ));
        }
        self.held.extend_from_slice(&frame);
        Ok(())
    }

    pub(in crate::proxy) fn new(
        stored: &crate::domain::providers::store::StoredProvider,
        route: ProxyRoute,
        wire: ZenWire,
        rename: BTreeMap<String, String>,
        context: crate::proxy::transforms::ResponsesToolContext,
        include_usage: bool,
        timing: Option<crate::proxy::request_timing::ForwardTiming>,
    ) -> Self {
        Self {
            wire,
            pending: Vec::new(),
            deferred_error: None,
            held: Vec::new(),
            delivered: false,
            opening_events: 0,
            rename,
            transformer: StreamEventTransformer::new_with_formats(
                stored,
                route,
                context,
                include_usage,
                Some(wire.format()),
            ),
            responses: crate::proxy::response_semantics::ResponsesSseInspector::with_repeat_guard_and_visibility(
                true, crate::proxy::response_semantics::ResponsesEventVisibility::StandardClient),
            anthropic: Default::default(),
            call_indices: Default::default(),
            native_calls: Default::default(),
            client_tools: Default::default(),
            chat_tool_calls: (wire == ZenWire::Chat)
                .then(Default::default),
            finish_reason: None,
            counters: Default::default(),
            omit_updates: false,
            chat_usage_tail: false,
            done: false,
            terminal_candidate: false,
            output: Default::default(),
            semantic: false,
            incomplete: false,
            timing,
            aggregation: None,
            aggregate_input_bytes: 0,
            preamble: None,
            json_body: None,
            hints: Default::default(),
            generation: None,
        }
    }

    pub(in crate::proxy) fn without_native_updates(mut self, enabled: bool) -> Self {
        self.omit_updates = enabled;
        self
    }

    pub(in crate::proxy) fn with_response(
        mut self,
        headers: &http::HeaderMap,
        generation: super::errors::Generation,
    ) -> Self {
        let sse = headers
            .get(http::header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.split(';').next())
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("text/event-stream"));
        self.preamble = (!sse).then(SsePreamble::default);
        self.hints = headers.into();
        self.generation = Some(generation);
        self
    }

    pub(in crate::proxy) fn with_client_tools(
        mut self,
        names: std::collections::BTreeSet<String>,
    ) -> Self {
        self.client_tools = names;
        self
    }

    pub(in crate::proxy) fn with_codex_exec(mut self, name: Option<String>) -> Self {
        if let Some(calls) = &mut self.chat_tool_calls {
            calls.exec_name = name;
        }
        self
    }

    pub(in crate::proxy) fn retained_bytes(&self) -> usize {
        self.client_tools
            .iter()
            .map(|n| n.capacity().saturating_add(64))
            .sum::<usize>()
            .saturating_add(self.pending.capacity())
            .saturating_add(
                self.deferred_error
                    .as_ref()
                    .map_or(0, |e| e.message.capacity()),
            )
            .saturating_add(self.call_indices.retained_bytes())
            .saturating_add(self.native_calls.retained_bytes())
            .saturating_add(self.held.capacity())
            .saturating_add(
                self.chat_tool_calls
                    .as_ref()
                    .map_or(0, |calls| calls.retained_bytes()),
            )
            .saturating_add(self.finish_reason.as_ref().map_or(0, String::capacity))
            .saturating_add(self.transformer.retained_bytes())
            .saturating_add(self.responses.retained_transport_bytes())
            .saturating_add(self.anthropic.retained_bytes())
            .saturating_add(self.aggregation.as_ref().map_or(0, |a| a.retained_bytes()))
    }

    pub(in crate::proxy) fn with_aggregation(mut self) -> Self {
        self.aggregation = Some(super::aggregate::ZenAggregation::new(self.wire));
        self
    }

    pub(in crate::proxy) fn chat_usage(&self) -> Option<&Value> {
        self.aggregation.as_ref()?.chat_usage()
    }

    pub(in crate::proxy) fn take_deferred_error(&mut self) -> Option<ProxyError> {
        self.deferred_error.take()
    }

    pub(in crate::proxy) fn chat_outcome(
        &self,
    ) -> crate::proxy::stream_transforms::ChatStreamOutcome {
        self.transformer.chat_outcome()
    }

    pub(in crate::proxy) fn finish_document(mut self) -> Result<Value, ProxyError> {
        self.finish()?;
        self.aggregation
            .take()
            .ok_or_else(|| ProxyError::bad_gateway("OpenCode Zen missing aggregation"))?
            .finish()
    }

    pub(in crate::proxy) fn working_bytes(&self, incoming: &[u8]) -> usize {
        // JSON is parsed once at EOF. Only reserve buffer growth here, so
        // byte-at-a-time JSON does not rescan the entire document per chunk.
        if self.json_body == Some(true) && !incoming.is_empty() {
            return self
                .pending
                .len()
                .saturating_add(incoming.len())
                .saturating_mul(2);
        }
        // A final byte may complete a large event accumulated over many tiny
        // chunks. Reserve its parser workspace before allocating the JSON tree.
        crate::proxy::request_memory::json_parse_working_bytes(&self.pending)
            .saturating_add(crate::proxy::request_memory::json_parse_working_bytes(
                incoming,
            ))
            .saturating_mul(4)
            .saturating_add(self.aggregation.as_ref().map_or(0, |a| a.working_bytes()))
            .saturating_add(
                self.chat_tool_calls
                    .as_ref()
                    .map_or(0, |calls| calls.retained_bytes().saturating_mul(4)),
            )
            .saturating_add(self.native_calls.working_bytes())
            .saturating_add(
                if self.aggregation.is_some() || self.wire == ZenWire::Responses {
                    // An encoded tool-argument string may become a dense JSON
                    // collection when a later block_stop completes this chunk.
                    self.pending
                        .len()
                        .saturating_add(incoming.len())
                        .saturating_mul(128)
                } else {
                    0
                },
            )
    }

    #[cfg(test)]
    pub(in crate::proxy) fn push(&mut self, chunk: &[u8]) -> Result<Bytes, ProxyError> {
        self.push_observed(chunk, None)
    }

    pub(in crate::proxy) fn push_observed(
        &mut self,
        chunk: &[u8],
        mut usage: Option<&mut StreamUsageAccumulator>,
    ) -> Result<Bytes, ProxyError> {
        if let Some(error) = self.take_deferred_error() {
            return Err(error);
        }
        if self.json_body.is_none() {
            match chunk.iter().position(|b| !b.is_ascii_whitespace()) {
                Some(pos) if pos + self.pending.len() <= 8192 => {
                    self.json_body = Some(chunk[pos] == b'{');
                    self.pending.clear();
                }
                None if self.pending.len() + chunk.len() <= 8192 => {
                    self.pending.extend_from_slice(chunk);
                    return Ok(Bytes::new());
                }
                _ => {
                    return Err(ProxyError::bad_gateway(
                        "OpenCode Zen response preamble exceeds limit",
                    ))
                }
            }
        }
        if self.json_body == Some(true) {
            if self.pending.len().saturating_add(chunk.len()) > EVENT_LIMIT {
                return Err(ProxyError::bad_gateway(
                    "OpenCode Zen JSON body exceeds limit",
                ));
            }
            self.pending.extend_from_slice(chunk);
            return Ok(Bytes::new());
        }
        if let Some(preamble) = &mut self.preamble {
            if preamble.saw_data(chunk)? {
                self.preamble = None;
            }
        }
        if self.aggregation.is_some() {
            self.aggregate_input_bytes = self.aggregate_input_bytes.saturating_add(chunk.len());
            if self.aggregate_input_bytes > 8 * 1024 * 1024 {
                return Err(ProxyError::bad_gateway(
                    "OpenCode Zen aggregate exceeds 8 MiB",
                ));
            }
        }
        // Apply the cap to each event rather than to an arbitrary network chunk.
        let mut output = Vec::new();
        for part in chunk.split_inclusive(|byte| *byte == b'\n') {
            if self.pending.len().saturating_add(part.len()) > EVENT_LIMIT {
                let error = ProxyError::bad_gateway("OpenCode Zen SSE event exceeds 1 MiB");
                if output.is_empty() {
                    return Err(error);
                }
                self.deferred_error = Some(error);
                return Ok(Bytes::from(output));
            }
            self.pending.extend_from_slice(part);
            while let Some((at, delimiter)) =
                crate::proxy::anthropic_semantics::next_event_boundary(&self.pending)
            {
                let raw: Vec<u8> = self.pending.drain(..at + delimiter).collect();
                let result = self
                    .event(&raw, usage.as_deref_mut())
                    .and_then(|frame| self.stage(frame, &mut output));
                if let Err(error) = result {
                    if output.is_empty() {
                        return Err(error);
                    }
                    // Only real deliverable data may precede a coalesced failure.
                    self.deferred_error = Some(error);
                    return Ok(Bytes::from(output));
                }
            }
        }
        Ok(Bytes::from(output))
    }

    fn event(
        &mut self,
        raw: &[u8],
        usage: Option<&mut StreamUsageAccumulator>,
    ) -> Result<Bytes, ProxyError> {
        let text = std::str::from_utf8(raw)
            .map_err(|_| ProxyError::bad_gateway("OpenCode Zen SSE is not UTF-8"))?;
        let mut data = Vec::new();
        let mut event = None;
        for (line, _) in crate::proxy::sse_transport::lines_with_endings(text) {
            if let Some(value) = line.strip_prefix("data:") {
                data.push(value.strip_prefix(' ').unwrap_or(value));
            }
            if let Some(value) = line.strip_prefix("event:") {
                event = Some(value.trim());
            }
        }
        if data.is_empty() {
            return Ok(Bytes::new());
        }
        let data = data.join("\n");
        if self.wire != ZenWire::Chat && self.terminal_candidate {
            return Err(ProxyError::bad_gateway("OpenCode Zen data after terminal"));
        }
        if data == "[DONE]" {
            if self.wire != ZenWire::Chat || self.finish_reason.is_none() || self.done {
                return Err(ProxyError::bad_gateway("OpenCode Zen unexpected [DONE]"));
            }
            self.done = true;
            self.terminal_candidate = true;
            if self.aggregation.is_some() {
                return Ok(Bytes::new());
            }
            return self
                .transformer
                .push(Bytes::from_static(b"data: [DONE]\n\n"));
        }
        let mut value: Value = serde_json::from_str(&data)
            .map_err(|_| ProxyError::bad_gateway("OpenCode Zen malformed SSE JSON"))?;
        if !value.is_object() {
            return Err(ProxyError::bad_gateway("OpenCode Zen invalid SSE document"));
        }
        let complete_tail = super::usage::has_token_pair(&value["usage"]);
        let counters = self.counters.normalize(self.wire, &mut value);
        if let Some(failure) = self.hints.stream_failure(event, &value) {
            // Failed generations can report their only counters in the error
            // frame. Malformed counters must not mask its status or retry hint.
            let document = match self.wire {
                ZenWire::Responses => value.get("response"),
                ZenWire::Messages => value.get("message"),
                ZenWire::Chat => None,
            }
            .filter(|doc| doc.get("usage").is_some())
            .unwrap_or(&value);
            if let Some(reported) = document.get("usage").filter(|v| !v.is_null()) {
                if counters.is_ok() && super::validation::stream_usage(document).is_ok() {
                    if let Some(observer) = usage {
                        observer.observe_json(document);
                    }
                    if self.wire == ZenWire::Chat {
                        if let Some(aggregation) = &mut self.aggregation {
                            aggregation.merge_chat_usage(reported);
                        }
                    }
                } else if let Some(observer) = usage {
                    observer.mark_parse_error();
                }
            }
            if let Some(generation) = &self.generation {
                generation.observe(&failure);
            }
            return Err(failure.error);
        }
        if let Err(error) = counters {
            if let Some(observer) = usage {
                observer.mark_parse_error()
            }
            return Err(error);
        }
        super::validation::stream_usage(&value)?;
        match self.wire {
            ZenWire::Chat => {
                normalize_chat_choice(&mut value, !self.semantic && self.finish_reason.is_none())?;
                if let Some(delta) = value.pointer_mut("/choices/0/delta") {
                    if let Some(calls) = delta.get_mut("tool_calls").filter(|v| !v.is_null()) {
                        for call in calls.as_array_mut().ok_or_else(|| {
                            ProxyError::bad_gateway("OpenCode Zen invalid tool call delta")
                        })? {
                            self.call_indices.normalize(call)?;
                        }
                    }
                    if crate::proxy::chat_reasoning::ALIASES.iter().any(|key| {
                        delta
                            .get(*key)
                            .is_some_and(|v| !v.is_null() && !v.is_string())
                    }) {
                        return Err(ProxyError::bad_gateway(
                            "OpenCode Zen invalid plain reasoning delta",
                        ));
                    }
                    map_plain_reasoning(
                        delta,
                        self.generation.as_ref().and_then(|g| g.plain_reasoning),
                    );
                    if let Some(key) = delta
                        .as_object()
                        .and_then(crate::proxy::chat_reasoning::select_fields)
                        .map(|(key, _)| key)
                    {
                        let fields = delta
                            .as_object_mut()
                            .expect("reasoning field belongs to an object");
                        let text = fields.remove(key).expect("selected reasoning field exists");
                        for key in crate::proxy::chat_reasoning::ALIASES {
                            fields.remove(key);
                        }
                        fields.insert("reasoning_content".into(), text);
                    }
                }
                if self.done {
                    return Err(ProxyError::bad_gateway("OpenCode Zen data after [DONE]"));
                }
                let semantic = value.pointer("/choices/0/delta").is_some_and(|delta| {
                    crate::proxy::chat_reasoning::text(delta).is_some()
                        || ["content", "refusal"].iter().any(|key| {
                            delta
                                .get(*key)
                                .and_then(Value::as_str)
                                .is_some_and(|s| !s.is_empty())
                        })
                        || delta
                            .get("tool_calls")
                            .and_then(Value::as_array)
                            .is_some_and(|calls| !calls.is_empty())
                });
                if self.finish_reason.is_some() && semantic {
                    return Err(ProxyError::bad_gateway(
                        "OpenCode Zen content after finish_reason",
                    ));
                }
                self.semantic |= semantic;
                if let Some(reason) = value
                    .pointer("/choices/0/finish_reason")
                    .filter(|value| !value.is_null())
                {
                    let reason = reason
                        .as_str()
                        .filter(|s| {
                            matches!(
                                *s,
                                "stop"
                                    | "length"
                                    | "tool_calls"
                                    | "function_call"
                                    | "content_filter"
                            )
                        })
                        .ok_or_else(|| {
                            ProxyError::bad_gateway("OpenCode Zen invalid Chat finish_reason")
                        })?;
                    if let Some(previous) = &self.finish_reason {
                        let empty_delta = value
                            .pointer("/choices/0/delta")
                            .and_then(Value::as_object)
                            .is_some_and(|delta| {
                                delta.iter().all(|(key, value)| match key.as_str() {
                                    "role" => value == "assistant",
                                    "content" => value.is_null() || value.as_str() == Some(""),
                                    _ => false,
                                })
                            });
                        let usage_tail = value["choices"]
                            .as_array()
                            .is_some_and(|choices| choices.len() == 1)
                            && value.pointer("/choices/0/index").and_then(Value::as_u64) == Some(0)
                            && complete_tail;
                        if previous != reason || self.chat_usage_tail || !empty_delta || !usage_tail
                        {
                            return Err(ProxyError::bad_gateway(
                                "OpenCode Zen duplicate Chat finish_reason",
                            ));
                        }
                        self.chat_usage_tail = true;
                        value["choices"] = serde_json::json!([]);
                    } else {
                        self.finish_reason = Some(reason.to_string());
                        self.terminal_candidate = true;
                        self.incomplete = matches!(reason, "length" | "content_filter");
                    }
                }
                if let Some(timing) = &self.timing {
                    timing.observe_chat_value(&value);
                }
                if self.omit_updates {
                    self.output.reasoning |= value
                        .pointer("/choices/0/delta")
                        .and_then(crate::proxy::chat_reasoning::text)
                        .is_some_and(|s| !s.trim().is_empty());
                    super::omit_chat_reasoning(&mut value, "delta");
                }
            }
            ZenWire::Responses => {
                let normalized;
                let raw =
                    if value.pointer("/response/usage").is_some() || value.get("usage").is_some() {
                        normalized = format!(
                            "{}data: {value}\n\n",
                            event.map(|e| format!("event: {e}\n")).unwrap_or_default()
                        );
                        normalized.as_bytes()
                    } else {
                        raw
                    };
                let batch = self.responses.push_normalized(raw).map_err(|_| {
                    ProxyError::bad_gateway("OpenCode Zen invalid Responses stream")
                })?;
                if batch.normalized.is_empty() {
                    return Ok(Bytes::new());
                }
                super::validation::response_event(&value, event)?;
                for observation in batch.observations {
                    if matches!(
                        observation,
                        crate::proxy::response_semantics::SemanticObservation::Failure(_)
                            | crate::proxy::response_semantics::SemanticObservation::ErrorFrame(_)
                    ) {
                        return Err(ProxyError::bad_gateway(
                            "OpenCode Zen Responses generation failed",
                        ));
                    }
                    self.semantic |= observation.counts_as_business_output();
                    if let Some(timing) = &self.timing {
                        timing.observe(&observation);
                    }
                }
                self.terminal_candidate = self.responses.terminal().is_some();
                if self.terminal_candidate {
                    validate_json(value.get("response").unwrap_or(&value), ZenWire::Responses)?;
                }
                self.incomplete = matches!(
                    self.responses.terminal(),
                    Some(crate::proxy::response_semantics::SemanticTerminal::Incomplete)
                );
            }
            ZenWire::Messages => {
                let observations = self
                    .anthropic
                    .push(raw)
                    .map_err(|_| ProxyError::bad_gateway("OpenCode Zen invalid Messages stream"))?;
                self.semantic |= observations.iter().any(|o| o.counts_as_business_output());
                if matches!(
                    self.anthropic.terminal(),
                    Some(crate::proxy::anthropic_semantics::AnthropicTerminal::Error(
                        _
                    ))
                ) {
                    return Err(ProxyError::bad_gateway(
                        "OpenCode Zen Messages generation failed",
                    ));
                }
                if let Some(timing) = &self.timing {
                    timing.observe_anthropic_value(&value);
                }
                self.terminal_candidate = self.anthropic.terminal().is_some();
                self.incomplete |= crate::proxy::anthropic_semantics::incomplete_stop_reason(
                    value.pointer("/delta/stop_reason").and_then(Value::as_str),
                );
            }
        }
        if let Some(usage) = usage {
            usage.observe_json(&value);
        }
        // ChatToolCalls publishes only complete, verified calls at finish_reason.
        // Restore aliases once, by exact match. A declared name can itself be
        // a prefix of a collision-resolved alias (read_client / read_client2).
        if let Some(calls) = &mut self.chat_tool_calls {
            calls.observe(&mut value, &self.client_tools, EVENT_LIMIT)?;
        }
        validate_client_tools(&value, &self.client_tools)?;
        self.native_calls
            .observe(self.wire, &value, event, self.terminal_candidate)?;
        self.output.observe(self.wire, &value);
        restore_tool_names(&mut value, &self.rename);
        if let Some(aggregation) = &mut self.aggregation {
            aggregation.observe(&value, event)?;
            return Ok(Bytes::new());
        }
        let prefix = event
            .map(|event| format!("event: {event}\n"))
            .unwrap_or_default();
        self.transformer
            .push(Bytes::from(format!("{prefix}data: {value}\n\n")))
    }

    pub(in crate::proxy) fn json_workspace(&self) -> usize {
        if self.json_body == Some(true) {
            self.working_bytes(&[]).saturating_mul(3)
        } else {
            0
        }
    }

    pub(in crate::proxy) fn finish_json(
        &mut self,
        usage: &mut StreamUsageAccumulator,
    ) -> Result<Bytes, ProxyError> {
        if self.json_body != Some(true) {
            return Ok(Bytes::new());
        }
        self.json_body = Some(false);
        self.preamble = None;
        let doc = serde_json::from_slice(&std::mem::take(&mut self.pending))
            .map_err(|_| ProxyError::bad_gateway("OpenCode Zen invalid JSON body"))?;
        let events = super::json_body::events(doc, self.wire)?;
        self.push_observed(&events, Some(usage))
    }

    pub(in crate::proxy) fn finish(&mut self) -> Result<Bytes, ProxyError> {
        if let Some(error) = self.take_deferred_error() {
            return Err(error);
        }
        if self.pending.iter().any(|b| !b.is_ascii_whitespace()) {
            return Err(ProxyError::bad_gateway(
                "OpenCode Zen incomplete SSE event at EOF",
            ));
        }
        match self.wire {
            ZenWire::Chat if !self.done => {
                return Err(ProxyError::bad_gateway(
                    "OpenCode Zen stream ended before [DONE]",
                ))
            }
            ZenWire::Responses => {
                self.responses.finish().map_err(|_| {
                    ProxyError::bad_gateway("OpenCode Zen missing Responses terminal")
                })?;
            }
            ZenWire::Messages => {
                self.anthropic.finish().map_err(|_| {
                    ProxyError::bad_gateway("OpenCode Zen missing Messages terminal")
                })?;
            }
            _ => {}
        }
        if self.aggregation.is_some() {
            return Ok(Bytes::new());
        }
        if !self.incomplete && !self.output.present() {
            return Err(self.output.empty_error());
        }
        let tail = self.transformer.finish()?;
        let mut output = std::mem::take(&mut self.held);
        output.extend_from_slice(&tail);
        Ok(Bytes::from(output))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn stored() -> crate::domain::providers::store::StoredProvider {
        use crate::domain::providers::{model::*, store::*};
        StoredProvider {
            app: AppKind::Codex,
            provider_type: ProviderType::OpenCodeZen,
            provider_type_id: "opencode_zen".into(),
            resource: Default::default(),
            provider: Provider {
                id: "zen-test".into(),
                name: "Zen".into(),
                settings_config: json!({}),
                category: None,
                meta: None,
                extra: Default::default(),
            },
        }
    }
    fn frame(value: Value) -> String {
        format!("data: {value}\n\n")
    }

    #[test]
    fn zen_chat_compatible_frames_preserve_single_output_and_terminal() {
        let full = json!({"id":"c","object":"chat.completion","model":"chat-free","choices":[
            {"index":0,"message":{"role":"assistant","content":"hello"},"finish_reason":"stop"}
        ],"usage":{"prompt_tokens":2,"completion_tokens":1}});
        let fragments = [
            frame(json!({"id":"c","model":"chat-free","choices":[{"index":null,"delta":{"role":null,"content":"hel"}}]})),
            frame(json!({"choices":[{"index":0,"delta":{"role":"","content":"lo"}}]})),
            frame(json!({"choices":[{"index":0,"delta":null,"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":1}})),
        ].concat();
        for body in [frame(full), fragments] {
            for route in [
                ProxyRoute::ClaudeMessages,
                ProxyRoute::CodexResponses,
                ProxyRoute::CodexChatCompletions,
            ] {
                let mut stream = decoder(ZenWire::Chat, route);
                let mut aggregate = decoder(ZenWire::Chat, route).with_aggregation();
                let mut bytes = Vec::new();
                for byte in format!("{body}data: [DONE]\n\n").bytes() {
                    bytes.extend_from_slice(&stream.push(&[byte]).unwrap());
                    assert!(aggregate.push(&[byte]).unwrap().is_empty());
                }
                let terminal = match route {
                    ProxyRoute::ClaudeMessages => "\"type\":\"message_stop\"",
                    ProxyRoute::CodexResponses => "\"type\":\"response.completed\"",
                    _ => "[DONE]",
                };
                assert!(!String::from_utf8_lossy(&bytes).contains(terminal));
                bytes.extend_from_slice(&stream.finish().unwrap());
                let text = String::from_utf8(bytes).unwrap();
                assert_eq!(text.matches(terminal).count(), 1);
                assert!(text.contains("hel") && text.contains("lo"));
                let doc = aggregate.finish_document().unwrap();
                validate_json(&doc, ZenWire::Chat).unwrap();
                assert_eq!(doc["choices"][0]["message"]["content"], "hello");
                assert_eq!(doc["usage"]["completion_tokens"], 1);
            }
        }
    }

    #[test]
    fn zen_chat_compatible_frames_do_not_hide_ambiguous_or_missing_output() {
        let make = || decoder(ZenWire::Chat, ProxyRoute::ClaudeMessages);
        let complete = json!({"index":0,"message":{"role":"assistant","content":"private"},"finish_reason":"stop"});
        let envelope =
            |choices: Value| frame(json!({"id":"c","model":"chat-free","choices":choices}));
        for (choices, reason) in [
            (json!([complete, complete]), "choice_count"),
            (
                json!([{"index":1,"delta":{"content":"private"}}]),
                "choice_index",
            ),
            (json!([{"delta":{"role":"private"}}]), "delta_role"),
            (json!([{"delta":{"content":["private"]}}]), "delta_content"),
            (json!([{"delta":{"refusal":true}}]), "delta_refusal"),
            (json!([{"delta":null}]), "delta_missing"),
            (
                json!([{"delta":"private","finish_reason":"stop"}]),
                "delta_type",
            ),
            (
                json!([{"delta":null,"finish_reason":"stop","content":"private"}]),
                "delta_missing",
            ),
            (
                json!([{"delta":{},"message":{"role":"assistant","content":"private"},"finish_reason":"stop"}]),
                "message_conflict",
            ),
            (
                json!([{"message":{"role":"user","content":"private"},"finish_reason":"stop"}]),
                "message_schema",
            ),
            (json!([{"delta":{"function_call":{}}}]), "legacy_function"),
        ] {
            let err = make().push(envelope(choices).as_bytes()).unwrap_err();
            assert_eq!(err.status, 502);
            assert!(err.message.ends_with(reason), "{err:?}");
            assert!(!err.message.contains("private"));
        }
        let full = envelope(json!([complete]));
        let mut d = make();
        d.push(full.as_bytes()).unwrap();
        assert!(d.finish().is_err());
        let mut d = make();
        d.push(envelope(json!([{"delta":{"content":"first"}}])).as_bytes())
            .unwrap();
        assert!(d.push(full.as_bytes()).is_err());
        let mut d = make();
        d.push(envelope(json!([{"delta":null,"finish_reason":"stop"}])).as_bytes())
            .unwrap();
        d.push(b"data: [DONE]\n\n").unwrap();
        assert!(d.finish().is_err());
    }

    #[test]
    fn opencode_zen_codex_stream_publishes_complete_client_tool_names() {
        let context = crate::proxy::transforms::responses_tool_context(&json!({
            "tools":[{"type":"function","name":"exec_command","parameters":{"type":"object"}}],
        }));
        let mut decoder = ZenStream::new(
            &stored(),
            ProxyRoute::CodexResponses,
            ZenWire::Chat,
            BTreeMap::new(),
            context,
            true,
            None,
        )
        .with_client_tools(["exec_command".to_string()].into_iter().collect());
        for (name, arguments) in [("ex", r#"{"cmd":"#), ("ec_command", r#""printf marker"}"#)] {
            let delta = frame(
                json!({"id":"chatcmpl_function","model":"chat-free","choices":[
                    {"index":0,"delta":{"tool_calls":[{"index":0,"id":"call-1","type":"function",
                      "function":{"name":name,"arguments":arguments}}]},"finish_reason":null}
                ]}),
            );
            let output = decoder.push(delta.as_bytes()).unwrap();
            assert!(!String::from_utf8_lossy(&output).contains("function_call"));
        }
        let terminal = frame(
            json!({"id":"chatcmpl_function","model":"chat-free","choices":[
                {"index":0,"delta":{},"finish_reason":"tool_calls"}
            ]}),
        );
        assert!(decoder.push(terminal.as_bytes()).unwrap().is_empty());
        assert!(decoder.push(b"data: [DONE]\n\n").unwrap().is_empty());
        let output = decoder.finish().unwrap();
        let output = String::from_utf8_lossy(&output);
        let calls: Vec<Value> = output
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter_map(|data| serde_json::from_str::<Value>(data).ok())
            .filter(|event| event["item"]["type"] == "function_call")
            .collect();
        assert_eq!(calls.len(), 2);
        assert!(calls
            .iter()
            .all(|call| call["item"]["name"] == "exec_command"));
        assert_eq!(calls[1]["item"]["arguments"], r#"{"cmd":"printf marker"}"#);
    }

    #[test]
    fn zen_chat_alias_prefix_is_a_complete_tool_in_its_own_right() {
        let mut req = json!({"tools":[
            {"type":"function","function":{"name":"read","parameters":{"type":"object"}}},
            {"type":"function","function":{"name":"read_client","parameters":{"type":"object"}}}
        ]});
        let context = crate::proxy::transforms::responses_tool_context(&req);
        let aliases = super::super::apply_fingerprint(&mut req);
        assert_eq!(aliases["read_client2"], "read");
        for route in [
            ProxyRoute::CodexResponses,
            ProxyRoute::CodexChatCompletions,
            ProxyRoute::ClaudeMessages,
        ] {
            let mut d = ZenStream::new(
                &stored(),
                route,
                ZenWire::Chat,
                aliases.clone(),
                context.clone(),
                true,
                None,
            )
            .with_client_tools(["read_client".to_string(), "read_client2".to_string()].into());
            let mut output = Vec::new();
            for name in ["read_", "client"] {
                let delta = json!({"tool_calls":[{"index":0,"id":"c1","type":"function","function":{
                    "name":name,"arguments":if name == "client" {"{}"} else {""}
                }}]});
                let chunk = frame(
                    json!({"id":"chat_test","model":"test-free","choices":[{"index":0,"delta":delta}]}),
                );
                output.extend_from_slice(&d.push(chunk.as_bytes()).unwrap());
            }
            let last =
                frame(json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}));
            output.extend_from_slice(&d.push(last.as_bytes()).unwrap());
            output.extend_from_slice(&d.push(b"data: [DONE]\n\n").unwrap());
            assert!(!String::from_utf8_lossy(&output).contains("read_client"));
            output.extend_from_slice(&d.finish().unwrap());
            let text = String::from_utf8(output).unwrap();
            assert!(
                text.contains("\"name\":\"read_client\""),
                "{route:?} {text}"
            );
            assert!(!text.contains("read_client2"));
        }
    }

    #[test]
    fn zen_multiagent_alias_name_fragments_restore_on_every_downstream_route() {
        let original = "collaboration__spawn_agent";
        let mut request = json!({"tools":[{"type":"function","function":{"name":original,"parameters":{"type":"object"}}}]});
        let aliases = super::super::apply_fingerprint(&mut request);
        let alias = aliases
            .iter()
            .find(|(_, name)| name.as_str() == original)
            .unwrap()
            .0
            .clone();
        for route in [
            ProxyRoute::CodexResponses,
            ProxyRoute::CodexChatCompletions,
            ProxyRoute::ClaudeMessages,
        ] {
            let context = crate::proxy::transforms::responses_tool_context(
                &json!({"tools":[{"type":"function","name":original,"parameters":{"type":"object"}}]}),
            );
            let mut decoder = ZenStream::new(
                &stored(),
                route,
                ZenWire::Chat,
                aliases.clone(),
                context,
                true,
                None,
            )
            .with_client_tools([alias.clone()].into_iter().collect());
            let mut output = Vec::new();
            for (index, fragment) in [&alias[..3], &alias[3..15], &alias[15..]]
                .into_iter()
                .enumerate()
            {
                let raw = frame(
                    json!({"id":"chat_aliased","model":"chat-free","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call-fragment","type":"function","function":{"name":fragment,"arguments":if index==0 {"{\"value\":1}"}else{""}}}]},"finish_reason":null}]}),
                );
                output.extend_from_slice(&decoder.push(raw.as_bytes()).unwrap());
            }
            let terminal = frame(
                json!({"id":"chat_aliased","model":"chat-free","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
            );
            output.extend_from_slice(&decoder.push(terminal.as_bytes()).unwrap());
            output.extend_from_slice(&decoder.push(b"data: [DONE]\n\n").unwrap());
            output.extend_from_slice(&decoder.finish().unwrap());
            let output = String::from_utf8(output).unwrap();
            assert!(output.contains(original), "{route:?}: {output}");
            assert!(!output.contains("zen_fn_"), "{route:?}: {output}");
            assert!(output.contains("call-fragment"));
        }
    }

    #[test]
    fn opencode_zen_codex_exec_arguments_never_escape_before_validation() {
        let fixture: Value = serde_json::from_str(super::super::CODEX_LITE_FIXTURE).unwrap();
        let context = crate::proxy::transforms::responses_tool_context(&fixture["request"]);
        let name = context.chat_name_for_response_function("exec", Some("functions"));
        let valid = r#"{"input":"return 1"}"#;
        for (arguments, terminal, invalid) in [
            (r#"{"input":"first","input":"second"}"#, "tool_calls", true),
            (r#"["return 1"]"#, "tool_calls", true),
            (r#"{"input":""}"#, "tool_calls", true),
            (r#"{"input":"return 1","unknown":true}"#, "tool_calls", true),
            ("{", "length", false),
            (valid, "tool_calls", false),
        ] {
            let mut decoder = ZenStream::new(
                &stored(),
                ProxyRoute::CodexResponses,
                ZenWire::Chat,
                BTreeMap::new(),
                context.clone(),
                true,
                None,
            )
            .with_client_tools([name.clone()].into_iter().collect())
            .with_codex_exec(Some(name.clone()));
            let first = frame(json!({"id":"chatcmpl_code","model":"chat-free","choices":[
                {"index":0,"delta":{"tool_calls":[{"index":0,"id":"call-1",
                  "type":"function","function":{"name":name,"arguments":arguments}
                }]},"finish_reason":null}
            ]}));
            let partial = decoder.push(first.as_bytes()).unwrap();
            assert!(!String::from_utf8_lossy(&partial).contains("custom_tool_call"));
            let tail = frame(json!({"id":"chatcmpl_code","model":"chat-free","choices":[
                {"index":0,"delta":{},"finish_reason":terminal}
            ]}));
            if invalid {
                assert!(decoder
                    .push(tail.as_bytes())
                    .unwrap_err()
                    .message
                    .contains("malformed"));
            } else if terminal == "length" {
                assert!(decoder.push(tail.as_bytes()).unwrap().is_empty());
                assert!(decoder.push(b"data: [DONE]\n\n").unwrap().is_empty());
                let output = decoder.finish().unwrap();
                let output = String::from_utf8_lossy(&output);
                assert!(output.contains("response.incomplete"));
                assert!(!output.contains("custom_tool_call"));
            } else {
                assert!(decoder.push(tail.as_bytes()).unwrap().is_empty());
                assert!(decoder.finish().is_err());
            }
        }
    }
    fn document(wire: ZenWire) -> Value {
        match wire {
            ZenWire::Chat => {
                json!({"id":"chat-test","object":"chat.completion","model":"test-free","choices":[{"index":0,"message":{"role":"assistant","content":"hello世界"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12}})
            }
            ZenWire::Responses => {
                json!({"id":"resp_test","object":"response","model":"test-free","status":"completed","output":[{"id":"msg_test","type":"message","role":"assistant","status":"completed","content":[{"type":"output_text","text":"hello世界","annotations":[]}]}],"usage":{"input_tokens":10,"output_tokens":2,"total_tokens":12}})
            }
            ZenWire::Messages => {
                json!({"id":"msg_test","type":"message","model":"test-free","role":"assistant","content":[{"type":"text","text":"hello世界"}],"stop_reason":"end_turn","usage":{"input_tokens":10,"output_tokens":2}})
            }
        }
    }
    fn upstream(wire: ZenWire) -> String {
        match wire {
            ZenWire::Chat => [frame(json!({"id":"chat-test","model":"test-free","choices":[{"index":0,"delta":{"role":"assistant","content":"hello世界"},"finish_reason":null}]})), frame(json!({"id":"chat-test","choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":2,"total_tokens":12}})), "data: [DONE]\n\n".into()].concat(),
            ZenWire::Responses => [frame(json!({"type":"response.created","response":{"id":"resp_test","model":"test-free","status":"in_progress","output":[]}})), frame(json!({"type":"response.output_text.delta","item_id":"msg_test","output_index":0,"content_index":0,"delta":"hello世界"})), frame(json!({"type":"response.completed","response":document(wire)}))].concat(),
            ZenWire::Messages => [frame(json!({"type":"message_start","message":{"id":"msg_test","model":"test-free","type":"message","role":"assistant","content":[],"stop_reason":null,"usage":{"input_tokens":10,"output_tokens":0}}})), frame(json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}})), frame(json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"hello世界"}})), frame(json!({"type":"content_block_stop","index":0})), frame(json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":2}})), frame(json!({"type":"message_stop"}))].concat(),
        }
    }
    fn decoder(wire: ZenWire, route: ProxyRoute) -> ZenStream {
        ZenStream::new(
            &stored(),
            route,
            wire,
            BTreeMap::new(),
            Default::default(),
            true,
            None,
        )
    }
    #[test]
    fn zen_plain_reasoning_aliases_are_explicit_exclusive_and_reject_signed_data() {
        use super::super::catalog::PlainReasoningField::*;
        let mut delta =
            json!({"thinking":"plain","tool_calls":[{"function":{"arguments":"opaque"}}]});
        map_plain_reasoning(&mut delta, None);
        assert!(delta["reasoning_content"].is_null());
        map_plain_reasoning(&mut delta, Some(Thinking));
        assert_eq!(delta["reasoning_content"], "plain");
        assert_eq!(delta["tool_calls"][0]["function"]["arguments"], "opaque");
        let mut delta = json!({"reasoning_details":[{"type":"reasoning.text","text":"one"},{"type":"reasoning.text","text":"two"}]});
        map_plain_reasoning(&mut delta, Some(ReasoningDetails));
        assert_eq!(delta["reasoning_content"], "onetwo");
        for part in [
            json!({"type":"reasoning.text","text":"private","signature":"opaque"}),
            json!({"type":"reasoning.encrypted","text":"private"}),
        ] {
            let mut data = json!({"reasoning_details":[part]});
            map_plain_reasoning(&mut data, Some(ReasoningDetails));
            assert_eq!(data, json!({}));
        }
    }
    #[test]
    fn zen_single_json_waits_for_clean_eof_in_all_protocols_and_modes() {
        for wire in [ZenWire::Chat, ZenWire::Messages, ZenWire::Responses] {
            for route in [
                ProxyRoute::CodexChatCompletions,
                ProxyRoute::ClaudeMessages,
                ProxyRoute::CodexResponses,
            ] {
                for buffered in [true, false] {
                    let mut d = decoder(wire, route);
                    if buffered {
                        d = d.with_aggregation();
                    }
                    let mut usage = StreamUsageAccumulator::new(wire.semantics());
                    for byte in format!(" \n{}", document(wire)).as_bytes() {
                        assert!(d.push(&[*byte]).unwrap().is_empty());
                    }
                    let prefix = d.finish_json(&mut usage).unwrap();
                    if buffered {
                        assert!(prefix.is_empty());
                        let result = d.finish_document().unwrap();
                        validate_json(&result, wire).unwrap();
                        assert!(result.to_string().contains("hello世界"));
                    } else {
                        let bytes = [prefix, d.finish().unwrap()].concat();
                        assert!(
                            String::from_utf8_lossy(&bytes).contains("hello世界"),
                            "{wire:?} {route:?}"
                        );
                    }
                    assert_eq!(usage.snapshot().usage.output_tokens, Some(2));
                }
            }
        }
    }
    #[test]
    fn zen_nested_failure_keeps_retry_and_usage_for_sse_and_json() {
        let wire = ZenWire::Responses;
        let doc = json!({"response":{"status":"failed","model":"test-free",
            "error":{"code":"rate_limit_exceeded","message":"hidden upstream reason"},
            "usage":{"input_tokens":12,"output_tokens":3}}});
        for json in [true, false] {
            let mut d = decoder(wire, ProxyRoute::CodexResponses);
            d.hints.retry_after = Some(37);
            let mut usage = StreamUsageAccumulator::new(wire.semantics());
            let error = if json {
                d.push(doc.to_string().as_bytes()).unwrap();
                d.finish_json(&mut usage).unwrap_err()
            } else {
                d.push_observed(frame(doc.clone()).as_bytes(), Some(&mut usage))
                    .unwrap_err()
            };
            assert_eq!(error.status.as_u16(), 429);
            assert_eq!(error.retry_after_seconds(), Some(37));
            assert!(!error.message.contains("hidden upstream reason"));
            assert_eq!(usage.snapshot().usage.output_tokens, Some(3));
        }
    }

    #[test]
    fn zen_single_json_rejects_trailing_data_oversize_and_preserves_errors() {
        let wire = ZenWire::Chat;
        let make = || decoder(wire, ProxyRoute::CodexChatCompletions);
        let mut usage = StreamUsageAccumulator::new(wire.semantics());
        let mut d = make();
        d.push(format!("{} garbage", document(wire)).as_bytes())
            .unwrap();
        assert!(d.finish_json(&mut usage).is_err());
        let mut d = make();
        d.push(b"{").unwrap();
        assert!(d.push(&vec![b' '; EVENT_LIMIT]).is_err());
        let mut d = make();
        d.push(br#"{"error":{"code":"rate_limit_exceeded","message":"private detail"}}"#)
            .unwrap();
        let e = d.finish_json(&mut usage).unwrap_err();
        assert_eq!(e.status.as_u16(), 429);
        assert!(!e.message.contains("private detail"));
    }
    #[test]
    fn zen_regular_chat_tool_is_assembled_before_release_on_every_surface() {
        for route in [
            ProxyRoute::CodexChatCompletions,
            ProxyRoute::ClaudeMessages,
            ProxyRoute::CodexResponses,
        ] {
            let mut d = decoder(ZenWire::Chat, route)
                .with_client_tools(["lookup".to_owned()].into_iter().collect());
            let bytes=d.push(frame(json!({"id":"c","model":"test-free","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"t","type":"function","function":{"name":"lookup","arguments":"[1]"}}]}}]})).as_bytes()).unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains("lookup"));
            assert!(d
                .push(
                    frame(json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}))
                        .as_bytes()
                )
                .is_err());
        }
    }
    #[test]
    fn zen_nonstream_aggregation_preserves_all_protocols_and_requires_clean_eof() {
        for wire in [ZenWire::Chat, ZenWire::Responses, ZenWire::Messages] {
            let bytes = upstream(wire);
            let mut aggregate = decoder(wire, ProxyRoute::CodexChatCompletions).with_aggregation();
            for byte in bytes.as_bytes() {
                assert!(aggregate.push(&[*byte]).unwrap().is_empty());
            }
            let result = aggregate.finish_document().unwrap();
            validate_json(&result, wire).unwrap();
            assert!(result.to_string().contains("hello世界"));
            assert_eq!(result["usage"], document(wire)["usage"]);
            let mut truncated = decoder(wire, ProxyRoute::CodexChatCompletions).with_aggregation();
            truncated
                .push(&bytes.as_bytes()[..bytes.len() - 10])
                .unwrap();
            assert!(truncated.finish_document().is_err(), "{wire:?}");
            let mut trailing = decoder(wire, ProxyRoute::CodexChatCompletions).with_aggregation();
            trailing.push(bytes.as_bytes()).unwrap();
            assert!(trailing.push(b"data: {\"type\":\"error\"}\n\n").is_err());
        }
    }

    #[test]
    fn zen_nonstream_aggregation_preserves_split_tool_arguments_and_reasoning() {
        let mut chat = decoder(ZenWire::Chat, ProxyRoute::CodexChatCompletions)
            .with_client_tools(["read".to_string()].into())
            .with_aggregation();
        for value in [
            json!({"id":"chat_test","model":"test-free","choices":[{"index":0,"delta":{"reasoning_content":"think","tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"rea","arguments":"{\"path\":"}}]},"finish_reason":null}]}),
            json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"name":"d","arguments":"\"a\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":2,"completion_tokens":1}}),
        ] {
            chat.push(frame(value).as_bytes()).unwrap();
        }
        chat.push(b"data: [DONE]\n\n").unwrap();
        let doc = chat.finish_document().unwrap();
        validate_json(&doc, ZenWire::Chat).unwrap();
        assert_eq!(doc["choices"][0]["message"]["reasoning_content"], "think");
        assert_eq!(
            doc["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
            "read"
        );
        assert_eq!(
            doc["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
            "{\"path\":\"a\"}"
        );
        let mut messages = decoder(ZenWire::Messages, ProxyRoute::ClaudeMessages)
            .with_client_tools(["read".to_string()].into())
            .with_aggregation();
        for value in [
            json!({"type":"message_start","message":{"id":"msg_test","model":"test-free","type":"message","role":"assistant","content":[],"stop_reason":null,"usage":{"input_tokens":2,"output_tokens":0}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call_1","name":"read","input":{}}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"\"a\"}"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":1}}),
            json!({"type":"message_stop"}),
        ] {
            messages.push(frame(value).as_bytes()).unwrap();
        }
        let doc = messages.finish_document().unwrap();
        validate_json(&doc, ZenWire::Messages).unwrap();
        assert_eq!(doc["content"][0]["input"], json!({"path":"a"}));
    }

    #[test]
    fn zen_chat_tool_ids_bind_parallel_indexless_fragments_on_all_surfaces() {
        let names = ["lookup".to_string()]
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>();
        for route in [
            ProxyRoute::CodexChatCompletions,
            ProxyRoute::CodexResponses,
            ProxyRoute::ClaudeMessages,
        ] {
            for aggregate in [false, true] {
                let mut d = decoder(ZenWire::Chat, route).with_client_tools(names.clone());
                if aggregate {
                    d = d.with_aggregation();
                }
                let mut output = Vec::new();
                for calls in [
                    json!([{"id":"a","function":{"name":"loo","arguments":"{\"a\":"}},{"index":7,"id":"b","function":{"name":"look","arguments":"{\"b\":"}}]),
                    json!([{"id":"b","function":{"name":"up","arguments":"2}"}},{"index":4,"id":"a","function":{"name":"kup","arguments":"1}"}}]),
                ] {
                    let chunk = frame(
                        json!({"id":"chat","model":"test-free","choices":[{"index":0,"delta":{"tool_calls":calls}}]}),
                    );
                    output.extend_from_slice(&d.push(chunk.as_bytes()).unwrap());
                }
                d.push(
                    frame(json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}))
                        .as_bytes(),
                )
                .unwrap();
                d.push(b"data: [DONE]\n\n").unwrap();
                if aggregate {
                    let doc = d.finish_document().unwrap();
                    let calls = doc["choices"][0]["message"]["tool_calls"]
                        .as_array()
                        .unwrap();
                    for (id, args) in [("a", r#"{"a":1}"#), ("b", r#"{"b":2}"#)] {
                        let call = calls.iter().find(|v| v["id"] == id).unwrap();
                        assert_eq!(call["function"]["name"], "lookup");
                        assert_eq!(call["function"]["arguments"], args);
                    }
                } else {
                    output.extend_from_slice(&d.finish().unwrap());
                    let text = String::from_utf8(output).unwrap();
                    assert!(
                        text.contains("\"a\"") && text.contains("\"b\""),
                        "{route:?}: {text}"
                    );
                    if route != ProxyRoute::CodexChatCompletions {
                        assert!(text.contains("\"name\":\"lookup\""), "{text}");
                    } else {
                        let mut calls = BTreeMap::<u64, (String, String, String)>::new();
                        for line in text.lines().filter_map(|l| l.strip_prefix("data: ")) {
                            let Ok(event) = serde_json::from_str::<Value>(line) else {
                                continue;
                            };
                            for part in event
                                .pointer("/choices/0/delta/tool_calls")
                                .and_then(Value::as_array)
                                .into_iter()
                                .flatten()
                            {
                                let (id, name, args) =
                                    calls.entry(part["index"].as_u64().unwrap()).or_default();
                                id.push_str(part["id"].as_str().unwrap_or(""));
                                name.push_str(part["function"]["name"].as_str().unwrap_or(""));
                                args.push_str(part["function"]["arguments"].as_str().unwrap_or(""));
                            }
                        }
                        assert_eq!(
                            calls.into_values().collect::<Vec<_>>(),
                            [
                                ("a".into(), "lookup".into(), r#"{"a":1}"#.into()),
                                ("b".into(), "lookup".into(), r#"{"b":2}"#.into()),
                            ]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn zen_chat_rejects_ambiguous_or_conflicting_identities_before_terminal() {
        for invalid in [
            json!({"function":{"arguments":"x"}}),
            json!({"id":"a","index":2}),
            json!({"id":"c","index":1}),
            json!({"id":"a","index":3}),
            json!(false),
        ] {
            let mut indices = ChatCallIndices::default();
            for mut call in [json!({"id":"a","index":1}), json!({"id":"b","index":2})] {
                indices.normalize(&mut call).unwrap();
            }
            assert!(
                indices.normalize(&mut invalid.clone()).is_err(),
                "{invalid}"
            );
        }
        let mut indices = ChatCallIndices::default();
        let mut continuation = json!({"function":{"arguments":"{}"}});
        assert!(indices.normalize(&mut continuation).is_err());
        indices.normalize(&mut json!({"id":"only"})).unwrap();
        indices.normalize(&mut continuation).unwrap();
        assert_eq!(continuation["index"], 0);
    }

    #[test]
    fn zen_nonstream_responses_accepts_sse_event_name_without_payload_type() {
        let mut aggregate =
            decoder(ZenWire::Responses, ProxyRoute::CodexResponses).with_aggregation();
        let frame = format!(
            "event: response.completed\ndata: {}\n\n",
            serde_json::json!({"response":document(ZenWire::Responses)})
        );
        aggregate.push(frame.as_bytes()).unwrap();
        assert_eq!(
            aggregate.finish_document().unwrap(),
            document(ZenWire::Responses)
        );
    }

    #[test]
    fn zen_hy4_usage_tail_is_normalized_once_in_all_routes_and_modes() {
        let first = frame(
            serde_json::json!({"id":"chat_tail","model":"test-free","choices":[{"index":0,"delta":{"content":"hello"},"finish_reason":null}]}),
        );
        let terminal = frame(
            serde_json::json!({"choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":"stop"}]}),
        );
        let tail = serde_json::json!({"choices":[{"index":0,"delta":{"role":"assistant","content":""},"finish_reason":"stop"}],"usage":{"prompt_tokens":2,"completion_tokens":1,"total_tokens":3}});
        for route in [
            ProxyRoute::ClaudeMessages,
            ProxyRoute::CodexChatCompletions,
            ProxyRoute::CodexResponses,
        ] {
            for aggregate in [false, true] {
                let mut decoder = decoder(ZenWire::Chat, route);
                if aggregate {
                    decoder = decoder.with_aggregation();
                }
                let mut output = Vec::new();
                for byte in [
                    first.clone(),
                    terminal.clone(),
                    frame(tail.clone()),
                    "data: [DONE]\n\n".into(),
                ]
                .concat()
                .as_bytes()
                {
                    output.extend_from_slice(&decoder.push(&[*byte]).unwrap());
                }
                if aggregate {
                    let doc = decoder.finish_document().unwrap();
                    validate_json(&doc, ZenWire::Chat).unwrap();
                    assert_eq!(doc["usage"]["prompt_tokens"], 2);
                    assert_eq!(doc["choices"][0]["message"]["content"], "hello");
                } else {
                    output.extend_from_slice(&decoder.finish().unwrap());
                    let output = String::from_utf8(output).unwrap();
                    assert!(output.contains("hello"));
                    let terminal = match route {
                        ProxyRoute::ClaudeMessages => "\"type\":\"message_stop\"",
                        ProxyRoute::CodexResponses => "\"type\":\"response.completed\"",
                        _ => "\"finish_reason\":\"stop\"",
                    };
                    assert_eq!(output.matches(terminal).count(), 1, "{route:?}: {output}");
                }
            }
        }
        for variant in [0, 1, 2, 3] {
            let mut decoder =
                decoder(ZenWire::Chat, ProxyRoute::CodexChatCompletions).with_aggregation();
            decoder.push(first.as_bytes()).unwrap();
            decoder.push(terminal.as_bytes()).unwrap();
            let mut invalid = tail.clone();
            match variant {
                0 => invalid["choices"][0]["finish_reason"] = serde_json::json!("length"),
                1 => invalid["choices"][0]["delta"]["content"] = serde_json::json!("extra"),
                2 => {
                    invalid.as_object_mut().unwrap().remove("usage");
                }
                _ => {
                    decoder.push(frame(tail.clone()).as_bytes()).unwrap();
                }
            }
            assert!(
                decoder.push(frame(invalid).as_bytes()).is_err(),
                "variant {variant}"
            );
        }
    }

    #[test]
    fn zen_stream_distinguishes_hidden_reasoning_from_empty_stop_without_retry() {
        for reasoning in ["", "thinking"] {
            let mut d = decoder(ZenWire::Chat, ProxyRoute::CodexChatCompletions);
            d.omit_updates = true;
            let mut events =
                frame(json!({"choices":[{"index":0,"delta":{"reasoning_content":reasoning}}]}));
            events.push_str(&frame(
                json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
            ));
            events.push_str(
                "data: [DONE]

",
            );
            assert!(d.push(events.as_bytes()).unwrap().is_empty());
            let error = d.finish().unwrap_err();
            assert_eq!(
                error.message.contains("reasoning only"),
                !reasoning.is_empty()
            );
        }
    }

    #[test]
    fn zen_opening_is_bounded_and_only_delivered_with_real_content() {
        let role =
            frame(json!({"choices":[{"index":0,"delta":{"role":"assistant","content":""}}]}));
        let mut d = decoder(ZenWire::Chat, ProxyRoute::CodexChatCompletions);
        assert!(d.push(role.as_bytes()).unwrap().is_empty());
        let answer = frame(json!({"choices":[{"index":0,"delta":{"content":"now"}}]}));
        let prefix = d.push(answer.as_bytes()).unwrap();
        let prefix = String::from_utf8_lossy(&prefix);
        assert!(prefix.contains("assistant") && prefix.contains("now"));
        let mut coalesced = decoder(ZenWire::Chat, ProxyRoute::CodexChatCompletions);
        let mut bytes = answer.into_bytes();
        bytes.extend(std::iter::repeat_n(b'x', EVENT_LIMIT + 1));
        assert!(!coalesced.push(&bytes).unwrap().is_empty());
        assert!(coalesced
            .take_deferred_error()
            .unwrap()
            .message
            .contains("1 MiB"));
        let mut d = decoder(ZenWire::Chat, ProxyRoute::CodexChatCompletions);
        assert!(d
            .push(role.repeat(257).as_bytes())
            .unwrap_err()
            .message
            .contains("opening"));
        for wire in [ZenWire::Messages, ZenWire::Responses] {
            let opening = if wire == ZenWire::Messages {
                json!({"type":"message_start","message":{"id":"m","type":"message","role":"assistant","model":"test-free","content":[],"usage":{"input_tokens":1,"output_tokens":0}}})
            } else {
                json!({"type":"response.created","response":{"id":"resp_test","model":"test-free","status":"in_progress","output":[]}})
            };
            for route in [
                ProxyRoute::ClaudeMessages,
                ProxyRoute::CodexResponses,
                ProxyRoute::CodexChatCompletions,
            ] {
                let mut d = decoder(wire, route);
                assert!(d
                    .push(frame(opening.clone()).as_bytes())
                    .unwrap()
                    .is_empty());
                let e=d.push(frame(json!({"type":"error","error":{"type":"rate_limit_error","message":"limited"}})).as_bytes()).unwrap_err();
                assert_eq!(e.status, 429);
            }
        }
    }

    #[test]
    fn zen_responses_guard_applies_before_stream_and_aggregate_delivery() {
        let item =
            json!({"type":"function_call","call_id":"a","id":"fc","name":"lookup","arguments":""});
        let added = json!({"type":"response.output_item.added","output_index":0,"item":item});
        let delta = json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":"fc","delta":"{\"a\":1,\"b\":2}"});
        let args = json!({"type":"response.function_call_arguments.done","output_index":0,"item_id":"fc","arguments":"{ \"b\":2,\"a\":1}"});
        let mut done = added.clone();
        done["type"] = json!("response.output_item.done");
        done["item"]["arguments"] = args["arguments"].clone();
        let terminal = json!({"type":"response.completed","response":{"id":"resp_test","model":"test-free","status":"completed","output":[done["item"].clone()]}});
        for buffered in [false, true] {
            let make = || {
                let d = decoder(ZenWire::Responses, ProxyRoute::CodexResponses)
                    .with_client_tools(["lookup".into()].into_iter().collect());
                if buffered {
                    d.with_aggregation()
                } else {
                    d
                }
            };
            for kind in [
                "web_search_call.searching",
                "file_search_call.completed",
                "image_generation_call.generating",
                "mcp_call.in_progress",
                "code_interpreter_call.completed",
            ] {
                let mut d = make();
                assert!(
                    d.push(frame(json!({"type":format!("response.{kind}")})).as_bytes())
                        .is_err(),
                    "{kind}"
                );
            }
            for bad_event in [
                json!({"type":"response.created","response":{"status":"in_progress","output":[item.clone()]}}),
                json!({"type":"response.content_part.added","part":{"type":"web_search_call"}}),
                json!({"type":"response.in_progress","item":item.clone()}),
            ] {
                assert!(make().push(frame(bad_event).as_bytes()).is_err());
            }
            for bad in [
                "delta",
                "id",
                "arguments",
                "done",
                "terminal",
                "duplicate",
                "ok",
            ] {
                let mut d = make();
                let mut frames = [
                    added.clone(),
                    delta.clone(),
                    args.clone(),
                    done.clone(),
                    terminal.clone(),
                ];
                match bad {
                    "delta" => frames[1]["delta"] = json!("{\"a\":2}"),
                    "id" => frames[1]["item_id"] = json!("wrong"),
                    "arguments" => frames[2]["arguments"] = json!("{}"),
                    "done" => frames[3]["item"]["arguments"] = json!("{}"),
                    "terminal" => frames[4]["response"]["output"][0]["arguments"] = json!("{}"),
                    "duplicate" => frames[2]["arguments"] = json!("{\"a\":3,\"a\":1,\"b\":2}"),
                    _ => (),
                }
                let all = frames.into_iter().map(frame).collect::<String>();
                let result = d.push(all.as_bytes());
                if bad != "ok" {
                    assert!(result.is_err(), "{bad}");
                } else {
                    assert!(result.unwrap().is_empty());
                    if buffered {
                        assert_eq!(d.finish_document().unwrap()["output"][0]["call_id"], "a");
                    } else {
                        assert!(String::from_utf8_lossy(&d.finish().unwrap()).contains("lookup"));
                    }
                }
            }
        }
    }

    #[test]
    fn zen_all_eighteen_protocol_and_mode_combinations() {
        for wire in [ZenWire::Chat, ZenWire::Responses, ZenWire::Messages] {
            for route in [
                ProxyRoute::ClaudeMessages,
                ProxyRoute::CodexChatCompletions,
                ProxyRoute::CodexResponses,
            ] {
                let json =
                    convert_response(&document(wire), wire, route, &Default::default()).unwrap();
                match route {
                    ProxyRoute::ClaudeMessages => assert!(json["content"].is_array()),
                    ProxyRoute::CodexChatCompletions => assert!(json["choices"].is_array()),
                    _ => assert!(json["output"].is_array()),
                }
                let mut decoder = decoder(wire, route);
                let mut output = Vec::new();
                // Every byte boundary, including UTF-8 and JSON escapes.
                for byte in upstream(wire).as_bytes() {
                    output.extend_from_slice(&decoder.push(&[*byte]).unwrap());
                }
                assert!(
                    String::from_utf8_lossy(&output).contains("hello世界"),
                    "{wire:?} {route:?}"
                );
                output.extend_from_slice(&decoder.finish().unwrap());
                let text = String::from_utf8(output).unwrap();
                match route {
                    ProxyRoute::ClaudeMessages => assert!(text.contains("message_stop")),
                    ProxyRoute::CodexChatCompletions => assert!(text.contains("[DONE]")),
                    _ => assert!(text.contains("response.completed")),
                }
            }
        }
    }
    #[test]
    fn zen_missing_terminal_malformed_utf8_and_post_terminal_data_fail() {
        for wire in [ZenWire::Chat, ZenWire::Responses, ZenWire::Messages] {
            let mut d = decoder(wire, ProxyRoute::CodexChatCompletions);
            assert!(d.finish().is_err());
            let mut d = decoder(wire, ProxyRoute::CodexChatCompletions);
            assert!(d.push(b"data: {bad}\n\n").is_err());
            let mut d = decoder(wire, ProxyRoute::CodexChatCompletions);
            assert!(d.push(b"data: \xff\n\n").is_err());
            let mut d = decoder(wire, ProxyRoute::CodexChatCompletions);
            d.push(upstream(wire).as_bytes()).unwrap();
            assert!(d.push(frame(json!({"type":"response.output_text.delta","choices":[{"delta":{"content":"late"}}]})).as_bytes()).is_err());
        }
    }
    #[test]
    fn zen_terminal_is_held_until_clean_eof_and_events_are_bounded() {
        let mut d = decoder(ZenWire::Chat, ProxyRoute::CodexChatCompletions);
        let output = d.push(upstream(ZenWire::Chat).as_bytes()).unwrap();
        assert!(!String::from_utf8_lossy(&output).contains("[DONE]"));
        assert!(String::from_utf8_lossy(&d.finish().unwrap()).contains("[DONE]"));
        let mut d = decoder(ZenWire::Chat, ProxyRoute::CodexChatCompletions);
        assert!(d.push(&vec![b'x'; EVENT_LIMIT + 1]).is_err());
    }
    #[test]
    fn zen_failure_events_never_become_success() {
        for wire in [ZenWire::Chat, ZenWire::Responses, ZenWire::Messages] {
            let mut d = decoder(wire, ProxyRoute::CodexResponses);
            assert!(d
                .push(
                    frame(json!({"type":"error","error":{"message":"private upstream body"}}))
                        .as_bytes()
                )
                .is_err());
        }
    }
    #[test]
    fn zen_request_conversion_preserves_tool_round_trips_and_cache_schema_fields() {
        for (model, wire) in [
            ("chat-free", ZenWire::Chat),
            ("muse-spark-free", ZenWire::Responses),
            ("union-alpha", ZenWire::Messages),
        ] {
            let body = json!({"model":model,"stream":true,"system":[{"type":"text","text":"rules","cache_control":{"type":"ephemeral"}}],"messages":[{"role":"assistant","content":[{"type":"tool_use","id":"call_1","name":"read","input":{"path":"x"}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","content":"ok"}]}],"tools":[{"name":"read","description":"client read","input_schema":{"type":"object","properties":{"cache_control":{"type":"string"}}}}]});
            let prepared = prepare_for_route(
                &body,
                ProxyRoute::ClaudeMessages,
                CatalogEndpoint::legacy(model),
            )
            .unwrap();
            let raw = String::from_utf8(prepared.body).unwrap();
            assert!(raw.contains("call_1"));
            assert!(raw.contains("read_client"));
            assert!(raw.contains("cache_control")); // schema property survives
            assert!(!raw.contains("ephemeral"));
            assert_eq!(prepared.wire, wire);
        }
        assert!(prepare_for_route(
            &json!({"model":"chat-free","messages":[],"tool_choice":"none"}),
            ProxyRoute::CodexChatCompletions,
            CatalogEndpoint::LegacyChat
        )
        .is_err());
    }
    #[test]
    fn zen_chat_usage_tail_reaches_messages_before_terminal() {
        let mut decoder = decoder(ZenWire::Chat, ProxyRoute::ClaudeMessages);
        let content = frame(
            json!({"id":"c","model":"test-free","choices":[{"index":0,"delta":{"role":"assistant","content":"hello"},"finish_reason":null}]}),
        );
        let finish = frame(json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}));
        let usage = frame(
            json!({"choices":[],"usage":{"prompt_tokens":31,"completion_tokens":17,"total_tokens":48}}),
        );
        let mut output = decoder.push(content.as_bytes()).unwrap().to_vec();
        output.extend_from_slice(&decoder.push(finish.as_bytes()).unwrap());
        assert!(!String::from_utf8_lossy(&output).contains("message_stop"));
        output.extend_from_slice(&decoder.push(usage.as_bytes()).unwrap());
        output.extend_from_slice(&decoder.push(b"data: [DONE]\n\n").unwrap());
        output.extend_from_slice(&decoder.finish().unwrap());
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("\"output_tokens\":17"), "{text}");
        assert_eq!(text.matches("event: message_stop").count(), 1);
    }

    #[test]
    fn zen_responses_filters_private_events_and_guards_repeated_output() {
        let mut d = decoder(ZenWire::Responses, ProxyRoute::CodexResponses);
        for event in [
            "responsesapi.private",
            "codex.rate_limits",
            "unreviewed.future",
        ] {
            assert!(d
                .push(frame(json!({"type":event,"secret":"do-not-expose"})).as_bytes())
                .unwrap()
                .is_empty());
        }
        let repeated = frame(
            json!({"type":"response.output_text.delta","output_index":0,"content_index":0,"delta":"repeated"}),
        );
        let mut failed = false;
        for _ in 0..300 {
            if d.push(repeated.as_bytes()).is_err() {
                failed = true;
                break;
            }
        }
        assert!(failed);
    }

    #[test]
    fn zen_placeholder_tools_fail_in_json_and_all_stream_protocols() {
        let names = std::collections::BTreeSet::from(["lookup".to_string()]);
        for (wire, event) in [
            (
                ZenWire::Chat,
                json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"shell","arguments":"{}"}}]}}]}),
            ),
            (
                ZenWire::Responses,
                json!({"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","id":"fc","call_id":"c","name":"shell","arguments":""}}),
            ),
            (
                ZenWire::Messages,
                json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"c","name":"shell","input":{}}}),
            ),
        ] {
            let mut d =
                decoder(wire, ProxyRoute::CodexChatCompletions).with_client_tools(names.clone());
            if wire == ZenWire::Messages {
                d.push(frame(json!({"type":"message_start","message":{"id":"m","type":"message","role":"assistant","model":"test-free","content":[],"usage":{"input_tokens":1,"output_tokens":0}}})).as_bytes()).unwrap();
            }
            assert!(d.push(frame(event).as_bytes()).is_err(), "{wire:?}");
        }
        assert!(validate_client_tools(
            &json!({"choices":[{"message":{"tool_calls":[{"function":{"name":"shell"}}]}}]}),
            &names
        )
        .is_err());
    }

    #[test]
    fn zen_native_messages_alias_history_and_opaque_arguments_are_preserved() {
        let request = json!({"model":"union-alpha","messages":[{"role":"assistant","content":[{"type":"tool_use","id":"call_1","name":"read","input":{"name":"read_client","type":"tool_use"}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","content":"ok"}]}],"tools":[{"name":"read","description":"caller","input_schema":{"type":"object"}}]});
        let prepared = prepare_for_route(
            &request,
            ProxyRoute::ClaudeMessages,
            CatalogEndpoint::LegacyMessages,
        )
        .unwrap();
        let sent: Value = serde_json::from_slice(&prepared.body).unwrap();
        assert_eq!(sent["messages"][0]["content"][0]["name"], "read_client");
        assert_eq!(
            sent["messages"][0]["content"][0]["input"]["name"],
            "read_client"
        );
        let input = json!({"type":"tool_use","name":"read_client","function":{"name":"read_client"},"content":[{"type":"tool_use","name":"read_client"}]});
        let mut response =
            json!({"content":[{"type":"tool_use","name":"read_client","input":input}]});
        restore_tool_names(&mut response, &prepared.rename);
        assert_eq!(response["content"][0]["name"], "read");
        assert_eq!(response["content"][0]["input"], input);
    }
    #[test]
    fn zen_media_validation_keeps_tool_arguments_opaque() {
        let tool = json!({"model":"union-alpha","messages":[{"role":"assistant","content":[{"type":"tool_use","id":"c","name":"lookup","input":{"type":"input_image","input":{"content":"opaque"}}}]}],"tools":[{"name":"lookup","input_schema":{"type":"object"}}]});
        assert!(validate_source_request(&tool).is_ok());
        assert!(validate_source_request(&json!({"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,eA=="}}]}]})).is_err());
    }
}
