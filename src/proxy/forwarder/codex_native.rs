//! A store=false parent belongs exclusively to its producing transport.
use super::*;
use sha2::{Digest, Sha256};

pub(super) fn reject_router_parent(route: ProxyRoute, headers: &HeaderMap, parent: bool) -> bool {
    parent
        && route == ProxyRoute::CodexResponses
        && headers
            .get("x-tokenswitch-responses-websocket")
            .is_some_and(|v| v == "1")
}

pub(super) async fn reject(
    state: &ServerState,
    downstream: &mut ResponsesClient,
    timing: Option<ForwardTiming>,
) -> Result<(), ProxyError> {
    if let Some(timing) = timing {
        timing.finish(TimingResult::Failed);
    }
    state.record_previous_response_context_unavailable();
    let error = ProxyError::codex_parent_unavailable();
    downstream
        .send(AxumWsMessage::Text(websocket_proxy_error_body(&error)))
        .await
        .map_err(|e| ProxyError::bad_gateway(e.to_string()))
}

pub(super) type Binding = [u8; 32];

pub(super) fn binding(
    execution: &ProviderExecution,
    accounts: &AccountStore,
    context: &UsageLogContext,
    headers: &[(String, String)],
) -> Option<Binding> {
    let (ProviderType::CodexOAuth, id, generation) = execution.managed_account_identity_target()?
    else {
        return None;
    };
    let account = accounts.find_for_provider(ProviderType::CodexOAuth, Some(id))?;
    let workspace = effective_codex_workspace_id(account)?;
    if generation != account.auth_identity_generation
        || authorization_from_owned_headers(headers)?.strip_prefix("Bearer ")?
            != account.access_token.as_deref()?
        || headers
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case("chatgpt-account-id"))?
            .1
            != workspace
        || context.share_id.is_some()
            && context
                .user_email
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
    {
        return None;
    }
    let identity = serde_json::to_vec(&(
        (
            &context.share_id,
            &context.user_email,
            &execution.stored.provider.id,
            execution.plan.provider_revision,
            &execution.plan.runtime_fingerprint,
        ),
        (
            id,
            accounts.account_incarnation(id)?,
            generation,
            account.token_refresh_generation,
            workspace,
        ),
        (
            &account.access_token,
            &account.refresh_token,
            &account.id_token,
            &account.token_type,
            &account.extra_headers,
            account.expires_at,
            account.needs_relogin,
            account
                .profile
                .as_ref()
                .and_then(|v| v.pointer("/verifiedOpenAiClaims/subject")),
        ),
    ))
    .ok()?;
    Some(Sha256::digest(identity).into())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Turn {
    binding: Binding,
    model: Binding,
}

impl Turn {
    pub(super) fn new(binding: Option<Binding>, body: &Value) -> Option<Self> {
        let model = body["model"].as_str().filter(|m| !m.trim().is_empty())?;
        Some(Self {
            binding: binding?,
            model: Sha256::digest(model.as_bytes()).into(),
        })
    }

    pub(super) fn completed(self, message: &TungsteniteMessage, id: &str) -> Option<Parent> {
        let event: Value = serde_json::from_slice(websocket_message_payload(message)?).ok()?;
        let response = &event["response"];
        if event["type"] != "response.completed"
            || response["id"].as_str() != Some(id)
            || response.get("status").is_some_and(|s| s != "completed")
        {
            return None;
        }
        Some(Parent::new(self, id))
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Parent(Turn, Binding);

impl Parent {
    fn new(turn: Turn, id: &str) -> Self {
        Self(turn, Sha256::digest(id.as_bytes()).into())
    }
}

pub(super) fn live(entry: &CachedResponsesWebSocket) -> bool {
    entry.created_at.elapsed() < codex_websocket_cache_max_age() && connected(entry)
}

pub(super) fn connected(entry: &CachedResponsesWebSocket) -> bool {
    !entry.socket.peer_terminal_observed()
        && !entry.socket.reads.is_closed()
        && !entry.socket.writes.is_closed()
        && !entry.socket.reader.is_finished()
}

pub(super) fn select(
    current: &mut Option<CachedResponsesWebSocket>,
    key: Option<&str>,
    turn: Option<Turn>,
    id: &str,
    len: usize,
) -> Option<bool> {
    let expected = Parent::new(turn?, id);
    let matches = |entry: &CachedResponsesWebSocket| {
        entry.socket.native_parent.as_ref() == Some(&expected)
            && entry.socket.message_limit.is_none_or(|limit| len <= limit)
            && live(entry)
    };
    if current.as_ref().is_some_and(matches) {
        return Some(false);
    }
    let key = key?;
    let mut pool = responses_websocket_pool()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    pool.prune_expired_with_policy(ResponsesWebSocketPoolPolicy::current());
    let entries = pool.entries.get_mut(key)?;
    let index = entries.iter().position(matches)?;
    let mut selected = entries.remove(index)?;
    selected.socket.pool_memory.take();
    if entries.is_empty() {
        pool.entries.remove(key);
    }
    pool.total -= 1;
    if let Some(old) = current.replace(selected) {
        if live(&old) {
            pool.release(key.to_owned(), old);
        }
    }
    Some(true)
}
