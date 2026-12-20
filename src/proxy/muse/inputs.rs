//! Compare the media carried by the caller with the actual adapter result.
//! Only inspect message parts. Tool schemas, examples and output JSON are data.
use super::{ProxyError, Value};
use sha2::{Digest, Sha256};

#[derive(Default, PartialEq)]
pub(crate) struct Inputs(Vec<(&'static str, [u8; 32])>);

fn unsupported() -> ProxyError {
    ProxyError::bad_request("Muse cannot preserve this input with the selected model and protocol")
}

impl Inputs {
    pub(crate) fn read(body: &[u8]) -> Result<Self, ProxyError> {
        let doc: Value = serde_json::from_slice(body).map_err(|_| unsupported())?;
        let mut parts = Self::default();
        for field in ["messages", "input", "contents"] {
            for message in doc[field].as_array().into_iter().flatten() {
                parts.part(message)?;
                for content in ["content", "parts"] {
                    for part in message[content].as_array().into_iter().flatten() {
                        parts.part(part)?;
                    }
                }
            }
        }
        Ok(parts)
    }
    fn add(&mut self, kind: &'static str, value: &Value) -> Result<(), ProxyError> {
        let s = value
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(unsupported)?;
        if self.0.len() >= 1024 {
            return Err(unsupported());
        }
        self.0.push((kind, Sha256::digest(s.as_bytes()).into()));
        Ok(())
    }
    fn part(&mut self, part: &Value) -> Result<(), ProxyError> {
        let inline = part.get("inlineData").or_else(|| part.get("inline_data"));
        if let Some(source) =
            inline.or_else(|| (part["type"] == "image").then_some(&part["source"]))
        {
            if source["type"] == "url" {
                return self.add("image", &source["url"]);
            }
            let mime = ["media_type", "mimeType", "mime_type"]
                .iter()
                .find_map(|k| source[*k].as_str())
                .ok_or_else(unsupported)?;
            if !mime.starts_with("image/") {
                return Err(unsupported());
            }
            let data = source["data"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(unsupported)?;
            return self.add(
                "image",
                &Value::String(format!("data:{mime};base64,{data}")),
            );
        }
        if part
            .get("fileData")
            .or_else(|| part.get("file_data"))
            .is_some()
        {
            return Err(unsupported());
        }
        match part["type"].as_str() {
            Some("image_url" | "input_image") => self.add(
                "image",
                part.pointer("/image_url/url")
                    .or_else(|| part.get("image_url"))
                    .or_else(|| part.get("url"))
                    .ok_or_else(unsupported)?,
            ),
            Some("input_audio") => {
                let audio = &part["input_audio"];
                if audio["format"].as_str().is_none_or(str::is_empty) {
                    return Err(unsupported());
                }
                self.add("audio", &audio["data"])?;
                self.add("audio", &audio["format"])
            }
            Some("input_video") => self.add("video", &part["video_url"]),
            Some(
                "audio" | "audio_url" | "video" | "video_url" | "file" | "input_file" | "document",
            ) => Err(unsupported()),
            _ => Ok(()),
        }
    }
    pub(crate) fn check(&self, body: &[u8], model: &str, web: bool) -> Result<(), ProxyError> {
        if !crate::domain::muse::valid_model_id(model) {
            return Err(ProxyError::bad_request("Invalid Muse model"));
        }
        if web && model != "muse-chat" {
            return Err(ProxyError::bad_request("Muse Web chat requires muse-chat"));
        }
        if self.0.iter().any(|(kind, _)| {
            if web {
                *kind != "image"
            } else {
                !crate::domain::muse::code_model(model).is_some_and(|m| m.inputs.contains(kind))
            }
        }) || (!self.0.is_empty() && self != &Self::read(body)?)
        {
            return Err(unsupported());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn muse_media_rejects_lossy_transforms_and_unsupported_models() {
        for part in [
            json!({"type":"input_audio","input_audio":{"format":"wav","data":"YQ=="}}),
            json!({"type":"input_video","video_url":"https://example.invalid/v"}),
        ] {
            let body =
                serde_json::to_vec(&json!({"input":[{"role":"user","content":[part]}]})).unwrap();
            let input = Inputs::read(&body).unwrap();
            assert!(input.check(&body, "muse-wonder-1.0", false).is_ok());
            assert!(input.check(&body, "muse-spark-1.3", false).is_err());
            assert!(input
                .check(br#"{"input":"text"}"#, "muse-wonder-1.0", false)
                .is_err());
        }
        let doc =
            br#"{"messages":[{"content":[{"type":"video_url","video_url":{"url":"ignored"}}]}]}"#;
        assert!(Inputs::read(doc).is_err());
        assert!(Inputs::read(br#"{"input":"text"}"#)
            .unwrap()
            .check(b"{}", "custom-model", false)
            .is_ok());
    }
}
