//! Only the fields needed to create fresh tenant resources cross the tunnel.
//! No Debug on this payload. Never return a serde or provider error to the caller.
use super::*;
use crate::domain::accounts::{
    managers::{manager_for, AccountManager},
    store::{Account, AccountStore, UpsertAccountInput},
};
use crate::domain::providers::runtime::{
    authoritative_managed_account, managed_account_provider_type,
};
use crate::domain::sharing::{
    capabilities::ShareCapabilityPolicy,
    invariants::validate_share_import,
    router_contract::{ShareUserGrant, ShareUserPolicy},
    shares::normalize_share_subdomain,
};
use crate::market_lease::{
    moves::{Mapping, Receipt},
    Grant,
};
use anyhow::{ensure, Context};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Portable {
    version: u8,
    lease_id: String,
    accounts: Vec<Account>,
    active_codex: Option<String>,
    providers: ProviderStore,
    shares: Vec<Link>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Link {
    old_id: String,
    slug: String,
    settings: UpsertShareInput,
    personal_only: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    owner_only: bool,
    owner_policy: Option<ShareUserPolicy>,
    capabilities: Option<ShareCapabilityPolicy>,
    owner_capabilities: Option<ShareCapabilityPolicy>,
    reauthorize: bool,
}

fn login(mut a: Account) -> Account {
    a.quota = None;
    a.quota_percent = None;
    a.quota_next_refresh_at = None;
    a.quota_refreshed_at = None;
    a.last_refresh_error = None;
    a.quota_refresh_failure = None;
    a.rate_limited_until = None;
    a.refresh_consecutive_failures = 0;
    a.capacity_pool_limits.clear();
    a.quota_window_observations.clear();
    a.capability_observations.clear();
    a.codex_passive_quota = None;
    a.antigravity_access_generations.clear();
    a
}

fn portable_policy(mut policy: ShareCapabilityPolicy) -> ShareCapabilityPolicy {
    policy.coverage_acknowledgements.clear();
    policy
}

impl Link {
    fn from_share(s: &Share) -> anyhow::Result<Self> {
        let owner = s.owner_email.as_deref().unwrap_or_default();
        // A Share that never reached the Router has no address yet. It must not
        // block the backup of everything else.
        let slug = s
            .tunnel_subdomain
            .as_deref()
            .and_then(|name| name.split("--").next())
            .filter(|slug| !slug.is_empty())
            .unwrap_or("my-share")
            .to_owned();
        let settings = UpsertShareInput {
            id: None,
            owner_email: None,
            app: s.app,
            provider_id: s.provider_id.clone(),
            provider_type: s.provider_type,
            display_name: s.display_name.clone(),
            enabled: Some(s.enabled),
            status: Some(s.status.clone()),
            subscription_level: None,
            account_email: None,
            quota_percent: None,
            tunnel_subdomain: None,
            token_limit: s.token_limit,
            parallel_limit: s.parallel_limit,
            expires_at: s.expires_at,
            free_access: None,
            allow_personal_credits: Some(s.allow_personal_credits),
            auto_consume_banked_reset: Some(s.auto_consume_banked_reset),
            banked_reset_expiry_lead_minutes: Some(s.banked_reset_expiry_lead_minutes),
            previous_response_cache_enabled: Some(s.previous_response_cache_enabled),
            grok_media_policy: Some(s.grok_media_policy),
            auto_start: Some(s.auto_start),
            description: s.description.clone(),
            enabled_apps: s.enabled_apps.clone(),
            bindings: s.bindings.clone(),
            runtime_snapshot: None,
            user_grants: Default::default(),
        };
        Ok(Self {
            old_id: s.id.clone(),
            slug,
            settings,
            personal_only: s.personal_only,
            owner_only: s.owner_only,
            owner_policy: s.user_grants.get(owner).map(|g| g.policy.clone()),
            capabilities: s.capability_policy.clone().map(portable_policy),
            owner_capabilities: s
                .grant_capabilities
                .as_ref()
                .and_then(|map| map.get(owner))
                .cloned()
                .map(portable_policy),
            reauthorize: s.free_access
                || s.user_grants
                    .values()
                    .any(|g| g.active && !g.email.eq_ignore_ascii_case(owner)),
        })
    }
}

pub(super) struct Graph {
    pub accounts: AccountStore,
    pub providers: ProviderStore,
    pub shares: ShareStore,
}

pub(super) fn empty(p: &ProviderStore, a: &AccountStore, s: &ShareStore) -> bool {
    p.providers.is_empty() && a.accounts.is_empty() && s.shares.is_empty()
}

impl Portable {
    pub fn snapshot(
        id: &str,
        p: &ProviderStore,
        a: &AccountStore,
        s: &ShareStore,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            version: 1,
            lease_id: id.to_owned(),
            accounts: a.accounts.iter().cloned().map(login).collect(),
            active_codex: a.active_codex_oauth_account_id.clone(),
            providers: p.materialized_clone()?,
            shares: s
                .shares
                .iter()
                .filter(|s| s.status != "deleted")
                .map(Link::from_share)
                .collect::<anyhow::Result<_>>()?,
        })
    }

    pub fn build(
        self,
        grant: &Grant,
        mut shares: ShareStore,
        root: &[u8; 32],
    ) -> anyhow::Result<(Graph, Receipt)> {
        ensure!(
            self.version == 1
                && uuid::Uuid::parse_str(&self.lease_id).is_ok()
                && self.lease_id != grant.lease_id
        );
        ensure!(!self.accounts.is_empty() || !self.providers.providers.is_empty());
        let mut accounts = AccountStore::default();
        let mut receipt = Receipt::default();
        let mut ids = BTreeSet::new();
        for (i, a) in self.accounts.into_iter().map(login).enumerate() {
            ensure!(!a.id.trim().is_empty() && a.id.len() <= 256 && ids.insert(a.id.clone()));
            ensure!(
                a.auth_identity_generation > 0
                    && a.auth_identity_generation < i64::MAX as u64
                    && a.token_refresh_generation < i64::MAX as u64
            );
            for (name, value) in &a.extra_headers {
                axum::http::HeaderName::from_bytes(name.as_bytes())?;
                axum::http::HeaderValue::from_str(value)?;
            }
            let input: UpsertAccountInput = serde_json::from_value(serde_json::to_value(&a)?)?;
            if a.needs_relogin {
                // Its credentials may be gone already. Bring it along so the
                // tenant can sign in again instead of losing its providers.
                a.provider_type.ensure_active()?;
                accounts.upsert(input);
            } else {
                manager_for(a.provider_type).finish_login(&mut accounts, input)?;
            }
            if a.needs_relogin {
                receipt.relogin.push(i + 1);
            }
            // Retain normalized credentials from the login writer, including its
            // new Muse ownership epoch. A fresh generation of zero means no secret.
            let saved = accounts.accounts.last_mut().context("login")?;
            ensure!(saved.id == a.id && (a.needs_relogin || saved.token_refresh_generation > 0));
            saved.auth_identity_generation = a.auth_identity_generation;
            saved.token_refresh_generation = a.token_refresh_generation;
            saved.needs_relogin = a.needs_relogin;
            saved.manual_subscription_expires_at_ms = a.manual_subscription_expires_at_ms;
            saved.manual_subscription_expiry_updated_at_ms =
                a.manual_subscription_expiry_updated_at_ms;
            saved.manual_subscription_expiry_rule = a.manual_subscription_expiry_rule;
        }
        if let Some(id) = self.active_codex {
            ensure!(accounts
                .accounts
                .iter()
                .any(|a| a.id == id && a.provider_type == ProviderType::CodexOAuth));
            accounts.active_codex_oauth_account_id = Some(id);
        }
        let mut providers = self.providers;
        providers.validate_for_commit()?;
        for p in &providers.providers {
            ensure!(
                !p.provider_type.is_retired()
                    && p.resource.revision < i64::MAX as u64
                    && p.resource.credential_generation < i64::MAX as u64
            );
            if managed_account_provider_type(p).is_some() {
                ensure!(authoritative_managed_account(p, &accounts).is_some());
            }
        }
        providers.rebuild_runtime_index(&accounts)?;
        let mut names = BTreeSet::new();
        let mut old = BTreeSet::new();
        for link in self.shares {
            let mut input = link.settings;
            ensure!(
                old.insert(link.old_id.clone())
                    && !link.old_id.is_empty()
                    && link.old_id.len() <= 128
            );
            ensure!(
                input.owner_email.is_none()
                    && input.id.is_none()
                    && input.runtime_snapshot.is_none()
                    && input.user_grants.is_empty()
                    && input.free_access.is_none()
                    && input.tunnel_subdomain.is_none()
                    && input.account_email.is_none()
                    && input.subscription_level.is_none()
                    && input.quota_percent.is_none()
                    && !input.bindings.is_empty()
                    && input.status.as_deref() != Some("deleted")
            );
            let enabled = input
                .enabled_apps
                .clone()
                .unwrap_or_else(|| input.bindings.iter().map(|b| b.app).collect());
            ensure!(enabled
                .iter()
                .all(|app| input.bindings.iter().any(|b| b.app == *app)));
            for policy in [&link.capabilities, &link.owner_capabilities]
                .into_iter()
                .flatten()
            {
                policy.validate().map_err(anyhow::Error::msg)?;
                ensure!(
                    policy.coverage_acknowledgements.is_empty()
                        && policy
                            .operation_bindings
                            .values()
                            .flatten()
                            .all(|b| enabled.iter().any(|app| app.as_str() == b.app))
                );
            }
            for b in &input.bindings {
                ensure!(crate::api::shares::validate_share_provider_reference(
                    &providers,
                    b.app,
                    &b.provider_id,
                    b.provider_type
                )
                .is_ok());
            }
            ensure!(shares.share_for_upsert(&input).is_none());
            let slug = normalize_share_subdomain(&link.slug).map_err(anyhow::Error::msg)?;
            let mut name = slug.clone();
            while !names.insert(name.clone()) {
                name = format!("share-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
            }
            // Stored without the Client name, like every other Share.
            input.tunnel_subdomain = Some(name.clone());
            let owner = grant.tenant_email.clone();
            input.owner_email = Some(owner.clone());
            if let Some(policy) = link.owner_policy {
                ensure!(!policy.daily_quota);
                input.user_grants.insert(
                    owner.clone(),
                    ShareUserGrant {
                        email: owner,
                        active: true,
                        role: "owner".into(),
                        policy,
                        ..Default::default()
                    },
                );
            }
            let pool = crate::domain::sharing::credential_source::capacity_pool_id_for_bindings(
                &providers,
                &accounts,
                &input.bindings,
                root,
            )?;
            let share = shares
                .upsert_with_capacity(input, Some(pool))
                .map_err(|_| anyhow::anyhow!("settings"))?;
            validate_share_import(&share).map_err(|_| anyhow::anyhow!("binding"))?;
            let policy = &mut shares.shares.last_mut().context("share")?.policy;
            policy.personal_only = link.personal_only;
            policy.owner_only = link.owner_only;
            policy.capability_policy = link.capabilities;
            if let Some(capabilities) = link.owner_capabilities {
                policy.grant_capabilities =
                    Some([(grant.tenant_email.clone(), capabilities)].into());
            } else if policy.capability_policy.is_some() {
                policy.grant_capabilities = None;
            }
            receipt.shares.push(Mapping {
                old_id: link.old_id,
                new_id: share.id,
                old_slug: slug,
                new_slug: name,
                reauthorize: link.reauthorize,
            });
        }
        crate::domain::sharing::subscription_identity::validate_subscription_reference_graph(
            &providers, &accounts, &shares,
        )?;
        Ok((
            Graph {
                accounts,
                providers,
                shares,
            },
            receipt,
        ))
    }
}
