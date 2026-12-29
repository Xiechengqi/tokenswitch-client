//! Muse Responses continuations belong to one Share, account and user.
use super::{provider_ops::ProviderExecution, sse_transport::SseEventDecoder, ProxyError};
use crate::domain::muse::MuseError;
use crate::domain::{
    accounts::store::{Account, AccountStore},
    usage::store::UsageLogContext,
};
use bytes::Bytes;
use futures_util::StreamExt;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use std::io;
mod compaction;
pub(super) mod inputs;
mod tools;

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
    pub(super) fn response_id(&self, raw: &str) -> String {
        self.seal("response", raw)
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

    pub(super) fn prepare(&self, body: &Bytes) -> Result<(Bytes, bool), ProxyError> {
        let mut doc: Value = serde_json::from_slice(body)
            .map_err(|_| ProxyError::bad_request("Invalid Muse Responses request"))?;
        if doc.get("conversation").is_some_and(|v| !v.is_null()) {
            return Err(ProxyError::bad_request(
                "Use a Share-scoped previous_response_id for Muse conversations",
            ));
        }
        let compact = self.prepare_history(&mut doc)?;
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
        if let Some(include) = doc.get_mut("include").and_then(Value::as_array_mut) {
            include.retain(|v| {
                !matches!(
                    v.as_str(),
                    Some("output.encrypted_content" | "web_search_call.results")
                )
            });
        }
        if let Some(tools) = doc.get_mut("tools") {
            tools::normalize(tools)?;
        }
        if let Some(map) = doc.as_object_mut() {
            if let Some(retention) = map
                .get("prompt_cache_retention")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                map.insert("prompt_cache_retention".into(), json!(retention));
            } else {
                map.remove("prompt_cache_retention");
            }
            if let Some(effort) = map.remove("reasoning_effort").filter(|e| e.is_string()) {
                if let Some(reasoning) = map.entry("reasoning").or_insert(json!({})).as_object_mut()
                {
                    reasoning.entry("effort").or_insert(effort);
                }
            }
            for key in ["stream_options", "client_metadata", "generate"] {
                map.remove(key);
            }
        }
        Ok((
            Bytes::from(serde_json::to_vec(&doc).expect("json document")),
            compact,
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
        if let Some(fields) = doc.as_object_mut() {
            fields.remove("subscription");
            fields.remove("subscription_usage");
        }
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

impl ModelObservation {
    async fn success(&self, doc: &Value) {
        if doc["model"].as_str() == Some(&self.model) {
            self.state
                .observe_muse_model(&self.account, &self.model, true)
                .await;
        }
    }
    pub(super) async fn error(
        &self,
        doc: &Value,
        status: Option<u16>,
        retry: Option<&str>,
    ) -> MuseError {
        let failure = MuseError::parse(doc, status, retry, crate::infra::time::now_ms() as i64);
        if status == Some(401) {
            self.state.record_muse_key_rejection(&self.account).await;
        }
        if failure.code == "model_access_denied" {
            self.state
                .observe_muse_model(&self.account, &self.model, false)
                .await;
        }
        if failure.reset.is_some() {
            self.state
                .observe_muse_subscription(&self.account, &Value::Null, failure.reset)
                .await;
        }
        failure
    }
}
/// This marker never goes on the wire. Transport 401 is safe to retry only
/// when the complete rejection contains no evidence of execution.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FailureEvidence {
    Usage,
    Unknown,
}

fn has_consumption(usage: &Value) -> bool {
    ["input_tokens", "output_tokens", "total_tokens"]
        .iter()
        .any(|key| usage[*key].as_u64().unwrap_or(0) > 0)
        || usage["input_tokens_details"]["cached_tokens"]
            .as_u64()
            .unwrap_or(0)
            > 0
        || usage["output_tokens_details"]["reasoning_tokens"]
            .as_u64()
            .unwrap_or(0)
            > 0
}

impl ModelObservation {
    pub(super) async fn http_failure(
        &self,
        response: &mut reqwest::Response,
        attempt: Option<&crate::state::ValueAttemptGuard>,
    ) -> (MuseError, Value, Option<FailureEvidence>) {
        let status = response.status().as_u16();
        let body = crate::infra::http::read_response_body_limited(response, 128 * 1024).await;
        if let (Some(guard), Ok(bytes)) = (attempt, &body) {
            guard.release_empty_http_error(status, bytes).await;
        }
        let parsed = match body {
            Ok(bytes) if bytes.is_empty() => Some(json!({})),
            Ok(bytes) => serde_json::from_slice::<Value>(&bytes)
                .ok()
                .filter(Value::is_object),
            Err(_) => None,
        };
        let doc = parsed.as_ref().unwrap_or(&Value::Null);
        let error = self
            .error(
                doc,
                Some(status),
                response
                    .headers()
                    .get("retry-after")
                    .and_then(|h| h.to_str().ok()),
            )
            .await;
        let usage = safe_usage(doc);
        let evidence = if has_consumption(&usage) {
            Some(FailureEvidence::Usage)
        } else if parsed.is_none()
            || [doc, &doc["response"]].into_iter().any(|value| {
                ["output", "results"]
                    .iter()
                    .any(|key| value[*key].as_array().is_some_and(|a| !a.is_empty()))
                    || ["output_text", "text"]
                        .iter()
                        .any(|key| value[*key].as_str().is_some_and(|s| !s.is_empty()))
                    || matches!(
                        value["status"].as_str(),
                        Some("completed" | "incomplete" | "in_progress")
                    )
            })
        {
            Some(FailureEvidence::Unknown)
        } else {
            None
        };
        (error, usage, evidence)
    }
}

fn rejected(error: &MuseError, usage: &Value) -> reqwest::Response {
    let mut res = http::Response::builder()
        .status(error.status)
        .header("content-type", "application/json");
    if has_consumption(usage) {
        res = res.extension(FailureEvidence::Usage);
    }
    if let Some(delay) = error.retry {
        res = res.header("retry-after", delay.to_string());
    }
    res.body(json!({"error":error.public(),"usage":usage}).to_string())
        .unwrap()
        .into()
}
fn safe_usage(doc: &Value) -> Value {
    let usage = doc
        .pointer("/response/usage")
        .filter(|v| v.as_object().is_some_and(|m| !m.is_empty()))
        .unwrap_or(&doc["usage"]);
    let mut safe = Value::Null;
    for name in ["input_tokens", "output_tokens", "total_tokens"] {
        if let Some(n) = usage[name].as_u64() {
            safe[name] = json!(n);
        }
    }
    for (section, name) in [
        ("input_tokens_details", "cached_tokens"),
        ("output_tokens_details", "reasoning_tokens"),
    ] {
        if let Some(n) = usage[section][name].as_u64() {
            safe[section][name] = json!(n);
        }
    }
    safe
}

/// Only complete a known prefix. A terminal-only message is handled by the
/// ordinary Responses bridge, which also owns tool calls and refusal parts.
#[derive(Default)]
struct TextPrefixes {
    parts: std::collections::HashMap<(u64, u64), String>,
    bytes: usize,
}
impl TextPrefixes {
    fn observe(&mut self, event: &Value) -> io::Result<Vec<Bytes>> {
        let mut out = Vec::new();
        let index = event["output_index"].as_u64().unwrap_or(0);
        match event["type"].as_str() {
            Some("response.output_text.delta") => {
                if let Some(delta) = event["delta"].as_str().filter(|s| !s.is_empty()) {
                    self.bytes = self.bytes.saturating_add(delta.len());
                    if self.bytes > DOCUMENT_LIMIT || self.parts.len() > 4096 {
                        return Err(io::Error::other("Muse text prefix limit exceeded"));
                    }
                    self.parts
                        .entry((index, event["content_index"].as_u64().unwrap_or(0)))
                        .or_default()
                        .push_str(delta);
                }
            }
            Some("response.output_item.done") => self.complete(index, &event["item"], &mut out),
            Some("response.completed" | "response.incomplete") => {
                for (i, item) in event["response"]["output"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    self.complete(i as u64, item, &mut out);
                }
            }
            _ => {}
        }
        Ok(out)
    }
    fn complete(&mut self, index: u64, item: &Value, out: &mut Vec<Bytes>) {
        if item["type"] != "message" {
            return;
        }
        for (i, part) in item["content"].as_array().into_iter().flatten().enumerate() {
            let Some(prefix) = self.parts.remove(&(index, i as u64)) else {
                continue;
            };
            let Some(delta) = part["text"]
                .as_str()
                .and_then(|t| t.strip_prefix(&prefix))
                .filter(|d| !d.is_empty())
            else {
                continue;
            };
            let frame = json!({"type":"response.output_text.delta","output_index":index,"content_index":i,"item_id":item["id"],"delta":delta});
            out.push(Bytes::from(format!(
                "event: response.output_text.delta\ndata: {frame}\n\n"
            )));
        }
    }
}

pub(super) async fn normalize_response(
    response: reqwest::Response,
    scope: MuseScope,
    streaming: bool,
    observation: ModelObservation,
    compact: bool,
    attempt: Option<&crate::state::ValueAttemptGuard>,
) -> Result<reqwest::Response, ProxyError> {
    if !compact {
        return decode(response, scope, streaming, observation, attempt).await;
    }
    let model = observation.model.clone();
    let reply = decode(response, scope.clone(), false, observation, attempt).await?;
    scope.summary_response(reply, &model, streaming).await
}

fn failed(doc: &Value) -> bool {
    matches!(
        doc["type"].as_str(),
        Some("response.failed" | "response.cancelled" | "response.canceled" | "error")
    ) || [doc, &doc["response"]].into_iter().any(|part| {
        matches!(
            part["status"].as_str(),
            Some("failed" | "cancelled" | "canceled" | "error")
        ) || part["success"] == false
            || part
                .get("error")
                .is_some_and(|e| !e.is_null() && e != false && e != "")
            || part
                .get("errors")
                .is_some_and(|e| !e.is_null() && !e.as_array().is_some_and(Vec::is_empty))
    })
}

const RECEIPT_LIMIT: usize = 32 * 1024;

// Bind receipts to the upstream identity before the public response ID is
// scoped for the Share. Event IDs and item IDs have different meanings.
#[derive(Default)]
struct ReceiptScope {
    response_id: Option<String>,
    invalid: bool,
    started: bool,
}

impl ReceiptScope {
    fn observe(&mut self, doc: &Value) {
        if doc["type"] == "response.created" {
            self.invalid |= self.started;
            self.started = true;
        }
        for value in [
            doc.get("response_id"),
            doc.pointer("/response/id"),
            doc.pointer("/subscription/response_id"),
        ]
        .into_iter()
        .flatten()
        {
            let Some(id) = value.as_str().filter(|id| {
                !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control)
            }) else {
                self.invalid = true;
                return;
            };
            let previous = self.response_id.get_or_insert_with(|| id.to_owned());
            self.invalid |= previous != id;
        }
    }

    fn receipt(
        &mut self,
        event: &super::sse_transport::SseEvent,
        value: &Value,
    ) -> Result<bool, ()> {
        self.observe(value);
        let subscription = &value["subscription"];
        if self.invalid
            || event.unknown_fields != 0
            || event.data.len() > RECEIPT_LIMIT
            || !matches!(
                event.event.as_deref(),
                None | Some("response.subscription_usage")
            )
            || value
                .get("type")
                .is_some_and(|v| v != "response.subscription_usage")
            || failed(value)
            || failed(subscription)
            || !subscription.is_object()
        {
            return Err(());
        }
        if subscription
            .as_object()
            .is_some_and(serde_json::Map::is_empty)
        {
            return Ok(false);
        }
        valid_subscription_receipt(value).then_some(true).ok_or(())
    }
}

fn subscription_event(event: &super::sse_transport::SseEvent, value: Option<&Value>) -> bool {
    event.event.as_deref() == Some("response.subscription_usage")
        || value.is_some_and(|v| {
            v["type"] == "response.subscription_usage"
                || (v["type"].is_null() && v["subscription"].is_object())
        })
}

fn valid_subscription_receipt(value: &Value) -> bool {
    crate::domain::muse::subscription_snapshot(
        None,
        &value["subscription"],
        crate::infra::time::now_ms() as i64,
    )
    .is_some()
}

// Stop decoding exactly at the terminal. A new event, invalid UTF-8 or an
// overlong receipt in the same HTTP chunk cannot invalidate a completed reply.
fn muse_frame_batch(
    decoder: &mut SseEventDecoder,
    input: &mut &[u8],
) -> Result<Vec<super::sse_transport::SseEvent>, super::sse_transport::SseDecodeError> {
    while !input.is_empty() {
        let end = super::sse_transport::next_line_boundary(input, true)
            .map_or(input.len(), |(i, n)| i + n);
        let (line, rest) = input.split_at(end);
        *input = rest;
        let events = decoder.push(line)?;
        if !events.is_empty() {
            return Ok(events);
        }
    }
    Ok(Vec::new())
}

// A structurally empty subscription can precede a filled receipt. Never scan
// past a different generation, a failed event, or ambiguous heartbeat data.
fn tail_receipt(
    decoder: &mut SseEventDecoder,
    chunk: Option<&[u8]>,
    scope: &mut ReceiptScope,
) -> Result<Option<Value>, ()> {
    let mut rest = chunk.unwrap_or_default();
    loop {
        let events = if chunk.is_some() {
            muse_frame_batch(decoder, &mut rest)
        } else {
            decoder.finish()
        }
        .map_err(|_| ())?;
        for event in events {
            if event.unknown_fields != 0 {
                return Err(());
            }
            if !event.has_data {
                if event.comment_lines > 0
                    && event.event.is_none()
                    && event.id.is_none()
                    && event.retry.is_none()
                {
                    continue;
                }
                return Err(());
            }
            let value: Value = serde_json::from_slice(&event.data).map_err(|_| ())?;
            if matches!(event.event.as_deref(), None | Some("ping"))
                && value["type"] == "ping"
                && value.as_object().is_some_and(|v| v.len() == 1)
            {
                continue;
            }
            if scope.receipt(&event, &value)? {
                return Ok(Some(value));
            }
        }
        if rest.is_empty() {
            return Ok(None);
        }
    }
}

fn read_late_subscription(
    mut source: impl futures_util::Stream<Item = Result<Bytes, reqwest::Error>> + Send + Unpin + 'static,
    decoder: SseEventDecoder,
    buffered: &[u8],
    observation: ModelObservation,
    mut scope: ReceiptScope,
) {
    // The response has already succeeded. Do not delay delivery, replay, or
    // retain the rest of the request while looking for a separate receipt.
    static READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
    const LIMIT: usize = RECEIPT_LIMIT;
    let Ok(permit) = READERS.try_acquire() else {
        return;
    };
    let Some(mut decoder) = decoder.into_bounded_tail(LIMIT) else {
        return;
    };
    let mut remaining = LIMIT - decoder.retained_bytes();
    let buffered = Bytes::copy_from_slice(&buffered[..buffered.len().min(remaining)]);
    remaining -= buffered.len();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(250);
    let state = std::sync::Arc::downgrade(&observation.state);
    let account = observation.account;
    tokio::spawn(async move {
        let _permit = permit;
        let receipt = tokio::time::timeout_at(deadline, async {
            if let Some(receipt) = tail_receipt(&mut decoder, Some(&buffered), &mut scope).ok()? {
                return Some(receipt);
            }
            for _ in 0..64 {
                if remaining == 0 {
                    break;
                }
                let chunk = source.next().await.transpose().ok()?;
                let bytes = chunk
                    .as_deref()
                    .map(|bytes| &bytes[..bytes.len().min(remaining)]);
                if let Some(receipt) = tail_receipt(&mut decoder, bytes, &mut scope).ok()? {
                    return Some(receipt);
                }
                remaining -= bytes?.len();
            }
            None
        })
        .await;
        drop(source);
        if let (Ok(Some(value)), Some(state)) = (receipt, state.upgrade()) {
            state
                .observe_late_muse_subscription(&account, &value["subscription"])
                .await;
        }
    });
}

async fn decode(
    mut response: reqwest::Response,
    scope: MuseScope,
    streaming: bool,
    observation: ModelObservation,
    attempt: Option<&crate::state::ValueAttemptGuard>,
) -> Result<reqwest::Response, ProxyError> {
    if !response.status().is_success() {
        let (error, usage, evidence) = observation.http_failure(&mut response, attempt).await;
        let mut reply = rejected(&error, &usage);
        if let Some(evidence) = evidence {
            reply.extensions_mut().insert(evidence);
        }
        return Ok(reply);
    }
    let is_sse = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/event-stream"));
    let status = response.status();
    let mut normalized = http::Response::builder().status(status);
    if !is_sse {
        let bytes = crate::infra::http::read_response_body_limited(&mut response, DOCUMENT_LIMIT)
            .await
            .map_err(|_| {
                ProxyError::bad_gateway(
                    "Muse response exceeded the document limit or was interrupted",
                )
            })?;
        let mut doc: Value = serde_json::from_slice(&bytes)
            .map_err(|_| ProxyError::bad_gateway("Invalid Muse Responses document"))?;
        if failed(&doc) {
            return Ok(rejected(
                &observation.error(&doc, None, None).await,
                &safe_usage(&doc),
            ));
        }
        if streaming {
            return Err(ProxyError::bad_gateway(
                "Muse returned JSON to a streaming request",
            ));
        }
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
        observation.success(&doc).await;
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
        let mut prefixes = TextPrefixes::default();
        let mut pending_receipt = None;
        let mut receipts = ReceiptScope::default();
        'frames: loop {
            let chunk = source
                .next()
                .await
                .transpose()
                .map_err(|_| io::Error::other("Muse stream interrupted"))?;
            let mut rest = chunk.as_deref().unwrap_or_default();
            loop {
                let events = if chunk.is_some() {
                    muse_frame_batch(&mut decoder, &mut rest)
                } else {
                    decoder.finish()
                }
                .map_err(io::Error::other)?;
                for event in events {
                    if !event.has_data || event.data == b"[DONE]" {
                        continue;
                    }
                    let value = serde_json::from_slice::<Value>(&event.data);
                    if subscription_event(&event, value.as_ref().ok()) {
                        if pending_receipt.is_none() && !receipts.invalid {
                            match value {
                                Ok(mut v) => match receipts.receipt(&event,&v) {
                                    Ok(true) => pending_receipt = Some(v["subscription"].take()),
                                    Ok(false) => (),
                                    Err(()) => receipts.invalid = true,
                                },
                                Err(_) => receipts.invalid = true,
                            }
                        }
                        continue;
                    }
                    let mut value = value.map_err(io::Error::other)?;
                    if let Some(fields) = value.as_object_mut() {
                        fields.remove("subscription");
                        fields.remove("subscription_usage");
                    }
                    let mut kind = value["type"]
                        .as_str()
                        .or(event.event.as_deref())
                        .unwrap_or("")
                        .to_owned();
                    if matches!(kind.as_str(), "error" | "response.failed") || failed(&value) {
                        let failure = observation.error(&value, None, None).await;
                        let usage = safe_usage(&value);
                        let doc = json!({"type":"response.failed","response":{"status":"failed","error":failure.public(),"usage":usage}});
                        if streaming {
                            yield Bytes::from(format!("event: response.failed\ndata: {doc}\n\n"));
                        } else {
                            yield Bytes::from(doc.to_string());
                        }
                        break 'frames;
                    }
                    if kind == "response.done" {
                        kind = match value["response"]["status"].as_str() {
                            Some("completed") => "response.completed",
                            Some("incomplete") => "response.incomplete",
                            _ => Err(io::Error::other("Invalid Muse response.done status"))?,
                        }
                        .to_owned();
                    }
                    if kind.is_empty()
                        || !kind
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                    {
                        Err(io::Error::other("Invalid Muse event name"))?;
                    }
                    if !value.is_object() {
                        Err(io::Error::other("Invalid Muse response event"))?;
                    }
                    value["type"] = Value::String(kind.clone());
                    receipts.observe(&value);
                    let terminal =
                        matches!(kind.as_str(), "response.completed" | "response.incomplete");
                    if kind == "response.output_item.done" {
                        retained_item_bytes = retained_item_bytes.saturating_add(event.data.len());
                        if retained_item_bytes > DOCUMENT_LIMIT {
                            Err(io::Error::other(
                                "Muse output items exceeded the document limit",
                            ))?;
                        }
                        items.collect_output_item_done(&value);
                    } else if terminal {
                        items.patch_completed_output(&mut value);
                    }
                    let doc = scope
                        .map_event(value)
                        .map_err(|_| io::Error::other("Invalid Muse response event"))?;
                    if terminal {
                        if !doc["response"]["output"].is_array()
                            || doc["response"]["status"].as_str() != kind.strip_prefix("response.")
                        {
                            Err(io::Error::other("Invalid Muse terminal response"))?;
                        }
                        observation.success(&doc["response"]).await;
                    }
                    if streaming {
                        for frame in prefixes.observe(&doc)? {
                            yield frame;
                        }
                    }
                    if terminal {
                        let frame = if streaming {
                            Bytes::from(format!("event: {kind}\ndata: {doc}\n\n"))
                        } else {
                            Bytes::from(serde_json::to_vec(&doc["response"]).map_err(io::Error::other)?)
                        };
                        // The consumer may drop the stream immediately on receiving this frame.
                        if !receipts.invalid {
                            if let Some(subscription) = pending_receipt.take() {
                                observation.state.observe_late_muse_subscription(&observation.account,&subscription).await;
                            } else if chunk.is_some() {
                                read_late_subscription(source, decoder, rest, observation, receipts);
                            }
                        }
                        yield frame;
                        break 'frames;
                    }
                    if streaming {
                        yield Bytes::from(format!("event: {kind}\ndata: {doc}\n\n"));
                    }
                }
                if rest.is_empty() {
                    break;
                }
            }
            if chunk.is_none() {
                Err(io::Error::other(
                    "Muse stream ended before its terminal event",
                ))?;
            }
        }
    };
    let body = body.map(|frame: Result<Bytes, io::Error>| frame);
    if !streaming {
        futures_util::pin_mut!(body);
        let document = body.next().await.and_then(Result::ok).ok_or_else(|| {
            ProxyError::bad_gateway("Muse stream did not produce a valid terminal response")
        })?;
        let result: Value = serde_json::from_slice(&document)
            .map_err(|_| ProxyError::bad_gateway("Invalid Muse result"))?;
        if result["type"] == "response.failed" {
            let failure =
                MuseError::parse(&result, None, None, crate::infra::time::now_ms() as i64);
            return Ok(rejected(&failure, &safe_usage(&result)));
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn muse_tail_uses_the_first_receipt_at_every_byte_boundary() {
        let receipt = |n| {
            format!(
                "data: {}\r\n\r\n",
                json!({"type":"response.subscription_usage","subscription":{"weekly":{"used_percent":n}}})
            )
        };
        let bytes = format!(
            ": 心跳\r\n\r\nevent: ping\ndata: {{\"type\":\"ping\"}}\n\n{}{}",
            receipt(17),
            receipt(91)
        );
        for i in 0..=bytes.len() {
            let mut decoder = SseEventDecoder::new(32 * 1024);
            let (left, right) = bytes.as_bytes().split_at(i);
            let mut scope = ReceiptScope::default();
            let result = tail_receipt(&mut decoder, Some(left), &mut scope)
                .unwrap()
                .or_else(|| tail_receipt(&mut decoder, Some(right), &mut scope).unwrap())
                .unwrap();
            assert_eq!(
                result["subscription"]["weekly"]["used_percent"], 17,
                "split {i}"
            );
        }
        for invalid in [
            "data: {",
            "data: [DONE]",
            "event: error\ndata: {\"type\":\"ping\"}",
            "data: {\"type\":\"response.created\"}",
            "data: {\"type\":\"ping\",\"error\":{}}",
            "event: response.failed",
        ] {
            let mut decoder = SseEventDecoder::new(32 * 1024);
            let bytes = format!("{invalid}\n\n{}", receipt(23));
            assert!(tail_receipt(
                &mut decoder,
                Some(bytes.as_bytes()),
                &mut ReceiptScope::default()
            )
            .is_err());
        }
    }

    #[test]
    fn muse_receipts_require_the_same_generation_and_no_failure_signal() {
        for signal in [
            json!({"error":"problem"}),
            json!({"success":false}),
            json!({"status":"cancelled"}),
            json!({"response_id":"other"}),
            json!({"response":{"id":"other"}}),
            json!({"response":{"status":"failed"}}),
            json!({"response_id":null}),
            json!({"errors":[{"code":401}]}),
        ] {
            let mut scope = ReceiptScope::default();
            scope.observe(&json!({"type":"response.created","response":{"id":"expected"}}));
            let mut doc = json!({"type":"response.subscription_usage","subscription":{"weekly":{"used_percent":79}}});
            doc.as_object_mut()
                .unwrap()
                .extend(signal.as_object().unwrap().clone());
            let bytes = format!("data: {doc}\n\n");
            let mut decoder = SseEventDecoder::new(RECEIPT_LIMIT);
            assert!(
                tail_receipt(&mut decoder, Some(bytes.as_bytes()), &mut scope).is_err(),
                "{signal}"
            );
        }
        let mut scope = ReceiptScope::default();
        let start = json!({"type":"response.created","response":{"id":"same"}});
        scope.observe(&start);
        scope.observe(&start);
        assert!(scope.invalid);
    }

    #[test]
    fn muse_consumption_evidence_prevents_authentication_replay() {
        let e = MuseError {
            status: 401,
            code: "unauthorized",
            reset: None,
            retry: None,
        };
        let failed = rejected(&e, &json!({"input_tokens":17}));
        assert!(failed.extensions().get::<FailureEvidence>().is_some());
        assert_eq!(failed.status(), 401);
        assert!(rejected(&e, &Value::Null)
            .extensions()
            .get::<FailureEvidence>()
            .is_none());
    }

    #[test]
    fn muse_partial_delta_completes_only_the_missing_suffix() {
        let mut prefixes = TextPrefixes::default();
        let item = json!({"type":"message","id":"msg","content":[{"type":"output_text","text":"one two"}]});
        prefixes
            .observe(&json!({"type":"response.output_text.delta","delta":"one"}))
            .unwrap();
        let frames = prefixes
            .observe(&json!({"type":"response.output_item.done","item":item}))
            .unwrap();
        assert_eq!(frames.len(), 1);
        assert!(std::str::from_utf8(&frames[0])
            .unwrap()
            .contains("\" two\""));
        assert!(prefixes
            .observe(&json!({"type":"response.completed","response":{"output":[item]}}))
            .unwrap()
            .is_empty());
    }
    #[test]
    fn muse_request_preserves_explicit_options_and_cleans_only_unsupported_search_fields() {
        let scope = MuseScope([9; 32]);
        let request = json!({"input":"query","reasoning_effort":"high","prompt_cache_retention":" 24h ",
     "include":["reasoning.encrypted_content","output.encrypted_content","web_search_call.results"],
     "tools":[{"type":"web_search_preview","search_content_types":["text"]},{"type":"namespace","name":"custom","tools":[{"type":"web_search","search_content_types":["image"],"filters":{"allowed_domains":["example.com"]}}]}]});
        let (raw, _) = scope.prepare(&Bytes::from(request.to_string())).unwrap();
        let doc: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(doc["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(doc["reasoning"]["effort"], "high");
        assert_eq!(doc["prompt_cache_retention"], "24h");
        assert_eq!(doc["tools"][0], request["tools"][0]);
        assert_eq!(
            doc["tools"][1]["tools"][0],
            json!({"type":"web_search","filters":{"allowed_domains":["example.com"]}})
        );
    }
}
