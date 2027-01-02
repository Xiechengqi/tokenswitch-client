//! Negotiate what a generic HTTP upstream accepts: optional fields on Chat
//! requests, image or file input and the output limit on Chat, Messages and
//! Responses requests, and newer Claude Code input on Messages requests.
use super::{
    adapters, file_input, image_input, message_input, output_limit, AppKind, Bytes,
    ProviderExecution, ProxyError, ProxyRoute, StatusCode, Value,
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
    File,
    ToolReference,
    SystemMessage,
    MaxTokensName,
    OutputLimit(u64),
    Window(output_limit::Window),
}
pub(super) type Fields = BTreeSet<Field>;
type Key = [u8; 32];
#[derive(Clone, Copy)]
pub(super) struct Scope {
    pub(super) key: Key,
    pub(super) chat_fields: bool,
    pub(super) images: bool,
    pub(super) files: bool,
    pub(super) kimi_file_errors: bool,
    pub(super) messages: bool,
    pub(super) output_limit: bool,
}

pub(super) struct Refusal {
    pub fields: Fields,
    pub deferred_file: bool,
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
    let messages = execution.driver_is("http.anthropic_messages");
    let generic_driver = chat || messages || execution.driver_is("http.openai_responses");
    let generic = generic_driver && adapters::generic_chat_provider(&execution.stored);
    let kimi = execution.driver_is("oauth.kimi_code");
    if !generic && !kimi {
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
            && generic
            && matches!(
                route,
                ProxyRoute::ClaudeMessages
                    | ProxyRoute::CodexResponses
                    | ProxyRoute::CodexChatCompletions
                    | ProxyRoute::Gemini
            ),
        images: generic,
        files: true,
        kimi_file_errors: kimi,
        // Kimi takes Messages from Claude clients and Chat from the others.
        messages: messages || (kimi && execution.plan.provider_key.app == AppKind::Claude),
        output_limit: generic
            && matches!(
                route,
                ProxyRoute::ClaudeMessages
                    | ProxyRoute::CodexResponses
                    | ProxyRoute::CodexChatCompletions
            ),
    })
}

pub(super) fn cached(scope: Scope) -> Fields {
    let Ok(entries) = REJECTED.lock() else {
        return Fields::new();
    };
    entries
        .range((scope.key, Field::StreamOptions)..)
        .take_while(|((key, _), _)| *key == scope.key)
        .filter_map(|((_, field), at)| (at.elapsed() < TTL).then_some(*field))
        .collect()
}

/// What the next send of a request avoids. The upstream's count for this very
/// request beats an estimate from an earlier one.
pub(super) fn known(scope: Scope, rejected: &Fields) -> Fields {
    let mut fields = cached(scope);
    for field in rejected {
        if let Field::Window(window) = field {
            fields.retain(|field| !matches!(field, Field::Window(_)));
            fields.extend(window.limit().map(Field::OutputLimit));
        } else {
            fields.insert(*field);
        }
    }
    fields
}

pub(super) fn remember(scope: Scope, fields: &Fields) {
    let Ok(mut entries) = REJECTED.lock() else {
        return;
    };
    let now = Instant::now();
    entries.retain(|_, at| now.duration_since(*at) < TTL);
    for field in fields {
        if matches!(field, Field::Window(_)) {
            entries.retain(|(key, old), _| *key != scope.key || !matches!(old, Field::Window(_)));
        }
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

fn image_rank(kind: Option<image_input::Rejection>) -> u8 {
    match kind {
        Some(image_input::Rejection::TextOnly) => 2,
        Some(image_input::Rejection::ImageOnly) => 1,
        None => 0,
    }
}

fn file_rank(kind: file_input::Rejection) -> u8 {
    match kind {
        file_input::Rejection::TextOnly => 3,
        file_input::Rejection::File => 2,
        file_input::Rejection::Ambiguous => 1,
        file_input::Rejection::None => 0,
    }
}

fn image_rejection(status: StatusCode, error: &Value) -> Option<image_input::Rejection> {
    match error {
        Value::String(message) => image_input::rejection(status, message),
        Value::Array(items) => items
            .iter()
            .map(|item| image_rejection(status, item))
            .max_by_key(|kind| image_rank(*kind))
            .flatten(),
        Value::Object(map) => [
            "error", "message", "detail", "msg", "errors", "metadata", "raw",
        ]
        .iter()
        .filter_map(|key| map.get(*key))
        .map(|value| image_rejection(status, value))
        .max_by_key(|kind| image_rank(*kind))
        .flatten(),
        _ => None,
    }
}

fn file_rejection(status: StatusCode, error: &Value) -> file_input::Rejection {
    match error {
        Value::String(message) => file_input::rejection(status, message),
        Value::Array(items) => items
            .iter()
            .map(|item| file_rejection(status, item))
            .max_by_key(|kind| file_rank(*kind))
            .unwrap_or(file_input::Rejection::None),
        Value::Object(map) => [
            "error", "message", "detail", "msg", "errors", "metadata", "raw",
        ]
        .iter()
        .filter_map(|key| map.get(*key))
        .map(|value| file_rejection(status, value))
        .max_by_key(|kind| file_rank(*kind))
        .unwrap_or(file_input::Rejection::None),
        _ => file_input::Rejection::None,
    }
}

/// What this upstream just refused and the request actually carried.
pub(super) fn refused(scope: Scope, status: StatusCode, error: &[u8], wire: &Bytes) -> Refusal {
    let mut fields = Fields::new();
    let mut deferred_file = false;
    if let Some(error_value) = plain_error(error) {
        let image_kind = scope
            .images
            .then(|| image_rejection(status, &error_value))
            .flatten();
        let mut file_kind = if scope.files {
            file_rejection(status, &error_value)
        } else {
            file_input::Rejection::None
        };
        if file_kind == file_input::Rejection::Ambiguous && !scope.kimi_file_errors {
            file_kind = file_input::Rejection::None;
        }
        let has_image_claim = image_kind.is_some();
        let has_file_claim = file_kind != file_input::Rejection::None;
        if has_image_claim || has_file_claim {
            let may_image = scope.images && image_input::may_contain(wire);
            let may_file = scope.files && file_input::may_contain(wire);
            if may_image || may_file {
                if let Ok(mut body) = serde_json::from_slice::<Value>(wire) {
                    let text_only = image_kind == Some(image_input::Rejection::TextOnly)
                        || file_kind == file_input::Rejection::TextOnly;
                    if text_only {
                        if may_file && file_input::replace(&mut body) {
                            fields.insert(Field::File);
                        }
                        if may_image && image_input::replace(&mut body) {
                            fields.insert(Field::Image);
                        }
                    } else {
                        if matches!(
                            file_kind,
                            file_input::Rejection::File | file_input::Rejection::Ambiguous
                        ) && may_file
                            && file_input::replace(&mut body)
                        {
                            fields.insert(Field::File);
                            deferred_file = file_kind == file_input::Rejection::Ambiguous;
                        }
                        if image_kind == Some(image_input::Rejection::ImageOnly)
                            && may_image
                            && image_input::replace(&mut body)
                        {
                            fields.insert(Field::Image);
                        }
                    }
                }
            }
        }
        if scope.messages {
            fields.extend(message_input::rejected(status, &error_value, wire));
        }
    }
    if fields.is_empty()
        && scope.chat_fields
        && matches!(
            status,
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
        )
    {
        fields = rejected(error, wire);
    }
    Refusal {
        fields,
        deferred_file,
    }
}

/// An output parameter this upstream just refused and the request can change.
pub(super) fn output_rejected(
    scope: Scope,
    status: StatusCode,
    error: &[u8],
    wire: &Bytes,
) -> Fields {
    if !scope.output_limit || !matches!(status.as_u16(), 400 | 422) {
        return Fields::new();
    }
    plain_error(error)
        .map(|error| output_limit::rejected(status, &error, wire, scope.chat_fields))
        .unwrap_or_default()
}

pub(super) fn image_rejected(status: StatusCode, error: &[u8]) -> bool {
    plain_error(error).is_some_and(|error| image_rejection(status, &error).is_some())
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
        Field::File => file_input::replace(body),
        Field::ToolReference => message_input::replace_tool_references(body).any(),
        Field::SystemMessage => message_input::replace_system_messages(body),
        Field::MaxTokensName => output_limit::rename_max_tokens(body),
        Field::OutputLimit(limit) => output_limit::lower(body, limit),
        // Depends on the length of the finished body, see `omit`.
        Field::Window(_) => false,
    }
}

pub(super) fn omit(wire: &mut Bytes, mut fields: Fields) -> Result<(), ProxyError> {
    if fields.contains(&Field::Image) && !image_input::may_contain(wire) {
        fields.remove(&Field::Image);
    }
    if fields.contains(&Field::File) && !file_input::may_contain(wire) {
        fields.remove(&Field::File);
    }
    if fields.contains(&Field::ToolReference) && !message_input::may_contain_tool_references(wire) {
        fields.remove(&Field::ToolReference);
    }
    if fields.contains(&Field::SystemMessage) && !message_input::may_contain_system_message(wire) {
        fields.remove(&Field::SystemMessage);
    }
    let window = fields.iter().find_map(|field| match field {
        Field::Window(window) => Some(*window),
        _ => None,
    });
    fields.retain(|field| !matches!(field, Field::Window(_)));
    let shared_limit = |wire: &Bytes| window.and_then(|window| window.limit_at(wire.len() as u64));
    if fields.is_empty() && shared_limit(wire).is_none() {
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
    if shared_limit(wire).is_some_and(|limit| output_limit::lower(&mut body, limit)) {
        *wire = Bytes::from(serde_json::to_vec(&body)?);
    }
    Ok(())
}
