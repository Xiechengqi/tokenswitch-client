use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use sha2::{Digest, Sha256};
use tokio::sync::RwLock;

use crate::infra::resident_flights::{node_bytes, ResidentFlightGuard, ResidentFlights};
use crate::infra::resident_memory::{
    process_resident_memory, ResidentMemoryBudget, ResidentMemoryReservation,
};
use crate::proxy::deepseek::prompt::PromptFingerprint;

const MAX_SESSION_SCOPES: usize = 256;
const MAX_ACTIVE_SESSION_FLIGHTS: usize = 64;
const MAX_UPLOADED_FILES_PER_SESSION: usize = 64;
const MAX_RETIRED_SESSIONS: usize = 1_024;
pub const DEEPSEEK_SESSION_TTL_MS: i64 = 30 * 60 * 1_000;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeepSeekRuntimeScope(String);

impl DeepSeekRuntimeScope {
    #[allow(clippy::too_many_arguments)]
    pub fn derive(
        app: &str,
        provider_id: &str,
        provider_revision: u64,
        runtime_fingerprint: &str,
        account_id: &str,
        auth_identity_generation: u64,
        token_refresh_generation: u64,
        share_id: &str,
        user_identity: &str,
        client_session_id: &str,
        model_family: &str,
    ) -> Result<Self, String> {
        let required = [
            app.trim(),
            provider_id.trim(),
            runtime_fingerprint.trim(),
            account_id.trim(),
            share_id.trim(),
            user_identity.trim(),
            client_session_id.trim(),
            model_family.trim(),
        ];
        if required.iter().any(|value| value.is_empty()) {
            return Err("DeepSeek runtime scope contains an empty identity component".to_string());
        }
        let mut hasher = Sha256::new();
        hasher.update(b"tokenswitch-client:deepseek-web-session:v1\0");
        for value in [
            required[0],
            required[1],
            &provider_revision.to_string(),
            required[2],
            required[3],
            &auth_identity_generation.to_string(),
            &token_refresh_generation.to_string(),
            required[4],
            required[5],
            required[6],
            required[7],
        ] {
            hasher.update((value.len() as u64).to_be_bytes());
            hasher.update(value.as_bytes());
        }
        Ok(Self(format!("deepseek-session-v1:{:x}", hasher.finalize())))
    }

    fn key(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone)]
pub struct DeepSeekCachedSession(Arc<DeepSeekSessionData>);

#[derive(Debug)]
pub struct DeepSeekSessionData {
    pub session_id: String,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
    pub parent_message_id: Option<i64>,
    pub sent_prompt: Option<PromptFingerprint>,
    pub uploaded_files: BTreeMap<[u8; 32], String>,
    pub diverged_turns: u32,
    /// Account whose bearer created the upstream chat. Only owned sessions are
    /// queued for upstream deletion once they leave the cache.
    pub owner_account_id: Option<Arc<str>>,
    _memory: Option<ResidentMemoryReservation>,
}

impl std::ops::Deref for DeepSeekCachedSession {
    type Target = DeepSeekSessionData;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl PartialEq for DeepSeekCachedSession {
    fn eq(&self, other: &Self) -> bool {
        self.session_id == other.session_id
            && self.created_at_ms == other.created_at_ms
            && self.expires_at_ms == other.expires_at_ms
            && self.parent_message_id == other.parent_message_id
            && self.sent_prompt == other.sent_prompt
            && self.uploaded_files == other.uploaded_files
            && self.diverged_turns == other.diverged_turns
    }
}
impl Eq for DeepSeekCachedSession {}

impl DeepSeekCachedSession {
    pub fn new(session_id: String, now_ms: i64) -> Result<Self, String> {
        let session_id = session_id.trim().to_string();
        if session_id.is_empty() || session_id.len() > 512 {
            return Err("DeepSeek session id is empty or exceeds 512 bytes".to_string());
        }
        Ok(Self(Arc::new(DeepSeekSessionData {
            session_id,
            created_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(DEEPSEEK_SESSION_TTL_MS),
            parent_message_id: None,
            sent_prompt: None,
            uploaded_files: BTreeMap::new(),
            diverged_turns: 0,
            owner_account_id: None,
            _memory: None,
        })))
    }

    /// Records the Account that created this upstream chat so it can be removed
    /// from that Account once the proxy no longer references it.
    pub fn with_owner(mut self, account_id: &str) -> Self {
        let account_id = account_id.trim();
        if !account_id.is_empty() {
            if let Some(data) = Arc::get_mut(&mut self.0) {
                data.owner_account_id = Some(Arc::from(account_id));
            }
        }
        self
    }

    fn is_fresh(&self, now_ms: i64) -> bool {
        self.expires_at_ms > now_ms
    }
}

fn session_entry_bytes(
    scope: &DeepSeekRuntimeScope,
    session_id: &str,
    sent_prompt: Option<&PromptFingerprint>,
    uploaded_files: &BTreeMap<[u8; 32], String>,
) -> usize {
    let files_bytes: usize = uploaded_files
        .values()
        .map(|id| 32usize.saturating_add(id.len()).saturating_add(64))
        .sum();
    node_bytes::<DeepSeekRuntimeScope, DeepSeekCachedSession>(
        scope
            .0
            .capacity()
            .saturating_add(std::mem::size_of::<DeepSeekSessionData>())
            .saturating_add(std::mem::size_of::<usize>() * 2)
            .saturating_add(session_id.len())
            .saturating_add(64)
            .saturating_add(sent_prompt.map_or(0, |_| std::mem::size_of::<PromptFingerprint>()))
            .saturating_add(files_bytes),
    )
}

/// An upstream chat the proxy created and no longer indexes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepSeekRetiredSession {
    pub account_id: Arc<str>,
    pub session_id: String,
}

type ActiveSessionLeases = Arc<std::sync::Mutex<BTreeMap<String, usize>>>;

/// Held for as long as a forwarded turn may still read from an upstream chat.
/// Retired chats are never deleted upstream while a lease is alive.
#[derive(Debug)]
pub struct DeepSeekSessionLease {
    active: ActiveSessionLeases,
    session_id: String,
}

impl DeepSeekSessionLease {
    pub fn session_id(&self) -> &str {
        &self.session_id
    }
}

impl Drop for DeepSeekSessionLease {
    fn drop(&mut self) {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(count) = active.get_mut(&self.session_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                active.remove(&self.session_id);
            }
        }
    }
}

#[derive(Debug)]
pub struct DeepSeekRuntimeCache {
    pub(crate) responses: super::deepseek::responses::Store,
    sessions: RwLock<BTreeMap<DeepSeekRuntimeScope, DeepSeekCachedSession>>,
    session_flights: ResidentFlights<DeepSeekRuntimeScope>,
    pub(crate) parent: ResidentMemoryBudget,
    retired: std::sync::Mutex<VecDeque<DeepSeekRetiredSession>>,
    active: ActiveSessionLeases,
}

fn retire_into(
    retired: &std::sync::Mutex<VecDeque<DeepSeekRetiredSession>>,
    session: &DeepSeekCachedSession,
) {
    let Some(account_id) = session.owner_account_id.clone() else {
        return;
    };
    let mut retired = retired
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if retired
        .iter()
        .any(|entry| entry.session_id == session.session_id)
    {
        return;
    }
    if retired.len() >= MAX_RETIRED_SESSIONS {
        retired.pop_front();
        crate::metrics::record_resident_retention_refused("deepseek_retired_session");
    }
    retired.push_back(DeepSeekRetiredSession {
        account_id,
        session_id: session.session_id.clone(),
    });
}

#[derive(Debug)]
pub struct DeepSeekSessionCapacity;

impl Default for DeepSeekRuntimeCache {
    fn default() -> Self {
        Self::with_parent(process_resident_memory())
    }
}

impl DeepSeekRuntimeCache {
    pub(crate) fn with_parent(parent: ResidentMemoryBudget) -> Self {
        Self {
            responses: Default::default(),
            sessions: RwLock::new(BTreeMap::new()),
            session_flights: ResidentFlights::new(parent.clone(), MAX_ACTIVE_SESSION_FLIGHTS),
            parent,
            retired: std::sync::Mutex::new(VecDeque::new()),
            active: Arc::default(),
        }
    }

    fn retain_fresh(
        &self,
        sessions: &mut BTreeMap<DeepSeekRuntimeScope, DeepSeekCachedSession>,
        now_ms: i64,
    ) {
        sessions.retain(|_, session| {
            let fresh = session.is_fresh(now_ms);
            if !fresh {
                retire_into(&self.retired, session);
            }
            fresh
        });
    }

    pub async fn session(
        &self,
        scope: &DeepSeekRuntimeScope,
        now_ms: i64,
    ) -> Option<DeepSeekCachedSession> {
        let mut sessions = self.sessions.write().await;
        self.retain_fresh(&mut sessions, now_ms);
        sessions.get(scope).cloned()
    }

    /// Retires every expired entry even when no request touches its scope.
    pub async fn sweep_expired(&self, now_ms: i64) {
        self.responses.sweep();
        let mut sessions = self.sessions.write().await;
        self.retain_fresh(&mut sessions, now_ms);
    }

    /// Marks an upstream chat as in use by the current turn.
    pub fn lease(&self, session_id: &str) -> DeepSeekSessionLease {
        let mut active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *active.entry(session_id.to_string()).or_default() += 1;
        DeepSeekSessionLease {
            active: self.active.clone(),
            session_id: session_id.to_string(),
        }
    }

    /// Removes retired chats that no turn still reads. Leased chats stay queued.
    pub fn drain_retired_ready(&self) -> Vec<DeepSeekRetiredSession> {
        let active = self
            .active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut retired = self
            .retired
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut ready = Vec::new();
        retired.retain(|entry| {
            if active.contains_key(&entry.session_id) {
                true
            } else {
                ready.push(entry.clone());
                false
            }
        });
        ready
    }

    /// Removes the scope only when it still indexes `session_id`, then queues it.
    pub async fn retire_session(&self, scope: &DeepSeekRuntimeScope, session_id: &str) {
        let mut sessions = self.sessions.write().await;
        if sessions
            .get(scope)
            .is_some_and(|session| session.session_id == session_id)
        {
            if let Some(session) = sessions.remove(scope) {
                retire_into(&self.retired, &session);
            }
        }
    }

    pub async fn insert_session(
        &self,
        scope: DeepSeekRuntimeScope,
        session: DeepSeekCachedSession,
    ) -> Result<DeepSeekCachedSession, DeepSeekSessionCapacity> {
        let mut sessions = self.sessions.write().await;
        // Replacement revokes the old index even when admission is refused;
        // snapshots already held by callers keep their original charge.
        if let Some(previous) = sessions.remove(&scope) {
            if previous.session_id != session.session_id {
                retire_into(&self.retired, &previous);
            }
        }
        self.retain_fresh(&mut sessions, session.created_at_ms);
        if sessions.len() >= MAX_SESSION_SCOPES {
            if let Some(oldest) = sessions
                .iter()
                .min_by_key(|(_, session)| session.created_at_ms)
                .map(|(scope, _)| scope.clone())
            {
                if let Some(evicted) = sessions.remove(&oldest) {
                    retire_into(&self.retired, &evicted);
                }
            }
        }
        let bytes = session_entry_bytes(
            &scope,
            &session.session_id,
            session.sent_prompt.as_ref(),
            &session.uploaded_files,
        );
        let Some(memory) = self.parent.reserve(bytes) else {
            crate::metrics::record_resident_retention_refused("deepseek_session");
            return Err(DeepSeekSessionCapacity);
        };
        let session = DeepSeekCachedSession(Arc::new(DeepSeekSessionData {
            session_id: session.session_id.as_str().into(),
            created_at_ms: session.created_at_ms,
            expires_at_ms: session.expires_at_ms,
            parent_message_id: session.parent_message_id,
            sent_prompt: session.sent_prompt,
            uploaded_files: session.uploaded_files.clone(),
            diverged_turns: session.diverged_turns,
            owner_account_id: session.owner_account_id.clone(),
            _memory: Some(memory),
        }));
        sessions.insert(scope, session.clone());
        Ok(session)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn commit_turn(
        &self,
        scope: &DeepSeekRuntimeScope,
        session_id: &str,
        now_ms: i64,
        response_message_id: Option<i64>,
        sent_prompt: Option<&str>,
        uploaded_files: &BTreeMap<[u8; 32], String>,
        diverged: bool,
    ) {
        let mut sessions = self.sessions.write().await;
        let Some(existing) = sessions.get(scope).cloned() else {
            return;
        };
        if existing.session_id != session_id {
            return;
        }
        let mut merged_files = existing.uploaded_files.clone();
        for (digest, file_id) in uploaded_files {
            if merged_files.len() >= MAX_UPLOADED_FILES_PER_SESSION
                && !merged_files.contains_key(digest)
            {
                break;
            }
            merged_files.insert(*digest, file_id.clone());
        }
        let mut next_prompt = sent_prompt
            .filter(|prompt| !prompt.is_empty())
            .map(PromptFingerprint::of);
        let next_parent = response_message_id.or(existing.parent_message_id);
        let next_diverged = if diverged {
            existing.diverged_turns.saturating_add(1)
        } else {
            existing.diverged_turns
        };
        let bytes = session_entry_bytes(
            scope,
            &existing.session_id,
            next_prompt.as_ref(),
            &merged_files,
        );
        let memory = match self.parent.reserve(bytes) {
            Some(reservation) => reservation,
            None => {
                // Fall back to retaining parent_message_id without caching the prompt text.
                next_prompt = None;
                let fallback_bytes =
                    session_entry_bytes(scope, &existing.session_id, None, &merged_files);
                match self.parent.reserve(fallback_bytes) {
                    Some(reservation) => reservation,
                    None => {
                        crate::metrics::record_resident_retention_refused("deepseek_session");
                        return;
                    }
                }
            }
        };
        let updated = DeepSeekCachedSession(Arc::new(DeepSeekSessionData {
            session_id: existing.session_id.clone(),
            created_at_ms: existing.created_at_ms,
            expires_at_ms: now_ms.saturating_add(DEEPSEEK_SESSION_TTL_MS),
            parent_message_id: next_parent,
            sent_prompt: next_prompt,
            uploaded_files: merged_files,
            diverged_turns: next_diverged,
            owner_account_id: existing.owner_account_id.clone(),
            _memory: Some(memory),
        }));
        sessions.insert(scope.clone(), updated);
    }

    pub async fn invalidate_session(&self, scope: &DeepSeekRuntimeScope) {
        if let Some(session) = self.sessions.write().await.remove(scope) {
            retire_into(&self.retired, &session);
        }
    }

    pub(crate) async fn session_lock(
        &self,
        scope: &DeepSeekRuntimeScope,
    ) -> Option<ResidentFlightGuard> {
        let guard = self.session_flights.lock(scope, scope.0.capacity()).await;
        if guard.is_none() {
            crate::metrics::record_resident_retention_refused("deepseek_session_flight");
        }
        guard
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(account: &str, generation: u64, share: &str) -> DeepSeekRuntimeScope {
        DeepSeekRuntimeScope::derive(
            "claude",
            "provider-a",
            7,
            "runtime-a",
            account,
            generation,
            3,
            share,
            "user@example.com",
            "session-a",
            "deepseek-v4",
        )
        .unwrap()
    }

    #[tokio::test]
    async fn session_cache_fences_provider_account_generation_share_and_ttl() {
        let cache = DeepSeekRuntimeCache::default();
        let exact = scope("account-a", 2, "share-a");
        cache
            .insert_session(
                exact.clone(),
                DeepSeekCachedSession::new("upstream-session-a".to_string(), 1_000).unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            cache.session(&exact, 1_001).await.unwrap().session_id,
            "upstream-session-a"
        );
        assert!(cache
            .session(&scope("account-b", 2, "share-a"), 1_001)
            .await
            .is_none());
        assert!(cache
            .session(&scope("account-a", 3, "share-a"), 1_001)
            .await
            .is_none());
        assert!(cache
            .session(&scope("account-a", 2, "share-b"), 1_001)
            .await
            .is_none());
        assert!(cache
            .session(&exact, 1_000 + DEEPSEEK_SESSION_TTL_MS)
            .await
            .is_none());
    }

    #[tokio::test]
    async fn retired_sessions_are_owned_deduplicated_and_wait_for_leases() {
        let cache = DeepSeekRuntimeCache::default();
        let owned = scope("account-a", 2, "share-a");
        let foreign = scope("account-a", 2, "share-b");
        cache
            .insert_session(
                owned.clone(),
                DeepSeekCachedSession::new("owned".into(), 1_000)
                    .unwrap()
                    .with_owner("account-a"),
            )
            .await
            .unwrap();
        cache
            .insert_session(
                foreign.clone(),
                DeepSeekCachedSession::new("unowned".into(), 1_000).unwrap(),
            )
            .await
            .unwrap();
        let lease = cache.lease("owned");
        cache.invalidate_session(&owned).await;
        cache.invalidate_session(&foreign).await;
        // A live lease keeps the chat queued; unowned chats are never queued.
        assert!(cache.drain_retired_ready().is_empty());
        drop(lease);
        assert_eq!(
            cache.drain_retired_ready(),
            vec![DeepSeekRetiredSession {
                account_id: Arc::from("account-a"),
                session_id: "owned".into(),
            }]
        );
        assert!(cache.drain_retired_ready().is_empty());
    }

    #[tokio::test]
    async fn expiry_replacement_and_exact_retire_queue_owned_sessions() {
        let cache = DeepSeekRuntimeCache::default();
        let first = scope("account-a", 2, "share-a");
        let second = scope("account-a", 2, "share-b");
        for (key, id) in [(&first, "expiring"), (&second, "replaced")] {
            cache
                .insert_session(
                    key.clone(),
                    DeepSeekCachedSession::new(id.into(), 1_000)
                        .unwrap()
                        .with_owner("account-a"),
                )
                .await
                .unwrap();
        }
        cache
            .insert_session(
                second.clone(),
                DeepSeekCachedSession::new("replacement".into(), 1_001)
                    .unwrap()
                    .with_owner("account-a"),
            )
            .await
            .unwrap();
        // A stale guard must not retire the chat that replaced its own.
        cache.retire_session(&second, "replaced").await;
        assert!(cache.session(&second, 1_002).await.is_some());
        cache.sweep_expired(1_000 + DEEPSEEK_SESSION_TTL_MS).await;
        let mut drained = cache
            .drain_retired_ready()
            .into_iter()
            .map(|entry| entry.session_id)
            .collect::<Vec<_>>();
        drained.sort();
        assert_eq!(
            drained,
            vec!["expiring".to_string(), "replaced".to_string()]
        );
        cache.retire_session(&second, "replacement").await;
        assert!(cache.session(&second, 1_002).await.is_none());
        assert_eq!(cache.drain_retired_ready().len(), 1);
    }

    #[tokio::test]
    async fn session_cache_invalidation_is_exact_scope_only() {
        let cache = DeepSeekRuntimeCache::default();
        let first = scope("account-a", 2, "share-a");
        let second = scope("account-a", 2, "share-b");
        for (scope, id) in [(&first, "first"), (&second, "second")] {
            cache
                .insert_session(
                    scope.clone(),
                    DeepSeekCachedSession::new(id.to_string(), 1_000).unwrap(),
                )
                .await
                .unwrap();
        }
        cache.invalidate_session(&first).await;
        assert!(cache.session(&first, 1_001).await.is_none());
        assert_eq!(
            cache.session(&second, 1_001).await.unwrap().session_id,
            "second"
        );
    }

    #[tokio::test]
    async fn r5_resource_deepseek_last_owner_survives_invalidation_replacement_and_expiry() {
        let parent = ResidentMemoryBudget::new(None);
        let cache = DeepSeekRuntimeCache::with_parent(parent.clone());
        let key = scope("account", 1, "share");
        let first = cache
            .insert_session(
                key.clone(),
                DeepSeekCachedSession::new("first".into(), 1000).unwrap(),
            )
            .await
            .unwrap();
        let bytes = parent.snapshot().used_bytes;
        let first_view = cache.session(&key, 1001).await.unwrap();
        assert!(Arc::ptr_eq(&first.0, &first_view.0));
        assert_eq!(parent.snapshot().used_bytes, bytes);
        cache.invalidate_session(&key).await;
        assert_eq!(parent.snapshot().used_bytes, bytes);
        let second = cache
            .insert_session(
                key.clone(),
                DeepSeekCachedSession::new("second".into(), 1001).unwrap(),
            )
            .await
            .unwrap();
        assert!(parent.snapshot().used_bytes > bytes);
        drop(first);
        drop(first_view);
        let second_bytes = parent.snapshot().used_bytes;
        assert!(second_bytes > 0);
        assert!(cache
            .session(&key, 1001 + DEEPSEEK_SESSION_TTL_MS)
            .await
            .is_none());
        drop(cache);
        assert_eq!(parent.snapshot().used_bytes, second_bytes);
        drop(second);
        assert_eq!(parent.snapshot().used_bytes, 0);
    }

    #[tokio::test]
    async fn r5_resource_deepseek_refused_replacement_revokes_old_index_without_relabeling_auth() {
        let parent = ResidentMemoryBudget::new(None);
        let cache = DeepSeekRuntimeCache::with_parent(parent.clone());
        let key = scope("account", 1, "share");
        let held = cache
            .insert_session(
                key.clone(),
                DeepSeekCachedSession::new("old".into(), 1000).unwrap(),
            )
            .await
            .unwrap();
        let bytes = parent.snapshot().used_bytes;
        parent.configure_limit(Some(bytes));
        assert!(cache
            .insert_session(
                key.clone(),
                DeepSeekCachedSession::new("new".into(), 1001).unwrap()
            )
            .await
            .is_err());
        assert!(cache.session(&key, 1002).await.is_none());
        assert_eq!(held.session_id, "old");
        drop(cache);
        assert_eq!(parent.snapshot().used_bytes, bytes);
        drop(held);
        assert_eq!(parent.snapshot().used_bytes, 0);
    }

    #[tokio::test]
    async fn r5_resource_deepseek_cache_eviction_preserves_snapshot_charge() {
        let parent = ResidentMemoryBudget::new(None);
        let cache = DeepSeekRuntimeCache::with_parent(parent.clone());
        let first_key = scope("account", 1, "first");
        let first = cache
            .insert_session(
                first_key.clone(),
                DeepSeekCachedSession::new("first".into(), 1000).unwrap(),
            )
            .await
            .unwrap();
        let first_bytes = parent.snapshot().used_bytes;
        for index in 0..MAX_SESSION_SCOPES {
            cache
                .insert_session(
                    scope("account", 1, &format!("share-{index}")),
                    DeepSeekCachedSession::new(format!("session-{index}"), 1001 + index as i64)
                        .unwrap(),
                )
                .await
                .unwrap();
        }
        assert_eq!(cache.sessions.read().await.len(), MAX_SESSION_SCOPES);
        assert!(cache.session(&first_key, 2000).await.is_none());
        drop(cache);
        assert_eq!(parent.snapshot().used_bytes, first_bytes);
        drop(first);
        assert_eq!(parent.snapshot().used_bytes, 0);
    }

    #[tokio::test]
    async fn r5_resource_deepseek_distinct_flights_waiter_cancel_and_guard_drop_are_bounded() {
        let parent = ResidentMemoryBudget::new(None);
        let cache = Arc::new(DeepSeekRuntimeCache::with_parent(parent.clone()));
        let mut guards = Vec::new();
        for index in 0..MAX_ACTIVE_SESSION_FLIGHTS {
            guards.push(
                cache
                    .session_lock(&scope("account", 1, &format!("share-{index}")))
                    .await
                    .unwrap(),
            );
        }
        assert!(cache
            .session_lock(&scope("account", 1, "overflow"))
            .await
            .is_none());
        let bytes = parent.snapshot().used_bytes;
        let waiting_cache = cache.clone();
        let waiter = tokio::spawn(async move {
            waiting_cache
                .session_lock(&scope("account", 1, "share-0"))
                .await
        });
        tokio::task::yield_now().await;
        assert!(!waiter.is_finished());
        assert!(parent.snapshot().used_bytes > bytes);
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        assert_eq!(parent.snapshot().used_bytes, bytes);
        drop(cache);
        assert!(parent.snapshot().used_bytes > 0);
        drop(guards);
        assert_eq!(parent.snapshot().used_bytes, 0);
        let zero = DeepSeekRuntimeCache::with_parent(ResidentMemoryBudget::new(Some(0)));
        assert!(zero
            .session_lock(&scope("account", 1, "zero"))
            .await
            .is_none());
    }

    #[tokio::test]
    async fn commit_turn_updates_parent_prompt_files_and_releases_memory_on_drop() {
        let parent = ResidentMemoryBudget::new(None);
        let cache = DeepSeekRuntimeCache::with_parent(parent.clone());
        let key = scope("account", 1, "share-commit");
        cache
            .insert_session(
                key.clone(),
                DeepSeekCachedSession::new("sess-1".into(), 1_000).unwrap(),
            )
            .await
            .unwrap();
        let mut files = BTreeMap::new();
        files.insert([7u8; 32], "file-a".to_string());
        cache
            .commit_turn(
                &key,
                "sess-1",
                2_000,
                Some(99),
                Some("User: hi"),
                &files,
                false,
            )
            .await;
        // Stale session_id commit must be ignored.
        cache
            .commit_turn(
                &key,
                "sess-old",
                3_000,
                Some(100),
                Some("wrong"),
                &files,
                true,
            )
            .await;

        let updated = cache.session(&key, 2_500).await.unwrap();
        assert_eq!(updated.session_id, "sess-1");
        assert_eq!(updated.parent_message_id, Some(99));
        assert_eq!(updated.sent_prompt, Some(PromptFingerprint::of("User: hi")));
        assert_eq!(
            updated.uploaded_files.get(&[7u8; 32]).map(String::as_str),
            Some("file-a")
        );
        assert_eq!(updated.diverged_turns, 0);
        drop(updated);
        drop(cache);
        assert_eq!(parent.snapshot().used_bytes, 0);
    }
}
