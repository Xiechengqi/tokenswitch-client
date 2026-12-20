//! Optional stateless HTTP bridge. Only the downstream can resolve a video
//! handle. The upstream receives ordinary local functions and inline images.
use super::{remote_image, ProxyError};
use serde_json::{json, Value};
use std::collections::BTreeSet;

const META: &str = "client_video_metadata";
const READ: &str = "client_video_frames";
const FRAME_LIMIT: usize = 12;
const MAX_BYTES: usize = 16 * 1024 * 1024;
#[derive(Debug)]
pub(super) struct ClientVideo {
    id: String,
    expected: Option<&'static str>,
    duration: Option<f64>,
    remaining: usize,
    invalid: bool,
    issued: Option<String>,
}

fn invalid() -> ProxyError {
    ProxyError::bad_request("Client video requires one local video_id, full history, paired calls and at most 12 inline PNG/JPEG frames without audio")
}
fn handle(v: &Value) -> Result<&str, ProxyError> {
    v.as_str()
        .filter(|id| {
            (1..=128).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        })
        .ok_or_else(invalid)
}
fn interval(
    args: &Value,
    duration: Option<f64>,
    limit: usize,
) -> Result<(f64, f64, f64), ProxyError> {
    let start = args["start_seconds"].as_f64().ok_or_else(invalid)?;
    let end = args["end_seconds"].as_f64().ok_or_else(invalid)?;
    let fps = args["fps"].as_f64().ok_or_else(invalid)?;
    if start < 0.0
        || end <= start
        || end > duration.ok_or_else(invalid)?
        || !(0.01..=60.0).contains(&fps)
        || ((end - start) * fps - 1e-9).ceil() > limit as f64
        || limit == 0
    {
        return Err(invalid());
    }
    Ok((start, end, fps))
}

pub(super) fn requested(body: &Value) -> bool {
    crate::domain::sharing::capability_intent::declared_tools(body)
        .any(|tool| tool["type"] == "video_read")
        || [
            "input_video_reference",
            "video_read_call",
            "video_metadata_call",
            "video_read_call_output",
            "video_metadata_call_output",
        ]
        .iter()
        .any(|kind| crate::domain::usage::openai_media::contains(body, kind))
}

impl ClientVideo {
    pub(super) fn prepare(body: &mut Value, enabled: bool) -> Result<Option<Self>, ProxyError> {
        if !requested(body) {
            return Ok(None);
        }
        if !enabled {
            return Err(ProxyError::bad_request("OAuth client video is disabled"));
        }
        if body["model"] != "gpt-6.3-astra"
            || body["tools"] != json!([{"type":"video_read","execution":"client"}])
            || body["store"] != false
            || (!body["tool_choice"].is_null() && body["tool_choice"] != "auto")
            || [
                "previous_response_id",
                "conversation",
                "prompt",
                "background_options",
                "multi_agent",
                "context_management",
            ]
            .iter()
            .any(|k| !body[*k].is_null())
            || body["background"] == true
        {
            return Err(invalid());
        }
        let mut input = body["input"].take();
        let items = input.as_array_mut().ok_or_else(invalid)?;
        let mut local = None;
        for item in items.iter_mut() {
            if local.is_none()
                && matches!(
                    item["type"].as_str(),
                    Some("video_metadata_call" | "video_read_call")
                )
            {
                return Err(invalid());
            }
            if !matches!(item["type"].as_str(), Some("message") | None) {
                continue;
            }
            let user = item["role"] == "user";
            if !user
                && !matches!(
                    item["role"].as_str(),
                    Some("assistant" | "developer" | "system")
                )
            {
                return Err(invalid());
            }
            if item["content"].is_string() {
                continue;
            }
            for part in item["content"].as_array_mut().ok_or_else(invalid)? {
                match part["type"].as_str() {
                    Some("input_text" | "output_text") if part["text"].is_string() => {}
                    Some("input_video_reference")
                        if user
                            && local.is_none()
                            && part["execution"] == "client"
                            && part.as_object().is_some_and(|o| o.len() == 3) =>
                    {
                        local = Some(handle(&part["video_id"])?.to_owned());
                        *part = json!({"type":"input_text","text":"The user attached a local video. Use the client tools to inspect its metadata and visual frames. Audio is unavailable."});
                    }
                    _ => return Err(invalid()),
                }
            }
        }
        let mut bridge = Self {
            id: local.ok_or_else(invalid)?,
            expected: Some(META),
            duration: None,
            remaining: FRAME_LIMIT,
            invalid: false,
            issued: None,
        };
        let mut wire = Vec::new();
        let mut seen = BTreeSet::new();
        let mut bytes = 0usize;
        let mut history = std::mem::take(items).into_iter();
        while let Some(call) = history.next() {
            let name = match call["type"].as_str() {
                None | Some("message" | "reasoning") => {
                    wire.push(call);
                    continue;
                }
                Some("video_metadata_call") if bridge.expected == Some(META) => META,
                Some("video_read_call") if bridge.expected == Some(READ) => READ,
                _ => return Err(invalid()),
            };
            let id = handle(&call["call_id"])?;
            let mut output = history.next().ok_or_else(invalid)?;
            let expected_output = if name == META {
                "video_metadata_call_output"
            } else {
                "video_read_call_output"
            };
            if !seen.insert(id.to_owned())
                || call["video_id"] != bridge.id
                || call["execution"] != "client"
                || output["execution"] != "client"
                || output["type"] != expected_output
                || output["call_id"] != id
                || output
                    .get("video_id")
                    .is_some_and(|v| v.as_str() != Some(bridge.id.as_str()))
                || !output["file_id"].is_null()
                || !call["file_id"].is_null()
            {
                return Err(invalid());
            }
            let result = &mut output["output"];
            let mut parts = Vec::new();
            let (args, description) = if name == META {
                let duration = result["duration_seconds"]
                    .as_f64()
                    .filter(|v| *v > 0.0 && *v <= 36000.0)
                    .ok_or_else(invalid)?;
                if result.as_object().is_none_or(|v| v.len() != 5)
                    || !result["has_audio"].is_boolean()
                    || ["width", "height", "source_fps"]
                        .iter()
                        .any(|k| !result[*k].as_f64().is_some_and(|n| n > 0.0))
                {
                    return Err(invalid());
                }
                bridge.duration = Some(duration);
                bridge.expected = Some(READ);
                (json!({}), result.to_string())
            } else {
                if call["modalities"] != json!(["frames"])
                    || result.as_object().is_none_or(|v| v.len() != 1)
                {
                    return Err(invalid());
                }
                let args = json!({"start_seconds":call["start_seconds"],"end_seconds":call["end_seconds"],"fps":call["frames"]["fps"]});
                let (start, end, fps) = interval(&args, bridge.duration, bridge.remaining)?;
                let frames = result["frames"]
                    .as_array_mut()
                    .filter(|a| {
                        !a.is_empty()
                            && a.len() <= bridge.remaining
                            && a.len() <= ((end - start) * fps).ceil() as usize
                    })
                    .ok_or_else(invalid)?;
                let mut last = -1.0;
                for frame in &mut *frames {
                    let at = frame["timestamp_seconds"]
                        .as_f64()
                        .filter(|t| *t > last && *t >= start && *t < end)
                        .ok_or_else(invalid)?;
                    last = at;
                    let url = frame["image_url"].take();
                    let uri = url
                        .as_str()
                        .filter(|s| {
                            s.starts_with("data:image/png;base64,")
                                || s.starts_with("data:image/jpeg;base64,")
                        })
                        .ok_or_else(invalid)?;
                    bytes += remote_image::decode_image_data_uri(uri, MAX_BYTES - bytes)?
                        .data
                        .len();
                    parts
                        .push(json!({"type":"input_text","text":format!("Video frame at {at} s")}));
                    parts.push(json!({"type":"input_image","image_url":url}));
                }
                bridge.remaining -= frames.len();
                bridge.expected = None;
                (args, format!("{} sampled frames follow.", frames.len()))
            };
            wire.push(json!({"type":"function_call","name":name,"arguments":args.to_string(),"call_id":id}));
            wire.push(json!({"type":"function_call_output","call_id":id,"output":description}));
            if !parts.is_empty() {
                wire.push(json!({"type":"message","role":"user","content":parts}));
            }
        }
        body["input"] = Value::Array(wire);
        body["parallel_tool_calls"] = json!(false);
        body["tools"] = json!([
            {"type":"function","name":META,"description":"Read local video duration, dimensions and frame rate.","strict":true,"parameters":{"type":"object","properties":{},"additionalProperties":false}},
            {"type":"function","name":READ,"description":format!("Sample at most {} visual frames in the selected interval.",bridge.remaining),"strict":true,
                "parameters":{"type":"object","properties":{"start_seconds":{"type":"number"},"end_seconds":{"type":"number"},"fps":{"type":"number"}},"required":["start_seconds","end_seconds","fps"],"additionalProperties":false}}
        ]);
        if let Some(name) = bridge.expected {
            body["tool_choice"] = json!({"type":"function","name":name});
        } else {
            body["tool_choice"] = json!("none");
        }
        Ok(Some(bridge))
    }

    fn project_call(&mut self, item: &mut Value, added: bool) -> Result<(), ProxyError> {
        if item["type"] != "function_call" {
            return Ok(());
        }
        if self.invalid {
            return Err(invalid());
        }
        let id = handle(&item["call_id"])?;
        let name = self.expected.ok_or_else(invalid)?;
        if item["name"] != name
            || self
                .issued
                .as_deref()
                .is_some_and(|previous| previous != id)
        {
            return Err(invalid());
        }
        self.issued = Some(id.to_string());
        let mut out = json!({"type":if name==META{"video_metadata_call"}else{"video_read_call"},"id":format!("{}_{id}",if name==META{"vmc"}else{"vrc"}),"call_id":id,"video_id":self.id,"execution":"client"});
        if !added {
            let args: Value = serde_json::from_str(item["arguments"].as_str().ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
            if name == READ {
                if args.as_object().is_none_or(|o| o.len() != 3) {
                    return Err(invalid());
                }
                let (start, end, fps) = interval(&args, self.duration, self.remaining)?;
                out["start_seconds"] = json!(start);
                out["end_seconds"] = json!(end);
                out["frames"] = json!({"fps":fps});
                out["modalities"] = json!(["frames"]);
            } else if args != json!({}) {
                return Err(invalid());
            }
        }
        if name == READ {
            out["status"] = json!(if added { "in_progress" } else { "completed" });
        }
        *item = out;
        Ok(())
    }

    pub(super) fn project_document(&mut self, doc: &mut Value) {
        if doc.get("tools").is_some() {
            doc["tools"] = json!([{"type":"video_read","execution":"client"}]);
        }
        if doc.get("tool_choice").is_some() {
            doc["tool_choice"] = json!("auto");
        }
        if let Some(items) = doc.get_mut("output").and_then(Value::as_array_mut) {
            let mut calls = 0;
            for item in items {
                if item["type"] == "function_call" {
                    calls += 1;
                }
                if calls > 1 || self.project_call(item, false).is_err() {
                    self.invalid = true;
                }
            }
        }
        if self.invalid && (doc["status"] == "in_progress" || doc["status"] == "queued") {
            doc["output"] = json!([]);
            return;
        }
        if self.invalid {
            doc["output"] = json!([]);
            if doc["status"] != "failed" {
                doc["status"] = json!("failed");
                doc["error"] = json!({"code":"invalid_video_tool_call","message":"Invalid upstream client video call"});
            }
        }
    }
    pub(super) fn project_event(&mut self, event: &mut Value) -> bool {
        match event["type"].as_str() {
            Some(
                "response.function_call_arguments.delta" | "response.function_call_arguments.done",
            ) => return false,
            Some("response.output_item.added" | "response.output_item.done") => {
                let added = event["type"] == "response.output_item.added";
                if self.project_call(&mut event["item"], added).is_err() {
                    self.invalid = true;
                    return false;
                }
            }
            _ => {}
        }
        if let Some(doc) = event.get_mut("response").filter(|v| v.is_object()) {
            self.project_document(doc);
            if doc["status"] == "failed" {
                event["type"] = json!("response.failed");
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request() -> Value {
        json!({"model":"gpt-6.3-astra","tools":[{"type":"video_read","execution":"client"}],"store":false,"input":[{"role":"user","content":[{"type":"input_video_reference","video_id":"vid_A","execution":"client"}]}]})
    }
    #[test]
    fn codex_local_video_client_only_and_intervals_are_bounded() {
        assert!(ClientVideo::prepare(&mut request(), false).is_err());
        let mut raw = request();
        let mut first = ClientVideo::prepare(&mut raw, true).unwrap().unwrap();
        assert!(!raw.to_string().contains("vid_A"));
        let mut item = json!({"type":"function_call","name":META,"arguments":"{}","call_id":"c1"});
        first.project_call(&mut item, false).unwrap();
        assert_eq!(item["type"], "video_metadata_call");
        let mut next = request();
        next["input"].as_array_mut().unwrap().extend([item,json!({"type":"video_metadata_call_output","execution":"client","call_id":"c1","output":{"width":10,"height":20,"duration_seconds":30,"source_fps":24,"has_audio":true}})]);
        let mut second = ClientVideo::prepare(&mut next.clone(), true)
            .unwrap()
            .unwrap();
        let mut result = json!({"type":"response.completed","response":{"status":"completed","usage":{"total_tokens":31},"output":[{"type":"function_call","name":READ,"call_id":"c2","arguments":r#"{"start_seconds":0,"end_seconds":12,"fps":1}"#}]}});
        assert!(second.project_event(&mut result));
        let read = result["response"]["output"][0].clone();
        assert_eq!(read["type"], "video_read_call");
        assert!(interval(
            &json!({"start_seconds":0,"end_seconds":13,"fps":1}),
            Some(30.0),
            12
        )
        .is_err());
        let mut output = json!({"type":"video_read_call_output","call_id":"c2","execution":"client","output":{"frames":[{"timestamp_seconds":0,"image_url":"https://example.invalid/video.png"}]}});
        next["input"].as_array_mut().unwrap().push(read);
        next["input"].as_array_mut().unwrap().push(output.clone());
        assert!(ClientVideo::prepare(&mut next.clone(), true).is_err());
        output["output"]["frames"][0]["image_url"]=json!("data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=");
        next["input"][4] = output;
        ClientVideo::prepare(&mut next, true).unwrap();
        assert_eq!(next["input"][5]["content"][1]["type"], "input_image");
    }
    #[test]
    fn codex_video_sse_filters_function_arguments_and_preserves_terminal_usage() {
        use crate::proxy::{
            response_semantics::ResponsesSseInspector,
            responses_transport::encode_canonical_json_sse,
        };
        for valid in [false, true] {
            let mut inspector = ResponsesSseInspector::default();
            inspector.client_video = ClientVideo::prepare(&mut request(), true).unwrap();
            let call = json!({"type":"function_call","call_id":"c1","name":META,"arguments": if valid {"{}"} else {"invalid"}});
            let mut wire = Vec::new();
            for event in [
                json!({"type":"response.created","response":{"id":"resp_test","tools":[{"name":META}],"tool_choice":{"name":META}}}),
                json!({"type":"response.output_item.added","item":call}),
                json!({"type":"response.function_call_arguments.delta","delta":"hidden"}),
                json!({"type":"response.output_item.done","item":call}),
                json!({"type":"response.completed","response":{"id":"resp_test","status":"completed","output":[call],"usage":{"total_tokens":153}}}),
            ] {
                for bytes in encode_canonical_json_sse(event["type"].as_str(), &event).chunks(11) {
                    wire.extend_from_slice(&inspector.push_normalized(bytes).unwrap().normalized);
                }
            }
            let wire = String::from_utf8(wire).unwrap();
            assert!(wire.contains("153") && wire.contains("video_metadata_call"));
            assert!(
                !wire.contains(META) && !wire.contains("hidden") && !wire.contains("function_call")
            );
            assert_eq!(wire.contains("response.completed"), valid);
            assert_eq!(wire.contains("invalid_video_tool_call"), !valid);
        }
    }
    #[test]
    fn codex_video_rejects_other_tools_storage_parent_remote_execution_and_paths() {
        for (key, bad) in [
            ("store", json!(true)),
            ("previous_response_id", json!("resp_other")),
            ("tools", json!([{"type":"video_read","execution":"server"}])),
        ] {
            let mut v = request();
            v[key] = bad;
            assert!(ClientVideo::prepare(&mut v, true).is_err());
        }
        let mut early = request();
        early["input"].as_array_mut().unwrap().insert(0,json!({"type":"video_metadata_call","call_id":"c1","execution":"client","video_id":"vid_A"}));
        assert!(ClientVideo::prepare(&mut early, true).is_err());
        let mut v = request();
        v["input"][0]["content"][0]["video_id"] = json!("../secret");
        assert!(ClientVideo::prepare(&mut v, true).is_err());
    }
}
