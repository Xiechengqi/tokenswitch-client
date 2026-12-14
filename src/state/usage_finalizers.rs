//! Response bodies can be dropped outside an async context. Register the
//! resulting terminal Usage write before spawning it, so backup and restore
//! can wait for completed requests even if the task has never been polled.
use std::future::Future;
use std::sync::Mutex;

use tokio::sync::{watch, Mutex as AsyncMutex};

use super::ServerStateInner;

// Receivers are lifetime tokens. No events, payload queue or task list.
// Reuse two groups so new traffic cannot prolong a snapshot indefinitely.
#[derive(Debug, Default)]
pub(super) struct UsageFinalizers {
    current: Mutex<watch::Sender<()>>,
    draining: AsyncMutex<watch::Sender<()>>,
}

impl UsageFinalizers {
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
    pub(crate) fn track_usage_finalizer(
        &self,
        task: impl Future<Output = ()> + Send + 'static,
    ) -> impl Future<Output = ()> + Send + 'static {
        let ticket = self
            .usage_finalizers
            .current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subscribe();
        async move {
            let _ticket = ticket;
            task.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::test_state;
    use super::super::{AppKind, ServerState, UsageStore};
    use futures_util::poll;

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
