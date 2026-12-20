//! Final conversion shared by the two OpenAI endpoints. No remote fetches.
use super::ProxyError;
use crate::domain::usage::openai_media;
use base64::{engine::general_purpose::STANDARD, read::DecoderReader};
use serde_json::Value;

const INLINE: usize = 50 * 1024 * 1024;
const TOTAL: u64 = 64 * 1024 * 1024;
fn invalid() -> ProxyError {
    ProxyError::bad_request("Invalid input_audio: supply a supported inline base64 audio data URL or Chat wav/mp3 data. Unscoped file IDs are not supported")
}

fn convert(part: &mut Value, total: &mut u64) -> Result<bool, ProxyError> {
    if !part["file_id"].is_null() {
        return Err(invalid());
    }
    let converted = part.get("input_audio").is_some();
    if converted {
        if part.get("audio_url").is_some() || part.get("format").is_some() {
            return Err(invalid());
        }
        let nested = &part["input_audio"];
        let mime = match nested["format"]
            .as_str()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("wav") => "audio/wav",
            Some("mp3") => "audio/mpeg",
            _ => return Err(invalid()),
        };
        let data = nested["data"].as_str().ok_or_else(invalid)?;
        if data.len() > INLINE {
            return Err(invalid());
        }
        *part = serde_json::json!({"type":"input_audio","audio_url":format!("data:{mime};base64,{data}")});
    }
    let url = part["audio_url"]
        .as_str()
        .filter(|s| s.len() <= INLINE)
        .ok_or_else(invalid)?;
    let (mime, data) = url
        .strip_prefix("data:")
        .and_then(|s| s.split_once(";base64,"))
        .ok_or_else(invalid)?;
    if !matches!(
        mime,
        "audio/wav" | "audio/mpeg" | "audio/mp4" | "audio/ogg" | "audio/webm" | "audio/pcm"
    ) || data.is_empty()
    {
        return Err(invalid());
    }
    if mime == "audio/pcm"
        && (part["format"]["type"] != "audio/pcm"
            || !part["format"]["sample_rate"]
                .as_u64()
                .is_some_and(|n| (8000..=48000).contains(&n)))
    {
        return Err(invalid());
    }
    // Count decoded bytes with a bounded scratch buffer, without retaining a second copy.
    let bytes = std::io::copy(
        &mut DecoderReader::new(data.as_bytes(), &STANDARD),
        &mut std::io::sink(),
    )
    .map_err(|_| invalid())?;
    *total += bytes;
    if bytes == 0 || *total > TOTAL || (mime == "audio/pcm" && bytes % 2 != 0) {
        return Err(invalid());
    }
    Ok(converted)
}

/// The Chat translator discards unsupported parts. Reject malformed audio
/// here before a request could succeed (and be billed) without its input.
pub(super) fn validate_chat(body: &Value) -> Result<(), ProxyError> {
    for message in body["messages"].as_array().into_iter().flatten() {
        for part in message["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v["type"] == "input_audio")
        {
            let audio = &part["input_audio"];
            if message["role"] != "user"
                || part.get("audio_url").is_some()
                || part.get("file_id").is_some()
                || !audio["data"].is_string()
                || !audio["format"].is_string()
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

pub(super) fn normalize(body: &mut Value) -> Result<bool, ProxyError> {
    let mut changed = false;
    let mut total = 0;
    if let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) {
        for item in items {
            if item["type"] == "input_audio" {
                return Err(invalid());
            }
            let Some(field) = openai_media::parts(item) else {
                continue;
            };
            let allowed = field == "output" || item["role"] == "user";
            if let Some(parts) = item.get_mut(field).and_then(Value::as_array_mut) {
                for part in parts.iter_mut().filter(|p| p["type"] == "input_audio") {
                    if !allowed {
                        return Err(invalid());
                    }
                    changed |= convert(part, &mut total)?;
                }
            }
        }
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn typed_audio_is_idempotent_and_preserves_order() {
        let nested = json!({"type":"input_audio","input_audio":{"data":"AQI=","format":"mp3"}});
        let mut body = json!({"input":[{"role":"user","content":[{"type":"input_text","text":"ok"},nested]},
            {"type":"custom_tool_call_output","output":[nested]},{"type":"function_call","arguments":nested}]});
        assert!(normalize(&mut body).unwrap());
        assert_eq!(
            body["input"][0]["content"][1]["audio_url"],
            "data:audio/mpeg;base64,AQI="
        );
        assert_eq!(
            body["input"][1]["output"][0],
            body["input"][0]["content"][1]
        );
        assert_eq!(body["input"][2]["arguments"], nested);
        assert!(!normalize(&mut body).unwrap());
    }
    #[test]
    fn invalid_or_unowned_audio_is_rejected() {
        for mut part in [
            json!({"file_id":"file_foreign"}),
            json!({"audio_url":"https://example.com/x"}),
            json!({"audio_url":"data:audio/mpeg;base64,????"}),
            json!({"audio_url":"data:audio/pcm;base64,AQI="}),
            json!({"input_audio":{"data":"AQI=","format":"wav"},"audio_url":"data:audio/wav;base64,AQI="}),
        ] {
            part["type"] = json!("input_audio");
            assert!(normalize(
                &mut json!({"input":[{"type":"function_call_output","output":[part]}]})
            )
            .is_err());
        }
    }
}
