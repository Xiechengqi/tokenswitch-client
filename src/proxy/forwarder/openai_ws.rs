//! Transport policy is local to a physical socket or a single authenticated
//! downstream bridge. Never learn a global limit or retry an uncertain write.
use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Submission {
    NotSent,
    PossiblySent,
    Committed,
}

pub(super) fn advertised_limit(h: &HeaderMap) -> Option<usize> {
    let mut values = h.get_all("x-codex-websocket-max-message-bytes").iter();
    let value = values.next()?.to_str().ok()?.trim();
    if values.next().is_some() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok().filter(|n| *n > 0)
}

pub(super) fn wrapped_controls(frame: &mut Value) -> Result<(), ProxyError> {
    if !frame["response"].is_object() {
        return Ok(());
    }
    for field in ["generate", "previous_response_id", "background", "store"] {
        if let Some(value) = frame.get(field) {
            if frame["response"].get(field).is_some_and(|v| v != value) {
                return Err(ProxyError::bad_request(format!(
                    "Conflicting {field} controls"
                )));
            }
            frame["response"][field] = value.clone();
            frame.as_object_mut().unwrap().remove(field);
        }
    }
    Ok(())
}

pub(super) fn portable(body: &Value) -> bool {
    body["previous_response_id"].is_null()
        && body["generate"].as_bool().unwrap_or(true)
        && body["conversation"].is_null()
        && body["stream_id"].is_null()
}

pub(super) fn preflight(
    result: Result<CachedResponsesWebSocket, ResponsesWebsocketConnectFailure>,
    mode: ResponsesWebsocketMode,
    body: &Value,
    len: usize,
) -> Result<CachedResponsesWebSocket, ResponsesWebsocketConnectFailure> {
    if mode == ResponsesWebsocketMode::Grok {
        return result;
    }
    let mut failure = match result {
        Ok(socket) if socket.socket.message_limit.is_none_or(|max| len <= max) => {
            return Ok(socket)
        }
        Ok(_) => ResponsesWebsocketConnectFailure {
            error: ProxyError {
                status: StatusCode::PAYLOAD_TOO_LARGE,
                message: "WebSocket message exceeds the negotiated upstream limit".into(),
            },
            fallback_source: Some("message_too_big"),
        },
        Err(e) => e,
    };
    if failure.fallback_source.is_some() && !portable(body) {
        failure.fallback_source = None;
        if !body["previous_response_id"].is_null() {
            failure.error = ProxyError::codex_parent_unavailable();
        }
    }
    Err(failure)
}

// The bridge already pins Share, user and logical stream. Changing credentials
// or handshake settings invalidates the local cooldown. No credentials retained.
#[derive(Default)]
pub(super) struct Cooldown(Option<(u64, Instant)>);
fn fingerprint(headers: &[(String, String)], url: &str) -> u64 {
    let mut h = DefaultHasher::new();
    url.hash(&mut h);
    headers.hash(&mut h);
    h.finish()
}
impl Cooldown {
    pub(super) fn active(&self, headers: &[(String, String)], url: &str) -> bool {
        self.0
            .is_some_and(|(key, until)| until > Instant::now() && fingerprint(headers, url) == key)
    }
    pub(super) fn timeout(&mut self, headers: &[(String, String)], url: &str) {
        self.0 = Some((
            fingerprint(headers, url),
            Instant::now() + Duration::from_secs(30),
        ));
    }
    pub(super) fn observe(
        &mut self,
        headers: &[(String, String)],
        url: &str,
        error: &TungsteniteError,
    ) {
        let seconds = match error {
            TungsteniteError::Io(_) => 30,
            TungsteniteError::Http(resp) if resp.status().is_server_error() => resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                .unwrap_or(30)
                .min(300),
            _ => return,
        };
        self.0 = Some((
            fingerprint(headers, url),
            Instant::now() + Duration::from_secs(seconds),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn openai_wrapped_controls_are_scoped_to_the_provider() {
        for nested in [false, true] {
            let mut frame = json!({"type":"response.create","previous_response_id":"resp_outer","generate":false,"response":{"input":"hello"}});
            if nested {
                frame["response"]["previous_response_id"] = json!("resp_inner");
            }
            let message = AxumWsMessage::Text(frame.to_string());
            let grok = axum_responses_websocket_http_body(&message, ResponsesWebsocketMode::Grok)
                .unwrap()
                .unwrap();
            assert_eq!(grok, frame["response"]);
            for mode in [
                ResponsesWebsocketMode::Codex,
                ResponsesWebsocketMode::OpenAiKey { codex_cli: false },
            ] {
                let parsed = axum_responses_websocket_http_body(&message, mode);
                if nested {
                    assert!(parsed.is_err());
                } else {
                    let body = parsed.unwrap().unwrap();
                    assert_eq!(body["previous_response_id"], "resp_outer");
                    assert_eq!(body["generate"], false);
                    assert!(!portable(&body));
                }
            }
        }
    }

    #[test]
    fn websocket_limits_and_uncertain_creates_are_not_replayed() {
        let mut h = HeaderMap::new();
        let name = "x-codex-websocket-max-message-bytes";
        for raw in ["0", "1,5", "+7", "-1", "9999999999999999999999", "bad"] {
            h.insert(name, raw.parse().unwrap());
            assert_eq!(advertised_limit(&h), None);
        }
        h.insert(name, "1024".parse().unwrap());
        assert_eq!(advertised_limit(&h), Some(1024));
        h.append(name, "1024".parse().unwrap());
        assert_eq!(advertised_limit(&h), None);
        for mode in [
            ResponsesWebsocketMode::Codex,
            ResponsesWebsocketMode::OpenAiKey { codex_cli: false },
        ] {
            for state in [Submission::PossiblySent, Submission::Committed] {
                assert!(!responses_websocket_http_replay_allowed(mode, false, state));
            }
        }
        assert!(!portable(&json!({"generate":false})));
        assert!(!portable(&json!({"previous_response_id":"resp_a"})));
        assert!(portable(&json!({"input":"hello"})));
    }
    #[test]
    fn ws_cooldown_is_local_and_ignores_auth_and_quota() {
        let mut cooldown = Cooldown::default();
        for status in [400, 401, 403, 413, 429, 503] {
            let error = TungsteniteError::Http(
                axum::http::Response::builder()
                    .status(status)
                    .body(None)
                    .unwrap(),
            );
            cooldown.observe(&[], "ws", &error);
            assert_eq!(cooldown.active(&[], "ws"), status == 503);
            assert!(!cooldown.active(&[("other".into(), "v".into())], "ws"));
        }
    }
}
