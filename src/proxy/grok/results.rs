//! Shared interpretation of Grok media responses for probes, accounting
//! and capability evidence. Headers and keepalives never imply success.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;

pub(in crate::proxy) fn failed(value: &Value) -> bool {
    !value["error"].is_null()
        || matches!(
            value["status"].as_str(),
            Some("failed" | "cancelled" | "canceled" | "expired" | "error")
        )
        || value["type"]
            .as_str()
            .is_some_and(|t| t == "error" || t.ends_with(".error") || t.ends_with(".failed"))
}

fn image_url(text: &str) -> bool {
    text.len() <= 16384
        && url::Url::parse(text).is_ok_and(|url| {
            url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        })
}

fn encoded_image(text: &str) -> bool {
    // Verify the base64 envelope without allocating a second full image.
    let raw = text.trim_end_matches('=');
    raw.len() >= 2
        && raw.len() % 4 != 1
        && text.len() - raw.len() <= 2
        && (text.len() == raw.len() || text.len().is_multiple_of(4))
        && raw
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/'))
}

// Unlike b64_json, the generic result field can also contain status text.
// Inspect just the image header so a large response is never decoded twice.
pub(in crate::proxy) fn image_mime(encoded: &str) -> Option<&'static str> {
    let prefix = STANDARD.decode(encoded.get(..16)?).ok()?;
    crate::proxy::remote_image::detect_image_mime(&prefix)
}

fn preview(kind: &str) -> bool {
    kind == "progress" || kind.ends_with(".progress") || kind.contains("partial_image")
}

fn results(value: &Value, depth: usize) -> Result<bool, ()> {
    if depth > 4 || failed(value) {
        return Err(());
    }
    if let Some(items) = value.as_array() {
        return items
            .iter()
            .try_fold(false, |seen, item| Ok(results(item, depth + 1)? || seen));
    }
    let mut valid = value["url"].as_str().is_some_and(image_url)
        || value["b64_json"].as_str().is_some_and(encoded_image)
        || value["result"]
            .as_str()
            .is_some_and(|s| image_url(s) || (image_mime(s).is_some() && encoded_image(s)));
    for key in ["data", "images", "image", "result"] {
        if let Some(child) = value.get(key).filter(|v| v.is_array() || v.is_object()) {
            valid |= results(child, depth + 1)?;
        }
    }
    Ok(valid
        && !value["type"].as_str().is_some_and(preview)
        && (value.get("status").is_none() || completed(value)))
}

fn completed(value: &Value) -> bool {
    matches!(
        value["status"].as_str(),
        Some("done" | "completed" | "success" | "succeeded" | "ready")
    )
}

pub(in crate::proxy) fn image_success(value: &Value) -> bool {
    value.is_object() && results(value, 0) == Ok(true)
}

#[derive(Default)]
pub(in crate::proxy) struct ImageStream {
    result: bool,
    completed: bool,
    done: bool,
}

impl ImageStream {
    pub(in crate::proxy) fn frame(&mut self, frame: &[u8]) -> bool {
        let Ok(text) = std::str::from_utf8(frame) else {
            return false;
        };
        let mut event = None;
        let mut data = None;
        let mut joined = String::new();
        for line in text.trim_start_matches('\u{feff}').split(['\r', '\n']) {
            if let Some(kind) = line.strip_prefix("event:") {
                if event.replace(kind.trim()).is_some() {
                    return false;
                }
            }
            if let Some(part) = line.strip_prefix("data:").map(str::trim_start) {
                if let Some(first) = data {
                    if joined.is_empty() {
                        joined.push_str(first);
                    }
                    joined.push('\n');
                    joined.push_str(part);
                } else {
                    data = Some(part);
                }
            }
        }
        if event.is_some_and(|t| t == "error" || t.ends_with(".failed") || t.ends_with(".error")) {
            return false;
        }
        let Some(first) = data else {
            return true;
        };
        let payload = if joined.is_empty() { first } else { &joined };
        if self.done {
            return false;
        }
        if payload.trim() == "[DONE]" {
            self.done = true;
            return self.result;
        }
        let Ok(value) = serde_json::from_str::<Value>(payload) else {
            return false;
        };
        let kind = value["type"].as_str();
        if !value.is_object()
            || event
                .zip(kind)
                .is_some_and(|(a, b)| a != "message" && a != b)
        {
            return false;
        }
        let Ok(has_result) = results(&value, 0) else {
            return false;
        };
        let kind = kind.or(event);
        if !kind.is_some_and(preview) {
            self.result |= has_result;
            self.completed |= kind.is_some_and(|s| s.ends_with(".completed")) || completed(&value);
        }
        true
    }
    pub(in crate::proxy) fn success(&self) -> bool {
        self.result && (self.completed || self.done)
    }
}

pub(crate) fn grok_media_probe_ok(operation: &str, sse: bool, mut bytes: &[u8]) -> bool {
    if operation == "video_generation" {
        return super::video_task_id_from_response(bytes).is_some();
    }
    if !sse {
        return serde_json::from_slice::<Value>(bytes).is_ok_and(|v| image_success(&v));
    }
    let mut stream = ImageStream::default();
    while let Some((end, delimiter)) = crate::proxy::sse_transport::next_event_boundary(bytes) {
        if !stream.frame(&bytes[..end]) {
            return false;
        }
        bytes = &bytes[end + delimiter..];
    }
    stream.frame(bytes) && stream.success()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn grok_media_requires_a_result_and_a_successful_end() {
        let good="data: {\"type\":\"image_generation.completed\",\"data\":[{\"url\":\"https://example.org/result\"}]}\n\n";
        let fail = "event: error\ndata: {\"error\":{\"message\":\"failed\"}}\n\n";
        let done = "data: [DONE]\n\n";
        let check = |bytes: &str| grok_media_probe_ok("image_generation", true, bytes.as_bytes());
        assert!(check(good));
        assert!(check(&format!("{good}{done}")));
        assert!(image_success(&json!({"result":"iVBORw0KGgoAAAAN"})));
        for preview in [
            json!({"result":"done"}),
            json!({"status":"processing","url":"https://example.org/preview"}),
            json!({"type":"image_generation.partial_image","data":[{"url":"https://example.org/preview"}]}),
            json!({"data":[{"type":"image_generation.progress","url":"https://example.org/preview"}]}),
        ] {
            assert!(!image_success(&preview));
            assert!(!check(&format!("data: {preview}\n\n{done}")));
        }
        for s in [
            "",
            ": connected\n\n",
            done,
            "data: {\"progress\":20}\n\n",
            "data: {\"type\":\"image_generation.completed\"}\n\n",
            &format!("{good}{fail}"),
            &format!("{good}{done}{fail}"),
        ] {
            assert!(!check(s));
        }
        for bad in [
            json!({}),
            json!({"data":[]}),
            json!({"data":[{"url":"bad"}]}),
            json!({"error":{"message":"failed"},"data":[{"url":"https://example.org/a"}]}),
        ] {
            assert!(!image_success(&bad));
        }
        assert!(!grok_media_probe_ok(
            "video_generation",
            false,
            br#"{"request_id":"v","error":{"code":"failed"}}"#
        ));
    }
}
