use super::{json, Map, ProxyError, Value};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::Response;

pub(super) const MAX_EDIT_IMAGES: usize = 5;

pub(super) fn normalize_edit_images(object: &mut Map<String, Value>) -> Result<(), ProxyError> {
    let invalid = || {
        ProxyError::bad_request(
            "Grok image editing requires one to five unambiguous image references",
        )
    };
    let mut sources = ["image", "images", "image_url", "image_urls"]
        .into_iter()
        .filter_map(|k| object.remove(k));
    let first = sources.next().ok_or_else(invalid)?;
    if sources.next().is_some() {
        return Err(invalid());
    }
    let images = match first {
        Value::Array(images) => images,
        other => vec![other],
    };
    if !(1..=MAX_EDIT_IMAGES).contains(&images.len()) {
        return Err(invalid());
    }
    let mut normalized = Vec::new();
    for image in images {
        if let Some(fields) = image.as_object() {
            if fields
                .keys()
                .any(|k| !matches!(k.as_str(), "type" | "url" | "image_url"))
                || fields.contains_key("url") && fields.contains_key("image_url")
                || fields
                    .get("type")
                    .is_some_and(|v| v != "image_url" && v != "input_image")
            {
                return Err(invalid());
            }
        }
        super::validate_video_image_reference(&image)?;
        let url = image
            .as_str()
            .or_else(|| image["url"].as_str())
            .or_else(|| image["image_url"].as_str())
            .ok_or_else(invalid)?;
        normalized.push(json!({"type":"image_url","url":url.trim()}));
    }
    if normalized.len() == 1 {
        object.insert("image".to_owned(), normalized.remove(0));
    } else {
        object.insert("image_urls".to_owned(), Value::Array(normalized));
    }
    Ok(())
}

pub(in crate::proxy) fn content_url(status: &Value, id: &str) -> Result<url::Url, ProxyError> {
    let invalid = || ProxyError::bad_gateway("Grok video result is invalid");
    if super::results::failed(status) || status.get("request_id").is_some_and(|v| v != id) {
        return Err(invalid());
    }
    if !matches!(
        status["status"].as_str(),
        Some("done" | "completed" | "succeeded")
    ) {
        return Err(ProxyError::conflict("Grok video is not ready"));
    }
    let url = url::Url::parse(status["video"]["url"].as_str().ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    if url.scheme() != "https"
        || url.host_str() != Some("vidgen.x.ai")
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(url)
}

/// Use an isolated, credential-free transport. The signed URL must never be
/// included in errors, redirects, shared client cookies, or downstream headers.
pub(in crate::proxy) async fn download(
    status: &[u8],
    id: &str,
    leases: impl Send + 'static,
) -> Result<Response, ProxyError> {
    const MAX_BYTES: u64 = 256 * 1024 * 1024;
    let failure = || ProxyError::bad_gateway("Grok video download failed");
    let url = content_url(&serde_json::from_slice(status).map_err(|_| failure())?, id)?;
    let (host, addr) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        crate::proxy::remote_image::validate_and_pin_url(&url),
    )
    .await
    .map_err(|_| failure())?
    .map_err(|_| failure())?
    .ok_or_else(failure)?;
    let client = crate::infra::http::direct_client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .resolve(&host, addr)
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|_| failure())?;
    let mut upstream = client
        .get(url)
        .header("accept-encoding", "identity")
        .send()
        .await
        .map_err(|_| failure())?;
    if upstream.status() != super::StatusCode::OK
        || upstream
            .content_length()
            .is_some_and(|n| n == 0 || n > MAX_BYTES)
        || upstream
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_none_or(|s| s.split(';').next() != Some("video/mp4"))
    {
        return Err(failure());
    }
    let stream = async_stream::try_stream! {
        let _leases = leases;
        let mut size = 0u64;
        while let Some(chunk) = upstream.chunk().await
            .map_err(|_| std::io::Error::other("video read failed"))? {
            size = size.saturating_add(chunk.len() as u64);
            if size > MAX_BYTES {
                Err(std::io::Error::other("video exceeds limit"))?;
            }
            yield chunk;
        }
        if size == 0 {
            Err(std::io::Error::other("empty video result"))?;
        }
    };
    fn body(
        stream: impl futures_util::Stream<Item = Result<bytes::Bytes, std::io::Error>> + Send + 'static,
    ) -> axum::body::Body {
        axum::body::Body::from_stream(stream)
    }
    Response::builder()
        .header(CONTENT_TYPE, "video/mp4")
        .header(CACHE_CONTROL, "private, no-store")
        .header("x-content-type-options", "nosniff")
        .body(body(stream))
        .map_err(|_| failure())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grok_signed_video_is_scoped_and_host_restricted() {
        for url in [
            "https://vidgen.x.ai.evil.test/a",
            "https://user@vidgen.x.ai/a",
            "https://vidgen.x.ai:444/a",
            "http://vidgen.x.ai/a",
        ] {
            assert!(content_url(&json!({"status":"done","video":{"url":url}}), "a").is_err());
        }
        let result = json!({"request_id":"a","status":"done","video":{"url":"https://vidgen.x.ai/result.mp4?sig=test"}});
        assert!(content_url(&result, "a").is_ok());
        assert!(content_url(&result, "b").is_err());
        assert_eq!(
            content_url(&json!({"status":"processing"}), "a")
                .unwrap_err()
                .status,
            super::super::StatusCode::CONFLICT
        );
    }
    #[test]
    fn grok_image_edit_rejects_ambiguous_or_excess_json_sources() {
        let url = "https://example.com/photo.png";
        for n in [0, 1, 3, 4, 5, 6] {
            let mut value = json!({"images":vec![url;n]});
            assert_eq!(
                normalize_edit_images(value.as_object_mut().unwrap()).is_ok(),
                (1..=5).contains(&n)
            );
        }
        for mut v in [
            json!({"prompt":"missing image"}),
            json!({"image":url,"images":[url]}),
            json!({"image":"data:image/png;base64,YWJj"}),
            json!({"image":"http://bad.example/"}),
        ] {
            assert!(normalize_edit_images(v.as_object_mut().unwrap()).is_err());
        }
    }
}
