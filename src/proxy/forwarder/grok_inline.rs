//! Only an explicit single image request can become a paid media operation.
//! Never infer intent from prompt text, tool availability or conversation history.
use super::*;

pub(super) fn enabled(execution: &ProviderExecution) -> bool {
    if !execution.driver_is("oauth.grok_responses") {
        return false;
    }
    #[cfg(test)]
    if execution.plan.driver_options.get("testGrokInlineImages") == Some(&Value::Bool(true)) {
        return true;
    }
    std::env::var("TOKENSWITCH_GROK_INLINE_IMAGES").as_deref() == Ok("1")
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Projection {
    chat: bool,
    pub(super) stream: bool,
}

fn prompt(input: &Value, chat: bool) -> Option<&str> {
    if !chat && input.is_string() {
        return input.as_str();
    }
    let item = match input.as_array().map(Vec::as_slice) {
        Some([item]) => item,
        None if !chat && input.is_object() => input,
        _ => return None,
    };
    if item["role"] != "user"
        || !item
            .as_object()?
            .keys()
            .all(|k| matches!(k.as_str(), "type" | "role" | "content"))
        || item.get("type").is_some_and(|t| t != "message")
    {
        return None;
    }
    if let Some(text) = item["content"].as_str() {
        return Some(text);
    }
    let [block] = item["content"].as_array()?.as_slice() else {
        return None;
    };
    if block.as_object()?.len() != 2
        || !matches!(block["type"].as_str(), Some("text" | "input_text"))
    {
        return None;
    }
    block["text"].as_str()
}

pub(super) fn prepare(
    route: ProxyRoute,
    body: &Bytes,
    budget: Option<&RequestMemoryBudget>,
) -> Result<Option<(Bytes, Projection)>, ProxyError> {
    let chat = match route {
        ProxyRoute::CodexChatCompletions => true,
        ProxyRoute::CodexResponses => false,
        _ => return Ok(None),
    };
    let (value, _memory) = parse_previous_response_working_value(body, budget)?;
    let tools = value["tools"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let choice = &value["tool_choice"];
    let image_choice = choice["type"] == "image_generation";
    let required = choice == "required" && tools.iter().any(|t| t["type"] == "image_generation");
    if !image_choice && !required {
        return Ok(None);
    }
    let invalid = || {
        ProxyError::protocol_incompatible("Inline Grok images require one forced image_generation tool, one text prompt and no history or other controls")
    };
    let [tool] = tools else {
        return Err(invalid());
    };
    let input = if chat { "messages" } else { "input" };
    if tool["type"] != "image_generation"
        || tool.get("action").is_some_and(|a| a != "generate")
        || tool
            .as_object()
            .is_none_or(|m| m.keys().any(|k| !matches!(k.as_str(), "type" | "action")))
        || (image_choice && choice.as_object().is_none_or(|m| m.len() != 1))
        || value.get("store").is_some_and(|s| s != false)
        || value.get("stream").is_some_and(|s| !s.is_boolean())
        || value.as_object().is_none_or(|m| {
            m.keys().any(|k| {
                k != input
                    && !matches!(
                        k.as_str(),
                        "model"
                            | "tools"
                            | "tool_choice"
                            | "stream"
                            | "store"
                            | "metadata"
                            | "client_metadata"
                    )
            })
        })
    {
        return Err(invalid());
    }
    let text = prompt(&value[input], chat)
        .filter(|text| !text.trim().is_empty() && text.len() <= 32 * 1024)
        .ok_or_else(invalid)?;
    let media = json!({"model":"grok-imagine","n":1,"response_format":"b64_json","prompt":text,"stream":false});
    Ok(Some((
        Bytes::from(media.to_string()),
        Projection {
            chat,
            stream: value["stream"] == true,
        },
    )))
}

impl Projection {
    pub(super) fn render(self, value: &Value) -> Option<Vec<u8>> {
        let [item] = value["data"].as_array()?.as_slice() else {
            return None;
        };
        let encoded = item["b64_json"].as_str()?;
        let mime = super::super::grok::results::image_mime(encoded)?;
        let now = crate::infra::time::now_ms() / 1000;
        let id = uuid::Uuid::new_v4().simple().to_string();
        if self.chat {
            let message =
                json!({"role":"assistant","content":format!("data:{mime};base64,{encoded}")});
            let mut response = json!({"id":format!("chatcmpl-{id}"),"model":"grok-imagine","created":now,"object":"chat.completion","choices":[{"index":0,"finish_reason":"stop"}]});
            if !self.stream {
                response["choices"][0]["message"] = message;
                return serde_json::to_vec(&response).ok();
            }
            response["object"] = json!("chat.completion.chunk");
            response["choices"][0]["delta"] = message;
            response["choices"][0]["finish_reason"] = Value::Null;
            let mut wire = format!("data: {response}\n\n");
            response["choices"][0]["delta"] = json!({});
            response["choices"][0]["finish_reason"] = json!("stop");
            wire.push_str(&format!("data: {response}\n\ndata: [DONE]\n\n"));
            return Some(wire.into_bytes());
        }
        let image = json!({"id":format!("ig_{id}"),"type":"image_generation_call","status":"completed","result":encoded});
        let mut response = json!({"id":format!("resp_{id}"),"model":"grok-imagine","object":"response","created_at":now,"store":false,"status":"in_progress","output":[]});
        let mut out = Vec::new();
        if self.stream {
            let created =
                json!({"type":"response.created","sequence_number":0,"response":response});
            out.extend_from_slice(
                format!("event: response.created\ndata: {created}\n\n").as_bytes(),
            );
            let done = json!({"type":"response.output_item.done","sequence_number":1,"output_index":0,"item":image});
            out.extend_from_slice(b"event: response.output_item.done\ndata: ");
            serde_json::to_writer(&mut out, &done).ok()?;
            out.extend_from_slice(b"\n\n");
        }
        response["output"] = Value::Array(vec![image]);
        response["status"] = json!("completed");
        if !self.stream {
            return serde_json::to_vec(&response).ok();
        }
        out.extend_from_slice(b"event: response.completed\ndata: ");
        let mut completed = json!({"type":"response.completed","sequence_number":2});
        completed["response"] = response;
        serde_json::to_writer(&mut out, &completed).ok()?;
        out.extend_from_slice(b"\n\n");
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grok_inline_images_require_explicit_unambiguous_intent() {
        let parse = |req: &Value| {
            prepare(
                ProxyRoute::CodexResponses,
                &Bytes::from(req.to_string()),
                None,
            )
        };
        let mut req = json!({"tools":[{"type":"image_generation"}],"input":"draw a cat"});
        assert!(parse(&req).unwrap().is_none());
        req["tool_choice"] = json!("auto");
        assert!(parse(&req).unwrap().is_none());
        req["tool_choice"] = json!("required");
        let (body, projection) = parse(&req).unwrap().unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body,
            json!({"model":"grok-imagine","n":1,"response_format":"b64_json","prompt":"draw a cat","stream":false})
        );
        assert!(projection
            .render(&json!({"data":[{"b64_json":"aGVsbG8gd29ybGQh"}]}))
            .is_none());
        for extra in [
            json!({"input":[{"role":"user","content":"a"},{"role":"user","content":"b"}]}),
            json!({"tools":[{"type":"image_generation","action":"edit"}]}),
            json!({"tools":[{"type":"image_generation"},{"type":"function","name":"lookup"}]}),
            json!({"instructions":"ignored"}),
            json!({"store":true}),
            json!({"previous_response_id":"resp_x"}),
        ] {
            let mut bad = req.clone();
            bad.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(parse(&bad).is_err());
        }
    }
}
