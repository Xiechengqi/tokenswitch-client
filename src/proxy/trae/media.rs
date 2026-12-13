use super::*;
use crate::domain::providers::model::AppKind;

pub(super) fn validate_image_url(value: &str) -> Result<(), String> {
    if value.starts_with("data:") {
        let (mime, data) = value
            .strip_prefix("data:")
            .and_then(|value| value.split_once(";base64,"))
            .ok_or("Trae image data URI must contain base64 image data")?;
        return validate_inline_image(mime, data);
    }
    let url = url::Url::parse(value).map_err(|_| "Trae image URL is invalid")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Trae image URL must use HTTP(S) without embedded credentials".into());
    }
    Ok(())
}

fn validate_inline_image(mime: &str, data: &str) -> Result<(), String> {
    // Validate with fixed-size scratch space rather than allocating a second
    // decoded copy of every image outside the request's conversion budget.
    let mut decoder = base64::read::DecoderReader::new(
        data.as_bytes(),
        &base64::engine::general_purpose::STANDARD,
    );
    if !mime.starts_with("image/")
        || mime.len() <= "image/".len()
        || data.is_empty()
        || std::io::copy(&mut decoder, &mut std::io::sink()).is_err()
    {
        return Err(
            "Trae inline image requires an image MIME type and valid nonempty base64".into(),
        );
    }
    Ok(())
}

/// Inspect explicit protocol content blocks, including tool-result content.
/// Opaque tool schemas and arbitrary result JSON are never recursively inspected.
pub(super) fn validate_source_media(app: AppKind, input: &Value) -> Result<(), String> {
    if app == AppKind::Gemini {
        for content in input
            .get("contents")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            for part in content
                .get("parts")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                validate_gemini_part(part)?;
                if let Some(parts) = part
                    .get("functionResponse")
                    .or_else(|| part.get("function_response"))
                    .and_then(|response| response.get("parts"))
                    .and_then(Value::as_array)
                {
                    for part in parts {
                        validate_gemini_part(part)?;
                    }
                }
            }
        }
        return Ok(());
    }
    for key in ["messages", "input"] {
        let Some(items) = input.get(key) else {
            continue;
        };
        match items {
            Value::Array(items) => {
                for item in items {
                    validate_item(item)?;
                }
            }
            Value::Object(_) => validate_item(items)?,
            _ => {}
        }
    }
    Ok(())
}

fn validate_item(item: &Value) -> Result<(), String> {
    if item.get("type").and_then(Value::as_str) == Some("function_call_output") {
        // Typed output arrays can carry images; strings/objects remain opaque.
        return validate_blocks(item.get("output"));
    }
    validate_part(item)?;
    validate_blocks(item.get("content"))
}

fn validate_blocks(content: Option<&Value>) -> Result<(), String> {
    for part in content.and_then(Value::as_array).into_iter().flatten() {
        validate_part(part)?;
    }
    Ok(())
}

fn validate_part(part: &Value) -> Result<(), String> {
    match part.get("type").and_then(Value::as_str) {
        Some("image_url") => validate_image_url(
            part.pointer("/image_url/url")
                .and_then(Value::as_str)
                .ok_or("Trae image_url is missing URL")?,
        )?,
        Some("input_image") => validate_image_url(
            part.get("image_url")
                .and_then(Value::as_str)
                .ok_or("Trae input_image requires image_url; file IDs are unsupported")?,
        )?,
        Some("image") => {
            let source = part.get("source").ok_or("Trae image is missing source")?;
            match source.get("type").and_then(Value::as_str) {
                Some("base64") => validate_inline_image(
                    source
                        .get("media_type")
                        .and_then(Value::as_str)
                        .ok_or("Trae image source is missing media_type")?,
                    source
                        .get("data")
                        .and_then(Value::as_str)
                        .ok_or("Trae image source is missing data")?,
                )?,
                Some("url") => validate_image_url(
                    source
                        .get("url")
                        .and_then(Value::as_str)
                        .ok_or("Trae image source is missing URL")?,
                )?,
                _ => return Err("Trae image source type is unsupported".into()),
            }
        }
        Some("input_audio" | "audio" | "video" | "document" | "file" | "input_file") => {
            return Err("Trae supports text and image media only".into())
        }
        Some("tool_result") => validate_blocks(part.get("content"))?,
        _ => {}
    }
    Ok(())
}

fn validate_gemini_part(part: &Value) -> Result<(), String> {
    for key in ["inlineData", "inline_data"] {
        if let Some(image) = part.get(key) {
            let mime = image
                .get("mimeType")
                .or_else(|| image.get("mime_type"))
                .and_then(Value::as_str)
                .ok_or("Trae inlineData is missing mimeType")?;
            let data = image
                .get("data")
                .and_then(Value::as_str)
                .ok_or("Trae inlineData is missing data")?;
            validate_inline_image(mime, data)?;
        }
    }
    for key in ["fileData", "file_data"] {
        if let Some(image) = part.get(key) {
            let mime = image
                .get("mimeType")
                .or_else(|| image.get("mime_type"))
                .and_then(Value::as_str)
                .ok_or("Trae fileData is missing mimeType")?;
            if !mime.starts_with("image/") {
                return Err("Trae supports image media only".into());
            }
            let uri = image
                .get("fileUri")
                .or_else(|| image.get("file_uri"))
                .and_then(Value::as_str)
                .ok_or("Trae fileData is missing fileUri")?;
            validate_image_url(uri)?;
        }
    }
    Ok(())
}

const IMAGE_LIMIT: usize = 5 * 1024 * 1024;
const REQUEST_LIMIT: usize = 2 * IMAGE_LIMIT;
const IMAGE_COUNT: usize = 8;

#[derive(Default, PartialEq)]
pub(crate) struct Images {
    bytes: usize,
    order: Vec<[u8; 32]>,
}
impl Images {
    fn inline(&mut self, mime: &str, data: &str, user: bool) -> Result<(), String> {
        use sha2::{Digest, Sha256};
        use std::io::Read;
        if !user {
            return Err("Trae SOLO accepts images only in user messages".into());
        }
        let limit = IMAGE_LIMIT.min(REQUEST_LIMIT - self.bytes);
        if self.order.len() >= IMAGE_COUNT || data.len() > 4 * limit.div_ceil(3) {
            return Err("Trae SOLO image count or size limit exceeded".into());
        }
        let mut decoder = base64::read::DecoderReader::new(
            data.as_bytes(),
            &base64::engine::general_purpose::STANDARD,
        );
        let mut header = [0; 12];
        let mut buf = [0; 8192];
        let mut size = 0;
        loop {
            let len = decoder
                .read(&mut buf)
                .map_err(|_| "invalid Trae SOLO image base64")?;
            if len == 0 {
                break;
            }
            if size < header.len() {
                let n = len.min(header.len() - size);
                header[size..size + n].copy_from_slice(&buf[..n]);
            }
            size += len;
            if size > limit {
                return Err("Trae SOLO image exceeds decoded byte limit".into());
            }
        }
        if size < 12
            || data.bytes().any(|c| c.is_ascii_whitespace())
            || !match mime {
                "image/png" => header.starts_with(b"\x89PNG\r\n\x1a\n"),
                "image/jpeg" => header.starts_with(b"\xff\xd8\xff"),
                "image/gif" => header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a"),
                "image/webp" => header.starts_with(b"RIFF") && header[8..] == *b"WEBP",
                _ => false,
            }
        {
            return Err("unsupported Trae SOLO image MIME or mismatched signature".into());
        }
        self.order.push(Sha256::digest(data.as_bytes()).into());
        self.bytes += size;
        Ok(())
    }
    fn block(&mut self, part: &Value, user: bool) -> Result<(), String> {
        match part["type"].as_str() {
            Some("image_url" | "input_image") => {
                let url = part
                    .pointer("/image_url/url")
                    .or_else(|| part.get("image_url"))
                    .and_then(Value::as_str)
                    .and_then(|url| url.strip_prefix("data:"))
                    .and_then(|s| s.split_once(";base64,"))
                    .ok_or("Trae SOLO requires an inline image")?;
                self.inline(url.0, url.1, user)?;
            }
            Some("image") => {
                let src = &part["source"];
                if src["type"] != "base64" {
                    return Err("Trae SOLO requires an inline image".into());
                }
                self.inline(
                    src["media_type"].as_str().unwrap_or_default(),
                    src["data"].as_str().unwrap_or_default(),
                    user,
                )?;
            }
            Some("tool_result" | "function_call_output" | "custom_tool_call_output") => {
                for child in part
                    .get("output")
                    .or_else(|| part.get("content"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    self.block(child, false)?;
                }
            }
            _ => {}
        }
        if let Some(src) = part.get("inlineData").or_else(|| part.get("inline_data")) {
            self.inline(
                src.get("mimeType")
                    .or_else(|| src.get("mime_type"))
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                src["data"].as_str().unwrap_or_default(),
                user,
            )?;
        }
        if part
            .get("fileData")
            .or_else(|| part.get("file_data"))
            .is_some()
        {
            return Err("Trae SOLO requires an inline image".into());
        }
        if let Some(response) = part
            .get("functionResponse")
            .or_else(|| part.get("function_response"))
        {
            for child in response["parts"].as_array().into_iter().flatten() {
                self.block(child, false)?;
            }
        }
        Ok(())
    }
}

pub(crate) fn validate_solo_media(value: &Value) -> Result<Images, String> {
    let mut images = Images::default();
    for key in ["messages", "input", "contents", "system"] {
        let Some(field) = value.get(key) else {
            continue;
        };
        let items = field
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(field));
        for item in items {
            let user = key != "system" && item["role"] == "user";
            images.block(item, user)?;
            for part in item
                .get("content")
                .or_else(|| item.get("parts"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                images.block(part, user)?;
            }
        }
    }
    Ok(images)
}
