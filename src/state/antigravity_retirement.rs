use super::*;
use crate::domain::providers::model::AppKind;
use crate::domain::sharing::shares::{share_enabled_apps, Share, ShareBinding, ShareStore};

fn is_retired_binding(providers: &ProviderStore, binding: &ShareBinding) -> bool {
    providers
        .providers
        .iter()
        .find(|stored| stored.app == binding.app && stored.provider.id == binding.provider_id)
        .map_or(binding.provider_type, |stored| stored.provider_type)
        .is_retired_antigravity()
}

fn bindings_to_retire(providers: &ProviderStore, share: &Share) -> Vec<ShareBinding> {
    if share.bindings.is_empty() {
        let binding = ShareBinding {
            app: share.app,
            provider_id: share.provider_id.clone(),
            provider_type: share.provider_type,
        };
        return is_retired_binding(providers, &binding)
            .then_some(binding)
            .into_iter()
            .collect();
    }
    share
        .bindings
        .iter()
        .filter(|binding| is_retired_binding(providers, binding))
        .cloned()
        .collect()
}

fn eligible_to_retire_share(
    providers: &ProviderStore,
    share: &Share,
    has_in_flight: &impl Fn(&str) -> bool,
) -> bool {
    !share_market_deletion_blocked(share)
        && !has_in_flight(&share.id)
        && !bindings_to_retire(providers, share).is_empty()
}

#[derive(Default)]
pub(super) struct RetiredShares {
    changed: BTreeSet<String>,
    deleted: Vec<String>,
}

pub(super) fn retire_share_bindings(
    config: &ServerConfig,
    providers: &ProviderStore,
    shares: &mut ShareStore,
    has_in_flight: impl Fn(&str) -> bool,
) -> anyhow::Result<RetiredShares> {
    let candidates = shares
        .shares
        .iter()
        .filter(|share| eligible_to_retire_share(providers, share, &has_in_flight))
        .map(|share| {
            let retired = bindings_to_retire(providers, share);
            let keep = retired.len() < share.bindings.len();
            (share.id.clone(), retired, keep)
        })
        .collect::<Vec<_>>();
    let router_target = config.registered_router_identity().and_then(|identity| {
        config
            .router_api_base()
            .map(|base| (base, identity.installation_id.as_str()))
    });
    let mut result = RetiredShares::default();
    for (id, retired, keep) in candidates {
        if !keep {
            match router_target {
                Some((base, installation_id)) => {
                    shares.delete_for_router_target(&id, base, installation_id);
                }
                None => {
                    shares.delete(&id);
                }
            }
            result.deleted.push(id);
            continue;
        }
        for binding in retired {
            shares.remove_binding(&id, binding.app, &binding.provider_id)?;
        }
        if shares
            .get(&id)
            .is_some_and(|share| share.enabled && share_enabled_apps(share).is_empty())
        {
            shares.pause(&id);
        }
        result.changed.insert(id);
    }
    Ok(result)
}

fn unused_provider_keys(providers: &ProviderStore, shares: &ShareStore) -> Vec<(AppKind, String)> {
    providers
        .providers
        .iter()
        .filter(|stored| stored.provider_type.is_retired_antigravity())
        .filter(|stored| {
            shares
                .share_ids_for_provider(stored.app, &stored.provider.id)
                .is_empty()
        })
        .map(|stored| (stored.app, stored.provider.id.clone()))
        .collect()
}

fn unused_account_ids(providers: &ProviderStore, accounts: &AccountStore) -> Vec<String> {
    accounts
        .accounts
        .iter()
        .filter(|account| account.provider_type.is_retired_antigravity())
        .filter(|account| {
            !providers.providers.iter().any(|stored| {
                // Keep the original account while a retiring Share awaits settlement,
                // even when its historical Profile no longer accepts a managed binding.
                stored
                    .provider
                    .meta
                    .as_ref()
                    .and_then(|meta| meta.auth_binding.as_ref())
                    .and_then(|binding| binding.account_id.as_deref())
                    .is_some_and(|id| id.trim() == account.id)
            })
        })
        .map(|account| account.id.clone())
        .collect()
}

/// Run before publishing startup or restored stores. Each write only removes
/// data after its references were removed by the preceding durable write.
pub(super) fn migrate(
    config_dir: &Path,
    config: &ServerConfig,
    providers: &mut ProviderStore,
    accounts: &mut AccountStore,
    shares: &mut ShareStore,
    has_in_flight: impl Fn(&str) -> bool,
) -> anyhow::Result<()> {
    for account in accounts
        .accounts
        .iter()
        .filter(|account| account.provider_type.is_retired_antigravity())
    {
        remove_native_refresh_pending_receipt(config_dir, account)?;
    }
    let retired_shares = retire_share_bindings(config, providers, shares, has_in_flight)?;
    if !retired_shares.changed.is_empty() || !retired_shares.deleted.is_empty() {
        shares.save_snapshot(config_dir)?;
    }

    let retired_providers = unused_provider_keys(providers, shares);
    if !retired_providers.is_empty() {
        let mut candidate = providers.materialized_clone()?;
        for (app, id) in retired_providers {
            candidate.remove(app, &id);
        }
        candidate.seal_for_commit(config_dir)?;
        if crate::repository::server_sqlite::is_committed(config_dir)? {
            crate::repository::server_sqlite::persist_providers(config_dir, &candidate)?;
        } else {
            candidate.save(config_dir)?;
        }
        *providers = candidate;
    }

    let retired_accounts = unused_account_ids(providers, accounts);
    if !retired_accounts.is_empty() {
        for id in retired_accounts {
            accounts.delete(&id);
        }
        accounts.save_snapshot(config_dir)?;
    }
    Ok(())
}

impl ServerStateInner {
    /// Use the ordinary commit paths after the final Market acknowledgement
    /// or a request that was already in flight has finished.
    pub(super) async fn finish_antigravity_retirement(self: &Arc<Self>) -> anyhow::Result<()> {
        let has_retired_provider = self
            .providers
            .read()
            .await
            .providers
            .iter()
            .any(|provider| provider.provider_type.is_retired_antigravity());
        let has_retired_account = self
            .accounts
            .read()
            .await
            .accounts
            .iter()
            .any(|account| account.provider_type.is_retired_antigravity());
        let has_retired_share = self.shares.read().await.shares.iter().any(|share| {
            share.provider_type.is_retired_antigravity()
                || share
                    .bindings
                    .iter()
                    .any(|binding| binding.provider_type.is_retired_antigravity())
        });
        if !has_retired_provider && !has_retired_account && !has_retired_share {
            return Ok(());
        }

        let references = self.lock_reference_mutations().await;
        let providers = self.providers.read().await.clone();
        let config = self.config_snapshot().await;
        let lifecycle = self.share_lifecycle.lock().await;
        let has_in_flight = |id: &str| self.share_in_flight.has_in_flight(id);
        let shares_pending = self
            .shares
            .read()
            .await
            .shares
            .iter()
            .any(|share| eligible_to_retire_share(&providers, share, &has_in_flight));
        let retired_shares = if shares_pending {
            let root_key = crate::infra::credentials::load_root_key(&self.config_dir)?;
            let accounts = self.accounts.read().await.clone();
            self.try_mutate_shares_immediate(|shares| {
                let result = retire_share_bindings(&config, &providers, shares, has_in_flight)?;
                shares.repair_integrity_for_shares(
                    &providers,
                    &accounts,
                    &root_key.key,
                    Some(&result.changed),
                );
                Ok::<_, anyhow::Error>(result)
            })
            .await??
        } else {
            RetiredShares::default()
        };
        drop(lifecycle);
        for id in retired_shares.deleted {
            stop_share_tunnel(self, &id).await;
        }
        let retired_providers = unused_provider_keys(&providers, &*self.shares.read().await);
        let references = if retired_providers.is_empty() {
            references
        } else {
            self.commit_provider_change_under_reference_guard(references, move |store| {
                for (app, id) in retired_providers {
                    store.remove(app, &id);
                }
                Ok::<_, anyhow::Error>(((), true))
            })
            .await??;
            self.lock_reference_mutations().await
        };

        let retired_accounts =
            unused_account_ids(&*self.providers.read().await, &*self.accounts.read().await);
        if !retired_accounts.is_empty() {
            self.mutate_accounts_immediate_under_reference_guard(|accounts| {
                for id in retired_accounts {
                    accounts.delete(&id);
                }
            })
            .await?;
        }
        drop(references);
        Ok(())
    }
}
