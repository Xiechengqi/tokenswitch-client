//! Content counts for local statistics and ordinary Token limits. No payloads
//! are retained. The USD ledger has its own delivered-byte observation.
use super::adapters::UpstreamFormat;
use crate::domain::providers::model::ProviderType;
use crate::domain::usage::store::{RequestKind, TokenUsage, UsageLogContext, UsageRecordKind};
use serde_json::Value;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{LazyLock, Mutex};

// Hundredths of a token. Count UTF-8 lead bytes only. Spaces often share a
// token with the following word, punctuation and digits are denser in code.
const WEIGHTS: [u8; 256] = {
    let mut weights = [0; 256];
    let mut i = 0;
    while i < 256 {
        weights[i] = match i as u8 {
            b'a'..=b'z' | b'A'..=b'Z' => 24,
            b'0'..=b'9' => 34,
            b' ' | b'\t' => 10,
            0..=127 => 48,
            128..=191 => 0,
            192..=223 => 55,
            224..=239 => 87,
            _ => 200,
        };
        i += 1;
    }
    weights
};

fn weigh(bytes: &[u8]) -> u64 {
    let mut units = 0;
    for &b in bytes {
        units += WEIGHTS[b as usize] as u64;
    }
    units
}

fn text(s: &str) -> u64 {
    weigh(s.as_bytes())
}

const PLAIN_BLOCK: usize = 256;
// Work done between two yields of `input_tokens_yielding`.
const SCAN_STEP: usize = 64 * 1024;

#[derive(Default, PartialEq)]
enum ScanState {
    #[default]
    Outside,
    Text,
    Escape,
    Unicode(u8),
    // The next token decides whether the closed string was a key.
    Closed,
}

// The adapter already validated and serialized this JSON. Scan strings in
// place, skipping the payload of inline files even for escaped base64. Input
// may be split anywhere, so large bodies need not be scanned in one go.
#[derive(Default)]
struct InputScan {
    state: ScanState,
    units: u64,
    size: u64,
    len: usize,
    head: [u8; 9],
    quoted: bool,
    media: bool,
    binary_key: bool,
}

impl InputScan {
    fn push(&mut self, bytes: &[u8]) {
        let mut i = 0;
        let mut plain_from = 0;
        while let Some(&b) = bytes.get(i) {
            match self.state {
                ScanState::Outside => {
                    if b == b'"' {
                        self.state = ScanState::Text;
                        self.size = 0;
                        self.len = 0;
                        self.quoted = false;
                        self.media = false;
                    }
                }
                ScanState::Closed => {
                    if !b.is_ascii_whitespace() {
                        self.settle(b == b':');
                        continue;
                    }
                }
                ScanState::Text => {
                    // Long plain runs, notably inline files, go by the block.
                    if self.len >= 128 && i >= plain_from {
                        if let Some(block) = bytes.get(i..i + PLAIN_BLOCK) {
                            if !block.contains(&b'"') && !block.contains(&b'\\') {
                                if !self.is_binary() {
                                    self.size += weigh(block);
                                }
                                self.len += PLAIN_BLOCK;
                                i += PLAIN_BLOCK;
                                continue;
                            }
                        }
                        plain_from = i + PLAIN_BLOCK;
                    }
                    match b {
                        b'"' => self.state = ScanState::Closed,
                        b'\\' => self.state = ScanState::Escape,
                        _ => self.size += WEIGHTS[b as usize] as u64,
                    }
                    if b != b'"' {
                        self.note(b);
                    }
                }
                ScanState::Escape => {
                    self.note(b);
                    if b == b'u' {
                        self.size += 87;
                        self.state = ScanState::Unicode(4);
                    } else {
                        self.size += 42;
                        self.state = ScanState::Text;
                    }
                }
                ScanState::Unicode(left) => {
                    self.note(b);
                    self.state = if left > 1 {
                        ScanState::Unicode(left - 1)
                    } else {
                        ScanState::Text
                    };
                }
            }
            i += 1;
        }
    }

    // Only the start of a string tells keys and data URLs apart.
    fn note(&mut self, b: u8) {
        if let Some(slot) = self.head.get_mut(self.len) {
            *slot = b;
        }
        if self.len < 128 {
            self.quoted |= b == b'"';
            self.media |= b == b';' && !self.quoted;
        }
        self.len += 1;
    }

    fn is_binary(&self) -> bool {
        self.binary_key || self.media && self.head.starts_with(b"data:")
    }

    fn settle(&mut self, key: bool) {
        // Small framing allowance per field, including tool schemas.
        self.units += if key {
            150
        } else if self.is_binary() {
            25600
        } else {
            self.size
        };
        self.binary_key = key
            && self.head.get(..self.len).is_some_and(|name| {
                matches!(
                    name,
                    b"data" | b"file_data" | b"fileData" | b"base64" | b"b64_json" | b"bytes"
                )
            });
        self.state = ScanState::Outside;
    }

    fn finish(mut self) -> u64 {
        if self.state != ScanState::Outside {
            self.settle(false);
        }
        self.units.div_ceil(100)
    }
}

fn input_tokens(body: &[u8]) -> u64 {
    let mut scan = InputScan::default();
    scan.push(body);
    scan.finish()
}

/// Same count, without holding an async worker for a large body.
pub(super) async fn input_tokens_yielding(body: &[u8]) -> u64 {
    let mut scan = InputScan::default();
    for (index, step) in body.chunks(SCAN_STEP).enumerate() {
        if index > 0 {
            tokio::task::yield_now().await;
        }
        scan.push(step);
    }
    scan.finish()
}

/// Counts a WebSocket request while its writer sends it. Dropping this before
/// `finish` leaves the turn without an estimate.
pub(super) struct InputCounter {
    scan: InputScan,
    done: tokio::sync::oneshot::Sender<u64>,
}

impl InputCounter {
    pub(super) fn new() -> (Self, tokio::sync::oneshot::Receiver<u64>) {
        let (done, counted) = tokio::sync::oneshot::channel();
        let scan = InputScan::default();
        (Self { scan, done }, counted)
    }

    pub(super) fn push(&mut self, bytes: &[u8]) {
        self.scan.push(bytes);
    }

    pub(super) fn finish(self) {
        let _ = self.done.send(self.scan.finish());
    }
}

fn args(value: &Value) -> u64 {
    match value {
        Value::String(s) => text(s),
        Value::Array(a) => a.iter().map(args).sum::<u64>() + 100,
        Value::Object(o) => o.iter().map(|(k, v)| text(k) + args(v) + 300).sum::<u64>() + 100,
        Value::Null => 0,
        _ => 100,
    }
}
fn fields(v: &Value, keys: &[&str]) -> u64 {
    keys.iter()
        .filter_map(|k| v.get(*k)?.as_str())
        .map(text)
        .sum()
}
fn items(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn block(v: &Value) -> u64 {
    let mut units = fields(v, &["text", "thinking", "refusal", "arguments"]);
    if v["type"] == "tool_use" && v["input"].as_object().is_some_and(|o| !o.is_empty()) {
        units += args(&v["input"]);
    }
    if v["type"] == "custom_tool_call" {
        units += args(&v["input"]);
    }
    units + args(&v["functionCall"]["args"]) + args(&v["function_call"]["args"])
}
fn response_item(v: &Value) -> u64 {
    block(v)
        + items(&v["content"]).iter().map(block).sum::<u64>()
        + items(&v["summary"]).iter().map(block).sum::<u64>()
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Measurement {
    key: Option<u64>,
    input: u64,
    deltas: u64,
    done_items: u64,
    document: u64,
    event: bool,
    pub(super) missing_terminal: bool,
}

impl Measurement {
    /// Small bodies only; larger ones use `start` and a split scan.
    pub(super) fn new(
        context: &UsageLogContext,
        provider: ProviderType,
        id: &str,
        model: Option<&str>,
        body: &[u8],
    ) -> Self {
        Self::start(context, provider, id, model)
            .map(|measurement| measurement.with_input(input_tokens(body)))
            .unwrap_or_default()
    }

    /// `None` when this request is never estimated. Nothing is observed or
    /// estimated until the input count is set.
    pub(super) fn start(
        context: &UsageLogContext,
        provider: ProviderType,
        id: &str,
        model: Option<&str>,
    ) -> Option<Self> {
        if context.is_health_check
            || context.is_token_count
            || context.market_managed
            || context.request_kind != RequestKind::Text
            || context.record_kind != UsageRecordKind::UserInference
            || provider == ProviderType::OpenCodeZen
        {
            return None;
        }
        let key = model.filter(|s| !s.is_empty()).map(|m| {
            let mut h = DefaultHasher::new();
            (id, m).hash(&mut h);
            h.finish()
        });
        Some(Self {
            key,
            ..Self::default()
        })
    }

    pub(super) fn with_input(mut self, input: u64) -> Self {
        self.input = input;
        self
    }

    pub(super) fn observe(&mut self, v: &Value, declared: Option<&str>) {
        if self.input == 0 || UpstreamFormat::answer_format(v, declared).is_none() {
            return;
        }
        self.event = true;
        let kind = v["type"].as_str().or(declared).unwrap_or_default();
        let mut units = match kind {
            "content_block_start" => block(&v["content_block"]),
            "content_block_delta" => fields(&v["delta"], &["text", "thinking", "partial_json"]),
            "response.output_text.delta"
            | "response.refusal.delta"
            | "response.reasoning.delta"
            | "response.reasoning_text.delta"
            | "response.reasoning_summary_text.delta"
            | "response.function_call_arguments.delta"
            | "response.custom_tool_call_input.delta" => fields(v, &["delta"]),
            "response.output_item.done" => {
                self.done_items += response_item(&v["item"]);
                0
            }
            _ => 0,
        };
        for choice in items(&v["choices"]) {
            let msg = choice.get("delta").unwrap_or(&choice["message"]);
            units += fields(choice, &["text"])
                + fields(
                    msg,
                    &[
                        "content",
                        "reasoning_content",
                        "reasoning",
                        "thinking",
                        "refusal",
                    ],
                );
            units += items(&msg["content"]).iter().map(block).sum::<u64>();
            units += args(&msg["function_call"]["arguments"]);
            for call in items(&msg["tool_calls"]) {
                units += args(&call["function"]["arguments"]);
            }
        }
        let r = v.get("response").unwrap_or(v);
        for candidate in items(&r["candidates"]) {
            units += items(&candidate["content"]["parts"])
                .iter()
                .map(block)
                .sum::<u64>();
        }
        units += items(&v["content"]).iter().map(block).sum::<u64>();
        self.deltas += units;
        // Responses may repeat the same text as deltas, done items and a
        // complete output array. Use the fullest representation once.
        let output = items(&r["output"]).iter().map(response_item).sum::<u64>();
        self.document = self.document.max(output.max(fields(r, &["output_text"])));
    }

    pub(super) fn estimate(
        self,
        usage: TokenUsage,
        status: u16,
        terminal: &str,
    ) -> Option<TokenUsage> {
        let output = self
            .deltas
            .max(self.done_items)
            .max(self.document)
            .div_ceil(100);
        let complete =
            matches!(terminal, "completed" | "incomplete") && (200..300).contains(&status);
        let cancelled =
            terminal == "client_cancelled" || (terminal == "interrupted" && status == 499);
        let broken = self.missing_terminal
            || matches!(
                terminal,
                "upstream_error"
                    | "provider_failed"
                    | "interrupted"
                    | "transport_error"
                    | "timeout"
                    | "missing_terminal"
            );
        if self.input == 0 || !self.event || (!cancelled && (output == 0 || !(complete || broken)))
        {
            return None;
        }
        let observed = TokenUsage {
            credit_usage: None,
            ..usage
        }
        .has_observation();
        let mut ratios = Ratios::default();
        if let Some(key) = self.key {
            if let Ok(mut recent) = RECENT.lock() {
                if observed && complete {
                    recent.learn(key, self.input, output, usage);
                }
                if let Some(entry) = recent.entries.get(&key) {
                    ratios = *entry;
                }
            }
        }
        if observed {
            return None;
        }
        let input = ratios.input.scale(self.input);
        let output = ratios.output.scale(output);
        Some(TokenUsage {
            raw_input_tokens: Some(input),
            input_tokens: Some(input),
            output_tokens: Some(output),
            total_tokens: Some(input + output),
            credit_usage: usage.credit_usage,
            ..Default::default()
        })
    }
}

#[derive(Clone, Copy, Default)]
struct Ratio(f64);
impl Ratio {
    fn learn(&mut self, base: u64, real: Option<u64>) {
        if let Some(real) = real.filter(|n| *n > 0 && base > 0) {
            let ratio = (real as f64 / base as f64).clamp(0.5, 2.0);
            self.0 = if self.0 == 0.0 {
                ratio
            } else {
                self.0 * 0.75 + ratio * 0.25
            };
        }
    }
    fn scale(self, n: u64) -> u64 {
        if self.0 == 0.0 {
            n
        } else {
            (n as f64 * self.0).round() as u64
        }
    }
}
#[derive(Clone, Copy, Default)]
struct Ratios {
    input: Ratio,
    output: Ratio,
    last: u64,
}
#[derive(Default)]
struct Recent {
    entries: HashMap<u64, Ratios>,
    clock: u64,
}
static RECENT: LazyLock<Mutex<Recent>> = LazyLock::new(Default::default);
impl Recent {
    fn learn(&mut self, key: u64, input: u64, output: u64, usage: TokenUsage) {
        if self.entries.len() >= 512 && !self.entries.contains_key(&key) {
            if let Some((&oldest, _)) = self.entries.iter().min_by_key(|(_, r)| r.last) {
                self.entries.remove(&oldest);
            }
        }
        self.clock += 1;
        let entry = self.entries.entry(key).or_default();
        entry.last = self.clock;
        entry
            .input
            .learn(input, usage.raw_input_tokens.or(usage.input_tokens));
        entry.output.learn(output, usage.output_tokens);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::streaming::StreamUsageAccumulator;
    use serde_json::json;

    fn request(body: &[u8]) -> Measurement {
        Measurement::new(
            &Default::default(),
            ProviderType::Codex,
            "service",
            None,
            body,
        )
    }

    #[test]
    fn terminal_matrix_uses_only_valid_events_after_successful_headers() {
        let formats = [
            (
                "Chat",
                json!({"choices":[{"delta":{"role":"assistant"}}]}),
                json!({"choices":[{"delta":{"content":"hello"}}]}),
            ),
            (
                "Responses",
                json!({"type":"response.created","response":{"id":"resp_1"}}),
                json!({"type":"response.output_text.delta","delta":"hello"}),
            ),
            (
                "Anthropic",
                json!({"type":"message_start","message":{}}),
                json!({"type":"content_block_delta","delta":{"text":"hello"}}),
            ),
            (
                "Gemini",
                json!({"candidates":[{"content":{"parts":[]}}]}),
                json!({"candidates":[{"content":{"parts":[{"text":"hello"}]}}]}),
            ),
        ];
        for (format, prelude, delta) in formats {
            for (headers, terminal, event, expected) in [
                (200, "client_cancelled", Some(&prelude), true),
                (200, "client_cancelled", Some(&delta), true),
                (200, "upstream_error", Some(&prelude), false),
                (200, "timeout", Some(&prelude), false),
                (200, "upstream_error", Some(&delta), true),
                (200, "provider_failed", Some(&delta), true),
                (200, "provider_failed", Some(&prelude), false),
                (200, "timeout", Some(&delta), true),
                (200, "completed", Some(&delta), true),
                (200, "completed", Some(&prelude), false),
                (403, "completed", Some(&delta), false),
                (500, "completed", Some(&delta), false),
                (200, "client_cancelled", None, false),
                (200, "protocol_error", Some(&delta), false),
            ] {
                let mut stream = StreamUsageAccumulator::default();
                if (200..300).contains(&headers) {
                    stream.measurement = request(br#"{"input":"Hello"}"#);
                }
                stream.push(b": ping\n\n");
                if let Some(event) = event {
                    stream.push(format!("data: {event}\n\n").as_bytes());
                }
                let result = stream.finish_with_status();
                let estimate = result.measurement.estimate(result.usage, headers, terminal);
                assert_eq!(
                    estimate.is_some(),
                    expected,
                    "{format} {headers} {terminal} {event:?}"
                );
                if let Some(u) = estimate {
                    assert_eq!(u.output_tokens.unwrap() > 0, event == Some(&delta));
                    assert_eq!(
                        u.total_tokens,
                        Some(u.input_tokens.unwrap() + u.output_tokens.unwrap())
                    );
                }
            }
        }
    }

    #[test]
    fn documents_and_deltas_count_thinking_and_arguments_without_snapshot_duplicates() {
        let mut m = request(br#"{"input":"Hello"}"#);
        for event in [
            json!({"type":"response.reasoning_summary_text.delta","delta":"思考"}),
            json!({"type":"response.function_call_arguments.delta","delta":"1234"}),
            json!({"type":"response.output_text.delta","delta":"hello"}),
            json!({"type":"response.completed","response":{"output":[{"content":[{"text":"hello"}]},{"summary":[{"text":"思考"}]},{"arguments":"1234"}]}}),
        ] {
            m.observe(&event, None);
        }
        let expected = text("思考1234hello").div_ceil(100);
        assert_eq!(
            m.estimate(Default::default(), 200, "completed")
                .unwrap()
                .output_tokens,
            Some(expected)
        );
        for doc in [
            json!({"choices":[{"message":{"reasoning_content":"思考","content":"hello","tool_calls":[{"function":{"arguments":"1234"}}]}}]}),
            json!({"type":"message","content":[{"type":"thinking","thinking":"思考"},{"type":"text","text":"hello"},{"type":"tool_use","input":{"x":1}}]}),
            json!({"candidates":[{"content":{"parts":[{"functionCall":{"args":{"foo":"bar"}}}]}}]}),
            json!({"output":[{"type":"message","content":[{"type":"output_text","text":"hello"}]}]}),
        ] {
            let mut m = request(br#"{"input":"Hello"}"#);
            m.observe(&doc, None);
            assert!(
                m.estimate(Default::default(), 200, "completed")
                    .unwrap()
                    .output_tokens
                    .unwrap()
                    > 0
            );
        }
    }

    #[test]
    fn explicit_zero_or_partial_usage_never_gets_filled() {
        let mut m = request(br#"{"input":"Hi"}"#);
        m.observe(&json!({"choices":[{"delta":{"content":"hello"}}]}), None);
        for u in [
            TokenUsage {
                input_tokens: Some(0),
                ..Default::default()
            },
            TokenUsage {
                output_tokens: Some(3),
                ..Default::default()
            },
            TokenUsage {
                cache_read_tokens: Some(1),
                ..Default::default()
            },
            TokenUsage {
                total_tokens: Some(0),
                ..Default::default()
            },
        ] {
            assert!(m.estimate(u, 200, "client_cancelled").is_none());
        }
        for invalid in [
            json!("<html>not a response</html>"),
            json!({"content":[{"text":"not a protocol document"}]}),
            json!({"error":{"message":"invalid"},"choices":[{"message":{"content":"error"}}]}),
        ] {
            let mut m = request(br#"{"input":"Hi"}"#);
            m.observe(&invalid, None);
            assert!(m
                .estimate(Default::default(), 200, "client_cancelled")
                .is_none());
        }
        for context in [
            UsageLogContext {
                is_health_check: true,
                ..Default::default()
            },
            UsageLogContext {
                market_managed: true,
                ..Default::default()
            },
            UsageLogContext {
                is_token_count: true,
                ..Default::default()
            },
            UsageLogContext {
                request_kind: RequestKind::Image,
                ..Default::default()
            },
            UsageLogContext {
                request_kind: RequestKind::Video,
                ..Default::default()
            },
        ] {
            assert_eq!(
                Measurement::new(
                    &context,
                    ProviderType::Codex,
                    "s",
                    None,
                    br#"{"input":"Hi"}"#
                )
                .input,
                0
            );
        }
    }

    #[tokio::test]
    async fn split_scans_count_the_same_as_one_scan() {
        let long = "plain words, 中文 and digits 0123456789 ".repeat(40);
        let body = json!({
            "model": "m",
            "input": [
                {"text": format!("{long}\"quoted\" \\ tail\n{long}\u{1}")},
                {"data": "QUJD".repeat(200)},
                {"url": format!("data:image/png;base64,{}", "A".repeat(700))},
                {"url": "data:\";not media"},
                {"data": {"nested": "text"}, "n": 12},
            ],
        });
        let body = serde_json::to_string_pretty(&body).unwrap().into_bytes();
        // Per byte: no block shortcut is possible.
        let mut single = InputScan::default();
        body.chunks(1).for_each(|b| single.push(b));
        let expected = single.finish();
        assert!(expected > 512);
        assert_eq!(input_tokens(&body), expected);
        for at in 0..=body.len() {
            let mut scan = InputScan::default();
            scan.push(&body[..at]);
            scan.push(&body[at..]);
            assert_eq!(scan.finish(), expected, "split at {at}");
        }
        let large = format!("[{}]", vec![String::from_utf8(body).unwrap(); 60].join(","));
        assert!(large.len() > 2 * SCAN_STEP);
        assert_eq!(
            input_tokens_yielding(large.as_bytes()).await,
            input_tokens(large.as_bytes())
        );
        assert_eq!(input_tokens(br#"{"a" : "bcd", "e":"\u00e9\n"}"#), 6);
    }

    #[test]
    fn files_have_fixed_cost_and_calibration_is_bounded_and_separate() {
        for field in [
            "\"data\":\"",
            "\"file_data\":\"",
            "\"url\":\"data:image/png;base64,",
        ] {
            let count = |len| input_tokens(format!("{{{field}{}\"}}", "A".repeat(len)).as_bytes());
            assert_eq!(count(64), count(1_000_000));
            assert!(count(64) < 300);
        }
        let new = |id, model| {
            let mut m = Measurement::new(
                &Default::default(),
                ProviderType::Codex,
                id,
                Some(model),
                br#"{"input":"Hello"}"#,
            );
            m.input = 100;
            m.deltas = 10000;
            m.event = true;
            m
        };
        let a = new("training", "a");
        let real = TokenUsage {
            raw_input_tokens: Some(120),
            input_tokens: Some(20),
            output_tokens: Some(85),
            ..Default::default()
        };
        assert!(a.estimate(real, 200, "completed").is_none());
        let calibrated = a
            .estimate(Default::default(), 200, "client_cancelled")
            .unwrap();
        assert_eq!(
            (calibrated.input_tokens, calibrated.output_tokens),
            (Some(120), Some(85))
        );
        for other in [new("training", "b"), new("another", "a")] {
            assert_eq!(
                other
                    .estimate(Default::default(), 200, "completed")
                    .unwrap()
                    .total_tokens,
                Some(200)
            );
        }
        let mut cache = Recent::default();
        for i in 0..600 {
            cache.learn(i, 1, 10000, real);
        }
        assert_eq!(cache.entries.len(), 512);
        assert_eq!(cache.entries[&599].input.scale(100), 200);
        assert_eq!(cache.entries[&599].output.scale(100), 50);
    }
}
