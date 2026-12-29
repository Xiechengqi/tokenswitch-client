//! Inference never waits for billing. This bounded queue is a refresh hint,
//! independent of official usage scans, scheduled check-in and OAuth recovery.
use super::*;
use crate::proxy::codebuddy_runtime::{account_scope, PreparedCodeBuddyRuntime};

const MERGE_MS: i64 = 15_000;
const MIN_INTERVAL_MS: i64 = 60_000;
const MAX_WAIT_MS: i64 = 120_000;
const MAX_ENTRIES: usize = 256;

#[derive(Clone, Debug)]
pub(super) struct Target {
    product: ProviderType,
    id: String,
    generation: u64,
    incarnation: u64,
    scope: String,
}

impl Target {
    pub(super) fn from_account(a: &Account, incarnation: u64) -> Option<Self> {
        let profile = crate::domain::codebuddy::CodeBuddyAccountProfile::parse_for(
            a.provider_type,
            a.profile.as_ref(),
        )
        .ok()?;
        Some(Self {
            product: a.provider_type,
            id: a.id.clone(),
            generation: a.auth_identity_generation,
            incarnation,
            scope: account_scope(
                a.provider_type,
                &profile,
                &a.id,
                a.auth_identity_generation,
                incarnation,
            ),
        })
    }
}

#[derive(Debug)]
struct Pending {
    target: Target,
    first: Option<i64>,
    due: i64,
    earliest: i64,
}

#[derive(Debug, Default)]
pub(super) struct RefreshQueue(std::sync::Mutex<BTreeMap<String, Pending>>);

impl RefreshQueue {
    fn mark(&self, target: Target, now: i64) {
        let key = target.scope.clone();
        if target.id.len() > 256 {
            return;
        }
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() >= MAX_ENTRIES && !queue.contains_key(&key) {
            queue.retain(|_, p| p.first.is_some() || p.earliest > now);
            if queue.len() >= MAX_ENTRIES {
                return;
            }
        }
        let job = queue.entry(key).or_insert(Pending {
            target,
            first: None,
            due: now,
            earliest: now,
        });
        let first = *job.first.get_or_insert(now);
        job.due = now
            .saturating_add(MERGE_MS)
            .min(first.saturating_add(MAX_WAIT_MS))
            .max(job.earliest);
    }

    fn take(&self, now: i64) -> Option<Target> {
        let mut queue = self.0.lock().unwrap_or_else(|e| e.into_inner());
        queue.retain(|_, p| p.first.is_some() || p.earliest > now);
        let job = queue
            .values_mut()
            .filter(|p| p.first.is_some() && p.due <= now)
            .min_by_key(|p| p.due)?;
        job.first = None;
        job.earliest = now.saturating_add(MIN_INTERVAL_MS);
        Some(job.target.clone())
    }
}

pub(super) fn spawn(state: &ServerState) {
    let weak = Arc::downgrade(state);
    let mut shutdown = state.subscribe_shutdown();
    tokio::spawn(async move {
        loop {
            let Some(state) = weak.upgrade() else { break };
            if state.is_shutting_down() {
                break;
            }
            if let Some(target) = state.buddy_refresh_queue.take(now_ms_i64()) {
                let Some(_permit) = state.market_workspace.moves.enter() else {
                    continue;
                };
                // Scope cancellation to network I/O. Never interrupt persistence.
                if state.refresh_buddy_after_generation(target).await.is_err() {
                    tracing::debug!("Buddy package refresh deferred to periodic billing");
                }
                continue;
            }
            drop(state);
            tokio::select! {
                _=shutdown.changed()=>break,
                _=tokio::time::sleep(Duration::from_secs(3))=>{}
            }
        }
    });
}

impl ServerStateInner {
    pub(crate) fn schedule_buddy_resources(&self, runtime: &PreparedCodeBuddyRuntime) {
        self.buddy_refresh_queue.mark(
            Target {
                scope: runtime.conversation_scope(),
                product: runtime.provider_type,
                id: runtime.account_id.clone(),
                generation: runtime.auth_identity_generation,
                incarnation: runtime.account_incarnation,
            },
            now_ms_i64(),
        );
    }

    pub(super) async fn refresh_buddy_after_generation(
        self: &Arc<Self>,
        target: Target,
    ) -> anyhow::Result<()> {
        if self.is_shutting_down() || self.credential_persistence_degraded() {
            return Ok(());
        }
        let Some(guard) = self
            .account_refresh_locks
            .try_lock(target.product, &target.id)
        else {
            return Ok(());
        };
        let now = now_ms_i64();
        let bound = self.providers.read().await.providers.iter().any(|p| {
            p.provider_type == target.product
                && crate::domain::providers::bundle::surface_enabled(&p.provider)
                && crate::domain::providers::runtime::managed_account_binding_with_generation(p)
                    == Some((target.product, target.id.as_str(), target.generation))
        });
        if !bound {
            return Ok(());
        }
        let account = {
            let store = self.accounts.read().await;
            let Some(a) = store
                .accounts
                .iter()
                .find(|a| a.id == target.id && a.provider_type == target.product)
            else {
                return Ok(());
            };
            if store.account_incarnation(&a.id) != Some(target.incarnation)
                || a.auth_identity_generation != target.generation
                || !background::account_quota_refresh_candidate(&store, a)
                || a.needs_relogin
                || a.access_token
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
                || a.expires_at.is_some_and(|t| t <= now)
                || a.rate_limited_until.is_some_and(|t| t > now)
                || (a.last_refresh_error.is_some()
                    && a.quota_next_refresh_at.is_some_and(|t| t > now))
                || guard.coalesced_quota_failure_for(a).is_some()
            {
                return Ok(());
            }
            if Target::from_account(a, target.incarnation)
                .is_none_or(|active| active.scope != target.scope)
            {
                return Ok(());
            }
            if a.quota_refreshed_at
                .is_some_and(|t| t > now.saturating_sub(MIN_INTERVAL_MS))
            {
                // A login or manual refresh just preceded this inference.
                // Retain the pending hint until the per-account interval ends.
                if a.quota_refreshed_at.is_some_and(|t| t <= now) {
                    self.buddy_refresh_queue.mark(target, now);
                }
                return Ok(());
            }
            a.clone()
        };
        let http = self.http_client().await;
        let timeout =
            Duration::from_millis(self.oauth_quota_refresh_timeout_ms().await.max(1000) as u64);
        let mut shutdown = self.subscribe_shutdown();
        if self.is_shutting_down() || self.credential_persistence_degraded() {
            return Ok(());
        }
        let update = tokio::select! {
            _=shutdown.changed()=>return Ok(()),
            result=crate::clients::oauth::quota::refresh_buddy_resources_only(&http,&account,now,timeout)=>result.map_err(|_|anyhow::anyhow!("Buddy resources unavailable"))?,
        };
        if self.is_shutting_down() || self.credential_persistence_degraded() {
            return Ok(());
        }
        let updated = self
            .try_mutate_accounts_immediate(|store| {
                anyhow::ensure!(
                    store.account_incarnation(&account.id) == Some(target.incarnation),
                    "Buddy account changed"
                );
                let current = store
                    .accounts
                    .iter_mut()
                    .find(|a| a.id == account.id)
                    .ok_or_else(|| anyhow::anyhow!("Buddy account removed"))?;
                anyhow::ensure!(
                    quota_refresh_snapshot_matches(current, &account),
                    "Buddy billing snapshot changed"
                );
                current.quota = update.quota;
                current.quota_percent = update.quota_percent;
                current.quota_refreshed_at = update.quota_refreshed_at;
                Ok::<_, anyhow::Error>(current.clone())
            })
            .await??;
        self.refresh_account_runtime_metadata_if_changed(&account, &updated)
            .await?;
        emit_oauth_quota_updated(self, &updated, true);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn buddy_resources_merge_without_starvation_and_bound_retries() {
        let queue = RefreshQueue::default();
        let target = Target {
            product: ProviderType::WorkBuddyOAuth,
            scope: "one".into(),
            id: "a".into(),
            generation: 2,
            incarnation: 4,
        };
        for t in (0..MAX_WAIT_MS).step_by(5000) {
            queue.mark(target.clone(), t);
        }
        assert!(queue.take(MAX_WAIT_MS - 1).is_none());
        assert_eq!(queue.take(MAX_WAIT_MS).unwrap().generation, 2);
        queue.mark(target.clone(), MAX_WAIT_MS + 1);
        queue.mark(
            Target {
                scope: "two".into(),
                incarnation: 5,
                ..target
            },
            MAX_WAIT_MS + 1,
        );
        assert_eq!(
            queue.take(MAX_WAIT_MS + MERGE_MS + 1).unwrap().incarnation,
            5
        );
        assert!(queue.take(MAX_WAIT_MS + MIN_INTERVAL_MS - 1).is_none());
        assert_eq!(
            queue
                .take(MAX_WAIT_MS + MIN_INTERVAL_MS)
                .unwrap()
                .incarnation,
            4
        );
        assert!(queue.take(i64::MAX).is_none());
        assert!(queue.0.lock().unwrap().is_empty());
    }
}
