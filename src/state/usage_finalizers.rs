//! Response bodies can be dropped outside an async context. Register the
//! resulting terminal Usage write before spawning it, so backup and restore
//! can wait for completed requests even if the task has never been polled.
use std::future::Future;
use std::sync::Mutex;

use tokio::sync::{watch, Mutex as AsyncMutex};

use super::ServerStateInner;

// Transfer *both* gates at the point of no return. Dropping the HTTP caller's
// JoinHandle only detaches it; ownership extends through in-memory publication.
pub(super) type WriteGates = (
    tokio::sync::OwnedMutexGuard<()>,
    tokio::sync::OwnedMutexGuard<()>,
);

#[cfg(test)]
type PublicationBarrier = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

// Receivers are lifetime tokens. No events, payload queue or task list.
// Reuse two groups so new traffic cannot prolong a snapshot indefinitely.
#[derive(Debug, Default)]
pub(super) struct UsageFinalizers {
    current: Mutex<watch::Sender<()>>,
    draining: AsyncMutex<watch::Sender<()>>,
    #[cfg(test)]
    pub(super) before_publish: Mutex<Option<PublicationBarrier>>,
}

impl UsageFinalizers {
    #[cfg(test)]
    pub(super) async fn pause_publication(&self) {
        let pause = self.before_publish.lock().unwrap().take();
        if let Some((arrived, release)) = pause {
            let _ = arrived.send(());
            let _ = release.await;
        }
    }
    // Call before taking any store writer gates that finalization needs.
    pub(super) async fn drain(&self) {
        let mut draining = self.draining.lock().await;
        // A cancelled backup may have left an unfinished group here.
        draining.closed().await;
        {
            let mut current = self.current.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::swap(&mut *draining, &mut *current);
        }
        draining.closed().await;
    }
}

impl ServerStateInner {
    #[cfg(test)]
    pub(crate) fn pause_next_usage_publication_for_test(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (arrived, committed) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        let mut barrier = self.usage_finalizers.before_publish.lock().unwrap();
        assert!(barrier.is_none());
        *barrier = Some((arrived, wait));
        (committed, release)
    }

    pub(crate) async fn drain_usage_finalizers(&self) {
        self.usage_finalizers.drain().await;
    }

    pub(crate) fn track_usage_finalizer<T: Send + 'static>(
        &self,
        task: impl Future<Output = T> + Send + 'static,
    ) -> impl Future<Output = T> + Send + 'static {
        let ticket = self
            .usage_finalizers
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subscribe();
        async move {
            let _ticket = ticket;
            task.await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::test_state;
    use super::super::{AppKind, ServerState, UsageStore};
    use futures_util::poll;

    #[tokio::test]
    async fn cancelling_waiter_after_sqlite_commit_keeps_gates_until_publication() {
        let state = test_state();
        crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
        state.reload_persistent_stores().await.unwrap();
        let (committed, release) = state.pause_next_usage_publication_for_test();
        let writer = state.clone();
        let waiter = tokio::spawn(async move {
            writer
                .push_usage_log(super::super::tests::router_share_usage_log(
                    "cancel-in-commit",
                    "a",
                ))
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), committed)
            .await
            .unwrap()
            .unwrap();
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        assert!(state.usage_persistence.gate.try_lock().is_err());
        assert!(state
            .codex_workspace_rebind_transactions
            .try_lock()
            .is_err());
        let mut draining = Box::pin(state.usage_finalizers.drain());
        assert!(poll!(&mut draining).is_pending());
        release.send(()).unwrap();
        draining.await;
        let log = state
            .usage_snapshot()
            .await
            .logs
            .into_iter()
            .find(|l| l.request_id == "cancel-in-commit")
            .unwrap();
        let next = state
            .update_usage_log(&log.request_id, |next| {
                next.usage_revision += 1;
                next.reset_router_sync_state();
            })
            .await
            .unwrap()
            .unwrap();
        assert!(next.router_export_sequence > log.router_export_sequence);
        assert!(!state.quota_usage_is_degraded());
    }

    #[tokio::test]
    async fn downstream_disconnect_keeps_observed_stream_terminal_and_charge() {
        let state = test_state();
        let mut log = super::super::tests::router_share_usage_log("delivered-late", "a");
        log.is_streaming = true;
        log.stream_status = Some("completed".into());
        log.user_email = Some("buyer@example.com".into());
        log.quota_attribution = Some(crate::domain::usage::quota_ledger::QuotaAttribution {
            source_ref: "source".into(),
            source_epoch: 1,
            bucket_id: "shared_weekly".into(),
            started_at_ms: log.started_at_ms as i64,
        });
        state.push_usage_log(log.clone()).await.unwrap();
        state
            .finalize_usage_request_lifecycle(
                log.app,
                log.request_id.clone(),
                log.share_id.clone(),
                log.user_email.clone(),
                200,
                log.started_at_ms,
                log.started_at_ms + 100,
                1,
                true,
                Some("downstream_cancelled".into()),
                None,
                None,
            )
            .await;
        let usage = state.usage_snapshot().await;
        let current = usage.find_request(&log.request_id).unwrap().unwrap();
        assert_eq!(current.usage_state, super::super::UsageState::Observed);
        assert_eq!(current.outcome, log.outcome);
        assert_eq!(current.quota_tokens(), log.quota_tokens());
        assert_eq!(current.stream_status, log.stream_status);
        assert!(!state.quota_usage_is_degraded());
    }

    fn unfinished_rejection(
        state: &ServerState,
    ) -> impl std::future::Future<Output = ()> + 'static {
        let writer = state.clone();
        state.track_usage_finalizer(async move {
            let now = crate::infra::time::now_ms();
            writer
                .finalize_usage_request_lifecycle(
                    AppKind::Gemini,
                    "late-rejection".into(),
                    Some("retired".into()),
                    None,
                    404,
                    now,
                    now,
                    1,
                    true,
                    Some("downstream_cancelled".into()),
                    None,
                    None,
                )
                .await;
        })
    }

    #[tokio::test]
    async fn restore_keeps_prior_rejection_in_safety_backup_only() {
        for committed in [false, true] {
            check_restore(committed).await;
        }
    }

    async fn check_restore(committed: bool) {
        let state = test_state();
        if committed {
            crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
        }
        let original = state.create_consistent_backup(None).await.unwrap();
        let write = unfinished_rejection(&state);
        let mut restore = Box::pin(state.restore_backup_owned(original.id));
        assert!(poll!(&mut restore).is_pending());
        assert!(state.usage_persistence.gate.try_lock().is_ok());
        assert!(state.codex_workspace_rebind_transactions.try_lock().is_ok());
        write.await;
        assert_eq!(state.usage_snapshot().await.logs.len(), 1);
        let safety = restore.await.unwrap().pre_restore.unwrap();
        assert!(state.usage_snapshot().await.logs.is_empty());
        state.restore_backup_command(safety.id).await.unwrap();
        let saved = state.usage_snapshot().await;
        assert_eq!(saved.logs.len(), 1);
        let log = saved.logs.first().unwrap();
        assert_eq!(log.request_id, "late-rejection");
        assert_eq!(log.status_code, 404);
        assert!(log.total_tokens.is_none());
    }

    #[tokio::test]
    async fn backup_waits_for_earlier_writes_without_waiting_for_later_arrivals() {
        let state = test_state();
        let write = unfinished_rejection(&state);
        let mut backup = Box::pin(state.create_consistent_backup(None));
        assert!(poll!(&mut backup).is_pending());
        let later = state.track_usage_finalizer(async {});
        write.await;
        let manifest = tokio::time::timeout(std::time::Duration::from_secs(5), backup)
            .await
            .unwrap()
            .unwrap();
        let dir = state.config_dir.join("backups").join(manifest.id);
        assert_eq!(UsageStore::load_read_only(&dir).unwrap().logs.len(), 1);
        drop(later);
    }

    #[tokio::test]
    async fn cancelled_backup_and_unpolled_finalizers_release_their_groups() {
        let state = test_state();
        let first = state.track_usage_finalizer(async {});
        let mut cancelled = Box::pin(state.usage_finalizers.drain());
        assert!(poll!(&mut cancelled).is_pending());
        drop(cancelled);
        let second = state.track_usage_finalizer(async {});
        let mut next = Box::pin(state.usage_finalizers.drain());
        assert!(poll!(&mut next).is_pending());
        drop(first);
        assert!(poll!(&mut next).is_pending());
        drop(second);
        assert!(poll!(&mut next).is_ready());
    }
}
