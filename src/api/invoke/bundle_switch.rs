//! One local ShareStore transaction. Neither Provider resources nor the
//! address, grant, quota and usage identities are recreated.
use super::*;
use crate::domain::providers::bundle::{bundle_id, is_explicit_bundle_surface, surface_enabled};
use crate::domain::providers::runtime::{managed_account_provider_type, RuntimeModelPolicy};
use crate::domain::sharing::credential_source::capacity_pool_id_for_bindings;
use crate::domain::sharing::router_contract::ShareTokenPeriod;
use crate::domain::sharing::shares::{
    callable_bindings, ShareBindingHistory, SharePolicy, SwitchOrigin,
};
use crate::domain::usage::{history::UsageSelection, store::UsageStore};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Side {
    id: String,
    revision: u64,
    share_id: Option<String>,
    config_revision: Option<u64>,
}

fn changed() -> ApiError {
    ApiError::conflict_code(
        "switch_changed",
        "The service or address changed. Review again.",
    )
}
fn market() -> ApiError {
    ApiError::conflict_code(
        "switch_market",
        "This address is listed, rented or awaiting settlement.",
    )
}
fn invalid() -> ApiError {
    ApiError::conflict_code(
        "switch_invalid",
        "Check service credentials and subscription references.",
    )
}

fn listed(sale: &Value) -> bool {
    owner_only_market_conflict(sale)
        || ["daily", "token"].iter().any(|key| {
            sale[key]["status"]
                .as_str()
                .is_some_and(|s| s != "unlisted")
        })
}

impl Side {
    fn check<'a>(
        &self,
        store: &'a ShareStore,
        providers: &ProviderStore,
        accounts: &AccountStore,
        receiving: bool,
    ) -> Result<Option<&'a Share>, ApiError> {
        let surfaces = providers
            .providers
            .iter()
            .filter(|p| {
                is_explicit_bundle_surface(&p.provider) && bundle_id(&p.provider) == Some(&self.id)
            })
            .collect::<Vec<_>>();
        if surfaces.iter().any(|p| {
            p.provider_type.is_archived()
                || p.provider_type.is_retired()
                || !p.has_current_client_profile()
        }) {
            return Err(ApiError::conflict_code(
                "switch_retired",
                "This service has been retired.",
            ));
        }
        if surfaces.iter().map(|p| p.resource.revision).max() != Some(self.revision) {
            return Err(changed());
        }
        if !surfaces
            .iter()
            .any(|p| p.supports_client_app() && surface_enabled(&p.provider))
        {
            return Err(ApiError::conflict_code(
                "switch_disabled",
                "Enable an interface first.",
            ));
        }
        if receiving
            && surfaces.iter().any(|p| {
                managed_account_provider_type(p).is_some()
                    && authoritative_managed_account(p, accounts)
                        .is_none_or(requires_reauthorization)
            })
        {
            return Err(ApiError::conflict_code(
                "switch_login",
                "Sign in to the account again.",
            ));
        }
        if receiving
            && surfaces
                .iter()
                .filter(|p| surface_enabled(&p.provider))
                .any(|p| {
                    providers
                        .runtime_plan(p.app, &p.provider.id)
                        .is_none_or(|plan| {
                            plan.configuration_state == RuntimeConfigurationState::NeedsAttention
                                || matches!(plan.auth_ref, RuntimeAuthRef::Missing)
                        })
                })
        {
            return Err(invalid());
        }
        let owns = |app, id: &str| surfaces.iter().any(|p| p.app == app && p.provider.id == id);
        let mut matches = store.shares.iter().filter(|s| {
            s.status != "deleted"
                && (owns(s.app, &s.provider_id)
                    || s.bindings.iter().any(|b| owns(b.app, &b.provider_id)))
        });
        let current = matches.next();
        if matches.next().is_some()
            || current.is_some_and(|s| {
                !owns(s.app, &s.provider_id)
                    || s.bindings.is_empty()
                    || s.bindings.iter().any(|b| !owns(b.app, &b.provider_id))
            })
        {
            return Err(ApiError::conflict_code(
                "switch_mixed",
                "The address does not belong to a single service.",
            ));
        }
        if current.map(|s| &s.id) != self.share_id.as_ref()
            || current.map(|s| s.config_revision) != self.config_revision
        {
            return Err(changed());
        }
        if let Some(s) = current {
            if s.bindings
                .iter()
                .any(|b| b.provider_type.is_retired() || b.provider_type.is_archived())
            {
                return Err(ApiError::conflict_code(
                    "switch_retired",
                    "This service has been retired.",
                ));
            }
            if crate::state::share_market_deletion_blocked(s)
                || s.token_market.is_some()
                || !s.market_entitlements.is_empty()
                || s.user_grants.values().any(|g| {
                    g.active_market_grant() || (g.active && g.role == "token_market_paused")
                })
            {
                return Err(market());
            }
            if s.router_recovery_code().is_some()
                || s.integrity_error.is_some()
                || store.has_pending_router_delete_for_share(&s.id)
            {
                return Err(invalid());
            }
        }
        Ok(current)
    }

    fn version(&self, share: Option<&Share>) -> Value {
        json!({"id":self.id,"revision":self.revision,"shareId":share.map(|s|&s.id),"configRevision":share.map(|s|s.config_revision)})
    }
}

struct Switch {
    from: Side,
    to: Side,
    providers: ProviderStore,
    accounts: AccountStore,
    config: ServerConfig,
    state: ServerState,
}

impl Switch {
    fn stage(
        &self,
        store: &mut ShareStore,
        usage: &UsageStore,
        preview: bool,
    ) -> Result<Value, ApiError> {
        let providers = &self.providers;
        let accounts = &self.accounts;
        let target = self.to.check(store, providers, accounts, true)?;
        let source = self
            .from
            .check(
                store,
                providers,
                accounts,
                target.is_some_and(|s| s.free_access || people(s) > 0),
            )?
            .ok_or_else(changed)?;
        let mut next = store.clone();
        let mut keys = BTreeSet::new();
        let mut result = json!({});
        for (old, other, destination, key) in [
            (Some(source), target, &self.to, "from"),
            (target, Some(source), &self.from, "to"),
        ] {
            let Some(old) = old else { continue };
            let new = next
                .shares
                .iter_mut()
                .find(|s| s.id == old.id)
                .ok_or_else(changed)?;
            if let Some(peer) = other {
                install_route(new, peer);
            } else {
                let mut bindings = providers
                    .providers
                    .iter()
                    .filter(|p| {
                        is_explicit_bundle_surface(&p.provider)
                            && bundle_id(&p.provider) == Some(&destination.id)
                    })
                    .map(|p| ShareBinding {
                        app: p.app,
                        provider_id: p.provider.id.clone(),
                        provider_type: p.provider_type,
                    })
                    .collect::<Vec<_>>();
                bindings.sort_by_key(|b| b.app);
                let primary = bindings
                    .iter()
                    .find(|b| !providers.surface_is_disabled(b.app, &b.provider_id))
                    .ok_or_else(invalid)?;
                new.app = primary.app;
                new.provider_id = primary.provider_id.clone();
                new.provider_type = primary.provider_type;
                new.bindings = bindings;
                let root = crate::infra::credentials::load_root_key(&self.state.config_dir)
                    .map_err(ApiError::internal)?;
                new.capacity_pool_id =
                    capacity_pool_id_for_bindings(providers, accounts, &new.bindings, &root.key)
                        .map_err(|_| invalid())?;
                new.subscription_level = None;
                new.account_email = None;
                new.quota_percent = None;
                new.display_name = providers
                    .providers
                    .iter()
                    .find(|p| p.app == new.app && p.provider.id == new.provider_id)
                    .map(StoredProvider::public_name);
            }
            let origin = next.switch_origins.remove(&old.id).filter(|item| {
                item.revision == old.config_revision
                    && item.provider_id == new.provider_id
                    && item.capacity_pool_id == new.capacity_pool_id
            });
            if other.is_none() {
                let policy = origin
                    .as_ref()
                    .and_then(|item| item.unaddressed_policy.clone())
                    .unwrap_or_default();
                install_policy(new, &policy);
            }
            let allowed = origin
                .and_then(|item| item.enabled_apps)
                .or_else(|| old.enabled_apps.clone());
            new.enabled_apps = allowed.map(|apps| {
                new.bindings
                    .iter()
                    .filter_map(|b| apps.contains(&b.app).then_some(b.app))
                    .collect()
            });
            if other.is_none() || new.enabled_apps != old.enabled_apps {
                next.switch_origins.insert(
                    old.id.clone(),
                    SwitchOrigin {
                        revision: old.config_revision.saturating_add(1),
                        provider_id: old.provider_id.clone(),
                        capacity_pool_id: old.capacity_pool_id.clone(),
                        enabled_apps: old.enabled_apps.clone(),
                        unaddressed_policy: other.is_none().then(|| SharePolicy {
                            allow_personal_credits: old.allow_personal_credits,
                            auto_consume_banked_reset: old.auto_consume_banked_reset,
                            banked_reset_expiry_lead_minutes: old.banked_reset_expiry_lead_minutes,
                            previous_response_cache_enabled: old.previous_response_cache_enabled,
                            grok_media_policy: old.grok_media_policy,
                            ..Default::default()
                        }),
                    },
                );
            }
            record_switch(old, new);
            // A reset window is tied to one upstream quota source. Starting
            // a new one here could silently reset a person's consumption.
            let follows_reset = |grant: &ShareUserGrant| {
                grant.active
                    && std::iter::once(&grant.policy)
                        .chain(grant.pending_value_quota.iter().map(|p| &p.policy))
                        .any(|policy| policy.token_period == ShareTokenPeriod::AccountReset)
            };
            if old.capacity_pool_id != new.capacity_pool_id
                && old.user_grants.values().any(follows_reset)
            {
                return Err(ApiError::conflict_code(
                    "switch_cycle",
                    "A quota follows the current account reset cycle.",
                )
                .with_details(json!({"side":key})));
            }
            if callable_bindings(new, providers).is_empty() {
                return Err(ApiError::conflict_code(
                    "switch_apps",
                    "No enabled interface remains for this address.",
                ));
            }
            if !self
                .state
                .switch_value_ready(new, providers, &self.config)
                .map_err(ApiError::internal)?
            {
                return Err(ApiError::conflict_code(
                    "switch_price",
                    "USD quotas cannot be metered on the new service.",
                ));
            }
            keys.extend(new.bindings.iter().map(|b| (b.app, b.provider_id.clone())));
            if preview {
                result[key] = impact(store, old, new, self, usage).map_err(ApiError::internal)?;
            }
        }
        next.refresh_runtime_snapshots_for_providers(&keys, providers, Some(accounts), usage);
        crate::domain::sharing::subscription_identity::validate_subscription_reference_graph_transition(
            providers, accounts, store, providers, accounts, &next,
        )
        .map_err(|_| invalid())?;
        self.state
            .validate_capability_transition(store, &next, providers, &self.config)
            .map_err(|_| invalid())?;
        if !preview {
            result = json!({"ok":true,"reverse":{
                "from":self.to.version(next.get(&source.id)),
                "to":self.from.version(target.and_then(|s|next.get(&s.id)))
            }});
            *store = next;
        }
        Ok(result)
    }
}

fn install_route(new: &mut Share, peer: &Share) {
    new.app = peer.app;
    new.provider_id = peer.provider_id.clone();
    new.provider_type = peer.provider_type;
    new.bindings = peer.bindings.clone();
    new.capacity_pool_id = peer.capacity_pool_id.clone();
    new.subscription_level = peer.subscription_level.clone();
    new.account_email = peer.account_email.clone();
    new.quota_percent = peer.quota_percent;
    new.display_name = peer.display_name.clone();
    install_policy(new, &peer.policy);
}

fn install_policy(new: &mut Share, policy: &SharePolicy) {
    new.allow_personal_credits = policy.allow_personal_credits;
    new.auto_consume_banked_reset = policy.auto_consume_banked_reset;
    new.banked_reset_expiry_lead_minutes = policy.banked_reset_expiry_lead_minutes;
    new.previous_response_cache_enabled = policy.previous_response_cache_enabled;
    new.grok_media_policy = policy.grok_media_policy;
    // Personal approvals prove a specific binding history. Never mint an
    // approval for another address, even when both lists contain the email.
    if new.grant_capabilities.is_some() || policy.grant_capabilities.is_some() {
        new.grant_capabilities = Some(BTreeMap::new());
        new.capability_policy = None;
    } else {
        new.capability_policy = policy
            .capability_policy
            .clone()
            .or_else(|| new.capability_policy.as_ref().map(|_| Default::default()));
    }
    for grant in new.user_grants.values_mut() {
        grant.effective_operations = None;
    }
}

fn record_switch(old: &Share, new: &mut Share) {
    let apps = old
        .bindings
        .iter()
        .chain(&new.bindings)
        .map(|b| b.app)
        .collect::<BTreeSet<_>>();
    let now = crate::infra::time::now_ms();
    for app in apps {
        let id = |s: &Share| {
            s.bindings
                .iter()
                .find(|b| b.app == app)
                .map(|b| b.provider_id.clone())
        };
        new.binding_history.push(ShareBindingHistory {
            app,
            previous_provider_id: id(old),
            next_provider_id: id(new),
            previous_subscription_identity_fingerprint: None,
            next_subscription_identity_fingerprint: None,
            changed_at_ms: now,
            change_kind: Some("bundle_switch".into()),
        });
    }
}

fn people(s: &Share) -> usize {
    s.user_grants
        .values()
        .filter(|g| g.active && g.role != "owner")
        .count()
}

fn impact(
    store: &ShareStore,
    old: &Share,
    new: &Share,
    switch: &Switch,
    usage: &UsageStore,
) -> anyhow::Result<Value> {
    let providers = &switch.providers;
    let next = callable_bindings(new, providers);
    let now = crate::infra::time::now_ms();
    let catalogs = next
        .iter()
        .filter_map(|(app, id)| {
            use crate::state::provider_model_menu::supplier_models::{Source, DAY_MS};
            let stored = providers
                .providers
                .iter()
                .find(|p| p.app == *app && p.provider.id == *id)?;
            let source = Source::from_provider(stored, &switch.accounts)?;
            switch.state.supplier_cache().read(|cache| {
                let catalog = cache.observations.get(&source.key)?;
                if catalog.stale
                    || catalog.truncated
                    || catalog.models.is_empty()
                    || (now as i64).saturating_sub(catalog.fetched_at_ms) > DAY_MS
                    || cache
                        .attempts
                        .get(&source.group())
                        .is_some_and(|a| a.failures > 0)
                {
                    return None;
                }
                Some((
                    *app,
                    catalog
                        .models
                        .iter()
                        .map(|m| m.id.clone())
                        .collect::<BTreeSet<_>>(),
                ))
            })
        })
        .collect::<BTreeMap<_, _>>();
    let current = callable_bindings(old, providers);
    let owner = |email: &str| {
        old.owner_email
            .as_deref()
            .or(switch.config.owner.email.as_deref())
            .is_some_and(|o| o.trim().eq_ignore_ascii_case(email))
            || old
                .user_grants
                .get(email)
                .is_some_and(|g| g.role == "owner")
    };
    // Check the same address and grant rules used at admission, including
    // per-interface restrictions. Read each USD balance at most once.
    let mut eligible = BTreeMap::new();
    for (email, grant) in &old.user_grants {
        if !grant.active || owner(email) {
            continue;
        }
        let apps = current
            .keys()
            .copied()
            .filter(|app| {
                store
                    .check_for_invocation(&old.id, *app, Some(email), now as i64)
                    .is_ok()
            })
            .collect::<BTreeSet<_>>();
        if !apps.is_empty()
            && crate::state::ServerStateInner::value_quota_exhausted_blocking(
                &switch.state.config_dir,
                &switch.config,
                &old.id,
                email,
                grant,
                now as i64,
            ) != Some(true)
        {
            eligible.insert(email.to_ascii_lowercase(), apps);
        }
    }
    let mut owner_apps = BTreeSet::new();
    let mut lost = current
        .keys()
        .copied()
        .filter(|app| !next.contains_key(app))
        .map(|app| (app, BTreeSet::new()))
        .collect::<BTreeMap<_, _>>();
    let mut recent = BTreeSet::new();
    let mut models = BTreeSet::new();
    usage.visit_logs(
        &UsageSelection {
            share_id: Some(old.id.clone()),
            from_ms: Some(now.saturating_sub(7 * 86_400_000)),
            to_ms: Some(now + 1),
            is_health_check: Some(false),
            ..Default::default()
        },
        |log| {
            if !log.is_user_inference() || !(200..300).contains(&log.status_code) {
                return Ok(());
            }
            let Some(email) = log
                .user_email
                .as_deref()
                .map(str::trim)
                .filter(|e| !e.is_empty())
            else {
                return Ok(());
            };
            let email = email.to_ascii_lowercase();
            if owner(&email) {
                owner_apps.insert(log.app);
            } else {
                if old.free_access
                    && !old.user_grants.get(&email).is_some_and(|g| g.active)
                    && current.contains_key(&log.app)
                    && store
                        .check_for_invocation(&old.id, log.app, Some(&email), now as i64)
                        .is_ok()
                {
                    eligible.entry(email.clone()).or_default().insert(log.app);
                }
                if !eligible
                    .get(&email)
                    .is_some_and(|apps| apps.contains(&log.app))
                {
                    return Ok(());
                }
                recent.insert(email.clone());
                if let Some(group) = lost.get_mut(&log.app) {
                    group.insert(email);
                }
            }
            if let (Some(id), Some(model)) = (next.get(&log.app), log.requested_model.as_ref()) {
                if let Some(plan) = providers.runtime_plan(log.app, id) {
                    if matches!(plan.model_policy, RuntimeModelPolicy::Passthrough { .. })
                        && (plan
                            .model_policy
                            .request_filter()
                            .is_some_and(|filter| !filter.allows(model))
                            || catalogs
                                .get(&log.app)
                                .is_some_and(|known| !known.contains(model))
                            || plan.coding_plan.as_ref().is_some_and(|c| {
                                c.fixed_origin != "https://api.kimi.com"
                                    && !c.models.is_empty()
                                    && !c.allows_model(model)
                            }))
                    {
                        models.insert(model.clone());
                    }
                }
            }
            Ok(())
        },
    )?;
    Ok(
        json!({"people":eligible.len(),"recent":recent.len(),"ownerUsed":!owner_apps.is_empty(),"models":models,
        "reconfirm":old.grant_capabilities.as_ref().is_some_and(|map|!map.is_empty()),
        "lost":lost.into_iter().map(|(app,users)|json!({"app":app,"people":users.len(),"ownerUsed":owner_apps.contains(&app)})).collect::<Vec<_>>()}),
    )
}

pub(in crate::api) async fn web_bundle_switch(
    state: &ServerState,
    args: &Value,
    apply: bool,
) -> Result<Value, ApiError> {
    let from: Side = web_arg_value(args, "from")?;
    let to: Side = web_arg_value(args, "to")?;
    if from.id == to.id || from.share_id.is_none() {
        return Err(changed());
    }
    let ids = from
        .share_id
        .iter()
        .chain(&to.share_id)
        .cloned()
        .collect::<Vec<_>>();
    let config = state.config_snapshot().await;
    if config.workspace.is_some() || state.market_workspace.management_locked() {
        return Err(ApiError::forbidden("Client owner required"));
    }
    // Do not contact the Router on each busy retry. Recheck under
    // admission lock after all network preflights.
    let force = apply && args.get("force").and_then(Value::as_bool) == Some(true);
    if apply && !force {
        let count = ids.iter().fold(0u32, |n, id| {
            n.saturating_add(state.share_in_flight.count(id))
        });
        if count > 0 {
            return Ok(json!({"inFlight":count}));
        }
    }
    let sales = state.switch_market_sales().await.map_err(|_| {
        ApiError::conflict_code("switch_unverified", "Could not verify marketplace status.")
    })?;
    for id in &ids {
        if state.whole_rental(id).await.is_some() || sales.get(id).is_some_and(listed) {
            return Err(market());
        }
    }
    let reference = state.lock_reference_mutations().await;
    let providers = state.providers.read().await.clone();
    let accounts = state.accounts.read().await.clone();
    let mut switch = Switch {
        from,
        to,
        providers,
        accounts,
        config,
        state: state.clone(),
    };
    if !apply {
        let mut store = state.shares.read().await.clone();
        return state
            .query_usage(move |usage| Ok(switch.stage(&mut store, usage, true)))
            .await
            .map_err(ApiError::internal)?;
    }
    // A published model allowlist is guarded by Router reservations, even
    // when only the address changes. Repeat the checks on the commit snapshot.
    let mut reserved = false;
    if switch.config.has_registered_router_identity()
        && switch.providers.providers.iter().any(|p| {
            bundle_id(&p.provider).is_some_and(|id| id == switch.from.id || id == switch.to.id)
                && switch
                    .providers
                    .runtime_plan(p.app, &p.provider.id)
                    .is_some_and(|p| p.model_policy.request_filter().is_some())
        })
    {
        let previous = state.shares.read().await.clone();
        let mut staged = previous.clone();
        let checked = state
            .query_usage(move |usage| {
                let result = switch.stage(&mut staged, usage, false);
                Ok((result, switch, staged))
            })
            .await
            .map_err(ApiError::internal)?;
        let (result, checked_switch, staged) = checked;
        result?;
        switch = checked_switch;
        let changes = ids
            .iter()
            .filter_map(|id| Some((previous.get(id), staged.get(id)?)))
            .collect::<Vec<_>>();
        reserved = !state
            .reserve_share_filter_bindings(&switch.config, changes, &switch.providers)
            .await
            .map_err(ApiError::provider_write)?
            .is_empty();
    }
    let gate = match state.lock_share_switch(&ids, force).await {
        Ok(lock) => lock,
        Err(count) => return Ok(json!({"inFlight":count})),
    };
    switch.accounts = state.accounts.read().await.clone();
    let result = state
        .try_mutate_share_quota_immediate(move |store, usage, _| switch.stage(store, usage, false))
        .await
        .map_err(ApiError::internal)??;
    drop(gate);
    drop(reference);
    let store = state.shares.read().await;
    for id in &ids {
        if let Some(share) = store.get(id) {
            emit_share_event(state, "share.changed", share, "bundle_switch");
        }
    }
    drop(store);
    if state
        .config_snapshot()
        .await
        .has_registered_router_identity()
    {
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(error) = crate::state::sync_shares_to_router(&state, &ids).await {
                tracing::warn!(%error,"address switch awaits Router synchronization");
            } else if reserved {
                state.spawn_model_filter_reconciliation();
            }
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sale_and_unsettled_states_prevent_switching() {
        for sale in [
            json!({"affectedBuyers":1}),
            json!({"daily":{"status":"active"}}),
            json!({"token":{"status":"unavailable"}}),
            json!({"token":{"status":"paused"}}),
        ] {
            assert!(listed(&sale));
        }
        assert!(!listed(
            &json!({"daily":{"status":"unlisted"},"token":{"status":"unlisted"}})
        ));
    }

    #[tokio::test]
    async fn retired_and_reauthorization_targets_fail_before_publication() {
        let (state, args) = super::super::share_router_preflight_tests::switch_fixture(true).await;
        let side: Side = web_arg_value(&args, "to").unwrap();
        let mut providers = state.providers_snapshot().await;
        let mut accounts = AccountStore::default();
        let store = state.shares.read().await;
        let before = json!(*store);
        for kind in [
            ProviderType::CursorOAuth,
            ProviderType::DeepSeekAccount,
            ProviderType::CodexOAuth,
        ] {
            let stored = providers
                .providers
                .iter_mut()
                .find(|p| p.provider.id == side.id && p.app == AppKind::Codex)
                .unwrap();
            stored.provider_type = kind;
            let code = if kind == ProviderType::CodexOAuth {
                stored.resource.profile_id = Some(
                    crate::domain::providers::registry::ProfileId::parse("codex.openai_oauth")
                        .unwrap(),
                );
                stored.provider.meta.get_or_insert_default().auth_binding =
                    Some(crate::domain::providers::model::AuthBinding {
                        source: Some("account".into()),
                        auth_provider: Some("codex_oauth".into()),
                        account_id: Some("expired".into()),
                        auth_identity_generation: Some(7),
                    });
                accounts.accounts.push(
                    serde_json::from_value(json!({"id":"expired","providerType":"codex_oauth",
                    "authIdentityGeneration":7,"needsRelogin":true}))
                    .unwrap(),
                );
                "switch_login"
            } else {
                "switch_retired"
            };
            assert_eq!(
                side.check(&store, &providers, &accounts, true)
                    .unwrap_err()
                    .code,
                Some(code)
            );
            assert_eq!(json!(*store), before);
        }
    }

    #[tokio::test]
    async fn three_to_one_keeps_the_allowlist_and_does_not_transfer_personal_approvals() {
        use crate::domain::sharing::shares::share_enabled_apps;
        use crate::domain::usage::store::UsageLog;
        let (state, args) = super::super::share_router_preflight_tests::switch_fixture(true).await;
        let switch = Switch {
            from: web_arg_value(&args, "from").unwrap(),
            to: web_arg_value(&args, "to").unwrap(),
            providers: state.providers_snapshot().await,
            accounts: AccountStore::default(),
            config: state.config_snapshot().await,
            state: state.clone(),
        };
        let mut store = state.shares.read().await.clone();
        let mut source = store.shares.remove(0);
        let mut target = store.shares.remove(0);
        source.bindings.push(ShareBinding {
            app: AppKind::Gemini,
            provider_id: source.provider_id.clone(),
            provider_type: ProviderType::Gemini,
        });
        target.bindings.retain(|b| b.app == AppKind::Claude);
        target.enabled_apps = Some(BTreeSet::from([AppKind::Claude]));
        source.grant_capabilities = Some(BTreeMap::from([(
            "user@example.test".into(),
            Default::default(),
        )]));
        for user in ["one", "two", "expired", "inactive", "owner"] {
            let email = format!("{user}@example.test");
            let mut grant = ShareUserGrant {
                email: email.clone(),
                active: user != "inactive",
                role: if user == "owner" { "owner" } else { "shareto" }.into(),
                ..Default::default()
            };
            if user == "expired" {
                grant.policy.expires_at = Some(1);
            }
            source.user_grants.insert(email, grant);
        }
        let old = source.clone();
        let single = target.clone();
        install_route(&mut source, &single);
        record_switch(&old, &mut source);
        install_route(&mut target, &old);
        record_switch(&single, &mut target);
        assert_eq!(source.bindings.len(), 1);
        assert_eq!(target.bindings.len(), 3);
        assert_eq!(
            share_enabled_apps(&target),
            BTreeSet::from([AppKind::Claude])
        );
        assert!(target.grant_capabilities.as_ref().unwrap().is_empty());
        assert_eq!(source.binding_history.len(), old.binding_history.len() + 3);
        let mut usage = UsageStore::default();
        for (user, days) in [
            ("one", 1),
            ("ONE", 2),
            ("two", 6),
            ("old", 8),
            ("removed", 1),
            ("expired", 1),
            ("inactive", 1),
            ("owner", 2),
        ] {
            let mut log = UsageLog::new(
                AppKind::Codex,
                old.provider_id.clone(),
                "first".into(),
                old.provider_type,
                200,
                10,
                Default::default(),
                Default::default(),
            );
            log.created_at_ms -= days * 86_400_000;
            log.share_id = Some(old.id.clone());
            log.user_email = Some(format!("{user}@example.test"));
            usage.push(log);
        }
        store.shares.push(old.clone());
        let report = impact(&store, &old, &source, &switch, &usage).unwrap();
        assert_eq!(report["people"], 2);
        assert_eq!(report["ownerUsed"], true);
        assert_eq!(report["recent"], 2);
        assert_eq!(report["lost"][0]["app"], "codex");
        assert_eq!(report["lost"][0]["people"], 2);
        store.shares[0].owner_only = true;
        let private = impact(&store, &store.shares[0], &source, &switch, &usage).unwrap();
        assert_eq!(private["people"], 0);
        assert_eq!(private["recent"], 0);
        assert_eq!(private["ownerUsed"], true);
    }
}
