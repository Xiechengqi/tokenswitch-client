//! Negotiate what a generic HTTP upstream accepts: optional fields on Chat
//! requests, and image input on Chat, Messages and Responses requests.
use super::{
    adapters, image_input, Bytes, ProviderExecution, ProxyError, ProxyRoute, StatusCode, Value,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Field {
    StreamOptions,
    IncludeUsage,
    ReasoningEffort,
    CacheControl,
    Image,
}
pub(super) type Fields = BTreeSet<Field>;
type Key = [u8; 32];
#[derive(Clone, Copy)]
pub(super) struct Scope {
    key: Key,
    chat_fields: bool,
}
const TTL: Duration = Duration::from_secs(30 * 60);
const MAX_ENTRIES: usize = 512;
static REJECTED: Mutex<BTreeMap<(Key, Field), Instant>> = Mutex::new(BTreeMap::new());

pub(super) fn scope(
    execution: &ProviderExecution,
    route: ProxyRoute,
    model: Option<&str>,
) -> Option<Scope> {
    let chat = execution.driver_is("http.openai_chat");
    if !(chat
        || execution.driver_is("http.anthropic_messages")
        || execution.driver_is("http.openai_responses"))
        || !adapters::generic_chat_provider(&execution.stored)
    {
        return None;
    }
    // The runtime fingerprint includes the provider key, driver and endpoint.
    // Bound the stored key even for client-supplied model names.
    let mut digest = Sha256::new();
    digest.update(execution.plan.runtime_fingerprint.as_bytes());
    digest.update(model.unwrap_or_default().as_bytes());
    Some(Scope {
        key: digest.finalize().into(),
        chat_fields: chat
            && matches!(
                route,
                ProxyRoute::ClaudeMessages
                    | ProxyRoute::CodexResponses
                    | ProxyRoute::CodexChatCompletions
                    | ProxyRoute::Gemini
            ),
    })
}

pub(super) fn cached(scope: Scope) -> Fields {
    let Ok(entries) = REJECTED.lock() else {
        return Fields::new();
    };
    entries
        .range((scope.key, Field::StreamOptions)..=(scope.key, Field::Image))
        .filter_map(|((_, field), at)| (at.elapsed() < TTL).then_some(*field))
        .collect()
}

pub(super) fn remember(scope: Scope, fields: &Fields) {
    let Ok(mut entries) = REJECTED.lock() else {
        return;
    };
    let now = Instant::now();
    entries.retain(|_, at| now.duration_since(*at) < TTL);
    for field in fields {
        entries.insert((scope.key, *field), now);
    }
    while entries.len() > MAX_ENTRIES {
        if let Some(key) = entries
            .iter()
            .min_by_key(|(_, at)| **at)
            .map(|(key, _)| *key)
        {
            entries.remove(&key);
        }
    }
}

fn named_fields(error: &Value, fields: &mut Fields) {
    match error {
        Value::String(message) => {
            for word in message.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                match word.to_ascii_lowercase().as_str() {
                    "stream_options" => fields.insert(Field::StreamOptions),
                    "include_usage" => fields.insert(Field::IncludeUsage),
                    "reasoning_effort" => fields.insert(Field::ReasoningEffort),
                    "cache_control" => fields.insert(Field::CacheControl),
                    _ => continue,
                };
            }
        }
        Value::Array(items) => {
            for item in items {
                named_fields(item, fields);
            }
        }
        Value::Object(map) => {
            for key in [
                "error", "message", "param", "detail", "msg", "loc", "field", "errors",
            ] {
                if let Some(value) = map.get(key) {
                    named_fields(value, fields);
                }
            }
        }
        _ => {}
    }
}

/// The upstream's error, when it reports neither output nor usage.
fn plain_error(error: &[u8]) -> Option<Value> {
    let error = error.trim_ascii();
    match serde_json::from_slice::<Value>(error) {
        Ok(value)
            if value.is_string()
                || crate::domain::usage::value_pricing::empty_http_error(400, error) =>
        {
            Some(value)
        }
        Ok(_) => None,
        Err(_) => std::str::from_utf8(error)
            .ok()
            .filter(|text| !text.contains(['{', '}', '\n', '\r']))
            .map(|text| Value::String(text.to_owned())),
    }
}

/// What this upstream just refused and the request actually carried.
pub(super) fn refused(scope: Scope, status: StatusCode, error: &[u8], wire: &Bytes) -> Fields {
    if image_rejected(status, error)
        && image_input::may_contain(wire)
        && serde_json::from_slice(wire).is_ok_and(|mut body| image_input::replace(&mut body))
    {
        return Fields::from([Field::Image]);
    }
    if scope.chat_fields
        && matches!(
            status,
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
        )
    {
        return rejected(error, wire);
    }
    Fields::new()
}

pub(super) fn image_rejected(status: StatusCode, error: &[u8]) -> bool {
    plain_error(error).is_some_and(|error| text_only(status, &error))
}

fn text_only(status: StatusCode, error: &Value) -> bool {
    match error {
        Value::String(message) => image_input::text_only(status, message),
        Value::Array(items) => items.iter().any(|item| text_only(status, item)),
        // OpenRouter keeps the upstream body in `error.metadata.raw`.
        Value::Object(map) => [
            "error", "message", "detail", "msg", "errors", "metadata", "raw",
        ]
        .iter()
        .filter_map(|key| map.get(*key))
        .any(|value| text_only(status, value)),
        _ => false,
    }
}

pub(super) fn rejected(error: &[u8], wire: &[u8]) -> Fields {
    let mut fields = Fields::new();
    if let Some(error) = plain_error(error) {
        named_fields(&error, &mut fields);
    }
    if fields.is_empty() {
        return fields;
    }
    // A path like stream_options.include_usage identifies the child only.
    if fields.contains(&Field::IncludeUsage) {
        fields.remove(&Field::StreamOptions);
    }
    let Ok(mut body) = serde_json::from_slice::<Value>(wire) else {
        return Fields::new();
    };
    fields.retain(|field| remove_field(&mut body, *field));
    fields
}

fn remove_cache(value: &mut Value) -> bool {
    value
        .as_object_mut()
        .and_then(|map| map.remove("cache_control"))
        .is_some()
}

fn remove_field(body: &mut Value, field: Field) -> bool {
    let Some(map) = body.as_object_mut() else {
        return false;
    };
    match field {
        Field::StreamOptions => map.remove("stream_options").is_some(),
        Field::IncludeUsage => {
            let Some(options) = map.get_mut("stream_options").and_then(Value::as_object_mut) else {
                return false;
            };
            let removed = options.remove("include_usage").is_some();
            if options.is_empty() {
                map.remove("stream_options");
            }
            removed
        }
        Field::ReasoningEffort => map.remove("reasoning_effort").is_some(),
        Field::CacheControl => {
            // Only protocol-owned positions. Never walk function arguments or schemas.
            let mut removed = remove_cache(body);
            for tool in body
                .get_mut("tools")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                removed |= remove_cache(tool);
                if let Some(function) = tool.get_mut("function") {
                    removed |= remove_cache(function);
                }
            }
            for message in body
                .get_mut("messages")
                .and_then(Value::as_array_mut)
                .into_iter()
                .flatten()
            {
                removed |= remove_cache(message);
                for part in message
                    .get_mut("content")
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    removed |= remove_cache(part);
                }
            }
            removed
        }
        Field::Image => image_input::replace(body),
    }
}

pub(super) fn omit(wire: &mut Bytes, mut fields: Fields) -> Result<(), ProxyError> {
    if fields.contains(&Field::Image) && !image_input::may_contain(wire) {
        fields.remove(&Field::Image);
    }
    if fields.is_empty() {
        return Ok(());
    }
    let mut body: Value = serde_json::from_slice(wire)?;
    let mut changed = false;
    for field in fields {
        changed |= remove_field(&mut body, field);
    }
    if changed {
        *wire = Bytes::from(serde_json::to_vec(&body)?);
    }
    Ok(())
}
