#![allow(clippy::items_after_test_module)]

pub(super) mod compat;
pub(super) mod errors;
pub(super) mod media;
pub(super) mod results;
use std::collections::BTreeSet;

use axum::http::{HeaderMap, Method, StatusCode};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use bytes::Bytes;
use rand::RngCore;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::response_semantics::{self, SemanticObservation};
use super::{ProxyError, ProxyRoute};
use crate::domain::grok_cli::{
    grok_cli_user_agent, grok_cli_version, GROK_CLI_BASE_URL, GROK_CLI_CLIENT_IDENTIFIER,
    GROK_CLI_TOKEN_AUTH,
};
use crate::domain::providers::model_routing::{
    grok_requires_explicit_model_selection, normalize_grok_model, DEFAULT_GROK_MODEL,
};

pub(super) const MAX_REFUSAL_BODY_BYTES: usize = 16 * 1024;
const GROK_API_BASE: &str = "https://api.x.ai/v1";
const GROK_WS_URL: &str = "wss://api.x.ai/v1/responses";
const GROK_VIDEO_REQUEST_ID_MAX_LEN: usize = 128;
const GROK_SSE_INSPECTION_MAX_FRAME_BYTES: usize = 64 * 1024;
const GROK_SSE_INSPECTION_MAX_FRAME_LINES: usize = 128;
const GROK_SSE_MAX_COMPLETED_SEARCHES: usize = 256;
const GROK_SSE_MAX_SEARCH_KEY_BYTES: usize = 512;
const GROK_QUALITY_DUMP_MIN_VISIBLE_CHARS: usize = 1024;
const GROK_ENCRYPTED_HISTORY_MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct GrokQualityObservation {
    pub outcome: &'static str,
    pub has_terminal: bool,
    pub has_tool: bool,
    pub has_visible_text: bool,
    pub visible_length_bucket: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GrokQualityTerminal {
    None,
    Completed,
    Other,
}

#[derive(Debug)]
pub(super) struct GrokQualityObserver {
    streaming: bool,
    observable: bool,
    saw_response_shape: bool,
    terminal: GrokQualityTerminal,
    has_tool: bool,
    has_reasoning: bool,
    visible_chars: usize,
    visible_fragments: u8,
    saw_text_delta: bool,
    saw_text_done: bool,
    saw_refusal_delta: bool,
    saw_refusal_done: bool,
    reported: bool,
}

impl GrokQualityObserver {
    pub(super) fn new(streaming: bool) -> Self {
        Self {
            streaming,
            observable: true,
            saw_response_shape: false,
            terminal: GrokQualityTerminal::None,
            has_tool: false,
            has_reasoning: false,
            visible_chars: 0,
            visible_fragments: 0,
            saw_text_delta: false,
            saw_text_done: false,
            saw_refusal_delta: false,
            saw_refusal_done: false,
            reported: false,
        }
    }

    pub(super) fn observe_json_bytes(&mut self, body: &[u8]) -> bool {
        let Ok(value) = serde_json::from_slice::<Value>(body) else {
            return false;
        };
        self.observe_value(&value);
        true
    }

    pub(super) fn observe_value(&mut self, value: &Value) {
        if self.terminal != GrokQualityTerminal::None {
            return;
        }
        let event_type = value.get("type").and_then(Value::as_str);
        if event_type.is_some_and(|kind| kind.starts_with("response."))
            || value.get("output").is_some()
            || value.get("status").is_some()
            || value.get("response").is_some()
        {
            self.saw_response_shape = true;
        }

        if grok_response_is_completed(value) {
            self.terminal = GrokQualityTerminal::Completed;
        } else if matches!(
            response_semantics::classify_value(value),
            SemanticObservation::Failure(_)
                | SemanticObservation::ErrorFrame(_)
                | SemanticObservation::IncompleteTerminal
        ) || event_type == Some("response.completed")
        {
            self.terminal = GrokQualityTerminal::Other;
        }

        match event_type {
            Some("response.output_text.delta") => {
                if let Some(text) = value
                    .get("delta")
                    .and_then(Value::as_str)
                    .filter(|text| !text.trim().is_empty())
                {
                    self.saw_text_delta = true;
                    self.note_visible_text(text);
                }
            }
            Some("response.output_text.done") => {
                if let Some(text) = value
                    .get("text")
                    .or_else(|| value.get("delta"))
                    .and_then(Value::as_str)
                    .filter(|text| !text.trim().is_empty())
                {
                    if !self.saw_text_delta {
                        self.note_visible_text(text);
                    }
                    self.saw_text_done = true;
                }
            }
            Some("response.refusal.delta") => {
                if let Some(text) = value
                    .get("delta")
                    .and_then(Value::as_str)
                    .filter(|text| !text.trim().is_empty())
                {
                    self.saw_refusal_delta = true;
                    self.note_visible_text(text);
                }
            }
            Some("response.refusal.done") => {
                if let Some(text) = value
                    .get("refusal")
                    .or_else(|| value.get("delta"))
                    .and_then(Value::as_str)
                    .filter(|text| !text.trim().is_empty())
                {
                    if !self.saw_refusal_delta {
                        self.note_visible_text(text);
                    }
                    self.saw_refusal_done = true;
                }
            }
            Some(kind)
                if kind.starts_with("response.reasoning")
                    || kind.starts_with("response.thinking") =>
            {
                self.has_reasoning = true;
            }
            Some("response.output_item.added" | "response.output_item.done") => {
                if let Some(item) = value.get("item") {
                    self.observe_output_item(item, !self.saw_text_delta && !self.saw_text_done);
                }
            }
            Some(
                "response.completed" | "response.done" | "response.failed" | "response.incomplete",
            ) => {
                self.observe_response_snapshot(value.get("response").unwrap_or(value));
            }
            _ => {
                let response = value.get("response").unwrap_or(value);
                self.observe_response_snapshot(response);
            }
        }
    }

    pub(super) fn take_completed_observation(&mut self) -> Option<GrokQualityObservation> {
        if self.terminal != GrokQualityTerminal::Completed {
            return None;
        }
        self.take_observation()
    }

    pub(super) fn finish(&mut self) -> Option<GrokQualityObservation> {
        if self.terminal == GrokQualityTerminal::Other {
            return None;
        }
        self.take_observation()
    }

    fn invalidate(&mut self) {
        self.observable = false;
    }

    fn take_observation(&mut self) -> Option<GrokQualityObservation> {
        if self.reported || !self.observable || !self.saw_response_shape {
            return None;
        }
        self.reported = true;
        Some(self.observation())
    }

    fn observation(&self) -> GrokQualityObservation {
        let has_visible_text = self.visible_chars > 0;
        let anomalous_dump = self.streaming
            && self.terminal == GrokQualityTerminal::Completed
            && !self.has_tool
            && self.visible_fragments == 1
            && self.visible_chars >= GROK_QUALITY_DUMP_MIN_VISIBLE_CHARS;
        let outcome = if anomalous_dump {
            "anomalous_dump"
        } else if has_visible_text && self.has_tool {
            "text_and_tool"
        } else if has_visible_text && self.visible_chars <= 7 {
            "short_text"
        } else if has_visible_text {
            "text"
        } else if self.has_tool {
            "tool_only"
        } else if self.has_reasoning {
            "reasoning_only"
        } else {
            "empty"
        };
        GrokQualityObservation {
            outcome,
            has_terminal: self.terminal != GrokQualityTerminal::None,
            has_tool: self.has_tool,
            has_visible_text,
            visible_length_bucket: match self.visible_chars {
                0 => "0",
                1..=7 => "1_7",
                8..=31 => "8_31",
                32..=127 => "32_127",
                _ => "128_plus",
            },
        }
    }

    fn observe_response_snapshot(&mut self, response: &Value) {
        let allow_text = !self.saw_text_delta
            && !self.saw_text_done
            && !self.saw_refusal_delta
            && !self.saw_refusal_done
            && self.visible_chars == 0;
        if let Some(output) = response.get("output").and_then(Value::as_array) {
            for item in output {
                self.observe_output_item(item, allow_text);
            }
        }
    }

    fn observe_output_item(&mut self, item: &Value, allow_text: bool) {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
        if grok_quality_item_is_tool(kind) {
            self.has_tool = true;
            return;
        }
        if matches!(kind, "reasoning" | "thinking") {
            self.has_reasoning = true;
            return;
        }
        if kind != "message" || !allow_text {
            return;
        }
        if let Some(content) = item.get("content").and_then(Value::as_array) {
            for part in content {
                let part_type = part.get("type").and_then(Value::as_str).unwrap_or_default();
                if part_type == "refusal" {
                    if let Some(text) = part.get("refusal").and_then(Value::as_str) {
                        self.note_visible_text(text);
                    }
                } else if matches!(part_type, "output_text" | "text") {
                    if let Some(text) = part
                        .get("text")
                        .or_else(|| part.get("content"))
                        .and_then(Value::as_str)
                    {
                        self.note_visible_text(text);
                    }
                } else if matches!(part_type, "reasoning" | "thinking") {
                    self.has_reasoning = true;
                }
            }
        }
    }

    fn note_visible_text(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let remaining = GROK_QUALITY_DUMP_MIN_VISIBLE_CHARS.saturating_sub(self.visible_chars);
        let observed = text.chars().take(remaining.saturating_add(1)).count();
        self.visible_chars = self
            .visible_chars
            .saturating_add(observed)
            .min(GROK_QUALITY_DUMP_MIN_VISIBLE_CHARS);
        self.visible_fragments = self.visible_fragments.saturating_add(1).min(2);
    }
}

fn grok_quality_item_is_tool(kind: &str) -> bool {
    matches!(
        kind,
        "function_call"
            | "custom_tool_call"
            | "web_search_call"
            | "x_search_call"
            | "tool_search_call"
            | "computer_call"
            | "file_search_call"
            | "code_interpreter_call"
            | "local_shell_call"
            | "shell_call"
            | "apply_patch_call"
            | "mcp_call"
    ) || (kind.ends_with("_call") && !matches!(kind, "message" | "reasoning" | "thinking"))
}

pub(super) fn grok_quality_observation(body: &[u8]) -> Option<GrokQualityObservation> {
    let mut observer = GrokQualityObserver::new(false);
    observer.observe_json_bytes(body).then_some(())?;
    observer.take_completed_observation()
}

#[derive(Debug)]
pub(super) struct GrokResponsesSseInspector {
    hosted_tools: HostedSearchTools,
    normalize_ping: bool,
    leading_bom_checked: bool,
    leading_bom_prefix: Vec<u8>,
    buffer: Vec<u8>,
    passthrough_oversized_frame: bool,
    passthrough_tail: Vec<u8>,
    completed_searches: BTreeSet<String>,
    search_observation_pending: bool,
    pub(super) terminal_search: Option<bool>,
    quality_observer: GrokQualityObserver,
}

impl Default for GrokResponsesSseInspector {
    fn default() -> Self {
        Self::new(true)
    }
}

impl GrokResponsesSseInspector {
    pub(super) fn new(normalize_ping: bool) -> Self {
        Self {
            hosted_tools: HostedSearchTools::default(),
            normalize_ping,
            leading_bom_checked: false,
            leading_bom_prefix: Vec::new(),
            buffer: Vec::new(),
            passthrough_oversized_frame: false,
            passthrough_tail: Vec::new(),
            completed_searches: BTreeSet::new(),
            search_observation_pending: false,
            terminal_search: None,
            quality_observer: GrokQualityObserver::new(true),
        }
    }

    pub(super) fn with_tools(mut self, tools: HostedSearchTools) -> Self {
        self.hosted_tools = tools;
        self
    }

    pub(super) fn retained_bytes(&self) -> usize {
        let search_keys = self.completed_searches.iter().fold(
            self.completed_searches.len().saturating_mul(
                std::mem::size_of::<String>().saturating_add(std::mem::size_of::<usize>() * 4),
            ),
            |bytes, key| bytes.saturating_add(key.capacity()),
        );
        self.leading_bom_prefix
            .capacity()
            .saturating_add(self.buffer.capacity())
            .saturating_add(self.passthrough_tail.capacity())
            .saturating_add(search_keys)
    }

    pub(super) fn push(&mut self, chunk: Bytes) -> Bytes {
        let mut output = Vec::with_capacity(chunk.len());
        let mut remaining = chunk.as_ref();
        if !self.leading_bom_checked {
            const BOM: &[u8; 3] = b"\xef\xbb\xbf";
            while self.leading_bom_prefix.len() < BOM.len() && !remaining.is_empty() {
                self.leading_bom_prefix.push(remaining[0]);
                remaining = &remaining[1..];
                if !BOM.starts_with(&self.leading_bom_prefix) {
                    break;
                }
            }
            if self.leading_bom_prefix.as_slice() == BOM {
                self.leading_bom_prefix.clear();
                self.leading_bom_checked = true;
            } else if !BOM.starts_with(&self.leading_bom_prefix) {
                self.leading_bom_checked = true;
            } else {
                return Bytes::new();
            }
        }
        let prefix = std::mem::take(&mut self.leading_bom_prefix);
        self.push_segment(&prefix, &mut output);
        self.push_segment(remaining, &mut output);
        Bytes::from(output)
    }

    fn push_segment(&mut self, mut remaining: &[u8], output: &mut Vec<u8>) {
        while !remaining.is_empty() {
            if self.passthrough_oversized_frame {
                let consumed = self.forward_oversized_frame(remaining, output);
                remaining = &remaining[consumed..];
                continue;
            }

            let room = GROK_SSE_INSPECTION_MAX_FRAME_BYTES
                .saturating_add(4)
                .saturating_sub(self.buffer.len())
                .max(1);
            let take = remaining.len().min(room);
            self.buffer.extend_from_slice(&remaining[..take]);
            remaining = &remaining[take..];
            self.drain_complete_frames(output);

            if self.buffer.len() > GROK_SSE_INSPECTION_MAX_FRAME_BYTES
                || sse_frame_line_count(&self.buffer) > GROK_SSE_INSPECTION_MAX_FRAME_LINES
            {
                self.quality_observer.invalidate();
                output.extend_from_slice(&self.buffer);
                self.passthrough_tail = trailing_sse_boundary_prefix(&self.buffer);
                self.buffer.clear();
                self.passthrough_oversized_frame = true;
            }
        }
    }

    pub(super) fn finish(&mut self) -> Bytes {
        if !self.leading_bom_checked {
            self.buffer.append(&mut self.leading_bom_prefix);
            self.leading_bom_checked = true;
        }
        if self.passthrough_oversized_frame || self.buffer.is_empty() {
            return Bytes::new();
        }
        let frame = std::mem::take(&mut self.buffer);
        Bytes::from(self.process_frame(&frame, frame.len()))
    }

    pub(super) fn take_search_observation(&mut self) -> bool {
        std::mem::take(&mut self.search_observation_pending)
    }

    pub(super) fn finish_quality_observation(&mut self) -> Option<GrokQualityObservation> {
        self.quality_observer.finish()
    }

    #[cfg(test)]
    fn completed_search_count(&self) -> usize {
        self.completed_searches.len()
    }

    fn drain_complete_frames(&mut self, output: &mut Vec<u8>) {
        while let Some((event_end, delimiter_len)) = next_sse_frame_boundary(&self.buffer) {
            let frame_len = event_end.saturating_add(delimiter_len);
            let frame = self.buffer.drain(..frame_len).collect::<Vec<_>>();
            output.extend_from_slice(&self.process_frame(&frame, event_end));
        }
    }

    fn process_frame(&mut self, frame: &[u8], event_end: usize) -> Vec<u8> {
        let event = &frame[..event_end];
        if event.len() > GROK_SSE_INSPECTION_MAX_FRAME_BYTES
            || sse_frame_line_count(event) > GROK_SSE_INSPECTION_MAX_FRAME_LINES
        {
            return frame.to_vec();
        }
        if grok_sse_event_is_private_control(event)
            || (self.normalize_ping && grok_sse_event_is_ping(event))
        {
            return b": ping\n\n".to_vec();
        }
        if self.quality_observer.terminal != GrokQualityTerminal::None {
            return frame.to_vec();
        }
        if let Some(value) = grok_sse_json_payload(event) {
            let previous_count = self.completed_searches.len();
            observe_completed_searches(&value, &mut self.completed_searches, self.hosted_tools);
            if grok_response_is_completed(&value) {
                self.terminal_search =
                    compat::search_counts(value.get("response").unwrap_or(&value).get("usage"))
                        .map(|(web, x, _)| web > 0 || x > 0);
            }
            self.quality_observer.observe_value(&value);
            if self.completed_searches.len() > previous_count {
                self.search_observation_pending = true;
            }
        }
        frame.to_vec()
    }

    fn forward_oversized_frame(&mut self, input: &[u8], output: &mut Vec<u8>) -> usize {
        let mut recent = std::mem::take(&mut self.passthrough_tail);
        for (index, byte) in input.iter().copied().enumerate() {
            // A trailing CR might be the second CR of a CR-only boundary, or
            // the start of CRLF split across chunks. Decide before consuming
            // the first byte of the next frame.
            if byte != b'\n'
                && next_sse_frame_boundary_with_trailing_cr(&recent)
                    .is_some_and(|(start, len)| start + len == recent.len())
            {
                self.passthrough_oversized_frame = false;
                self.passthrough_tail.clear();
                return index;
            }
            output.push(byte);
            recent.push(byte);
            if next_sse_frame_boundary(&recent)
                .is_some_and(|(start, len)| start + len == recent.len())
            {
                self.passthrough_oversized_frame = false;
                self.passthrough_tail.clear();
                return index + 1;
            }
            if recent.len() > 3 {
                recent.remove(0);
            }
        }
        self.passthrough_tail = recent;
        input.len()
    }
}

const LEGACY_X_SEARCH_NAMES: [&str; 5] = [
    "x_search",
    "x_user_search",
    "x_semantic_search",
    "x_keyword_search",
    "x_thread_fetch",
];

/// Declared client tools take precedence over legacy name-only search shapes.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct HostedSearchTools {
    declared: [bool; LEGACY_X_SEARCH_NAMES.len()],
    pub(super) view_image: bool,
}

impl HostedSearchTools {
    pub(super) fn new(context: &super::transforms::ResponsesToolContext) -> Self {
        Self {
            view_image: context.tool_kind("view_image").is_some(),
            declared: LEGACY_X_SEARCH_NAMES.map(|name| context.tool_kind(name).is_some()),
        }
    }

    pub(super) fn kind(self, item: &Value) -> Option<&'static str> {
        match item.get("type")?.as_str()? {
            "web_search_call" => return Some("web_search"),
            "x_search_call" => return Some("x_search"),
            "custom_tool_call" | "function_call" => {}
            _ => return None,
        }
        let call_id = item
            .get("call_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| item["id"].as_str())
            .unwrap_or_default();
        let custom = item["type"] == "custom_tool_call";
        if custom && call_id.starts_with("xs_") {
            return Some("x_search");
        }
        if custom && call_id.starts_with("as_") {
            return Some("attachment_search");
        }
        if item
            .get("namespace")
            .and_then(Value::as_str)
            .is_some_and(|ns| !ns.is_empty())
        {
            return None;
        }
        let name = item.get("name")?.as_str()?;
        if !custom && name == "x_search" {
            return None;
        }
        let index = LEGACY_X_SEARCH_NAMES
            .iter()
            .position(|known| *known == name)?;
        (!self.declared[index]).then_some("x_search")
    }
}

pub(super) fn grok_response_has_completed_search(body: &[u8], tools: HostedSearchTools) -> bool {
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    if !grok_response_is_completed(&value) {
        return false;
    }
    if let Some((web, x, _)) =
        compat::search_counts(value.get("response").unwrap_or(&value).get("usage"))
    {
        return web > 0 || x > 0;
    }
    let mut completed = BTreeSet::new();
    observe_completed_searches(&value, &mut completed, tools);
    !completed.is_empty()
}

fn next_sse_frame_boundary(buffer: &[u8]) -> Option<(usize, usize)> {
    next_sse_frame_boundary_inner(buffer, false)
}

fn next_sse_frame_boundary_with_trailing_cr(buffer: &[u8]) -> Option<(usize, usize)> {
    next_sse_frame_boundary_inner(buffer, true)
}

fn next_sse_frame_boundary_inner(buffer: &[u8], allow_trailing_cr: bool) -> Option<(usize, usize)> {
    let mut index = 0;
    while index < buffer.len() {
        let first = match buffer[index] {
            b'\r' if buffer.get(index + 1) == Some(&b'\n') => 2,
            b'\r' | b'\n' => 1,
            _ => {
                index += 1;
                continue;
            }
        };
        let next = index + first;
        let second = match buffer.get(next) {
            Some(b'\r') if buffer.get(next + 1) == Some(&b'\n') => 2,
            Some(b'\r') if next + 1 == buffer.len() && !allow_trailing_cr => return None,
            Some(b'\r' | b'\n') => 1,
            _ => {
                index = next;
                continue;
            }
        };
        return Some((index, first + second));
    }
    None
}

fn sse_frame_line_count(frame: &[u8]) -> usize {
    let mut count: usize = 1;
    let mut index = 0;
    while index < frame.len() {
        match frame[index] {
            b'\r' => {
                count = count.saturating_add(1);
                index += usize::from(frame.get(index + 1) == Some(&b'\n'));
            }
            b'\n' => count = count.saturating_add(1),
            _ => {}
        }
        index += 1;
    }
    count
}

fn trailing_sse_boundary_prefix(frame: &[u8]) -> Vec<u8> {
    frame[frame.len().saturating_sub(3)..].to_vec()
}

fn grok_sse_event_is_ping(event: &[u8]) -> bool {
    let Ok(event) = std::str::from_utf8(event) else {
        return false;
    };
    let mut saw_ping_event = false;
    let mut data = Vec::new();
    for line in event.split(['\r', '\n']).filter(|line| !line.is_empty()) {
        if let Some(value) = line.strip_prefix("event:") {
            if saw_ping_event || value.trim() != "ping" {
                return false;
            }
            saw_ping_event = true;
        } else if let Some(value) = line.strip_prefix("data:") {
            data.push(value.trim_start());
        } else if !line.starts_with(':') {
            // Rewriting a stateful or unknown field would discard SSE metadata.
            return false;
        }
    }
    if !saw_ping_event {
        return false;
    }
    let payload = data.join("\n");
    if payload.trim().is_empty() {
        return true;
    }
    serde_json::from_str::<Value>(&payload)
        .ok()
        .is_some_and(|value| {
            let Some(object) = value.as_object() else {
                return false;
            };
            // A vendor billing ping can omit `type`, but an error or terminal
            // payload must remain visible to the downstream semantic guard.
            if matches!(
                response_semantics::classify_value(&value),
                SemanticObservation::ErrorFrame(_)
                    | SemanticObservation::Failure(_)
                    | SemanticObservation::IncompleteTerminal
                    | SemanticObservation::SuccessTerminal
            ) {
                return false;
            }
            match object.get("type") {
                None => true,
                Some(Value::String(event_type)) => event_type == "ping",
                _ => false,
            }
        })
}

fn grok_sse_event_is_private_control(event: &[u8]) -> bool {
    let Ok(event) = std::str::from_utf8(event) else {
        return false;
    };
    let mut declared_event = None;
    let mut data = Vec::new();
    for line in event.split(['\r', '\n']).filter(|line| !line.is_empty()) {
        if let Some(value) = line.strip_prefix("event:") {
            if declared_event.replace(value.trim()).is_some() {
                return false;
            }
        } else if let Some(value) = line.strip_prefix("data:") {
            data.push(value.trim_start());
        } else if !line.starts_with(':') {
            // Keep reconnect metadata and unknown fields byte-for-byte.
            return false;
        }
    }
    if declared_event.is_some_and(|kind| kind != "response.doom_loop_check") || data.is_empty() {
        return false;
    }
    serde_json::from_str::<Value>(&data.join("\n"))
        .ok()
        .is_some_and(|value| {
            value.get("type").and_then(Value::as_str) == Some("response.doom_loop_check")
                && !matches!(
                    response_semantics::classify_value(&value),
                    SemanticObservation::ErrorFrame(_)
                        | SemanticObservation::Failure(_)
                        | SemanticObservation::IncompleteTerminal
                        | SemanticObservation::SuccessTerminal
                )
        })
}

pub(super) fn grok_sse_json_payload(event: &[u8]) -> Option<Value> {
    let event = std::str::from_utf8(event).ok()?;
    let mut data = Vec::new();
    let mut declared_events = Vec::new();
    for line in event.split(['\r', '\n']).filter(|line| !line.is_empty()) {
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        let (field, raw_value) = line.split_once(':').unwrap_or((line, ""));
        let value = raw_value.strip_prefix(' ').unwrap_or(raw_value);
        match field {
            "data" => data.push(value),
            "event" => {
                if !value.trim().is_empty() {
                    declared_events.push(value.trim());
                }
            }
            "id" | "retry" => {}
            _ => {
                if data.is_empty() && declared_events.is_empty() {
                    return serde_json::from_str(event.trim())
                        .ok()
                        .filter(Value::is_object);
                }
                return None;
            }
        }
    }
    if data.is_empty() {
        return serde_json::from_str(event.trim())
            .ok()
            .filter(Value::is_object);
    }
    let value: Value = serde_json::from_str(&data.join("\n")).ok()?;
    if !value.is_object() {
        return None;
    }
    let payload_type = value.get("type").and_then(Value::as_str).map(str::trim);
    if declared_events.iter().any(|declared| {
        matches!(*declared, "ping" | "keepalive")
            || payload_type.is_some_and(|payload| payload != *declared)
    }) {
        return None;
    }
    Some(value)
}

fn observe_completed_searches(
    value: &Value,
    completed: &mut BTreeSet<String>,
    tools: HostedSearchTools,
) {
    match value.get("type").and_then(Value::as_str) {
        Some("response.output_item.done") => {
            if let Some(item) = value.get("item") {
                record_completed_search(
                    item,
                    value.get("output_index").and_then(Value::as_i64),
                    completed,
                    tools,
                );
            }
        }
        Some("response.completed") if grok_response_is_completed(value) => {
            observe_response_search_output(
                value.get("response").unwrap_or(value),
                completed,
                tools,
            );
        }
        _ if grok_response_is_completed(value) => {
            observe_response_search_output(
                value.get("response").unwrap_or(value),
                completed,
                tools,
            );
        }
        _ => {}
    }
}

fn grok_response_is_completed(value: &Value) -> bool {
    if !matches!(
        response_semantics::classify_value(value),
        SemanticObservation::SuccessTerminal
    ) {
        return false;
    }
    value
        .get("response")
        .filter(|response| response.is_object())
        .unwrap_or(value)
        .get("status")
        .and_then(Value::as_str)
        .is_none_or(|status| status == "completed")
}

fn observe_response_search_output(
    response: &Value,
    completed: &mut BTreeSet<String>,
    tools: HostedSearchTools,
) {
    let Some(output) = response.get("output").and_then(Value::as_array) else {
        return;
    };
    for (index, item) in output.iter().enumerate() {
        record_completed_search(item, i64::try_from(index).ok(), completed, tools);
    }
}

fn record_completed_search(
    item: &Value,
    output_index: Option<i64>,
    completed: &mut BTreeSet<String>,
    tools: HostedSearchTools,
) {
    let Some(kind) = tools
        .kind(item)
        .filter(|kind| matches!(*kind, "x_search" | "web_search"))
    else {
        return;
    };
    if item
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|status| !matches!(status, "completed" | "succeeded" | "done"))
    {
        return;
    }
    let key = item
        .get("id")
        .or_else(|| item.get("call_id"))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(|id| {
            if id.len().saturating_add(3) <= GROK_SSE_MAX_SEARCH_KEY_BYTES {
                format!("id:{id}")
            } else {
                let digest = Sha256::digest(id.as_bytes());
                format!("id-sha256:{}", hex::encode(&digest[..16]))
            }
        })
        .or_else(|| output_index.map(|index| format!("index:{index}:{kind}")))
        .unwrap_or_else(|| {
            let stable = json!({
                "type": item.get("type"),
                "name": item.get("name"),
                "action": item.get("action"),
                "input": item.get("input"),
            });
            let digest = Sha256::digest(stable.to_string().as_bytes());
            format!("synthetic:{kind}:{}", hex::encode(&digest[..12]))
        });
    if completed.contains(&key) || completed.len() < GROK_SSE_MAX_COMPLETED_SEARCHES {
        completed.insert(key);
    }
}

pub(super) fn wire_effort(body: &Value) -> Option<String> {
    body.pointer("/reasoning/effort")
        .or_else(|| body.get("reasoning_effort"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| {
            !v.is_empty()
                && v.len() <= 32
                && v.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .map(str::to_ascii_lowercase)
}

pub(super) struct GrokForwardContract {
    pub effective_reasoning_effort: Option<String>,
    pub session_id: Option<String>,
    pub headers: Vec<(&'static str, String)>,
    pub actual_model: String,
    pub protocol_transform: super::protocol_compat::TransformPlan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GrokReasoningCapability {
    pub supports_reasoning_effort: Option<bool>,
    pub reasoning_efforts: Vec<String>,
}

pub(super) fn set_forward_contract_turn_index(
    contract: &mut GrokForwardContract,
    turn_index: Option<u64>,
) {
    contract
        .headers
        .retain(|(name, _)| !name.eq_ignore_ascii_case("x-grok-turn-idx"));
    if let Some(turn_index) = turn_index {
        contract
            .headers
            .push(("x-grok-turn-idx", turn_index.to_string()));
    }
}

pub(super) fn apply_inference_identity(headers: &mut Vec<(String, String)>) {
    let (version, agent, mode) = crate::domain::grok_cli::inference_identity();
    headers.retain(|(name, _)| {
        !["x-grok-client-version", "user-agent", "x-grok-client-mode"]
            .iter()
            .any(|h| name.eq_ignore_ascii_case(h))
    });
    headers.push(("x-grok-client-version".into(), version));
    headers.push(("user-agent".into(), agent));
    if let Some(mode) = mode {
        headers.push(("x-grok-client-mode".into(), mode.into()));
    }
}

pub(super) fn apply_cli_identity_headers(
    headers: &mut Vec<(String, String)>,
    turn_index: Option<u64>,
) {
    for (name, value) in [
        ("user-agent", grok_cli_user_agent()),
        ("x-xai-token-auth", GROK_CLI_TOKEN_AUTH.to_string()),
        (
            "x-grok-client-identifier",
            GROK_CLI_CLIENT_IDENTIFIER.to_string(),
        ),
        ("x-grok-client-version", grok_cli_version()),
        (
            "x-authenticateresponse",
            "authenticate-response".to_string(),
        ),
    ] {
        headers.retain(|(candidate, _)| !candidate.eq_ignore_ascii_case(name));
        headers.push((name.to_string(), value));
    }
    headers.retain(|(name, _)| !name.eq_ignore_ascii_case("x-grok-turn-idx"));
    if let Some(turn_index) = turn_index {
        headers.push(("x-grok-turn-idx".to_string(), turn_index.to_string()));
    }
}

pub(super) fn turn_index_from_headers(headers: &HeaderMap) -> Option<u64> {
    let value = header_string(headers, "x-grok-turn-idx")?;
    if value.len() > 20 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<u64>().ok()
}

pub(super) fn apply_forward_contract(
    body: &mut Bytes,
    downstream_headers: &HeaderMap,
    route: ProxyRoute,
    downstream_session_id: Option<&str>,
    preserved_session_id: Option<&str>,
    tenant_scope: Option<&str>,
    cli_profile: bool,
) -> Result<GrokForwardContract, ProxyError> {
    apply_forward_contract_with_reasoning_capability(
        body,
        downstream_headers,
        route,
        downstream_session_id,
        preserved_session_id,
        tenant_scope,
        cli_profile,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_forward_contract_with_reasoning_capability(
    body: &mut Bytes,
    downstream_headers: &HeaderMap,
    route: ProxyRoute,
    downstream_session_id: Option<&str>,
    preserved_session_id: Option<&str>,
    tenant_scope: Option<&str>,
    cli_profile: bool,
    reasoning_capability: Option<&GrokReasoningCapability>,
) -> Result<GrokForwardContract, ProxyError> {
    ensure_route_supported(route)?;
    let allow_free_cache = cli_profile
        && grok_free_cache_enabled()
        && serde_json::from_slice::<Value>(body).is_ok_and(|value| {
            value
                .as_object()
                .is_some_and(|obj| !request_has_client_tool_contract(obj))
        });
    let protocol_transform =
        patch_grok_request_body_with_reasoning_capability(body, route, reasoning_capability)?;
    record_protocol_transform(&protocol_transform, "http");
    let wire: Value = serde_json::from_slice(body)
        .map_err(|_| ProxyError::bad_request("invalid Grok wire request"))?;
    let effective_reasoning_effort = wire_effort(&wire);
    let model = wire
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(DEFAULT_GROK_MODEL)
        .to_string();
    let affinity = cache_affinity(
        &wire,
        &model,
        tenant_scope,
        downstream_headers,
        downstream_session_id,
    );
    drop(wire);
    let session_id = grok_session_id(
        downstream_headers,
        downstream_session_id,
        preserved_session_id,
        &model,
        tenant_scope,
    );
    if let Some(key) = affinity.as_deref().or(session_id.as_deref()) {
        inject_prompt_cache_key(body, key)?;
    }
    let free_cache_identity = if allow_free_cache {
        maybe_apply_free_cache(body, session_id.as_deref())?
    } else {
        None
    };
    let mut headers = vec![
        ("accept", "application/json, text/event-stream".to_string()),
        (
            "user-agent",
            if cli_profile {
                grok_cli_user_agent()
            } else {
                "tokenswitch-client-grok/1.0".to_string()
            },
        ),
    ];
    if cli_profile {
        headers.push(("x-xai-token-auth", GROK_CLI_TOKEN_AUTH.to_string()));
        headers.push((
            "x-grok-client-identifier",
            GROK_CLI_CLIENT_IDENTIFIER.to_string(),
        ));
        let (version, agent, mode) = crate::domain::grok_cli::inference_identity();
        headers.retain(|(name, _)| *name != "user-agent");
        headers.push(("user-agent", agent));
        headers.push(("x-grok-client-version", version));
        if let Some(mode) = mode {
            headers.push(("x-grok-client-mode", mode.into()));
        }
        headers.push((
            "x-authenticateresponse",
            "authenticate-response".to_string(),
        ));
        if let Some(turn_index) = turn_index_from_headers(downstream_headers) {
            headers.push(("x-grok-turn-idx", turn_index.to_string()));
        }
    }
    if let Some(openai_beta) = header_string(downstream_headers, "openai-beta") {
        headers.push(("openai-beta", openai_beta));
    }
    if let Some(session_id) = session_id.clone() {
        headers.push(("x-grok-conv-id", session_id));
    }
    if let Some(identity) = free_cache_identity {
        headers.push(("x-grok-cache-identity", identity));
    }
    Ok(GrokForwardContract {
        effective_reasoning_effort,
        session_id,
        headers,
        actual_model: model,
        protocol_transform,
    })
}

pub(super) fn ensure_route_supported(route: ProxyRoute) -> Result<(), ProxyError> {
    if route == ProxyRoute::CodexResponsesCompact {
        return Err(ProxyError::protocol_incompatible(
            "Grok OAuth remote compaction is unavailable for this provider",
        ));
    }
    Ok(())
}

pub(super) fn websocket_url() -> &'static str {
    GROK_WS_URL
}

pub(super) fn default_base_url() -> &'static str {
    GROK_API_BASE
}

pub(super) fn chat_upstream_url(resolved_url: &str, cli_profile: bool) -> String {
    if !cli_profile {
        return resolved_url.to_string();
    }
    let trimmed = resolved_url.trim();
    // Rewrite only paths on the exact canonical origin.
    if matches!(trimmed, "https://api.x.ai" | "https://api.x.ai/v1") {
        return GROK_CLI_BASE_URL.to_string();
    }
    if let Some(path) = trimmed.strip_prefix("https://api.x.ai/") {
        let path = path.strip_prefix("v1/").unwrap_or(path);
        return format!("{GROK_CLI_BASE_URL}/{path}");
    }
    trimmed.to_string()
}

pub(super) fn upstream_media_url(path: &str) -> String {
    let path = path.trim_start_matches('/');
    format!("{GROK_API_BASE}/{path}")
}

pub(super) fn validate_media_request(method: &Method, path: &str) -> Result<(), ProxyError> {
    let valid = if *method == Method::POST {
        matches!(
            path,
            "/images/generations" | "/images/edits" | "/videos/generations"
        )
    } else if *method == Method::GET {
        path.strip_prefix("/videos/")
            .is_some_and(valid_video_request_id)
    } else {
        false
    };
    if valid {
        return Ok(());
    }
    Err(ProxyError::bad_request(
        "unsupported or invalid Grok media request path",
    ))
}

pub(super) fn validate_video_generation_body(body: &Bytes) -> Result<(), ProxyError> {
    video_generation_body(body).map(drop)
}

pub(super) fn video_generation_body(body: &Bytes) -> Result<Bytes, ProxyError> {
    let mut value: Value = serde_json::from_slice(body)
        .map_err(|_| ProxyError::bad_request("Grok video request must be one JSON document"))?;
    let object = value
        .as_object()
        .ok_or_else(|| ProxyError::bad_request("Grok video request must be a JSON object"))?;
    let model = object
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ProxyError::bad_request("Grok video request requires model"))?;
    if model != "grok-imagine-video" && model != "grok-imagine-video-1.5" {
        return Err(ProxyError::bad_request(
            "Grok video model is not supported by the verified contract",
        ));
    }
    const VIDEO_FIELDS: &[&str] = &[
        "model",
        "prompt",
        "duration",
        "aspect_ratio",
        "resolution",
        "image",
        "reference_images",
        "reference_audios",
        "video",
        "output",
        "storage_options",
    ];
    if object
        .keys()
        .any(|field| !VIDEO_FIELDS.contains(&field.as_str()))
    {
        return Err(ProxyError::bad_request(
            "Grok video request contains an unsupported field",
        ));
    }
    for unsupported in ["video", "output", "storage_options"] {
        if object.contains_key(unsupported) {
            return Err(ProxyError::bad_request(format!(
                "Grok video request does not support {unsupported}"
            )));
        }
    }
    if let Some(duration) = object.get("duration") {
        let parsed = duration
            .as_u64()
            .or_else(|| duration.as_str()?.trim().parse::<u64>().ok())
            .filter(|value| (1..=15).contains(value));
        if parsed.is_none() {
            return Err(ProxyError::bad_request(
                "Grok video duration must be an integer from 1 through 15",
            ));
        }
    }
    if let Some(ratio) = object.get("aspect_ratio") {
        let ratio = ratio.as_str().map(str::trim).unwrap_or_default();
        if !matches!(ratio, "16:9" | "9:16" | "1:1" | "4:3" | "3:4") {
            return Err(ProxyError::bad_request(
                "Grok video aspect_ratio is not supported",
            ));
        }
    }
    let resolution = object
        .get("resolution")
        .and_then(Value::as_str)
        .map(str::trim);
    if object.contains_key("resolution") && !matches!(resolution, Some("720p" | "1080p")) {
        return Err(ProxyError::bad_request(
            "Grok video resolution is not supported",
        ));
    }
    let has_image = object.get("image").is_some_and(|value| !value.is_null());
    if let Some(image) = object.get("image").filter(|value| !value.is_null()) {
        validate_video_image_reference(image)?;
    }
    let references = match object.get("reference_images") {
        Some(value) => match value.as_array() {
            Some(items) if !items.is_empty() && items.len() <= 8 => Some(items),
            _ => {
                return Err(ProxyError::bad_request(
                    "Grok video reference_images must contain 1 through 8 images",
                ));
            }
        },
        None => None,
    };
    if let Some(references) = references {
        for reference in references {
            validate_video_image_reference(reference)?;
        }
    }
    let audio_count = object
        .get("reference_audios")
        .and_then(Value::as_array)
        .map(Vec::len);
    if object.contains_key("reference_audios")
        && audio_count.is_none_or(|count| count == 0 || count > 3)
    {
        return Err(ProxyError::bad_request(
            "Grok video reference_audios must contain 1 through 3 entries",
        ));
    }
    if let Some(audios) = object.get("reference_audios").and_then(Value::as_array) {
        for audio in audios {
            let voice_id = audio
                .get("voice_id")
                .and_then(Value::as_str)
                .or_else(|| audio.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty() && value.len() <= 128);
            if voice_id.is_none() {
                return Err(ProxyError::bad_request(
                    "Grok video reference audio requires a bounded voice_id",
                ));
            }
        }
    }
    let has_references = references.is_some() || audio_count.is_some();
    if has_image && has_references {
        return Err(ProxyError::bad_request(
            "Grok video image cannot be combined with reference inputs",
        ));
    }
    if has_references && resolution == Some("1080p") {
        return Err(ProxyError::bad_request(
            "Grok reference video supports at most 720p",
        ));
    }
    let has_prompt = object
        .get("prompt")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty());
    if object.get("prompt").is_some_and(|p| !p.is_string())
        || ((!has_image || has_references) && !has_prompt)
    {
        return Err(ProxyError::bad_request(
            "Grok text and reference video requests require prompt",
        ));
    }
    for key in ["model", "resolution", "aspect_ratio"] {
        if let Some(s) = value[key].as_str() {
            value[key] = json!(s.trim());
        }
    }
    if let Some(duration) = value["duration"].as_str() {
        value["duration"] = json!(duration.trim().parse::<u64>().expect("validated duration"));
    }
    fn normalize_reference(reference: &mut Value) -> Result<(), ProxyError> {
        if let Some(fields) = reference.as_object() {
            if fields.contains_key("url") && fields.contains_key("image_url")
                || fields
                    .keys()
                    .any(|k| !matches!(k.as_str(), "url" | "image_url" | "type"))
                || fields
                    .get("type")
                    .is_some_and(|v| v != "image_url" && v != "input_image")
            {
                return Err(ProxyError::bad_request("Ambiguous video image reference"));
            }
        }
        let url = reference
            .as_str()
            .or_else(|| reference["url"].as_str())
            .or_else(|| reference["image_url"].as_str())
            .ok_or_else(|| ProxyError::bad_request("Invalid Grok video image reference"))?;
        *reference = json!({"url":url.trim()});
        Ok(())
    }
    if has_image {
        normalize_reference(&mut value["image"])?;
    } else if let Some(fields) = value.as_object_mut() {
        fields.remove("image");
    }
    for image in value
        .get_mut("reference_images")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        normalize_reference(image)?;
    }
    for audio in value
        .get_mut("reference_audios")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if audio.as_object().is_some_and(|fields| fields.len() != 1) {
            return Err(ProxyError::bad_request(
                "Ambiguous Grok video audio reference",
            ));
        }
        let voice = audio
            .as_str()
            .or_else(|| audio["voice_id"].as_str())
            .ok_or_else(|| ProxyError::bad_request("Invalid voice_id"))?;
        *audio = json!({"voice_id":voice.trim()});
    }
    Ok(Bytes::from(value.to_string()))
}

fn validate_video_image_reference(value: &Value) -> Result<(), ProxyError> {
    let reference = value
        .as_str()
        .or_else(|| value.get("url").and_then(Value::as_str))
        .or_else(|| value.get("image_url").and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ProxyError::bad_request("Grok video image reference is invalid"))?;
    if reference.starts_with("data:") {
        super::remote_image::decode_image_data_uri(
            reference,
            super::remote_image::MAX_CODEX_IMAGE_BYTES,
        )?;
        return Ok(());
    }
    let parsed = reqwest::Url::parse(reference)
        .map_err(|_| ProxyError::bad_request("Grok video image URL is invalid"))?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(ProxyError::bad_request(
            "Grok video image URL must be credential-free HTTPS",
        ));
    }
    Ok(())
}

fn valid_video_request_id(request_id: &str) -> bool {
    !request_id.is_empty()
        && request_id.len() <= GROK_VIDEO_REQUEST_ID_MAX_LEN
        && request_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(super) fn patch_grok_request_body(
    body: &mut Bytes,
    route: ProxyRoute,
) -> Result<super::protocol_compat::TransformPlan, ProxyError> {
    patch_grok_request_body_with_reasoning_capability(body, route, None)
}

pub(super) fn patch_grok_request_body_with_reasoning_capability(
    body: &mut Bytes,
    route: ProxyRoute,
    reasoning_capability: Option<&GrokReasoningCapability>,
) -> Result<super::protocol_compat::TransformPlan, ProxyError> {
    let mut value = serde_json::from_slice::<Value>(body).map_err(|error| {
        ProxyError::bad_request(format!("Grok request body must be valid JSON: {error}"))
    })?;
    // HTTP continuations must already have been resolved by the local resource store.
    // This also fences native WS IDs on an HTTP fallback.
    if !value["previous_response_id"].is_null() {
        return Err(ProxyError::response_context_unavailable());
    }
    if let Some(fields) = value.as_object_mut() {
        fields.remove("previous_response_id");
        fields.insert("store".into(), Value::Bool(false));
    }
    let protocol_transform = patch_grok_request_value(&mut value, route, reasoning_capability)?;
    *body = serde_json::to_vec(&value)
        .map(Bytes::from)
        .map_err(|error| ProxyError::bad_request(format!("Grok request encode failed: {error}")))?;
    Ok(protocol_transform)
}

pub(super) fn inject_prompt_cache_key(
    body: &mut Bytes,
    session_id: &str,
) -> Result<(), ProxyError> {
    let mut value = serde_json::from_slice::<Value>(body).map_err(|error| {
        ProxyError::bad_request(format!("Grok request body must be valid JSON: {error}"))
    })?;
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "prompt_cache_key".to_string(),
            Value::String(session_id.to_string()),
        );
    }
    *body = serde_json::to_vec(&value)
        .map(Bytes::from)
        .map_err(|error| ProxyError::bad_request(format!("Grok request encode failed: {error}")))?;
    Ok(())
}

fn patch_grok_request_value(
    value: &mut Value,
    _route: ProxyRoute,
    reasoning_capability: Option<&GrokReasoningCapability>,
) -> Result<super::protocol_compat::TransformPlan, ProxyError> {
    if super::grok_resources::has_local_input(value) || super::grok_resources::has_trigger(value) {
        return Err(ProxyError::protocol_incompatible(
            "Unresolved local Grok continuation",
        ));
    }
    let shape_changed = compat::normalize_model_input(value)?;
    let history_changed = compat::prepare_history(value)? || shape_changed;
    let tool_compatibility = super::transforms::normalize_grok_responses_tool_compatibility(value)
        .map_err(|error| ProxyError::protocol_incompatible(error.to_string()))?;
    let (normalized, mut protocol_transform) =
        super::protocol_compat::normalize_grok_responses_request(value)
            .map_err(|error| ProxyError::protocol_incompatible(error.client_message()))?;
    if tool_compatibility || history_changed {
        protocol_transform.fidelity = super::protocol_compat::TransformFidelity::DeclaredLossy;
    }
    *value = normalized;
    let model = {
        let Some(object) = value.as_object_mut() else {
            return Ok(protocol_transform);
        };
        let model = normalize_grok_model(
            object
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_GROK_MODEL),
        );
        if grok_requires_explicit_model_selection(&model) {
            return Err(ProxyError::bad_request(
                "This Cursor model or agent mode requires an explicit Grok model selection",
            ));
        }
        object.insert("model".to_string(), Value::String(model.clone()));
        model
    };
    let store_false = value.get("store").and_then(Value::as_bool) == Some(false);
    if let Some(object) = value.as_object_mut() {
        sanitize_external_web_access(object)?;
        object.remove("stream_options");
        object.remove("background");
        object.remove("metadata");
        object.remove("client_metadata");
        remove_keys(
            object,
            &[
                "prompt_cache_retention",
                "safety_identifier",
                "service_tier",
            ],
        );
        sanitize_reasoning(object, &model, reasoning_capability);
        sanitize_tools(object)?;
    }
    compat::alias_image_tool(value)?;
    if store_false {
        strip_server_item_ids(value);
    }
    if grok_strict_allowlist_enabled() {
        if let Some(object) = value.as_object_mut() {
            retain_responses_allowlist(object);
        }
    }
    validate_encrypted_history(value)?;
    Ok(protocol_transform)
}

fn record_protocol_transform(
    plan: &super::protocol_compat::TransformPlan,
    transport: &'static str,
) {
    if plan.actions.is_empty() {
        return;
    }
    tracing::info!(
        provider_protocol = plan.provider_protocol,
        endpoint = plan.endpoint,
        transport,
        fidelity = ?plan.fidelity,
        preserved_input_items = plan.preserved_input_items,
        mapped_input_items = plan.mapped_input_items(),
        merged_tools = plan.merged_tools(),
        deduplicated_tools = plan.deduplicated_tools(),
        "applied Grok Responses protocol compatibility plan"
    );
}

fn maybe_apply_free_cache(
    body: &mut Bytes,
    session_id: Option<&str>,
) -> Result<Option<String>, ProxyError> {
    if !grok_free_cache_enabled() {
        return Ok(None);
    }
    let Some(identity) = session_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
    else {
        return Ok(None);
    };
    let mut value = serde_json::from_slice::<Value>(body).map_err(|error| {
        ProxyError::bad_request(format!("Grok request body must be valid JSON: {error}"))
    })?;
    let Some(object) = value.as_object_mut() else {
        return Ok(None);
    };
    if request_has_client_tool_contract(object) {
        return Ok(None);
    }
    object.insert(
        "tools".to_string(),
        json!([
            {"type": "web_search"},
            {"type": "x_search"}
        ]),
    );
    object.insert("tool_choice".to_string(), Value::String("none".to_string()));
    *body = serde_json::to_vec(&value)
        .map(Bytes::from)
        .map_err(|error| ProxyError::bad_request(format!("Grok request encode failed: {error}")))?;
    Ok(Some(identity))
}

fn request_has_client_tool_contract(object: &Map<String, Value>) -> bool {
    [
        "tools",
        "tool_choice",
        "parallel_tool_calls",
        "functions",
        "function_call",
    ]
    .iter()
    .any(|k| object.contains_key(*k))
}

fn grok_free_cache_enabled() -> bool {
    env_flag("TOKENSWITCH_GROK_FREE_CACHE")
}

fn grok_strict_allowlist_enabled() -> bool {
    env_flag("TOKENSWITCH_GROK_STRICT_ALLOWLIST")
}

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_ascii_lowercase())
        .is_some_and(|value| matches!(value.as_str(), "1" | "true" | "yes" | "on"))
}

fn retain_responses_allowlist(object: &mut Map<String, Value>) {
    object.retain(|key, _| {
        matches!(
            key.as_str(),
            "background"
                | "include"
                | "input"
                | "instructions"
                | "max_output_tokens"
                | "metadata"
                | "model"
                | "parallel_tool_calls"
                | "previous_response_id"
                | "prompt"
                | "prompt_cache_key"
                | "reasoning"
                | "store"
                | "stream"
                | "temperature"
                | "text"
                | "tool_choice"
                | "tools"
                | "top_p"
                | "truncation"
                | "user"
        )
    });
}

/// Only an explicit refusal of this input can exempt a 403 from account cooldown.
/// Inspect upstream error fields only. Echoed prompts, tool outputs and arbitrary
/// nested fields must never change how an account rejection is handled.
pub(super) fn is_content_refusal(headers: &HeaderMap, body: &[u8]) -> bool {
    if body.len() > MAX_REFUSAL_BODY_BYTES || body.is_empty() {
        return false;
    }
    if headers
        .get_all("xai-entitlement-status")
        .iter()
        .any(|value| {
            !value.to_str().is_ok_and(|v| {
                matches!(
                    v.trim().to_ascii_lowercase().as_str(),
                    "active" | "entitled" | "supported"
                )
            })
        })
    {
        return false;
    }
    let Ok(payload) = serde_json::from_slice::<Value>(body) else {
        return std::str::from_utf8(body).is_ok_and(content_refusal_message);
    };
    let mut request_scoped = false;
    for envelope in std::iter::once(&payload).chain(payload.get("error")) {
        for field in ["code", "error_code", "type", "category", "reason"] {
            let Some(marker) = envelope.get(field) else {
                continue;
            };
            let Some(code) = marker.as_str() else {
                return false;
            };
            match code.trim().to_ascii_lowercase().replace('-', "_").as_str() {
                "content_filter"
                | "content_policy_violation"
                | "content_moderation"
                | "content_policy"
                | "new_sensitive"
                | "cyber_policy" => request_scoped = true,
                "error" | "forbidden" | "permission_denied" | "invalid_request_error" => {}
                _ => return false,
            }
        }
        if let Some(message) = envelope
            .as_str()
            .or_else(|| envelope.get("message").and_then(Value::as_str))
        {
            let lower = message.to_ascii_lowercase();
            if [
                "account",
                "subscription",
                "entitlement",
                "suspend",
                "banned",
                "billing",
                "not entitled",
                "plan required",
            ]
            .iter()
            .any(|word| lower.contains(word))
            {
                return false;
            }
            request_scoped |= content_refusal_message(message);
        }
    }
    request_scoped
}

fn content_refusal_message(message: &str) -> bool {
    matches!(
        message
            .trim()
            .trim_end_matches('.')
            .to_ascii_lowercase()
            .as_str(),
        "image is sensitive"
            | "text is sensitive"
            | "content policy violation"
            | "request blocked by content moderation"
            | "request rejected by content moderation"
            | "prohibited content"
            | "forbidden content"
            | "prompt violates content policy"
            | "input violates content policy"
    )
}

pub(super) fn parse_cooldown_until_ms(
    status: StatusCode,
    headers: &HeaderMap,
    now_ms: i64,
) -> Option<(i64, String)> {
    let until = if status == StatusCode::UNAUTHORIZED {
        now_ms.saturating_add(10 * 60_000)
    } else if status == StatusCode::FORBIDDEN {
        now_ms.saturating_add(30 * 60_000)
    } else if status == StatusCode::TOO_MANY_REQUESTS {
        grok_limit_deadline(headers, now_ms).0
    } else {
        return None;
    };
    Some((until, cooldown_message(status, headers, until)))
}

pub(super) fn image_edit_body(headers: &HeaderMap, body: Bytes) -> Result<Bytes, ProxyError> {
    let content_type = header_string(headers, "content-type").unwrap_or_default();
    if content_type
        .to_ascii_lowercase()
        .starts_with("multipart/form-data")
    {
        return multipart_image_edit_body(&content_type, &body);
    }
    let mut output = serde_json::from_slice::<Value>(&body)
        .map_err(|_| ProxyError::bad_request("Invalid Grok image edit JSON"))?;
    {
        let object = output
            .as_object_mut()
            .ok_or_else(|| ProxyError::bad_request("Grok image edit body must be an object"))?;
        media::normalize_edit_images(object)?;
        for field in ["quality", "size", "style", "mask", "mask_image_url"] {
            if object.contains_key(field) {
                return Err(ProxyError::bad_request(format!(
                    "Grok direct-XAI image edit does not support {field}"
                )));
            }
        }
    }
    serde_json::to_vec(&output)
        .map(Bytes::from)
        .map_err(|error| ProxyError::bad_request(format!("Grok image edit encode failed: {error}")))
}

fn multipart_image_edit_body(content_type: &str, body: &[u8]) -> Result<Bytes, ProxyError> {
    let boundary = multer::parse_boundary(content_type)
        .ok()
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 70
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'"' | b'\\'))
        })
        .ok_or_else(|| ProxyError::bad_request("multipart image edit is missing boundary"))?;
    let mut fields = Map::new();
    let mut image_urls = Vec::new();
    for part in split_multipart_parts(body, &boundary)? {
        let Some((headers, data)) = split_part_headers(part) else {
            return Err(ProxyError::bad_request(
                "multipart image edit contains a malformed part",
            ));
        };
        let disposition = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-disposition"))
            .map(|(_, value)| value.as_str())
            .unwrap_or_default();
        let Some(name) = multipart_disposition_param(disposition, "name") else {
            continue;
        };
        if name == "image" || name == "images" || name == "image[]" {
            let content_type = headers
                .iter()
                .find(|(header, _)| header.eq_ignore_ascii_case("content-type"))
                .map(|(_, value)| value.as_str())
                .ok_or_else(|| {
                    ProxyError::bad_request("multipart image part is missing Content-Type")
                })?;
            if image_urls.len() >= media::MAX_EDIT_IMAGES {
                return Err(ProxyError::bad_request(
                    "multipart image edit accepts at most 5 images",
                ));
            }
            let detected_mime = super::remote_image::validate_image_bytes(
                data,
                Some(content_type),
                super::remote_image::MAX_CODEX_IMAGE_BYTES,
            )?;
            let data_url = format!("data:{};base64,{}", detected_mime, STANDARD.encode(data));
            image_urls.push(json!({"type": "image_url", "url": data_url}));
        } else if matches!(
            name.as_str(),
            "mask" | "mask_image_url" | "image_url" | "image_urls"
        ) {
            return Err(ProxyError::bad_request(
                "Grok direct-XAI image edit does not support mask input",
            ));
        } else if matches!(name.as_str(), "quality" | "size" | "style") {
            return Err(ProxyError::bad_request(format!(
                "Grok direct-XAI image edit does not support {name}"
            )));
        } else {
            let text = String::from_utf8_lossy(data).trim().to_string();
            fields.insert(name, Value::String(text));
        }
    }
    match image_urls.len() {
        0 => {
            return Err(ProxyError::bad_request(
                "multipart image edit is missing image field",
            ));
        }
        1 => {
            fields.insert("image".to_string(), image_urls.remove(0));
        }
        _ => {
            fields.insert("image_urls".to_string(), Value::Array(image_urls));
        }
    }
    serde_json::to_vec(&Value::Object(fields))
        .map(Bytes::from)
        .map_err(|error| {
            ProxyError::bad_request(format!("Grok multipart image edit encode failed: {error}"))
        })
}

fn split_multipart_parts<'a>(body: &'a [u8], boundary: &str) -> Result<Vec<&'a [u8]>, ProxyError> {
    let marker = format!("--{boundary}").into_bytes();
    let mut parts = Vec::new();
    let Some((_, _, mut content_start, closing)) = next_multipart_delimiter(body, &marker, 0)
    else {
        return Err(ProxyError::bad_request(
            "multipart image edit is missing its opening boundary",
        ));
    };
    if closing {
        return Ok(parts);
    }
    loop {
        let Some((delimiter_start, prefix_len, next, closing)) =
            next_multipart_delimiter(body, &marker, content_start)
        else {
            return Err(ProxyError::bad_request(
                "multipart image edit is missing its closing boundary",
            ));
        };
        let content_end = delimiter_start
            .saturating_sub(prefix_len)
            .max(content_start);
        parts.push(&body[content_start..content_end]);
        if closing {
            break;
        }
        content_start = next;
    }
    Ok(parts)
}

/// A boundary is a complete delimiter line, never a bare byte substring in
/// image data. The separator CRLF belongs to the framing, not the part body.
fn next_multipart_delimiter(
    body: &[u8],
    marker: &[u8],
    from: usize,
) -> Option<(usize, usize, usize, bool)> {
    let mut cursor = from;
    while let Some(relative) = find_bytes(&body[cursor..], marker) {
        let start = cursor + relative;
        cursor = start + 1;
        let prefix_len = if start == 0 {
            0
        } else if start >= 2 && body.get(start - 2..start) == Some(b"\r\n") {
            2
        } else if body.get(start - 1..start) == Some(b"\n") {
            1
        } else {
            continue;
        };
        let after_marker = start + marker.len();
        if body.get(after_marker..after_marker + 2) == Some(b"--") {
            let after_close = after_marker + 2;
            if after_close == body.len()
                || body.get(after_close..after_close + 2) == Some(b"\r\n")
                || body.get(after_close..after_close + 1) == Some(b"\n")
            {
                return Some((start, prefix_len, after_close, true));
            }
        } else if body.get(after_marker..after_marker + 2) == Some(b"\r\n") {
            return Some((start, prefix_len, after_marker + 2, false));
        } else if body.get(after_marker..after_marker + 1) == Some(b"\n") {
            return Some((start, prefix_len, after_marker + 1, false));
        }
    }
    None
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

type MultipartHeaders = Vec<(String, String)>;
type MultipartPart<'a> = (MultipartHeaders, &'a [u8]);

fn split_part_headers(part: &[u8]) -> Option<MultipartPart<'_>> {
    let crlf = part
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| (index, 4));
    let lf = part
        .windows(2)
        .position(|window| window == b"\n\n")
        .map(|index| (index, 2));
    // The first separator ends the headers. A later CRLFCRLF can be part of
    // an image body when the multipart producer used LF-only header lines.
    let split = [crlf, lf]
        .into_iter()
        .flatten()
        .min_by_key(|(index, _)| *index)?;
    let header_text = String::from_utf8_lossy(&part[..split.0]);
    let headers = header_text
        .lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_string(), value.trim().to_string()))
        .collect();
    Some((headers, &part[split.0 + split.1..]))
}

fn multipart_disposition_param(disposition: &str, name: &str) -> Option<String> {
    let mut segments = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (index, character) in disposition.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                segments.push(&disposition[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    if quoted || escaped {
        return None;
    }
    segments.push(&disposition[start..]);
    if !segments.first()?.trim().eq_ignore_ascii_case("form-data") {
        return None;
    }

    let mut found = None;
    for segment in segments.into_iter().skip(1) {
        let (key, raw_value) = segment.trim().split_once('=')?;
        let key = key.trim();
        if key.is_empty() {
            return None;
        }
        let raw_value = raw_value.trim();
        let value = if let Some(inner) = raw_value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
        {
            let mut decoded = String::new();
            let mut characters = inner.chars();
            while let Some(character) = characters.next() {
                match character {
                    '\\' => decoded.push(characters.next()?),
                    '"' => return None,
                    _ => decoded.push(character),
                }
            }
            decoded
        } else {
            if raw_value.is_empty()
                || raw_value.chars().any(|character| {
                    character.is_ascii_whitespace() || matches!(character, '"' | '\\' | ';')
                })
            {
                return None;
            }
            raw_value.to_string()
        };
        if value.chars().any(char::is_control) {
            return None;
        }
        if key.eq_ignore_ascii_case(name) && found.replace(value).is_some() {
            return None;
        }
    }
    found
}

pub(super) fn video_task_id_from_request(path: &str, body: &[u8]) -> Option<String> {
    let value = serde_json::from_slice::<Value>(body).ok();
    if path.contains("/videos/") {
        if let Some(request_id) = path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|item| !item.is_empty() && *item != "generations")
        {
            return Some(request_id.to_string());
        }
        if let Some(request_id) = value
            .as_ref()
            .and_then(|value| value.get("request_id"))
            .and_then(Value::as_str)
            .filter(|request_id| valid_video_request_id(request_id))
        {
            return Some(request_id.to_string());
        }
    }
    None
}

pub(super) fn video_task_id_from_response(body: &[u8]) -> Option<String> {
    let value = serde_json::from_slice::<Value>(body).ok()?;
    if results::failed(&value) || results::failed(&value["data"]) {
        return None;
    }
    [
        "/request_id",
        "/requestId",
        "/id",
        "/data/request_id",
        "/data/requestId",
        "/data/id",
    ]
    .into_iter()
    .find_map(|pointer| value.pointer(pointer).and_then(Value::as_str))
    .filter(|request_id| valid_video_request_id(request_id))
    .map(str::to_string)
}

pub(super) fn sanitized_video_error_body(status: StatusCode, body: &[u8]) -> Bytes {
    let value = serde_json::from_slice::<Value>(body).ok();
    let code = value.as_ref().and_then(|value| {
        ["/error/code", "/error/type", "/code", "/type"]
            .into_iter()
            .find_map(|pointer| value.pointer(pointer).and_then(Value::as_str))
    });
    let message = value.as_ref().and_then(|value| {
        ["/error/message", "/error/detail", "/message", "/detail"]
            .into_iter()
            .find_map(|pointer| value.pointer(pointer).and_then(Value::as_str))
    });
    let safe_code = code
        .map(redact_video_diagnostic)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "grok_video_upstream_error".to_string());
    let safe_message = message
        .map(redact_video_diagnostic)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| format!("Grok video upstream returned HTTP {}", status.as_u16()));
    Bytes::from(
        serde_json::to_vec(&json!({
            "error": {
                "code": safe_code,
                "type": "grok_video_upstream_error",
                "message": safe_message
            }
        }))
        .unwrap_or_else(|_| br#"{"error":{"code":"grok_video_upstream_error","message":"Grok video upstream failed"}}"#.to_vec()),
    )
}

fn redact_video_diagnostic(value: &str) -> String {
    let bounded: String = value
        .trim()
        .chars()
        .filter(|character| !character.is_control())
        .take(160)
        .collect();
    let mut output = Vec::new();
    for token in bounded.split_whitespace() {
        let secret = token.contains("http://")
            || token.contains("https://")
            || token
                .split(|character: char| !character.is_ascii_hexdigit())
                .any(|candidate| candidate.len() >= 64);
        output.push(if secret { "[REDACTED]" } else { token });
    }
    output.join(" ")
}

fn normalize_ws_response_body(
    value: &mut Value,
    session_id: Option<&str>,
    reasoning_capability: Option<&GrokReasoningCapability>,
) -> Result<(), ProxyError> {
    let protocol_transform =
        patch_grok_request_value(value, ProxyRoute::CodexResponses, reasoning_capability)?;
    record_protocol_transform(&protocol_transform, "websocket");
    if let Some(session_id) = session_id {
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "prompt_cache_key".to_string(),
                Value::String(session_id.to_string()),
            );
        }
    }
    if let Some(object) = value.as_object_mut() {
        object.remove("stream");
        object.insert("store".to_string(), Value::Bool(true));
        if object.get("previous_response_id").is_some() {
            object.remove("instructions");
        }
    }
    Ok(())
}

pub(super) fn ws_request_body(value: Value, session_id: Option<&str>) -> Result<Value, ProxyError> {
    ws_request_body_with_reasoning_capability(value, session_id, None)
}

pub(super) fn ws_request_body_with_reasoning_capability(
    mut value: Value,
    session_id: Option<&str>,
    reasoning_capability: Option<&GrokReasoningCapability>,
) -> Result<Value, ProxyError> {
    normalize_ws_response_body(&mut value, session_id, reasoning_capability)?;
    Ok(json!({
        "type": "response.create",
        "response": value,
    }))
}

pub(super) fn ws_message_body(value: Value, session_id: Option<&str>) -> Result<Value, ProxyError> {
    ws_message_body_with_reasoning_capability(value, session_id, None)
}

pub(super) fn ws_message_body_with_reasoning_capability(
    mut value: Value,
    session_id: Option<&str>,
    reasoning_capability: Option<&GrokReasoningCapability>,
) -> Result<Value, ProxyError> {
    if value.get("type").is_none() {
        return ws_request_body_with_reasoning_capability(value, session_id, reasoning_capability);
    }
    if let Some(envelope) = value.as_object_mut() {
        envelope.remove("client_metadata");
        envelope.remove("metadata");
        if envelope.get("type").is_some_and(|t| t == "response.create")
            && envelope.contains_key("response")
        {
            // Only the inner request was admitted and checked for parent ownership.
            envelope.retain(|key, _| matches!(key.as_str(), "type" | "event_id" | "response"));
        }
    }
    if value
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|event_type| event_type == "response.create")
    {
        if let Some(response) = value.get_mut("response") {
            normalize_ws_response_body(response, session_id, reasoning_capability)?;
        } else if let Some(event_type) = value
            .as_object_mut()
            .and_then(|object| object.remove("type"))
        {
            normalize_ws_response_body(&mut value, session_id, reasoning_capability)?;
            if let Some(object) = value.as_object_mut() {
                object.insert("type".to_string(), event_type);
            }
        }
    }
    Ok(value)
}

pub(super) fn new_session_id() -> String {
    random_session_id()
}

fn request_model(body: &[u8]) -> Option<String> {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}

pub(super) fn normalized_request_model(body: &[u8]) -> String {
    normalized_model(request_model(body).as_deref())
}

pub(super) fn normalized_model(model: Option<&str>) -> String {
    model
        .map(normalize_grok_model)
        .unwrap_or_else(|| DEFAULT_GROK_MODEL.to_string())
}

fn grok_session_id(
    headers: &HeaderMap,
    downstream_session_id: Option<&str>,
    preserved_session_id: Option<&str>,
    model: &str,
    tenant_scope: Option<&str>,
) -> Option<String> {
    if let Some(session_id) = preserved_session_id {
        return Some(session_id.to_string());
    }
    let raw = if model.starts_with("grok-composer-") {
        random_session_id()
    } else {
        header_string(headers, "x-grok-conv-id")
            .or_else(|| header_string(headers, "x-session-id"))
            .or_else(|| downstream_session_id.map(str::to_string))
            .or_else(|| Some(random_session_id()))?
    };
    Some(model_session_id(tenant_scope, &raw, Some(model)))
}

pub(super) fn model_session_id(tenant: Option<&str>, raw: &str, model: Option<&str>) -> String {
    let scoped = tenant.map(|tenant| format!("{tenant}|model={}", model.unwrap_or("passthrough")));
    namespace_session_id(scoped.as_deref(), raw)
}

// A weak prefix may affect only the cache, never replay or resource authority.
fn cache_affinity(
    wire: &Value,
    model: &str,
    tenant: Option<&str>,
    headers: &HeaderMap,
    session: Option<&str>,
) -> Option<String> {
    let tenant = tenant?;
    if model.starts_with("grok-composer-") {
        return None;
    }
    if let Some(key) = wire["prompt_cache_key"]
        .as_str()
        .filter(|s| !s.is_empty() && s.trim() == *s && s.len() <= 256)
    {
        return Some(model_session_id(
            Some(tenant),
            &format!("cache:{key}"),
            Some(model),
        ));
    }
    if session.is_some()
        || headers.contains_key("x-grok-conv-id")
        || headers.contains_key("x-session-id")
    {
        return None;
    }
    let content = wire["input"].as_str().or_else(|| {
        let first = wire["input"]
            .as_array()?
            .iter()
            .find(|m| m["role"] == "user")?;
        first["content"]
            .as_str()
            .or_else(|| first["content"][0]["text"].as_str())
    })?;
    if content.trim().len() < 128 {
        return None;
    }
    let mut hash = Sha256::new();
    for text in [wire["instructions"].as_str().unwrap_or(""), content] {
        let part = &text.as_bytes()[..text.len().min(4096)];
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    Some(model_session_id(
        Some(tenant),
        &format!("prefix-{}", hex::encode(hash.finalize())),
        Some(model),
    ))
}

fn random_session_id() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) fn namespace_session_id(tenant_scope: Option<&str>, raw: &str) -> String {
    let Some(scope) = tenant_scope
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return raw.to_string();
    };
    let mut hasher = Sha256::new();
    hasher.update(scope.as_bytes());
    hasher.update(b"\0");
    hasher.update(raw.as_bytes());
    let digest = hasher.finalize();
    format!("ccs_{}", URL_SAFE_NO_PAD.encode(&digest[..18]))
}

fn sanitize_reasoning(
    object: &mut Map<String, Value>,
    model: &str,
    capability: Option<&GrokReasoningCapability>,
) {
    if let Some(capability) = capability {
        sanitize_catalog_reasoning_effort(object, capability);
        return;
    }
    if model.starts_with("grok-composer-") {
        // Composer has no static effort menu. Summary is an independent client control.
        if let Some(reasoning) = object.get_mut("reasoning").and_then(Value::as_object_mut) {
            reasoning.remove("effort");
            if reasoning.is_empty() {
                object.remove("reasoning");
            }
        }
        object.remove("reasoning_effort");
        return;
    }
    if grok_model_supports_reasoning_effort(model) {
        return;
    }
    object.remove("reasoning");
    object.remove("reasoning_effort");
}

fn sanitize_catalog_reasoning_effort(
    object: &mut Map<String, Value>,
    capability: &GrokReasoningCapability,
) {
    let accepted = |value: &Value| {
        if capability.supports_reasoning_effort == Some(false) {
            return None;
        }
        let normalized = value.as_str()?.trim().to_ascii_lowercase();
        capability
            .reasoning_efforts
            .iter()
            .any(|effort| effort == &normalized)
            .then_some(Value::String(normalized))
    };

    match object.get("reasoning_effort").and_then(&accepted) {
        Some(value) => {
            object.insert("reasoning_effort".to_string(), value);
        }
        None => {
            object.remove("reasoning_effort");
        }
    }

    let mut remove_reasoning = false;
    if let Some(reasoning) = object.get_mut("reasoning") {
        if let Some(reasoning) = reasoning.as_object_mut() {
            match reasoning.get("effort").and_then(&accepted) {
                Some(value) => {
                    reasoning.insert("effort".to_string(), value);
                }
                None => {
                    reasoning.remove("effort");
                }
            }
            remove_reasoning = reasoning.is_empty();
        }
    }
    if remove_reasoning {
        object.remove("reasoning");
    }
}

fn grok_model_supports_reasoning_effort(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.starts_with("grok-3-mini")
        || model.starts_with("grok-4.20-multi-agent")
        || model.starts_with("grok-4.3")
        || model.starts_with("grok-4.5")
        || model.starts_with("grok-4.6")
}

fn strip_server_item_ids(value: &mut Value) {
    let Some(items) = value.get_mut("input").and_then(Value::as_array_mut) else {
        return;
    };
    for object in items.iter_mut().filter_map(Value::as_object_mut) {
        // Only the direct protocol item ID is server-owned. Schemas, defaults,
        // arguments and tool outputs can contain arbitrary business IDs.
        let native_item = object
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| {
                super::protocol_compat::GROK_RESPONSES_INPUT_ITEM_TYPES.contains(&kind)
            })
            || (object.get("type").is_none()
                && object
                    .get("role")
                    .and_then(Value::as_str)
                    .is_some_and(|role| {
                        matches!(role, "user" | "assistant" | "system" | "developer")
                    }));
        if native_item
            && object
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(is_server_item_id)
        {
            object.remove("id");
        }
    }
}

fn is_server_item_id(value: &str) -> bool {
    ["rs_", "fc_", "resp_", "msg_"]
        .into_iter()
        .any(|prefix| value.starts_with(prefix))
}

fn sanitize_tools(object: &mut Map<String, Value>) -> Result<(), ProxyError> {
    let tool_choice = object.get("tool_choice").cloned();
    let should_drop_choice = {
        let Some(tools) = object.get_mut("tools").and_then(Value::as_array_mut) else {
            object.remove("tools");
            object.remove("tool_choice");
            return Ok(());
        };
        tools.retain(|tool| {
            tool.get("type")
                .and_then(Value::as_str)
                .is_some_and(allowed_tool_type)
        });
        if tools.is_empty() {
            object.remove("tools");
            object.remove("tool_choice");
            return Ok(());
        }
        for (index, tool) in tools.iter_mut().enumerate() {
            if tool.get("type").and_then(Value::as_str) != Some("function") {
                continue;
            }
            let Some(parameters) = tool.get_mut("parameters") else {
                continue;
            };
            *parameters = normalize_grok_build_parameters(parameters).map_err(|reason| {
                ProxyError::protocol_incompatible(format!(
                    "Grok function tool {index} parameters {reason}"
                ))
            })?;
        }
        let tools_snapshot = tools.clone();
        tool_choice
            .as_ref()
            .is_some_and(|choice| should_drop_tool_choice(choice, &tools_snapshot))
    };
    if should_drop_choice {
        object.remove("tool_choice");
    } else if tool_choice.is_none() && crate::domain::grok_cli::unified() {
        object.insert("tool_choice".to_owned(), json!("auto"));
    }
    Ok(())
}

const GROK_SCHEMA_MAX_BYTES: usize = 1024 * 1024;
const GROK_SCHEMA_MAX_DEPTH: usize = 32;
const GROK_SCHEMA_MAX_NODES: usize = 4096;
const GROK_SCHEMA_MAX_ROOT_LEAVES: usize = 32;

#[derive(Default)]
struct GrokRootObjectCollector {
    nodes: usize,
    keyword: Option<&'static str>,
    leaves: Vec<Map<String, Value>>,
    changed: bool,
}

fn normalize_grok_build_parameters(schema: &Value) -> Result<Value, &'static str> {
    if serde_json::to_vec(schema)
        .map_err(|_| "cannot be encoded")?
        .len()
        > GROK_SCHEMA_MAX_BYTES
    {
        return Err("exceed the byte budget");
    }
    let document = schema
        .as_object()
        .ok_or("must have an object JSON Schema root")?;
    let mut collector = GrokRootObjectCollector::default();
    collect_grok_root_objects(
        schema,
        document,
        &[],
        &mut BTreeSet::new(),
        0,
        false,
        &mut collector,
    )?;
    if collector.leaves.is_empty() {
        return Err("contain no provable object root branch");
    }
    if !collector.changed {
        return Ok(schema.clone());
    }
    let mut output = if collector.leaves.len() == 1 {
        collector.leaves.remove(0)
    } else {
        let keyword = collector
            .keyword
            .ok_or("mix incompatible root union kinds")?;
        Map::from_iter([(
            keyword.to_string(),
            Value::Array(collector.leaves.into_iter().map(Value::Object).collect()),
        )])
    };
    if let Some(defs) = document.get("$defs") {
        output.insert("$defs".to_string(), defs.clone());
    }
    if let Some(definitions) = document.get("definitions") {
        output.insert("definitions".to_string(), definitions.clone());
    }
    Ok(Value::Object(output))
}

#[allow(clippy::too_many_arguments)]
fn collect_grok_root_objects(
    node: &Value,
    document: &Map<String, Value>,
    constraints: &[Map<String, Value>],
    seen_refs: &mut BTreeSet<String>,
    depth: usize,
    inside_union: bool,
    collector: &mut GrokRootObjectCollector,
) -> Result<(), &'static str> {
    collector.nodes = collector
        .nodes
        .checked_add(1)
        .ok_or("exceed the node budget")?;
    if depth > GROK_SCHEMA_MAX_DEPTH || collector.nodes > GROK_SCHEMA_MAX_NODES {
        return Err("exceed the traversal budget");
    }
    let Some(object) = node.as_object() else {
        return if inside_union {
            collector.changed = true;
            Ok(())
        } else {
            Err("must have an object JSON Schema root")
        };
    };
    if let Some(reference) = object.get("$ref").and_then(Value::as_str) {
        if !reference.starts_with("#/") || !seen_refs.insert(reference.to_string()) {
            return Err("contain an unresolved or recursive local root ref");
        }
        let resolved = resolve_grok_local_ref(document, reference)
            .ok_or("contain an unresolved or recursive local root ref")?;
        let sibling = grok_root_sibling_constraint(object, "$ref")?;
        let mut next_constraints = constraints.to_vec();
        if !sibling.is_empty() {
            next_constraints.push(sibling);
        }
        collector.changed = true;
        let result = collect_grok_root_objects(
            resolved,
            document,
            &next_constraints,
            seen_refs,
            depth + 1,
            inside_union,
            collector,
        );
        seen_refs.remove(reference);
        return result;
    }

    let union = grok_root_union(object)?;
    if let Some((keyword, branches)) = union {
        match collector.keyword {
            None => collector.keyword = Some(keyword),
            Some(existing) if existing != keyword => {
                return Err("mix incompatible root union kinds");
            }
            _ => {}
        }
        let sibling = grok_root_sibling_constraint(object, keyword)?;
        let mut next_constraints = constraints.to_vec();
        if !sibling.is_empty() {
            next_constraints.push(sibling);
        }
        for branch in branches {
            collect_grok_root_objects(
                branch,
                document,
                &next_constraints,
                &mut seen_refs.clone(),
                depth + 1,
                true,
                collector,
            )?;
            if collector.leaves.len() > GROK_SCHEMA_MAX_ROOT_LEAVES {
                return Err("exceed the root branch budget");
            }
        }
        return Ok(());
    }

    if !grok_schema_is_object_root(object) {
        if inside_union && grok_schema_is_explicit_non_object(object) {
            collector.changed = true;
            return Ok(());
        }
        return Err("contain a root branch that is not provably an object");
    }
    let mut leaf = object.clone();
    leaf.remove("$defs");
    leaf.remove("definitions");
    if leaf.get("type").and_then(Value::as_str) != Some("object") {
        leaf.insert("type".to_string(), Value::String("object".to_string()));
        collector.changed = true;
    }
    if !constraints.is_empty() {
        let mut all_of = constraints
            .iter()
            .filter(|constraint| !constraint.is_empty())
            .cloned()
            .map(Value::Object)
            .collect::<Vec<_>>();
        all_of.push(Value::Object(leaf));
        leaf = Map::from_iter([
            ("type".to_string(), Value::String("object".to_string())),
            ("allOf".to_string(), Value::Array(all_of)),
        ]);
        collector.changed = true;
    }
    collector.leaves.push(leaf);
    Ok(())
}

fn grok_root_union(
    object: &Map<String, Value>,
) -> Result<Option<(&'static str, &[Value])>, &'static str> {
    let any_of = object.get("anyOf");
    let one_of = object.get("oneOf");
    if any_of.is_some() && one_of.is_some() {
        return Err("contain simultaneous anyOf and oneOf roots");
    }
    let (keyword, value) = if let Some(value) = any_of {
        ("anyOf", value)
    } else if let Some(value) = one_of {
        ("oneOf", value)
    } else {
        return Ok(None);
    };
    let branches = value
        .as_array()
        .filter(|branches| !branches.is_empty())
        .ok_or("contain an empty or malformed root union")?;
    Ok(Some((keyword, branches)))
}

fn grok_root_sibling_constraint(
    object: &Map<String, Value>,
    excluded: &str,
) -> Result<Map<String, Value>, &'static str> {
    let mut constraint = Map::new();
    for (key, value) in object {
        if matches!(key.as_str(), "$defs" | "definitions") || key == excluded {
            continue;
        }
        if matches!(key.as_str(), "anyOf" | "oneOf" | "$ref") {
            return Err("contain conflicting root expressions");
        }
        if key == "type" && value.as_str() == Some("object") {
            continue;
        }
        constraint.insert(key.clone(), value.clone());
    }
    Ok(constraint)
}

fn resolve_grok_local_ref<'a>(
    document: &'a Map<String, Value>,
    reference: &str,
) -> Option<&'a Value> {
    let mut current = document.get(reference.strip_prefix("#/")?.split('/').next()?)?;
    for segment in reference.strip_prefix("#/")?.split('/').skip(1) {
        let segment = segment.replace("~1", "/").replace("~0", "~");
        current = current.get(&segment)?;
    }
    Some(current)
}

fn grok_schema_is_object_root(object: &Map<String, Value>) -> bool {
    match object.get("type") {
        Some(Value::String(value)) => value == "object",
        Some(Value::Array(values)) => {
            values
                .iter()
                .all(|value| matches!(value.as_str(), Some("object" | "null")))
                && values.iter().any(|value| value.as_str() == Some("object"))
        }
        Some(_) => false,
        None => object.contains_key("properties") || object.contains_key("required"),
    }
}

fn grok_schema_is_explicit_non_object(object: &Map<String, Value>) -> bool {
    match object.get("type") {
        Some(Value::String(value)) => value != "object",
        Some(Value::Array(values)) => !values.iter().any(|value| value.as_str() == Some("object")),
        _ => object.contains_key("const") || object.contains_key("enum"),
    }
}

fn allowed_tool_type(value: &str) -> bool {
    matches!(
        value,
        "code_execution"
            | "code_interpreter"
            | "collections_search"
            | "file_search"
            | "function"
            | "mcp"
            | "shell"
            | "web_search"
            | "x_search"
    )
}

fn should_drop_tool_choice(choice: &Value, tools: &[Value]) -> bool {
    if choice
        .as_str()
        .is_some_and(|value| matches!(value, "auto" | "none" | "required"))
    {
        return false;
    }
    let Some(choice_type) = choice
        .get("type")
        .and_then(Value::as_str)
        .or_else(|| choice.pointer("/function/type").and_then(Value::as_str))
    else {
        return true;
    };
    let choice_name = if choice_type == "function" {
        let Some(name) = choice
            .get("name")
            .or_else(|| choice.pointer("/function/name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
        else {
            return true;
        };
        Some(name)
    } else {
        None
    };
    !tools.iter().any(|tool| {
        tool.get("type").and_then(Value::as_str) == Some(choice_type)
            && choice_name.is_none_or(|name| {
                tool.get("name")
                    .or_else(|| tool.pointer("/function/name"))
                    .and_then(Value::as_str)
                    .is_some_and(|tool_name| tool_name.trim() == name)
            })
    })
}

fn remove_keys(object: &mut Map<String, Value>, keys: &[&str]) {
    for key in keys {
        object.remove(*key);
    }
}

fn sanitize_external_web_access(object: &mut Map<String, Value>) -> Result<(), ProxyError> {
    fn remove_enabled_control(
        object: &mut Map<String, Value>,
        path: &str,
    ) -> Result<(), ProxyError> {
        match object.get("external_web_access") {
            None => return Ok(()),
            Some(Value::Bool(true)) => {}
            Some(Value::Bool(false)) => {
                return Err(ProxyError::protocol_incompatible(format!(
                    "Grok {path}.external_web_access=false cannot be represented without broadening search access"
                )));
            }
            Some(_) => {
                return Err(ProxyError::bad_request(format!(
                    "Grok {path}.external_web_access must be a boolean"
                )));
            }
        }
        object.remove("external_web_access");
        Ok(())
    }
    // The legacy top-level switch and native web-search declaration are the
    // only reviewed control paths. A same-named schema property is user data.
    remove_enabled_control(object, "request")?;
    if let Some(tools) = object.get_mut("tools").and_then(Value::as_array_mut) {
        let mut has_search = false;
        let mut has_x_search = false;
        for (index, tool) in tools.iter_mut().enumerate() {
            if tool["type"] == "x_search" {
                if has_x_search {
                    return Err(ProxyError::protocol_incompatible(
                        "Declare Grok X search only once",
                    ));
                }
                has_x_search = true;
                let fields = tool.as_object_mut().expect("typed X search");
                remove_enabled_control(fields, &format!("tools[{index}]"))?;
                compat::normalize_x_search(fields)?;
            }
            if tool.get("type").and_then(Value::as_str) == Some("web_search") {
                if has_search {
                    return Err(ProxyError::protocol_incompatible(
                        "Declare Grok web search only once",
                    ));
                }
                has_search = true;
                if let Some(tool) = tool.as_object_mut() {
                    remove_enabled_control(tool, &format!("tools[{index}]"))?;
                    compat::normalize_search(tool)?;
                }
            }
        }
    }
    Ok(())
}

fn validate_encrypted_history(value: &Value) -> Result<(), ProxyError> {
    let Some(items) = value.get("input").and_then(Value::as_array) else {
        return Ok(());
    };
    for (index, item) in items.iter().enumerate() {
        if !matches!(
            item.get("type").and_then(Value::as_str),
            Some("reasoning" | "compaction")
        ) {
            continue;
        }
        if let Some(content) = item.get("encrypted_content") {
            if !content.as_str().is_some_and(|content| {
                content.len() <= GROK_ENCRYPTED_HISTORY_MAX_BYTES && !content.trim().is_empty()
            }) {
                return Err(ProxyError::bad_request(format!(
                    "Grok input[{index}].encrypted_content must be a nonempty string of at most {GROK_ENCRYPTED_HISTORY_MAX_BYTES} bytes"
                )));
            }
        }
    }
    // Opaque native history is not a base64/entropy format owned by Server.
    // Upstream rejection does not authorize stripping client history or replay.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn json_body(value: Value) -> Bytes {
        Bytes::from(serde_json::to_vec(&value).expect("test JSON should encode"))
    }

    #[test]
    fn normalizes_grok_model_aliases() {
        assert_eq!(normalize_grok_model("grok"), "grok-4.6");
        assert_eq!(normalize_grok_model("grok-build-latest"), "grok-4.6");
        assert_eq!(normalize_grok_model("grok-4.6-latest"), "grok-4.6");
        assert_eq!(normalize_grok_model("grok-4.5-latest"), "grok-4.5");
        assert_eq!(normalize_grok_model("grok-build"), "grok-build-0.1");
        assert_eq!(
            normalize_grok_model("grok-composer"),
            "grok-composer-2.5-fast"
        );
        assert_eq!(
            normalize_grok_model("grok-4.20-reasoning"),
            "grok-4.20-0309-reasoning"
        );
        assert_eq!(
            normalize_grok_model("grok-4.20-non-reasoning"),
            "grok-4.20-0309-non-reasoning"
        );
        assert_eq!(normalize_grok_model("grok-custom"), "grok-custom");
    }

    #[test]
    fn catalog_reasoning_menu_is_ordered_exact_and_supports_minimal_and_max() {
        let capability = GrokReasoningCapability {
            supports_reasoning_effort: None,
            reasoning_efforts: vec!["minimal".to_string(), "high".to_string(), "max".to_string()],
        };
        for (requested, expected) in [
            (" MINIMAL ", Some("minimal")),
            ("MAX", Some("max")),
            ("xhigh", None),
            ("", None),
            ("future", None),
        ] {
            let mut body = json_body(json!({
                "model": "grok-4.7",
                "input": "ping",
                "reasoning": {"effort": requested, "summary": "auto"},
                "reasoning_effort": requested
            }));
            patch_grok_request_body_with_reasoning_capability(
                &mut body,
                ProxyRoute::CodexResponses,
                Some(&capability),
            )
            .unwrap();
            let value = serde_json::from_slice::<Value>(&body).unwrap();
            assert_eq!(
                value.pointer("/reasoning/effort").and_then(Value::as_str),
                expected,
                "nested effort for {requested:?}"
            );
            assert_eq!(
                value.get("reasoning_effort").and_then(Value::as_str),
                expected,
                "top-level effort for {requested:?}"
            );
            assert_eq!(value.pointer("/reasoning/summary"), Some(&json!("auto")));
        }
    }

    #[test]
    fn explicit_catalog_false_blocks_effort_without_discarding_summary_controls() {
        let capability = GrokReasoningCapability {
            supports_reasoning_effort: Some(false),
            reasoning_efforts: vec!["max".to_string()],
        };
        let mut body = json_body(json!({
            "model": "grok-4.7",
            "input": "ping",
            "reasoning": {"effort": "max", "summary": "auto"},
            "reasoning_effort": "max"
        }));
        patch_grok_request_body_with_reasoning_capability(
            &mut body,
            ProxyRoute::CodexResponses,
            Some(&capability),
        )
        .unwrap();
        let value = serde_json::from_slice::<Value>(&body).unwrap();
        assert!(value.pointer("/reasoning/effort").is_none());
        assert!(value.get("reasoning_effort").is_none());
        assert_eq!(value.pointer("/reasoning/summary"), Some(&json!("auto")));
    }

    #[test]
    fn websocket_uses_the_same_fresh_catalog_reasoning_menu() {
        let capability = GrokReasoningCapability {
            supports_reasoning_effort: Some(true),
            reasoning_efforts: vec!["minimal".to_string(), "max".to_string()],
        };
        let value = ws_request_body_with_reasoning_capability(
            json!({
                "model": "grok-4.7",
                "input": "ping",
                "reasoning": {"effort": "MAX"}
            }),
            Some("session-1"),
            Some(&capability),
        )
        .unwrap();
        assert_eq!(
            value.pointer("/response/reasoning/effort"),
            Some(&json!("max"))
        );

        let blocked = ws_request_body_with_reasoning_capability(
            json!({
                "model": "grok-4.7",
                "input": "ping",
                "reasoning": {"effort": "high"}
            }),
            Some("session-1"),
            Some(&capability),
        )
        .unwrap();
        assert!(blocked.pointer("/response/reasoning/effort").is_none());
    }

    #[test]
    fn missing_fresh_catalog_keeps_the_existing_conservative_model_gate() {
        let mut unknown = json_body(json!({
            "model": "grok-4.7",
            "input": "ping",
            "reasoning": {"effort": "max"},
            "reasoning_effort": "max"
        }));
        patch_grok_request_body_with_reasoning_capability(
            &mut unknown,
            ProxyRoute::CodexResponses,
            None,
        )
        .unwrap();
        let unknown = serde_json::from_slice::<Value>(&unknown).unwrap();
        assert!(unknown.get("reasoning").is_none());
        assert!(unknown.get("reasoning_effort").is_none());

        let mut proven_prefix = json_body(json!({
            "model": "grok-4.6",
            "input": "ping",
            "reasoning": {"effort": "high"}
        }));
        patch_grok_request_body_with_reasoning_capability(
            &mut proven_prefix,
            ProxyRoute::CodexResponses,
            None,
        )
        .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&proven_prefix).unwrap()["reasoning"]["effort"],
            "high"
        );
    }

    #[test]
    fn forward_contract_reports_the_final_upstream_model() {
        let mut body = json_body(json!({"model": "grok-latest", "input": "ping"}));
        let contract = apply_forward_contract(
            &mut body,
            &HeaderMap::new(),
            ProxyRoute::CodexResponses,
            None,
            None,
            None,
            false,
        )
        .unwrap();

        assert_eq!(contract.actual_model, DEFAULT_GROK_MODEL);
        assert_eq!(request_model(&body).as_deref(), Some(DEFAULT_GROK_MODEL));
    }

    #[test]
    fn grok_content_refusals_require_unambiguous_upstream_evidence() {
        let headers = HeaderMap::new();
        for body in [
            &b"image is sensitive"[..],
            br#"{"error":"Text is sensitive."}"#,
            br#"{"error":{"type":"invalid_request_error","code":"content_policy_violation"}}"#,
        ] {
            assert!(is_content_refusal(&headers, body));
        }
        for body in [
            &b""[..],
            b"<html>content policy violation</html>",
            br#"{"input":{"code":"content_filter"}}"#,
            br#"{"error":{"code":"account_suspended","message":"Image is sensitive"}}"#,
            br#"{"code":"content_filter","error":"Subscription required"}"#,
            br#"{"error":"user_model_route_client_banned: client is temporarily banned"}"#,
            br#"{"error":{"code":"unknown_403","message":"text is sensitive"}}"#,
        ] {
            assert!(!is_content_refusal(&headers, body));
        }
        let mut denied = HeaderMap::new();
        denied.insert("xai-entitlement-status", "inactive".parse().unwrap());
        assert!(!is_content_refusal(&denied, b"text is sensitive"));
        assert!(!is_content_refusal(&headers, &vec![b'x'; 16 * 1024 + 1]));
        assert_eq!(
            chat_upstream_url("https://api.x.ai.example/v1/responses", true),
            "https://api.x.ai.example/v1/responses"
        );
    }

    #[test]
    fn grok_compact_contract_rejects_before_changing_the_request() {
        let mut body =
            json_body(json!({"model":"grok", "input":"ping", "prompt_cache_key":"original"}));
        let original = body.clone();
        let error = apply_forward_contract(
            &mut body,
            &HeaderMap::new(),
            ProxyRoute::CodexResponsesCompact,
            Some("session-1"),
            None,
            None,
            true,
        )
        .err()
        .unwrap();
        assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body, original);
    }

    #[test]
    fn composer_keeps_summary_and_requires_an_explicit_fast_selector() {
        for alias in ["grok-composer", "composer-2.5-fast", "cursor-composer-fast"] {
            let body = ws_request_body(json!({"model":alias,"input":"ping","reasoning":{"effort":"high","summary":"auto"}}), None).unwrap();
            assert_eq!(body["response"]["model"], "grok-composer-2.5-fast");
            assert_eq!(body["response"]["reasoning"], json!({"summary":"auto"}));
        }
        for old in [
            "cursor",
            "cursor-plan:grok-4.6",
            "cursor-ask",
            "cursor-composer",
            "composer-2.5",
        ] {
            assert!(
                ws_request_body(json!({"model":old,"input":"ping"}), None).is_err(),
                "{old}"
            );
        }
    }

    #[test]
    fn composer_initial_attempt_isolates_client_session_ids() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-grok-conv-id",
            HeaderValue::from_static("client-conversation"),
        );
        headers.insert("x-session-id", HeaderValue::from_static("client-header"));
        let mut body = json_body(json!({"model": "grok-composer", "input": "ping"}));

        let contract = apply_forward_contract(
            &mut body,
            &headers,
            ProxyRoute::CodexResponses,
            Some("client-metadata"),
            None,
            None,
            false,
        )
        .unwrap();
        let session_id = contract.session_id.as_deref().unwrap();

        assert_ne!(session_id, "client-conversation");
        assert_ne!(session_id, "client-header");
        assert_ne!(session_id, "client-metadata");
        assert_eq!(
            contract.headers.iter().find_map(|(name, value)| {
                (*name == "x-grok-conv-id").then_some(value.as_str())
            }),
            Some(session_id)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["prompt_cache_key"],
            session_id
        );
    }

    #[test]
    fn composer_auth_replay_reuses_preserved_session_without_renamespacing() {
        let mut first_body = json_body(json!({"model": "grok-composer", "input": "ping"}));
        let first = apply_forward_contract(
            &mut first_body,
            &HeaderMap::new(),
            ProxyRoute::CodexResponses,
            Some("client-metadata"),
            None,
            Some("share-a"),
            false,
        )
        .unwrap();
        let preserved = first.session_id.unwrap();
        let mut replay_body = json_body(json!({"model": "grok-composer", "input": "ping"}));

        let replay = apply_forward_contract(
            &mut replay_body,
            &HeaderMap::new(),
            ProxyRoute::CodexResponses,
            Some("different-client-metadata"),
            Some(&preserved),
            Some("different-share"),
            false,
        )
        .unwrap();

        assert_eq!(replay.session_id.as_deref(), Some(preserved.as_str()));
        assert_eq!(
            serde_json::from_slice::<Value>(&replay_body).unwrap()["prompt_cache_key"],
            preserved
        );
    }

    #[test]
    fn cli_profile_rewrites_official_chat_base_only() {
        assert_eq!(
            chat_upstream_url("https://api.x.ai/v1/responses", true),
            "https://cli-chat-proxy.grok.com/v1/responses"
        );
        assert_eq!(
            chat_upstream_url("https://relay.example/v1/responses", true),
            "https://relay.example/v1/responses"
        );
        assert_eq!(
            chat_upstream_url("https://api.x.ai/v1/responses", false),
            "https://api.x.ai/v1/responses"
        );
    }

    #[test]
    fn cli_profile_uses_current_shared_grok_identity() {
        let mut body = json_body(json!({"model": "grok-build", "input": "ping"}));
        let contract = apply_forward_contract(
            &mut body,
            &HeaderMap::new(),
            ProxyRoute::CodexResponses,
            None,
            None,
            None,
            true,
        )
        .unwrap();
        {
            let header = |name: &str| {
                contract
                    .headers
                    .iter()
                    .find_map(|(key, value)| (*key == name).then_some(value.as_str()))
            };

            let (expected_version, expected_user_agent, mode) =
                crate::domain::grok_cli::inference_identity();
            assert_eq!(header("x-grok-client-mode"), mode);
            assert_eq!(header("user-agent"), Some(expected_user_agent.as_str()));
            assert_eq!(
                header("x-grok-client-identifier"),
                Some(GROK_CLI_CLIENT_IDENTIFIER)
            );
            assert_eq!(
                header("x-grok-client-version"),
                Some(expected_version.as_str())
            );
            assert_eq!(header("x-xai-token-auth"), Some(GROK_CLI_TOKEN_AUTH));
            assert_eq!(header("x-grok-turn-idx"), None);
            assert_eq!(header("x-grok-conv-group-id"), None);
        }
    }

    #[test]
    fn cli_profile_forwards_only_a_valid_client_turn_index() {
        let contract_for = |value: Option<&str>| {
            let mut body = json_body(json!({"model": "grok-build", "input": "ping"}));
            let mut headers = HeaderMap::new();
            if let Some(value) = value {
                headers.insert("x-grok-turn-idx", HeaderValue::from_str(value).unwrap());
            }
            apply_forward_contract(
                &mut body,
                &headers,
                ProxyRoute::CodexResponses,
                None,
                None,
                None,
                true,
            )
            .unwrap()
        };
        let turn = |contract: &GrokForwardContract| {
            contract
                .headers
                .iter()
                .find(|(name, _)| *name == "x-grok-turn-idx")
                .map(|(_, value)| value.clone())
        };

        assert_eq!(turn(&contract_for(Some("7"))), Some("7".to_string()));
        assert_eq!(turn(&contract_for(None)), None);
        assert_eq!(turn(&contract_for(Some("-1"))), None);
        assert_eq!(turn(&contract_for(Some("1.0"))), None);
        assert_eq!(turn(&contract_for(Some("18446744073709551616"))), None);
    }

    #[test]
    fn store_false_strips_server_side_item_ids() {
        let mut body = json_body(json!({
            "model": "grok",
            "store": false,
            "input": [
                {"id": "resp_123", "type": "message", "content": "keep"},
                {"id": "client_123", "type": "message", "content": "keep-client"}
            ]
        }));

        patch_grok_request_body(&mut body, ProxyRoute::CodexResponses).unwrap();
        let value = serde_json::from_slice::<Value>(&body).unwrap();
        assert!(value["input"][0].get("id").is_none());
        assert_eq!(value["input"][1]["id"], "client_123");
    }

    #[test]
    fn grok_cache_is_stable_on_retry_and_distinct_from_conversation_authority() {
        let apply = |tenant: &str, model: &str, key: Value, preserved: Option<&str>| {
            let mut body = json_body(
                json!({"model":model,"input":"shared prefix ".repeat(32),"prompt_cache_key":key}),
            );
            let contract = apply_forward_contract(
                &mut body,
                &HeaderMap::new(),
                ProxyRoute::CodexResponses,
                None,
                preserved,
                Some(tenant),
                false,
            )
            .unwrap();
            (
                contract.session_id.unwrap(),
                serde_json::from_slice::<Value>(&body).unwrap()["prompt_cache_key"].clone(),
            )
        };
        for key in [json!("shared"), Value::Null] {
            let first = apply("tenant", "grok-4.6", key.clone(), None);
            let second = apply("tenant", "grok-4.6", key.clone(), None);
            assert_ne!(first.0, second.0);
            assert_eq!(first.1, second.1);
            assert_ne!(first.1, first.0);
            assert_eq!(
                first,
                apply("tenant", "grok-4.6", key.clone(), Some(&first.0))
            );
            assert_ne!(first.1, apply("tenant", "grok-4.7", key.clone(), None).1);
            assert_ne!(first.1, apply("other", "grok-4.6", key, None).1);
        }
    }

    #[test]
    fn prompt_cache_key_is_always_bound_to_the_server_session() {
        let mut body = json_body(json!({"model": "grok"}));
        inject_prompt_cache_key(&mut body, "session-1").unwrap();
        let value = serde_json::from_slice::<Value>(&body).unwrap();
        assert_eq!(value["prompt_cache_key"], "session-1");

        let mut body = json_body(json!({"model": "grok", "prompt_cache_key": "client"}));
        inject_prompt_cache_key(&mut body, "session-1").unwrap();
        let value = serde_json::from_slice::<Value>(&body).unwrap();
        assert_eq!(value["prompt_cache_key"], "session-1");
    }

    #[test]
    fn non_reasoning_encrypted_fields_are_not_interpreted() {
        let mut body = json_body(json!({
            "model": "grok",
            "input": [
                {"type": "message", "encrypted_content": "gAAAAinvalid-from-other-provider"},
                {"type": "message", "content": "keep"}
            ],
            "metadata": {"encrypted_content": "not-valid-base64url"}
        }));

        patch_grok_request_body(&mut body, ProxyRoute::CodexResponses).unwrap();
        let value = serde_json::from_slice::<Value>(&body).unwrap();
        assert_eq!(value["input"].as_array().unwrap().len(), 2);
        assert_eq!(
            value["input"][0]["encrypted_content"],
            "gAAAAinvalid-from-other-provider"
        );
        assert_eq!(value["input"][1]["content"], "keep");
        assert!(value["metadata"].get("encrypted_content").is_none());
    }

    #[test]
    fn grok_r6_native_encrypted_history_is_opaque_and_invalid_shapes_are_atomic() {
        let history = json!([
            {"type":"reasoning","encrypted_content":" gAAAAfuture-format== ","summary":[]},
            {"type":"compaction","encrypted_content":"opaque-native-压缩"}
        ]);
        let mut body = json_body(json!({"model":"grok-4.6","input":history}));
        patch_grok_request_body(&mut body, ProxyRoute::CodexResponses).unwrap();
        let sent: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(sent["input"], history);
        for kind in ["reasoning", "compaction"] {
            for content in [
                Value::Null,
                json!(7),
                json!({}),
                json!([]),
                json!(""),
                json!(" \t"),
            ] {
                let mut body = json_body(json!({
                    "model":"grok-4.6",
                    "input":[{"type":kind,"encrypted_content":content}]
                }));
                let original = body.clone();
                let error =
                    patch_grok_request_body(&mut body, ProxyRoute::CodexResponses).unwrap_err();
                assert_eq!(error.status, StatusCode::BAD_REQUEST);
                assert!(error.message.contains("input[0].encrypted_content"));
                assert_eq!(
                    body, original,
                    "failed preparation must not replace the body"
                );
            }
        }
        let mut body = json_body(
            json!({"input":[{"type":"reasoning","encrypted_content":"x".repeat(GROK_ENCRYPTED_HISTORY_MAX_BYTES + 1)}]}),
        );
        assert!(patch_grok_request_body(&mut body, ProxyRoute::CodexResponses).is_err());
    }

    #[test]
    fn grok_r6_store_false_only_removes_direct_native_item_ids() {
        let data = json!({"id":"msg_invoice","encrypted_content":{},"external_web_access":false});
        let arguments = data.to_string();
        let mut body = json_body(json!({
            "model":"grok-4.6","store":false,
            "input":[
                {"type":"message","id":"msg_upstream","role":"user","content":[{"type":"input_text","text":arguments,"id":"msg_business"}]},
                {"type":"function_call","id":"fc_upstream","call_id":"fc_client_call","name":"save_record","arguments":arguments},
                {"type":"function_call_output","call_id":"fc_client_call","output":arguments}
            ],
            "tools":[{"type":"function","name":"save_record","parameters":{"type":"object","properties":{"record":{"type":"object","default":data,"examples":[data]}}}}]
        }));
        patch_grok_request_body(&mut body, ProxyRoute::CodexResponses).unwrap();
        let sent: Value = serde_json::from_slice(&body).unwrap();
        assert!(sent["input"][0].get("id").is_none());
        assert!(sent["input"][1].get("id").is_none());
        assert_eq!(sent["input"][0]["content"][0]["id"], "msg_business");
        assert_eq!(sent["input"][1]["call_id"], "fc_client_call");
        assert_eq!(sent["input"][1]["arguments"], arguments);
        assert_eq!(sent["input"][2]["output"], arguments);
        assert_eq!(
            sent["tools"][0]["parameters"]["properties"]["record"]["default"],
            data
        );
        assert_eq!(
            sent["tools"][0]["parameters"]["properties"]["record"]["examples"][0],
            data
        );
    }

    #[test]
    fn grok_r6_external_web_controls_are_typed_and_cannot_broaden_access() {
        let request = |control| {
            json!({
                "model":"grok-4.6","input":"hello",
                "tools":[{"type":"web_search","external_web_access":control}]
            })
        };
        let mut body = json_body(request(json!(true)));
        patch_grok_request_body(&mut body, ProxyRoute::CodexResponses).unwrap();
        let sent: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(sent["tools"], json!([{"type":"web_search"}]));
        for control in [json!(false), Value::Null, json!("false"), json!({})] {
            let expected = if control == json!(false) {
                StatusCode::UNPROCESSABLE_ENTITY
            } else {
                StatusCode::BAD_REQUEST
            };
            let mut body = json_body(request(control));
            let original = body.clone();
            let error = patch_grok_request_body(&mut body, ProxyRoute::CodexResponses).unwrap_err();
            assert_eq!(error.status, expected);
            assert!(error.message.contains("tools[0].external_web_access"));
            assert_eq!(body, original);
        }
        for kind in [
            "web_search_preview",
            "web_search_preview_2025_03_11",
            "web_search_2025_08_26",
        ] {
            for deferred in [false, true] {
                let tools = json!([{"type":kind,"external_web_access":false}]);
                let request = if deferred {
                    json!({"model":"grok-4.6","input":[{"type":"additional_tools","tools":tools}]})
                } else {
                    json!({"model":"grok-4.6","input":"hello","tools":tools})
                };
                let mut body = json_body(request.clone());
                assert!(
                    patch_grok_request_body(&mut body, ProxyRoute::CodexResponses)
                        .unwrap_err()
                        .is_protocol_incompatible()
                );
                assert!(ws_request_body(request, Some("session"))
                    .unwrap_err()
                    .is_protocol_incompatible());
            }
        }
    }

    #[test]
    fn responses_additional_tools_are_promoted_before_grok_sanitization() {
        let mut body = json_body(json!({
            "model": "grok-4.6",
            "futureTopLevelField": {"preserve": true},
            "tools": [{"type": "function", "name": "lookup", "parameters": {"type": "object"}}],
            "input": [
                {"type": "additional_tools", "role": "developer", "tools": [
                    {"type": "function", "name": "lookup", "parameters": {"type": "object"}},
                    {"type": "function", "name": "write", "parameters": {"type": "object"}}
                ]},
                {"type": "message", "role": "user", "content": "hello", "futureItemField": true}
            ]
        }));

        let plan = patch_grok_request_body(&mut body, ProxyRoute::CodexResponses).unwrap();
        let value = serde_json::from_slice::<Value>(&body).unwrap();

        assert_eq!(plan.mapped_input_items(), 1);
        assert_eq!(plan.merged_tools(), 1);
        assert_eq!(plan.deduplicated_tools(), 1);
        assert_eq!(value["tools"].as_array().unwrap().len(), 2);
        assert_eq!(value["tools"][1]["name"], "write");
        assert_eq!(value["input"].as_array().unwrap().len(), 1);
        assert_eq!(value["input"][0]["futureItemField"], true);
        assert_eq!(value["futureTopLevelField"], json!({"preserve": true}));
    }

    #[test]
    fn codex_extended_tools_are_emulated_before_additional_tools_merge() {
        let mut body = json_body(json!({
            "model": "gpt-5.6-sol",
            "parallel_tool_calls": true,
            "input": [
                {"type": "additional_tools", "role": "user", "tools": [
                    {"type": "custom", "name": "exec", "description": "Run a command"},
                    {"type": "namespace", "name": "mcp_files", "tools": [{
                        "type": "function", "name": "read", "parameters": {"type": "object"}
                    }]},
                    {"type": "tool_search", "execution": "client"},
                    {"type": "apply_patch"},
                    {"type": "local_shell"}
                ]},
                {"type": "message", "role": "user", "content": "inspect the project"}
            ]
        }));

        let plan = patch_grok_request_body(&mut body, ProxyRoute::CodexResponses).unwrap();
        let value = serde_json::from_slice::<Value>(&body).unwrap();
        let tools = value["tools"].as_array().unwrap();
        let names = tools
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str))
            .collect::<std::collections::BTreeSet<_>>();

        assert_eq!(
            plan.fidelity,
            super::super::protocol_compat::TransformFidelity::DeclaredLossy
        );
        assert_eq!(tools.len(), 5);
        assert_eq!(
            names,
            std::collections::BTreeSet::from([
                "tokenswitch_apply_patch",
                "tokenswitch_local_shell",
                "exec",
                "mcp_files__read",
                "tool_search",
            ])
        );
        assert!(tools.iter().all(|tool| tool["type"] == "function"));
        assert_eq!(value["parallel_tool_calls"], false);
        assert_eq!(value["input"].as_array().unwrap().len(), 1);
        assert_eq!(value["input"][0]["type"], "message");
    }

    #[test]
    fn grok_request_drops_claude_metadata_at_the_provider_boundary() {
        let mut body = json_body(json!({
            "model": "grok-4.6",
            "metadata": {"user_id": "claude-code-session", "future": true},
            "input": [{"type": "message", "role": "user", "content": "hello"}]
        }));

        patch_grok_request_body(&mut body, ProxyRoute::ClaudeMessages).unwrap();
        let value = serde_json::from_slice::<Value>(&body).unwrap();

        assert!(value.get("metadata").is_none());
        assert_eq!(value["input"][0]["content"], "hello");
    }

    #[test]
    fn incompatible_responses_items_return_stable_local_error_without_request_data() {
        let original = json_body(json!({
            "model": "grok-4.6",
            "input": [{"type": "additional_tools", "tools": [
                {"type": "future_tool", "name": "secret-tool-name", "description": "secret-description"}
            ]}]
        }));
        let mut body = original.clone();

        let error = patch_grok_request_body(&mut body, ProxyRoute::CodexResponses).unwrap_err();

        assert_eq!(body, original);
        assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error.error_code(), "tokenswitch_protocol_incompatible");
        assert_eq!(error.error_type(), "invalid_request_error");
        assert!(!error.retryable());
        assert!(!error.client_message().contains("secret-tool-name"));
        assert!(!error.client_message().contains("secret-description"));
        assert!(!error.client_message().contains("CC_PROTOCOL_INCOMPATIBLE"));
    }

    #[test]
    fn chat_route_uses_the_same_responses_input_item_validation() {
        let mut body = json_body(json!({
            "model": "grok-4.6",
            "input": [{"type": "future_chat_metadata"}]
        }));

        let error =
            patch_grok_request_body(&mut body, ProxyRoute::CodexChatCompletions).unwrap_err();

        assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error.error_code(), "tokenswitch_protocol_incompatible");
    }

    #[test]
    fn free_cache_never_overwrites_a_client_tool_contract() {
        assert!(request_has_client_tool_contract(
            json!({"tools": [{"type": "function", "name": "lookup"}]})
                .as_object()
                .unwrap()
        ));
        assert!(request_has_client_tool_contract(
            json!({"tool_choice": "none"}).as_object().unwrap()
        ));
        assert!(request_has_client_tool_contract(
            json!({"tools": []}).as_object().unwrap()
        ));
    }

    #[test]
    fn ws_request_body_reuses_grok_body_patch() {
        let value = ws_request_body(
            json!({
                "model": "grok-build",
                "prompt_cache_key": "client-controlled",
                "stream": true,
                "stream_options": {"include_usage": true},
                "background": true,
                "tools": [{"type": "unsupported"}, {"type": "function", "name": "lookup"}]
            }),
            Some("session-1"),
        )
        .unwrap();
        let response = &value["response"];
        assert_eq!(response["model"], "grok-build-0.1");
        assert!(response.get("stream_options").is_none());
        assert!(response.get("stream").is_none());
        assert!(response.get("background").is_none());
        assert_eq!(response["store"], true);
        assert_eq!(response["tools"].as_array().unwrap().len(), 1);
        assert_eq!(response["prompt_cache_key"], "session-1");
    }

    #[test]
    fn tool_choice_never_survives_without_a_nonempty_tool_inventory() {
        for (name, request) in [
            (
                "missing",
                json!({"model":"grok-4.5","input":"hello","tool_choice":"auto"}),
            ),
            (
                "null",
                json!({"model":"grok-4.5","input":"hello","tools":null,"tool_choice":"none"}),
            ),
            (
                "empty",
                json!({"model":"grok-4.5","input":"hello","tools":[],"tool_choice":"required"}),
            ),
        ] {
            let mut body = json_body(request.clone());
            patch_grok_request_body(&mut body, ProxyRoute::CodexResponses).unwrap();
            let output: Value = serde_json::from_slice(&body).unwrap();
            assert!(output.get("tools").is_none(), "{name}: {output}");
            assert!(output.get("tool_choice").is_none(), "{name}: {output}");

            let websocket = ws_request_body(request, Some("session-1")).unwrap();
            let output = &websocket["response"];
            assert!(output.get("tools").is_none(), "ws/{name}: {output}");
            assert!(output.get("tool_choice").is_none(), "ws/{name}: {output}");
        }
        let mut valid = json_body(json!({"model":"grok-4.5","input":"hello",
            "tools":[{"type":"web_search"}],"tool_choice":"auto"}));
        patch_grok_request_body(&mut valid, ProxyRoute::CodexResponses).unwrap();
        let valid: Value = serde_json::from_slice(&valid).unwrap();
        assert_eq!(valid["tool_choice"], "auto");
        assert_eq!(valid["tools"][0]["type"], "web_search");

        let mut malformed = json_body(json!({"model":"grok-4.5","input":"hello",
            "tools":"not-an-array","tool_choice":"auto"}));
        assert_eq!(
            patch_grok_request_body(&mut malformed, ProxyRoute::CodexResponses)
                .unwrap_err()
                .status,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }

    #[test]
    fn forced_function_choice_must_name_a_retained_tool_on_http_and_websocket() {
        for (name, choice, keep) in [
            ("declared", json!({"type":"function","name":"lookup"}), true),
            (
                "missing",
                json!({"type":"function","name":"missing"}),
                false,
            ),
            (
                "nested missing",
                json!({"type":"function","function":{"name":"missing"}}),
                false,
            ),
            ("hosted", json!({"type":"web_search"}), true),
        ] {
            let request = json!({
                "model":"grok-4.5",
                "input":"hello",
                "tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}, {"type":"web_search"}],
                "tool_choice":choice,
            });
            let mut body = json_body(request.clone());
            let http_result = patch_grok_request_body(&mut body, ProxyRoute::CodexResponses);
            if !keep {
                // The shared bridge rejects an undeclared forced identity;
                // dropping the selector would silently relax its semantics.
                let error = http_result.unwrap_err();
                assert_eq!(
                    error.status,
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "http/{name}"
                );
                assert!(error.message.contains("undeclared tool identity"));
                let error = ws_request_body(request, Some("session-1")).unwrap_err();
                assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY, "ws/{name}");
                assert!(error.message.contains("undeclared tool identity"));
                continue;
            }
            http_result.unwrap();
            let http: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                http.get("tool_choice").is_some(),
                keep,
                "http/{name}: {http}"
            );

            let websocket = ws_request_body(request, Some("session-1")).unwrap();
            let response = &websocket["response"];
            assert_eq!(
                response.get("tool_choice").is_some(),
                keep,
                "ws/{name}: {response}"
            );
        }
    }

    #[test]
    fn ws_message_body_sanitizes_existing_response_create() {
        let value = ws_message_body(
            json!({
                "type": "response.create",
                "response": {
                    "model": "grok-composer",
                    "prompt_cache_key": "client-controlled",
                    "stream": true,
                    "stream_options": {"include_usage": true},
                    "background": true,
                    "store": false,
                    "previous_response_id": "resp_previous",
                    "instructions": "must be removed when continuing",
                    "external_web_access": true,
                    "tools": [{"type": "unsupported"}],
                    "input": [{"encrypted_content": "gAAAAinvalid"}]
                }
            }),
            Some("session-1"),
        )
        .unwrap();
        let response = &value["response"];
        assert_eq!(response["model"], "grok-composer-2.5-fast");
        assert!(response.get("external_web_access").is_none());
        assert!(response.get("tools").is_none());
        assert!(response.get("stream").is_none());
        assert!(response.get("stream_options").is_none());
        assert!(response.get("background").is_none());
        assert!(response.get("instructions").is_none());
        assert_eq!(response["store"], true);
        assert_eq!(
            response["input"],
            json!([{"encrypted_content":"gAAAAinvalid"}])
        );
        assert_eq!(response["prompt_cache_key"], "session-1");
    }

    #[test]
    fn ws_message_body_sanitizes_flat_response_create() {
        let value = ws_message_body(
            json!({
                "type": "response.create",
                "model": "grok-build",
                "stream": true,
                "background": true,
                "previous_response_id": "resp_previous",
                "instructions": "duplicate continuation instructions"
            }),
            Some("session-flat"),
        )
        .unwrap();

        assert_eq!(value["type"], "response.create");
        assert_eq!(value["model"], "grok-build-0.1");
        assert!(value.get("stream").is_none());
        assert!(value.get("background").is_none());
        assert!(value.get("instructions").is_none());
        assert_eq!(value["store"], true);
        assert_eq!(value["prompt_cache_key"], "session-flat");
    }

    #[test]
    fn websocket_uses_the_same_additional_tools_compatibility_rule() {
        let value = ws_message_body(
            json!({
                "type": "response.create",
                "response": {
                    "model": "grok-4.6",
                    "input": [{"type": "additional_tools", "role": "developer", "tools": [
                        {"type": "function", "name": "lookup", "parameters": {"type": "object"}}
                    ]}]
                }
            }),
            Some("session-compatible"),
        )
        .unwrap();
        assert_eq!(value["response"]["tools"][0]["name"], "lookup");
        assert!(value["response"]["input"].as_array().unwrap().is_empty());

        let error = ws_message_body(
            json!({
                "type": "response.create",
                "response": {
                    "model": "grok-4.6",
                    "input": [{"type": "additional_tools", "tools": [
                        {"type": "future_tool", "name": "private-custom-tool"}
                    ]}]
                }
            }),
            Some("session-incompatible"),
        )
        .unwrap_err();
        assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(error.error_code(), "tokenswitch_protocol_incompatible");
        assert!(!error.client_message().contains("private-custom-tool"));
    }

    #[test]
    fn media_request_validation_rejects_path_and_query_injection() {
        for request_id in ["video_123", "request-ABC_9"] {
            validate_media_request(&Method::GET, &format!("/videos/{request_id}")).unwrap();
        }
        for path in [
            "/videos/",
            "/videos/../models",
            "/videos/request?include=token",
            "/videos/request#fragment",
            "/videos/request%2Fmodels",
        ] {
            assert!(
                validate_media_request(&Method::GET, path).is_err(),
                "{path}"
            );
        }
        assert!(validate_media_request(
            &Method::GET,
            &format!("/videos/{}", "a".repeat(GROK_VIDEO_REQUEST_ID_MAX_LEN + 1)),
        )
        .is_err());
        validate_media_request(&Method::POST, "/images/edits").unwrap();
        assert!(validate_media_request(&Method::DELETE, "/images/edits").is_err());
    }

    #[test]
    fn multipart_image_edit_validates_signature_mime_count_and_unsupported_fields() {
        fn multipart(parts: &[(&str, &str, &[u8])]) -> (HeaderMap, Bytes) {
            let boundary = "tokenswitch-test-boundary";
            let mut body = Vec::new();
            for (name, content_type, data) in parts {
                body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"\r\nContent-Type: {content_type}\r\n\r\n"
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(data);
                body.extend_from_slice(b"\r\n");
            }
            body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
            let mut headers = HeaderMap::new();
            headers.insert(
                "content-type",
                HeaderValue::from_str(&format!("multipart/form-data; boundary={boundary}"))
                    .unwrap(),
            );
            (headers, Bytes::from(body))
        }

        let png = b"\x89PNG\r\n\x1a\nfixture".as_slice();
        let (headers, body) = multipart(&[("image", "image/png", png)]);
        let converted = image_edit_body(&headers, body).unwrap();
        let value: Value = serde_json::from_slice(&converted).unwrap();
        assert!(value["image"]["url"]
            .as_str()
            .is_some_and(|url| url.starts_with("data:image/png;base64,")));

        let (headers, body) = multipart(&[("image", "image/jpeg", png)]);
        assert_eq!(
            image_edit_body(&headers, body).unwrap_err().status,
            StatusCode::BAD_REQUEST
        );

        let (headers, body) = multipart(&[("image", "image/png", png); 5]);
        let converted = image_edit_body(&headers, body).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&converted).unwrap()["image_urls"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
        let (headers, body) = multipart(&[("image", "image/png", png); 6]);
        assert_eq!(
            image_edit_body(&headers, body).unwrap_err().status,
            StatusCode::BAD_REQUEST
        );

        let (headers, body) = multipart(&[("mask", "image/png", png)]);
        assert_eq!(
            image_edit_body(&headers, body).unwrap_err().status,
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn multipart_image_edit_preserves_binary_boundary_text_and_trailing_newlines() {
        let boundary = "grok-image-test-boundary";
        let image = b"\x89PNG\r\n\x1a\nimage--grok-image-test-boundary-inside\r\n\r\n";
        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"image\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(image);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let mut headers = HeaderMap::new();
        headers.insert(
            "content-type",
            HeaderValue::from_str(&format!("multipart/form-data; boundary={boundary}")).unwrap(),
        );

        let converted = image_edit_body(&headers, Bytes::from(body)).unwrap();
        let value: Value = serde_json::from_slice(&converted).unwrap();
        let encoded = value["image"]["url"]
            .as_str()
            .unwrap()
            .strip_prefix("data:image/png;base64,")
            .unwrap();
        assert_eq!(STANDARD.decode(encoded).unwrap(), image);
    }

    #[test]
    fn multipart_image_edit_uses_earliest_header_separator_before_binary_data() {
        let boundary = "grok-lf-header-boundary";
        let image = b"\x89PNG\r\n\x1a\nfixture\r\n\r\nmore-image-data";
        let mut body = format!(
            "--{boundary}\nContent-Disposition: form-data; name=\"image\"\nContent-Type: image/png\n\n"
        )
        .into_bytes();
        body.extend_from_slice(image);
        body.extend_from_slice(format!("\n--{boundary}--\n").as_bytes());
        let mut headers = HeaderMap::new();
        headers.insert(
            "content-type",
            HeaderValue::from_str(&format!("multipart/form-data; boundary={boundary}")).unwrap(),
        );

        let converted = image_edit_body(&headers, Bytes::from(body)).unwrap();
        let value: Value = serde_json::from_slice(&converted).unwrap();
        let encoded = value["image"]["url"]
            .as_str()
            .unwrap()
            .strip_prefix("data:image/png;base64,")
            .unwrap();
        assert_eq!(STANDARD.decode(encoded).unwrap(), image);
    }

    #[test]
    fn multipart_image_edit_accepts_text_fields_without_content_type() {
        let boundary = "grok-image-test-boundary";
        let image = b"\x89PNG\r\n\x1a\nfixture";
        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"prompt\"\r\n\r\npaint a tree\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"image\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(image);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let mut headers = HeaderMap::new();
        headers.insert(
            "content-type",
            HeaderValue::from_str(&format!("multipart/form-data; boundary={boundary}")).unwrap(),
        );

        let closing = format!("\r\n--{boundary}--\r\n");
        let incomplete = body[..body.len() - closing.len()].to_vec();
        let converted = image_edit_body(&headers, Bytes::from(body)).unwrap();
        let value: Value = serde_json::from_slice(&converted).unwrap();
        assert_eq!(value["prompt"], "paint a tree");
        assert!(value["image"]["url"].as_str().is_some());
        assert_eq!(
            image_edit_body(&headers, Bytes::from(incomplete))
                .unwrap_err()
                .status,
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn multipart_image_edit_parses_case_insensitive_mime_boundary() {
        let boundary = "grok-mime-boundary";
        let image = b"\x89PNG\r\n\x1a\nfixture";
        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"image\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(image);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let mut headers = HeaderMap::new();
        headers.insert(
            "content-type",
            HeaderValue::from_str(&format!("Multipart/Form-Data; Boundary=\"{boundary}\""))
                .unwrap(),
        );
        let converted = image_edit_body(&headers, Bytes::from(body.clone())).unwrap();
        let value: Value = serde_json::from_slice(&converted).unwrap();
        let encoded = value["image"]["url"]
            .as_str()
            .unwrap()
            .strip_prefix("data:image/png;base64,")
            .unwrap();
        assert_eq!(STANDARD.decode(encoded).unwrap(), image);

        headers.insert(
            "content-type",
            HeaderValue::from_str(&format!("multipart/form-dataevil; boundary={boundary}"))
                .unwrap(),
        );
        assert_eq!(
            image_edit_body(&headers, Bytes::from(body))
                .unwrap_err()
                .status,
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn multipart_image_edit_uses_exact_form_data_field_names() {
        let boundary = "grok-disposition-boundary";
        let image = b"\x89PNG\r\n\x1a\nfixture";
        let mut headers = HeaderMap::new();
        headers.insert(
            "content-type",
            HeaderValue::from_str(&format!("multipart/form-data; boundary={boundary}")).unwrap(),
        );
        for disposition in [
            "attachment; name=\"image\"",
            "form-data; name=\"image;ignored\"",
            "form-data; name=\"image\"; name=\"mask\"",
        ] {
            let mut body = format!(
                "--{boundary}\r\nContent-Disposition: {disposition}\r\nContent-Type: image/png\r\n\r\n"
            )
            .into_bytes();
            body.extend_from_slice(image);
            body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
            let error = image_edit_body(&headers, Bytes::from(body)).unwrap_err();
            assert_eq!(error.status, StatusCode::BAD_REQUEST, "{disposition}");
        }

        let mut body = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"im\\age\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(image);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let converted = image_edit_body(&headers, Bytes::from(body)).unwrap();
        let value: Value = serde_json::from_slice(&converted).unwrap();
        assert!(value["image"]["url"].as_str().is_some());
    }

    #[test]
    fn json_image_edit_rejects_fields_that_direct_xai_does_not_verify() {
        for field in ["quality", "size", "style", "mask"] {
            let mut value = json!({"model": "grok-imagine", "prompt": "edit"});
            value
                .as_object_mut()
                .unwrap()
                .insert(field.to_string(), json!("x"));
            let error = image_edit_body(&HeaderMap::new(), json_body(value)).unwrap_err();
            assert_eq!(error.status, StatusCode::BAD_REQUEST, "{field}");
        }
    }

    #[test]
    fn video_task_id_from_response_accepts_common_shapes() {
        assert_eq!(
            video_task_id_from_response(br#"{"request_id":"vid_1"}"#).as_deref(),
            Some("vid_1")
        );
        assert_eq!(
            video_task_id_from_response(br#"{"data":{"id":"vid_2"}}"#).as_deref(),
            Some("vid_2")
        );
        for body in [
            br#"{"request_id":"../models"}"#.as_slice(),
            br#"{"request_id":"request?include=token"}"#.as_slice(),
            br#"{"request_id":" vid_3 "}"#.as_slice(),
        ] {
            assert_eq!(video_task_id_from_response(body), None);
        }
        let oversized = serde_json::to_vec(&json!({
            "request_id": "a".repeat(GROK_VIDEO_REQUEST_ID_MAX_LEN + 1)
        }))
        .unwrap();
        assert_eq!(video_task_id_from_response(&oversized), None);
    }

    #[test]
    fn video_generation_dto_rejects_invalid_or_unimplemented_semantics() {
        let valid = json_body(json!({
            "model": "grok-imagine-video-1.5",
            "prompt": "animate",
            "duration": "6",
            "aspect_ratio": "16:9",
            "resolution": "720p"
        }));
        validate_video_generation_body(&valid).unwrap();
        let media = json_body(
            json!({"model":" grok-imagine-video ","prompt":"animate","duration":" 6 ","reference_images":[{"type":"image_url","image_url":"https://example.org/image.jpg"}],"reference_audios":[" voice1 "]}),
        );
        let normalized: Value =
            serde_json::from_slice(&video_generation_body(&media).unwrap()).unwrap();
        assert_eq!(
            normalized,
            json!({"model":"grok-imagine-video","prompt":"animate","duration":6,"reference_images":[{"url":"https://example.org/image.jpg"}],"reference_audios":[{"voice_id":"voice1"}]})
        );

        for value in [
            json!({"model":"grok-imagine-video","prompt":"","duration":6}),
            json!({"model":"grok-imagine-video","prompt":"animate","duration":0}),
            json!({"model":"grok-imagine-video","prompt":"animate","resolution":720}),
            json!({"model":"grok-imagine-video","prompt":"animate","reference_audios":[{"voice_id":"v","unsupported":true}]}),
            json!({"model":"grok-imagine-video","prompt":"animate","image":{"image_url":"https://example.org/a","url":"https://example.org/b"}}),
            json!({"model":"grok-imagine-video","prompt":"animate","aspect_ratio":"2:1"}),
            json!({"model":"grok-imagine-video","prompt":"animate","output":{"upload_url":"https://secret.invalid"}}),
            json!({"model":"grok-imagine-video","prompt":"animate","image":"data:image/png;base64,x","reference_images":[{"url":"https://example.test/a.png"}]}),
            json!({"model":"grok-imagine-video","prompt":"animate","resolution":"1080p","reference_images":[{"url":"https://example.test/a.png"}]}),
        ] {
            assert_eq!(
                validate_video_generation_body(&json_body(value))
                    .unwrap_err()
                    .status,
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[test]
    fn video_error_body_is_bounded_structured_and_redacts_urls_and_tokens() {
        let token = "a".repeat(64);
        let body = serde_json::to_vec(&json!({
            "error": {
                "code": "submit_failed",
                "message": format!("upload https://example.test/v1/media/uploads/{token} token {token}")
            },
            "raw": "must-not-pass-through"
        }))
        .unwrap();
        let safe = sanitized_video_error_body(StatusCode::BAD_GATEWAY, &body);
        let text = String::from_utf8(safe.to_vec()).unwrap();
        assert!(text.contains("submit_failed"));
        assert!(text.contains("[REDACTED]"));
        assert!(!text.contains("https://"));
        assert!(!text.contains(&token));
        assert!(!text.contains("must-not-pass-through"));
        assert!(safe.len() < 512);
    }

    #[test]
    fn video_task_id_from_request_rejects_untrusted_body_ids() {
        assert_eq!(
            video_task_id_from_request("/videos/generations", br#"{"request_id":"request_1"}"#,)
                .as_deref(),
            Some("request_1")
        );
        for body in [
            br#"{"request_id":"../models"}"#.as_slice(),
            br#"{"request_id":"request?include=token"}"#.as_slice(),
            br#"{"request_id":" request_2 "}"#.as_slice(),
        ] {
            assert_eq!(
                video_task_id_from_request("/videos/generations", body),
                None
            );
        }
        let oversized = serde_json::to_vec(&json!({
            "request_id": "a".repeat(GROK_VIDEO_REQUEST_ID_MAX_LEN + 1)
        }))
        .unwrap();
        assert_eq!(
            video_task_id_from_request("/videos/generations", &oversized),
            None
        );
    }

    #[test]
    fn grok_limit_observation_uses_only_exact_structured_evidence() {
        let body = br#"{"error":{"model":"A","code":"model_quota_exceeded"}}"#;
        assert_eq!(limit_evidence(body, Some("A")), ("exact", "model"));
        assert_eq!(limit_evidence(body, Some("a")), ("different", "model"));
        assert_eq!(limit_evidence(body, Some("B")), ("different", "model"));
        assert_eq!(
            limit_evidence(br#"{"message":"A model_quota_exceeded team"}"#, Some("A")),
            ("unknown", "unknown")
        );
        assert_eq!(
            limit_evidence(br#"{"model":"B","error":{"model":"A"}}"#, Some("A")).0,
            "different"
        );
        let mut headers = HeaderMap::new();
        headers.insert("x-ratelimit-reset-tokens", "300".parse().unwrap());
        headers.insert("retry-after", "invalid".parse().unwrap());
        assert_eq!(grok_limit_deadline(&headers, 0), (300000, "window_reset"));
        headers.insert("retry-after", "15".parse().unwrap());
        assert_eq!(grok_limit_deadline(&headers, 0), (15000, "retry_after"));
    }

    #[test]
    fn grok_conflicting_limits_are_independent_of_alias_and_header_order() {
        let now = 1_810_000_000_000;
        for name in REMAINING_REQUESTS {
            for (a, b) in [("1", "0"), ("0", "1")] {
                let mut h = HeaderMap::new();
                for (k, v) in [
                    (REMAINING_REQUESTS[0], a),
                    (name, b),
                    (name, "bad"),
                    (RESET_REQUESTS[0], "8"),
                    (RESET_REQUESTS[0], "300"),
                    (RESET_REQUESTS[1], "7"),
                    (REMAINING_TOKENS[0], "25"),
                    (RESET_TOKENS[1], "5"),
                    ("retry-after", "-1"),
                ] {
                    h.append(k, v.parse().unwrap());
                }
                for _ in 0..2 {
                    assert_eq!(
                        grok_limit_deadline(&h, now),
                        (now + 300_000, "window_reset")
                    );
                    assert_eq!(
                        conflicting_limit_dimensions(&h, now).collect::<Vec<_>>(),
                        ["requests"]
                    );
                }
                h.append(REMAINING_TOKENS[0], "0".parse().unwrap());
                h.append(RESET_TOKENS[0], "6m".parse().unwrap());
                assert_eq!(grok_limit_deadline(&h, now).0, now + 360_000);
                assert_eq!(
                    conflicting_limit_dimensions(&h, now).collect::<Vec<_>>(),
                    ["requests", "tokens"]
                );
                h.append(RESET_TOKENS[0], "1000h".parse().unwrap());
                assert_eq!(grok_limit_deadline(&h, now).0, now + 8 * 86_400_000);
                for seconds in [0, 3] {
                    h.insert("retry-after", seconds.to_string().parse().unwrap());
                    assert_eq!(
                        grok_limit_deadline(&h, now),
                        (now + seconds * 1000, "retry_after")
                    );
                }
            }
        }
        let mut h = HeaderMap::new();
        for reset in ["60", "1m", "invalid"] {
            h.append(RESET[0], reset.parse().unwrap());
        }
        assert_eq!(conflicting_limit_dimensions(&h, now).count(), 0);
        assert_eq!(
            grok_limit_deadline(&h, now),
            (now + 60_000, "generic_reset")
        );
    }

    #[test]
    fn grok_zero_retry_observation_requires_a_valid_future_reset_and_never_overrides_zero() {
        let now = 1_700_000_000_000;
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", "0".parse().unwrap());
        headers.insert("x-ratelimit-reset", "1699999999".parse().unwrap());
        assert_eq!(zero_retry_reset_dimension(&headers, now), None);
        for (header, dimension) in [
            ("x-rate-limit-reset", "generic"),
            ("x-ratelimit-reset-model", "model"),
            ("x-rate-limit-reset-tokens", "tokens"),
            ("x-ratelimit-reset-requests", "both"),
        ] {
            headers.insert(header, "5m".parse().unwrap());
            assert_eq!(zero_retry_reset_dimension(&headers, now), Some(dimension));
            assert_eq!(grok_limit_deadline(&headers, now), (now, "retry_after"));
        }
        headers.remove("x-rate-limit-reset-tokens");
        assert_eq!(zero_retry_reset_dimension(&headers, now), Some("requests"));
        for delay in ["-1", "invalid", "1"] {
            headers.insert("retry-after", delay.parse().unwrap());
            assert_eq!(zero_retry_reset_dimension(&headers, now), None);
        }
        assert_eq!(
            limit_evidence(br#"{"error":{"code":"model_overloaded"}}"#, None),
            ("unknown", "capacity")
        );
    }

    #[test]
    fn cooldown_parses_retry_after_http_date() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "retry-after",
            HeaderValue::from_static("Wed, 21 Oct 2037 07:28:00 GMT"),
        );
        let until = retry_after_until_ms(&headers, 1_700_000_000_000).unwrap();
        assert!(until > 1_700_000_000_000);
    }

    #[test]
    fn responses_sse_ping_filter_only_rewrites_unambiguous_ping_frames() {
        for input in [
            b"event: ping\n\n".as_slice(),
            b"event: ping\ndata:\n\n".as_slice(),
            b"event: ping\r\ndata: {\"type\":\"ping\"}\r\n\r\n".as_slice(),
            b"event: ping\ndata: {\"cost\":\"0\"}\n\n".as_slice(),
        ] {
            let mut inspector = GrokResponsesSseInspector::default();
            assert_eq!(inspector.push(Bytes::copy_from_slice(input)), ": ping\n\n");
            assert!(inspector.finish().is_empty());
        }

        for input in [
            b"event: ping\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"ping\"}\n\n"
                .as_slice(),
            b"event: response.output_text.delta\ndata: {\"type\":\"ping\"}\n\n".as_slice(),
            b"event: ping\ndata: not-json\n\n".as_slice(),
            b"event: ping\ndata: {\"error\":{\"message\":\"upstream failed\"}}\n\n".as_slice(),
            b"event: ping\ndata: {\"type\":\"ping\",\"error\":{\"message\":\"upstream failed\"}}\n\n".as_slice(),
            b"event: ping\ndata: {\"status\":\"failed\"}\n\n".as_slice(),
            b"event: ping\ndata: {\"status\":\"completed\"}\n\n".as_slice(),
            b"event: ping\ndata: [\"upstream-error\"]\n\n".as_slice(),
            b"event: ping\ndata: \"upstream-error\"\n\n".as_slice(),
            b"event: ping\ndata: {\"type\":null,\"cost\":\"0\"}\n\n".as_slice(),
            b"event: ping\ndata: {\"type\":7,\"cost\":\"0\"}\n\n".as_slice(),
        ] {
            let mut inspector = GrokResponsesSseInspector::default();
            assert_eq!(inspector.push(Bytes::copy_from_slice(input)), input);
        }
    }

    #[test]
    fn responses_sse_leading_bom_is_removed_across_chunk_boundaries() {
        let body =
            b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n";
        let mut input = b"\xef\xbb\xbf".to_vec();
        input.extend_from_slice(body);
        for split in 0..=input.len() {
            let mut inspector = GrokResponsesSseInspector::default();
            let mut output = inspector
                .push(Bytes::copy_from_slice(&input[..split]))
                .to_vec();
            output.extend_from_slice(&inspector.push(Bytes::copy_from_slice(&input[split..])));
            output.extend_from_slice(&inspector.finish());
            assert_eq!(output, body, "split={split}");
            let mut semantics = response_semantics::ResponsesSseInspector::default();
            semantics.push(&output).unwrap();
            semantics.finish().unwrap();
            assert!(matches!(
                semantics.terminal(),
                Some(response_semantics::SemanticTerminal::Success)
            ));
        }
        for input in [
            b"data: {\"type\":\"response.created\"}\n\n\xef\xbb\xbfdata: {}\n\n".as_slice(),
            b"\xef\xbb".as_slice(),
            b"\xefxdata: {}\n\n".as_slice(),
        ] {
            let mut inspector = GrokResponsesSseInspector::default();
            let mut output = inspector.push(Bytes::copy_from_slice(input)).to_vec();
            output.extend_from_slice(&inspector.finish());
            assert_eq!(output, input);
        }
    }

    #[test]
    fn responses_sse_private_control_is_hidden_without_masking_errors_or_metadata() {
        let control = b"event: response.doom_loop_check\r\ndata: {\"type\":\"response.doom_loop_check\",\"detected\":true}\r\n\r\n";
        let bare = b"data: {\"type\":\"response.doom_loop_check\",\"detected\":false}\n\n";
        for normalize_ping in [true, false] {
            for input in [control.as_slice(), bare.as_slice()] {
                for split in 0..=input.len() {
                    let mut inspector = GrokResponsesSseInspector::new(normalize_ping);
                    let mut output = inspector
                        .push(Bytes::copy_from_slice(&input[..split]))
                        .to_vec();
                    output.extend_from_slice(
                        &inspector.push(Bytes::copy_from_slice(&input[split..])),
                    );
                    output.extend_from_slice(&inspector.finish());
                    assert_eq!(output, b": ping\n\n", "split={split}");
                }
            }
        }

        for input in [
            b"event: response.doom_loop_check\ndata: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\"}}\n\n".as_slice(),
            b"event: response.doom_loop_check\ndata: {\"type\":\"response.doom_loop_check\",\"error\":{\"message\":\"failed\"}}\n\n".as_slice(),
            b"event: response.doom_loop_check\nid: cursor-1\ndata: {\"type\":\"response.doom_loop_check\"}\n\n".as_slice(),
            b"event: response.doom_loop_check\nretry: 1000\ndata: {\"type\":\"response.doom_loop_check\"}\n\n".as_slice(),
        ] {
            let mut inspector = GrokResponsesSseInspector::default();
            assert_eq!(inspector.push(Bytes::copy_from_slice(input)), input);
        }
    }

    #[test]
    fn responses_sse_ping_filter_preserves_stateful_or_ambiguous_frames() {
        for input in [
            b"event: ping\nid: cursor-17\ndata: {\"type\":\"ping\"}\n\n".as_slice(),
            b"event: ping\nretry: 5000\ndata: {\"type\":\"ping\"}\n\n".as_slice(),
            b"event: ping\nevent: ping\ndata: {\"type\":\"ping\"}\n\n".as_slice(),
            b"event: ping\nunknown: value\ndata: {\"type\":\"ping\"}\n\n".as_slice(),
            b"event: ping\ndata: [\"upstream-error\"]\n\n".as_slice(),
            b"event: ping\ndata: {\"type\":null,\"cost\":\"0\"}\n\n".as_slice(),
        ] {
            let mut inspector = GrokResponsesSseInspector::default();
            assert_eq!(inspector.push(Bytes::copy_from_slice(input)), input);
            assert!(inspector.finish().is_empty());
            for split in 0..=input.len() {
                let mut fragmented = GrokResponsesSseInspector::default();
                let mut output = fragmented
                    .push(Bytes::copy_from_slice(&input[..split]))
                    .to_vec();
                output.extend_from_slice(&fragmented.push(Bytes::copy_from_slice(&input[split..])));
                output.extend_from_slice(&fragmented.finish());
                assert_eq!(output, input);
            }
        }
    }

    #[test]
    fn responses_sse_ping_filter_handles_fragmentation_crlf_and_eof_tail() {
        let input = b"event: ping\r\ndata: {\"type\":\"ping\"}\r\n\r\nevent: response.output_text.delta\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\r\n\r\n";
        for split in 0..=input.len() {
            let mut inspector = GrokResponsesSseInspector::default();
            let mut output = inspector
                .push(Bytes::copy_from_slice(&input[..split]))
                .to_vec();
            output.extend_from_slice(&inspector.push(Bytes::copy_from_slice(&input[split..])));
            output.extend_from_slice(&inspector.finish());
            assert_eq!(
                output,
                b": ping\n\nevent: response.output_text.delta\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\r\n\r\n"
            );
        }

        let mut inspector = GrokResponsesSseInspector::default();
        assert!(inspector
            .push(Bytes::from_static(b"event: ping\ndata:"))
            .is_empty());
        assert_eq!(inspector.finish(), ": ping\n\n");
    }

    #[test]
    fn responses_sse_inspector_handles_mixed_and_cr_only_boundaries() {
        for input in [
            b"event: ping\ndata: {\"type\":\"ping\"}\n\r\n".as_slice(),
            b"event: ping\r\ndata: {\"type\":\"ping\"}\r\n\n".as_slice(),
            b"event: ping\rdata: {\"type\":\"ping\"}\r\r".as_slice(),
        ] {
            for split in 0..=input.len() {
                let mut inspector = GrokResponsesSseInspector::default();
                let mut output = inspector
                    .push(Bytes::copy_from_slice(&input[..split]))
                    .to_vec();
                output.extend_from_slice(&inspector.push(Bytes::copy_from_slice(&input[split..])));
                output.extend_from_slice(&inspector.finish());
                assert_eq!(output, b": ping\n\n", "split={split}, input={input:?}");
            }
        }

        let search = b"event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"web_search_call\",\"id\":\"search-mixed\",\"status\":\"completed\"}}\n\r\n";
        let mut inspector = GrokResponsesSseInspector::default();
        assert_eq!(
            inspector.push(Bytes::copy_from_slice(search)),
            search.as_slice()
        );
        assert!(inspector.take_search_observation());
    }

    #[test]
    fn responses_sse_ping_filter_passthrough_is_bounded() {
        let payload = "x".repeat(GROK_SSE_INSPECTION_MAX_FRAME_BYTES + 32);
        let oversized = format!("event: ping\ndata: {payload}\n\n");
        let next = "event: ping\n\n";
        let mut inspector = GrokResponsesSseInspector::default();
        let first = inspector.push(Bytes::from(oversized.clone()));
        let second = inspector.push(Bytes::from_static(next.as_bytes()));
        assert_eq!(first, oversized.as_bytes());
        assert_eq!(second, ": ping\n\n");
    }

    #[test]
    fn responses_sse_oversized_frame_recovers_after_mixed_or_cr_boundary() {
        let payload = "x".repeat(GROK_SSE_INSPECTION_MAX_FRAME_BYTES + 32);
        for delimiter in ["\n\r\n", "\r\n\n", "\r\r"] {
            let oversized = format!("event: ping\ndata: {payload}{delimiter}");
            let mut inspector = GrokResponsesSseInspector::default();
            assert_eq!(
                inspector.push(Bytes::from(oversized.clone())),
                oversized.as_bytes()
            );
            assert_eq!(
                inspector.push(Bytes::from_static(b"event: ping\n\n")),
                ": ping\n\n"
            );
            assert!(inspector.finish().is_empty());
        }
    }

    #[test]
    fn responses_search_observation_deduplicates_done_and_completed_snapshots() {
        let item_done = "event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"web_search_call\",\"id\":\"search_1\",\"status\":\"completed\"}}\n\n";
        let completed = "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"web_search_call\",\"id\":\"search_1\",\"status\":\"completed\"}]}}\n\n";
        let mut inspector = GrokResponsesSseInspector::default();
        assert_eq!(
            inspector.push(Bytes::from_static(item_done.as_bytes())),
            item_done
        );
        assert!(inspector.take_search_observation());
        assert!(!inspector.take_search_observation());
        assert_eq!(
            inspector.push(Bytes::from_static(completed.as_bytes())),
            completed
        );
        assert!(!inspector.take_search_observation());
        assert_eq!(inspector.completed_search_count(), 1);
    }

    #[test]
    fn conflicting_sse_event_cannot_create_grok_search_or_quality_evidence() {
        let payload = r#"{"type":"response.completed","response":{"status":"completed","output":[{"type":"web_search_call","id":"search_1","status":"completed"}]}}"#;
        for frame in [
            format!("event: response.failed\ndata: {payload}\n\n"),
            format!("event: ping\ndata: {payload}\n\n"),
            format!("event: response.failed\nevent: response.completed\ndata: {payload}\n\n"),
            format!("unknown: ignored-by-old-observer\ndata: {payload}\n\n"),
        ] {
            let mut inspector = GrokResponsesSseInspector::default();
            assert_eq!(inspector.push(Bytes::from(frame.clone())), frame);
            assert!(!inspector.take_search_observation());
            assert!(inspector
                .quality_observer
                .take_completed_observation()
                .is_none());
            assert_eq!(inspector.completed_search_count(), 0);
        }
    }

    #[test]
    fn nonterminal_or_failed_grok_response_cannot_create_completed_evidence() {
        let output = r#"[{"type":"web_search_call","id":"search_1","status":"completed"}]"#;
        for payload in [
            format!(
                r#"{{"type":"response.done","response":{{"status":"completed","output":{output}}}}}"#
            ),
            format!(
                r#"{{"type":"response.completed","response":{{"status":"failed","output":{output}}}}}"#
            ),
        ] {
            assert!(!grok_response_has_completed_search(
                payload.as_bytes(),
                HostedSearchTools::default()
            ));
            assert!(grok_quality_observation(payload.as_bytes()).is_none());
            let mut inspector = GrokResponsesSseInspector::default();
            inspector.push(Bytes::from(format!("data: {payload}\n\n")));
            assert!(!inspector.take_search_observation());
            assert!(inspector
                .quality_observer
                .take_completed_observation()
                .is_none());
        }
    }

    #[test]
    fn grok_failed_terminal_cannot_be_replaced_by_later_completed_evidence() {
        let failed =
            "data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\"}}\n\n";
        let completed = "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[{\"type\":\"web_search_call\",\"id\":\"search_1\",\"status\":\"completed\"}]}}\n\n";
        let mut inspector = GrokResponsesSseInspector::default();
        inspector.push(Bytes::from_static(failed.as_bytes()));
        inspector.push(Bytes::from_static(completed.as_bytes()));
        assert!(!inspector.take_search_observation());
        assert!(inspector
            .quality_observer
            .take_completed_observation()
            .is_none());
        assert_eq!(inspector.completed_search_count(), 0);
    }

    #[test]
    fn responses_search_observation_uses_stable_synthetic_keys_without_ids() {
        let body = br#"{"type":"response.completed","response":{"output":[{"type":"custom_tool_call","name":"x_search","status":"completed","input":{"query":"rust"}}]}}"#;
        assert!(grok_response_has_completed_search(
            body,
            HostedSearchTools::default()
        ));

        let frame = format!("data: {}\n\n", String::from_utf8_lossy(body));
        let mut inspector = GrokResponsesSseInspector::default();
        inspector.push(Bytes::from(frame.clone()));
        assert!(inspector.take_search_observation());
        inspector.push(Bytes::from(frame));
        assert!(!inspector.take_search_observation());
        assert_eq!(inspector.completed_search_count(), 1);
    }

    #[test]
    fn responses_search_retained_state_is_capacity_bounded() {
        let mut inspector = GrokResponsesSseInspector::default();
        for index in 0..(GROK_SSE_MAX_COMPLETED_SEARCHES + 32) {
            let frame = format!(
                "data: {}\n\n",
                json!({
                    "type":"response.output_item.done",
                    "output_index":index,
                    "item":{
                        "type":"web_search_call",
                        "id":format!("search-{index}-{}", "x".repeat(GROK_SSE_MAX_SEARCH_KEY_BYTES)),
                        "status":"completed"
                    }
                })
            );
            assert_eq!(inspector.push(Bytes::from(frame.clone())), frame);
        }
        assert_eq!(
            inspector.completed_search_count(),
            GROK_SSE_MAX_COMPLETED_SEARCHES
        );
        assert!(
            inspector.retained_bytes()
                < GROK_SSE_MAX_COMPLETED_SEARCHES.saturating_mul(GROK_SSE_MAX_SEARCH_KEY_BYTES)
        );
    }

    #[test]
    fn quality_observer_classifies_completed_shapes_without_retaining_content() {
        let cases = [
            (
                json!({"status":"completed","output":[]}),
                "empty",
                false,
                false,
                "0",
            ),
            (
                json!({"status":"completed","output":[{"type":"function_call","name":"read","arguments":"{}"}]}),
                "tool_only",
                true,
                false,
                "0",
            ),
            (
                json!({"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"yes"}]}]}),
                "short_text",
                false,
                true,
                "1_7",
            ),
            (
                json!({"status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"a useful answer"}]}]}),
                "text",
                false,
                true,
                "8_31",
            ),
            (
                json!({"status":"completed","output":[
                    {"type":"message","content":[{"type":"output_text","text":"done"}]},
                    {"type":"custom_tool_call","name":"lookup","input":"{}"}
                ]}),
                "text_and_tool",
                true,
                true,
                "1_7",
            ),
            (
                json!({"status":"completed","output":[{"type":"reasoning","summary":[]}]}),
                "reasoning_only",
                false,
                false,
                "0",
            ),
        ];

        for (value, outcome, has_tool, has_visible_text, visible_length_bucket) in cases {
            let body = serde_json::to_vec(&value).unwrap();
            let observation = grok_quality_observation(&body).unwrap();
            assert_eq!(observation.outcome, outcome);
            assert!(observation.has_terminal);
            assert_eq!(observation.has_tool, has_tool);
            assert_eq!(observation.has_visible_text, has_visible_text);
            assert_eq!(observation.visible_length_bucket, visible_length_bucket);
        }

        assert!(grok_quality_observation(br#"{"status":"failed","output":[]}"#).is_none());
        assert!(grok_quality_observation(b"not-json").is_none());
        let secret = "quality-observer-must-not-retain-this-plaintext";
        let mut observer = GrokQualityObserver::new(true);
        observer.observe_value(&json!({
            "type":"response.output_text.delta",
            "delta":secret
        }));
        assert!(!format!("{observer:?}").contains(secret));
    }

    #[test]
    fn quality_observer_counts_refusal_as_visible_output() {
        let completed = json!({
            "status":"completed",
            "output":[{"type":"message","content":[{"type":"refusal","refusal":"I cannot help with that."}]}]
        });
        let observation =
            grok_quality_observation(&serde_json::to_vec(&completed).unwrap()).unwrap();
        assert_eq!(observation.outcome, "text");
        assert!(observation.has_visible_text);

        let mut streaming = GrokQualityObserver::new(true);
        streaming.observe_value(&json!({"type":"response.refusal.delta","delta":"I cannot"}));
        streaming.observe_value(&json!({"type":"response.refusal.done","refusal":"I cannot help"}));
        streaming.observe_value(&json!({"type":"response.completed","response":completed}));
        let observation = streaming.take_completed_observation().unwrap();
        assert_eq!(observation.outcome, "text");
        assert!(observation.has_visible_text);
        assert_eq!(observation.visible_length_bucket, "8_31");

        let mut delta_only = GrokQualityObserver::new(true);
        delta_only.observe_value(&json!({"type":"response.refusal.delta","delta":"Nope"}));
        delta_only.observe_value(
            &json!({"type":"response.refusal.done","refusal":"Nope, a longer refusal"}),
        );
        delta_only.observe_value(&json!({"type":"response.completed","response":completed}));
        let observation = delta_only.take_completed_observation().unwrap();
        assert_eq!(observation.outcome, "short_text");
        assert_eq!(observation.visible_length_bucket, "1_7");

        let mut done_only = GrokQualityObserver::new(true);
        done_only.observe_value(&json!({"type":"response.refusal.done","refusal":"No thanks"}));
        done_only.observe_value(
            &json!({"type":"response.completed","response":{"status":"completed","output":[]}}),
        );
        assert_eq!(
            done_only.take_completed_observation().unwrap().outcome,
            "text"
        );

        let mut empty_placeholders = GrokQualityObserver::new(true);
        empty_placeholders.observe_value(&json!({"type":"response.refusal.delta","delta":""}));
        empty_placeholders.observe_value(&json!({"type":"response.refusal.done","refusal":""}));
        empty_placeholders
            .observe_value(&json!({"type":"response.completed","response":completed}));
        assert_eq!(
            empty_placeholders
                .take_completed_observation()
                .unwrap()
                .outcome,
            "text"
        );
    }

    #[test]
    fn quality_observer_empty_text_placeholders_do_not_hide_completed_text() {
        let completed = json!({
            "type":"response.completed",
            "response":{
                "status":"completed",
                "output":[{"type":"message","content":[{"type":"output_text","text":"actual answer"}]}]
            }
        });
        let mut observer = GrokQualityObserver::new(true);
        observer.observe_value(&json!({"type":"response.output_text.delta","delta":""}));
        observer.observe_value(&json!({"type":"response.output_text.done","text":" "}));
        observer.observe_value(&completed);
        let observation = observer.take_completed_observation().unwrap();
        assert_eq!(observation.outcome, "text");
        assert_eq!(observation.visible_length_bucket, "8_31");

        let mut done_only = GrokQualityObserver::new(true);
        done_only.observe_value(&json!({"type":"response.output_text.delta","delta":" "}));
        done_only
            .observe_value(&json!({"type":"response.output_text.done","text":"actual answer"}));
        done_only.observe_value(&completed);
        let observation = done_only.take_completed_observation().unwrap();
        assert_eq!(observation.outcome, "text");
        assert_eq!(observation.visible_length_bucket, "8_31");
    }

    #[test]
    fn quality_sse_observation_is_passthrough_only_and_flags_single_bulk_dump() {
        let visible = "x".repeat(GROK_QUALITY_DUMP_MIN_VISIBLE_CHARS);
        let input = format!(
            "event: response.output_item.added\ndata: {}\n\nevent: response.output_text.delta\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
            json!({"type":"response.output_item.added","item":{"type":"reasoning","summary":[]}}),
            json!({"type":"response.output_text.delta","delta":visible}),
            json!({"type":"response.completed","response":{"status":"completed","output":[]}})
        );
        let mut inspector = GrokResponsesSseInspector::default();
        let split = input.len() / 3;
        let mut output = inspector
            .push(Bytes::copy_from_slice(&input.as_bytes()[..split]))
            .to_vec();
        output
            .extend_from_slice(&inspector.push(Bytes::copy_from_slice(&input.as_bytes()[split..])));
        output.extend_from_slice(&inspector.finish());
        assert_eq!(output, input.as_bytes());
        let observation = inspector.finish_quality_observation().unwrap();
        assert_eq!(observation.outcome, "anomalous_dump");
        assert!(observation.has_terminal);
        assert!(observation.has_visible_text);
        assert_eq!(observation.visible_length_bucket, "128_plus");
        assert!(inspector.finish_quality_observation().is_none());
    }

    #[test]
    fn quality_stream_observer_distinguishes_fragmented_text_and_missing_terminal() {
        let mut observer = GrokQualityObserver::new(true);
        for delta in ["hello", " world"] {
            observer.observe_value(&json!({
                "type":"response.output_text.delta",
                "delta":delta
            }));
        }
        observer.observe_value(&json!({
            "type":"response.completed",
            "response":{"status":"completed","output":[]}
        }));
        let observation = observer.take_completed_observation().unwrap();
        assert_eq!(observation.outcome, "text");
        assert_eq!(observation.visible_length_bucket, "8_31");

        let mut missing_terminal = GrokQualityObserver::new(true);
        missing_terminal.observe_value(&json!({
            "type":"response.output_item.done",
            "item":{"type":"custom_tool_call","name":"lookup","input":"{}"}
        }));
        let observation = missing_terminal.finish().unwrap();
        assert_eq!(observation.outcome, "tool_only");
        assert!(!observation.has_terminal);
    }

    #[test]
    fn grok_build_root_union_filters_only_explicit_non_object_branches() {
        let schema = json!({
            "title": "reference-22ac653a-72a3a347",
            "anyOf": [
                {"type":"null"},
                {"type":"string"},
                {"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}
            ]
        });
        let normalized = normalize_grok_build_parameters(&schema).unwrap();
        assert_eq!(normalized["type"], "object");
        assert_eq!(
            normalized["allOf"][0]["title"],
            "reference-22ac653a-72a3a347"
        );
        assert_eq!(normalized["allOf"][1]["required"], json!(["path"]));
    }

    #[test]
    fn grok_build_root_union_resolves_deep_local_refs_without_erasing_defs() {
        let schema = json!({
            "$defs": {
                "Create": {"oneOf": [
                    {"$ref":"#/$defs/File"},
                    {"type":"null"}
                ]},
                "File": {
                    "type":"object",
                    "properties": {
                        "kind":{"const":"file"},
                        "payload":{"$ref":"#/$defs/Payload"}
                    },
                    "required":["kind","payload"]
                },
                "Payload":{"type":"object","properties":{"text":{"type":"string"}}}
            },
            "$ref":"#/$defs/Create"
        });
        let normalized = normalize_grok_build_parameters(&schema).unwrap();
        assert_eq!(normalized["type"], "object");
        assert_eq!(normalized["properties"]["kind"]["const"], "file");
        assert_eq!(
            normalized["properties"]["payload"]["$ref"],
            "#/$defs/Payload"
        );
        assert!(
            normalized.get("$defs").is_some(),
            "reference-5d19ccff keeps deep defs"
        );
    }

    #[test]
    fn grok_build_root_union_rejects_ambiguous_cycles_and_non_object_roots() {
        for schema in [
            json!({"anyOf":[{"type":"string"},{"type":"null"}]}),
            json!({"$defs":{"Loop":{"$ref":"#/$defs/Loop"}},"$ref":"#/$defs/Loop"}),
            json!({"anyOf":[{"oneOf":[{"type":"object"}]}]}),
            json!({"anyOf":[{"description":"not provably an object"},{"type":"object"}]}),
        ] {
            assert!(normalize_grok_build_parameters(&schema).is_err());
        }
    }

    #[test]
    fn grok_build_tool_sanitizer_fails_closed_instead_of_emitting_empty_schema() {
        let mut body = json_body(json!({
            "model":"grok-4.6",
            "input":"ping",
            "tools":[{"type":"function","name":"bad","parameters":{"oneOf":[{"type":"integer"}]}}]
        }));
        let error = patch_grok_request_body(&mut body, ProxyRoute::CodexResponses).unwrap_err();
        assert!(error.is_protocol_incompatible());
        assert!(error
            .message
            .contains("contain no provable object root branch"));
    }
}

pub(super) fn retry_after_until_ms(headers: &HeaderMap, now_ms: i64) -> Option<i64> {
    let value = header_string(headers, "retry-after")?;
    if let Ok(seconds) = value.trim().parse::<i64>() {
        return Some(now_ms.saturating_add(seconds.max(0).saturating_mul(1000)));
    }
    chrono::DateTime::parse_from_rfc2822(value.trim())
        .ok()
        .map(|time| time.timestamp_millis())
        .filter(|until| *until > now_ms)
}

// Direct xAI 429s may supply dimensional reset hints as an alternative
// to Retry-After. An invalid delay must leave those hints eligible.
fn grok_retry_after_until_ms(headers: &HeaderMap, now_ms: i64) -> Option<i64> {
    let value = headers.get("retry-after")?.to_str().ok()?.trim();
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        return now_ms.checked_add(value.parse::<i64>().ok()?.checked_mul(1000)?);
    }
    let until = httpdate::parse_http_date(value)
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|time| i64::try_from(time.as_millis()).ok())
        .or_else(|| {
            chrono::DateTime::parse_from_rfc2822(value)
                .ok()
                .map(|time| time.timestamp_millis())
        })?;
    (until > now_ms).then_some(until)
}

// Observations are deliberately low-cardinality. Never retain the error text,
// model identifier, or an upstream-defined quota label.
pub(super) fn limit_evidence(body: &[u8], sent: Option<&str>) -> (&'static str, &'static str) {
    let Some(value) = (body.len() <= 64 * 1024)
        .then(|| serde_json::from_slice::<Value>(body).ok())
        .flatten()
    else {
        return ("unknown", "unknown");
    };
    let model_match = match (
        value
            .pointer("/error/model")
            .or_else(|| value.get("model"))
            .and_then(Value::as_str),
        sent.filter(|s| !s.is_empty()),
    ) {
        (Some(id), Some(sent)) if id == sent && value.get("model").is_none_or(|v| v == sent) => {
            "exact"
        }
        (Some(_), Some(_)) => "different",
        _ => "unknown",
    };
    let category = match value
        .pointer("/error/code")
        .or_else(|| value.get("code"))
        .and_then(Value::as_str)
    {
        Some("model_quota_exceeded" | "model_rate_limit_exceeded") => "model",
        Some("model_capacity" | "model_overloaded" | "capacity_exceeded") => "capacity",
        Some("insufficient_quota" | "quota_exceeded") => "quota",
        Some("rate_limit_exceeded") => "rate",
        _ => "unknown",
    };
    (model_match, category)
}

fn hint_bounds<T: Copy + Ord>(
    headers: &HeaderMap,
    names: [&str; 2],
    parse: impl Fn(&str) -> Option<T>,
) -> Option<(T, T)> {
    names
        .into_iter()
        .flat_map(|name| headers.get_all(name).iter())
        .filter_map(|value| parse(value.to_str().ok()?.trim()))
        .map(|x| (x, x))
        .reduce(|(min, max), (x, _)| (min.min(x), max.max(x)))
}

fn reset_bounds(headers: &HeaderMap, now_ms: i64, names: [&str; 2]) -> Option<(i64, i64)> {
    hint_bounds(headers, names, |s| grok_reset_deadline(s, now_ms))
}

fn remaining_bounds(headers: &HeaderMap, names: [&str; 2]) -> Option<(u64, u64)> {
    hint_bounds(headers, names, |s| s.parse::<u64>().ok())
}

const RESET: [&str; 2] = ["x-ratelimit-reset", "x-rate-limit-reset"];
const REMAINING_REQUESTS: [&str; 2] = [
    "x-ratelimit-remaining-requests",
    "x-rate-limit-remaining-requests",
];
const REMAINING_TOKENS: [&str; 2] = [
    "x-ratelimit-remaining-tokens",
    "x-rate-limit-remaining-tokens",
];
const RESET_REQUESTS: [&str; 2] = ["x-ratelimit-reset-requests", "x-rate-limit-reset-requests"];
const RESET_TOKENS: [&str; 2] = ["x-ratelimit-reset-tokens", "x-rate-limit-reset-tokens"];

// Report a single bounded observation per 429, independent of cooldown policy.
pub(super) fn zero_retry_reset_dimension(headers: &HeaderMap, now_ms: i64) -> Option<&'static str> {
    if grok_retry_after_until_ms(headers, now_ms) != Some(now_ms) {
        return None;
    }
    let present = |names| reset_bounds(headers, now_ms, names).is_some();
    match (present(RESET_REQUESTS), present(RESET_TOKENS)) {
        (true, true) => Some("both"),
        (true, _) => Some("requests"),
        (_, true) => Some("tokens"),
        _ if present(["x-ratelimit-reset-model", "x-rate-limit-reset-model"]) => Some("model"),
        _ if present(RESET) => Some("generic"),
        _ => None,
    }
}

pub(super) fn conflicting_limit_dimensions(
    headers: &HeaderMap,
    now_ms: i64,
) -> impl Iterator<Item = &'static str> {
    let conflict = |remaining, reset| {
        remaining_bounds(headers, remaining).is_some_and(|(lo, hi)| lo != hi)
            || reset_bounds(headers, now_ms, reset).is_some_and(|(lo, hi)| lo != hi)
    };
    [
        ("requests", conflict(REMAINING_REQUESTS, RESET_REQUESTS)),
        ("tokens", conflict(REMAINING_TOKENS, RESET_TOKENS)),
        (
            "generic",
            reset_bounds(headers, now_ms, RESET).is_some_and(|(lo, hi)| lo != hi),
        ),
    ]
    .into_iter()
    .filter_map(|(label, conflicting)| conflicting.then_some(label))
}

pub(super) fn grok_limit_deadline(headers: &HeaderMap, now_ms: i64) -> (i64, &'static str) {
    if let Some(until) = grok_retry_after_until_ms(headers, now_ms) {
        return (until, "retry_after");
    }

    let reset = |names| {
        reset_bounds(headers, now_ms, names).map(|(_, hi)| {
            hi.min(now_ms.saturating_add(super::MAX_UPSTREAM_RATE_LIMIT_COOLDOWN_MS))
        })
    };
    let generic = reset(RESET);
    let windows = [
        (REMAINING_REQUESTS, RESET_REQUESTS),
        (REMAINING_TOKENS, RESET_TOKENS),
    ]
    .map(|(remaining, deadline)| {
        (
            remaining_bounds(headers, remaining).map(|(lo, _)| lo),
            reset(deadline),
        )
    });
    let fallback = generic
        .map(|until| (until, "generic_reset"))
        .unwrap_or_else(|| (now_ms.saturating_add(60_000), "default"));
    windows
        .iter()
        .filter(|(remaining, _)| *remaining == Some(0))
        .map(|(_, until)| until.map(|v| (v, "window_reset")).unwrap_or(fallback))
        .max_by_key(|(v, _)| *v)
        .or_else(|| {
            windows
                .into_iter()
                .filter_map(|(_, v)| v.map(|n| (n, "window_reset")))
                .chain(generic.map(|n| (n, "generic_reset")))
                .min_by_key(|(n, _)| *n)
        })
        .unwrap_or(fallback)
}

fn grok_reset_deadline(value: &str, now_ms: i64) -> Option<i64> {
    let until = if let Ok(number) = value.parse::<i64>() {
        match number {
            1_000_000_000_000.. => {
                chrono::DateTime::from_timestamp_millis(number)?.timestamp_millis()
            }
            1_000_000_000.. => chrono::DateTime::from_timestamp(number, 0)?.timestamp_millis(),
            1.. => now_ms.checked_add(number.checked_mul(1000)?)?,
            _ => return None,
        }
    } else if let Ok(at) = chrono::DateTime::parse_from_rfc3339(value) {
        at.timestamp_millis()
    } else {
        now_ms.checked_add(grok_reset_duration_ms(value)?)?
    };
    (until > now_ms).then_some(until)
}

fn grok_reset_duration_ms(mut text: &str) -> Option<i64> {
    if text.len() > 64 {
        return None;
    }
    let mut duration = std::time::Duration::ZERO;
    while !text.is_empty() {
        let end = text.find(|c: char| !c.is_ascii_digit() && c != '.')?;
        let number = text[..end].parse::<f64>().ok()?;
        let suffix = &text[end..];
        let (unit, seconds) = [("ms", 0.001), ("s", 1.0), ("m", 60.0), ("h", 3600.0)]
            .into_iter()
            .find(|(unit, _)| suffix.starts_with(unit))?;
        duration =
            duration.checked_add(std::time::Duration::try_from_secs_f64(number * seconds).ok()?)?;
        text = &suffix[unit.len()..];
    }
    if duration.is_zero() {
        return None;
    }
    i64::try_from(duration.as_millis().max(1)).ok()
}

fn cooldown_message(status: StatusCode, headers: &HeaderMap, until: i64) -> String {
    let tier = header_string(headers, "xai-subscription-tier");
    let entitlement = header_string(headers, "xai-entitlement-status");
    format!(
        "grok upstream returned {}; cooling account until {until}{}{}",
        status.as_u16(),
        tier.map(|tier| format!("; tier={tier}"))
            .unwrap_or_default(),
        entitlement
            .map(|entitlement| format!("; entitlement={entitlement}"))
            .unwrap_or_default()
    )
}

fn header_string(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}
