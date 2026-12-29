//! Recover only an explicit, pre-generation Responses rejection. A successful
//! replay teaches this process which reasoning the current account cannot open.
use super::*;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

pub(in crate::proxy) const CODE: &str = "invalid_encrypted_content";
pub(in crate::proxy) const HISTORY: &str = "conversation_history_unreadable";
pub(in crate::proxy) const MESSAGE: &str = "这段对话的历史是在另一个账号上压缩的，现在的账号打不开。请新开一段对话。 This conversation was compacted on another account and can't be opened here. Start a new conversation.";

pub(in crate::proxy) fn rejection(v: &Value) -> bool {
    let response = &v["response"];
    let Some(error) = response_semantics::nested_non_null_error(response)
        .or_else(|| response_semantics::nested_non_null_error(v))
        .or_else(|| {
            (v["type"] == "error"
                || ((v["type"].is_null() || v["type"] == "invalid_request_error")
                    && v.get("code").is_some()))
            .then_some(v)
        })
    else {
        return false;
    };
    let code = match error.get("code") {
        None | Some(Value::Null) => "",
        Some(Value::String(s)) => s.trim(),
        _ => return false,
    };
    if code != CODE {
        if !matches!(code, "" | "invalid_request_error") {
            return false;
        }
        let msg = error["message"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !msg.contains("encrypted content")
            || ![
                "could not be verified",
                "could not be decrypted",
                "did not match the target organization",
            ]
            .iter()
            .any(|phrase| msg.contains(phrase))
        {
            return false;
        }
    }
    no_generation(v)
        && no_output(error)
        && [v, response, error, &v["body"], &response["body"]]
            .iter()
            .all(|obj| {
                [&obj["status"], &obj["status_code"]]
                    .iter()
                    .all(|s| s.is_null() || **s == 400 || **s == "400" || **s == "failed")
            })
}

fn no_output(obj: &Value) -> bool {
    [
        "output",
        "output_text",
        "item",
        "delta",
        "content",
        "choices",
        "data",
        "tool_calls",
        "candidates",
    ]
    .iter()
    .all(|key| {
        let x = &obj[*key];
        x.is_null() || x.as_array().is_some_and(Vec::is_empty) || x.as_str() == Some("")
    })
}

// A buffered lifecycle event can itself contain output or usage.
pub(in crate::proxy) fn no_generation(v: &Value) -> bool {
    !crate::domain::usage::value_pricing::contains_usage(v)
        && [v, &v["response"], &v["body"], &v["response"]["body"]]
            .into_iter()
            .all(no_output)
}

pub(super) fn safe_prelude(bytes: &[u8]) -> bool {
    serde_json::from_slice(bytes).is_ok_and(|v| no_generation(&v))
}

pub(super) fn http_rejection(status: StatusCode, bytes: &[u8]) -> bool {
    status == StatusCode::BAD_REQUEST && serde_json::from_slice(bytes).is_ok_and(|v| rejection(&v))
}

pub(super) fn eligible(execution: &ProviderExecution) -> bool {
    (execution.driver_is("oauth.openai_codex") || openai_key::enabled(execution))
        && !crate::state::token_market::active()
}

fn has_sealed_field(body: &Bytes) -> bool {
    std::str::from_utf8(body).is_ok_and(|s| s.contains("encrypted_content"))
}

// The adapter itself asks for `reasoning.encrypted_content`, so the name alone
// says nothing about the history the caller sent.
fn has_sealed_item(body: &Bytes) -> bool {
    if !has_sealed_field(body) {
        return false;
    }
    serde_json::from_slice::<Value>(body).is_ok_and(|mut value| strip(&mut value, |_| true) > 0)
}

type Hash = [u8; 32];
type Stamp = (Instant, u64);
const PER_ACCOUNT: usize = 4096;
const TOTAL: usize = 65536;
const IDLE: Duration = Duration::from_secs(86400);

fn scope(execution: &ProviderExecution, context: &UsageLogContext) -> Option<Hash> {
    let share = context.share_id.as_deref()?;
    let stored = &execution.stored;
    let (id, generation) = execution
        .managed_account_identity_target()
        .map(|(_, id, generation)| (id, generation))
        .unwrap_or((
            execution
                .managed_account_id()
                .unwrap_or(&stored.provider.id),
            stored.resource.credential_generation,
        ));
    let mut hash = Sha256::new();
    for key in [share, execution.plan.driver_id.as_str(), id] {
        hash.update((key.len() as u64).to_be_bytes());
        hash.update(key);
    }
    hash.update(generation.to_be_bytes());
    Some(hash.finalize().into())
}

#[derive(Default)]
struct Cache {
    clock: u64,
    entries: HashMap<(Hash, Hash), Stamp>,
    order: BTreeSet<(Stamp, Hash, Hash)>,
    groups: HashMap<Hash, BTreeSet<(Stamp, Hash)>>,
}
static CACHE: OnceLock<StdMutex<Cache>> = OnceLock::new();

impl Cache {
    fn remove(&mut self, scope: Hash, key: Hash) {
        if let Some(stamp) = self.entries.remove(&(scope, key)) {
            self.order.remove(&(stamp, scope, key));
            if let Some(group) = self.groups.get_mut(&scope) {
                group.remove(&(stamp, key));
                if group.is_empty() {
                    self.groups.remove(&scope);
                }
            }
        }
    }
    fn expire(&mut self, now: Instant) {
        while let Some(&((last, _), scope, key)) = self.order.first() {
            if now.saturating_duration_since(last) < IDLE {
                break;
            }
            self.remove(scope, key);
        }
    }
    fn touch(&mut self, scope: Hash, key: Hash, now: Instant) {
        self.remove(scope, key);
        self.clock += 1;
        let stamp = (now, self.clock);
        self.entries.insert((scope, key), stamp);
        self.order.insert((stamp, scope, key));
        let group = self.groups.entry(scope).or_default();
        group.insert((stamp, key));
        if group.len() > PER_ACCOUNT {
            let (_, first) = *group.first().unwrap();
            self.remove(scope, first);
        }
        if self.order.len() > TOTAL {
            let (_, s, k) = *self.order.first().unwrap();
            self.remove(s, k);
        }
    }
}

// Only entire sealed reasoning items are disposable. Never walk into a
// message, a tool argument/result or a compaction item.
fn strip(body: &mut Value, mut discard: impl FnMut(Hash) -> bool) -> usize {
    let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return 0;
    };
    let before = input.len();
    input.retain(|item| {
        item["type"] != "reasoning"
            || !item["encrypted_content"]
                .as_str()
                .is_some_and(|text| !text.is_empty() && discard(Sha256::digest(text).into()))
    });
    before - input.len()
}

#[derive(Default, Clone)]
pub(super) struct History {
    removed: usize,
    pending: Option<(Option<Hash>, Arc<[Hash]>)>,
}
impl std::fmt::Debug for History {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("History")
            .field("removed", &self.removed)
            .finish()
    }
}
impl History {
    pub(super) fn retried(&self) -> bool {
        self.pending.is_some()
    }

    fn cached(&self, execution: &ProviderExecution, context: &UsageLogContext) -> Option<Hash> {
        let cache = CACHE.get()?;
        let id = scope(execution, context)?;
        let mut cache = cache.lock().ok()?;
        cache.expire(Instant::now());
        cache.groups.contains_key(&id).then_some(id)
    }
    fn filter(&mut self, execution: &ProviderExecution, id: Hash, body: &mut Value) -> bool {
        let count = strip(body, |key| {
            let Some(mut cache) = CACHE.get().and_then(|c| c.lock().ok()) else {
                return false;
            };
            let now = Instant::now();
            cache.expire(now);
            if !cache.entries.contains_key(&(id, key)) {
                return false;
            }
            cache.touch(id, key, now);
            true
        });
        if count == 0 {
            return false;
        }
        self.record(execution, count, false);
        true
    }
    fn record(&mut self, execution: &ProviderExecution, count: usize, retry: bool) {
        self.removed = if retry { self.removed + count } else { count };
        tracing::info!(provider_id=%execution.stored.provider.id, removed=count, retry, "removed rejected Responses reasoning");
        codex_ws_turn::removed(self.removed);
    }
    pub(super) fn filter_bytes(
        &mut self,
        execution: &ProviderExecution,
        context: &UsageLogContext,
        body: &mut Bytes,
    ) -> Result<(), ProxyError> {
        // No body scan, parse or copy on a cache miss.
        let Some(id) = self.cached(execution, context) else {
            return Ok(());
        };
        if !has_sealed_field(body) {
            return Ok(());
        }
        let mut value = serde_json::from_slice(body)?;
        if self.filter(execution, id, &mut value) {
            *body = serde_json::to_vec(&value)?.into();
        }
        Ok(())
    }
    pub(super) fn filter_frame(
        &mut self,
        execution: &ProviderExecution,
        context: &UsageLogContext,
        body: &mut Value,
    ) -> bool {
        eligible(execution)
            && self
                .cached(execution, context)
                .is_some_and(|id| self.filter(execution, id, body))
    }
    // An image heartbeat commits the downstream before the first upstream
    // event. Keep the existing buffered path available until rejection is ruled out.
    pub(super) fn needs_preflight(&self, body: &Bytes) -> bool {
        self.removed > 0 || has_sealed_item(body)
    }
    pub(super) fn annotate(&self, response: &mut Response) {
        if self.removed > 0 {
            response.headers_mut().insert(
                "x-tokenswitch-removed-reasoning",
                HeaderValue::from(self.removed),
            );
        }
    }
    pub(super) fn success(&self) {
        let Some((Some(scope), keys)) = &self.pending else {
            return;
        };
        if let Ok(mut cache) = CACHE.get_or_init(Default::default).lock() {
            let now = Instant::now();
            cache.expire(now);
            for key in keys.iter() {
                cache.touch(*scope, *key, now);
            }
        }
    }
}

impl ForwardAttemptContext {
    // The caller has inspected the original rejection before any logging,
    // translation or delivery. Reserve exactly the same binding as overflow.
    async fn after_sealed_rejection(
        &self,
        execution: &ProviderExecution,
        context: &mut UsageLogContext,
        mut sent: Value,
        guard: &mut Option<crate::state::ValueAttemptGuard>,
    ) -> Result<Option<(Self, Value)>, ProxyError> {
        if !eligible(execution)
            || self.commit_guard.is_committed()
            || codex_ws_turn::output_started()
        {
            return Ok(None);
        }
        let mut hashes = VecDeque::new();
        let count = strip(&mut sent, |key| {
            if hashes.len() == PER_ACCOUNT {
                hashes.pop_front();
            }
            hashes.push_back(key);
            true
        });
        let unreadable = sent["input"].as_array().is_some_and(|input| {
            input
                .iter()
                .any(|item| item["type"] == "compaction" || !item["encrypted_content"].is_null())
        });
        // A compacted history without reasoning has nothing to remove, but the
        // caller still needs to hear why this account cannot open it.
        if count == 0 && self.history.removed == 0 && !unreadable {
            return Ok(None);
        }
        if let Some(attempt) = guard.as_ref() {
            attempt.mark_upstream_error();
        }
        context.failure_kind = Some("upstream_declared_rejection".into());
        if count == 0 || self.history.retried() {
            if unreadable {
                return Err(ProxyError::bad_request(MESSAGE));
            }
            return Ok(None);
        }
        let Some(mut next) = self.next_for(
            execution,
            self.body_retry_stage,
            "body",
            CODE,
            RecoveryStage::Reasoning,
            DelaySource::Immediate,
        ) else {
            return Ok(None);
        };
        if guard.is_some() && !settle_value_attempt_before_retry(guard).await {
            return Ok(None);
        }
        next.history.pending = Some((scope(execution, context), Vec::from(hashes).into()));
        next.history.record(execution, count, true);
        Ok(Some((next, sent)))
    }
    pub(super) async fn retry_sealed_http(
        &self,
        execution: &ProviderExecution,
        context: &mut UsageLogContext,
        sent: &Bytes,
        guard: &mut Option<crate::state::ValueAttemptGuard>,
    ) -> Result<Option<Self>, ProxyError> {
        let Some((mut next, body)) = self
            .after_sealed_rejection(execution, context, serde_json::from_slice(sent)?, guard)
            .await?
        else {
            return Ok(None);
        };
        next.codex_body_override = Some(serde_json::to_vec(&body)?.into());
        Ok(Some(next))
    }
}

// Keep only the outer envelope of a nested create. The bridge already owns
// the effective body of this turn, so the normal path needs no second copy.
#[derive(Default)]
pub(super) struct Frame {
    pub(super) outer: Option<Value>,
    pub(super) binary: bool,
}
impl Frame {
    pub(super) fn encode(&mut self, mut body: Value) -> TungsteniteMessage {
        if let Some(mut outer) = self.outer.take() {
            outer["response"] = body;
            body = outer;
        } else {
            body["type"] = json!("response.create");
        }
        let data = body.to_string();
        if self.binary {
            TungsteniteMessage::Binary(data.into_bytes())
        } else {
            TungsteniteMessage::Text(data)
        }
    }
}

impl ForwardAttemptContext {
    pub(super) async fn retry_sealed_turn(
        &mut self,
        execution: &ProviderExecution,
        turn: &mut ResponsesWebsocketUsageTurn,
        sent: Value,
    ) -> Result<Option<Value>, ProxyError> {
        if turn.usage.has_observation() || turn.first_token_ms.is_some() {
            return Ok(None);
        }
        let Some((next, body)) = self
            .after_sealed_rejection(
                execution,
                &mut turn.request_context,
                sent,
                &mut turn.value_attempt,
            )
            .await?
        else {
            return Ok(None);
        };
        *self = next;
        record_forward_retry(ProxyRoute::CodexResponses, "body", CODE);
        turn.record_retry("body", CODE);
        codex_ws_turn::begin_attempt();
        Ok(Some(body))
    }
    pub(super) async fn retry_sealed_fallback(
        &mut self,
        execution: &ProviderExecution,
        turn: &mut Option<ResponsesWebsocketUsageTurn>,
        sent: &Bytes,
    ) -> Result<bool, ProxyError> {
        let Some(turn) = turn.as_mut() else {
            return Ok(false);
        };
        let Some(body) = self
            .retry_sealed_turn(execution, turn, serde_json::from_slice(sent)?)
            .await?
        else {
            return Ok(false);
        };
        self.codex_body_override = Some(serde_json::to_vec(&body)?.into());
        Ok(true)
    }
}

// Check a queued close/interrupt before starting another generation. The
// regular bridge continues to serve the downstream during the write itself.
pub(super) async fn connected(downstream: &mut ResponsesClient) -> bool {
    matches!(
        wait_codex_http_fallback(downstream, tokio::task::yield_now(), |_| None).await,
        Ok(CodexHttpFallbackWait::Ready(()))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_pre_generation_errors_are_replayable() {
        for code in [Value::Null, json!(""), json!("invalid_request_error")] {
            for msg in [
                "could not be verified",
                "could not be decrypted",
                "organization_id did not match the target organization",
            ] {
                let error = json!({"code":code,"message":format!("The encrypted content {msg}.")});
                assert!(rejection(&json!({"error":error})));
                assert!(rejection(
                    &json!({"type":"response.failed","response":{"error":error,"status":"failed","output":[],"usage":null}})
                ));
                assert!(rejection(
                    &json!({"type":"error","status":400,"body":{"error":error}})
                ));
                assert!(!rejection(
                    &json!({"input":[{"role":"user","content":error["message"]}]})
                ));
            }
        }
        for response in [
            json!({"usage":{"input_tokens":0}}),
            json!({"output":[{"type":"function_call"}]}),
        ] {
            assert!(!no_generation(
                &json!({"type":"response.created","response":response})
            ));
        }
        let err = json!({"code":CODE});
        for v in [
            json!({"error":{"code":"bad_request","message":"encrypted content could not be verified"}}),
            json!({"error":{"code":"invalid_request_error","message":"could not be decrypted"}}),
            json!({"error":{"message":"encrypted content"}}),
            json!({"error":err,"usage":{"input_tokens":0}}),
            json!({"error":err,"response":{"usage":{"output_tokens":1}}}),
            json!({"error":err,"response":{"output":[{"type":"function_call"}]}}),
            json!({"type":"error","error":err,"status":429}),
            json!({"type":"error","error":err,"status_code":503}),
            json!({"message":CODE}),
        ] {
            assert!(!rejection(&v));
        }
        let payload = json!({"error":err}).to_string();
        for status in [200, 401, 403, 422, 429, 500, 503] {
            assert!(!http_rejection(
                StatusCode::from_u16(status).unwrap(),
                payload.as_bytes()
            ));
        }
        assert!(http_rejection(StatusCode::BAD_REQUEST, payload.as_bytes()));
    }

    #[test]
    fn only_a_sealed_item_delays_the_image_heartbeat() {
        let preflight = |body: Value| {
            History::default().needs_preflight(&serde_json::to_vec(&body).unwrap().into())
        };
        let include = json!(["reasoning.encrypted_content"]);
        assert!(!preflight(json!({"input":"draw","include":include})));
        assert!(!preflight(
            json!({"input":[{"type":"message","content":"encrypted_content"}],"include":include})
        ));
        assert!(!preflight(
            json!({"input":[{"type":"compaction","encrypted_content":"A"}]})
        ));
        assert!(preflight(
            json!({"input":[{"type":"reasoning","encrypted_content":"A"}],"include":include})
        ));
    }

    #[test]
    fn filtering_preserves_every_other_item_and_never_visits_nested_data() {
        let mut body = json!({"input":[
            {"type":"reasoning","summary":[{"text":"plain"}]},
            {"type":"reasoning","encrypted_content":null},
            {"type":"compaction","encrypted_content":"A1"},
            {"type":"message","content":[{"type":"reasoning","encrypted_content":"A1"}]},
            {"type":"function_call_output","output":"encrypted_content","encrypted_content":"A1"}
        ],"model":"gpt-5.4","prompt_cache_key":"old"});
        let expected = body.clone();
        assert_eq!(strip(&mut body, |_| true), 0);
        for n in 1..=2 {
            body["input"].as_array_mut().unwrap().insert(1,json!({"type":"reasoning","encrypted_content":format!("A{n}"),"id":"rs_1","summary":[]}));
        }
        assert_eq!(strip(&mut body, |_| true), 2);
        assert_eq!(body, expected);
    }

    #[test]
    fn bounded_cache_obeys_group_and_global_lru_and_idle_deadlines() {
        let mut cache = Cache::default();
        let now = Instant::now();
        let id = [0; 32];
        let key = |i: usize| -> Hash { Sha256::digest(i.to_be_bytes()).into() };
        for i in 0..PER_ACCOUNT {
            cache.touch(id, key(i), now);
        }
        cache.touch(id, key(0), now);
        cache.touch(id, key(PER_ACCOUNT), now);
        assert!(!cache.entries.contains_key(&(id, key(1))));
        assert!(cache.entries.contains_key(&(id, key(0))));
        for i in PER_ACCOUNT..=TOTAL {
            cache.touch(key(i / PER_ACCOUNT), key(i), now);
        }
        assert_eq!(cache.order.len(), TOTAL);
        assert_eq!(cache.entries.len(), TOTAL);
        assert!(!cache.entries.contains_key(&(id, key(2))));
        cache.touch(id, key(0), now + Duration::from_secs(1));
        cache.expire(now + IDLE);
        assert_eq!(cache.entries.len(), 1);
        cache.expire(now + IDLE + Duration::from_secs(1));
        assert!(cache.order.is_empty() && cache.groups.is_empty());
    }

    #[tokio::test]
    async fn a_closed_client_never_starts_a_second_create() {
        let (input, inbound) = tokio::sync::mpsc::channel(1);
        let (outbound, _output) = tokio::sync::mpsc::channel(1);
        let mut downstream = ResponsesClient::Stream {
            id: String::new(),
            inbound,
            outbound,
        };
        drop(input);
        assert!(!connected(&mut downstream).await);
    }
}
