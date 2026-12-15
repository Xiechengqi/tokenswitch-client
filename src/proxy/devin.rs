mod apply_patch;
mod instructions;
pub(super) mod request;
pub(super) mod response;
mod tools;
pub(super) mod transport;

use axum::http::StatusCode;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpstreamRejection {
    ContentPolicy,
    ToolConfiguration,
    ModelAccess,
    Forbidden,
    Unauthenticated,
}

impl UpstreamRejection {
    const PREFIX: &'static str = "[CC_DEVIN_REJECTION] ";

    fn from_permission_message(message: &str) -> Self {
        let message = message.trim().to_ascii_lowercase();
        // Match the upstream's reason at the start of the message. An echoed
        // prompt or the mere presence of a particular agent is not evidence.
        let reason = |prefix: &str| {
            message
                .strip_prefix(prefix)
                .is_some_and(|tail| tail.is_empty() || tail.starts_with(['.', ' ', ':', '(']))
        };
        if reason("your request was blocked by our content policy") {
            Self::ContentPolicy
        } else if reason("unable to process request due to an mcp configuration issue") {
            Self::ToolConfiguration
        } else if reason("this account cannot use the requested model")
            || reason("model access is not allowed for this account")
        {
            Self::ModelAccess
        } else {
            Self::Forbidden
        }
    }

    pub(super) fn into_error(self) -> super::ProxyError {
        super::ProxyError {
            status: self.upstream_status(),
            message: format!("{}{}", Self::PREFIX, self.code()),
        }
    }

    pub(super) fn from_marker(status: StatusCode, marker: &str) -> Option<Self> {
        Self::from_code(marker.strip_prefix(Self::PREFIX)?)
            .filter(|reason| reason.upstream_status() == status)
    }

    pub(crate) fn from_code(code: &str) -> Option<Self> {
        [
            Self::ContentPolicy,
            Self::ToolConfiguration,
            Self::ModelAccess,
            Self::Forbidden,
            Self::Unauthenticated,
        ]
        .into_iter()
        .find(|reason| reason.code() == code)
    }

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::ContentPolicy => "tokenswitch_devin_content_policy_blocked",
            Self::ToolConfiguration => "tokenswitch_devin_tool_configuration_rejected",
            Self::ModelAccess => "tokenswitch_devin_model_access_denied",
            Self::Forbidden => "tokenswitch_devin_upstream_forbidden",
            Self::Unauthenticated => "tokenswitch_devin_upstream_unauthenticated",
        }
    }

    pub(crate) fn scope(self) -> Option<&'static str> {
        match self {
            Self::ContentPolicy | Self::ToolConfiguration => Some("request"),
            Self::ModelAccess | Self::Unauthenticated => Some("provider_account"),
            Self::Forbidden => None,
        }
    }

    fn upstream_status(self) -> StatusCode {
        match self {
            Self::Unauthenticated => StatusCode::UNAUTHORIZED,
            _ => StatusCode::FORBIDDEN,
        }
    }

    pub(crate) fn presentation(self, anthropic: bool) -> (StatusCode, &'static str) {
        match self {
            Self::ContentPolicy | Self::ToolConfiguration if anthropic => {
                (StatusCode::BAD_REQUEST, "invalid_request_error")
            }
            Self::Unauthenticated => (StatusCode::UNAUTHORIZED, "authentication_error"),
            _ => (StatusCode::FORBIDDEN, "permission_error"),
        }
    }

    pub(crate) fn message_for_request(self, request_id: Option<&str>) -> String {
        // Claude Code displays the message but can hide the response's request_id field.
        if self == Self::Forbidden {
            if let Some(id) = request_id.filter(|id| {
                (1..=128).contains(&id.len())
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            }) {
                return format!("{} TokenSwitch request ID {id}.", self.client_message());
            }
        }
        self.client_message().to_owned()
    }

    pub(super) fn client_message(self) -> &'static str {
        match self {
            Self::ContentPolicy => "Devin blocked this request under its content policy",
            Self::ToolConfiguration => "Devin rejected this request's tool configuration",
            Self::ModelAccess => "The bound Devin account cannot use the selected model",
            // Claude Code adds its own login hint to every 403. The status stays 403
            // because the cause may be account-level and callers may fail over.
            Self::Forbidden => "Devin upstream denied this request (403). The specific reason is unknown, and signing in again will not resolve it.",
            Self::Unauthenticated => "Devin rejected the bound account's session. The Share owner must reauthorize the Devin account.",
        }
    }
}

pub(super) fn random_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub(super) async fn replay(events: &[crate::debug_capture::Event]) -> serde_json::Value {
    use serde_json::json;
    let find = |stage: &str| events.iter().find(|e| e.stage == stage).map(|e| &e.data);
    let (Some(provider), Some(input), Some(upstream)) = (
        find("provider"),
        find("request-normalized"),
        find("request-upstream"),
    ) else {
        return json!({"error":"missing_context"});
    };
    if provider["chat"] != true {
        return json!({"error":"chat_replay_only"});
    }
    let chunks: Vec<_> = events
        .iter()
        .rev()
        .take_while(|e| e.stage != "attempt")
        .filter(|e| e.stage == "response-frames")
        .filter_map(crate::debug_capture::binary)
        .map(bytes::Bytes::from)
        .collect();
    if chunks.is_empty() {
        return json!({"error":"wire_capture_required"});
    }
    let mut stream = transport::replay_stream(chunks.into_iter().rev().collect());
    let tools = request::OutputTools {
        names: upstream["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t["name"].as_str().map(str::to_owned))
            .collect(),
        required: provider["required"] == true,
        single_call: provider["single"] == true,
    };
    let mut output = response::DevinResponse::new(
        input["model"].as_str().unwrap_or("replay").to_string(),
        false,
        false,
        tools,
        super::transforms::responses_tool_context(input),
        "debug-offline".into(),
    );
    let mut frames = output.start();
    let mut ids = std::collections::BTreeSet::new();
    let mut stop = 0;
    loop {
        match stream.next().await {
            Ok(Some((frame, _))) => {
                if frame.stop != 0 {
                    stop = frame.stop;
                }
                for c in &frame.calls {
                    if !c.id.is_empty() {
                        ids.insert(c.id.clone());
                    }
                }
                match output.push(frame) {
                    Ok(e) => frames.extend(e),
                    Err(_) => return json!({"error":"frame_conversion"}),
                }
            }
            Ok(None) => break,
            Err(_) => return json!({"error":"connect_decode"}),
        }
    }
    let Ok((response, tail)) = output.finish() else {
        return json!({"error":"terminal_conversion","nativeStop":stop});
    };
    frames.extend(tail);
    let count = response["output"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| {
            matches!(
                v["type"].as_str(),
                Some("function_call" | "custom_tool_call")
            )
        })
        .count();
    let reason = super::stream_transforms::replay_chat(&frames);
    json!({"nativeStop":stop,"nativeToolCalls":ids.len(),"parsedToolCalls":count,"finishReason":reason,"trailer":true})
}

#[cfg(test)]
mod debug_capture_tests {
    use crate::{debug_capture::Event, domain::devin::wire};
    use base64::{engine::general_purpose::STANDARD, Engine};
    use prost::Message;
    use serde_json::json;

    #[tokio::test]
    async fn debug_capture_replays_split_devin_text_and_tool_turns() {
        for tool in [false, true] {
            let mut frame = wire::ChatFrame {
                stop: 2,
                text: vec!["hello".into()],
                ..Default::default()
            };
            if tool {
                frame.calls.push(wire::ToolDelta {
                    id: "call1".into(),
                    name: "Read".into(),
                    arguments: "{}".into(),
                    ..Default::default()
                })
            }
            let mut bytes = vec![0];
            bytes.extend((frame.encoded_len() as u32).to_be_bytes());
            frame.encode(&mut bytes).unwrap();
            bytes.extend(b"\x02\0\0\0\x02{}");
            let event = |stage: &str, data| Event {
                stage: stage.into(),
                at_us: 0,
                data,
            };
            let mut events = vec![
                event("provider", json!({"chat":true})),
                event(
                    "request-normalized",
                    json!({"model":"test","tools":[{"type":"function","name":"Read"}]}),
                ),
                event("request-upstream", json!({"tools":[{"name":"Read"}]})),
                event("attempt", json!({})),
            ];
            events.extend(
                bytes
                    .chunks(3)
                    .map(|b| event("response-frames", json!(STANDARD.encode(b)))),
            );
            let r = super::replay(&events).await;
            assert_eq!(r["nativeStop"], 2, "{r}");
            assert_eq!(r["parsedToolCalls"], usize::from(tool));
            assert_eq!(r["finishReason"], if tool { "tool_calls" } else { "stop" });
            events.pop();
            assert_eq!(super::replay(&events).await["error"], "connect_decode");
        }
    }
}
