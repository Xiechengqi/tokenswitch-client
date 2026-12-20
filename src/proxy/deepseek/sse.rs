use serde_json::Value;

pub(crate) const MAX_STREAM_BYTES: usize = 64 * 1024 * 1024;
const MAX_SSE_LINE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutputLane {
    Thinking,
    Content,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DeepSeekDelta {
    Ready { response_message_id: Option<i64> },
    Thinking(String),
    Content(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DeepSeekStreamError {
    CredentialInvalid,
    UserMuted {
        mute_until: Option<i64>,
        message: String,
    },
    RateLimited(String),
    ToastError {
        finish_reason: String,
        message: String,
    },
    Protocol(String),
}

impl std::fmt::Display for DeepSeekStreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CredentialInvalid => {
                write!(f, "DeepSeek completion rejected the Web credential (40003)")
            }
            Self::UserMuted {
                mute_until: Some(until),
                message,
            } => write!(f, "DeepSeek account is muted until {until}: {message}"),
            Self::UserMuted {
                mute_until: None,
                message,
            } => write!(f, "DeepSeek account is muted: {message}"),
            Self::RateLimited(message) => write!(f, "DeepSeek upstream rate limited: {message}"),
            Self::ToastError {
                finish_reason,
                message,
            } => write!(
                f,
                "DeepSeek upstream toast error ({finish_reason}): {message}"
            ),
            Self::Protocol(message) => f.write_str(message),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct SearchResult {
    cite_index: Option<u64>,
    title: String,
    url: String,
}

#[derive(Debug)]
pub(crate) struct DeepSeekSseDecoder {
    current_event: Option<String>,
    current_lane: Option<OutputLane>,
    pub(crate) content_started: bool,
    pub(crate) finished_marker: bool,
    pub(crate) done_marker: bool,
    pub(crate) response_message_id: Option<i64>,
    search_results: Vec<SearchResult>,
}

impl DeepSeekSseDecoder {
    pub(crate) fn new(thinking_expected: bool) -> Self {
        Self {
            current_event: None,
            current_lane: thinking_expected.then_some(OutputLane::Thinking),
            content_started: false,
            finished_marker: false,
            done_marker: false,
            response_message_id: None,
            search_results: Vec::new(),
        }
    }

    pub(crate) fn consume_line(
        &mut self,
        line: &str,
    ) -> Result<Vec<DeepSeekDelta>, DeepSeekStreamError> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            self.current_event = None;
            return Ok(Vec::new());
        }
        if let Some(event) = trimmed.strip_prefix("event:") {
            let event = event.trim();
            self.current_event = (!event.is_empty()).then(|| event.to_ascii_lowercase());
            return Ok(Vec::new());
        }
        if trimmed.starts_with('{') {
            // DeepSeek can return HTTP 200 with a plain JSON envelope on account mute.
            if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
                if let Some(error) = detect_json_mute_or_error(&value) {
                    return Err(error);
                }
            }
            return Ok(Vec::new());
        }
        let Some(data) = line.trim_start().strip_prefix("data:") else {
            return Ok(Vec::new());
        };
        let event_name = self.current_event.take();
        let data = data.trim();
        if data.is_empty() {
            return Ok(Vec::new());
        }
        if self.done_marker {
            return Err(DeepSeekStreamError::Protocol(
                "DeepSeek stream contains data after [DONE]".to_string(),
            ));
        }
        if data == "[DONE]" {
            self.done_marker = true;
            return Ok(Vec::new());
        }
        let value: Value = serde_json::from_str(data).map_err(|error| {
            DeepSeekStreamError::Protocol(format!("DeepSeek SSE data is not valid JSON: {error}"))
        })?;

        if let Some(error) = detect_json_mute_or_error(&value) {
            return Err(error);
        }

        if let Some(event) = event_name.as_deref() {
            match event {
                "ready" => {
                    let msg_id = value
                        .get("response_message_id")
                        .and_then(Value::as_i64)
                        .or_else(|| {
                            value
                                .pointer("/v/response/message_id")
                                .and_then(Value::as_i64)
                        });
                    if msg_id.is_some() {
                        self.response_message_id = msg_id;
                    }
                    return Ok(vec![DeepSeekDelta::Ready {
                        response_message_id: msg_id,
                    }]);
                }
                "toast" => {
                    if value
                        .get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| kind.eq_ignore_ascii_case("error"))
                    {
                        let message = value
                            .get("content")
                            .or_else(|| value.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or("upstream error")
                            .to_string();
                        let finish_reason = value
                            .get("finish_reason")
                            .and_then(Value::as_str)
                            .unwrap_or("toast_error")
                            .to_string();
                        return Err(DeepSeekStreamError::ToastError {
                            finish_reason,
                            message,
                        });
                    }
                    return Ok(Vec::new());
                }
                "hint" => {
                    let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
                    let finish_reason = value
                        .get("finish_reason")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if finish_reason.eq_ignore_ascii_case("rate_limit_reached") {
                        let message = value
                            .get("content")
                            .or_else(|| value.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or("rate_limit_reached")
                            .to_string();
                        return Err(DeepSeekStreamError::RateLimited(message));
                    }
                    if kind.eq_ignore_ascii_case("error") {
                        let message = value
                            .get("content")
                            .or_else(|| value.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or("hint error")
                            .to_string();
                        return Err(DeepSeekStreamError::ToastError {
                            finish_reason: if finish_reason.is_empty() {
                                "hint_error".to_string()
                            } else {
                                finish_reason.to_string()
                            },
                            message,
                        });
                    }
                    return Ok(Vec::new());
                }
                "finish" | "close" | "title" | "update_session" => {
                    return Ok(Vec::new());
                }
                _ => {}
            }
        }

        let path = value.get("p").and_then(Value::as_str).unwrap_or("").trim();
        let operation = value.get("o").and_then(Value::as_str).unwrap_or("");
        let payload = value.get("v").unwrap_or(&Value::Null);

        if path == "response/status"
            && payload
                .as_str()
                .is_some_and(|status| status.eq_ignore_ascii_case("FINISHED"))
        {
            if self.finished_marker {
                return Err(DeepSeekStreamError::Protocol(
                    "DeepSeek stream contains a duplicate FINISHED marker".to_string(),
                ));
            }
            self.finished_marker = true;
            return Ok(Vec::new());
        }
        if self.finished_marker
            && !matches!(path, "response/search_results" | "response/search_status")
        {
            return Err(DeepSeekStreamError::Protocol(format!(
                "DeepSeek stream contains business data after FINISHED: {path:?}"
            )));
        }
        if path == "response/search_status" || should_ignore_path(path) {
            return Ok(Vec::new());
        }
        if path == "response/search_results" {
            self.apply_search_results(payload, operation);
            return Ok(Vec::new());
        }

        let mut deltas = Vec::new();
        if path == "response/fragments" {
            for fragment in values(payload) {
                self.push_fragment(fragment, &mut deltas)?;
            }
            return Ok(deltas);
        }
        if path == "response/fragments/-1/content" {
            if let Some(text) = string_payload(payload) {
                let lane = self.current_lane.unwrap_or(OutputLane::Content);
                self.push_text(lane, text, &mut deltas)?;
            }
            return Ok(deltas);
        }
        if path == "response/content" || path.ends_with("/content") {
            if let Some(text) = string_payload(payload) {
                let lane = if path.starts_with("response/fragments/") {
                    self.current_lane.unwrap_or(OutputLane::Content)
                } else {
                    OutputLane::Content
                };
                self.push_text(lane, text, &mut deltas)?;
            }
            return Ok(deltas);
        }
        if path.contains("thinking") || path.contains("reasoning") {
            if let Some(text) = string_payload(payload) {
                self.push_text(OutputLane::Thinking, text, &mut deltas)?;
            }
            return Ok(deltas);
        }
        if path == "response" {
            self.consume_response_value(payload, &mut deltas)?;
            return Ok(deltas);
        }
        if path.is_empty() {
            if let Some(response) = payload.get("response") {
                if let Some(msg_id) = response.get("message_id").and_then(Value::as_i64) {
                    if self.response_message_id.is_none() {
                        self.response_message_id = Some(msg_id);
                        deltas.push(DeepSeekDelta::Ready {
                            response_message_id: Some(msg_id),
                        });
                    }
                }
                self.consume_response_value(payload, &mut deltas)?;
                return Ok(deltas);
            }
            if let Some(text) = payload.as_str() {
                if operation.is_empty() || operation.eq_ignore_ascii_case("APPEND") {
                    let lane = self.current_lane.unwrap_or(OutputLane::Content);
                    self.push_text(lane, text.to_string(), &mut deltas)?;
                    return Ok(deltas);
                }
            }
            if let Some(text) = value
                .pointer("/choices/0/delta/content")
                .or_else(|| value.pointer("/choices/0/message/content"))
                .and_then(Value::as_str)
            {
                self.push_text(OutputLane::Content, text.to_string(), &mut deltas)?;
                return Ok(deltas);
            }
        }
        Ok(deltas)
    }

    fn consume_response_value(
        &mut self,
        payload: &Value,
        deltas: &mut Vec<DeepSeekDelta>,
    ) -> Result<(), DeepSeekStreamError> {
        if let Some(response) = payload.get("response") {
            if let Some(msg_id) = response.get("message_id").and_then(Value::as_i64) {
                if self.response_message_id.is_none() {
                    self.response_message_id = Some(msg_id);
                }
            }
            if response.get("thinking_enabled").and_then(Value::as_bool) == Some(true) {
                self.current_lane = Some(OutputLane::Thinking);
            } else if response.get("thinking_enabled").and_then(Value::as_bool) == Some(false) {
                self.current_lane = Some(OutputLane::Content);
            }
            if let Some(fragments) = response.get("fragments") {
                for fragment in values(fragments) {
                    self.push_fragment(fragment, deltas)?;
                }
            }
            return Ok(());
        }
        for entry in values(payload) {
            if entry.get("p").and_then(Value::as_str) == Some("response") {
                if entry
                    .pointer("/v/thinking_enabled")
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    self.current_lane = Some(OutputLane::Thinking);
                }
                if let Some(fragments) = entry.pointer("/v/fragments") {
                    for fragment in values(fragments) {
                        self.push_fragment(fragment, deltas)?;
                    }
                }
            } else if let Some(fragments) = entry.get("v").and_then(Value::as_array) {
                for fragment in fragments {
                    self.push_fragment(fragment, deltas)?;
                }
            }
        }
        Ok(())
    }

    fn push_fragment(
        &mut self,
        fragment: &Value,
        deltas: &mut Vec<DeepSeekDelta>,
    ) -> Result<(), DeepSeekStreamError> {
        let Some(object) = fragment.as_object() else {
            return Err(DeepSeekStreamError::Protocol(
                "DeepSeek response fragment must be an object".to_string(),
            ));
        };
        let kind = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_uppercase();
        let lane = match kind.as_str() {
            "THINK" | "THINKING" | "REASONING" => OutputLane::Thinking,
            "ANSWER" | "RESPONSE" | "CONTENT" => OutputLane::Content,
            "" => self.current_lane.unwrap_or(OutputLane::Content),
            _ => return Ok(()),
        };
        self.current_lane = Some(lane);
        if let Some(text) = object.get("content").and_then(Value::as_str) {
            self.push_text(lane, text.to_string(), deltas)?;
        }
        Ok(())
    }

    fn push_text(
        &mut self,
        lane: OutputLane,
        text: String,
        deltas: &mut Vec<DeepSeekDelta>,
    ) -> Result<(), DeepSeekStreamError> {
        if text.is_empty() || text.eq_ignore_ascii_case("FINISHED") {
            return Ok(());
        }
        if lane == OutputLane::Thinking && self.content_started {
            return Err(DeepSeekStreamError::Protocol(
                "DeepSeek stream returned thinking after answer content".to_string(),
            ));
        }
        self.current_lane = Some(lane);
        self.content_started |= lane == OutputLane::Content;
        deltas.push(match lane {
            OutputLane::Thinking => DeepSeekDelta::Thinking(text),
            OutputLane::Content => DeepSeekDelta::Content(text),
        });
        Ok(())
    }

    fn apply_search_results(&mut self, payload: &Value, operation: &str) {
        let Some(entries) = payload.as_array() else {
            return;
        };
        if operation.eq_ignore_ascii_case("BATCH") {
            for entry in entries {
                let path = entry.get("p").and_then(Value::as_str).unwrap_or("");
                let Some((index, field)) = path.split_once('/') else {
                    continue;
                };
                let Ok(index) = index.parse::<usize>() else {
                    continue;
                };
                let Some(result) = self.search_results.get_mut(index) else {
                    continue;
                };
                if field == "cite_index" {
                    result.cite_index = entry.get("v").and_then(Value::as_u64);
                }
            }
            return;
        }
        self.search_results = entries
            .iter()
            .filter_map(|entry| {
                let object = entry.as_object()?;
                Some(SearchResult {
                    cite_index: object
                        .get("cite_index")
                        .or_else(|| object.get("citeIndex"))
                        .and_then(Value::as_u64),
                    title: bounded_string(object.get("title"), 1_024),
                    url: bounded_https_url(object.get("url")),
                })
            })
            .take(128)
            .collect();
    }

    pub(crate) fn finish(self) -> Result<String, DeepSeekStreamError> {
        if !self.finished_marker && !self.done_marker {
            return Err(DeepSeekStreamError::Protocol(
                "DeepSeek stream ended without FINISHED or [DONE]".to_string(),
            ));
        }
        let mut results = self
            .search_results
            .into_iter()
            .filter(|result| result.cite_index.is_some() && !result.url.is_empty())
            .collect::<Vec<_>>();
        results.sort_by_key(|result| result.cite_index);
        results.dedup_by_key(|result| result.cite_index);
        Ok(results
            .into_iter()
            .map(|result| {
                let index = result.cite_index.unwrap_or_default();
                let title = if result.title.is_empty() {
                    result.url.clone()
                } else {
                    result.title
                };
                format!("[{index}]: [{title}]({})", result.url)
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

fn detect_json_mute_or_error(value: &Value) -> Option<DeepSeekStreamError> {
    let biz_code = value.pointer("/data/biz_code").and_then(Value::as_i64);
    let biz_msg = value
        .pointer("/data/biz_msg")
        .or_else(|| value.get("msg"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if value["code"].as_i64() == Some(40003) || biz_code == Some(40003) {
        return Some(DeepSeekStreamError::CredentialInvalid);
    }
    if biz_code == Some(5) || biz_msg.to_ascii_lowercase().contains("mute") {
        let mute_until = value
            .pointer("/data/biz_data/mute_until")
            .or_else(|| value.pointer("/data/mute_until"))
            .and_then(Value::as_i64);
        return Some(DeepSeekStreamError::UserMuted {
            mute_until,
            message: if biz_msg.is_empty() {
                "user is muted".to_string()
            } else {
                biz_msg.to_string()
            },
        });
    }
    None
}

#[derive(Debug, Default)]
pub(crate) struct StrictLineBuffer {
    pending: Vec<u8>,
}

impl StrictLineBuffer {
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Result<Vec<String>, String> {
        if self.pending.len().saturating_add(bytes.len()) > MAX_SSE_LINE_BYTES {
            return Err("DeepSeek SSE line exceeds 2 MiB".to_string());
        }
        self.pending.extend_from_slice(bytes);
        let mut lines = Vec::new();
        while let Some(index) = self.pending.iter().position(|byte| *byte == b'\n') {
            let mut line = self.pending.drain(..=index).collect::<Vec<_>>();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8(line)
                .map_err(|_| "DeepSeek SSE contains invalid UTF-8".to_string())?;
            lines.push(line);
        }
        Ok(lines)
    }

    pub(crate) fn finish(self) -> Result<Option<String>, String> {
        if self.pending.is_empty() {
            return Ok(None);
        }
        let line = String::from_utf8(self.pending)
            .map_err(|_| "DeepSeek SSE tail contains invalid UTF-8".to_string())?;
        Ok((!line.trim().is_empty()).then_some(line))
    }
}

fn values(value: &Value) -> Vec<&Value> {
    match value {
        Value::Array(values) => values.iter().collect(),
        Value::Object(_) => vec![value],
        _ => Vec::new(),
    }
}

fn string_payload(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Object(object) => object
            .get("content")
            .or_else(|| object.get("text"))
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    }
}

fn should_ignore_path(path: &str) -> bool {
    path.contains("quasi_status")
        || path.contains("elapsed_secs")
        || path.contains("pending_fragment")
        || path.contains("conversation_mode")
        || (path.starts_with("response/fragments/") && path.ends_with("/status"))
}

fn bounded_string(value: Option<&Value>, max_chars: usize) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or("")
        .chars()
        .take(max_chars)
        .collect()
}

fn bounded_https_url(value: Option<&Value>) -> String {
    let Some(value) = value.and_then(Value::as_str).map(str::trim) else {
        return String::new();
    };
    if value.len() > 8 * 1024 {
        return String::new();
    }
    url::Url::parse(value)
        .ok()
        .filter(|url| url.scheme() == "https" && url.host_str().is_some())
        .map(|url| url.to_string())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoder_handles_ready_plain_v_tokens_and_fragments_minus_one_lane_routing() {
        let mut decoder = DeepSeekSseDecoder::new(true);
        let ready = decoder.consume_line("event: ready").unwrap();
        assert!(ready.is_empty());
        let ready_data = decoder
            .consume_line(r#"data: {"response_message_id": 42}"#)
            .unwrap();
        assert_eq!(
            ready_data,
            vec![DeepSeekDelta::Ready {
                response_message_id: Some(42)
            }]
        );
        assert_eq!(decoder.response_message_id, Some(42));

        // THINK fragment switch with initial content seed
        let think_seed = decoder
            .consume_line(
                r#"data: {"p":"response/fragments","o":"APPEND","v":[{"type":"THINK","content":"step1"}]}"#,
            )
            .unwrap();
        assert_eq!(think_seed, vec![DeepSeekDelta::Thinking("step1".into())]);

        // fragments/-1/content while in THINK lane must stay in Thinking!
        let think_append = decoder
            .consume_line(
                r#"data: {"p":"response/fragments/-1/content","o":"APPEND","v":" step2"}"#,
            )
            .unwrap();
        assert_eq!(think_append, vec![DeepSeekDelta::Thinking(" step2".into())]);

        // Plain {"v": "..."} token frame while in THINK lane stays in Thinking!
        let think_plain = decoder.consume_line(r#"data: {"v":" step3"}"#).unwrap();
        assert_eq!(think_plain, vec![DeepSeekDelta::Thinking(" step3".into())]);

        // RESPONSE fragment switch with seed
        let resp_seed = decoder
            .consume_line(
                r#"data: {"p":"response/fragments","o":"APPEND","v":[{"type":"RESPONSE","content":"Hi"}]}"#,
            )
            .unwrap();
        assert_eq!(resp_seed, vec![DeepSeekDelta::Content("Hi".into())]);

        // Plain {"v": "..."} token frame while in RESPONSE lane goes to Content!
        let resp_plain = decoder.consume_line(r#"data: {"v":"!"}"#).unwrap();
        assert_eq!(resp_plain, vec![DeepSeekDelta::Content("!".into())]);

        decoder
            .consume_line(r#"data: {"p":"response/status","v":"FINISHED"}"#)
            .unwrap();
        assert!(decoder.finish().is_ok());
    }

    #[test]
    fn deepseek_detects_credential_rejection_in_json_and_sse() {
        for line in [
            r#"{"code":40003}"#,
            r#"data: {"code":0,"data":{"biz_code":40003}}"#,
        ] {
            assert!(matches!(
                DeepSeekSseDecoder::new(false).consume_line(line),
                Err(DeepSeekStreamError::CredentialInvalid)
            ));
        }
    }

    #[test]
    fn decoder_detects_200_json_mute_hint_rate_limit_and_toast_error() {
        let mut decoder = DeepSeekSseDecoder::new(false);
        let mute_err = decoder
            .consume_line(r#"{"code":0,"data":{"biz_code":5,"biz_msg":"user is muted","biz_data":{"mute_until":1900000000}}}"#)
            .unwrap_err();
        assert_eq!(
            mute_err,
            DeepSeekStreamError::UserMuted {
                mute_until: Some(1_900_000_000),
                message: "user is muted".to_string()
            }
        );

        let mut decoder = DeepSeekSseDecoder::new(false);
        decoder.consume_line("event: hint").unwrap();
        let rate_err = decoder
            .consume_line(
                r#"data: {"type":"error","finish_reason":"rate_limit_reached","content":"slow down"}"#,
            )
            .unwrap_err();
        assert_eq!(
            rate_err,
            DeepSeekStreamError::RateLimited("slow down".to_string())
        );

        let mut decoder = DeepSeekSseDecoder::new(false);
        decoder.consume_line("event: toast").unwrap();
        let toast_err = decoder
            .consume_line(r#"data: {"type":"error","content":"content filter"}"#)
            .unwrap_err();
        assert_eq!(
            toast_err,
            DeepSeekStreamError::ToastError {
                finish_reason: "toast_error".to_string(),
                message: "content filter".to_string()
            }
        );
    }
}
