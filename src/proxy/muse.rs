//! Muse Responses continuations belong to one Share, account and user.
use super::{provider_ops::ProviderExecution, sse_transport::SseEventDecoder, ProxyError};
use crate::domain::{
    accounts::store::{Account, AccountStore},
    usage::store::UsageLogContext,
};
use bytes::Bytes;
use futures_util::StreamExt;
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::Sha256;
use std::io;

#[derive(Clone)]
pub(super) struct MuseScope([u8; 32]);

impl MuseScope {
    pub(super) fn capture(
        execution: &ProviderExecution,
        accounts: &AccountStore,
        ctx: &UsageLogContext,
    ) -> Result<(Self, Account), ProxyError> {
        let (kind, id, generation) = execution
            .managed_account_identity_target()
            .ok_or_else(|| ProxyError::conflict("Muse requires one bound account"))?;
        let account = accounts
            .find_for_provider(kind, Some(id))
            .filter(|a| a.auth_identity_generation == generation)
            .ok_or_else(|| ProxyError::conflict("Muse account binding changed"))?;
        let secret = account
            .raw
            .as_ref()
            .and_then(|r| r["museScopePrivateKey"].as_str())
            .ok_or_else(|| ProxyError::conflict("Muse account requires reauthorization"))?;
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("HMAC key");
        mac.update(
            &serde_json::to_vec(&(
                ctx.share_id.as_deref(),
                ctx.user_email.as_deref(),
                &execution.stored.provider.id,
                execution.stored.app,
                generation,
                id,
                &execution.plan.runtime_fingerprint,
            ))
            .expect("scalar scope"),
        );
        Ok((Self(mac.finalize().into_bytes().into()), account.clone()))
    }
    pub(super) fn owner(&self) -> String {
        hex::encode(self.mac("media-owner", "").finalize().into_bytes())
    }
    fn mac(&self, kind: &str, data: &str) -> Hmac<Sha256> {
        let mut mac = Hmac::new_from_slice(&self.0).expect("HMAC key");
        mac.update(kind.as_bytes());
        mac.update(&[0]);
        mac.update(data.as_bytes());
        mac
    }
    fn seal(&self, kind: &str, data: &str) -> String {
        format!(
            "m1.{}.{}",
            hex::encode(self.mac(kind, data).finalize().into_bytes()),
            data
        )
    }
    fn open(&self, kind: &str, data: &str) -> Result<String, ProxyError> {
        let invalid = || {
            ProxyError::bad_request("Muse continuation belongs to another binding or has expired")
        };
        let (mac, raw) = data
            .strip_prefix("m1.")
            .and_then(|s| s.split_once('.'))
            .ok_or_else(invalid)?;
        if mac.len() != 64 {
            return Err(invalid());
        }
        self.mac(kind, raw)
            .verify_slice(&hex::decode(mac).map_err(|_| invalid())?)
            .map_err(|_| invalid())?;
        Ok(raw.into())
    }
    fn field(
        &self,
        v: &mut Value,
        key: &str,
        kind: &str,
        outbound: bool,
    ) -> Result<(), ProxyError> {
        if let Some(slot) = v.get_mut(key).filter(|v| !v.is_null()) {
            let raw = slot
                .as_str()
                .ok_or_else(|| ProxyError::bad_request("Invalid Muse continuation"))?;
            *slot = Value::String(if outbound {
                self.open(kind, raw)?
            } else {
                self.seal(kind, raw)
            });
        }
        Ok(())
    }

    pub(super) fn prepare(&self, body: &Bytes) -> Result<Bytes, ProxyError> {
        let mut doc: Value = serde_json::from_slice(body)
            .map_err(|_| ProxyError::bad_request("Invalid Muse Responses request"))?;
        if doc.get("conversation").is_some_and(|v| !v.is_null()) {
            return Err(ProxyError::bad_request(
                "Use a Share-scoped previous_response_id for Muse conversations",
            ));
        }
        self.field(&mut doc, "previous_response_id", "response", true)?;
        if let Some(items) = doc["input"].as_array_mut() {
            for item in items {
                if item["type"] == "item_reference"
                    || (item["type"].is_null()
                        && item.get("id").is_some()
                        && item.get("content").is_none())
                    || item["id"].as_str().is_some_and(|s| s.starts_with("m1."))
                {
                    self.field(item, "id", "item", true)?;
                } else if let Some(fields) = item.as_object_mut() {
                    // Inline history carries its content; only a signed ID may dereference upstream state.
                    fields.remove("id");
                }
                if item["type"] == "reasoning" {
                    self.field(item, "encrypted_content", "reasoning", true)?;
                }
            }
        }
        if let Some(map) = doc.as_object_mut() {
            for key in ["stream_options", "client_metadata", "generate"] {
                map.remove(key);
            }
        }
        Ok(Bytes::from(
            serde_json::to_vec(&doc).expect("json document"),
        ))
    }
    fn protect_item(&self, item: &mut Value) -> Result<(), ProxyError> {
        self.field(item, "id", "item", false)?;
        if item["type"] == "reasoning" {
            self.field(item, "encrypted_content", "reasoning", false)?;
        }
        Ok(())
    }
    fn protect_response(&self, doc: &mut Value) -> Result<(), ProxyError> {
        self.field(doc, "id", "response", false)?;
        self.field(doc, "previous_response_id", "response", false)?;
        if let Some(items) = doc["output"].as_array_mut() {
            for item in items {
                self.protect_item(item)?;
            }
        }
        Ok(())
    }
    fn map_event(&self, mut doc: Value) -> Result<Value, ProxyError> {
        if let Some(res) = doc.get_mut("response") {
            self.protect_response(res)?;
        }
        if let Some(item) = doc.get_mut("item") {
            self.protect_item(item)?;
        }
        self.field(&mut doc, "item_id", "item", false)?;
        self.field(&mut doc, "response_id", "response", false)?;
        Ok(doc)
    }
}

const DOCUMENT_LIMIT: usize = 16 * 1024 * 1024;

pub(super) struct ModelObservation {
    pub(super) state: crate::state::ServerState,
    pub(super) account: Account,
    pub(super) model: String,
}

pub(super) async fn normalize_response(
    mut response: reqwest::Response,
    scope: MuseScope,
    streaming: bool,
    observation: ModelObservation,
) -> Result<reqwest::Response, ProxyError> {
    if !response.status().is_success() {
        let status = response.status();
        let retry = response.headers().get("retry-after").cloned();
        let body = crate::infra::http::read_response_body_limited(&mut response, 128 * 1024)
            .await
            .unwrap_or_default();
        let doc: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let code = doc.pointer("/error/code").and_then(Value::as_str);
        if status == http::StatusCode::FORBIDDEN
            && matches!(
                code,
                Some("model_access_denied" | "model_not_available" | "no_model_access")
            )
        {
            observation
                .state
                .observe_muse_model(&observation.account, &observation.model, false)
                .await;
        }
        let now = crate::infra::time::now_ms() as i64;
        let reset = (status == http::StatusCode::TOO_MANY_REQUESTS)
            .then(|| crate::domain::muse::quota_reset_ms(&body, now))
            .flatten();
        let category = match (status.as_u16(), reset) {
            (401, _) => "unauthorized",
            (403, _) => "access_denied",
            (429, _) if crate::domain::muse::subscription_quota(&doc["error"]) => {
                "subscription_quota_exhausted"
            }
            (429, _) => "rate_limit_exceeded",
            _ => "upstream_error",
        };
        let mut res = http::Response::builder()
            .status(status)
            .header("content-type", "application/json");
        if let Some(value) = retry {
            res = res.header("retry-after", value);
        } else if let Some(reset) = reset {
            res = res.header("retry-after", ((reset - now + 999) / 1000).to_string());
        }
        let error = serde_json::json!({"error":{"code":category,"message":category,"resets_at":reset.map(|ts|ts/1000)}});
        return Ok(res.body(error.to_string()).unwrap().into());
    }
    let is_sse = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream"));
    let status = response.status();
    let mut normalized = http::Response::builder().status(status);
    if !is_sse {
        if streaming {
            return Err(ProxyError::bad_gateway(
                "Muse returned JSON to a streaming request",
            ));
        }
        let bytes = crate::infra::http::read_response_body_limited(&mut response, DOCUMENT_LIMIT)
            .await
            .map_err(|_| {
                ProxyError::bad_gateway(
                    "Muse response exceeded the document limit or was interrupted",
                )
            })?;
        let mut doc: Value = serde_json::from_slice(&bytes)
            .map_err(|_| ProxyError::bad_gateway("Invalid Muse Responses document"))?;
        if matches!(
            doc["type"].as_str(),
            Some("response.completed" | "response.incomplete" | "response.done")
        ) {
            doc = doc["response"].take();
        }
        if !doc["output"].is_array()
            || !matches!(doc["status"].as_str(), Some("completed" | "incomplete"))
        {
            return Err(ProxyError::bad_gateway(
                "Muse returned an unfinished Responses document",
            ));
        }
        scope.protect_response(&mut doc)?;
        observation
            .state
            .observe_muse_model(&observation.account, &observation.model, true)
            .await;
        return Ok(normalized
            .header("content-type", "application/json")
            .body(serde_json::to_vec(&doc).expect("json document"))
            .unwrap()
            .into());
    }
    let mut source = response.bytes_stream();
    let mut decoder = SseEventDecoder::new(DOCUMENT_LIMIT);
    normalized = normalized.header(
        "content-type",
        if streaming {
            "text/event-stream"
        } else {
            "application/json"
        },
    );
    let body = async_stream::try_stream! {
        let mut items = super::forwarder::CodexCompletedOutputPatcher::default();
        let mut retained_item_bytes = 0usize;
        'frames: loop {
            let chunk = source.next().await.transpose().map_err(|_| io::Error::other("Muse stream interrupted"))?;
            let events = match chunk.as_ref() {
                Some(data) => decoder.push(data),
                None => decoder.finish(),
            }.map_err(io::Error::other)?;
            for event in events {
                if !event.has_data || event.data == b"[DONE]" || event.event.as_deref() == Some("response.subscription_usage") {
                    continue;
                }
                let mut value: Value = serde_json::from_slice(&event.data).map_err(io::Error::other)?;
                let mut kind = value["type"].as_str().or(event.event.as_deref()).unwrap_or("").to_owned();
                if kind == "response.subscription_usage" || (kind.is_empty() && value["subscription"].is_object()) { continue; }
                if kind == "response.done" {
                    kind = match value["response"]["status"].as_str() {
                        Some("completed") => "response.completed",
                        Some("incomplete") => "response.incomplete",
                        _ => Err(io::Error::other("Invalid Muse response.done status"))?,
                    }.to_owned();
                }
                if matches!(kind.as_str(), "error" | "response.failed") {
                    Err(io::Error::other("Muse generation failed"))?;
                }
                if kind.is_empty() || !kind.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')) {
                    Err(io::Error::other("Invalid Muse event name"))?;
                }
                if !value.is_object() { Err(io::Error::other("Invalid Muse response event"))?; }
                value["type"] = Value::String(kind.clone());
                let terminal = matches!(kind.as_str(), "response.completed" | "response.incomplete");
                if kind == "response.output_item.done" {
                    retained_item_bytes = retained_item_bytes.saturating_add(event.data.len());
                    if retained_item_bytes > DOCUMENT_LIMIT { Err(io::Error::other("Muse output items exceeded the document limit"))?; }
                    items.collect_output_item_done(&value);
                } else if terminal {
                    items.patch_completed_output(&mut value);
                }
                let doc = scope.map_event(value).map_err(|_| io::Error::other("Invalid Muse response event"))?;
                if terminal {
                    if !doc["response"]["output"].is_array() || doc["response"]["status"].as_str()!=kind.strip_prefix("response.") {
                        Err(io::Error::other("Invalid Muse terminal response"))?;
                    }
                    observation.state.observe_muse_model(&observation.account,&observation.model,true).await;
                }
                if streaming {
                    yield Bytes::from(format!("event: {kind}\ndata: {doc}\n\n"));
                } else if terminal {
                    yield Bytes::from(serde_json::to_vec(&doc["response"]).map_err(io::Error::other)?);
                }
                if terminal { break 'frames; }
            }
            if chunk.is_none() { Err(io::Error::other("Muse stream ended before its terminal event"))?; }
        }
    };
    let body = body.map(|frame: Result<Bytes, io::Error>| frame);
    if !streaming {
        futures_util::pin_mut!(body);
        let document = body.next().await.and_then(Result::ok).ok_or_else(|| {
            ProxyError::bad_gateway("Muse stream did not produce a valid terminal response")
        })?;
        return Ok(normalized
            .body(document)
            .expect("fixed response headers")
            .into());
    }
    Ok(normalized
        .body(reqwest::Body::wrap_stream(body))
        .unwrap()
        .into())
}
