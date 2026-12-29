//! Recent, private Share outcomes. These are observations of individual requests,
//! never evidence of which CLI task (title, main turn, etc.) a caller intended.
//! No inference, billing, routing or admission decision reads this book.
use super::{base_model_id, diagnostic_category, errors, evidence};
use crate::{
    domain::{
        providers::{model::AppKind, runtime::ProviderRuntimePlan},
        sharing::shares::Share,
        usage::store::UsageLogContext,
    },
    proxy::{
        provider_ops::ProviderExecution, router::ProxyRoute, streaming::StreamUsageResult,
        ProxyError,
    },
    state::ServerState,
};
use hmac::{Hmac, Mac};
use serde::Serialize;
use sha2::Sha256;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

pub(crate) const WINDOW_MS: i64 = 600_000;
const TOTAL: usize = 512;
const SHARE_LIMIT: usize = 128;
const PERSON_LIMIT: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Scope {
    share: [u8; 32],
    actor: [u8; 32],
    binding: [u8; 32],
}

pub(crate) struct Book {
    key: [u8; 32],
    entries: Mutex<VecDeque<Entry>>,
}

impl std::fmt::Debug for Book {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZenObservations").finish_non_exhaustive()
    }
}

impl Default for Book {
    fn default() -> Self {
        Self {
            key: rand::random(),
            entries: Mutex::default(),
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Observation {
    #[serde(skip)]
    request: Option<[u8; 32]>,
    at_ms: i64,
    client: &'static str,
    version: Option<String>,
    surface: &'static str,
    operation: &'static str,
    outcome: &'static str,
    cause: Option<&'static str>,
    upstream_status: Option<u16>,
    attempts: u8,
    model_check: &'static str,
    first_token_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    diagnostics: Option<Diagnostics>,
    wait_until_ms: Option<i64>,
    retryable: Option<bool>,
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Diagnostics {
    reason: Option<&'static str>,
    #[serde(flatten)]
    stages: evidence::Stages,
}

fn failure_reason(message: &str) -> Option<&'static str> {
    let message = message
        .strip_prefix("proxy upstream request failed: ")
        .unwrap_or(message);
    if message.starts_with("OpenCode Zen inconsistent or invalid usage counters; ") {
        return match message.split("; ").nth(1)? {
            "reason=field_type" => Some("usage_type"),
            "reason=alias_conflict" => Some("usage_alias"),
            "reason=cache_conflict" => Some("usage_cache"),
            "reason=reasoning_exceeds_output" => Some("usage_reasoning"),
            "reason=total_conflict" => Some("usage_total"),
            "reason=snapshot_conflict" => Some("usage_snapshot"),
            "reason=overflow" => Some("usage_overflow"),
            _ => None,
        };
    }
    if message.starts_with("OpenCode Zen upstream ") {
        return message.split("; ").find_map(|part| match part {
            "category=context_limit" => Some("context_limit"),
            "category=parameter_rejected" => Some("parameter_rejected"),
            _ => None,
        });
    }
    match message {
        "OpenCode Zen unsupported Responses output event" => Some("unsupported_event"),
        "OpenCode Zen inconsistent native function call" => Some("tool_conflict"),
        "OpenCode Zen finished without a visible answer or tool call" => Some("empty_answer"),
        "OpenCode Zen finished with reasoning only" => Some("reasoning_only"),
        "OpenCode Zen stream ended before [DONE]"
        | "OpenCode Zen missing Responses terminal"
        | "OpenCode Zen missing Messages terminal"
        | "OpenCode Zen incomplete SSE event at EOF" => Some("missing_terminal"),
        "OpenCode Zen stream deadline exceeded" => Some("stream_timeout"),
        _ => None,
    }
}

struct Entry {
    scope: Scope,
    event: Observation,
}

impl Observation {
    pub(crate) fn legacy(&mut self) {
        self.diagnostics = None;
    }

    fn slot(&self) -> &'static str {
        match self.outcome {
            "completed" => "success",
            "local_cooldown" | "local_capacity" | "preflight" => "local",
            _ => "failure",
        }
    }
}

impl Book {
    fn digest(&self, values: &[&str]) -> [u8; 32] {
        let mut mac =
            Hmac::<Sha256>::new_from_slice(&self.key).expect("HMAC accepts a 32-byte key");
        for value in values {
            mac.update(&(value.len() as u64).to_be_bytes());
            mac.update(value.as_bytes());
        }
        mac.finalize().into_bytes().into()
    }

    pub(crate) fn scope(
        &self,
        share: &Share,
        actor: &str,
        installation: &str,
        binding: (AppKind, &str),
        plan: &ProviderRuntimePlan,
        model: &str,
    ) -> Scope {
        Scope {
            share: self.digest(&["share", &share.id]),
            actor: self.digest(&["actor", &share.id, &actor.trim().to_ascii_lowercase()]),
            binding: self.digest(&[
                "binding",
                &share.created_at_ms.to_string(),
                &share.config_revision.to_string(),
                installation,
                binding.0.as_str(),
                binding.1,
                &plan.provider_revision.to_string(),
                &plan.runtime_fingerprint,
                base_model_id(model),
            ]),
        }
    }

    fn record(&self, scope: Scope, event: Observation) {
        // A busy observer may drop a sample. Never block the upstream path.
        let Ok(mut entries) = self.entries.try_lock() else {
            return;
        };
        let now = chrono::Utc::now().timestamp_millis();
        entries.retain(|item| now.saturating_sub(item.event.at_ms) < WINDOW_MS);
        if event.request.is_some()
            && entries
                .iter()
                .any(|item| item.scope == scope && item.event.request == event.request)
        {
            return;
        }
        let same = |item: &Entry| {
            item.scope == scope
                && item.event.client == event.client
                && item.event.surface == event.surface
                && item.event.operation == event.operation
                && item.event.slot() == event.slot()
        };
        if let Some(index) = entries.iter().position(same) {
            if entries[index].event.at_ms > event.at_ms {
                return;
            }
            entries.remove(index);
        }
        for (limit, matches) in [
            (
                PERSON_LIMIT,
                (|s: &Scope| s.actor) as fn(&Scope) -> [u8; 32],
            ),
            (SHARE_LIMIT, |s: &Scope| s.share),
        ] {
            let id = matches(&scope);
            if entries.iter().filter(|e| matches(&e.scope) == id).count() >= limit {
                if let Some(index) = entries.iter().position(|e| matches(&e.scope) == id) {
                    entries.remove(index);
                }
            }
        }
        if entries.len() >= TOTAL {
            entries.pop_front();
        }
        entries.push_back(Entry { scope, event });
    }

    pub(crate) fn recent(&self, scope: Scope) -> Vec<Observation> {
        let Ok(mut entries) = self.entries.lock() else {
            return vec![];
        };
        let now = chrono::Utc::now().timestamp_millis();
        entries.retain(|e| (0..WINDOW_MS).contains(&now.saturating_sub(e.event.at_ms)));
        entries
            .iter()
            .rev()
            .filter(|e| e.scope == scope)
            .map(|e| e.event.clone())
            .collect()
    }
}

// Exactly one owner follows the stream. Early failures settle in the wrapper,
// while dropping a partially-read stream records cancellation only once.
#[derive(Default)]
pub(in crate::proxy) struct Trace(Option<(Arc<Book>, Scope, Observation)>);

impl Trace {
    pub(in crate::proxy) fn start(
        state: &ServerState,
        ctx: &UsageLogContext,
        execution: &ProviderExecution,
        route: ProxyRoute,
        model: &str,
    ) -> Self {
        let (Some(id), Some(actor), Some(client)) = (&ctx.share_id, &ctx.user_email, &ctx.client)
        else {
            return Self::default();
        };
        if ctx.is_health_check
            || actor.trim().is_empty()
            || ctx.data_source.as_deref() != Some("router_share")
        {
            return Self::default();
        }
        let Ok(config) = state.config.try_read() else {
            return Self::default();
        };
        let Some(identity) = config.router.identity.as_ref() else {
            return Self::default();
        };
        let Ok(shares) = state.shares.try_read() else {
            return Self::default();
        };
        let Some(share) = shares.get(id) else {
            return Self::default();
        };
        let stored = &execution.stored;
        if !share
            .bindings
            .iter()
            .any(|b| b.app == stored.app && b.provider_id == stored.provider.id)
        {
            return Self::default();
        }
        let surface = match route {
            ProxyRoute::ClaudeMessages => "messages",
            ProxyRoute::CodexChatCompletions => "chat",
            ProxyRoute::CodexResponses => "responses",
            _ => return Self::default(),
        };
        let book = &state.zen_observations;
        let scope = book.scope(
            share,
            actor,
            &identity.installation_id,
            (stored.app, &stored.provider.id),
            &execution.plan,
            model,
        );
        let client_key = match client.family.as_str() {
            "opencode" => "opencode",
            "codex" => "codex",
            "claude-code" => "claude-code",
            _ => "other",
        };
        Self(Some((
            book.clone(),
            scope,
            Observation {
                request: ctx
                    .request_id
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(|id| book.digest(&["request", id])),
                at_ms: 0,
                client: client_key,
                version: (client_key != "other")
                    .then(|| client.version.clone())
                    .flatten(),
                surface,
                operation: "request",
                outcome: "cancelled",
                cause: None,
                upstream_status: None,
                attempts: 0,
                model_check: "unknown",
                first_token_ms: None,
                diagnostics: Some(Diagnostics::default()),
                wait_until_ms: None,
                retryable: None,
            },
        )))
    }

    pub(in crate::proxy) fn measure(&mut self, stages: evidence::Stages) {
        if let Some((_, _, e)) = &mut self.0 {
            if let Some(details) = &mut e.diagnostics {
                details.stages = stages;
            }
        }
    }

    pub(in crate::proxy) fn sending(&mut self) {
        if let Some((_, _, e)) = &mut self.0 {
            e.attempts = e.attempts.saturating_add(1);
            e.upstream_status = None;
        }
    }

    pub(in crate::proxy) fn response(&mut self, status: u16) {
        if let Some((_, _, e)) = &mut self.0 {
            e.upstream_status = Some(status);
        }
    }

    // Preserve evidence even when a later SSE frame fails or the caller drops
    // the stream. Do not infer a terminal result from a successful HTTP status.
    pub(in crate::proxy) fn progress(&mut self, first: Option<u128>) {
        if let Some((_, _, e)) = &mut self.0 {
            e.first_token_ms = first.and_then(|v| v.try_into().ok());
        }
    }

    pub(in crate::proxy) fn fail(&mut self, error: &ProxyError) {
        if let Some((_, _, e)) = &mut self.0 {
            let msg = error.client_message();
            if let Some(details) = &mut e.diagnostics {
                details.reason = failure_reason(msg);
            }
            e.outcome = diagnostic_category(msg).unwrap_or(
                match (e.attempts, e.upstream_status, error.status.as_u16()) {
                    (0, _, _) => "preflight",
                    (_, None, _) => "transport",
                    (_, _, 429) => "rate_limit",
                    (_, _, 401 | 403) => "access",
                    (_, Some(200..=299), _) => "stream_error",
                    _ => "upstream_error",
                },
            );
            e.cause = errors::cooldown_cause(msg);
            e.wait_until_ms = error
                .retry_after_seconds()
                .map(|s| chrono::Utc::now().timestamp_millis() + s.min(86400) as i64 * 1000);
            e.retryable = Some(error.retryable());
        }
        self.finish();
    }

    pub(in crate::proxy) fn complete(
        &mut self,
        receipt: &StreamUsageResult,
        model: &str,
        output: evidence::Output,
        incomplete: bool,
        first: Option<u128>,
    ) {
        if let Some((_, _, e)) = &mut self.0 {
            e.operation = if output.tool {
                "tool_call"
            } else if output.text {
                "text"
            } else {
                "request"
            };
            e.first_token_ms = first.and_then(|v| v.try_into().ok());
            e.model_check = if evidence::matches_model(receipt, model) {
                "matched"
            } else if receipt.response_model.conflict
                || receipt
                    .response_model
                    .model
                    .as_deref()
                    .is_some_and(|id| id != base_model_id(model))
            {
                "mismatch"
            } else {
                "unknown"
            };
            e.outcome = if incomplete
                || receipt.parse_error
                || receipt.response_model.service_tier_conflict
                || !output.present()
            {
                "incomplete"
            } else if output.refusal {
                "refused"
            } else if e.model_check != "matched" {
                "unverified"
            } else {
                "completed"
            };
        }
        self.finish();
    }

    pub(in crate::proxy) fn stream_error(&mut self) {
        if let Some((_, _, e)) = &mut self.0 {
            e.outcome = "stream_error";
        }
        self.finish();
    }

    fn finish(&mut self) {
        if let Some((book, scope, mut event)) = self.0.take() {
            event.at_ms = chrono::Utc::now().timestamp_millis();
            book.record(scope, event);
        }
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::StatusCode;
    fn scope(person: u8, binding: u8) -> Scope {
        Scope {
            share: [0; 32],
            actor: [person; 32],
            binding: [binding; 32],
        }
    }
    fn trace(book: &Arc<Book>, scope: Scope) -> Trace {
        Trace(Some((
            book.clone(),
            scope,
            Observation {
                request: None,
                at_ms: 0,
                client: "opencode",
                version: Some("1.19.5".into()),
                surface: "chat",
                operation: "request",
                outcome: "cancelled",
                cause: None,
                upstream_status: None,
                attempts: 0,
                model_check: "unknown",
                first_token_ms: None,
                diagnostics: Some(Diagnostics::default()),
                wait_until_ms: None,
                retryable: None,
            },
        )))
    }

    #[test]
    fn zen_diagnostics_v2_never_expose_unreviewed_error_details_to_either_version() {
        let book = Arc::new(Book::default());
        let user = scope(1, 1);
        let mut t = trace(&book, user);
        t.sending();
        t.response(200);
        t.measure(evidence::Stages {
            queue_ms: Some(12),
            ..Default::default()
        });
        t.fail(&ProxyError::bad_gateway("OpenCode Zen inconsistent or invalid usage counters; reason=alias_conflict; field=private"));
        let mut item = book.recent(user).pop().unwrap();
        let v = serde_json::to_value(&item).unwrap();
        assert_eq!(v["diagnostics"]["reason"], "usage_alias");
        assert_eq!(v["diagnostics"]["queueMs"], 12);
        assert!(!v.to_string().contains("private"));
        item.legacy();
        assert!(serde_json::to_value(item)
            .unwrap()
            .get("diagnostics")
            .is_none());
        assert!(failure_reason("private; category=context_limit").is_none());
    }

    #[test]
    fn zen_observation_gate_cooldown_and_valid_response_are_independent() {
        let book = Arc::new(Book::default());
        let user = scope(1, 1);
        let mut request = trace(&book, user);
        request.sending();
        request.response(429);
        let before = chrono::Utc::now().timestamp_millis();
        let failure=errors::http_failure(StatusCode::TOO_MANY_REQUESTS,
            &http::HeaderMap::from_iter([(http::header::RETRY_AFTER,http::HeaderValue::from_static("3823"))]),
            Some(br#"{"error":{"type":"FreeUsageLimitError","message":"Free models work in OpenCode (https://opencode.ai)"}}"#));
        request.fail(&failure.error);
        drop(request);
        let mut blocked = trace(&book, user);
        blocked.fail(&ProxyError::rate_limited("OpenCode Zen public lane is cooling down; category=local_cooldown; scope=request_profile; cause=free_lane_gate; source_request_ref=private",3822));
        let mut ok = trace(&book, user);
        ok.sending();
        ok.response(200);
        let mut usage = crate::proxy::streaming::StreamUsageAccumulator::new(
            super::super::ZenWire::Chat.semantics(),
        )
        .snapshot();
        usage.response_model.model = Some("chat-free".into());
        ok.complete(
            &usage,
            "chat-free",
            evidence::Output {
                text: true,
                ..Default::default()
            },
            false,
            Some(37),
        );
        let items = book.recent(user);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].outcome, "completed");
        assert_eq!(items[0].first_token_ms, Some(37));
        assert_eq!(
            (items[1].attempts, items[1].upstream_status, items[1].cause),
            (0, None, Some("free_lane_gate"))
        );
        assert_eq!(items[1].retryable, Some(false));
        assert_eq!(
            (
                items[2].attempts,
                items[2].upstream_status,
                items[2].outcome
            ),
            (1, Some(429), "free_lane_gate")
        );
        assert!(items[2].wait_until_ms.unwrap() >= before + 3823000);
        assert!(!serde_json::to_string(&items).unwrap().contains("private"));
        assert!(book.recent(scope(1, 2)).is_empty());
        assert!(book.recent(scope(2, 1)).is_empty());
        assert!(Book::default().recent(user).is_empty());
    }

    #[test]
    fn zen_observation_keeps_first_output_on_late_failure_and_deduplicates() {
        let book = Arc::new(Book::default());
        let user = scope(2, 3);
        let mut response = trace(&book, user);
        response.sending();
        response.response(200);
        response.progress(Some(77));
        response.0.as_mut().unwrap().2.request = Some(book.digest(&["request", "synthetic"]));
        response.fail(&ProxyError::bad_gateway("synthetic stream failure"));
        let mut copy = book.recent(user)[0].clone();
        assert_eq!(copy.first_token_ms, Some(77));
        assert_eq!(copy.upstream_status, Some(200));
        assert_eq!(copy.outcome, "stream_error");
        copy.operation = "text";
        copy.outcome = "completed";
        book.record(user, copy);
        assert_eq!(book.recent(user).len(), 1);
        assert_eq!(book.recent(user)[0].outcome, "stream_error");
    }

    #[test]
    fn zen_observation_fails_closed_on_model_conflict_and_expires() {
        let book = Arc::new(Book::default());
        let user = scope(1, 1);
        let mut response = trace(&book, user);
        response.sending();
        response.response(200);
        let mut usage = crate::proxy::streaming::StreamUsageAccumulator::new(
            super::super::ZenWire::Chat.semantics(),
        )
        .snapshot();
        usage.response_model.model = Some("other-free".into());
        response.complete(
            &usage,
            "expected-free",
            evidence::Output {
                tool: true,
                ..Default::default()
            },
            false,
            None,
        );
        drop(trace(&book, user));
        let items = book.recent(user);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].outcome, "cancelled");
        assert_eq!(items[1].model_check, "mismatch");
        assert_ne!(items[1].outcome, "completed");
        let mut late = items[0].clone();
        late.at_ms -= 1;
        late.outcome = "stream_error";
        book.record(user, late);
        assert_eq!(book.recent(user)[0].outcome, "cancelled");
        for item in book.entries.lock().unwrap().iter_mut() {
            item.event.at_ms -= WINDOW_MS;
        }
        assert!(book.recent(user).is_empty());
        for i in 0..100 {
            drop(trace(&book, scope(1, i)));
        }
        assert_eq!(book.entries.lock().unwrap().len(), PERSON_LIMIT);
        for actor in 1..=10 {
            for i in 0..33 {
                drop(trace(&book, scope(actor, i)));
            }
        }
        assert_eq!(book.entries.lock().unwrap().len(), SHARE_LIMIT);
    }
}
