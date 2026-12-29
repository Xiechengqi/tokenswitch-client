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
            || !event["error"].is_null()
            || !response["error"].is_null()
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
        && !entry.socket.writer.is_finished()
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

/// A pooled reader can still be alive after the network path has failed.
/// Do not put a synchronous network round trip on the hot path.
pub(super) async fn ready(entry: &mut CachedResponsesWebSocket) -> bool {
    if !live(entry) || !drain_idle(&mut entry.socket) {
        codex_ws_turn::record("stale_socket");
        return false;
    }
    if entry.last_used_at.elapsed() < Duration::from_secs(30) {
        return true;
    }
    let challenge = rand::random::<[u8; 16]>().to_vec();
    let check = async {
        if entry
            .socket
            .send(TungsteniteMessage::Ping(challenge.clone()))
            .await
            .is_err()
        {
            return false;
        }
        loop {
            let Some(message) = entry.socket.next().await else {
                return false;
            };
            match message.result {
                Ok(TungsteniteMessage::Pong(value)) if value == challenge => {
                    return live(entry) && drain_idle(&mut entry.socket)
                }
                Ok(frame) if idle_safe(&frame) => continue,
                _ => return false,
            }
        }
    };
    let ok = tokio::time::timeout(Duration::from_secs(5), check)
        .await
        .unwrap_or(false);
    codex_ws_turn::record(if ok { "probe_ok" } else { "probe_failed" });
    ok
}

fn idle_safe(frame: &TungsteniteMessage) -> bool {
    matches!(
        frame,
        TungsteniteMessage::Ping(_) | TungsteniteMessage::Pong(_)
    ) || (websocket_message_payload_len(frame) <= 16384
        && matches!(
            classify_responses_websocket_message_with_timing(frame, None, None),
            Ok(Some(SemanticObservation::Metadata))
        ))
}

fn drain_idle(socket: &mut ResponsesUpstreamWebSocket) -> bool {
    for _ in 0..RESPONSES_WEBSOCKET_READ_QUEUE_CAPACITY {
        match socket.reads.try_recv() {
            Ok(m) if m.result.as_ref().is_ok_and(idle_safe) => socket.dequeue(&m),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => return socket.clean(),
            _ => return false,
        }
    }
    false
}

pub(super) fn schedule_cleanup() {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            RUNNING.store(false, Ordering::Release);
        }
    }
    let reset = Reset;
    runtime.spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(15)).await;
            let sessions = codex_session::cleanup();
            let mut pool = responses_websocket_pool()
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            pool.prune_expired_with_policy(ResponsesWebSocketPoolPolicy::current());
            if pool.total == 0 && !sessions {
                // Clear while synchronized with socket releases, then recheck
                // sessions that may have appeared between the two locks.
                drop(reset);
                drop(pool);
                if codex_session::cleanup() {
                    schedule_cleanup();
                }
                return;
            }
        }
    });
}
