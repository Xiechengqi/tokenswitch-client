//! An image declaration alone cannot enable forwarding. The only exception is
//! a server-generated, two-image diagnostic scoped to its own forwarding task.
use super::{base_model_id, catalog::ZenAdmission, CatalogEndpoint, WIRE_PROFILE};
use crate::proxy::{remote_image, ProxyError};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Mutex;

const MAX_PNG: usize = remote_image::MAX_IMAGE_BYTES;
const TTL: i64 = 600_000;
const PREFIX: &str = "data:image/png;base64,";
const LIMIT: usize = 4;

struct Receipt {
    model: String,
    endpoint: CatalogEndpoint,
    profile: &'static str,
    at: i64,
}
// A receipt requires BOTH a tool result and an ordinary PNG from the same turn.
static VERIFIED: Mutex<Vec<Receipt>> = Mutex::new(Vec::new());

pub(super) fn expires(model: &str, endpoint: CatalogEndpoint) -> Option<i64> {
    let now = super::now_ms();
    VERIFIED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|r| {
            r.model == base_model_id(model)
                && r.endpoint == endpoint
                && r.profile == WIRE_PROFILE
                && (0..TTL).contains(&(now - r.at))
        })
        .map(|r| r.at + TTL)
}

pub(super) fn retain_current(mut valid: impl FnMut(&str, CatalogEndpoint) -> bool) {
    VERIFIED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|r| valid(&r.model, r.endpoint));
}

pub(super) fn invalidate() {
    VERIFIED.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Permit {
    model: String,
    hashes: Vec<[u8; 32]>,
}
tokio::task_local! { static SYNTHETIC: Permit; }

impl Permit {
    pub(crate) async fn scope<T>(self, call: impl std::future::Future<Output = T>) -> T {
        SYNTHETIC.scope(self, call).await
    }
}

pub(crate) struct Challenge {
    pub body: Value,
    pub permit: Permit,
    answer: String,
}

fn invalid() -> ProxyError {
    ProxyError::bad_request(
        "OpenCode Zen media input requires a verified model and bounded inline PNG images",
    )
}

fn strip() -> Result<(String, String), ProxyError> {
    use image::{codecs::png::PngEncoder, ImageEncoder};
    let palette = [
        (b'R', [255u8, 0, 0]),
        (b'G', [0, 180, 0]),
        (b'B', [0, 0, 255]),
        (b'Y', [255, 255, 0]),
    ];
    let seed = uuid::Uuid::new_v4();
    let bands: Vec<_> = seed.as_bytes()[..6]
        .iter()
        .map(|b| palette[usize::from(b % 4)])
        .collect();
    let pixels = image::RgbImage::from_fn(384, 96, |x, _| {
        image::Rgb(if x % 64 < 4 {
            [255; 3]
        } else {
            bands[(x / 64) as usize].1
        })
    });
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&pixels, 384, 96, image::ExtendedColorType::Rgb8)
        .map_err(|_| invalid())?;
    Ok((
        STANDARD.encode(png),
        bands.iter().map(|b| char::from(b.0)).collect(),
    ))
}

impl Challenge {
    pub(crate) fn new(model: &str, claude: bool) -> Result<Self, ProxyError> {
        let (first, a) = strip()?;
        let (second, b) = strip()?;
        let prompt = concat!(
            "Read the six colored bars in each of two images from left to right. ",
            "Use R red, G green, B blue, Y yellow. Ignore white separators. ",
            "Return only the twelve letters, tool image first and user image second."
        );
        let body = if claude {
            let part = |s: &str| json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":s}});
            json!({"model":model,"stream":false,"max_tokens":512,
                "messages":[{"role":"user","content":"Get the first image."},
                {"role":"assistant","content":[{"type":"tool_use","id":"c1","name":"get_palette","input":{}}]},
                {"role":"user","content":[{"type":"tool_result","tool_use_id":"c1","content":[part(&first)]}]},
                {"role":"user","content":[part(&second),{"type":"text","text":prompt}]}]})
        } else {
            let part = |s: &str| json!({"type":"input_image","image_url":format!("{PREFIX}{s}")});
            json!({"model":model,"stream":false,"store":false,"max_output_tokens":512,
                "input":[{"role":"user","content":"Get the first image."},
                {"type":"function_call","call_id":"c1","name":"get_palette","arguments":"{}"},
                {"type":"function_call_output","call_id":"c1","output":[part(&first)]},
                {"role":"user","content":[part(&second),{"type":"input_text","text":prompt}]}]})
        };
        let hashes = vec![
            Sha256::digest(first.as_bytes()).into(),
            Sha256::digest(second.as_bytes()).into(),
        ];
        Ok(Self {
            body,
            permit: Permit {
                model: base_model_id(model).to_owned(),
                hashes,
            },
            answer: format!("{a}{b}"),
        })
    }

    pub(crate) fn verify(
        self,
        reply: &str,
        proof: super::evidence::ProbeOutput,
    ) -> Result<(), ProxyError> {
        if !proof.complete
            || !proof.text
            || proof.tool
            || !reply.trim().eq_ignore_ascii_case(&self.answer)
        {
            return Err(ProxyError::bad_gateway(
                "OpenCode Zen did not identify both diagnostic images",
            ));
        }
        if proof.public {
            let mut rows = VERIFIED.lock().unwrap_or_else(|e| e.into_inner());
            // A refresh may have invalidated the admitted model while the
            // upstream was still answering. Never republish a late receipt.
            if !super::catalog::current_png_target(
                &self.permit.model,
                proof.endpoint,
                proof.catalog_at_ms,
            ) {
                return Err(super::catalog_unavailable());
            }
            let now = super::now_ms();
            rows.retain(|r| (0..TTL).contains(&(now - r.at)) && r.model != self.permit.model);
            if rows.len() >= 128 {
                rows.remove(0);
            }
            rows.push(Receipt {
                model: self.permit.model,
                endpoint: proof.endpoint,
                profile: WIRE_PROFILE,
                at: now,
            });
        }
        Ok(())
    }
}

/// Chat tool messages carry text. Move explicit images as a labelled user
/// message after the entire parallel group, preserving all call identifiers.
pub(super) fn lift_chat_results(v: &mut Value) -> Result<(), ProxyError> {
    use crate::proxy::tool_media::{
        flush_chat_media, media_part, queue_chat_media, TOOL_MEDIA_MOVED_MARKER,
    };
    let Some(messages) = v.get_mut("messages").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let mut pending = Vec::new();
    for mut message in std::mem::take(messages) {
        if message["role"] != "tool" {
            flush_chat_media(messages, &mut pending);
        } else if message["content"]
            .as_array()
            .is_some_and(|a| a.iter().any(|p| p["type"] == "image_url"))
        {
            let id = message["tool_call_id"].as_str().ok_or_else(invalid)?;
            let mut media = Vec::new();
            let mut text = Vec::new();
            for part in message["content"].as_array().ok_or_else(invalid)? {
                match part["type"].as_str() {
                    Some("text") => text.push(part["text"].as_str().ok_or_else(invalid)?),
                    Some("image_url") => {
                        media.push(media_part(part).ok_or_else(invalid)?);
                        text.push(TOOL_MEDIA_MOVED_MARKER);
                    }
                    _ => return Err(invalid()),
                }
            }
            queue_chat_media(&mut pending, id, &media);
            message["content"] = Value::String(text.join("\n"));
        }
        messages.push(message);
    }
    flush_chat_media(messages, &mut pending);
    Ok(())
}

#[derive(Default)]
pub(in crate::proxy) struct Images(Vec<[u8; 32]>);
impl Images {
    fn image(&mut self, part: &Value) -> Result<(), ProxyError> {
        let only = |value: &Value, keys: &[&str]| {
            value
                .as_object()
                .is_some_and(|m| m.keys().all(|k| keys.contains(&k.as_str())))
        };
        let shape = match part["type"].as_str() {
            Some("image") => {
                only(part, &["type", "source", "cache_control"])
                    && only(&part["source"], &["type", "media_type", "data"])
            }
            Some("image_url") => {
                only(part, &["type", "image_url"]) && only(&part["image_url"], &["url", "detail"])
            }
            Some("input_image") => only(part, &["type", "image_url", "detail"]),
            _ => false,
        };
        if self.0.len() >= LIMIT
            || !shape
            || part
                .get("detail")
                .or_else(|| part.pointer("/image_url/detail"))
                .is_some_and(|v| v != "auto" && !v.is_null())
        {
            return Err(invalid());
        }
        let data = match part["type"].as_str() {
            Some("image")
                if part["source"]["type"] == "base64"
                    && part["source"]["media_type"] == "image/png" =>
            {
                part["source"]["data"].as_str()
            }
            Some("input_image") => part["image_url"]
                .as_str()
                .and_then(|s| s.strip_prefix(PREFIX)),
            Some("image_url") => part["image_url"]["url"]
                .as_str()
                .and_then(|s| s.strip_prefix(PREFIX)),
            _ => None,
        }
        .ok_or_else(invalid)?;
        if data.len() > MAX_PNG.div_ceil(3) * 4 {
            return Err(invalid());
        }
        let bytes = STANDARD.decode(data).map_err(|_| invalid())?;
        remote_image::validate_image_bytes(&bytes, Some("image/png"), MAX_PNG)
            .map_err(|_| invalid())?;
        let size = imagesize::blob_size(&bytes).map_err(|_| invalid())?;
        if !(1..=4096).contains(&size.width)
            || !(1..=4096).contains(&size.height)
            || size.width * size.height > 8_388_608
            || !bytes.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82")
        {
            return Err(invalid());
        }
        self.0.push(Sha256::digest(data.as_bytes()).into());
        Ok(())
    }

    fn visit(&mut self, v: &Value, allow: bool) -> Result<(), ProxyError> {
        if let Some(items) = v.as_array() {
            for item in items {
                self.visit(item, allow)?;
            }
        } else if v.is_object() {
            let role = v["role"].as_str();
            let allowed = role.map_or(allow, |r| matches!(r, "user" | "tool"));
            match v["type"].as_str() {
                Some("function_call" | "tool_use" | "custom_tool_call" | "tool_search_call") => {
                    if v.get("content").is_some() || v.get("messages").is_some() {
                        return Err(invalid());
                    }
                    return Ok(());
                }
                Some("image" | "input_image" | "image_url") if allowed => return self.image(v),
                Some(
                    "image" | "input_image" | "image_url" | "audio" | "input_audio" | "file"
                    | "input_file" | "document" | "video" | "input_video" | "image_file"
                    | "output_image",
                ) => return Err(invalid()),
                Some("function_call_output" | "custom_tool_call_output") => {
                    self.visit(&v["output"], true)?
                }
                Some("tool_search_output") => self.visit(&v["output"], false)?,
                _ => {}
            }
            for key in ["messages", "input", "content", "system"] {
                if let Some(n) = v.get(key) {
                    self.visit(n, allowed && key == "content")?
                }
            }
        }
        Ok(())
    }

    pub(super) fn scan(v: &Value) -> Result<Self, ProxyError> {
        let mut result = Self::default();
        result.visit(v, false)?;
        Ok(result)
    }

    pub(in crate::proxy) fn authorize(
        &self,
        model: &str,
        admitted: Option<&ZenAdmission>,
    ) -> Result<(), ProxyError> {
        if self.0.is_empty() {
            return Ok(());
        }
        let a = admitted.ok_or_else(invalid)?;
        if a.stale {
            return Err(super::catalog_unavailable());
        }
        let synthetic = SYNTHETIC
            .try_with(|p| p.model == base_model_id(model) && self.0 == p.hashes)
            .unwrap_or(false);
        if !a.capabilities.png_input || (!synthetic && expires(model, a.endpoint).is_none()) {
            return Err(invalid());
        }
        Ok(())
    }
    pub(super) fn verify_bridge(&self, body: &Value) -> Result<(), ProxyError> {
        if self.0 != Self::scan(body)?.0 {
            return Err(invalid());
        }
        Ok(())
    }
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::{
        opencode_zen::{evidence::ProbeOutput, prepare_for_model},
        ProxyRoute,
    };
    fn admission(endpoint: CatalogEndpoint) -> ZenAdmission {
        ZenAdmission {
            endpoint,
            stale: false,
            capabilities: super::super::catalog::ZenModelCapabilities {
                png_input: true,
                input_modalities: vec!["text".into(), "image".into()],
                ..Default::default()
            },
            context_window: None,
            max_output_tokens: None,
        }
    }
    #[tokio::test]
    async fn zen_image_permit_is_limited_to_both_challenges_and_mapped_wires() {
        let model = "png-challenge-free";
        for claude in [true, false] {
            let c = Challenge::new(model, claude).unwrap();
            let source = Images::scan(&c.body).unwrap();
            assert_eq!(source.0, c.permit.hashes);
            let route = if claude {
                ProxyRoute::ClaudeMessages
            } else {
                ProxyRoute::CodexResponses
            };
            for endpoint in [
                CatalogEndpoint::Chat,
                CatalogEndpoint::Messages,
                CatalogEndpoint::Responses,
            ] {
                let mut a = admission(endpoint);
                assert!(prepare_for_model(&c.body, route, &a, None).is_err());
                c.permit
                    .clone()
                    .scope(async {
                        let prepared = prepare_for_model(&c.body, route, &a, None)
                            .unwrap_or_else(|e| panic!("{route:?} {endpoint:?} {e}"));
                        let sent: Value = serde_json::from_slice(&prepared.body).unwrap();
                        source.verify_bridge(&sent).unwrap();
                        assert!(Images(vec![source.0[0]])
                            .authorize(model, Some(&a))
                            .is_err());
                        assert!(source.authorize("other-free", Some(&a)).is_err());
                        a.stale = true;
                        assert_eq!(
                            source
                                .authorize(model, Some(&a))
                                .unwrap_err()
                                .status
                                .as_u16(),
                            503
                        );
                        a.stale = false;
                        a.capabilities.png_input = false;
                        assert!(source.authorize(model, Some(&a)).is_err());
                    })
                    .await;
            }
        }
    }
    #[tokio::test]
    async fn zen_png_proof_requires_both_images_and_expires_on_endpoint_or_time_change() {
        let _lock = super::super::CATALOG_TEST_LOCK.lock().await;
        let model = "png-receipt-free";
        let listing = json!([{
            "id":model,"cost":{"input":0,"output":0},
            "api":{"chat-completions":{"base_url":"https://opencode.ai/inference/openai/v1"}},
            "modalities":{"input":["text","image/png"]}
        }]);
        super::super::catalog::store_catalog_payload(&listing);
        let proof = ProbeOutput {
            catalog_at_ms: super::super::catalog::catalog_fetched_at_ms().unwrap(),
            endpoint: CatalogEndpoint::Chat,
            public: true,
            text: true,
            tool: false,
            complete: true,
        };
        let c = Challenge::new(model, false).unwrap();
        assert!(c.verify("wrong", proof).is_err());
        assert!(expires(model, proof.endpoint).is_none());
        let c = Challenge::new(model, false).unwrap();
        let answer = c.answer.clone();
        c.verify(&answer, proof).unwrap();
        assert!(expires(model, proof.endpoint).is_some());
        assert!(expires(model, CatalogEndpoint::LegacyChat).is_none());
        assert!(expires("other-free", proof.endpoint).is_none());
        let (data, _) = strip().unwrap();
        let request = json!({"model":model,"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":format!("{PREFIX}{data}")}}]}]});
        prepare_for_model(
            &request,
            ProxyRoute::CodexChatCompletions,
            &admission(proof.endpoint),
            None,
        )
        .unwrap();
        VERIFIED
            .lock()
            .unwrap()
            .iter_mut()
            .find(|r| r.model == model)
            .unwrap()
            .at -= TTL;
        assert!(expires(model, proof.endpoint).is_none());
        invalidate();
        let c = Challenge::new(model, false).unwrap();
        let answer = c.answer.clone();
        super::super::catalog::store_stale_catalog_payload(&listing);
        assert!(c.verify(&answer, proof).is_err());
        assert!(expires(model, proof.endpoint).is_none());
        super::super::catalog::clear_catalog();
    }
    #[test]
    fn zen_chat_images_follow_the_entire_tool_group_with_call_ids() {
        let (data, _) = strip().unwrap();
        let body = json!({"model":"chat-free","messages":[
            {"role":"tool","tool_call_id":"c1","content":[{"type":"text","text":"result"},{"type":"image_url","image_url":{"url":format!("{PREFIX}{data}")}}]},
            {"role":"tool","tool_call_id":"c2","content":"second"},
            {"role":"user","content":"follow-up"}]});
        let parts = Images::scan(&body).unwrap();
        let mut converted = body;
        lift_chat_results(&mut converted).unwrap();
        parts.verify_bridge(&converted).unwrap();
        let m = &converted["messages"];
        assert!(m[0]["content"].as_str().unwrap().contains("result"));
        assert_eq!(m[1]["tool_call_id"], "c2");
        assert!(m[2]["content"][0]["text"].as_str().unwrap().contains("c1"));
        assert_eq!(m[3]["content"], "follow-up");
    }
    #[test]
    fn zen_media_rejects_remote_malformed_unsupported_and_excess_parts() {
        for url in [
            "http://127.0.0.1/private",
            "data:image/png;base64,AA==",
            "data:image/jpeg;base64,AA==",
            "file:///etc/config",
        ] {
            let input = json!({"input":[{"role":"user","content":[{"type":"input_image","image_url":url}]}]});
            assert!(Images::scan(&input).is_err())
        }
        let (data, _) = strip().unwrap();
        let image = json!({"type":"input_image","image_url":format!("{PREFIX}{data}")});
        assert!(
            Images::scan(&json!({"input":[{"role":"user","content":vec![image;LIMIT+1]}]}))
                .is_err()
        );
    }
}
