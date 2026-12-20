//! Only inspect correlation hints during ingress. Building a Value for the
//! entire prompt here would duplicate the provider's budgeted normalization
//! and could reject the request before its provider failure is recorded.
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize)]
#[serde(field_identifier, rename_all = "snake_case")]
enum Field {
    Metadata,
    PromptCacheKey,
    SessionId,
    #[serde(rename = "sessionId")]
    CamelSessionId,
    UserId,
    #[serde(other)]
    Other,
}

#[derive(Default)]
struct Fields<'a> {
    metadata: Option<&'a RawValue>,
    prompt_cache_key: Option<&'a RawValue>,
    session_id: Option<&'a RawValue>,
    camel_session_id: Option<&'a RawValue>,
    user_id: Option<&'a RawValue>,
}

impl<'de> Deserialize<'de> for Fields<'de> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ReadFields;

        impl<'de> Visitor<'de> for ReadFields {
            type Value = Fields<'de>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("request object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                // Preserve Value's last-key-wins semantics, including a
                // malformed or null final value overriding a valid hint.
                let mut result = Fields::default();
                while let Some(key) = map.next_key::<Field>()? {
                    let field = match key {
                        Field::Metadata => &mut result.metadata,
                        Field::PromptCacheKey => &mut result.prompt_cache_key,
                        Field::SessionId => &mut result.session_id,
                        Field::CamelSessionId => &mut result.camel_session_id,
                        Field::UserId => &mut result.user_id,
                        Field::Other => {
                            map.next_value::<IgnoredAny>()?;
                            continue;
                        }
                    };
                    *field = Some(map.next_value()?);
                }
                Ok(result)
            }
        }
        deserializer.deserialize_map(ReadFields)
    }
}

fn hint(raw: Option<&RawValue>, parse: fn(&str) -> Option<String>) -> Option<String> {
    let raw = raw?.get();
    if !raw.starts_with('"') {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<&str>(raw) {
        return parse(value);
    }
    // Only escaped JSON strings need a temporary copy. The largest
    // accepted hint is a 2048-byte metadata.user_id, up to six bytes
    // per escaped ASCII character plus the enclosing quotes.
    if raw.len() > 6 * 2048 + 2 {
        return None;
    }
    parse(&serde_json::from_str::<String>(raw).ok()?)
}

impl<'a> Fields<'a> {
    fn metadata(&self) -> Fields<'a> {
        self.metadata
            .and_then(|m| serde_json::from_str(m.get()).ok())
            .unwrap_or_default()
    }
}

pub(super) fn codex(body: &[u8]) -> Option<String> {
    responses(body, true)
}

pub(super) fn grok(body: &[u8]) -> Option<String> {
    responses(body, false)
}

fn responses(body: &[u8], cache_is_session: bool) -> Option<String> {
    let root: Fields = serde_json::from_slice(body).ok()?;
    let meta = root.metadata();
    [
        root.prompt_cache_key.filter(|_| cache_is_session),
        meta.session_id,
        meta.camel_session_id,
        root.session_id,
        root.camel_session_id,
    ]
    .into_iter()
    .find_map(|raw| hint(raw, super::codex_oauth_upstream_session_id))
}

pub(super) fn claude(body: &[u8]) -> Option<String> {
    let root: Fields = serde_json::from_slice(body).ok()?;
    let meta = root.metadata();
    hint(meta.user_id, super::parse_session_from_user_id)
        .or_else(|| hint(meta.session_id, super::validated_session_id))
        .or_else(|| hint(meta.camel_session_id, super::validated_session_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grok_cache_affinity_does_not_authorize_reasoning_replay() {
        assert_eq!(grok(br#"{"prompt_cache_key":"shared"}"#), None);
        assert_eq!(
            grok(br#"{"prompt_cache_key":"shared","metadata":{"session_id":"chat"}}"#).as_deref(),
            Some("chat")
        );
    }

    #[test]
    fn borrowed_fields_preserve_precedence_and_ignore_non_strings() {
        for text in [
            r#"{"prompt_cache_key":"codex_pk","metadata":{"session_id":"x"},"session_id":"y"}"#,
            r#"{"prompt_cache_key":[],"metadata":{"sessionId":"a\u0031","session_id":null},"sessionId":"y"}"#,
            r#"{"metadata":{"sessionId":"x"},"metadata":false,"sessionId":"y"}"#,
            r#"{"session_id":"ignore","session_id":"codex_z","input":[{"session_id":"other"}]}"#,
            r#"{"metadata":{"session_id":4,"sessionId":"ok"},"sessionId":"x"}"#,
        ] {
            let value = serde_json::from_str(text).unwrap();
            assert_eq!(
                codex(text.as_bytes()),
                super::super::codex_session_from_value(&value)
            );
        }
        let body = format!(
            r#"{{"messages":[{{"text":"{}"}}],"metadata":{{"user_id":0,"sessionId":"a\u0031"}}}}"#,
            "x".repeat(512 * 1024)
        );
        assert_eq!(claude(body.as_bytes()).as_deref(), Some("a1"));
    }
}
