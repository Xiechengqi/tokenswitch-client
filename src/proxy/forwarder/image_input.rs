//! Replace images when a generic HTTP upstream says the model is text only.
use super::{Bytes, StatusCode, Value};
use crate::proxy::tool_media::replace_part_with_text;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rejection {
    ImageOnly,
    TextOnly,
}

pub(super) const NOTE: &str = "[Image not sent: this model does not accept images. Tell the user to switch to a model that can read images.]";

/// Only a statement about the model itself counts. Size, format, count,
/// download and moderation errors must keep the image and reach the client.
/// Sources: docs/provider/protocol-evidence.md, 2027-01-02 image input.
pub(super) fn text_only(status: StatusCode, message: &str) -> bool {
    rejection(status, message).is_some()
}

pub(super) fn rejection(status: StatusCode, message: &str) -> Option<Rejection> {
    let message = message.to_ascii_lowercase();
    match status.as_u16() {
        404 => ends_claim(&message, "no endpoints found that support image input")
            .then_some(Rejection::ImageOnly),
        400 | 415 | 422 | 501 => {
            if unknown_variant_text_only(&message) {
                return Some(Rejection::TextOnly);
            }
            if ends_claim(&message, "model only support text input")
                || ends_claim(&message, "model only supports text input")
                || (message.contains("content.type 参数非法")
                    && message.contains("取值范围 ['text']"))
            {
                return Some(Rejection::TextOnly);
            }
            (unknown_variant(&message)
                || ends_claim(&message, "does not support image input")
                || message.contains("image_url is only supported by certain models")
                || message.contains("is not a multimodal model")
                || message.contains("at most 0 image(s) may be provided"))
            .then_some(Rejection::ImageOnly)
        }
        _ => None,
    }
}

/// Reject a qualified claim, such as "image input larger than 20MB". Volcano
/// Ark appends its request ID without punctuation.
pub(super) fn ends_claim(message: &str, claim: &str) -> bool {
    message.match_indices(claim).any(|(at, _)| {
        let rest = &message[at + claim.len()..];
        let rest = rest.strip_prefix('s').unwrap_or(rest).trim_start();
        rest.starts_with("request id")
            || rest.starts_with("for this model")
            || !rest.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '(' | ':' | '-'))
    })
}

fn unknown_variant_text_only(message: &str) -> bool {
    ["image_url", "image", "input_image"].iter().any(|kind| {
        message
            .split_once(&format!("unknown variant `{kind}`, expected "))
            .is_some_and(|(_, expected)| {
                let names = expected.split('`').skip(1).step_by(2).collect::<Vec<_>>();
                !names.is_empty()
                    && names
                        .iter()
                        .all(|name| matches!(*name, "text" | "input_text"))
            })
    })
}

/// Serde names the accepted part types. Another image type in that list means
/// the wrong format, not a text-only model.
fn unknown_variant(message: &str) -> bool {
    ["image_url", "image", "input_image"].iter().any(|kind| {
        message
            .split_once(&format!("unknown variant `{kind}`, expected "))
            .is_some_and(|(_, expected)| {
                let mut names = expected.split('`').skip(1).step_by(2);
                names
                    .clone()
                    .any(|name| matches!(name, "text" | "input_text"))
                    && !names.any(|name| name.contains("image"))
            })
    })
}

fn is_image(part: &Value) -> bool {
    matches!(
        part.get("type").and_then(Value::as_str),
        Some("image" | "image_url" | "input_image")
    )
}

/// Scan for a part type, so a text-only request is never parsed again.
pub(super) fn may_contain(wire: &Bytes) -> bool {
    [&b"\"image"[..], b"\"input_image\""]
        .iter()
        .any(|needle| wire.windows(needle.len()).any(|part| part == *needle))
}

/// Chat and Messages use `messages`, Responses uses `input`. Never walk tool
/// arguments, schemas or text, where the same JSON can be user data.
pub(super) fn replace(body: &mut Value) -> bool {
    let mut replaced = false;
    for key in ["messages", "input"] {
        for item in array_mut(body, key) {
            for field in ["content", "output"] {
                for part in array_mut(item, field) {
                    if part["type"] == "tool_result" {
                        for nested in array_mut(part, "content") {
                            replaced |= replace_image(nested);
                        }
                    } else {
                        replaced |= replace_image(part);
                    }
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

fn replace_image(part: &mut Value) -> bool {
    let image = is_image(part);
    if image {
        replace_part_with_text(part, NOTE);
    }
    image
}
