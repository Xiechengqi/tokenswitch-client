//! Negotiate optional fields only on generic HTTP Chat requests.
use super::{adapters, Bytes, ProviderExecution, ProxyError, ProxyRoute, Value};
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
}
pub(super) type Fields = BTreeSet<Field>;
type Scope = [u8; 32];
const TTL: Duration = Duration::from_secs(30 * 60);
const MAX_ENTRIES: usize = 512;
static REJECTED: Mutex<BTreeMap<(Scope, Field), Instant>> = Mutex::new(BTreeMap::new());

pub(super) fn scope(
    execution: &ProviderExecution,
    route: ProxyRoute,
    model: Option<&str>,
) -> Option<Scope> {
    if !execution.driver_is("http.openai_chat")
        || !adapters::generic_chat_provider(&execution.stored)
        || !matches!(
            route,
            ProxyRoute::ClaudeMessages
                | ProxyRoute::CodexResponses
                | ProxyRoute::CodexChatCompletions
                | ProxyRoute::Gemini
        )
    {
        return None;
    }
    // The runtime fingerprint includes the provider key, driver and endpoint.
    // Bound the stored key even for client-supplied model names.
    let mut digest = Sha256::new();
    digest.update(execution.plan.runtime_fingerprint.as_bytes());
    digest.update(model.unwrap_or_default().as_bytes());
    Some(digest.finalize().into())
}

pub(super) fn cached(scope: Scope) -> Fields {
    let Ok(entries) = REJECTED.lock() else {
        return Fields::new();
    };
    entries
        .range((scope, Field::StreamOptions)..=(scope, Field::CacheControl))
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
        entries.insert((scope, *field), now);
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

pub(super) fn rejected(error: &[u8], wire: &[u8]) -> Fields {
    let error = error.trim_ascii();
    let mut fields = Fields::new();
    match serde_json::from_slice::<Value>(error) {
        Ok(value)
            if value.is_string()
                || crate::domain::usage::value_pricing::empty_http_error(400, error) =>
        {
            named_fields(&value, &mut fields)
        }
        Err(_) => {
            if let Ok(text) = std::str::from_utf8(error) {
                if !text.contains(['{', '}', '\n', '\r']) {
                    named_fields(&Value::String(text.to_owned()), &mut fields);
                }
            }
        }
        _ => {}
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
    }
}

pub(super) fn omit(wire: &mut Bytes, fields: &Fields) -> Result<(), ProxyError> {
    if fields.is_empty() {
        return Ok(());
    }
    let mut body: Value = serde_json::from_slice(wire)?;
    let mut changed = false;
    for field in fields {
        changed |= remove_field(&mut body, *field);
    }
    if changed {
        *wire = Bytes::from(serde_json::to_vec(&body)?);
    }
    Ok(())
}
