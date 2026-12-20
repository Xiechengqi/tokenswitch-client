//! Explicit management probes only. Results never authorize Share traffic,
//! enable voice generation or imply that realtime usage can be settled.
use super::*;

const TTS_URL: &str = "https://api.x.ai/v1/tts";
const STT_URL: &str = "https://api.x.ai/v1/stt";

// A fixed quarter second of mono PCM16 silence. No administrator audio,
// account-specific voices or arbitrary text may enter these checks.
fn silent_wav() -> Vec<u8> {
    let size = 8000u32;
    let mut audio = Vec::with_capacity(size as usize + 44);
    audio.extend_from_slice(b"RIFF");
    audio.extend_from_slice(&(size + 36).to_le_bytes());
    audio.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    audio.extend_from_slice(&16000u32.to_le_bytes());
    audio.extend_from_slice(&32000u32.to_le_bytes());
    audio.extend_from_slice(b"\x02\0\x10\0data");
    audio.extend_from_slice(&size.to_le_bytes());
    audio.resize(size as usize + 44, 0);
    audio
}

fn transcription_body() -> (String, Vec<u8>) {
    let boundary = format!("probe-{}", uuid::Uuid::new_v4().simple());
    let mut body=format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"probe.wav\"\r\nContent-Type: audio/wav\r\n\r\n").into_bytes();
    body.extend_from_slice(&silent_wav());
    for (key, value) in [("model", "grok-stt"), ("language", "en")] {
        body.extend_from_slice(
            format!(
                "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"{key}\"\r\n\r\n{value}"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn valid_audio(content_type: &str, body: &[u8]) -> bool {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    body.len() > 44
        && match mime.as_str() {
            "audio/mpeg" | "audio/mp3" => {
                body.starts_with(b"ID3") || (body[0] == 0xff && body[1] & 0xe0 == 0xe0)
            }
            "audio/wav" | "audio/x-wav" => body.starts_with(b"RIFF") && &body[8..12] == b"WAVE",
            "audio/ogg" => body.starts_with(b"OggS"),
            "audio/flac" => body.starts_with(b"fLaC"),
            _ => false,
        }
}

fn valid_event(payload: &[u8], realtime: bool) -> bool {
    if payload.len() > 64 * 1024 {
        return false;
    }
    let Ok(value) = serde_json::from_slice::<Value>(payload) else {
        return false;
    };
    if super::super::grok::results::failed(&value) {
        return false;
    }
    if realtime {
        value["type"] == "session.created"
            && value["session"]["id"]
                .as_str()
                .is_some_and(|id| !id.trim().is_empty())
    } else {
        value["text"].is_string()
    }
}

pub(crate) async fn probe(
    state: &ServerState,
    execution: &ProviderExecution,
    operation: &str,
) -> Result<(u16, bool), ProxyError> {
    let Some((ProviderType::GrokOAuth, id, generation)) =
        execution.managed_account_identity_target()
    else {
        return Err(ProxyError::bad_request(
            "Voice checks require a bound Grok OAuth account",
        ));
    };
    ensure_managed_credential_persistence_available(state, execution)?;
    refresh_execution_managed_account_if_needed(state, execution).await?;
    let accounts = accounts_snapshot_for_execution_auth(state, execution).await?;
    let _lease = acquire_account_in_flight(
        state,
        &execution.stored,
        &accounts,
        &state.account_in_flight.snapshot(),
    )?;
    let account = accounts
        .find_for_provider(ProviderType::GrokOAuth, Some(id))
        .ok_or_else(ProxyError::response_context_unavailable)?;
    let token = account
        .access_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(ProxyError::response_context_unavailable)?;
    let wire = crate::state::GrokWireCredential::capture(&accounts, id, generation, Some(token))
        .ok_or_else(ProxyError::response_context_unavailable)?;
    let timeout = Duration::from_secs(12);
    let failure = || ProxyError::bad_gateway("Grok voice endpoint probe failed");
    let (status, ok) = if operation == "realtime_probe" {
        let mut request = "wss://api.x.ai/v1/realtime?model=grok-voice-latest"
            .into_client_request()
            .map_err(|_| failure())?;
        let mut bearer =
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| failure())?;
        bearer.set_sensitive(true);
        request.headers_mut().insert("authorization", bearer);
        match tokio::time::timeout(timeout, crate::infra::http::connect_websocket(request))
            .await
            .map_err(|_| failure())?
        {
            Ok((mut socket, response)) => {
                let ready = tokio::time::timeout(Duration::from_secs(4), async {
                    for _ in 0..4 {
                        match socket.next().await {
                            Some(Ok(TungsteniteMessage::Ping(_) | TungsteniteMessage::Pong(_))) => {
                                continue
                            }
                            Some(Ok(TungsteniteMessage::Text(text))) => {
                                return valid_event(text.as_bytes(), true)
                            }
                            _ => return false,
                        }
                    }
                    false
                })
                .await
                .unwrap_or(false);
                let _ = tokio::time::timeout(Duration::from_millis(200), socket.close(None)).await;
                (
                    response.status(),
                    ready && response.status() == StatusCode::SWITCHING_PROTOCOLS,
                )
            }
            Err(TungsteniteError::Http(response)) => (response.status(), false),
            Err(_) => return Err(failure()),
        }
    } else if operation == "voice_probe" {
        // Do not read or return the account's custom voices.
        let status = state
            .http_client()
            .await
            .get("https://api.x.ai/v1/custom-voices")
            .timeout(timeout)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| failure())?
            .status();
        (status, status.is_success())
    } else {
        let client = state.http_client().await;
        let mut request = match operation {
            "tts_probe" => client
                .post(TTS_URL)
                .header(ACCEPT, "audio/*")
                .json(&json!({"language":"en","text":"Hello."})),
            "stt_probe" => {
                let (content_type, body) = transcription_body();
                client
                    .post(STT_URL)
                    .header(CONTENT_TYPE, content_type)
                    .header(ACCEPT, "application/json")
                    .body(body)
            }
            _ => return Err(ProxyError::bad_request("Unknown Grok voice probe")),
        };
        let mut identity = Vec::new();
        super::super::grok::apply_cli_identity_headers(&mut identity, None);
        for (name, value) in identity {
            request = request.header(name, value);
        }
        let mut response = request
            .bearer_auth(token)
            .timeout(timeout)
            .send()
            .await
            .map_err(|_| failure())?;
        let status = response.status();
        let ok = if status == StatusCode::OK {
            let tts = operation == "tts_probe";
            let limit = if tts { 1024 * 1024 } else { 64 * 1024 };
            let budget = RequestMemoryBudget::new(state.request_body_limits.memory_budget_bytes);
            let (bytes, _reservation) =
                read_response_body_limited_with_memory(&mut response, limit, Some(&budget))
                    .await
                    .map_err(|_| failure())?;
            if tts {
                valid_audio(
                    response
                        .headers()
                        .get(CONTENT_TYPE)
                        .and_then(|h| h.to_str().ok())
                        .unwrap_or_default(),
                    &bytes,
                )
            } else {
                valid_event(&bytes, false)
            }
        } else {
            false
        };
        (status, ok)
    };
    let current = accounts_snapshot_for_execution_auth(state, execution).await?;
    if crate::state::GrokWireCredential::capture(&current, id, generation, Some(token))
        != Some(wire)
    {
        return Err(ProxyError::conflict(
            "Grok credential changed during the probe",
        ));
    }
    Ok((status.as_u16(), ok))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grok_voice_requires_the_requested_result_without_inferring_entitlement() {
        let audio = silent_wav();
        assert_eq!(audio.len(), 8044);
        assert!(valid_audio("audio/wav; charset=binary", &audio));
        assert!(!valid_audio("audio/mpeg", &audio));
        assert!(!valid_audio("audio/wav", &audio[..44]));
        let (kind, body) = transcription_body();
        let boundary = kind.split_once("boundary=").unwrap().1;
        assert!(body.ends_with(format!("--{boundary}--\r\n").as_bytes()));
        assert!(body.windows(audio.len()).any(|w| w == audio));
        assert!(valid_event(br#"{"text":""}"#, false));
        assert!(valid_event(
            br#"{"type":"session.created","session":{"id":"s"}}"#,
            true
        ));
        for bad in [
            r#"{"type":"session.created"}"#,
            r#"{"type":"error","text":"no"}"#,
            r#"{"text":"invalid","error":"denied"}"#,
            "{}",
        ] {
            assert!(!valid_event(bad.as_bytes(), true));
            assert!(!valid_event(bad.as_bytes(), false));
        }
    }
}
