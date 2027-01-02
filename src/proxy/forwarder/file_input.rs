//! Replace files when an upstream says the model does not accept file input.
use super::{Bytes, StatusCode, Value};
use crate::proxy::tool_media::{
    effective_file_media_type, file_not_sent_note, parse_data_url, replace_part_with_text,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rejection {
    None,
    File,
    TextOnly,
    Ambiguous,
}

/// Narrow, file-specific evidence. Size, page-count, corruption, download,
/// missing-parameter, moderation, rate-limit and unrelated content-type errors
/// deliberately do not match. Sources: docs/provider/protocol-evidence.md.
pub(super) fn rejection(status: StatusCode, message: &str) -> Rejection {
    if !matches!(status.as_u16(), 400 | 415 | 422 | 501) {
        return Rejection::None;
    }
    let message = message.to_ascii_lowercase();
    if message.trim() == "invalid request error" {
        return Rejection::Ambiguous;
    }
    if unknown_variant(&message) || invalid_value(&message) {
        return if only_text_variants(&message) {
            Rejection::TextOnly
        } else {
            Rejection::File
        };
    }
    if message.contains("model only support text input")
        || message.contains("model only supports text input")
        || (message.contains("content.type 参数非法") && message.contains("取值范围 ['text']"))
    {
        return Rejection::TextOnly;
    }
    if message.contains("unsupported chat content part type: 'file'")
        || message.contains("unsupported chat content part type: 'input_file'")
        || message.contains("unknown part type: file")
        || message.contains("unsupported content type document")
        || message.contains("unsupported content type in contentblockparamunion: document")
        || message.contains("only `file` and `text` document sources are supported")
    {
        return Rejection::File;
    }
    Rejection::None
}

fn unknown_variant(message: &str) -> bool {
    ["file", "input_file", "document"].iter().any(|kind| {
        message
            .split_once(&format!("unknown variant `{kind}`, expected "))
            .is_some_and(|(_, expected)| {
                let names = expected.split('`').skip(1).step_by(2).collect::<Vec<_>>();
                !names.is_empty()
                    && !names
                        .iter()
                        .any(|name| matches!(*name, "file" | "input_file" | "document"))
            })
    })
}

fn invalid_value(message: &str) -> bool {
    ["file", "input_file"].iter().any(|kind| {
        [
            format!("invalid value: {kind}. supported values are:"),
            format!("invalid value: '{kind}'. supported values are:"),
        ]
        .iter()
        .any(|prefix| {
            message.split_once(prefix).is_some_and(|(_, values)| {
                let names = values.split('\'').skip(1).step_by(2).collect::<Vec<_>>();
                !names.is_empty()
                    && !names
                        .iter()
                        .any(|name| matches!(*name, "file" | "input_file" | "document"))
            })
        })
    })
}

fn only_text_variants(message: &str) -> bool {
    if let Some((_, expected)) = message.split_once(", expected ") {
        let names = expected.split('`').skip(1).step_by(2).collect::<Vec<_>>();
        return !names.is_empty()
            && names
                .iter()
                .all(|name| matches!(*name, "text" | "input_text"));
    }
    if let Some((_, values)) = message.split_once("supported values are:") {
        let names = values.split('\'').skip(1).step_by(2).collect::<Vec<_>>();
        return !names.is_empty()
            && names
                .iter()
                .all(|name| matches!(*name, "text" | "input_text"));
    }
    false
}

/// Scan for complete JSON string tokens, so a file-free request is never
/// parsed again and common keys such as file_path do not count. This is a
/// lexical scan, not a JSON parse: escaped quotes inside nested tool arguments
/// stay string data and cannot produce a marker.
pub(super) fn may_contain(wire: &Bytes) -> bool {
    let mut offset = 0;
    while let Some(open) = memchr::memchr(b'"', &wire[offset..]).map(|at| offset + at) {
        let mut cursor = open + 1;
        let mut simple = true;
        loop {
            let Some(at) = memchr::memchr2(b'"', b'\\', &wire[cursor..]).map(|at| cursor + at)
            else {
                return false;
            };
            if wire[at] == b'\\' {
                simple = false;
                cursor = at + 2;
                if cursor > wire.len() {
                    return false;
                }
                continue;
            }
            if simple && matches!(&wire[open + 1..at], b"file" | b"document" | b"input_file") {
                return true;
            }
            offset = at + 1;
            break;
        }
    }
    false
}

/// Chat and Messages use `messages`, Responses uses `input`. Only protocol-owned
/// content arrays are rewritten; tool arguments, schemas and user strings are not.
pub(super) fn replace(body: &mut Value) -> bool {
    let mut replaced = false;
    for key in ["messages", "input"] {
        for item in array_mut(body, key) {
            for field in ["content", "output"] {
                if let Some(parts) = item.get_mut(field).and_then(Value::as_array_mut) {
                    replaced |= replace_parts(parts);
                }
            }
        }
    }
    replaced
}

fn array_mut<'a>(value: &'a mut Value, key: &str) -> impl Iterator<Item = &'a mut Value> {
    value
        .get_mut(key)
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
}

fn replace_parts(parts: &mut Vec<Value>) -> bool {
    let original = std::mem::take(parts);
    let mut replaced = false;
    for mut part in original {
        if part["type"] == "tool_result" {
            if let Some(nested) = part.get_mut("content").and_then(Value::as_array_mut) {
                replaced |= replace_parts(nested);
            }
            parts.push(part);
            continue;
        }
        if part.get("type").and_then(Value::as_str) == Some("document") {
            let expanded = replace_document(&part);
            if expanded.len() != 1 || expanded[0] != part {
                replaced = true;
            }
            parts.extend(expanded);
            continue;
        }
        if matches!(
            part.get("type").and_then(Value::as_str),
            Some("file" | "input_file")
        ) {
            let note = file_note(&part);
            replace_part_with_text(&mut part, note);
            parts.push(part);
            replaced = true;
            continue;
        }
        parts.push(part);
    }
    replaced
}

fn replace_document(part: &Value) -> Vec<Value> {
    let mut blocks = match part.pointer("/source/type").and_then(Value::as_str) {
        // Anthropic Files API references are the one document source DeepSeek says
        // it accepts. There is no inline content to replace them with.
        Some("file") => vec![part.clone()],
        Some("text") => vec![text_like(
            part,
            crate::proxy::transforms::anthropic_document_text(part),
        )],
        Some("content") => part
            .pointer("/source/content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .flat_map(|nested| {
                if nested.get("type").and_then(Value::as_str) == Some("document") {
                    replace_document(nested)
                } else {
                    vec![nested.clone()]
                }
            })
            .collect(),
        Some("base64" | "url") => vec![text_like(part, document_note(part))],
        _ => vec![text_like(part, document_note(part))],
    };
    if blocks.is_empty() {
        blocks.push(text_like(part, document_note(part)));
    }
    if let Some(cache_control) = part.get("cache_control").cloned() {
        if let Some(last) = blocks.last_mut() {
            last["cache_control"] = cache_control;
        }
    }
    blocks
}

fn text_like(part: &Value, text: impl AsRef<str>) -> Value {
    let mut output = part.clone();
    replace_part_with_text(&mut output, text.as_ref());
    output
}

fn document_note(part: &Value) -> &'static str {
    file_not_sent_note(
        part.pointer("/source/media_type").and_then(Value::as_str),
        part.get("title").and_then(Value::as_str),
    )
}

fn file_note(part: &Value) -> &'static str {
    let file = if part.get("type").and_then(Value::as_str) == Some("file") {
        part.get("file").unwrap_or(part)
    } else {
        part
    };
    let data = file.get("file_data").and_then(Value::as_str);
    let media_type = file
        .get("mime_type")
        .or_else(|| file.get("mimeType"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            data.and_then(|data| {
                effective_file_media_type(data, parse_data_url(data).map(|(mime, _)| mime))
            })
        });
    file_not_sent_note(
        media_type.as_deref(),
        file.get("filename").and_then(Value::as_str),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn file_error_table_is_narrow() {
        let positives = [
            ("unknown variant `file`, expected `text`", Rejection::TextOnly),
            ("unknown variant `input_file`, expected one of `text`, `image_url`", Rejection::File),
            ("unknown variant `document`, expected one of `text`, `image`", Rejection::File),
            ("content.type 参数非法，取值范围 ['text']", Rejection::TextOnly),
            ("Model only support text input Request id: 1", Rejection::TextOnly),
            ("Invalid value: file. Supported values are: 'text','image_url','video_url' and 'video'.", Rejection::File),
            ("Invalid value: 'file'. Supported values are: 'text', 'image_url'", Rejection::File),
            ("Unsupported chat content part type: 'file'", Rejection::File),
            ("Unknown part type: file", Rejection::File),
            ("unsupported content type document", Rejection::File),
            ("unsupported content type in ContentBlockParamUnion: document", Rejection::File),
            ("messages.452.content.2.source: only `file` and `text` document sources are supported", Rejection::File),
            (" Invalid request Error ", Rejection::Ambiguous),
        ];
        for (message, expected) in positives {
            assert_eq!(
                rejection(StatusCode::BAD_REQUEST, message),
                expected,
                "{message}"
            );
        }
        for message in [
            "unknown variant `file`, expected one of `text`, `file`",
            "Invalid value: file. Supported values are: 'text','file'",
            "file is too large",
            "too many pages in pdf",
            "pdf is encrypted or damaged",
            "invalid base64 in file_data",
            "failed to download file",
            "file_id not found",
            "Missing required parameter: 'messages[1].content[0].file.file_id'",
            "missing filename",
            "content moderation rejected the file",
            "rate limit exceeded",
            "unsupported content type tool_reference",
        ] {
            assert_eq!(
                rejection(StatusCode::BAD_REQUEST, message),
                Rejection::None,
                "{message}"
            );
        }
        assert_eq!(
            rejection(
                StatusCode::NOT_FOUND,
                "unknown variant `file`, expected `text`"
            ),
            Rejection::None
        );
    }

    #[test]
    fn replacement_covers_chat_responses_messages_and_tool_results() {
        let mut body = json!({
            "messages":[
                {"role":"user","content":[
                    {"type":"file","file":{"file_data":"data:application/pdf;base64,AA==","filename":"a.pdf"}},
                    {"type":"document","title":"notes.txt","source":{"type":"text","data":"plain"}},
                    {"type":"document","source":{"type":"base64","media_type":"text/plain","data":"AA=="},"cache_control":{"type":"ephemeral"}},
                    {"type":"document","source":{"type":"file","file_id":"file_1"}}
                ]},
                {"role":"user","content":[{"type":"tool_result","content":[
                    {"type":"input_file","file_data":"data:text/plain;base64,AA=="}
                ]}]}
            ],
            "input":[{"role":"user","content":[{"type":"input_file","file_data":"data:application/pdf;base64,AA=="}]}]
        });
        assert!(replace(&mut body));
        let text = body.to_string();
        assert!(text.contains("PDF not sent"));
        assert!(text.contains("File: notes.txt\\nplain"));
        assert!(text.contains("File not sent"));
        assert!(text.contains("cache_control"));
        assert!(text.contains("file_1"));
        assert!(!text.contains("data:application/pdf"));
    }

    #[test]
    fn file_free_bytes_do_not_match_the_scanner() {
        let nested_arguments = Bytes::from_static(br#"{"messages":[{"role":"user","content":"plain text"}],"tools":[{"type":"function","function":{"arguments":"{\"type\":\"file\"}"}}]}"#);
        assert!(!may_contain(&nested_arguments));
        let file_path = Bytes::from_static(br#"{"messages":[{"role":"user","content":"read"}],"tools":[{"type":"function","function":{"name":"Read","parameters":{"properties":{"file_path":{"type":"string"}}}}}]}"#);
        assert!(!may_contain(&file_path));
    }
}
