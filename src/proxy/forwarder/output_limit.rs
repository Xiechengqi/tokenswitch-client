//! Lower or rename the output parameter once an upstream says what it accepts.
//! Every number comes from the upstream's own error, never from a model name.
//! Sources: docs/provider/protocol-evidence.md, 2027-01-02 output limit.
use super::{
    chat_http::{Field, Fields},
    context_length::MIN_ROOM,
    Bytes, StatusCode, Value,
};
use regex::{Captures, Regex};
use serde_json::json;
use std::sync::LazyLock;

const MAX_TOKENS: &str = "max_tokens";
const MAX_COMPLETION_TOKENS: &str = "max_completion_tokens";
const MAX_OUTPUT_TOKENS: &str = "max_output_tokens";

const MIN_LIMIT: u64 = 256;
/// The smallest `budget_tokens` the Messages API accepts.
const MIN_THINKING: u64 = 1024;

const NUMBER: &str = "([0-9]{1,3}(?:,[0-9]{3})+|[0-9]+)";

fn pattern(text: &str) -> Regex {
    let text = text
        .replace(
            "<P>",
            "(?:max_tokens|max_completion_tokens|max_output_tokens)",
        )
        .replace("<N>", NUMBER);
    Regex::new(&text).unwrap()
}

/// One capture per wording: OpenAI, DeepSeek and Bailian, Volcano, Anthropic.
static LIMIT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"\b<P> is too large\b.{0,80}?\bsupports at most <N> (?:completion|output) tokens\b",
        r"|\brange of <P> (?:is|should be) \[ ?[0-9]+, ?<N> ?\]",
        r"|\bparameter <P> specified in the request is not valid: integer above maximum value, expected a value <= <N>\b",
        r"|\b<P>: [0-9,]+ > <N>, which is the maximum\b",
    ))
});
static RENAME: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"\bmax_tokens is not supported\b.{0,80}?\buse max_completion_tokens instead\b")
});
static WINDOW: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\bmaximum context length is <N> tokens\b"));
/// OpenAI lists the tools apart from the messages.
static PROMPT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(concat!(
        r"\b<N>(?: tokens)? in the (?:messages|input|functions)\b",
        r"|\byour request has <N> input tokens\b",
    ))
});
static COMPLETION: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"\b<N>(?: tokens)? (?:in|for) the completion\b|\b<P> is too large: <N>\b")
});

/// The number in whichever wording matched.
fn number(captures: Captures) -> Option<u64> {
    let text = captures.iter().skip(1).flatten().next()?.as_str();
    text.replace(',', "").parse().ok()
}

fn capture(pattern: &Regex, text: &str) -> Option<u64> {
    pattern.captures(text).and_then(number)
}

/// A refusal because prompt and answer together exceed the context window. The
/// room changes with the conversation, so remember how it was measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Window {
    pub(super) size: u64,
    /// Prompt tokens the upstream counted in a request of `bytes`.
    pub(super) prompt: u64,
    pub(super) bytes: u64,
}

impl Window {
    /// Output that fits beside a prompt of this many bytes. Keep a quarter of
    /// the room, because the prompt is an estimate. `None` leaves it to the
    /// upstream.
    pub(super) fn limit_at(self, bytes: u64) -> Option<u64> {
        let prompt =
            (u128::from(self.prompt) * u128::from(bytes)).checked_div(u128::from(self.bytes))?;
        let room = self.size.saturating_sub(u64::try_from(prompt).ok()?);
        (room >= MIN_ROOM).then_some(room / 4 * 3)
    }

    /// The same for the refused request, from the upstream's own count.
    pub(super) fn limit(self) -> Option<u64> {
        self.limit_at(self.bytes)
    }
}

/// What the error states. Anything vague stays unclaimed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Claims {
    pub(super) limit: Option<u64>,
    pub(super) rename: bool,
    /// Window size and prompt tokens.
    pub(super) window: Option<(u64, u64)>,
}

pub(super) fn claims(status: StatusCode, error: &Value) -> Claims {
    let mut claims = Claims::default();
    if matches!(status.as_u16(), 400 | 422) {
        claims.collect(error);
    }
    claims
}

impl Claims {
    fn collect(&mut self, error: &Value) {
        match error {
            Value::String(message) => self.read(message),
            Value::Array(items) => items.iter().for_each(|item| self.collect(item)),
            Value::Object(map) => {
                for key in [
                    "error", "message", "detail", "msg", "errors", "metadata", "raw",
                ] {
                    if let Some(value) = map.get(key) {
                        self.collect(value);
                    }
                }
            }
            _ => {}
        }
    }

    fn read(&mut self, message: &str) {
        // A relay may quote the upstream's JSON. Read only its error fields too.
        if let Some((before, quoted)) = message.find('{').map(|at| message.split_at(at)) {
            let mut documents = serde_json::Deserializer::from_str(quoted).into_iter::<Value>();
            if let Some(Ok(document)) = documents.next() {
                self.read_text(before);
                self.collect(&document);
                return;
            }
        }
        self.read_text(message);
    }

    fn read_text(&mut self, message: &str) {
        let text = message
            .to_ascii_lowercase()
            .replace("\\u003e", ">")
            .replace(['\\', '\'', '"', '`'], "");
        if [
            "can only afford",
            "more credits",
            "fewer max_tokens",
            "insufficient balance",
            "quota",
            "rate limit",
            "per minute",
        ]
        .iter()
        .any(|other| text.contains(other))
        {
            return;
        }
        self.rename |= RENAME.is_match(&text);
        let limit = capture(&LIMIT, &text).filter(|limit| *limit >= MIN_LIMIT);
        self.limit = self.limit.into_iter().chain(limit).min();
        self.window = self.window.or_else(|| shared_window(&text));
    }
}

/// The prompt fits, and only prompt and answer together exceed the window.
fn shared_window(text: &str) -> Option<(u64, u64)> {
    let size = capture(&WINDOW, text)?;
    capture(&COMPLETION, text)?;
    capture(&PROMPT, text)?;
    let prompt = PROMPT
        .captures_iter(text)
        .filter_map(number)
        .fold(0, u64::saturating_add);
    (size.saturating_sub(prompt) >= MIN_ROOM).then_some((size, prompt))
}

/// Changes the upstream asked for and the request does not have yet.
pub(super) fn rejected(status: StatusCode, error: &Value, wire: &Bytes, chat: bool) -> Fields {
    let mut fields = Fields::new();
    let claims = claims(status, error);
    let rename = claims.rename && chat;
    if !rename && claims.limit.is_none() && claims.window.is_none() {
        return fields;
    }
    let Ok(mut body) = serde_json::from_slice::<Value>(wire) else {
        return fields;
    };
    if rename && rename_max_tokens(&mut body) {
        fields.insert(Field::MaxTokensName);
    }
    if let Some(limit) = claims.limit.filter(|limit| lower(&mut body, *limit)) {
        fields.insert(Field::OutputLimit(limit));
    }
    let window = claims.window.map(|(size, prompt)| Window {
        size,
        prompt,
        bytes: wire.len() as u64,
    });
    if let Some(window) =
        window.filter(|window| window.limit().is_some_and(|limit| lower(&mut body, limit)))
    {
        fields.insert(Field::Window(window));
    }
    fields
}

pub(super) fn rename_max_tokens(body: &mut Value) -> bool {
    let Some(map) = body.as_object_mut() else {
        return false;
    };
    let Some(value) = map.shift_remove(MAX_TOKENS) else {
        return false;
    };
    map.entry(MAX_COMPLETION_TOKENS).or_insert(value);
    true
}

/// Lower the fields the request carries. A missing field stays missing.
pub(super) fn lower(body: &mut Value, limit: u64) -> bool {
    let mut lowered = false;
    for name in [MAX_TOKENS, MAX_COMPLETION_TOKENS, MAX_OUTPUT_TOKENS] {
        if let Some(value) = body
            .get_mut(name)
            .filter(|value| value.as_u64().is_some_and(|sent| sent > limit))
        {
            *value = json!(limit);
            lowered = true;
        }
    }
    if lowered {
        fit_thinking(body, limit);
    }
    lowered
}

/// Messages requires `budget_tokens` below `max_tokens`. Leave half to answer.
fn fit_thinking(body: &mut Value, limit: u64) {
    let Some(thinking) = body
        .get_mut("thinking")
        .filter(|thinking| thinking["type"] == "enabled")
    else {
        return;
    };
    let Some(budget) = thinking["budget_tokens"].as_u64() else {
        return;
    };
    if limit <= MIN_THINKING {
        *thinking = json!({"type":"disabled"});
    } else {
        thinking["budget_tokens"] = json!(budget.min((limit / 2).max(MIN_THINKING)));
    }
}
