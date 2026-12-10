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
    ) -> anyhow::Result<()> {
        if changes.is_empty() || !config.has_registered_router_identity() {
            return Ok(());
        }
        anyhow::ensure!(
            self.router_supports_model_filter().await,
            "SHARE_PROVIDER_MODEL_FILTER_ROUTER_UPGRADE_REQUIRED"
        );
        client::model_filter_intents(
            &self.http_client().await,
            config,
            json!({"op":"reserve","operationId":uuid::Uuid::new_v4().to_string(),"shares":changes}),
        )
        .await?;
        Ok(())
    }

    pub(super) async fn reserve_provider_filter_changes(
        &self,
        shares: &ShareStore,
        before: &ProviderStore,
        next: &ProviderStore,
    ) -> anyhow::Result<()> {
        self.reserve_restored_filter_changes(shares, before, shares, next)
            .await
    }

    pub(super) async fn reserve_restored_filter_changes(
        &self,
        old_shares: &ShareStore,
        before: &ProviderStore,
        shares: &ShareStore,
        next: &ProviderStore,
    ) -> anyhow::Result<()> {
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
            return Ok(());
        }
        self.reserve_filter_rules(&self.config_snapshot().await, changes)
            .await
    }

    pub(crate) async fn reserve_share_filter_bindings<'a>(
        &self,
        config: &ServerConfig,
        changes: impl IntoIterator<Item = (Option<&'a Share>, &'a Share)>,
        providers: &ProviderStore,
    ) -> anyhow::Result<()> {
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

    /// A lost reserve/commit acknowledgement is resolved from durable local state
    /// under the same writer locks, including after a process restart.
    pub(super) async fn reconcile_model_filters(
        self: &Arc<Self>,
        config: &ServerConfig,
    ) -> anyhow::Result<()> {
        let Ok(_references) = self.reference_mutations.try_lock() else {
            return Ok(());
        };
        let Ok(_writer) = self.provider_commits.try_lock() else {
            return Ok(());
        };
        let http = self.http_client().await;
        let receipts = client::model_filter_intents(&http, config, json!({"op":"pending"})).await?;
        if receipts.is_empty() {
            return Ok(());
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
        drop(_writer);
        drop(_references);
        if !unpublished.is_empty() {
            // The process may have exited between the Provider commit and marking
            // its Shares dirty. Rebuild from the durable Provider even after an old ACK.
            let ids = unpublished.into_keys().collect::<Vec<_>>();
            sync_shares_to_router_with_policy(self, &ids, true).await?;
        }
        Ok(())
    }
}
