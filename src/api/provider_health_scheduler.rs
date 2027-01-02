use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::time::Duration;

use futures_util::{stream, FutureExt, StreamExt};
use tokio::time::Instant;

use crate::domain::accounts::store::{AccountStore, AccountUsageBlock};
use crate::domain::health::{
    provider_probe_support, ProviderHealthObservation, ProviderHealthSnapshot,
    ProviderHealthStatus, ProviderProbeSupport, PROVIDER_HEALTH_TRANSIENT_CONFIRM_AFTER_MS,
};
use crate::domain::providers::bundle::{bundle_id, surface_enabled};
use crate::domain::providers::model::AppKind;
use crate::domain::providers::probe::{bundle_probe_app, provider_has_probe};
use crate::domain::providers::registry::ProviderKey;
use crate::domain::providers::runtime::{
    authoritative_managed_account, build_provider_model_probe, ProviderHealthCheckConfig,
    ProviderModelProbe, RuntimeModelPolicy, PROVIDER_MODEL_PROBE_PROMPT,
};
use crate::domain::providers::store::{ProviderStore, StoredProvider};
use crate::domain::sharing::model_health::{
    automatic_share_probe, quota_block_for_provider, quota_block_message, share_bindings,
};
use crate::domain::sharing::shares::{share_app_api_enabled, Share};
use crate::domain::stream_check::{HealthStatus, StreamCheckResult};
use crate::domain::usage::store::{
    UsageLog, UsageLogContext, UsageModelMetadata, UsageOutcome, UsageProviderHealthResult,
    UsageState, UsageStore,
};
use crate::infra::time::now_ms;
use crate::state::ServerState;

use super::{
    map_provider_test_to_stream_check_result, provider_test_model, redact_provider_test_error,
    resolve_provider_execution_by_key, test_provider_inner, web_provider_health_check_config,
    ProviderOperationOutcome, TestProviderQuery, TestProviderResponse,
};

const FIRST_HEALTH_CHECK_DELAY: Duration = Duration::from_secs(120);
const HEALTH_CHECK_INTERVAL: Duration = Duration::from_secs(30 * 60);
const CREDENTIAL_POLL_INTERVAL: Duration = Duration::from_secs(2);
const CREDENTIAL_RECHECK_INTERVAL: Duration = Duration::from_secs(60);
const TRANSIENT_CONFIRMATION_DELAY: Duration =
    Duration::from_millis(PROVIDER_HEALTH_TRANSIENT_CONFIRM_AFTER_MS as u64);
const QUOTA_BLOCK_REPEAT_INTERVAL_MS: u128 = 6 * 60 * 60 * 1000;
const ROUTER_PROBE_FALLBACK_AFTER_MS: u128 = 45 * 60 * 1000;
const PROBE_RETRY_DELAY: Duration = Duration::from_millis(250);
const MAX_CONCURRENT_PROBES: usize = 3;
const RECOVERY_DELAY_MS: u128 = 10 * 60 * 1000;
const RECOVERY_SOURCE: &str = "tokenswitch-streak-recovery";
const SCHEDULED_SOURCE: &str = "tokenswitch-scheduled";
const CONFIRMATION_SOURCE: &str = "tokenswitch-scheduled-confirmation";
const QUOTA_SOURCE: &str = "tokenswitch-quota";

#[derive(Debug, Clone)]
pub(crate) struct ShareBindingHealthCheck {
    pub(crate) result: StreamCheckResult,
    pub(crate) provider_id: String,
    pub(crate) provider_name: String,
    pub(crate) quota_blocked: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct BatchShareBindingTarget {
    pub(crate) share: Share,
    pub(crate) provider: StoredProvider,
}

#[derive(Debug, Clone)]
pub(crate) struct BatchShareBindingHealthCheck {
    pub(crate) share_id: String,
    pub(crate) app: AppKind,
    pub(crate) check: ShareBindingHealthCheck,
    pub(crate) model_probe: ProviderModelProbe,
    pub(crate) model_policy: RuntimeModelPolicy,
}

#[derive(Debug, Clone)]
pub(crate) struct RecordedProviderProbe {
    pub(crate) result: StreamCheckResult,
    pub(crate) probe_support: ProviderProbeSupport,
    pub(crate) snapshot: Option<ProviderHealthSnapshot>,
}

#[derive(Clone, Copy)]
pub(crate) enum ProviderProbeTarget {
    TestModel,
    ShareRoute,
}

#[derive(Debug, Clone)]
struct HealthTarget {
    provider: StoredProvider,
    shares: Vec<Share>,
}

pub(in crate::api) fn spawn_share_model_health_scheduler(state: ServerState) {
    tokio::spawn(watch_credentials(state.clone()));
    tokio::spawn(async move {
        tokio::time::sleep(FIRST_HEALTH_CHECK_DELAY).await;
        loop {
            run_share_model_health_cycle(&state).await;
            tokio::time::sleep(HEALTH_CHECK_INTERVAL).await;
        }
    });
}

#[derive(PartialEq)]
struct CredentialVersion {
    key: u64,
    account: Option<(String, Option<u64>, u64)>,
}

impl CredentialVersion {
    fn read(provider: &StoredProvider, accounts: &AccountStore) -> Self {
        Self {
            key: provider.resource.credential_generation,
            account: authoritative_managed_account(provider, accounts).map(|account| {
                (
                    account.id.clone(),
                    accounts.account_incarnation(&account.id),
                    account.token_refresh_generation,
                )
            }),
        }
    }
}

struct CredentialWatch {
    version: CredentialVersion,
    // None while a probe is queued or running. Keep the previous version
    // until the next probe can consume all intervening updates together.
    next: Option<Instant>,
}

fn probe_auth_failed(code: Option<u16>, category: Option<&str>) -> bool {
    !matches!(
        category,
        Some("quotaBlocked" | "quotaExceeded" | "rateLimit")
    ) && (matches!(code, Some(401 | 403))
        || matches!(
            category,
            Some("auth" | "missingCredential" | "account_requires_relogin")
        ))
}

// None leaves the last upstream verdict intact.
fn share_auth_verdict(log: &UsageLog) -> Option<bool> {
    let kind = log.failure_kind.as_deref();
    if log.is_health_check {
        return Some(probe_auth_failed(Some(log.status_code), kind));
    }
    if !log.is_user_inference() || log.share_id.is_none() {
        return None;
    }
    if log.served_by_upstream() {
        return Some(false);
    }
    if log.delivery_failure.is_some()
        || matches!(
            log.outcome,
            UsageOutcome::Pending | UsageOutcome::Interrupted
        )
        || matches!(
            log.usage_state,
            UsageState::Pending | UsageState::Interrupted | UsageState::NotApplicable
        )
        || matches!(
            log.stream_status.as_deref(),
            Some(
                "client_cancelled"
                    | "interrupted"
                    | "cancelled"
                    | "canceled"
                    | "rejected"
                    | "client_error"
            )
        )
    {
        return None;
    }
    // Forwarded 401s also have outcome ClientError. A plain upstream 403
    // can have no failure kind, whereas local rejections carry their own code.
    match (log.status_code, kind) {
        (401 | 403, Some("upstream_auth_rejected") | None) => Some(true),
        (402 | 429 | 500..=599, None | Some("upstream_error"))
        | (_, Some("upstream_rate_limited" | "quotaBlocked" | "quotaExceeded" | "rateLimit")) => {
            Some(false)
        }
        _ => None,
    }
}

async fn credential_rechecks_due(
    state: &ServerState,
    watches: &mut BTreeMap<ProviderKey, CredentialWatch>,
    now: Instant,
) -> Vec<ProviderKey> {
    let providers = state.providers.read().await;
    let accounts = state.accounts.read().await;
    let mut previous = std::mem::take(watches);
    let mut due = Vec::new();
    for provider in &providers.providers {
        let key = ProviderKey {
            app: provider.app,
            provider_id: provider.provider.id.clone(),
        };
        let version = CredentialVersion::read(provider, &accounts);
        let mut next = Some(now);
        if let Some(watch) = previous.remove(&key) {
            next = watch.next;
            if version != watch.version {
                if next.is_none_or(|at| at > now) {
                    watches.insert(key, watch);
                    continue;
                }
                due.push(key.clone());
                next = None;
            }
        }
        watches.insert(key, CredentialWatch { version, next });
    }
    due
}

async fn watch_credentials(state: ServerState) {
    let mut watches = BTreeMap::<ProviderKey, CredentialWatch>::new();
    let mut probes = tokio::task::JoinSet::new();
    while !state.is_shutting_down() {
        while let Some(result) = probes.try_join_next() {
            match result {
                Ok((key, Some(completed))) => {
                    watches.insert(key, completed);
                }
                Ok((key, None)) => {
                    if let Some(watch) = watches.get_mut(&key) {
                        watch.next = Some(Instant::now());
                    }
                }
                Err(error) => tracing::warn!(%error, "credential recheck task failed"),
            }
        }
        for key in credential_rechecks_due(&state, &mut watches, Instant::now()).await {
            let state = state.clone();
            probes.spawn(async move {
                // Return the key even on panic so the watch can be armed again.
                let completed = std::panic::AssertUnwindSafe(recheck_credentials(&state, &key))
                    .catch_unwind()
                    .await
                    .unwrap_or_default();
                (key, completed)
            });
        }
        tokio::time::sleep(CREDENTIAL_POLL_INTERVAL).await;
    }
}

async fn recheck_credentials(state: &ServerState, key: &ProviderKey) -> Option<CredentialWatch> {
    let _permit = state.market_workspace.moves.enter()?;
    let _background = crate::infra::resources::background().await;
    let _probe = state
        .lock_provider_health_probe(key.app, &key.provider_id)
        .await;
    let provider = state
        .providers
        .read()
        .await
        .providers
        .iter()
        .find(|p| p.app == key.app && p.provider.id == key.provider_id)
        .cloned()?;
    if current_active_shares_for_provider(state, &provider)
        .await
        .is_empty()
    {
        return None;
    }
    let key = key.clone();
    let still_failed = state
        .query_usage(move |usage| {
            // A key rotation changes the fingerprint. Start with the raw snapshot,
            // then consider Share requests and quota blocks that did not update it.
            let last = usage.provider_health.get(key.app, &key.provider_id);
            let mut at = last.map_or(0, |s| s.checked_at_ms);
            let mut failed = last.is_some_and(|s| {
                s.status == ProviderHealthStatus::Unhealthy
                    && probe_auth_failed(s.status_code, s.error_category.as_deref())
            });
            usage.visit_logs(
                &crate::domain::usage::history::UsageSelection {
                    app: Some(key.app),
                    provider_id: Some(key.provider_id),
                    from_ms: Some(at),
                    ..Default::default()
                },
                |log| {
                    if log.completed_at_ms > at {
                        if let Some(verdict) = share_auth_verdict(log) {
                            at = log.completed_at_ms;
                            failed = verdict;
                        }
                    }
                    Ok(())
                },
            )?;
            Ok(failed)
        })
        .await;
    if !still_failed.unwrap_or(false) {
        return None;
    }
    // A scheduled recovery probe must reach upstream even if the Router
    // already owns this slot. Do not schedule retries or a confirmation.
    let mut config = web_provider_health_check_config(state).await;
    config.max_retries = 0;
    // Also consume rotations that arrived while waiting for the probe lock.
    let version = {
        let accounts = state.accounts.read().await;
        if quota_block_for_provider(&provider, Some(&accounts)).is_some() {
            return None;
        }
        CredentialVersion::read(&provider, &accounts)
    };
    let next = Some(Instant::now() + CREDENTIAL_RECHECK_INTERVAL);
    let result = async {
        let probe = probe_provider_and_record_locked(
            state,
            &provider,
            &config,
            SCHEDULED_SOURCE,
            ProviderProbeTarget::ShareRoute,
        )
        .await?;
        project_recorded_probe_to_active_shares(state, &provider, &probe, SCHEDULED_SOURCE).await
    }
    .await;
    if let Err(error) = result {
        tracing::warn!(%error, "Provider health recheck after credential update failed");
    }
    Some(CredentialWatch { version, next })
}

pub(crate) async fn run_share_model_health_cycle(state: &ServerState) {
    let _cycle = state.provider_health_cycle.lock().await;
    run_share_model_health_cycle_once(state, true).await;
}

// Saving the monitoring settings refreshes representatives only.
pub(crate) async fn refresh_share_model_health(state: &ServerState) {
    state
        .provider_health_cycle_pending
        .store(true, std::sync::atomic::Ordering::Release);
    let _cycle = state.provider_health_cycle.lock().await;
    while state
        .provider_health_cycle_pending
        .swap(false, std::sync::atomic::Ordering::AcqRel)
    {
        run_share_model_health_cycle_once(state, false).await;
    }
}

async fn run_share_model_health_cycle_once(state: &ServerState, periodic: bool) {
    let Some(_permit) = state.market_workspace.moves.enter() else {
        return;
    };
    let shares = state.shares.read().await.shares.clone();
    let providers = state.providers_snapshot().await;
    let config = web_provider_health_check_config(state).await;

    if let Err(error) = state.prune_provider_health_snapshots().await {
        tracing::warn!(error = %error, "failed to prune Provider health snapshots");
    }

    let targets = health_targets(&shares, &providers);
    let target_count = targets.len();
    let results = stream::iter(targets.into_iter().map(|(key, target)| {
        let state = state.clone();
        let config = config.clone();
        async move {
            let _background = crate::infra::resources::background().await;
            (
                key,
                process_initial_health_target(&state, target, &config).await,
            )
        }
    }))
    .buffer_unordered(MAX_CONCURRENT_PROBES.min(crate::infra::resources::current().background))
    .collect::<Vec<_>>()
    .await;
    let failures = results.iter().filter(|(_, result)| result.is_err()).count();
    let mut confirmations = Vec::new();
    let mut checked = BTreeSet::new();
    for (key, result) in results {
        match result {
            Ok(InitialCheck::Skipped) => {}
            Ok(InitialCheck::Probed) => {
                checked.insert(key);
            }
            Ok(InitialCheck::Confirm(target)) => {
                checked.insert(key);
                confirmations.push(*target);
            }
            Err(error) => {
                // Persistence/projection can fail after the upstream call.
                checked.insert(key);
                tracing::warn!(error = %error, "scheduled Provider health target failed");
            }
        }
    }
    let confirmation_count = confirmations.len();
    if confirmation_count > 0 {
        tokio::time::sleep(TRANSIENT_CONFIRMATION_DELAY).await;
        let confirmation_results = stream::iter(confirmations.into_iter().map(|target| {
            let state = state.clone();
            let config = config.clone();
            async move {
                let _background = crate::infra::resources::background().await;
                confirm_health_target(&state, target, &config).await
            }
        }))
        .buffer_unordered(MAX_CONCURRENT_PROBES.min(crate::infra::resources::current().background))
        .collect::<Vec<_>>()
        .await;
        for error in confirmation_results.into_iter().filter_map(Result::err) {
            tracing::warn!(error = %error, "scheduled Provider health confirmation failed");
        }
    }
    if periodic {
        if let Err(error) = recheck_streaks(state, &checked, config).await {
            tracing::warn!(%error, "failed to select request streaks for recovery");
        }
    }
    tracing::info!(
        targets = target_count,
        failures,
        confirmations = confirmation_count,
        "scheduled Provider health cycle completed"
    );
}

fn recovery_allowed(provider: &StoredProvider, accounts: &AccountStore) -> bool {
    let kind = provider.provider_type;
    kind != crate::domain::providers::model::ProviderType::OpenCodeZen
        && !kind.is_retired()
        && !kind.is_archived()
        && !authoritative_managed_account(provider, accounts)
            .is_some_and(super::requires_reauthorization)
        && quota_block_for_provider(provider, Some(accounts)).is_none()
}

async fn recheck_streaks(
    state: &ServerState,
    checked: &BTreeSet<(AppKind, String)>,
    mut config: ProviderHealthCheckConfig,
) -> anyhow::Result<()> {
    // Use exactly the home page's window, generation fences and threshold.
    let (query, _) = super::usage_query(Default::default())
        .map_err(|_| anyhow::anyhow!("invalid streak recovery window"))?;
    let selected_at = now_ms();
    let runtime = state.providers.read().await.runtime_index.clone();
    let due = {
        let _background = crate::infra::resources::background().await;
        state
            .query_usage_report(move |usage| {
                let now = now_ms();
                let mut due = BTreeMap::new();
                for row in usage.query_provider_bundles(&query, &runtime)? {
                    for surface in row.surfaces {
                        let Some(failure) = surface.failing else {
                            continue;
                        };
                        if now.saturating_sub(failure.last_at_ms) < RECOVERY_DELAY_MS {
                            continue;
                        }
                        if let Some(plan) = runtime.get(surface.app, &surface.provider_id) {
                            due.insert((surface.app, surface.provider_id), plan);
                        }
                    }
                }
                Ok(due)
            })
            .await?
    };
    config.max_retries = 0;
    let limit = MAX_CONCURRENT_PROBES.min(crate::infra::resources::current().background);
    stream::iter(due.into_iter().filter(|(key, _)| !checked.contains(key)))
        .for_each_concurrent(limit, |((app, id), plan)| {
            let config = &config;
            async move {
                let _background = crate::infra::resources::background().await;
                let _probe = state.lock_provider_health_probe(app, &id).await;
                let provider = {
                    let providers = state.providers.read().await;
                    let Some(provider) = providers
                        .providers
                        .iter()
                        .find(|p| p.app == app && p.provider.id == id)
                    else {
                        return;
                    };
                    if provider.resource.revision != plan.provider_revision
                        || !provider_has_probe(&providers, provider)
                        || providers.runtime_plan(app, &id).is_none_or(|current| {
                            current.health_fingerprint() != plan.health_fingerprint()
                        })
                    {
                        return;
                    }
                    let accounts = state.accounts.read().await;
                    if !recovery_allowed(provider, &accounts) {
                        return;
                    }
                    // A manual check or Router batch may have finished while queued.
                    let usage = state.usage.read().await;
                    if usage.provider_health.get(app, &id).is_some_and(|s| {
                        s.runtime_fingerprint == plan.health_fingerprint()
                            && (s.source == router_cycle_source(now_ms())
                                || (s.status.is_success()
                                    && s.checked_at_ms >= selected_at.saturating_sub(1000)))
                    }) {
                        return;
                    }
                    provider.clone()
                };
                if let Err(error) = probe_provider_and_record_locked(
                    state,
                    &provider,
                    config,
                    RECOVERY_SOURCE,
                    ProviderProbeTarget::ShareRoute,
                )
                .await
                {
                    tracing::warn!(%error, "local streak recheck failed");
                }
            }
        })
        .await;
    Ok(())
}

fn health_targets(
    shares: &[Share],
    providers: &ProviderStore,
) -> BTreeMap<(AppKind, String), HealthTarget> {
    let mut targets = BTreeMap::<(AppKind, String), HealthTarget>::new();
    let mut shared_bundles = BTreeSet::new();
    let mut shared_providers = BTreeSet::new();
    for share in shares
        .iter()
        .filter(|share| share.enabled && share.status == "active")
    {
        for (app, id) in share_bindings(share) {
            if !share_app_api_enabled(share, app) {
                continue;
            }
            shared_providers.insert((app, id.clone()));
            if let Some(provider) = providers
                .providers
                .iter()
                .find(|p| p.app == app && p.provider.id == id)
            {
                if let Some(id) = bundle_id(&provider.provider) {
                    shared_bundles.insert(id.to_string());
                }
            }
        }
        if let Some(provider) = automatic_share_probe(share, providers) {
            targets
                .entry((provider.app, provider.provider.id.clone()))
                .or_insert_with(|| HealthTarget {
                    provider: provider.clone(),
                    shares: Vec::new(),
                })
                .shares
                .push(share.clone());
        }
    }
    for provider in providers
        .providers
        .iter()
        .filter(|provider| surface_enabled(&provider.provider))
    {
        if shared_providers.contains(&(provider.app, provider.provider.id.clone()))
            || bundle_id(&provider.provider).is_some_and(|id| shared_bundles.contains(id))
            || !is_health_target_surface(provider, providers)
        {
            continue;
        }
        let provider = provider.clone();
        targets.insert(
            (provider.app, provider.provider.id.clone()),
            HealthTarget {
                provider,
                shares: Vec::new(),
            },
        );
    }
    targets
}

fn is_health_target_surface(provider: &StoredProvider, providers: &ProviderStore) -> bool {
    provider_has_probe(providers, provider)
        && bundle_id(&provider.provider)
            .is_none_or(|id| bundle_probe_app(providers, id) == Some(provider.app))
}

async fn current_health_target(
    state: &ServerState,
    provider: &StoredProvider,
) -> Option<HealthTarget> {
    let shares = state.shares.read().await.shares.clone();
    let providers = state.providers_snapshot().await;
    health_targets(&shares, &providers)
        .remove(&(provider.app, provider.provider.id.clone()))
        .filter(|target| target.provider.resource.revision == provider.resource.revision)
}

enum InitialCheck {
    Skipped,
    Probed,
    Confirm(Box<HealthTarget>),
}

async fn process_initial_health_target(
    state: &ServerState,
    target: HealthTarget,
    config: &ProviderHealthCheckConfig,
) -> anyhow::Result<InitialCheck> {
    if recent_router_cycle_covers_provider(state, &target.provider).await {
        tracing::debug!(
            app = target.provider.app.as_str(),
            provider_id = %target.provider.provider.id,
            "skipped local Provider health probe because a recent Router cycle is authoritative"
        );
        return Ok(InitialCheck::Skipped);
    }
    let probe_guard = state
        .lock_provider_health_probe(target.provider.app, &target.provider.provider.id)
        .await;
    let Some(target) = current_health_target(state, &target.provider).await else {
        return Ok(InitialCheck::Skipped);
    };
    if recent_router_cycle_covers_provider(state, &target.provider).await {
        tracing::debug!(
            app = target.provider.app.as_str(),
            provider_id = %target.provider.provider.id,
            "skipped queued local Provider health probe because a Router cycle became authoritative"
        );
        return Ok(InitialCheck::Skipped);
    }
    let Some(plan) = state
        .provider_runtime_plan(target.provider.app, &target.provider.provider.id)
        .await
        .filter(|plan| plan.provider_revision == target.provider.resource.revision)
    else {
        return Ok(InitialCheck::Skipped);
    };
    let accounts = state.accounts_snapshot().await;
    // A Router batch and the local fallback share the Provider lock and the
    // persisted UTC-slot result, whichever scheduler gets there first.
    let cycle_source = router_cycle_source(now_ms());
    if existing_cycle_result(
        state,
        &target.provider,
        &cycle_source,
        &plan.health_fingerprint(),
    )
    .await
    .is_some()
    {
        return Ok(InitialCheck::Skipped);
    }
    if let Some(block) = quota_block_for_provider(&target.provider, Some(&accounts)) {
        let active_shares = current_active_shares_for_provider(state, &target.provider).await;
        let model = plan
            .health_probe_model()
            .map(str::to_owned)
            .unwrap_or_else(|| {
                provider_test_model(target.provider.app, &target.provider, None, Some(config))
            });
        let health_fingerprint = plan.health_fingerprint();
        let mut refreshes = Vec::with_capacity(active_shares.len());
        for share in &active_shares {
            record_quota_block_with_identity(
                state,
                share,
                &target.provider,
                model.clone(),
                Some(&health_fingerprint),
                &block,
                QUOTA_SOURCE,
                QUOTA_BLOCK_REPEAT_INTERVAL_MS,
            )
            .await?;
            refreshes.push(share.clone());
        }
        drop(probe_guard);
        notify_runtime_refreshes(state, refreshes).await;
        return Ok(InitialCheck::Skipped);
    }

    let probe = probe_provider_and_record_locked(
        state,
        &target.provider,
        config,
        SCHEDULED_SOURCE,
        ProviderProbeTarget::ShareRoute,
    )
    .await?;
    if probe.probe_support == ProviderProbeSupport::Unsupported {
        tracing::debug!(
            app = target.provider.app.as_str(),
            provider_id = %target.provider.provider.id,
            "skipped scheduled Provider health check because its Driver does not support testing"
        );
        return Ok(InitialCheck::Skipped);
    }
    let Some(snapshot) = probe.snapshot.as_ref() else {
        tracing::debug!(
            app = target.provider.app.as_str(),
            provider_id = %target.provider.provider.id,
            "discarded scheduled Provider health projection because the runtime changed during the probe"
        );
        return Ok(InitialCheck::Probed);
    };
    let active_shares = current_active_shares_for_provider(state, &target.provider).await;
    for share in &active_shares {
        state
            .push_usage_log(health_usage_log(
                share,
                &target.provider,
                &probe.result,
                SCHEDULED_SOURCE,
                true,
                Some(&snapshot.runtime_fingerprint),
            ))
            .await?;
    }
    drop(probe_guard);
    notify_runtime_refreshes(state, active_shares).await;

    if !snapshot.confirmation_pending {
        return Ok(InitialCheck::Probed);
    }

    let mut target = target;
    target.provider.resource.revision = snapshot.provider_revision;
    Ok(InitialCheck::Confirm(Box::new(target)))
}

async fn recent_router_cycle_covers_provider(
    state: &ServerState,
    provider: &StoredProvider,
) -> bool {
    let providers = state.providers_snapshot().await;
    let plan = providers.runtime_plan(provider.app, &provider.provider.id);
    // The Router treats any successful request through a Share as health
    // evidence for that Share, whatever App or Provider served it.
    let share_ids = {
        let shares = state.shares.read().await;
        active_shares_for_provider(&shares.shares, provider.app, &provider.provider.id)
            .into_iter()
            .map(|share| share.id)
            .collect::<HashSet<_>>()
    };
    let provider = provider.clone();
    state
        .query_usage(move |usage| {
            let health = crate::domain::health::provider_health_snapshot_for_plan(
                &provider,
                usage,
                plan.as_deref(),
            );
            let recent_snapshot = health
                .source
                .as_deref()
                .is_some_and(|source| source.starts_with("tokenswitch-router-cycle:"))
                && health.checked_at_ms.is_some_and(|checked_at| {
                    now_ms().saturating_sub(checked_at) < ROUTER_PROBE_FALLBACK_AFTER_MS
                });
            Ok(recent_snapshot
                || recent_upstream_success_covers_provider(usage, &provider, &share_ids, now_ms())
                || plan.as_ref().is_some_and(|plan| {
                    usage
                        .select_logs(&crate::domain::usage::history::UsageSelection {
                            app: Some(provider.app),
                            provider_id: Some(provider.provider.id.clone()),
                            is_health_check: Some(true),
                            health_fingerprint: Some(plan.health_fingerprint()),
                            data_source_prefix: Some("tokenswitch-router-cycle:".into()),
                            from_ms: Some(now_ms().saturating_sub(ROUTER_PROBE_FALLBACK_AFTER_MS)),
                            limit: Some(1),
                            ..Default::default()
                        })
                        .is_ok_and(|logs| !logs.is_empty())
                }))
        })
        .await
        .unwrap_or(false)
}

/// A real request that reached upstream and completed successfully proves the
/// Provider target healthy for the fallback window, exactly like a Router cycle
/// result. It counts when this Provider served it directly, or when it went
/// through any active Share bound to this target (any App, model or account;
/// the Router applies the same Share-level rule).
fn recent_upstream_success_covers_provider(
    usage: &UsageStore,
    provider: &StoredProvider,
    share_ids: &HashSet<String>,
    now: u128,
) -> bool {
    let from = now.saturating_sub(ROUTER_PROBE_FALLBACK_AFTER_MS);
    let mut found = false;
    // The selection cannot express the outcome or a Share set, so stop at the
    // first match instead of decoding the whole window.
    let _ = usage.visit_logs(
        &crate::domain::usage::history::UsageSelection {
            app: share_ids.is_empty().then_some(provider.app),
            provider_id: share_ids.is_empty().then(|| provider.provider.id.clone()),
            is_health_check: Some(false),
            from_ms: Some(from),
            ..Default::default()
        },
        |log| {
            let covers_target = (log.app == provider.app
                && log.provider_id == provider.provider.id)
                || log
                    .share_id
                    .as_ref()
                    .is_some_and(|share_id| share_ids.contains(share_id));
            if covers_target && is_successful_upstream_request(log, from) {
                found = true;
                anyhow::bail!("recent successful upstream request found");
            }
            Ok(())
        },
    );
    found
}

fn is_successful_upstream_request(log: &UsageLog, from: u128) -> bool {
    log.created_at_ms >= from && log.served_by_upstream()
}

async fn confirm_health_target(
    state: &ServerState,
    target: HealthTarget,
    config: &ProviderHealthCheckConfig,
) -> anyhow::Result<()> {
    let probe_guard = state
        .lock_provider_health_probe(target.provider.app, &target.provider.provider.id)
        .await;
    let Some(target) = current_health_target(state, &target.provider).await else {
        return Ok(());
    };
    let current = target.provider;
    if recent_router_cycle_covers_provider(state, &current).await {
        tracing::debug!(
            app = current.app.as_str(),
            provider_id = %current.provider.id,
            "skipped queued Provider health confirmation because a Router cycle became authoritative"
        );
        return Ok(());
    }
    let runtime_plan = state
        .provider_runtime_plan(current.app, &current.provider.id)
        .await;
    let still_pending = {
        let usage = state.usage.read().await;
        crate::domain::health::provider_health_snapshot_for_plan(
            &current,
            &usage,
            runtime_plan.as_deref(),
        )
        .confirmation_pending
    };
    if !still_pending {
        return Ok(());
    }
    let accounts = state.accounts_snapshot().await;
    if quota_block_for_provider(&current, Some(&accounts)).is_some() {
        return Ok(());
    }
    let confirmation = probe_provider_and_record_locked(
        state,
        &current,
        config,
        CONFIRMATION_SOURCE,
        ProviderProbeTarget::ShareRoute,
    )
    .await?;
    drop(probe_guard);
    if let Some(snapshot) = confirmation
        .snapshot
        .as_ref()
        .filter(|_| confirmation.probe_support == ProviderProbeSupport::Supported)
    {
        let active_shares = current_active_shares_for_provider(state, &current).await;
        project_probe_to_shares(
            state,
            &active_shares,
            &current,
            &confirmation.result,
            CONFIRMATION_SOURCE,
            &snapshot.runtime_fingerprint,
        )
        .await?;
    }
    Ok(())
}

pub(crate) async fn probe_provider_and_record(
    state: &ServerState,
    provider: &StoredProvider,
    config: &ProviderHealthCheckConfig,
    source: &str,
    target: ProviderProbeTarget,
) -> anyhow::Result<RecordedProviderProbe> {
    let _probe = state
        .lock_provider_health_probe(provider.app, &provider.provider.id)
        .await;
    probe_provider_and_record_locked(state, provider, config, source, target).await
}

async fn probe_provider_and_record_locked(
    state: &ServerState,
    provider: &StoredProvider,
    config: &ProviderHealthCheckConfig,
    source: &str,
    target: ProviderProbeTarget,
) -> anyhow::Result<RecordedProviderProbe> {
    let Some(plan) = state
        .provider_runtime_plan(provider.app, &provider.provider.id)
        .await
    else {
        let result = failed_probe_result(
            provider,
            provider_test_model(provider.app, provider, None, Some(config)),
            "Provider runtime plan is unavailable".to_string(),
            "invalidConfig",
            None,
            0,
        );
        let snapshot = record_probe_observation(state, provider, "", &result, source).await?;
        return Ok(RecordedProviderProbe {
            result,
            probe_support: ProviderProbeSupport::Supported,
            snapshot,
        });
    };
    let support = provider_probe_support(&plan);
    let model = match target {
        ProviderProbeTarget::TestModel => plan.manual_probe_model(),
        ProviderProbeTarget::ShareRoute => plan.health_probe_model(),
    }
    .map(str::to_owned)
    .unwrap_or_else(|| provider_test_model(provider.app, provider, None, Some(config)));
    if support == ProviderProbeSupport::Unsupported {
        return Ok(RecordedProviderProbe {
            result: failed_probe_result(
                provider,
                model,
                format!("driver {} does not support test", plan.driver_id),
                "unsupported",
                None,
                0,
            ),
            probe_support: support,
            snapshot: None,
        });
    }

    if let Some(filter) = plan.model_policy.request_filter() {
        let probe = build_provider_model_probe(
            provider.app,
            provider.provider_type,
            &model,
            PROVIDER_MODEL_PROBE_PROMPT,
            true,
            "",
        );
        if !filter.allows(&probe.wire_model) {
            return Ok(RecordedProviderProbe {
                result: failed_probe_result(
                    provider,
                    model,
                    "Choose a test model admitted by the Provider request filter".into(),
                    "invalidConfig",
                    None,
                    0,
                ),
                probe_support: support,
                snapshot: None,
            });
        }
    }
    let query = TestProviderQuery {
        app: provider.app,
        network: Some(true),
        timeout_ms: Some(config.timeout_seconds.saturating_mul(1_000)),
        model: Some(model.clone()),
        test_prompt: Some(PROVIDER_MODEL_PROBE_PROMPT.to_string()),
        stream: Some(true),
    };
    let health_fingerprint = plan.health_fingerprint();
    let (result, runtime_fingerprint) =
        run_probe_with_retries(state, provider, &query, config, &model, &health_fingerprint).await;
    if plan
        .health_probe_model()
        .is_some_and(|route| route != model)
        || !probe_matches_target_generation(
            provider.resource.revision,
            &health_fingerprint,
            &result,
            &runtime_fingerprint,
        )
    {
        return Ok(RecordedProviderProbe {
            result,
            probe_support: support,
            snapshot: None,
        });
    }
    let snapshot =
        record_probe_observation(state, provider, &runtime_fingerprint, &result, source).await?;
    Ok(RecordedProviderProbe {
        result,
        probe_support: support,
        snapshot,
    })
}

fn local_zen_probe(provider: &StoredProvider, result: &StreamCheckResult) -> bool {
    provider.provider_type == crate::domain::providers::model::ProviderType::OpenCodeZen
        && matches!(
            result.error_category.as_deref(),
            Some("zenLocalCooldown" | "zenLocalCapacity" | "zenProbeBudget")
        )
}

pub(crate) async fn record_probe_observation(
    state: &ServerState,
    provider: &StoredProvider,
    runtime_fingerprint: &str,
    result: &StreamCheckResult,
    source: &str,
) -> anyhow::Result<Option<ProviderHealthSnapshot>> {
    if local_zen_probe(provider, result) {
        // No upstream observation. Keep the last real timestamp and failure streak.
        return Ok(None);
    }
    use crate::domain::health::ObservationPolicy;
    let mut policy = ObservationPolicy::Standard;
    if source == RECOVERY_SOURCE {
        // A failed recheck is neither a user request nor a new outage.
        // Keep the last success so earlier requests stay cleared.
        if !result.success
            || !matches!(result.http_status, Some(200..=299))
            || result.model_used.trim().is_empty()
        {
            return Ok(None);
        }
        policy = ObservationPolicy::StreakRecovery;
    }
    if !result.success
        && provider.provider_type == crate::domain::providers::model::ProviderType::OpenCodeZen
    {
        let Some(plan) = state
            .provider_runtime_plan(provider.app, &provider.provider.id)
            .await
        else {
            return Ok(None);
        };
        let scoped = result.error_category.as_deref() == Some("zenRequestGate");
        let passthrough = matches!(plan.model_policy, RuntimeModelPolicy::Passthrough { .. });
        let upstream = result.message.starts_with("OpenCode Zen upstream ");
        let lane = upstream && matches!(result.http_status, Some(401 | 403));
        let limited = upstream && result.http_status == Some(429);
        if lane || limited || passthrough {
            policy = ObservationPolicy::Limited {
                seconds: result.retry_after_seconds.unwrap_or(if lane || limited {
                    30
                } else {
                    60
                }),
                isolated: scoped || (passthrough && !lane),
            };
        }
    }
    let status = match result.status {
        HealthStatus::Operational => ProviderHealthStatus::Healthy,
        HealthStatus::Degraded => ProviderHealthStatus::Degraded,
        HealthStatus::Failed => ProviderHealthStatus::Unhealthy,
    };
    state
        .record_health_with_policy(
            ProviderHealthObservation {
                app: provider.app,
                provider_id: provider.provider.id.clone(),
                provider_revision: result
                    .provider_revision
                    .unwrap_or(provider.resource.revision),
                runtime_fingerprint: runtime_fingerprint.to_string(),
                status,
                checked_at_ms: u128::try_from(result.tested_at)
                    .unwrap_or_default()
                    .saturating_mul(1_000),
                source: source.to_string(),
                status_code: result.http_status,
                latency_ms: result.response_time_ms,
                model: (!result.model_used.trim().is_empty()).then(|| result.model_used.clone()),
                error_category: result.error_category.clone(),
                error_message: (!result.success)
                    .then(|| redact_provider_test_error(&result.message)),
                transient_failure: !result.success
                    && match result.error_category.as_deref() {
                        // A broken successful response follows the same confirmation
                        // policy as streamIncomplete. Path errors remain definitive.
                        category
                            if crate::domain::usage::store::ResponseFailure::from_code(
                                category,
                            )
                            .is_some() =>
                        {
                            matches!(result.http_status, Some(200..=299))
                        }
                        other => other.is_some_and(is_transient_probe_category),
                    },
            },
            policy,
        )
        .await
}

pub(crate) async fn record_provider_test_response(
    state: &ServerState,
    provider: &StoredProvider,
    response: &TestProviderResponse,
    config: &ProviderHealthCheckConfig,
    expected_health_fingerprint: &str,
    source: &str,
) -> anyhow::Result<Option<ProviderHealthSnapshot>> {
    if !response.network_checked || response.outcome == super::ProviderOperationOutcome::Unsupported
    {
        return Ok(None);
    }
    let result = map_provider_test_to_stream_check_result(response, config);
    let Some(plan) = state
        .provider_runtime_plan(provider.app, &provider.provider.id)
        .await
    else {
        return Ok(None);
    };
    if plan.health_fingerprint() != expected_health_fingerprint
        || response.runtime_fingerprint != plan.runtime_fingerprint
        || plan.health_probe_model()
            != Some(
                response
                    .configured_model
                    .as_deref()
                    .unwrap_or(&response.model),
            )
    {
        return Ok(None);
    }
    let snapshot = record_probe_observation(
        state,
        provider,
        expected_health_fingerprint,
        &result,
        source,
    )
    .await?;
    if let Some(snapshot) = snapshot.as_ref() {
        project_accepted_probe_to_active_shares(
            state,
            provider,
            &result,
            source,
            &snapshot.runtime_fingerprint,
        )
        .await?;
    }
    Ok(snapshot)
}

pub(crate) async fn project_recorded_probe_to_active_shares(
    state: &ServerState,
    provider: &StoredProvider,
    probe: &RecordedProviderProbe,
    source: &str,
) -> anyhow::Result<usize> {
    if probe.probe_support == ProviderProbeSupport::Unsupported || probe.snapshot.is_none() {
        return Ok(0);
    }
    project_accepted_probe_to_active_shares(
        state,
        provider,
        &probe.result,
        source,
        &probe
            .snapshot
            .as_ref()
            .expect("snapshot checked above")
            .runtime_fingerprint,
    )
    .await
}

pub(crate) async fn check_share_binding(
    state: &ServerState,
    share: &Share,
    provider: &StoredProvider,
    accounts: &AccountStore,
    config: &ProviderHealthCheckConfig,
    source: &str,
) -> anyhow::Result<ShareBindingHealthCheck> {
    if let Some(block) = quota_block_for_provider(provider, Some(accounts)) {
        return record_quota_block(
            state,
            share,
            provider,
            config,
            &block,
            QUOTA_SOURCE,
            QUOTA_BLOCK_REPEAT_INTERVAL_MS,
        )
        .await;
    }

    let probe = probe_provider_and_record(
        state,
        provider,
        config,
        source,
        ProviderProbeTarget::ShareRoute,
    )
    .await?;
    if let Some(snapshot) = probe
        .snapshot
        .as_ref()
        .filter(|_| probe.probe_support == ProviderProbeSupport::Supported)
    {
        state
            .push_usage_log(health_usage_log(
                share,
                provider,
                &probe.result,
                source,
                true,
                Some(&snapshot.runtime_fingerprint),
            ))
            .await?;
    }
    Ok(ShareBindingHealthCheck {
        result: probe.result,
        provider_id: provider.provider.id.clone(),
        provider_name: provider.public_name(),
        quota_blocked: false,
    })
}

/// Executes at most one network probe for each Provider runtime and projects
/// the accepted result to every requested Share. `source` is a deterministic
/// Router cycle identifier, so an HTTP retry reuses an already persisted
/// result instead of consuming another model request.
pub(crate) async fn check_share_bindings_batch(
    state: &ServerState,
    targets: Vec<BatchShareBindingTarget>,
    config: &ProviderHealthCheckConfig,
    source: &str,
) -> anyhow::Result<Vec<BatchShareBindingHealthCheck>> {
    let mut grouped = BTreeMap::<(AppKind, String), Vec<BatchShareBindingTarget>>::new();
    for target in targets {
        grouped
            .entry((target.provider.app, target.provider.provider.id.clone()))
            .or_default()
            .push(target);
    }

    let mut checked_groups = stream::iter(grouped.into_iter().map(|(key, group)| async move {
        (
            key,
            check_share_binding_group(state, group, config, source).await,
        )
    }))
    .buffer_unordered(MAX_CONCURRENT_PROBES)
    .collect::<Vec<_>>()
    .await;
    checked_groups.sort_by(|left, right| left.0.cmp(&right.0));

    let mut output = Vec::new();
    for ((app, provider_id), result) in checked_groups {
        match result {
            Ok(results) => output.extend(results),
            Err(error) => {
                tracing::warn!(
                    app = app.as_str(),
                    provider_id,
                    %error,
                    "omitted failed Provider group from Router model health batch"
                );
            }
        }
    }
    Ok(output)
}

async fn check_share_binding_group(
    state: &ServerState,
    group: Vec<BatchShareBindingTarget>,
    config: &ProviderHealthCheckConfig,
    source: &str,
) -> anyhow::Result<Vec<BatchShareBindingHealthCheck>> {
    let Some(first) = group.first() else {
        return Ok(Vec::new());
    };
    let provider = first.provider.clone();
    let probe_guard = state
        .lock_provider_health_probe(provider.app, &provider.provider.id)
        .await;
    let current_shares = state.shares.read().await.shares.clone();
    let providers = state.providers_snapshot().await;
    let group = group
        .into_iter()
        .filter_map(|target| {
            current_shares
                .iter()
                .find(|share| {
                    share.id == target.share.id
                        && share.enabled
                        && share.status == "active"
                        && share_app_api_enabled(share, provider.app)
                        && automatic_share_probe(share, &providers).is_some_and(|selected| {
                            selected.app == provider.app
                                && selected.provider.id == provider.provider.id
                        })
                        && share_bindings(share).iter().any(|(app, provider_id)| {
                            *app == provider.app && provider_id == &provider.provider.id
                        })
                })
                .cloned()
                .map(|share| BatchShareBindingTarget {
                    share,
                    provider: target.provider,
                })
        })
        .collect::<Vec<_>>();
    if group.is_empty() {
        return Ok(Vec::new());
    }
    let plan = state
        .provider_runtime_plan(provider.app, &provider.provider.id)
        .await
        .ok_or_else(|| {
            anyhow::anyhow!("Provider runtime plan is unavailable for Router model health batch")
        })?;
    anyhow::ensure!(
        plan.provider_revision == provider.resource.revision,
        "Provider runtime changed before Router model health batch"
    );
    anyhow::ensure!(
        provider_probe_support(&plan) == ProviderProbeSupport::Supported,
        "Provider runtime no longer supports model testing"
    );
    let requested_model = plan
        .health_probe_model()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .ok_or_else(|| anyhow::anyhow!("Provider test model is unavailable for Router batch"))?;
    let expected_health_fingerprint = plan.health_fingerprint();
    let model_probe = build_provider_model_probe(
        provider.app,
        provider.provider_type,
        requested_model,
        PROVIDER_MODEL_PROBE_PROMPT,
        true,
        expected_health_fingerprint.clone(),
    );
    anyhow::ensure!(
        plan.model_policy
            .request_filter()
            .is_none_or(|f| f.allows(&model_probe.wire_model)),
        "Choose a test model admitted by the Provider request filter"
    );
    let model_policy = plan.model_policy.clone();
    let mut output = Vec::with_capacity(group.len());
    let mut refreshes = Vec::new();
    if let Some(result) =
        existing_cycle_result(state, &provider, source, &expected_health_fingerprint).await
    {
        let quota_blocked = recovered_cycle_result_is_quota_blocked(&result);
        let mut already_projected =
            existing_cycle_share_ids(state, &provider, source, &expected_health_fingerprint).await;
        for target in group {
            if !already_projected.contains(&target.share.id) {
                state
                    .push_usage_log(health_usage_log(
                        &target.share,
                        &provider,
                        &result,
                        source,
                        !quota_blocked,
                        Some(&expected_health_fingerprint),
                    ))
                    .await?;
                refreshes.push(target.share.clone());
                already_projected.insert(target.share.id.clone());
            }
            output.push(BatchShareBindingHealthCheck {
                share_id: target.share.id,
                app: provider.app,
                check: ShareBindingHealthCheck {
                    result: result.clone(),
                    provider_id: provider.provider.id.clone(),
                    provider_name: provider.public_name(),
                    quota_blocked,
                },
                model_probe: model_probe.clone(),
                model_policy: model_policy.clone(),
            });
        }
        drop(probe_guard);
        notify_runtime_refreshes(state, refreshes).await;
        return Ok(output);
    }
    let accounts = state.accounts_snapshot().await;
    if let Some(block) = quota_block_for_provider(&provider, Some(&accounts)) {
        let (first, remaining) = group
            .split_first()
            .expect("non-empty Provider group was checked above");
        let check = record_quota_block_with_identity(
            state,
            &first.share,
            &provider,
            requested_model.to_string(),
            Some(&expected_health_fingerprint),
            &block,
            source,
            0,
        )
        .await?;
        let current_fingerprint = state
            .provider_runtime_plan(provider.app, &provider.provider.id)
            .await
            .filter(|current| current.provider_revision == provider.resource.revision)
            .map(|current| current.health_fingerprint());
        anyhow::ensure!(
            current_fingerprint.as_deref() == Some(expected_health_fingerprint.as_str()),
            "Provider runtime changed during Router quota observation"
        );
        refreshes.push(first.share.clone());
        output.push(BatchShareBindingHealthCheck {
            share_id: first.share.id.clone(),
            app: provider.app,
            check: check.clone(),
            model_probe: model_probe.clone(),
            model_policy: model_policy.clone(),
        });
        for target in remaining {
            state
                .push_usage_log(health_usage_log(
                    &target.share,
                    &provider,
                    &check.result,
                    source,
                    false,
                    Some(&expected_health_fingerprint),
                ))
                .await?;
            refreshes.push(target.share.clone());
            output.push(BatchShareBindingHealthCheck {
                share_id: target.share.id.clone(),
                app: provider.app,
                check: check.clone(),
                model_probe: model_probe.clone(),
                model_policy: model_policy.clone(),
            });
        }
        drop(probe_guard);
        notify_runtime_refreshes(state, refreshes).await;
        return Ok(output);
    }

    let probe = probe_provider_and_record_locked(
        state,
        &provider,
        config,
        source,
        ProviderProbeTarget::ShareRoute,
    )
    .await?;
    let local = local_zen_probe(&provider, &probe.result);
    let current = if local {
        state
            .provider_runtime_plan(provider.app, &provider.provider.id)
            .await
            .is_some_and(|p| {
                p.provider_revision == provider.resource.revision
                    && p.health_fingerprint() == expected_health_fingerprint
            })
    } else {
        probe
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.runtime_fingerprint == expected_health_fingerprint)
    };
    anyhow::ensure!(
        current && probe.probe_support == ProviderProbeSupport::Supported,
        "Provider runtime changed or became unsupported during Router model health batch"
    );
    let result = probe.result;

    let already_projected =
        existing_cycle_share_ids(state, &provider, source, &expected_health_fingerprint).await;
    for target in group {
        if !already_projected.contains(&target.share.id) {
            state
                .push_usage_log(health_usage_log(
                    &target.share,
                    &provider,
                    &result,
                    source,
                    true,
                    Some(&expected_health_fingerprint),
                ))
                .await?;
            refreshes.push(target.share.clone());
        }
        output.push(BatchShareBindingHealthCheck {
            share_id: target.share.id,
            app: provider.app,
            check: ShareBindingHealthCheck {
                result: result.clone(),
                provider_id: provider.provider.id.clone(),
                provider_name: provider.public_name(),
                quota_blocked: false,
            },
            model_probe: model_probe.clone(),
            model_policy: model_policy.clone(),
        });
    }
    drop(probe_guard);
    notify_runtime_refreshes(state, refreshes).await;
    Ok(output)
}

async fn existing_cycle_result(
    state: &ServerState,
    provider: &StoredProvider,
    source: &str,
    expected_health_fingerprint: &str,
) -> Option<StreamCheckResult> {
    let provider = provider.clone();
    let source = source.to_string();
    let fingerprint = expected_health_fingerprint.to_string();
    state
        .query_usage(move |usage| {
            Ok(
                existing_cycle_result_from_usage(usage, &provider, &source, &fingerprint).or_else(
                    || local_result_for_router_cycle(usage, &provider, &source, &fingerprint),
                ),
            )
        })
        .await
        .ok()
        .flatten()
}

fn router_cycle_source(at_ms: u128) -> String {
    format!(
        "tokenswitch-router-cycle:utc-{}",
        (at_ms / 1_000 / 1_800) * 1_800
    )
}

fn local_result_for_router_cycle(
    usage: &UsageStore,
    provider: &StoredProvider,
    source: &str,
    fingerprint: &str,
) -> Option<StreamCheckResult> {
    let slot: u128 = source
        .strip_prefix("tokenswitch-router-cycle:utc-")?
        .parse()
        .ok()?;
    let in_slot = |at: u128| at / 1_000 / 1_800 * 1_800 == slot;
    let mut first: Option<UsageLog> = None;
    usage
        .visit_logs(
            &crate::domain::usage::history::UsageSelection {
                app: Some(provider.app),
                provider_id: Some(provider.provider.id.clone()),
                is_health_check: Some(true),
                data_source: Some(SCHEDULED_SOURCE.into()),
                health_fingerprint: Some(fingerprint.into()),
                from_ms: Some(slot * 1000),
                to_ms: Some(slot.saturating_add(1800) * 1000),
                ..Default::default()
            },
            |log| {
                if first
                    .as_ref()
                    .is_none_or(|previous| log.created_at_ms < previous.created_at_ms)
                {
                    first = Some(log.clone());
                }
                Ok(())
            },
        )
        .ok()?;
    if let Some(result) = first
        .as_ref()
        .and_then(|log| exact_cycle_result_from_log(log, provider))
    {
        return Some(result);
    }
    let snapshot = usage
        .provider_health
        .get(provider.app, &provider.provider.id)?;
    if snapshot.source != SCHEDULED_SOURCE
        || snapshot.runtime_fingerprint != fingerprint
        || !in_slot(snapshot.checked_at_ms)
    {
        return None;
    }
    existing_cycle_result_from_usage(usage, provider, SCHEDULED_SOURCE, fingerprint)
}

fn existing_cycle_result_from_usage(
    usage: &UsageStore,
    provider: &StoredProvider,
    source: &str,
    expected_health_fingerprint: &str,
) -> Option<StreamCheckResult> {
    let logs = usage
        .select_logs(&crate::domain::usage::history::UsageSelection {
            app: Some(provider.app),
            provider_id: Some(provider.provider.id.clone()),
            is_health_check: Some(true),
            data_source: Some(source.into()),
            health_fingerprint: Some(expected_health_fingerprint.into()),
            limit: Some(1),
            ..Default::default()
        })
        .ok()?;
    let log = logs.first();
    if let Some(result) = log.and_then(|log| exact_cycle_result_from_log(log, provider)) {
        return Some(result);
    }
    if let Some(snapshot) = usage
        .provider_health
        .get(provider.app, &provider.provider.id)
        .filter(|snapshot| {
            snapshot.source == source && snapshot.runtime_fingerprint == expected_health_fingerprint
        })
    {
        let success = snapshot.status.is_success();
        return Some(StreamCheckResult {
            status: match snapshot.status {
                ProviderHealthStatus::Healthy => HealthStatus::Operational,
                ProviderHealthStatus::Degraded => HealthStatus::Degraded,
                ProviderHealthStatus::Unknown | ProviderHealthStatus::Unhealthy => {
                    HealthStatus::Failed
                }
            },
            success,
            provider_revision: Some(snapshot.provider_revision),
            message: if success {
                "Check succeeded".to_string()
            } else {
                snapshot
                    .error_message
                    .clone()
                    .unwrap_or_else(|| "Check failed".to_string())
            },
            response_time_ms: snapshot.latency_ms,
            http_status: snapshot.status_code,
            configured_model: None,
            model_used: snapshot
                .model
                .clone()
                .unwrap_or_else(|| provider.app.as_str().to_string()),
            tested_at: seconds_from_ms(snapshot.checked_at_ms),
            retry_count: log
                .map(|log| log.attempt_count.saturating_sub(1))
                .unwrap_or_default(),
            error_category: snapshot.error_category.clone(),
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_creation_tokens: 0,
            retry_after_seconds: (provider.provider_type
                == crate::domain::providers::model::ProviderType::OpenCodeZen
                && matches!(snapshot.status_code, Some(401 | 403 | 429))
                && snapshot
                    .error_message
                    .as_deref()
                    .is_some_and(|msg| msg.starts_with("OpenCode Zen upstream ")))
            .then(|| {
                snapshot
                    .stale_at_ms
                    .saturating_sub(now_ms())
                    .div_ceil(1000)
                    .min(86400) as u64
            })
            .filter(|s| *s > 0),
        });
    }
    let log = log?;
    let success = (200..400).contains(&log.status_code)
        && (!log.is_streaming || log.stream_status.as_deref() == Some("completed"));
    Some(StreamCheckResult {
        status: if success {
            HealthStatus::Operational
        } else {
            HealthStatus::Failed
        },
        success,
        provider_revision: Some(provider.resource.revision),
        message: if success {
            "Check succeeded".to_string()
        } else {
            log.error_message
                .clone()
                .unwrap_or_else(|| "Check failed".to_string())
        },
        response_time_ms: Some(log.duration_ms.min(u128::from(u64::MAX)) as u64),
        http_status: Some(log.status_code),
        configured_model: None,
        model_used: log
            .requested_model
            .clone()
            .or_else(|| log.model.clone())
            .unwrap_or_else(|| provider.app.as_str().to_string()),
        tested_at: seconds_from_ms(log.created_at_ms),
        retry_count: log.attempt_count.saturating_sub(1),
        error_category: log.failure_kind.clone(),
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_creation_tokens: 0,
        retry_after_seconds: None,
    })
}

fn exact_cycle_result_from_log(
    log: &UsageLog,
    provider: &StoredProvider,
) -> Option<StreamCheckResult> {
    let evidence = log.provider_health_result.as_ref()?;
    let status = match evidence.status.as_str() {
        "operational" => HealthStatus::Operational,
        "degraded" => HealthStatus::Degraded,
        "failed" => HealthStatus::Failed,
        _ => return None,
    };
    let success = matches!(status, HealthStatus::Operational | HealthStatus::Degraded);
    Some(StreamCheckResult {
        status,
        success,
        provider_revision: Some(provider.resource.revision),
        message: if success {
            "Check succeeded".to_string()
        } else {
            log.error_message
                .clone()
                .unwrap_or_else(|| "Check failed".to_string())
        },
        response_time_ms: Some(log.duration_ms.min(u128::from(u64::MAX)) as u64),
        http_status: evidence.http_status,
        configured_model: None,
        model_used: log
            .requested_model
            .clone()
            .or_else(|| log.model.clone())
            .unwrap_or_else(|| provider.app.as_str().to_string()),
        tested_at: seconds_from_ms(log.created_at_ms),
        retry_count: log.attempt_count.saturating_sub(1),
        error_category: log.failure_kind.clone(),
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_creation_tokens: 0,
        retry_after_seconds: evidence
            .retry_at_s
            .and_then(|until| u64::try_from(until.saturating_sub(seconds_from_ms(now_ms()))).ok())
            .filter(|seconds| *seconds > 0),
    })
}

fn recovered_cycle_result_is_quota_blocked(result: &StreamCheckResult) -> bool {
    result.error_category.as_deref() == Some("quotaBlocked")
}

async fn existing_cycle_share_ids(
    state: &ServerState,
    provider: &StoredProvider,
    source: &str,
    expected_health_fingerprint: &str,
) -> HashSet<String> {
    let provider = provider.clone();
    let source = source.to_string();
    let fingerprint = expected_health_fingerprint.to_string();
    state
        .query_usage(move |usage| {
            Ok(existing_cycle_share_ids_from_usage(
                usage,
                &provider,
                &source,
                &fingerprint,
            ))
        })
        .await
        .unwrap_or_default()
}

fn existing_cycle_share_ids_from_usage(
    usage: &UsageStore,
    provider: &StoredProvider,
    source: &str,
    expected_health_fingerprint: &str,
) -> HashSet<String> {
    let mut ids = HashSet::new();
    if let Err(error) = usage.visit_logs(
        &crate::domain::usage::history::UsageSelection {
            app: Some(provider.app),
            provider_id: Some(provider.provider.id.clone()),
            is_health_check: Some(true),
            data_source: Some(source.into()),
            health_fingerprint: Some(expected_health_fingerprint.into()),
            ..Default::default()
        },
        |log| {
            if let Some(id) = &log.share_id {
                ids.insert(id.clone());
            }
            Ok(())
        },
    ) {
        tracing::warn!(%error,"read completed health cycle Shares failed");
    }
    ids
}

async fn project_probe_to_shares(
    state: &ServerState,
    shares: &[Share],
    provider: &StoredProvider,
    result: &StreamCheckResult,
    source: &str,
    health_fingerprint: &str,
) -> anyhow::Result<()> {
    for share in shares {
        state
            .push_usage_log(health_usage_log(
                share,
                provider,
                result,
                source,
                true,
                Some(health_fingerprint),
            ))
            .await?;
        notify_runtime_refresh(state, share).await;
    }
    Ok(())
}

async fn project_accepted_probe_to_active_shares(
    state: &ServerState,
    provider: &StoredProvider,
    result: &StreamCheckResult,
    source: &str,
    health_fingerprint: &str,
) -> anyhow::Result<usize> {
    let shares = current_active_shares_for_provider(state, provider).await;
    let projected = shares.len();
    project_probe_to_shares(state, &shares, provider, result, source, health_fingerprint).await?;
    Ok(projected)
}

async fn current_active_shares_for_provider(
    state: &ServerState,
    provider: &StoredProvider,
) -> Vec<Share> {
    let shares = state.shares.read().await.shares.clone();
    let providers = state.providers_snapshot().await;
    active_shares_for_provider(&shares, provider.app, &provider.provider.id)
        .into_iter()
        .filter(|share| {
            automatic_share_probe(share, &providers).is_some_and(|selected| {
                selected.app == provider.app && selected.provider.id == provider.provider.id
            })
        })
        .collect()
}

fn active_shares_for_provider(shares: &[Share], app: AppKind, provider_id: &str) -> Vec<Share> {
    shares
        .iter()
        .filter(|share| share.enabled && share.status == "active")
        .filter(|share| share_app_api_enabled(share, app))
        .filter(|share| {
            share_bindings(share)
                .iter()
                .any(|(binding_app, binding_provider_id)| {
                    *binding_app == app && binding_provider_id == provider_id
                })
        })
        .cloned()
        .collect()
}

async fn run_probe_with_retries(
    state: &ServerState,
    provider: &StoredProvider,
    query: &TestProviderQuery,
    config: &ProviderHealthCheckConfig,
    model: &str,
    fallback_runtime_fingerprint: &str,
) -> (StreamCheckResult, String) {
    let execution =
        match resolve_provider_execution_by_key(state, provider.app, &provider.provider.id).await {
            Ok(execution) => execution,
            Err(error) => {
                return (
                    failed_probe_result(
                        provider,
                        model.to_string(),
                        redact_provider_test_error(&error.message),
                        error.code.unwrap_or("invalidConfig"),
                        Some(error.status.as_u16()),
                        0,
                    ),
                    fallback_runtime_fingerprint.to_string(),
                );
            }
        };
    let runtime_fingerprint = execution.plan.health_fingerprint();
    // Zen's public lane owns its cooldown and never replays generation.
    // Keep the first refusal instead of replacing it with a local cooldown
    // after a retry driven by the global health-check settings.
    let max_retries = if execution.driver_is("special.opencode_zen") {
        0
    } else {
        config.max_retries
    };
    for attempt in 0..=max_retries {
        match test_provider_inner(state, execution.clone(), query).await {
            Ok(response) => {
                let retry = !probe_succeeded(&response)
                    && retryable_probe(response.outcome)
                    && attempt < max_retries;
                let mut result = map_provider_test_to_stream_check_result(&response, config);
                result.retry_count = attempt;
                if result.error_category.is_none() && !result.success {
                    result.error_category = probe_error_category(
                        response.network_status_code,
                        response.network_stream_completed,
                    );
                }
                if !retry {
                    return (result, runtime_fingerprint);
                }
            }
            Err(error) => {
                let retry = (error.retryable.unwrap_or(false)
                    || error.status.as_u16() == 429
                    || error.status.is_server_error())
                    && attempt < max_retries;
                if !retry {
                    let category = error
                        .code
                        .unwrap_or_else(|| category_for_status(error.status.as_u16()));
                    return (
                        failed_probe_result(
                            provider,
                            model.to_string(),
                            redact_provider_test_error(&error.message),
                            category,
                            Some(error.status.as_u16()),
                            attempt,
                        ),
                        runtime_fingerprint,
                    );
                }
            }
        }
        tokio::time::sleep(PROBE_RETRY_DELAY).await;
    }

    unreachable!("probe loop always returns on its final attempt")
}

fn failed_probe_result(
    provider: &StoredProvider,
    model: String,
    message: String,
    category: &str,
    status: Option<u16>,
    retry_count: u32,
) -> StreamCheckResult {
    StreamCheckResult {
        status: HealthStatus::Failed,
        success: false,
        provider_revision: Some(provider.resource.revision),
        message,
        response_time_ms: None,
        http_status: status,
        configured_model: None,
        model_used: model,
        tested_at: chrono::Utc::now().timestamp(),
        retry_count,
        error_category: Some(category.to_string()),
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_creation_tokens: 0,
        retry_after_seconds: None,
    }
}

fn probe_matches_target_generation(
    expected_revision: u64,
    expected_runtime_fingerprint: &str,
    result: &StreamCheckResult,
    actual_runtime_fingerprint: &str,
) -> bool {
    result.provider_revision.unwrap_or(expected_revision) == expected_revision
        && actual_runtime_fingerprint == expected_runtime_fingerprint
}

async fn record_quota_block(
    state: &ServerState,
    share: &Share,
    provider: &StoredProvider,
    config: &ProviderHealthCheckConfig,
    block: &AccountUsageBlock,
    source: &str,
    repeat_interval_ms: u128,
) -> anyhow::Result<ShareBindingHealthCheck> {
    let runtime_plan = state
        .provider_runtime_plan(provider.app, &provider.provider.id)
        .await;
    let model = runtime_plan
        .as_ref()
        .and_then(|plan| plan.health_probe_model())
        .map(str::to_owned)
        .unwrap_or_else(|| provider_test_model(provider.app, provider, None, Some(config)));
    let health_fingerprint = runtime_plan.map(|plan| plan.health_fingerprint());
    record_quota_block_with_identity(
        state,
        share,
        provider,
        model,
        health_fingerprint.as_deref(),
        block,
        source,
        repeat_interval_ms,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn record_quota_block_with_identity(
    state: &ServerState,
    share: &Share,
    provider: &StoredProvider,
    model: String,
    health_fingerprint: Option<&str>,
    block: &AccountUsageBlock,
    source: &str,
    repeat_interval_ms: u128,
) -> anyhow::Result<ShareBindingHealthCheck> {
    let result = StreamCheckResult {
        status: HealthStatus::Failed,
        success: false,
        provider_revision: Some(provider.resource.revision),
        message: quota_block_message(block),
        response_time_ms: Some(0),
        http_status: Some(429),
        configured_model: None,
        model_used: model,
        tested_at: chrono::Utc::now().timestamp(),
        retry_count: 0,
        error_category: Some("quotaBlocked".to_string()),
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_creation_tokens: 0,
        retry_after_seconds: None,
    };
    let log = health_usage_log(share, provider, &result, source, false, health_fingerprint);
    let persisted = state
        .push_health_usage_log_if_due(log, repeat_interval_ms)
        .await?;
    let mut result = result;
    result.tested_at = seconds_from_ms(persisted.created_at_ms);
    result.message = quota_block_message(block);
    result.model_used = persisted
        .requested_model
        .or(persisted.model)
        .unwrap_or(result.model_used);
    Ok(ShareBindingHealthCheck {
        result,
        provider_id: provider.provider.id.clone(),
        provider_name: provider.public_name(),
        quota_blocked: true,
    })
}

fn health_usage_log(
    share: &Share,
    provider: &StoredProvider,
    result: &StreamCheckResult,
    source: &str,
    streaming: bool,
    health_fingerprint: Option<&str>,
) -> UsageLog {
    let mut log = UsageLog::new(
        provider.app,
        provider.provider.id.clone(),
        provider.provider.name.clone(),
        provider.provider_type,
        result.http_status.unwrap_or(599),
        u128::from(result.response_time_ms.unwrap_or(0)),
        UsageModelMetadata {
            model: Some(result.model_used.clone()),
            requested_model: Some(result.model_used.clone()),
            ..UsageModelMetadata::default()
        },
        Default::default(),
    );
    log.family_id =
        crate::domain::providers::bundle::bundle_family_id(&provider.provider).map(str::to_owned);
    log.profile_id = provider
        .resource
        .profile_id
        .as_ref()
        .map(|id| id.as_str().to_owned());
    log.provider_health_fingerprint = health_fingerprint.map(str::to_string);
    log.provider_health_result = Some(UsageProviderHealthResult {
        retry_at_s: result
            .retry_after_seconds
            .map(|seconds| result.tested_at.saturating_add(seconds.min(86_400) as i64)),
        status: match result.status {
            HealthStatus::Operational => "operational",
            HealthStatus::Degraded => "degraded",
            HealthStatus::Failed => "failed",
        }
        .to_string(),
        http_status: result.http_status,
    });
    let checked_at_ms = u128::try_from(result.tested_at)
        .unwrap_or_default()
        .saturating_mul(1_000);
    log.created_at_ms = checked_at_ms;
    log.completed_at_ms = checked_at_ms;
    log.started_at_ms =
        checked_at_ms.saturating_sub(u128::from(result.response_time_ms.unwrap_or(0)));
    log.apply_context(UsageLogContext {
        share_id: Some(share.id.clone()),
        share_name: share.display_name.clone(),
        data_source: Some(source.to_string()),
        is_health_check: true,
        is_streaming: streaming,
        error_message: (!result.success).then(|| redact_provider_test_error(&result.message)),
        failure_kind: result.error_category.clone(),
        attempt_count: Some(result.retry_count.saturating_add(1)),
        stream_status: streaming.then(|| {
            if result.success {
                "completed".to_string()
            } else {
                "failed".to_string()
            }
        }),
        ..UsageLogContext::default()
    });
    log
}

fn probe_succeeded(response: &TestProviderResponse) -> bool {
    response.network_checked
        && response.network_error.is_none()
        && response
            .network_status_code
            .is_some_and(|status| (200..400).contains(&status))
        && response.network_stream_completed.unwrap_or(true)
}

fn retryable_probe(outcome: ProviderOperationOutcome) -> bool {
    matches!(
        outcome,
        ProviderOperationOutcome::RateLimit
            | ProviderOperationOutcome::Timeout
            | ProviderOperationOutcome::Network
            | ProviderOperationOutcome::Upstream
    )
}

fn probe_error_category(status: Option<u16>, stream_completed: Option<bool>) -> Option<String> {
    if stream_completed == Some(false) && status.is_some_and(|status| (200..300).contains(&status))
    {
        Some("streamIncomplete".to_string())
    } else if matches!(status, Some(401 | 403)) {
        Some("auth".to_string())
    } else if status == Some(408) {
        Some("timeout".to_string())
    } else if status == Some(429) {
        Some("rateLimit".to_string())
    } else if status.is_some_and(|status| status >= 500) {
        Some("upstream".to_string())
    } else if status.is_none() {
        Some("network".to_string())
    } else {
        None
    }
}

fn category_for_status(status: u16) -> &'static str {
    match status {
        401 | 403 => "auth",
        404 => "modelNotFound",
        408 => "timeout",
        429 => "rateLimit",
        500..=599 => "upstream",
        _ => "protocol",
    }
}

fn is_transient_probe_category(category: &str) -> bool {
    matches!(
        category,
        "network" | "timeout" | "rateLimit" | "upstream" | "streamIncomplete"
    )
}

async fn notify_runtime_refresh(state: &ServerState, share: &Share) {
    state.queue_router_model_health_refresh(&share.id).await;
}

async fn notify_runtime_refreshes(state: &ServerState, shares: Vec<Share>) {
    for share in shares {
        notify_runtime_refresh(state, &share).await;
    }
}

fn seconds_from_ms(value: u128) -> i64 {
    (value / 1000).min(i64::MAX as u128) as i64
}

#[cfg(test)]
mod tests {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    use axum::{routing::post, Router};
    use serde_json::json;

    use super::*;
    use crate::domain::providers::model::{Provider, ProviderType};
    use crate::domain::providers::store::ProviderResourceMetadata;

    fn provider() -> StoredProvider {
        provider_with(AppKind::Codex, "p1")
    }

    fn provider_with(app: AppKind, id: &str) -> StoredProvider {
        StoredProvider {
            app,
            provider: Provider {
                id: id.to_string(),
                name: "Provider".to_string(),
                settings_config: json!({}),
                category: None,
                meta: None,
                extra: Default::default(),
            },
            provider_type: ProviderType::Codex,
            provider_type_id: ProviderType::Codex.as_str().to_string(),
            resource: ProviderResourceMetadata::default(),
        }
    }

    fn bundle_provider_with(
        app: AppKind,
        id: &str,
        family_id: &str,
        test_app: AppKind,
        enabled: bool,
    ) -> StoredProvider {
        let mut provider = provider_with(app, id);
        provider.provider.extra.extend([
            ("bundleId".to_string(), json!(id)),
            ("familyId".to_string(), json!(family_id)),
            ("surfaceEnabled".to_string(), json!(enabled)),
            ("modelPolicyScope".to_string(), json!("global")),
            ("testApp".to_string(), json!(test_app.as_str())),
        ]);
        provider
    }

    fn share(id: &str, provider_id: &str, enabled: bool, status: &str) -> Share {
        serde_json::from_value(json!({
            "id": id,
            "app": "codex",
            "providerId": provider_id,
            "providerType": "codex",
            "enabled": enabled,
            "status": status
        }))
        .unwrap()
    }

    fn scheduler_test_state() -> ServerState {
        crate::state::ServerStateInner::load(
            crate::cli::Cli {
                host: std::net::Ipv4Addr::LOCALHOST.into(),
                port: 0,
                config_dir: Some(std::env::temp_dir().join(format!(
                    "tokenswitch-health-scheduler-{:016x}",
                    rand::random::<u64>()
                ))),
                web_dist_dir: None,
                log_level: "warn".into(),
                command: None,
            },
            Arc::new(crate::logging::LogCapture::new(
                crate::logging::RING_BUFFER_CAPACITY,
            )),
        )
        .unwrap()
    }

    async fn network_fixture() -> (ServerState, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let state = scheduler_test_state();
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let calls = Arc::new(AtomicUsize::new(0));
        let upstream_calls = calls.clone();
        let app = Router::new().route(
            "/v1/responses",
            post(move |headers: axum::http::HeaderMap| {
                let calls = upstream_calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    if headers
                        .get("authorization")
                        .is_some_and(|v| v == "Bearer rejected" || v == "Bearer intermediate")
                    {
                        return (axum::http::StatusCode::UNAUTHORIZED, "invalid key");
                    }
                    (
                        axum::http::StatusCode::OK,
                        "event: response.completed\ndata: {\"type\":\"response.completed\"}\n\n",
                    )
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        state
            .mutate_providers_immediate(move |providers| {
                let mut provider = provider().provider;
                provider.settings_config = json!({
                    "env": {"OPENAI_BASE_URL": endpoint, "OPENAI_API_KEY": "local-fixture"},
                    "testModel": "gpt-test"
                });
                providers.upsert(AppKind::Codex, provider);
            })
            .await
            .unwrap();
        state
            .mutate_shares_immediate(|shares| {
                let mut share = share("share-1", "p1", true, "active");
                share
                    .bindings
                    .push(crate::domain::sharing::shares::ShareBinding {
                        app: AppKind::Codex,
                        provider_id: "p1".into(),
                        provider_type: ProviderType::Codex,
                    });
                shares.shares.push(share);
            })
            .await
            .unwrap();
        (state, calls, server)
    }

    async fn add_streak(state: &ServerState, p: &StoredProvider, count: u128, age_minutes: u128) {
        let at = now_ms() - age_minutes * 60_000;
        for offset in 0..count {
            let mut log = real_request_log(p, 429, "upstream_error", at + offset);
            log.failure_kind = Some("upstream_rate_limited".into());
            state.push_usage_log(log).await.unwrap();
        }
    }

    async fn streak_count(state: &ServerState, app: AppKind) -> Option<u64> {
        let runtime = state.providers.read().await.runtime_index.clone();
        let (query, _) = crate::api::usage_query(Default::default()).unwrap();
        state
            .query_usage(move |usage| {
                Ok(usage
                    .query_provider_bundles(&query, &runtime)?
                    .into_iter()
                    .flat_map(|row| row.surfaces)
                    .find(|row| row.app == app)
                    .and_then(|row| row.failing)
                    .map(|failure| failure.count))
            })
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn non_representative_streak_recheck_is_local_and_only_success_clears_it() {
        for success in [false, true] {
            let (state, calls, server) = network_fixture().await;
            let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let rechecks = Arc::new(AtomicUsize::new(0));
            let hits = rechecks.clone();
            let app = Router::new().route("/v1/messages", post(move || {
                let hits = hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    if !success {
                        return (axum::http::StatusCode::TOO_MANY_REQUESTS, "rate limited");
                    }
                    (axum::http::StatusCode::OK, concat!(
                        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"role\":\"assistant\",\"content\":[]}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
                        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                    ))
                }
            }));
            let claude = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            state
                .mutate_providers_immediate(move |providers| {
                    let mut p = provider_with(AppKind::Claude, "p2").provider;
                    p.settings_config = json!({
                        "env": {"ANTHROPIC_BASE_URL": endpoint, "ANTHROPIC_AUTH_TOKEN": "fixture"},
                        "testModel": "claude-test"
                    });
                    providers.upsert(AppKind::Claude, p);
                })
                .await
                .unwrap();
            let providers = state.providers_snapshot().await;
            let p = providers
                .providers
                .iter()
                .find(|p| p.app == AppKind::Claude)
                .unwrap();
            state
                .mutate_shares_immediate(|shares| {
                    shares.shares[0]
                        .bindings
                        .push(crate::domain::sharing::shares::ShareBinding {
                            app: p.app,
                            provider_id: p.provider.id.clone(),
                            provider_type: p.provider_type,
                        });
                })
                .await
                .unwrap();
            let shares = state.shares.read().await.shares.clone();
            let targets = health_targets(&shares, &providers);
            assert_eq!(targets.len(), 1);
            let representative = &targets.values().next().unwrap().provider;
            assert_eq!(representative.app, AppKind::Codex);
            add_streak(&state, p, 3, 11).await;
            state
                .push_usage_log(real_request_log(
                    representative,
                    200,
                    "completed",
                    now_ms() - 500,
                ))
                .await
                .unwrap();
            assert!(recent_router_cycle_covers_provider(&state, p).await);
            assert_eq!(streak_count(&state, p.app).await, Some(3));
            run_share_model_health_cycle(&state).await;
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            assert_eq!(rechecks.load(Ordering::SeqCst), 1);
            assert_eq!(streak_count(&state, p.app).await, (!success).then_some(3));
            let usage = state.usage_snapshot().await;
            assert!(usage.logs.iter().all(|log| !log.is_health_check));
            assert!(!state.has_router_health_refresh_for_test("share-1"));
            assert!(usage.provider_health.get(p.app, &p.provider.id).is_none());
            let health = crate::api::web_current_health(
                p,
                &providers,
                &state.accounts_snapshot().await,
                &usage.provider_health,
            );
            assert_eq!(health.status.is_success(), success);
            assert_ne!(health.status, ProviderHealthStatus::Unhealthy);
            claude.abort();
            server.abort();
        }
    }

    #[tokio::test]
    async fn representative_rechecks_only_an_old_streak_skipped_by_the_regular_cycle() {
        for (count, age, expected) in [(2, 11, 0), (3, 9, 0), (3, 11, 1)] {
            let (state, calls, server) = network_fixture().await;
            let p = state.providers_snapshot().await.providers.remove(0);
            add_streak(&state, &p, count, age).await;
            let other = provider_with(AppKind::Claude, "other");
            state
                .push_usage_log(real_request_log(&other, 200, "completed", now_ms() - 500))
                .await
                .unwrap();
            assert!(recent_router_cycle_covers_provider(&state, &p).await);
            run_share_model_health_cycle(&state).await;
            assert_eq!(calls.load(Ordering::SeqCst), expected);
            assert!(!state.has_router_health_refresh_for_test("share-1"));
            server.abort();
        }
        let (state, calls, server) = network_fixture().await;
        rotate_key(&state, "rejected").await;
        let p = state.providers_snapshot().await.providers.remove(0);
        add_streak(&state, &p, 3, 11).await;
        run_share_model_health_cycle(&state).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(streak_count(&state, p.app).await, Some(3));
        assert!(state.has_router_health_refresh_for_test("share-1"));
        server.abort();
    }

    #[test]
    fn streak_recovery_excludes_login_quota_and_special_providers() {
        use crate::domain::providers::model::{AuthBinding, ProviderMeta};
        let mut accounts = AccountStore::default();
        let account = accounts.upsert(
            serde_json::from_value(json!({
                "id":"a", "providerType":"codex_oauth", "accessToken":"fixture"
            }))
            .unwrap(),
        );
        let mut p = provider();
        p.provider_type = account.provider_type;
        p.provider.meta = Some(ProviderMeta {
            auth_binding: Some(AuthBinding {
                source: Some("account".into()),
                auth_provider: Some(account.provider_type.as_str().into()),
                account_id: Some(account.id.clone()),
                auth_identity_generation: Some(account.auth_identity_generation),
            }),
            ..Default::default()
        });
        assert!(recovery_allowed(&p, &accounts));
        accounts.accounts[0].needs_relogin = true;
        assert!(!recovery_allowed(&p, &accounts));
        accounts.accounts[0].needs_relogin = false;
        accounts.accounts[0].quota_refreshed_at = Some(now_ms() as i64);
        accounts.accounts[0].quota = Some(
            serde_json::from_value(json!({
                "success":true, "extraUsage":{"subscriptionEvidence":{"usageLimitReached":true}}
            }))
            .unwrap(),
        );
        assert!(quota_block_for_provider(&p, Some(&accounts)).is_some());
        assert!(!recovery_allowed(&p, &accounts));
        for kind in [
            ProviderType::OpenCodeZen,
            ProviderType::DeepSeekAccount,
            ProviderType::AntigravityOAuth,
        ] {
            let mut p = provider();
            p.provider_type = kind;
            assert!(!recovery_allowed(&p, &AccountStore::default()));
        }
    }

    async fn rotate_key(state: &ServerState, value: &'static str) {
        state
            .mutate_providers_immediate(move |store| {
                let p = &mut store.providers[0];
                p.provider.settings_config["env"]["OPENAI_API_KEY"] = json!(value);
                p.resource.credential_generation += 1;
                p.resource.revision += 1;
            })
            .await
            .unwrap();
    }

    async fn record_router_check(
        state: &ServerState,
        code: Option<u16>,
        category: &str,
    ) -> ProviderHealthSnapshot {
        let p = state.providers_snapshot().await.providers.remove(0);
        let plan = state
            .provider_runtime_plan(p.app, &p.provider.id)
            .await
            .unwrap();
        let mut result = failed_probe_result(
            &p,
            plan.health_probe_model().unwrap().into(),
            "test".into(),
            category,
            code,
            0,
        );
        result.tested_at -= 2;
        if code == Some(200) {
            result.success = true;
            result.status = HealthStatus::Operational;
            result.error_category = None;
        }
        record_probe_observation(
            state,
            &p,
            &plan.health_fingerprint(),
            &result,
            &router_cycle_source(now_ms()),
        )
        .await
        .unwrap()
        .unwrap()
    }

    #[tokio::test]
    async fn changed_key_rechecks_auth_once_and_projects_scheduled_router_health() {
        let (state, calls, server) = network_fixture().await;
        let mut watches = BTreeMap::new();
        let now = Instant::now();
        record_router_check(&state, Some(403), "upstream").await;
        assert!(credential_rechecks_due(&state, &mut watches, now)
            .await
            .is_empty());
        rotate_key(&state, "new-key").await;
        let due = credential_rechecks_due(&state, &mut watches, now).await;
        assert_eq!(due.len(), 1);
        let key = &due[0];
        // A Router failure can also be present for the current fingerprint
        // (managed token rotations do not change the Provider fingerprint).
        let last = record_router_check(&state, Some(401), "auth").await;
        let providers = state.providers_snapshot().await;
        let p = &providers.providers[0];
        assert!(recent_router_cycle_covers_provider(&state, p).await);
        assert!(
            existing_cycle_result(&state, p, &last.source, &last.runtime_fingerprint)
                .await
                .is_some()
        );
        let completed = recheck_credentials(&state, key).await.unwrap();
        watches.insert(key.clone(), completed);
        assert!(
            credential_rechecks_due(&state, &mut watches, now + CREDENTIAL_RECHECK_INTERVAL)
                .await
                .is_empty()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let usage = state.usage_snapshot().await;
        let share = &state.shares.read().await.shares[0];
        let summary = crate::domain::sharing::model_health::summary_for_share(
            share,
            &providers,
            None,
            Some(&usage),
        );
        assert_eq!(summary.codex[0].status, "success");
        assert_eq!(summary.codex[0].source, SCHEDULED_SOURCE);
        assert_eq!(
            usage
                .logs
                .iter()
                .filter(|log| log.share_id.as_deref() == Some(&share.id)
                    && log.is_health_check
                    && log.data_source.as_deref() == Some(SCHEDULED_SOURCE))
                .count(),
            1
        );
        server.abort();
    }

    #[tokio::test]
    async fn share_401_overrides_a_healthy_probe_until_a_request_succeeds() {
        for recovered in [false, true] {
            let (state, calls, server) = network_fixture().await;
            let mut watches = BTreeMap::new();
            let now = Instant::now();
            credential_rechecks_due(&state, &mut watches, now).await;
            let p = state.providers_snapshot().await.providers.remove(0);
            let at = record_router_check(&state, Some(200), "ok")
                .await
                .checked_at_ms;
            let mut denied = real_request_log(&p, 401, "upstream_error", at + 100);
            denied.failure_kind = Some("upstream_auth_rejected".into());
            state.push_usage_log(denied).await.unwrap();
            if recovered {
                state
                    .push_usage_log(real_request_log(&p, 200, "completed", at + 200))
                    .await
                    .unwrap();
            }
            // Local failures and cancellations cannot replace either upstream verdict.
            for (status, kind) in [
                (401, "missingCredential"),
                (499, "client_cancelled"),
                (400, "tokenswitch_invalid_request"),
            ] {
                let mut local = real_request_log(&p, status, "failed", at + 300);
                local.failure_kind = Some(kind.into());
                state.push_usage_log(local).await.unwrap();
            }
            rotate_key(&state, "renewed").await;
            let due = credential_rechecks_due(&state, &mut watches, now).await;
            assert_eq!(due.len(), 1);
            let completed = recheck_credentials(&state, &due[0]).await;
            assert_eq!(completed.is_some(), !recovered);
            assert_eq!(calls.load(Ordering::SeqCst), usize::from(!recovered));
            server.abort();
        }
    }

    #[tokio::test]
    async fn failed_recheck_waits_for_a_new_credential_and_coalesces_to_the_last_key() {
        let (state, calls, server) = network_fixture().await;
        let mut watches = BTreeMap::new();
        let now = Instant::now();
        record_router_check(&state, None, "auth").await;
        credential_rechecks_due(&state, &mut watches, now).await;
        rotate_key(&state, "queued").await;
        let key = credential_rechecks_due(&state, &mut watches, now)
            .await
            .remove(0);
        rotate_key(&state, "rejected").await;
        let completed = recheck_credentials(&state, &key).await.unwrap();
        let next = completed.next.unwrap();
        assert!(next >= now + Duration::from_secs(60));
        watches.insert(key.clone(), completed);
        assert_eq!(
            state
                .usage
                .read()
                .await
                .provider_health
                .get(key.app, &key.provider_id)
                .unwrap()
                .status_code,
            Some(401)
        );
        assert!(credential_rechecks_due(&state, &mut watches, next)
            .await
            .is_empty());
        for value in ["intermediate", "accepted"] {
            rotate_key(&state, value).await;
            assert!(
                credential_rechecks_due(&state, &mut watches, next - Duration::from_secs(1))
                    .await
                    .is_empty()
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            credential_rechecks_due(&state, &mut watches, next).await,
            std::slice::from_ref(&key)
        );
        recheck_credentials(&state, &key).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(state
            .usage
            .read()
            .await
            .provider_health
            .get(key.app, &key.provider_id)
            .unwrap()
            .status
            .is_success());
        server.abort();
    }

    #[tokio::test]
    async fn healthy_quota_network_and_disabled_shares_do_not_recheck() {
        let (state, calls, server) = network_fixture().await;
        let mut watches = BTreeMap::new();
        let now = Instant::now();
        credential_rechecks_due(&state, &mut watches, now).await;
        for (code, category) in [
            (Some(200), "ok"),
            (Some(429), "quotaBlocked"),
            (Some(403), "quotaExceeded"),
            (None, "network"),
            (Some(401), "quota-after-auth"),
            (Some(401), "auth"),
        ] {
            record_router_check(&state, code, category).await;
            if category == "quota-after-auth" {
                let provider = state.providers_snapshot().await.providers.remove(0);
                let share = state.shares.read().await.shares[0].clone();
                let blocked = failed_probe_result(
                    &provider,
                    "gpt-test".into(),
                    "quota".into(),
                    "quotaBlocked",
                    Some(429),
                    0,
                );
                state
                    .push_usage_log(health_usage_log(
                        &share,
                        &provider,
                        &blocked,
                        QUOTA_SOURCE,
                        false,
                        None,
                    ))
                    .await
                    .unwrap();
            } else if code == Some(401) {
                state
                    .mutate_shares_immediate(|store| store.shares[0].enabled = false)
                    .await
                    .unwrap();
            }
            rotate_key(&state, category).await;
            for key in credential_rechecks_due(&state, &mut watches, now).await {
                assert!(recheck_credentials(&state, &key).await.is_none());
                watches.get_mut(&key).unwrap().next = Some(now);
            }
            assert_eq!(calls.load(Ordering::SeqCst), 0, "{category}");
        }
        server.abort();
    }

    #[test]
    fn managed_token_refresh_changes_version_but_quota_and_rename_do_not() {
        use crate::domain::accounts::store::AccountRefreshUpdate;
        use crate::domain::providers::model::{AuthBinding, ProviderMeta};

        let mut accounts = AccountStore::default();
        let account = accounts.upsert(
            serde_json::from_value(json!({
                "id":"a", "providerType":"codex_oauth", "accessToken":"old"
            }))
            .unwrap(),
        );
        let mut p = provider();
        p.provider_type = account.provider_type;
        p.provider.meta = Some(ProviderMeta {
            auth_binding: Some(AuthBinding {
                source: Some("account".into()),
                auth_provider: Some(account.provider_type.as_str().into()),
                account_id: Some(account.id.clone()),
                auth_identity_generation: Some(account.auth_identity_generation),
            }),
            ..Default::default()
        });
        let initial = CredentialVersion::read(&p, &accounts);
        p.provider.name = "renamed".into();
        p.resource.revision += 1;
        accounts
            .mark_refresh_success(
                "a",
                AccountRefreshUpdate {
                    quota_percent: Some(42.0),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(initial == CredentialVersion::read(&p, &accounts));
        accounts
            .mark_native_refresh_success(
                "a",
                AccountRefreshUpdate {
                    access_token: Some("fresh".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(initial != CredentialVersion::read(&p, &accounts));
    }

    #[tokio::test]
    async fn local_and_router_schedulers_share_one_network_result_in_either_order() {
        for order in ["local-first", "router-first", "concurrent"] {
            let (state, calls, server) = network_fixture().await;
            let providers = state.providers_snapshot().await;
            let shares = state.shares.read().await.shares.clone();
            let target = health_targets(&shares, &providers)
                .into_values()
                .next()
                .unwrap();
            let batch = vec![BatchShareBindingTarget {
                share: shares[0].clone(),
                provider: target.provider.clone(),
            }];
            let config = ProviderHealthCheckConfig {
                max_retries: 0,
                ..Default::default()
            };
            let source = router_cycle_source(now_ms());
            let checked = match order {
                "local-first" => {
                    assert!(matches!(
                        process_initial_health_target(&state, target, &config)
                            .await
                            .unwrap(),
                        InitialCheck::Probed
                    ));
                    // Use the slot at completion, including a possible UTC boundary.
                    check_share_bindings_batch(
                        &state,
                        batch,
                        &config,
                        &router_cycle_source(now_ms()),
                    )
                    .await
                    .unwrap()
                }
                "router-first" => {
                    let checked = check_share_bindings_batch(&state, batch, &config, &source)
                        .await
                        .unwrap();
                    assert!(matches!(
                        process_initial_health_target(&state, target, &config)
                            .await
                            .unwrap(),
                        InitialCheck::Skipped
                    ));
                    checked
                }
                _ => {
                    let (local, batch) = tokio::join!(
                        process_initial_health_target(&state, target, &config),
                        check_share_bindings_batch(&state, batch, &config, &source),
                    );
                    assert!(!matches!(local.unwrap(), InitialCheck::Confirm(_)));
                    batch.unwrap()
                }
            };
            server.abort();
            assert_eq!(checked.len(), 1, "{order}");
            assert!(
                checked[0].check.result.success,
                "{order}: {:?}",
                checked[0].check.result
            );
            let usage = state.usage_snapshot().await;
            let scheduled = usage
                .logs
                .iter()
                .find(|log| log.data_source.as_deref() == Some(SCHEDULED_SOURCE));
            if let Some(log) = scheduled {
                assert_eq!(
                    checked[0].check.result.tested_at,
                    seconds_from_ms(log.created_at_ms)
                );
            }
            if order != "concurrent" || router_cycle_source(now_ms()) == source {
                assert_eq!(calls.load(Ordering::SeqCst), 1, "{order}");
            }
        }
    }

    #[tokio::test]
    async fn single_and_batch_router_checks_use_the_brand_including_replay() {
        let (state, _, server) = network_fixture().await;
        let config = ProviderHealthCheckConfig::default();
        let mut provider = state.providers_snapshot().await.providers.remove(0);
        provider
            .provider
            .extra
            .insert("familyId".into(), json!("family.openai_api_key"));
        let share = state.shares.read().await.shares[0].clone();
        let single = check_share_binding(
            &state,
            &share,
            &provider,
            &AccountStore::default(),
            &config,
            "tokenswitch-router-probe",
        )
        .await
        .unwrap();
        assert_eq!(single.provider_name, "OpenAI API Key");
        for _ in 0..2 {
            let batch = check_share_bindings_batch(
                &state,
                vec![BatchShareBindingTarget {
                    share: share.clone(),
                    provider: provider.clone(),
                }],
                &config,
                "tokenswitch-router-cycle:utc-1800",
            )
            .await
            .unwrap();
            assert_eq!(batch[0].check.provider_name, "OpenAI API Key");
        }
        server.abort();
    }

    #[tokio::test]
    async fn network_cycle_replay_is_stable_and_runtime_or_slot_changes_reprobe() {
        let (state, calls, server) = network_fixture().await;
        let config = ProviderHealthCheckConfig {
            max_retries: 0,
            ..Default::default()
        };
        let source = "tokenswitch-router-cycle:utc-1800";
        let make_batch = || async {
            let provider = state.providers_snapshot().await.providers[0].clone();
            vec![BatchShareBindingTarget {
                share: state.shares.read().await.shares[0].clone(),
                provider,
            }]
        };
        let first = check_share_bindings_batch(&state, make_batch().await, &config, source)
            .await
            .unwrap();
        let replay = check_share_bindings_batch(&state, make_batch().await, &config, source)
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(&first[0].check.result).unwrap(),
            serde_json::to_value(&replay[0].check.result).unwrap()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        state
            .mutate_providers_immediate(|providers| {
                providers.providers[0].provider.settings_config["testModel"] = json!("gpt-next");
            })
            .await
            .unwrap();
        let changed = check_share_bindings_batch(&state, make_batch().await, &config, source)
            .await
            .unwrap();
        assert_eq!(changed[0].check.result.model_used, "gpt-next");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        check_share_bindings_batch(
            &state,
            make_batch().await,
            &config,
            "tokenswitch-router-cycle:utc-3600",
        )
        .await
        .unwrap();
        server.abort();
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn queued_local_target_is_discarded_when_share_selection_changes() {
        let state = scheduler_test_state();
        let providers = ProviderStore {
            providers: [AppKind::Claude, AppKind::Codex]
                .into_iter()
                .map(|app| {
                    bundle_provider_with(app, "bundle-1", "family.grok_oauth", AppKind::Codex, true)
                })
                .collect(),
            ..Default::default()
        };
        state
            .replace_provider_store_for_test(providers.clone())
            .await;
        let mut share = share("share-1", "bundle-1", true, "active");
        state
            .mutate_shares_immediate(|shares| shares.shares.push(share.clone()))
            .await
            .unwrap();
        let target = health_targets(&[share.clone()], &providers)
            .into_values()
            .next()
            .unwrap();
        assert_eq!(target.provider.app, AppKind::Codex);
        assert!(current_health_target(&state, &target.provider)
            .await
            .is_some());
        share.app = AppKind::Claude;
        state
            .mutate_shares_immediate(|shares| shares.shares = vec![share])
            .await
            .unwrap();
        assert!(current_health_target(&state, &target.provider)
            .await
            .is_none());
        assert!(matches!(
            process_initial_health_target(&state, target.clone(), &Default::default())
                .await
                .unwrap(),
            InitialCheck::Skipped
        ));
        confirm_health_target(&state, target, &Default::default())
            .await
            .unwrap();
        assert!(state.usage_snapshot().await.logs.is_empty());
    }

    #[test]
    fn retries_only_transient_or_incomplete_probe_failures() {
        for outcome in [
            ProviderOperationOutcome::RateLimit,
            ProviderOperationOutcome::Timeout,
            ProviderOperationOutcome::Network,
            ProviderOperationOutcome::Upstream,
        ] {
            assert!(retryable_probe(outcome));
        }
        for outcome in [
            ProviderOperationOutcome::Success,
            ProviderOperationOutcome::Unsupported,
            ProviderOperationOutcome::InvalidConfig,
            ProviderOperationOutcome::MissingCredential,
            ProviderOperationOutcome::Auth,
            ProviderOperationOutcome::Quota,
            ProviderOperationOutcome::Protocol,
        ] {
            assert!(!retryable_probe(outcome));
        }
    }

    #[test]
    fn failure_categories_distinguish_transient_and_terminal_results() {
        assert_eq!(
            probe_error_category(Some(200), Some(false)).as_deref(),
            Some("streamIncomplete")
        );
        assert_eq!(
            probe_error_category(Some(403), Some(false)).as_deref(),
            Some("auth")
        );
        assert_eq!(
            probe_error_category(Some(408), Some(false)).as_deref(),
            Some("timeout")
        );
        for category in [
            "network",
            "timeout",
            "rateLimit",
            "upstream",
            "streamIncomplete",
        ] {
            assert!(is_transient_probe_category(category));
        }
        for category in [
            "auth",
            "invalidConfig",
            "missingCredential",
            "modelNotFound",
            "protocol",
        ] {
            assert!(!is_transient_probe_category(category));
        }
    }

    #[test]
    fn probe_projection_requires_the_original_provider_generation() {
        let provider = provider();
        let result = failed_probe_result(
            &provider,
            "gpt-test".to_string(),
            "failed".to_string(),
            "network",
            None,
            0,
        );

        assert!(probe_matches_target_generation(
            provider.resource.revision,
            "runtime-1",
            &result,
            "runtime-1",
        ));
        assert!(!probe_matches_target_generation(
            provider.resource.revision.saturating_add(1),
            "runtime-1",
            &result,
            "runtime-1",
        ));
        assert!(!probe_matches_target_generation(
            provider.resource.revision,
            "runtime-1",
            &result,
            "runtime-2",
        ));
    }

    #[test]
    fn router_cycle_recovery_rejects_a_previous_runtime_fingerprint() {
        let provider = provider();
        let share = share("share-1", "p1", true, "active");
        let source = "tokenswitch-router-cycle:utc-1800";
        let mut result = failed_probe_result(
            &provider,
            "gpt-test".to_string(),
            "unused".to_string(),
            "network",
            Some(200),
            1,
        );
        result.status = HealthStatus::Degraded;
        result.success = true;
        result.message = "Check succeeded".to_string();
        result.response_time_ms = Some(25);
        result.http_status = None;
        result.error_category = None;

        let mut usage = UsageStore::default();
        usage.logs.push(health_usage_log(
            &share,
            &provider,
            &result,
            source,
            true,
            Some("health-fingerprint-old"),
        ));
        usage.provider_health.record(ProviderHealthObservation {
            app: provider.app,
            provider_id: provider.provider.id.clone(),
            provider_revision: provider.resource.revision,
            runtime_fingerprint: "health-fingerprint-old".to_string(),
            status: ProviderHealthStatus::Healthy,
            checked_at_ms: u128::try_from(result.tested_at)
                .unwrap_or_default()
                .saturating_mul(1_000),
            source: source.to_string(),
            status_code: result.http_status,
            latency_ms: result.response_time_ms,
            model: Some(result.model_used.clone()),
            error_category: None,
            error_message: None,
            transient_failure: false,
        });

        let recovered =
            existing_cycle_result_from_usage(&usage, &provider, source, "health-fingerprint-old")
                .expect("matching runtime should recover the persisted cycle result");
        assert!(recovered.success);
        assert_eq!(recovered.status, HealthStatus::Degraded);
        assert_eq!(recovered.http_status, None);
        assert_eq!(recovered.retry_count, 1);
        assert!(!recovered_cycle_result_is_quota_blocked(&recovered));
        let mut quota_blocked = recovered.clone();
        quota_blocked.success = false;
        quota_blocked.error_category = Some("quotaBlocked".to_string());
        assert!(recovered_cycle_result_is_quota_blocked(&quota_blocked));
        assert!(existing_cycle_result_from_usage(
            &usage,
            &provider,
            source,
            "health-fingerprint-new",
        )
        .is_none());
        assert_eq!(
            existing_cycle_share_ids_from_usage(
                &usage,
                &provider,
                source,
                "health-fingerprint-old",
            ),
            HashSet::from([share.id.clone()])
        );
        assert!(existing_cycle_share_ids_from_usage(
            &usage,
            &provider,
            source,
            "health-fingerprint-new",
        )
        .is_empty());
    }

    fn real_request_log(
        provider: &StoredProvider,
        status: u16,
        stream_status: &str,
        created_at_ms: u128,
    ) -> UsageLog {
        let mut log = UsageLog::new(
            provider.app,
            provider.provider.id.clone(),
            provider.provider.name.clone(),
            provider.provider_type,
            status,
            40,
            UsageModelMetadata {
                model: Some("any-model".to_string()),
                requested_model: Some("any-model".to_string()),
                ..UsageModelMetadata::default()
            },
            Default::default(),
        );
        log.apply_context(UsageLogContext {
            share_id: Some("share-1".to_string()),
            data_source: Some("router_share".to_string()),
            is_streaming: true,
            stream_status: Some(stream_status.to_string()),
            completed_at_ms: Some(created_at_ms.saturating_add(40)),
            ..UsageLogContext::default()
        });
        log.created_at_ms = created_at_ms;
        log.started_at_ms = created_at_ms;
        log
    }

    fn usage_with(logs: Vec<UsageLog>) -> UsageStore {
        let mut usage = UsageStore::default();
        usage.logs.extend(logs);
        usage
    }

    #[test]
    fn recent_successful_real_request_covers_the_provider() {
        let provider = provider();
        let now = 10 * ROUTER_PROBE_FALLBACK_AFTER_MS;
        let log = real_request_log(&provider, 200, "completed", now - 60_000);
        assert!(is_successful_upstream_request(
            &log,
            now - ROUTER_PROBE_FALLBACK_AFTER_MS
        ));
        assert!(recent_upstream_success_covers_provider(
            &usage_with(vec![log]),
            &provider,
            &HashSet::new(),
            now
        ));

        let mut direct = real_request_log(&provider, 200, "completed", now - 60_000);
        direct.share_id = None;
        direct.data_source = None;
        direct.is_streaming = false;
        direct.stream_status = None;
        assert!(recent_upstream_success_covers_provider(
            &usage_with(vec![direct]),
            &provider,
            &HashSet::new(),
            now
        ));
    }

    #[test]
    fn failed_or_interrupted_real_requests_do_not_cover_the_provider() {
        let provider = provider();
        let now = 10 * ROUTER_PROBE_FALLBACK_AFTER_MS;
        let at = now - 60_000;
        let mut undelivered = real_request_log(&provider, 200, "completed", at);
        undelivered.delivery_failure = Some("client_disconnected".to_string());
        let failures = vec![
            real_request_log(&provider, 500, "provider_failed", at),
            real_request_log(&provider, 429, "completed", at),
            real_request_log(&provider, 200, "client_cancelled", at),
            real_request_log(&provider, 200, "interrupted", at),
            real_request_log(&provider, 200, "failed", at),
            real_request_log(&provider, 200, "pending", at),
            undelivered,
        ];
        for log in &failures {
            assert!(
                !is_successful_upstream_request(log, now - ROUTER_PROBE_FALLBACK_AFTER_MS),
                "{:?} / {:?} must not count",
                log.stream_status,
                log.outcome
            );
        }
        assert!(!recent_upstream_success_covers_provider(
            &usage_with(failures),
            &provider,
            &HashSet::new(),
            now
        ));
    }

    #[test]
    fn health_check_logs_do_not_cover_through_the_real_request_branch() {
        let provider = provider();
        let share = share("share-1", "p1", true, "active");
        let now = 10 * ROUTER_PROBE_FALLBACK_AFTER_MS;
        let mut result = failed_probe_result(
            &provider,
            "gpt-test".to_string(),
            "unused".to_string(),
            "network",
            Some(200),
            0,
        );
        result.status = HealthStatus::Operational;
        result.success = true;
        result.http_status = Some(200);
        result.error_category = None;
        result.tested_at = i64::try_from((now - 60_000) / 1_000).unwrap();
        let log = health_usage_log(&share, &provider, &result, SCHEDULED_SOURCE, true, None);
        assert!(log.is_health_check);
        assert!(!is_successful_upstream_request(
            &log,
            now - ROUTER_PROBE_FALLBACK_AFTER_MS
        ));
        assert!(!recent_upstream_success_covers_provider(
            &usage_with(vec![log]),
            &provider,
            &HashSet::new(),
            now
        ));
    }

    #[test]
    fn real_requests_outside_the_window_or_on_another_provider_do_not_cover() {
        let provider = provider();
        let now = 10 * ROUTER_PROBE_FALLBACK_AFTER_MS;
        let stale = real_request_log(
            &provider,
            200,
            "completed",
            now - ROUTER_PROBE_FALLBACK_AFTER_MS - 1,
        );
        assert!(!recent_upstream_success_covers_provider(
            &usage_with(vec![stale]),
            &provider,
            &HashSet::new(),
            now
        ));

        let other_id = provider_with(AppKind::Codex, "p2");
        let other_app = provider_with(AppKind::Claude, "p1");
        let others = vec![
            real_request_log(&other_id, 200, "completed", now - 60_000),
            real_request_log(&other_app, 200, "completed", now - 60_000),
        ];
        assert!(!recent_upstream_success_covers_provider(
            &usage_with(others),
            &provider,
            &HashSet::new(),
            now
        ));
    }

    #[test]
    fn any_app_success_through_a_bound_share_covers_the_target() {
        let provider = provider();
        let now = 10 * ROUTER_PROBE_FALLBACK_AFTER_MS;
        // A Claude request served by another Provider, through share-1.
        let sibling = provider_with(AppKind::Claude, "p2");
        let log = real_request_log(&sibling, 200, "completed", now - 60_000);
        let usage = usage_with(vec![log]);
        assert!(!recent_upstream_success_covers_provider(
            &usage,
            &provider,
            &HashSet::new(),
            now
        ));
        assert!(recent_upstream_success_covers_provider(
            &usage,
            &provider,
            &HashSet::from(["share-1".to_string()]),
            now
        ));
        assert!(!recent_upstream_success_covers_provider(
            &usage,
            &provider,
            &HashSet::from(["share-2".to_string()]),
            now
        ));
    }

    #[test]
    fn seconds_conversion_saturates() {
        assert_eq!(seconds_from_ms(1_999), 1);
        assert_eq!(seconds_from_ms(u128::MAX), i64::MAX);
    }

    #[test]
    fn health_check_intervals_match_server_contract() {
        assert_eq!(FIRST_HEALTH_CHECK_DELAY, Duration::from_secs(120));
        assert_eq!(HEALTH_CHECK_INTERVAL, Duration::from_secs(30 * 60));
        assert_eq!(TRANSIENT_CONFIRMATION_DELAY, Duration::from_secs(60));
        assert_eq!(QUOTA_BLOCK_REPEAT_INTERVAL_MS, 6 * 60 * 60 * 1000);
        assert_eq!(MAX_CONCURRENT_PROBES, 3);
    }

    #[test]
    fn archived_deepseek_is_not_probed_with_or_without_a_share() {
        let mut archived = provider_with(AppKind::Codex, "old-web");
        archived.provider_type = ProviderType::DeepSeekAccount;
        archived.provider_type_id = archived.provider_type.as_str().into();
        let providers = ProviderStore {
            providers: vec![archived, provider()],
            ..Default::default()
        };
        for shares in [vec![], vec![share("old", "old-web", true, "active")]] {
            let targets = health_targets(&shares, &providers);
            assert_eq!(targets.len(), 1);
            assert!(targets.contains_key(&(AppKind::Codex, "p1".to_string())));
        }
    }

    #[test]
    fn targets_deduplicate_provider_across_shares() {
        let providers = ProviderStore {
            providers: vec![provider()],
            ..Default::default()
        };
        let shares = [
            share("share-1", "p1", true, "active"),
            share("share-2", "p1", true, "active"),
        ];

        let targets = health_targets(&shares, &providers);
        assert_eq!(targets.len(), 1);
        assert_eq!(
            targets
                .get(&(AppKind::Codex, "p1".to_string()))
                .unwrap()
                .shares
                .len(),
            2
        );
    }

    #[test]
    fn targets_include_all_enabled_ordinary_providers_and_exclude_disabled_surfaces() {
        let providers = ProviderStore {
            providers: vec![provider(), provider_with(AppKind::Codex, "p2"), {
                let mut disabled = provider_with(AppKind::Claude, "p3");
                disabled
                    .provider
                    .extra
                    .insert("surfaceEnabled".to_string(), json!(false));
                disabled
            }],
            ..Default::default()
        };
        let shares = [
            share("active", "p1", true, "active"),
            share("paused", "p2", true, "paused"),
            share("disabled", "p2", false, "active"),
        ];
        let targets = health_targets(&shares, &providers);

        assert_eq!(targets.len(), 2);
        assert!(targets.contains_key(&(AppKind::Codex, "p1".to_string())));
        assert!(targets.contains_key(&(AppKind::Codex, "p2".to_string())));
        assert!(!targets.contains_key(&(AppKind::Claude, "p3".to_string())));
    }

    #[test]
    fn bundle_targets_use_fixed_priority_despite_legacy_manual_selection() {
        let providers = ProviderStore {
            providers: vec![
                bundle_provider_with(
                    AppKind::Claude,
                    "bundle-1",
                    "family.grok_oauth",
                    AppKind::Claude,
                    true,
                ),
                bundle_provider_with(
                    AppKind::Codex,
                    "bundle-1",
                    "family.grok_oauth",
                    AppKind::Claude,
                    true,
                ),
                bundle_provider_with(
                    AppKind::Gemini,
                    "bundle-1",
                    "family.grok_oauth",
                    AppKind::Claude,
                    true,
                ),
            ],
            ..Default::default()
        };

        let targets = health_targets(&[], &providers);

        assert_eq!(targets.len(), 1);
        assert!(targets.contains_key(&(AppKind::Codex, "bundle-1".to_string())));
    }

    #[test]
    fn openai_oauth_bundle_can_select_codex_as_its_only_health_target() {
        let providers = ProviderStore {
            providers: vec![
                bundle_provider_with(
                    AppKind::Claude,
                    "openai-oauth",
                    "family.openai_oauth",
                    AppKind::Codex,
                    true,
                ),
                bundle_provider_with(
                    AppKind::Codex,
                    "openai-oauth",
                    "family.openai_oauth",
                    AppKind::Codex,
                    true,
                ),
            ],
            ..Default::default()
        };

        let targets = health_targets(&[], &providers);

        assert_eq!(targets.len(), 1);
        assert!(targets.contains_key(&(AppKind::Codex, "openai-oauth".to_string())));
    }

    #[test]
    fn share_binding_uses_its_own_enabled_apps_not_legacy_test_app() {
        let providers = ProviderStore {
            providers: vec![
                bundle_provider_with(
                    AppKind::Claude,
                    "bundle-1",
                    "family.grok_oauth",
                    AppKind::Claude,
                    true,
                ),
                bundle_provider_with(
                    AppKind::Codex,
                    "bundle-1",
                    "family.grok_oauth",
                    AppKind::Claude,
                    true,
                ),
            ],
            ..Default::default()
        };
        let shares = [share("codex-share", "bundle-1", true, "active")];

        let targets = health_targets(&shares, &providers);

        assert_eq!(targets.len(), 1);
        assert!(targets.contains_key(&(AppKind::Codex, "bundle-1".to_string())));
        assert!(!targets.contains_key(&(AppKind::Claude, "bundle-1".to_string())));
    }

    #[test]
    fn share_subset_suppresses_the_unused_bundle_primary_probe() {
        let providers = ProviderStore {
            providers: vec![
                bundle_provider_with(
                    AppKind::Claude,
                    "bundle-1",
                    "family.grok_oauth",
                    AppKind::Codex,
                    true,
                ),
                bundle_provider_with(
                    AppKind::Codex,
                    "bundle-1",
                    "family.grok_oauth",
                    AppKind::Codex,
                    true,
                ),
            ],
            ..Default::default()
        };
        let mut share = share("claude-only", "bundle-1", true, "active");
        share.app = AppKind::Claude;
        share.bindings.clear();
        let targets = health_targets(&[share], &providers);
        assert_eq!(targets.len(), 1);
        assert!(targets.contains_key(&(AppKind::Claude, "bundle-1".to_string())));
    }

    #[test]
    fn local_slot_reuse_is_exact_and_rejects_other_slots_and_fingerprints() {
        let provider = provider();
        let share = share("share-1", "p1", true, "active");
        let mut result = failed_probe_result(
            &provider,
            "gpt-test".into(),
            "limited".into(),
            "rateLimit",
            Some(429),
            2,
        );
        result.tested_at = 3_610;
        result.response_time_ms = Some(50);
        let mut usage = UsageStore::default();
        usage.logs.push(health_usage_log(
            &share,
            &provider,
            &result,
            SCHEDULED_SOURCE,
            true,
            Some("fp"),
        ));
        let recovered = local_result_for_router_cycle(
            &usage,
            &provider,
            "tokenswitch-router-cycle:utc-3600",
            "fp",
        )
        .unwrap();
        assert!(!recovered.success);
        assert_eq!(recovered.http_status, Some(429));
        assert_eq!(recovered.retry_count, 2);
        assert_eq!(recovered.tested_at, 3_610);
        assert!(local_result_for_router_cycle(
            &usage,
            &provider,
            "tokenswitch-router-cycle:utc-5400",
            "fp"
        )
        .is_none());
        assert!(local_result_for_router_cycle(
            &usage,
            &provider,
            "tokenswitch-router-cycle:utc-3600",
            "changed"
        )
        .is_none());
        usage.logs[0].data_source = Some(CONFIRMATION_SOURCE.into());
        assert!(local_result_for_router_cycle(
            &usage,
            &provider,
            "tokenswitch-router-cycle:utc-3600",
            "fp"
        )
        .is_none());
    }

    #[test]
    fn targets_include_enabled_surface_without_an_active_share() {
        let providers = ProviderStore {
            providers: vec![provider(), provider_with(AppKind::Codex, "p2")],
            ..Default::default()
        };
        let shares = [share("paused", "p1", true, "paused")];
        let targets = health_targets(&shares, &providers);

        assert_eq!(targets.len(), 2);
        let target = targets
            .get(&(AppKind::Codex, "p2".to_string()))
            .expect("enabled Provider Surface should be checked");
        assert!(target.shares.is_empty());
    }

    #[test]
    fn manual_projection_only_targets_active_matching_shares() {
        let shares = [
            share("active", "p1", true, "active"),
            share("paused", "p1", true, "paused"),
            share("disabled", "p1", false, "active"),
            share("other", "p2", true, "active"),
        ];

        let selected = active_shares_for_provider(&shares, AppKind::Codex, "p1");

        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, "active");
    }

    #[test]
    fn projection_excludes_a_bound_but_disabled_share_app() {
        let mut disabled = share("disabled-app", "p1", true, "active");
        disabled.enabled_apps = Some(Default::default());

        assert!(active_shares_for_provider(&[disabled], AppKind::Codex, "p1").is_empty());
    }
}
