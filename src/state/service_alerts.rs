//! 服务异常通知的读写和定时检查。发送期间不持有任何存储锁。
use super::*;

use crate::domain::settings::service_alerts::{
    AlertChannel, AlertEvent, AlertSendError, AlertService, InvalidAlertChannel, ServiceAlertStore,
    ServiceAlertView,
};

const FIRST_CHECK_DELAY: Duration = Duration::from_secs(3 * 60);
const CHECK_INTERVAL: Duration = Duration::from_secs(5 * 60);

impl PersistedStateSnapshot for ServiceAlertStore {
    const NAME: &'static str = "service alerts";

    fn save_snapshot(&self, config_dir: &Path) -> anyhow::Result<()> {
        self.save(config_dir)
    }

    fn load_snapshot(config_dir: &Path) -> anyhow::Result<Self> {
        Self::load(config_dir)
    }

    fn reconciliation_value(&self) -> Option<Value> {
        serde_json::to_value(self).ok()
    }
}

impl ServerStateInner {
    pub(crate) async fn service_alerts_view(&self) -> ServiceAlertView {
        self.service_alerts.read().await.view()
    }

    async fn mutate_service_alerts<R>(
        &self,
        mutate: impl FnOnce(&mut ServiceAlertStore) -> R,
    ) -> anyhow::Result<R> {
        let _commit = self.service_alerts_persistence.gate.lock().await;
        let current = self.service_alerts.read().await.clone();
        let mut candidate = current.clone();
        let result = mutate(&mut candidate);
        if candidate != current {
            persist_state_snapshot(&self.config_dir, candidate.clone()).await?;
            *self.service_alerts.write().await = candidate;
            self.service_alerts_persistence.mark_published();
        }
        Ok(result)
    }

    /// `channel: None` keeps the saved address.
    pub(crate) async fn configure_service_alerts(
        &self,
        channel: Option<AlertChannel>,
        notify_quota: bool,
    ) -> anyhow::Result<Result<ServiceAlertView, InvalidAlertChannel>> {
        self.mutate_service_alerts(|store| {
            store.configure(channel, notify_quota)?;
            Ok(store.view())
        })
        .await
    }

    pub(crate) async fn disable_service_alerts(&self) -> anyhow::Result<ServiceAlertView> {
        self.mutate_service_alerts(|store| {
            *store = ServiceAlertStore::default();
            store.view()
        })
        .await
    }
}

impl ServerStateInner {
    /// `None` when no channel is set. The result is saved only after the
    /// channel answered, so a crash in between repeats a message, never loses it.
    pub(crate) async fn send_service_alert(
        self: &Arc<Self>,
        event: AlertEvent,
        services: Vec<AlertService>,
    ) -> anyhow::Result<Option<Result<(), AlertSendError>>> {
        let Some(channel) = self.service_alerts.read().await.channel().cloned() else {
            return Ok(None);
        };
        let message = crate::api::service_alerts::alert_message(self, event, services).await;
        let result = crate::clients::alerts::send(&channel, &message).await;
        if let Err(error) = result {
            tracing::warn!(
                channel = channel.kind(),
                ?error,
                "service alert was not delivered"
            );
        }
        self.mutate_service_alerts(|store| {
            store.record(&channel, &message, result, crate::infra::time::now_ms())
        })
        .await?;
        Ok(Some(result))
    }
}

fn service_alerts_paused(state: &ServerState) -> bool {
    state.is_shutting_down() || state.market_workspace.management_locked()
}

/// 没设通知、被租用或正在关闭时什么都不查。
async fn check_service_alerts(state: &ServerState) -> anyhow::Result<()> {
    if service_alerts_paused(state) || state.service_alerts.read().await.channel().is_none() {
        return Ok(());
    }
    let services = {
        let _resources = crate::infra::resources::background().await;
        crate::api::service_alerts::service_statuses(state).await?
    };
    let due = state
        .mutate_service_alerts(|store| {
            // Alerts may have been turned off during the query.
            if store.channel().is_none() {
                return Vec::new();
            }
            store.observe(&services, crate::infra::time::now_ms())
        })
        .await?;
    for (event, services) in due {
        if service_alerts_paused(state) {
            break;
        }
        state.send_service_alert(event, services).await?;
    }
    Ok(())
}

pub fn spawn_service_alerts(state: ServerState) {
    tokio::spawn(async move {
        let mut shutdown = state.subscribe_shutdown();
        let mut delay = FIRST_CHECK_DELAY;
        loop {
            tokio::select! {
                _ = shutdown.wait_for(|stopping| *stopping) => break,
                _ = tokio::time::sleep(delay) => {}
            }
            delay = CHECK_INTERVAL;
            if let Some(_permit) = state.market_workspace.moves.enter() {
                if let Err(error) = check_service_alerts(&state).await {
                    tracing::warn!(%error, "service alert check failed");
                }
            }
        }
    });
}

#[cfg(test)]
#[path = "service_alerts_tests.rs"]
mod tests;
