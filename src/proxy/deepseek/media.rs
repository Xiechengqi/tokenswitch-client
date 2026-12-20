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
    pub(crate) pixels: u64,
    pub(crate) replay_file: Option<String>,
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

    let pixels = validate_static_image(loaded.data.clone(), loaded.mime_type.clone()).await?;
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
        pixels,
        replay_file: None,
    })
}

// Keep both the compressed input and the CPU permit owned by the blocking job on cancellation.
async fn validate_static_image(data: Bytes, mime: String) -> Result<u64, ProxyError> {
    use image::ImageDecoder;
    use std::io::Cursor;
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let permit = SLOTS
        .try_acquire()
        .map_err(|_| ProxyError::upstream_capacity_shed(1))?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let invalid = || ProxyError::bad_request("Invalid, animated or oversized DeepSeek image");
        let reader = Cursor::new(data);
        let mut decoder: Box<dyn ImageDecoder> = match mime.as_str() {
            "image/png" => {
                let decoder = image::codecs::png::PngDecoder::new(reader).map_err(|_| invalid())?;
                if decoder.is_apng().map_err(|_| invalid())? {
                    return Err(invalid());
                }
                Box::new(decoder)
            }
            "image/webp" => {
                let decoder =
                    image::codecs::webp::WebPDecoder::new(reader).map_err(|_| invalid())?;
                if decoder.has_animation() {
                    return Err(invalid());
                }
                Box::new(decoder)
            }
            "image/jpeg" => {
                Box::new(image::codecs::jpeg::JpegDecoder::new(reader).map_err(|_| invalid())?)
            }
            _ => return Err(invalid()),
        };
        let (w, h) = decoder.dimensions();
        let pixels = u64::from(w) * u64::from(h);
        if !(1..=16_000_000).contains(&pixels) || decoder.total_bytes() > 64 * 1024 * 1024 {
            return Err(invalid());
        }
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(64 * 1024 * 1024);
        limits.max_image_width = Some(16384);
        limits.max_image_height = Some(16384);
        decoder.set_limits(limits).map_err(|_| invalid())?;
        image::DynamicImage::from_decoder(decoder).map_err(|_| invalid())?;
        Ok(pixels)
    })
    .await
    .map_err(|_| ProxyError::bad_gateway("DeepSeek image validation failed"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn resolves_base64_png_image_to_stable_marker_and_sha256() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(png.get_ref());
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
        assert_eq!(total, png.get_ref().len());
        assert_eq!(prepared.pixels, 4);
        assert!(validate_static_image(
            Bytes::copy_from_slice(&png.get_ref()[..20]),
            "image/png".into()
        )
        .await
        .is_err());
    }
}
