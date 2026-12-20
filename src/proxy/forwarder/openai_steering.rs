//! One outstanding, text-only steer per physical stream. Admission precedes
//! the write. Only an upstream-created successor may consume that admission.
use super::*;

fn text(input: &Value) -> bool {
    let nonempty = |s: &Value| s.as_str().is_some_and(|s| !s.trim().is_empty());
    nonempty(input)
        || input.as_array().is_some_and(|a| {
            !a.is_empty()
                && a.iter().all(|m| {
                    m["role"] == "user"
                        && m.get("type").is_none_or(|v| v == "message")
                        && m.as_object().is_some_and(|o| {
                            o.keys()
                                .all(|k| matches!(k.as_str(), "type" | "role" | "content"))
                        })
                        && (nonempty(&m["content"])
                            || m["content"].as_array().is_some_and(|parts| {
                                !parts.is_empty()
                                    && parts.iter().all(|p| {
                                        p["type"] == "input_text"
                                            && nonempty(&p["text"])
                                            && p.as_object().is_some_and(|o| o.len() == 2)
                                    })
                            }))
                })
        })
}

pub(super) fn supported(body: &Value) -> bool {
    body["model"].as_str().is_some_and(|m| {
        m.starts_with("gpt-6") && crate::proxy::codex_models::openai_api::lookup(m).is_some()
    }) && body
        .get("tools")
        .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
        && [
            "multi_agent",
            "context_management",
            "previous_response_id",
            "conversation",
            "prompt",
            "tool_choice",
        ]
        .iter()
        .all(|k| body[*k].is_null())
        && body["generate"] != false
        && body["background"] != true
        && (text(&body["input"])
            || body["input"].as_array().is_some_and(|a| {
                !a.is_empty()
                    && a.iter().all(|m| {
                        matches!(
                            m["role"].as_str(),
                            Some("system" | "developer" | "assistant" | "user")
                        ) && m.get("type").is_none_or(|v| v == "message")
                            && (m["content"].is_string()
                                || m["content"].as_array().is_some_and(|p| {
                                    p.iter().all(|v| {
                                        matches!(
                                            v["type"].as_str(),
                                            Some("input_text" | "output_text")
                                        ) && v["text"].is_string()
                                    })
                                }))
                    })
            }))
}

pub(super) fn incoming(message: &AxumWsMessage) -> Option<Value> {
    let data = match message {
        AxumWsMessage::Text(t) => t.as_bytes(),
        AxumWsMessage::Binary(b) => b.as_slice(),
        _ => return None,
    };
    // Skip decoding ordinary (potentially very large) create frames. Escaped
    // JSON keys and type values still go through the regular parser.
    if !data.contains(&b'\\') && !data.windows(14).any(|s| s == b"response.steer") {
        return None;
    }
    let v: Value = serde_json::from_slice(data).ok()?;
    (v["type"] == "response.steer").then_some(v)
}

pub(super) fn legacy(frame: &Value) -> bool {
    frame["input"].as_array().is_some_and(|a| {
        a.len() == 1
            && a[0]["type"] == "function_call_output"
            && a[0]["call_id"].is_string()
            && a[0]["output"].is_string()
            && a[0].as_object().is_some_and(|o| o.len() == 3)
    }) && frame.as_object().is_some_and(|o| o.len() == 3)
        && frame["previous_response_id"].is_string()
}

pub(super) struct Pending {
    pub parent: String,
    pub accepted: bool,
    pub turn: Box<ResponsesWebsocketUsageTurn>,
}
impl Pending {
    pub async fn reject(mut self) {
        if let Some(guard) = &self.turn.value_attempt {
            guard.mark_upstream_error();
        }
        self.turn
            .finish(
                400,
                "rejected",
                Some("Steering rejected before successor generation".into()),
            )
            .await;
    }
}

pub(super) fn validate(frame: &Value, id: Option<&str>, body: &Value) -> bool {
    frame["previous_response_id"]
        .as_str()
        .is_some_and(|p| Some(p) == id)
        && frame.as_object().is_some_and(|o| o.len() == 3)
        && text(&frame["input"])
        && supported(body)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn admit(
    state: &ServerState,
    execution: &ProviderExecution,
    mode: ResponsesWebsocketMode,
    headers: &[(String, String)],
    parent: &ResponsesWebsocketUsageTurn,
    body: &Value,
    id: &str,
    len: usize,
) -> Result<Pending, ProxyError> {
    ensure_responses_websocket_turn_allowed(
        state,
        execution,
        mode,
        Some(authorization_from_owned_headers(headers).unwrap_or("")),
    )
    .await?;
    ensure_share_model_available(
        state,
        execution,
        parent.request_context.share_id.as_deref(),
        body["model"].as_str(),
    )
    .await?;
    let mut ctx = parent.request_context.clone();
    ctx.request_id = Some(parent.request_id.clone());
    ctx.quota_attribution = None;
    ctx.attempt_count = None;
    let mut turn = Box::new(
        ResponsesWebsocketUsageTurn::start(
            state,
            &execution.runtime_stored_view(),
            codex_websocket_model_metadata(body, body),
            ctx,
            &parent.connection_id,
            Some(&execution.plan.runtime_fingerprint),
        )
        .await?,
    );
    if let Err(error) = turn.admit_generation(body, len).await {
        turn.finish(
            error.status.as_u16(),
            "rejected",
            Some("Steering admission rejected".into()),
        )
        .await;
        return Err(error);
    }
    Ok(Pending {
        parent: id.into(),
        accepted: false,
        turn,
    })
}

pub(super) fn acknowledgement(frame: &Value) -> Option<bool> {
    let accepted = match frame["type"].as_str()? {
        "response.steer.accepted" => true,
        "response.steer.failed" => false,
        _ => return None,
    };
    let outer = frame.get("previous_response_id");
    let inner = frame["steer"].get("previous_response_id");
    if outer.zip(inner).is_some_and(|(a, b)| a != b)
        || outer
            .or(inner)
            .is_some_and(|v| v.as_str().is_none_or(str::is_empty))
        || !frame.as_object()?.keys().all(|k| {
            matches!(
                k.as_str(),
                "type"
                    | "sequence_number"
                    | "steer"
                    | "error"
                    | "previous_response_id"
                    | "event_id"
            )
        })
        || (accepted
            && (!frame["error"].is_null()
                || frame["steer"]["id"].as_str().is_none_or(str::is_empty)))
        || (!accepted && !frame["error"].is_object())
    {
        return None;
    }
    Some(accepted)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn steer_is_bound_to_one_typed_text_parent() {
        let mut frame =
            json!({"type":"response.steer","previous_response_id":"resp_a","input":"continue"});
        let mut body = json!({"model":"gpt-6.3-astra","input":"start"});
        assert!(validate(&frame, Some("resp_a"), &body));
        assert!(!validate(&frame, Some("resp_other"), &body));
        body["tools"] = json!([{"type":"web_search"}]);
        assert!(!validate(&frame, Some("resp_a"), &body));
        body["tools"] = json!([]);
        frame["input"] = json!([{"role":"user","content":[{"type":"input_audio"}]}]);
        assert!(!validate(&frame, Some("resp_a"), &body));
        let mut confirmed = json!({"type":"response.steer.accepted","steer":{"id":"s1","previous_response_id":"resp_a"},"previous_response_id":"resp_b"});
        assert_eq!(acknowledgement(&confirmed), None);
        confirmed["previous_response_id"] = json!("resp_a");
        assert_eq!(acknowledgement(&confirmed), Some(true));
        confirmed["steer"]["id"] = json!("");
        assert_eq!(acknowledgement(&confirmed), None);
        let mut ack = json!({"type":"response.steer.failed","error":{"code":"rejected"}});
        assert_eq!(acknowledgement(&ack), Some(false));
        ack["response"] = json!({"id":"resp_a"});
        assert_eq!(acknowledgement(&ack), None);
    }
}
