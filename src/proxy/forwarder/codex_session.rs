//! State shared by consecutive, independently signed Responses POSTs.
//! This is not a second socket pool. Only the in-flight owner can consume
//! the private image step or route an interrupt to the single-turn bridge.
use super::*;
use tokio::sync::{mpsc, oneshot};

pub(crate) fn can_reuse(
    providers: &crate::domain::providers::store::ProviderStore,
    id: &str,
) -> bool {
    codex_websocket_cache_max_connections() > 0
        && providers
            .providers
            .iter()
            .find(|p| p.app == AppKind::Codex && p.provider.id == id)
            .and_then(|p| ProviderExecution::from_store(providers, p.clone()).ok())
            .is_some_and(|execution| {
                execution.driver_is("oauth.openai_codex") && codex_ws_turn::enabled(&execution)
            })
}

const MAX_SESSIONS: usize = 4096;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Identity {
    pub scope: String,
    pub turn: u64,
    pub request: String,
}

tokio::task_local! {pub(crate) static SIGNED: Identity;}
pub(super) fn identity() -> Option<Identity> {
    SIGNED
        .try_with(Clone::clone)
        .ok()
        .or_else(codex_ws_turn::identity)
}

type Input = (AxumWsMessage, RequestMemoryReservation);

struct Active {
    request: String,
    input: mpsc::WeakSender<Input>,
    budget: RequestMemoryBudget,
    response: Option<String>,
    sent: bool,
    ack: Option<oneshot::Sender<Value>>,
}

#[derive(Default)]
pub(super) struct Retained {
    pub image: Option<codex_image_save::Socket>,
    pub cooldown: openai_ws::Cooldown,
}

struct Entry {
    last: u64,
    touched: Instant,
    released: Arc<tokio::sync::Notify>,
    active: Option<Active>,
    retained: Retained,
}

type Sessions = BTreeMap<String, Entry>;
fn sessions() -> std::sync::MutexGuard<'static, Sessions> {
    static TABLE: OnceLock<StdMutex<Sessions>> = OnceLock::new();
    TABLE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

fn prune(map: &mut Sessions) {
    map.retain(|_, entry| {
        if entry.active.is_some() {
            return true;
        }
        if entry
            .retained
            .image
            .as_ref()
            .and_then(|s| s.deadline())
            .is_some_and(|d| d <= Instant::now())
        {
            entry.retained.image = None;
        }
        entry.touched.elapsed() < codex_websocket_cache_idle_timeout().max(Duration::from_secs(60))
    });
}

pub(super) fn cleanup() -> bool {
    let mut map = sessions();
    prune(&mut map);
    !map.is_empty()
}

pub(super) struct Lease(Identity);

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(entry) = sessions().get_mut(&self.0.scope) {
            entry.active = None;
            entry.released.notify_waiters();
            entry.touched = Instant::now();
        }
        codex_native::schedule_cleanup();
    }
}

impl Lease {
    // Normally the terminal is sent only after the previous lease exits.
    // Tolerate a short race during settlement without holding the table lock.
    pub(super) async fn acquire(
        id: Identity,
        input: &mpsc::Sender<Input>,
        budget: &RequestMemoryBudget,
    ) -> Result<(Self, Retained), ProxyError> {
        let wait = {
            let map = sessions();
            map.get(&id.scope)
                .filter(|entry| entry.active.is_some() && entry.last < id.turn)
                .map(|entry| entry.released.clone().notified_owned())
        };
        if let Some(wait) = wait {
            let _ = tokio::time::timeout(Duration::from_millis(250), wait).await;
        }
        Self::begin(id, input, budget)
    }

    fn begin(
        id: Identity,
        input: &mpsc::Sender<Input>,
        budget: &RequestMemoryBudget,
    ) -> Result<(Self, Retained), ProxyError> {
        let mut map = sessions();
        prune(&mut map);
        if !map.contains_key(&id.scope) && map.len() >= MAX_SESSIONS {
            return Err(ProxyError::conflict("Responses session capacity reached"));
        }
        let entry = map.entry(id.scope.clone()).or_insert_with(|| Entry {
            last: 0,
            touched: Instant::now(),
            released: Default::default(),
            active: None,
            retained: Retained::default(),
        });
        if entry.active.is_some() {
            codex_ws_turn::record("busy");
            return Err(ProxyError::conflict("Responses connection busy"));
        }
        if id.turn <= entry.last {
            return Err(ProxyError::conflict("Stale Responses turn"));
        }
        entry.last = id.turn;
        entry.active = Some(Active {
            request: id.request.clone(),
            input: input.downgrade(),
            budget: budget.clone(),
            response: None,
            sent: false,
            ack: None,
        });
        Ok((Self(id), std::mem::take(&mut entry.retained)))
    }

    pub(super) fn observe(&self, event: &Value) -> bool {
        let mut map = sessions();
        let Some(active) = map.get_mut(&self.0.scope).and_then(|e| e.active.as_mut()) else {
            return false;
        };
        if event["type"] == "response.created" {
            active.response = event["response"]["id"]
                .as_str()
                .filter(|s| valid_id(s))
                .map(String::from);
        }
        if codex::control::is_interrupt_ack(event) {
            if event["response_id"].as_str() == active.response.as_deref() {
                if let Some(reply) = active.ack.take() {
                    let _ = reply.send(event.clone());
                }
            }
            return true;
        }
        false
    }

    pub(super) fn pending(&self) -> bool {
        sessions()
            .get(&self.0.scope)
            .and_then(|e| e.active.as_ref())
            .is_some_and(|a| a.ack.is_some())
    }
}

pub(super) fn retain(mut image: codex_image_save::Socket, cooldown: openai_ws::Cooldown) {
    if let Some(id) = identity() {
        image.discard_unconfirmed();
        let mut map = sessions();
        let allow_image = image.deadline().is_some()
            && map.values().filter(|e| e.retained.image.is_some()).count()
                < codex_websocket_cache_max_connections();
        if let Some(entry) = map.get_mut(&id.scope) {
            entry.retained = Retained {
                image: allow_image.then_some(image),
                cooldown,
            };
        }
    }
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && s.trim() == s
}

/// A signed control can only enqueue this canonical interrupt, never a create.
pub(crate) async fn interrupt(key: Identity, body: &[u8]) -> Result<Value, StatusCode> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Target {
        response_id: String,
    }
    let target: Target = serde_json::from_slice(body).map_err(|_| StatusCode::BAD_REQUEST)?;
    let id = target.response_id;
    if !valid_id(&id) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let (reply, result) = oneshot::channel();
    {
        let mut map = sessions();
        let active = map
            .get_mut(&key.scope)
            .filter(|e| e.last == key.turn)
            .and_then(|e| e.active.as_mut())
            .filter(|a| a.request == key.request && a.response.as_deref() == Some(&id) && !a.sent)
            .ok_or(StatusCode::CONFLICT)?;
        let command =
            json!({"type":"response.interrupt","response_id":id,"mode":"discard_partial_items"})
                .to_string();
        let bytes = active
            .budget
            .reserve(RequestMemoryComponent::TransportPending, command.len())
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        active
            .input
            .upgrade()
            .ok_or(StatusCode::CONFLICT)?
            .try_send((AxumWsMessage::Text(command), bytes))
            .map_err(|_| StatusCode::CONFLICT)?;
        active.sent = true;
        active.ack = Some(reply);
    }
    tokio::time::timeout(Duration::from_secs(31), result)
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)
}

// Count from before dial until physical drop, including idle sockets. Release
// the counter lock before looking at the pool (pool eviction drops guards).
pub(super) struct Capacity([String; 4]);
fn capacity_counts() -> std::sync::MutexGuard<'static, BTreeMap<String, usize>> {
    static COUNTS: OnceLock<StdMutex<BTreeMap<String, usize>>> = OnceLock::new();
    COUNTS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

impl Drop for Capacity {
    fn drop(&mut self) {
        let mut counts = capacity_counts();
        for key in &self.0 {
            if let Some(n) = counts.get_mut(key) {
                *n -= 1;
                if *n == 0 {
                    counts.remove(key);
                }
            }
        }
    }
}

impl Capacity {
    pub(super) fn acquire(
        execution: &ProviderExecution,
        context: &UsageLogContext,
    ) -> Result<Self, ProxyError> {
        use sha2::{Digest, Sha256};
        let max = websocket_connection_limit();
        let keys = [
            "global".into(),
            format!(
                "account:{}",
                execution.managed_account_id().unwrap_or_default()
            ),
            format!("share:{}", context.share_id.as_deref().unwrap_or_default()),
            format!(
                "user:{:x}",
                Sha256::digest(context.user_email.as_deref().unwrap_or_default().as_bytes())
            ),
        ];
        let limits = [max, max.div_ceil(2), max.div_ceil(2), max.div_ceil(4)];
        for _ in 0..=keys.len() {
            let mut counts = capacity_counts();
            let Some((idx, _)) = keys
                .iter()
                .enumerate()
                .rev()
                .find(|(i, k)| counts.get(*k).copied().unwrap_or_default() >= limits[*i])
            else {
                for key in &keys {
                    *counts.entry(key.clone()).or_default() += 1;
                }
                return Ok(Self(keys));
            };
            drop(counts);
            let mut pool = responses_websocket_pool()
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if !pool.evict_matching(|e| {
                e.socket
                    .capacity
                    .as_ref()
                    .is_some_and(|c| c.0[idx] == keys[idx])
            }) {
                break;
            }
        }
        codex_ws_turn::record("capacity");
        Err(ProxyError::rate_limited(
            "Responses socket capacity reached",
            1,
        ))
    }
}
