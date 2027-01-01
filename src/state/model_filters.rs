use super::*;
use crate::domain::providers::request_filter::RequestModelFilter;
use serde_json::json;

#[derive(Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct BindingRule {
    provider_id: String,
    filter: Option<RequestModelFilter>,
}
type Rules = BTreeMap<String, BindingRule>;

fn share_rules(share: &Share, providers: &ProviderStore) -> Rules {
    share
        .bindings
        .iter()
        .map(|binding| {
            let filter = providers
                .runtime_plan(binding.app, &binding.provider_id)
                .and_then(|plan| plan.model_policy.request_filter().cloned());
            (
                binding.app.as_str().to_owned(),
                BindingRule {
                    provider_id: binding.provider_id.clone(),
                    filter,
                },
            )
        })
        .collect()
}

pub(super) fn share_has_filter(share: &Share, providers: &ProviderStore) -> bool {
    share.bindings.iter().any(|binding| {
        providers
            .runtime_plan(binding.app, &binding.provider_id)
            .is_some_and(|plan| plan.model_policy.request_filter().is_some())
    })
}

impl ServerStateInner {
    pub(crate) async fn router_supports_model_filter(&self) -> bool {
        self.router_log_capabilities()
            .await
            .is_some_and(|c| c.model_filter)
    }

    pub(crate) async fn check_model_filter_support(
        &self,
        share: &Share,
        providers: &ProviderStore,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            !share_has_filter(share, providers) || self.router_supports_model_filter().await,
            "SHARE_PROVIDER_MODEL_FILTER_ROUTER_UPGRADE_REQUIRED"
        );
        Ok(())
    }

    async fn reserve_filter_rules(
        &self,
        config: &ServerConfig,
        changes: BTreeMap<String, Rules>,
    ) -> anyhow::Result<Vec<String>> {
        if changes.is_empty() || !config.has_registered_router_identity() {
            return Ok(Vec::new());
        }
        // An expired or missing heartbeat cannot tell us the Router is too old.
        let capabilities = self
            .router_log_capabilities()
            .await
            .context(client::ModelFilterIntentError::Unavailable)?;
        anyhow::ensure!(
            capabilities.model_filter,
            "SHARE_PROVIDER_MODEL_FILTER_ROUTER_UPGRADE_REQUIRED"
        );
        let receipts = client::model_filter_intents(
            &self.http_client().await,
            config,
            json!({"op":"reserve","operationId":uuid::Uuid::new_v4().to_string(),"shares":changes}),
        )
        .await?;
        // Unpublished Shares have no reservation, even if included in the request.
        Ok(changes
            .into_keys()
            .filter(|id| receipts.contains_key(id))
            .collect())
    }

    pub(super) async fn reserve_provider_filter_changes(
        &self,
        shares: &ShareStore,
        before: &ProviderStore,
        next: &ProviderStore,
    ) -> anyhow::Result<Vec<String>> {
        self.reserve_restored_filter_changes(shares, before, shares, next)
            .await
    }

    pub(super) async fn reserve_restored_filter_changes(
        &self,
        old_shares: &ShareStore,
        before: &ProviderStore,
        shares: &ShareStore,
        next: &ProviderStore,
    ) -> anyhow::Result<Vec<String>> {
        let mut changes = BTreeMap::new();
        for share in &shares.shares {
            let previous = old_shares.get(&share.id);
            if !share_has_filter(share, next)
                && !previous.is_some_and(|s| share_has_filter(s, before))
            {
                continue;
            }
            let rules = share_rules(share, next);
            if !previous.is_some_and(|s| share_rules(s, before) == rules) {
                changes.insert(share.id.clone(), rules);
            }
        }
        if changes.is_empty() {
            return Ok(Vec::new());
        }
        self.reserve_filter_rules(&self.config_snapshot().await, changes)
            .await
    }

    pub(crate) async fn reserve_share_filter_bindings<'a>(
        &self,
        config: &ServerConfig,
        changes: impl IntoIterator<Item = (Option<&'a Share>, &'a Share)>,
        providers: &ProviderStore,
    ) -> anyhow::Result<Vec<String>> {
        let mut targets = BTreeMap::new();
        for (previous, staged) in changes {
            if !share_has_filter(staged, providers)
                && !previous.is_some_and(|s| share_has_filter(s, providers))
            {
                continue;
            }
            let rules = share_rules(staged, providers);
            if !previous.is_some_and(|s| share_rules(s, providers) == rules) {
                targets.insert(staged.id.clone(), rules);
            }
        }
        self.reserve_filter_rules(config, targets).await
    }

    pub(super) fn spawn_restored_model_filter_sync(self: &Arc<Self>, ids: Vec<String>) {
        let state = self.clone();
        tokio::spawn(async move {
            let result: anyhow::Result<()> = async {
                // Reload invalidates negotiated capabilities. Refresh them before
                // publishing restored Shares, without waiting for the next tick.
                let config = state.config_snapshot().await;
                let capabilities = background::request_router_capabilities(&state, &config).await?;
                state
                    .record_router_quota_capability(&config, capabilities)
                    .await;
                sync_shares_to_router_with_policy(&state, &ids, true).await?;
                state.reconcile_model_filters(&config, true).await
            }
            .await;
            if let Err(error) = result {
                tracing::warn!(%error, "Restored model filter synchronization deferred to heartbeat");
            }
        });
    }

    pub(crate) fn spawn_model_filter_reconciliation(self: &Arc<Self>) {
        let state = self.clone();
        tokio::spawn(async move {
            let config = state.config_snapshot().await;
            if let Err(error) = state.reconcile_model_filters(&config, true).await {
                tracing::warn!(%error, "Model filter confirmation deferred to heartbeat");
            }
        });
    }

    /// A lost reserve/commit acknowledgement is resolved from durable local state
    /// under the same writer locks, including after a process restart.
    pub(super) async fn reconcile_model_filters(
        self: &Arc<Self>,
        config: &ServerConfig,
        wait_for_commit: bool,
    ) -> anyhow::Result<()> {
        let unpublished = self
            .confirm_pending_model_filters(config, wait_for_commit)
            .await?;
        if !unpublished.is_empty() {
            // A restore or a lost ACK may leave the published descriptor behind.
            // Release both writer locks for sync, then re-read under the locks.
            sync_shares_to_router_with_policy(self, &unpublished, true).await?;
            self.confirm_pending_model_filters(config, true).await?;
        }
        Ok(())
    }

    async fn confirm_pending_model_filters(
        &self,
        config: &ServerConfig,
        wait_for_commit: bool,
    ) -> anyhow::Result<Vec<String>> {
        let locks = async {
            let references = self.reference_mutations.lock().await;
            (references, self.provider_commits.lock().await)
        };
        // Publication may complete while the saving task still owns the locks.
        // Heartbeats keep their non-blocking behavior.
        let Some((_references, _writer)) = (if wait_for_commit {
            tokio::time::timeout(Duration::from_secs(1), locks)
                .await
                .ok()
        } else {
            locks.now_or_never()
        }) else {
            return Ok(Vec::new());
        };
        let http = self.http_client().await;
        let receipts = client::model_filter_intents(&http, config, json!({"op":"pending"})).await?;
        if receipts.is_empty() {
            return Ok(Vec::new());
        }
        let current = {
            let providers = self.providers.read().await;
            let shares = self.shares.read().await;
            receipts
                .keys()
                .map(|id| {
                    (
                        id.clone(),
                        shares
                            .get(id)
                            .map(|s| share_rules(s, &providers))
                            .unwrap_or_default(),
                    )
                })
                .collect::<BTreeMap<_, _>>()
        };
        let unpublished = client::model_filter_intents(
            &http,
            config,
            json!({"op":"confirm","shares":current,"receipts":receipts}),
        )
        .await?;
        Ok(unpublished.into_keys().collect())
    }
}
