use serde_json::Value;

#[derive(Debug, Clone, Default)]
pub(super) struct StopReason {
    reason: Option<&'static str>,
    sequence: Option<String>,
    details: Option<Value>,
}

impl StopReason {
    pub(super) fn observe(&mut self, payload: &Value) {
        if self.is_refusal() {
            return;
        }
        let payload = payload
            .get("metadataEvent")
            .or_else(|| payload.get("messageMetadataEvent"))
            .unwrap_or(payload);
        let reason = payload.get("stopReason").and_then(Value::as_str);
        self.reason = match reason.map(str::to_ascii_uppercase).as_deref() {
            Some("CONTENT_FILTERED" | "REFUSAL") => Some("refusal"),
            Some("MAX_TOKENS") => Some("max_tokens"),
            Some("MODEL_CONTEXT_WINDOW_EXCEEDED") => Some("model_context_window_exceeded"),
            Some("STOP_SEQUENCE") => Some("stop_sequence"),
            Some(_) => return,
            _ => self.reason,
        };
        if self.is_refusal() {
            let refusal = payload.pointer("/stopDetails/refusal");
            let mut details = serde_json::Map::new();
            for (key, limit) in [("category", 128), ("explanation", 4096)] {
                if let Some(text) = refusal
                    .and_then(|r| r.get(key))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let end = text.floor_char_boundary(limit.min(text.len()));
                    let value = if key == "category" {
                        text[..end].to_ascii_lowercase()
                    } else {
                        text[..end].to_owned()
                    };
                    details.insert(key.into(), Value::String(value));
                }
            }
            if !details.is_empty() {
                details.insert("type".into(), Value::String("refusal".into()));
                self.details = Some(Value::Object(details));
            }
        }
        if self.reason == Some("stop_sequence") {
            if let Some(matched) = payload
                .get("stopSequence")
                .and_then(Value::as_str)
                .filter(|sequence| !sequence.is_empty())
            {
                self.sequence = Some(matched.to_owned());
            }
        } else {
            self.sequence = None;
        }
    }

    pub(super) fn is_refusal(&self) -> bool {
        self.reason == Some("refusal")
    }

    pub(super) fn finish(&self, has_tools: bool) -> &'static str {
        self.reason
            .unwrap_or(if has_tools { "tool_use" } else { "end_turn" })
    }

    pub(super) fn sequence(&self) -> Option<&str> {
        (self.reason == Some("stop_sequence"))
            .then_some(self.sequence.as_deref())
            .flatten()
    }

    pub(super) fn write_details(&self, target: &mut Value) {
        if let Some(details) = &self.details {
            target["stop_details"] = details.clone();
        }
    }

    pub(super) fn retained_bytes(&self) -> usize {
        self.sequence.as_ref().map_or(0, String::capacity)
            + self.details.as_ref().map_or(0, super::retained_json_bytes)
    }
}

/// Keep a possible tag suffix across AWS events. Event boundaries can occur
/// inside either tag, independently of HTTP chunk and UTF-8 boundaries.
#[derive(Debug, Default)]
pub(super) struct ThinkingParser {
    pending: String,
    inside: bool,
    quote: Option<char>,
    escaped: bool,
    ticks: usize,
    previous_word: bool,
}

impl ThinkingParser {
    pub(super) fn push(&mut self, text: &str, finish: bool) -> Vec<(bool, String)> {
        self.pending.push_str(text);
        let mut output = Vec::new();
        let mut start = 0;
        let mut cursor = 0;
        while cursor < self.pending.len() {
            let rest = &self.pending[cursor..];
            let ch = rest.chars().next().expect("character boundary");
            if self.escaped {
                self.escaped = false;
            } else if ch == '\u{60}' && self.quote.is_none() {
                let run = rest.bytes().take_while(|b| *b == 96).count();
                if !finish && run == rest.len() && run < 3 {
                    break;
                }
                if self.ticks == 0 {
                    self.ticks = run.min(3);
                } else if run >= self.ticks {
                    self.ticks = 0;
                }
                cursor += run;
                self.previous_word = false;
                continue;
            } else if self.ticks == 0 {
                if ch == '\\' {
                    self.escaped = true;
                } else if let Some(quote) = self.quote {
                    if ch == quote || ch == '\n' {
                        self.quote = None;
                    }
                } else if ch == '"' || (ch == '\'' && !self.previous_word) {
                    self.quote = Some(ch);
                } else if ch == '<' {
                    let tag = if self.inside {
                        "</thinking>"
                    } else {
                        "<thinking>"
                    };
                    if rest.starts_with(tag) {
                        if cursor > start {
                            output.push((self.inside, self.pending[start..cursor].to_string()));
                        }
                        self.inside = !self.inside;
                        cursor += tag.len();
                        start = cursor;
                        self.previous_word = false;
                        continue;
                    }
                    if !finish && tag.starts_with(rest) {
                        break;
                    }
                }
            }
            cursor += ch.len_utf8();
            self.previous_word = ch.is_alphanumeric();
        }
        if cursor > start {
            output.push((self.inside, self.pending[start..cursor].to_string()));
        }
        self.pending.drain(..cursor);
        output
    }

    pub(super) fn retained_bytes(&self) -> usize {
        self.pending.capacity()
    }
}
