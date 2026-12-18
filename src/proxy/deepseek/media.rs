use crate::proxy::remote_image::{
    fetch_remote_image, validate_image_bytes, LoadedRemoteImage, MAX_CODEX_IMAGES_TOTAL_BYTES,
    MAX_CODEX_IMAGE_BYTES, MAX_IMAGES_PER_REQUEST,
};
use crate::proxy::ProxyError;
use base64::Engine as _;
use bytes::Bytes;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepSeekPreparedImage {
    pub bytes: Bytes,
    pub filename: String,
    pub mime_type: String,
    pub sha256: [u8; 32],
    pub marker: String,
}

pub(crate) async fn resolve_claude_image_block(
    item: &Value,
    index: usize,
    total_bytes: &mut usize,
) -> Result<DeepSeekPreparedImage, ProxyError> {
    if index > MAX_IMAGES_PER_REQUEST {
        return Err(ProxyError::bad_request(format!(
            "DeepSeek request exceeds maximum of {MAX_IMAGES_PER_REQUEST} images"
        )));
    }
    let source = item
        .get("source")
        .and_then(Value::as_object)
        .ok_or_else(|| ProxyError::bad_request("image block is missing source object"))?;
    let source_type = source.get("type").and_then(Value::as_str).unwrap_or("");
    let loaded = match source_type {
        "base64" => {
            let media_type = source.get("media_type").and_then(Value::as_str);
            let data_b64 = source
                .get("data")
                .and_then(Value::as_str)
                .ok_or_else(|| ProxyError::bad_request("base64 image source is missing data"))?;
            let decoded = base64::engine::general_purpose::STANDARD
                .decode(data_b64.trim())
                .map_err(|error| {
                    ProxyError::bad_request(format!("invalid base64 image data: {error}"))
                })?;
            let mime_type = validate_image_bytes(&decoded, media_type, MAX_CODEX_IMAGE_BYTES)?;
            LoadedRemoteImage {
                data: Bytes::from(decoded),
                mime_type,
            }
        }
        "url" => {
            let url = source
                .get("url")
                .and_then(Value::as_str)
                .ok_or_else(|| ProxyError::bad_request("url image source is missing url"))?;
            fetch_remote_image(url, MAX_CODEX_IMAGE_BYTES).await?
        }
        other => {
            return Err(ProxyError::bad_request(format!(
                "unsupported Claude image source type for DeepSeek Web: {other}"
            )));
        }
    };

    if !matches!(
        loaded.mime_type.as_str(),
        "image/png" | "image/jpeg" | "image/webp"
    ) {
        return Err(ProxyError::bad_request(format!(
            "DeepSeek Web supports static JPEG/PNG/WebP images, got {}",
            loaded.mime_type
        )));
    }
    *total_bytes = total_bytes.saturating_add(loaded.data.len());
    if *total_bytes > MAX_CODEX_IMAGES_TOTAL_BYTES {
        return Err(ProxyError::bad_request(
            "DeepSeek request total image bytes exceed 32 MiB",
        ));
    }

    let mut hasher = Sha256::new();
    hasher.update(&loaded.data);
    let digest: [u8; 32] = hasher.finalize().into();
    let hex_short = hex::encode(&digest[..8]);
    let ext = match loaded.mime_type.as_str() {
        "image/png" => "png",
        "image/webp" => "webp",
        _ => "jpg",
    };
    let filename = format!("image_{index}_{hex_short}.{ext}");
    let marker = format!("[Attached image {index}; sha256={hex_short}]");
    Ok(DeepSeekPreparedImage {
        bytes: loaded.data,
        filename,
        mime_type: loaded.mime_type,
        sha256: digest,
        marker,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn resolves_base64_png_image_to_stable_marker_and_sha256() {
        // Minimal valid PNG header + IHDR bytes (enough for detect_image_mime & validate_image_bytes)
        let png: [u8; 16] = [
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
            b'D', b'R',
        ];
        let b64 = base64::engine::general_purpose::STANDARD.encode(png);
        let item = json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": "image/png",
                "data": b64
            }
        });
        let mut total = 0usize;
        let prepared = resolve_claude_image_block(&item, 1, &mut total)
            .await
            .unwrap();
        assert_eq!(prepared.mime_type, "image/png");
        assert!(prepared.marker.starts_with("[Attached image 1; sha256="));
        assert_eq!(total, 16);
    }
}
