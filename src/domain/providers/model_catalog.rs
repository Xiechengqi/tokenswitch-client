//! Validation shared by catalog readers. An eligible row is never proof of
//! entitlement by itself. The caller must still bind the product and account.
use serde_json::Value;

pub(crate) const UNVERIFIED_CONTINUATION: &str =
    "incomplete model catalog: upstream continuation is unverified";

/// A recognized cursor only belongs to the top-level wire protocol.
/// Never follow a URL or silently accept a nested partial response.
pub(crate) fn validate_catalog_envelope(
    raw: &Value,
    allowed_cursors: &[&str],
) -> Result<(), &'static str> {
    if !raw["error"].is_null()
        || raw["type"] == "error"
        || raw["object"] == "error"
        || raw.get("success").is_some_and(|v| v != true)
        || raw
            .get("errors")
            .is_some_and(|v| !v.is_null() && !v.as_array().is_some_and(Vec::is_empty))
    {
        return Err("upstream reported a catalog error");
    }
    for (nested, page) in [
        (false, Some(raw)),
        (true, raw.get("pagination")),
        (true, raw.get("links")),
    ] {
        let Some(page) = page else { continue };
        if page.is_null() {
            continue;
        }
        let unsupported = |field: &str| nested || !allowed_cursors.contains(&field);
        if !page.is_object()
            || ["has_more", "hasMore"]
                .iter()
                .any(|key| unsupported(key) && page.get(*key).is_some_and(|v| v != false))
            || [
                "next",
                "next_page",
                "nextPage",
                "next_cursor",
                "nextCursor",
                "next_page_token",
                "nextPageToken",
                "nextToken",
                "next_token",
            ]
            .iter()
            .any(|key| {
                unsupported(key)
                    && page
                        .get(*key)
                        .is_some_and(|v| !v.is_null() && v != "" && v != false)
            })
        {
            return Err(UNVERIFIED_CONTINUATION);
        }
    }
    Ok(())
}

/// For protocols with no reviewed next-page request. Check the envelope
/// before interpreting an empty array as a withdrawal of all permissions.
pub(crate) fn single_page_rows(
    raw: &Value,
    allow_bare_array: bool,
) -> Result<&[Value], &'static str> {
    if allow_bare_array {
        if let Some(rows) = raw.as_array() {
            return Ok(rows);
        }
    }
    validate_catalog_envelope(raw, &[])?;
    match (raw.get("data"), raw.get("models")) {
        (Some(Value::Array(rows)), None) | (None, Some(Value::Array(rows))) => Ok(rows),
        _ => Err("expected a single data/models array"),
    }
}

pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id.trim() == id
        && !id.chars().any(char::is_control)
        && !id.contains('*')
}

/// Explicit denials beat local hints and legacy names. Null is an omitted
/// declaration. A malformed access flag cannot confer access.
pub(crate) fn enabled(row: &Value) -> bool {
    [
        ("disabled", false),
        ("hidden", false),
        ("enabled", true),
        ("enable", true),
        ("available", true),
        ("is_hidden", false),
    ]
    .iter()
    .all(|(name, expected)| {
        row.get(*name)
            .is_none_or(|v| v.is_null() || v.as_bool() == Some(*expected))
    }) && !matches!(
        row["status"].as_str(),
        Some("disabled" | "unavailable" | "hidden" | "denied")
    )
}

/// Prefer explicit output and endpoint declarations to naming conventions.
/// Input alone is insufficient (e.g. embeddings and image generators).
pub(crate) fn text_output(row: &Value) -> Option<bool> {
    text_output_with(row, |v| {
        v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("text"))
    })
}

/// Object-valued modalities are specific to the upstream catalog dialect.
pub(crate) fn text_output_with(row: &Value, is_text: impl Fn(&Value) -> bool) -> Option<bool> {
    let mut known = false;
    for path in [
        "/modalities/output",
        "/output_modalities",
        "/outputModalities",
        "/architecture/output_modalities",
        "/capabilities/outputModalities",
    ] {
        if let Some(value) = row.pointer(path).filter(|v| !v.is_null()) {
            if !value.as_array().is_some_and(|m| m.iter().any(&is_text)) {
                return Some(false);
            }
            known = true;
        }
    }
    for key in [
        "type",
        "modelType",
        "model_type",
        "task",
        "mode",
        "pipeline_tag",
    ] {
        if let Some(value) = row[key].as_str() {
            match value.to_ascii_lowercase().replace('_', "-").as_str() {
                "chat" | "llm" | "text" | "language-model" | "responses" | "text-generation"
                | "conversational" | "image-text-to-text" => known = true,
                "embedding"
                | "embeddings"
                | "feature-extraction"
                | "rerank"
                | "reranker"
                | "moderation"
                | "image"
                | "audio"
                | "video"
                | "completion"
                | "text-to-image"
                | "image-generation"
                | "image-edit"
                | "image-to-image"
                | "image-classification"
                | "audio-transcription"
                | "realtime"
                | "video-generation"
                | "text-to-video"
                | "text-to-audio"
                | "speech-to-text"
                | "text-to-speech"
                | "automatic-speech-recognition"
                | "tts" => return Some(false),
                _ => {}
            }
        }
    }
    known.then_some(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn id_only_is_unknown_and_explicit_denials_win() {
        assert!(valid_id("Vendor/Next-V2:small"));
        for id in ["", " *", "vendor/*", " x", "x\n"] {
            assert!(!valid_id(id));
        }
        assert_eq!(text_output(&json!({"id":"x"})), None);
        assert_eq!(
            text_output(&json!({"type":"chat","outputModalities":["IMAGE"]})),
            Some(false)
        );
        assert_eq!(
            text_output(&json!({"type":"embedding","outputModalities":["TEXT"]})),
            Some(false)
        );
        assert_eq!(
            text_output(&json!({"architecture":{"output_modalities":["text","image"]}})),
            Some(true)
        );
        for row in [
            json!({"hidden":true}),
            json!({"enabled":true,"disabled":true}),
            json!({"available":false}),
            json!({"enable":"true"}),
        ] {
            assert!(!enabled(&row));
        }
    }
}
