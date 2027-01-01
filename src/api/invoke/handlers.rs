use super::super::*;
use std::collections::{BTreeMap, BTreeSet};

use crate::domain::accounts::store::AccountStore;
use crate::domain::providers::runtime::authoritative_managed_account;

use crate::domain::accounts::oauth::{CLAUDE_WEB_PASTE_REDIRECT_URI, XAI_LOOPBACK_REDIRECT_URI};
use crate::domain::sharing::retired_fields::find_retired_share_field;
use crate::domain::sharing::router_contract::{
    GrokMediaPolicy, ShareSettingsPatch, ShareTotalUsageEdit, ShareUserGrant, ShareUserUsageEdit,
    ShareUserUsageEditAction,
};

#[path = "bundle_switch.rs"]
mod bundle_switch;
pub(in crate::api) use bundle_switch::web_bundle_switch;

#[cfg(test)]
#[path = "share_router_preflight_tests.rs"]
mod share_router_preflight_tests;
#[cfg(test)]
#[path = "value_initialization_tests.rs"]
mod value_initialization_tests;

pub(in crate::api) async fn web_provider_health_json(
    state: &ServerState,
    app: AppKind,
    provider_id: &str,
) -> Result<Value, ApiError> {
    let providers = state.providers.read().await;
    let provider = providers
        .providers
        .iter()
        .find(|provider| provider.app == app && provider.provider.id == provider_id)
        .ok_or_else(|| ApiError::not_found("provider not found"))?;
    let accounts = state.accounts.read().await;
    let usage = state.usage.read().await;
    Ok(web_provider_health_value(&web_current_health(
        provider,
        &providers,
        &accounts,
        &usage.provider_health,
    )))
}

pub(in crate::api) async fn web_provider_health_list_json(
    state: &ServerState,
    app: AppKind,
) -> Value {
    let providers = state.providers.read().await;
    let accounts = state.accounts.read().await;
    let usage = state.usage.read().await;
    Value::Array(
        providers
            .providers
            .iter()
            .filter(|provider| provider.app == app)
            .map(|provider| {
                web_provider_health_value(&web_current_health(
                    provider,
                    &providers,
                    &accounts,
                    &usage.provider_health,
                ))
            })
            .collect(),
    )
}

pub(in crate::api) fn web_current_health(
    provider: &StoredProvider,
    providers: &ProviderStore,
    accounts: &AccountStore,
    store: &crate::domain::health::ProviderHealthStore,
) -> crate::domain::health::ProviderHealth {
    use crate::domain::health::ProviderHealthStatus;
    let plan = providers.runtime_plan(provider.app, &provider.provider.id);
    // Only the Web view forgets local preflight failures. The scheduler and
    // share reporting still need the original observation for recovery.
    let recovered = store
        .get(provider.app, &provider.provider.id)
        .is_some_and(|probe| {
            if probe.status != ProviderHealthStatus::Unhealthy || probe.latency_ms.is_some() {
                return false;
            }
            let Some(account) = authoritative_managed_account(provider, accounts) else {
                return false;
            };
            let local = match (
                probe.status_code,
                probe.error_category.as_deref(),
                probe.error_message.as_deref(),
            ) {
                (None, Some("auth"), Some("Please sign in again")) => true,
                // Older probes persisted the local materialize_auth error as a 401.
                (Some(401), Some("tokenswitch_auth_error"), Some(message)) => {
                    message == format!("bound account {} requires login", account.id)
                }
                _ => false,
            };
            local && !requires_reauthorization(account)
        });
    store.web_snapshot_for_plan(provider, plan.as_deref(), recovered)
}

fn web_provider_health_value(health: &crate::domain::health::ProviderHealth) -> Value {
    use crate::domain::health::{probe_failure_reason, ProviderHealthStatus};

    let checked_at = health.checked_at_ms.map(|value| value.to_string());
    let successful = matches!(
        health.status,
        ProviderHealthStatus::Healthy | ProviderHealthStatus::Degraded
    );
    let failed = health.status == ProviderHealthStatus::Unhealthy;
    json!({
        "provider_id": health.provider_id,
        "app_type": health.app.as_str(),
        "status": health.status,
        "probe_support": health.probe_support,
        "available": health.available,
        "is_healthy": successful,
        "consecutive_successes": health.consecutive_successes,
        "consecutive_failures": health.consecutive_failures,
        "confirmation_pending": health.confirmation_pending,
        "last_success_at": successful.then(|| checked_at.clone()).flatten(),
        "last_failure_at": failed.then(|| checked_at.clone()).flatten(),
        "last_error": health.reason,
        "updated_at": checked_at.clone().unwrap_or_else(|| "0".to_string()),
        "checked_at": checked_at,
        "stale_at": health.stale_at_ms.map(|value| value.to_string()),
        "source": health.source,
        "latency_ms": health.probe_latency_ms,
        "model": health.model,
        "status_code": health.last_status_code,
        "error_category": health.error_category,
        "failure_reason": failed.then(|| probe_failure_reason(health.error_category.as_deref(), health.last_status_code)),
    })
}

#[cfg(test)]
mod provider_health_response_tests {
    use super::*;
    use crate::domain::health::{ProviderHealth, ProviderHealthStatus, ProviderProbeSupport};

    fn health(status: ProviderHealthStatus) -> ProviderHealth {
        ProviderHealth {
            provider_id: "p1".to_string(),
            app: AppKind::Codex,
            statistics_available: false,
            requests: 0,
            successes: 0,
            failures: 0,
            success_rate: None,
            avg_latency_ms: None,
            last_status_code: None,
            last_request_at_ms: None,
            healthy: status != ProviderHealthStatus::Unhealthy,
            available: true,
            status,
            probe_support: ProviderProbeSupport::Supported,
            checked_at_ms: None,
            stale_at_ms: None,
            source: None,
            probe_latency_ms: None,
            model: None,
            error_category: None,
            consecutive_successes: 0,
            consecutive_failures: 0,
            confirmation_pending: false,
            reason: None,
        }
    }

    #[test]
    fn failure_reason_is_only_set_for_unhealthy_probes() {
        use ProviderHealthStatus::*;
        for status in [Unknown, Healthy, Degraded, Unhealthy] {
            let mut probe = health(status);
            probe.error_category = Some("rateLimit".into());
            probe.last_status_code = Some(400);
            probe.confirmation_pending = status == Unhealthy;
            let value = web_provider_health_value(&probe);
            assert_eq!(
                value.get("failure_reason"),
                Some(&json!((status == Unhealthy).then_some("rate_limit")))
            );
            assert_eq!(value["error_category"], "rateLimit");
        }
    }

    #[test]
    fn unknown_health_is_not_fabricated_as_normal() {
        let value = web_provider_health_value(&health(ProviderHealthStatus::Unknown));
        assert_eq!(value["status"], "unknown");
        assert_eq!(value["is_healthy"], false);
        assert_eq!(value["available"], true);
        assert_eq!(value["updated_at"], "0");
    }

    #[test]
    fn unsupported_probe_capability_is_explicit() {
        let mut health = health(ProviderHealthStatus::Unknown);
        health.probe_support = ProviderProbeSupport::Unsupported;
        let value = web_provider_health_value(&health);
        assert_eq!(value["probe_support"], "unsupported");
        assert_eq!(value["status"], "unknown");
    }
}

pub(in crate::api) async fn web_resolve_stored_provider(
    state: &ServerState,
    args: &Value,
) -> Result<StoredProvider, ApiError> {
    let app = web_arg_app_type(args)?;
    let provider_id = web_arg_string_any(args, &["providerId", "provider_id"])?;
    resolve_provider_by_key(state, app, &provider_id).await
}

pub(in crate::api) async fn web_provider_health_check_config(
    state: &ServerState,
) -> crate::domain::providers::runtime::ProviderHealthCheckConfig {
    state.config.read().await.provider_health_check.clone()
}

pub(in crate::api) async fn web_proxy_target_provider_ids(
    state: &ServerState,
    app: AppKind,
) -> std::collections::HashSet<String> {
    use std::collections::HashSet;
    state
        .providers
        .read()
        .await
        .providers
        .iter()
        .filter(|provider| {
            provider.app == app
                && crate::domain::providers::bundle::surface_enabled(&provider.provider)
        })
        .map(|provider| provider.provider.id.clone())
        .collect::<HashSet<_>>()
}

pub(in crate::api) fn map_provider_test_to_stream_check_result(
    response: &TestProviderResponse,
    config: &crate::domain::providers::runtime::ProviderHealthCheckConfig,
) -> crate::domain::stream_check::StreamCheckResult {
    use crate::domain::stream_check::{HealthStatus, StreamCheckResult};
    let success = response.network_checked
        && response.network_error.is_none()
        && response
            .network_status_code
            .is_some_and(|status| (200..400).contains(&status))
        && response.network_stream_completed.unwrap_or(true);
    let latency = response
        .network_latency_ms
        .map(|value| value.min(u64::MAX as u128) as u64);
    let status = if !success {
        HealthStatus::Failed
    } else if latency.unwrap_or(0) > config.degraded_threshold_ms() {
        HealthStatus::Degraded
    } else {
        HealthStatus::Operational
    };
    StreamCheckResult {
        status,
        success,
        provider_revision: Some(response.provider_revision),
        message: if success {
            "Check succeeded".to_string()
        } else {
            response
                .network_error
                .clone()
                .unwrap_or_else(|| response.message.clone())
        },
        response_time_ms: latency,
        http_status: response.network_status_code,
        model_used: response
            .actual_model
            .as_ref()
            .unwrap_or(&response.model)
            .clone(),
        configured_model: response.configured_model.clone().or_else(|| {
            response
                .actual_model
                .as_ref()
                .filter(|actual| *actual != &response.model)
                .map(|_| response.model.clone())
        }),
        tested_at: chrono::Utc::now().timestamp(),
        retry_count: 0,
        error_category: provider_test_error_category(response),
        retry_after_seconds: response.retry_after_seconds,
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_creation_tokens: 0,
    }
}

fn provider_test_error_category(response: &TestProviderResponse) -> Option<String> {
    if response.driver_id == "special.opencode_zen" {
        let detail = response
            .network_error
            .as_deref()
            .unwrap_or(&response.message);
        if let Some(label) =
            crate::proxy::opencode_zen::diagnostic_category(detail).and_then(|category| {
                match category {
                    "free_lane_gate" => Some("zenRequestGate"),
                    "region_rejected" => Some("zenRegionRejected"),
                    "front_proxy_refused" => Some("zenFrontProxyRefused"),
                    "local_capacity" => Some("zenLocalCapacity"),
                    "probe_budget" => Some("zenProbeBudget"),
                    "free_usage_limit" => Some("zenFreeUsageLimit"),
                    "free_tier_gate" => Some("zenFreeTierGate"),
                    "local_cooldown" => Some("zenLocalCooldown"),
                    _ => None,
                }
            })
        {
            return Some(label.into());
        }
        // This lane has no per-provider credentials to repair. Preserve
        // upstream access refusals as such in the Router health projection.
        if matches!(response.network_status_code, Some(401 | 403))
            && detail.starts_with("OpenCode Zen upstream ")
        {
            return Some("upstream".into());
        }
    }
    if let Some(failure) = response.invalid_response {
        return Some(failure.code().into());
    }
    if response.network_stream_completed == Some(false)
        && response
            .network_status_code
            .is_some_and(|status| (200..300).contains(&status))
        && matches!(
            response.outcome,
            ProviderOperationOutcome::Success
                | ProviderOperationOutcome::Protocol
                | ProviderOperationOutcome::Upstream
        )
    {
        return Some("streamIncomplete".to_string());
    }
    if response.network_status_code == Some(404) {
        return Some("modelNotFound".to_string());
    }
    let category = match response.outcome {
        ProviderOperationOutcome::Success => return None,
        ProviderOperationOutcome::Unsupported => "unsupported",
        ProviderOperationOutcome::InvalidConfig => "invalidConfig",
        ProviderOperationOutcome::MissingCredential => "missingCredential",
        ProviderOperationOutcome::Auth => "auth",
        ProviderOperationOutcome::RateLimit => "rateLimit",
        ProviderOperationOutcome::Quota => "quotaExceeded",
        ProviderOperationOutcome::Timeout => "timeout",
        ProviderOperationOutcome::Network => "network",
        ProviderOperationOutcome::Upstream => "upstream",
        ProviderOperationOutcome::Protocol => "protocol",
    };
    Some(category.to_string())
}

pub(in crate::api) async fn web_fetch_saved_provider_models(
    state: &ServerState,
    args: &Value,
) -> Result<Value, ApiError> {
    #[derive(Deserialize, serde::Serialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Scope {
        app: AppKind,
        provider_id: String,
        provider_revision: u64,
        runtime_fingerprint: String,
    }
    let scope: Scope = serde_json::from_value(args.clone()).map_err(ApiError::bad_request)?;
    let execution =
        providers::resolve_provider_execution_by_key(state, scope.app, &scope.provider_id).await?;
    // The compiled fingerprint includes the managed account ID and identity
    // generation, or the static credential generation for the SDK key.
    let matches = |plan: &crate::domain::providers::runtime::ProviderRuntimePlan| {
        plan.provider_revision == scope.provider_revision
            && plan.runtime_fingerprint == scope.runtime_fingerprint
    };
    if !matches(&execution.plan) {
        return Err(ApiError::conflict("Saved model discovery binding changed"));
    }
    let mut fetched = providers::fetch_provider_catalog(
        state,
        &execution,
        None,
        providers::CatalogAudience::Management,
    )
    .await
    .map_err(ApiError::provider_operation)?;
    let generic = execution.plan.driver_id.as_str().starts_with("http.")
        && execution.plan.coding_plan.is_none()
        && !matches!(
            execution.plan.upstream_protocol,
            crate::domain::providers::registry::UpstreamProtocol::GeminiNative
                | crate::domain::providers::registry::UpstreamProtocol::Bedrock
        );
    if generic {
        crate::api::models::codex::http::retain_text_models(&execution, &mut fetched.models);
    }
    if !state
        .provider_runtime_plan(scope.app, &scope.provider_id)
        .await
        .is_some_and(|plan| matches(&plan))
    {
        return Err(ApiError::conflict("Saved model discovery binding changed"));
    }
    let models: Vec<_> = fetched
        .models
        .into_iter()
        .map(|m| {
            json!({
                "id":m.id, "upstreamModel":m.upstream_model, "displayName":m.display_name,
                "capabilitiesUnverified":generic && crate::api::models::codex::http::declared_text_support(&m.raw,execution.plan.upstream_protocol).is_none(),
            })
        })
        .collect();
    Ok(
        json!({"scope":scope,"models":models,"source":fetched.source,"stale":fetched.stale,"fetchedAtMs":fetched.fetched_at_ms}),
    )
}

pub(in crate::api) async fn web_fetch_devin_account_models(
    state: &ServerState,
    args: &Value,
) -> Result<Value, ApiError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Request {
        account_id: String,
        auth_identity_generation: u64,
        #[serde(default)]
        force_refresh: bool,
    }
    let input: Request = serde_json::from_value(args.clone()).map_err(ApiError::bad_request)?;
    let runtime = state
        .prepare_devin_account(
            &input.account_id,
            input.auth_identity_generation,
            std::time::Duration::from_secs(15),
            input.force_refresh,
        )
        .await
        .map_err(ApiError::proxy)?;
    if !state.devin_account_is_current(&runtime.version).await {
        return Err(ApiError::conflict("Devin Account binding changed"));
    }
    let catalog = &runtime.catalog;
    state
        .remember_account_catalog(
            ProviderType::DevinOAuth,
            &input.account_id,
            input.auth_identity_generation,
            SupplierDirectory::devin(catalog),
        )
        .await;
    let models: Vec<_> = catalog
        .models()
        .flat_map(|model| {
            model.exact_uids().map(move |(uid, effort)| {
                json!({"id":uid,"displayName":model.label,"effort":effort,
                    "defaultUid":model.uid(None).ok(),"defaultSource":model.default_source()})
            })
        })
        .collect();
    Ok(json!({
        "accountId": input.account_id,
        "authIdentityGeneration": input.auth_identity_generation,
        "models": models,
        "source": catalog.source,
        "stale": catalog.stale(),
        "fetchedAtMs": catalog.observed_at_ms,
    }))
}

pub(in crate::api) async fn web_fetch_buddy_account_models(
    state: &ServerState,
    args: &Value,
) -> Result<Value, ApiError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Request {
        provider_type: ProviderType,
        account_id: String,
        auth_identity_generation: u64,
        #[serde(default)]
        force_refresh: bool,
    }
    let input: Request = serde_json::from_value(args.clone()).map_err(ApiError::bad_request)?;
    if !input.provider_type.is_buddy_oauth() || input.account_id.trim().is_empty() {
        return Err(ApiError::bad_request(
            "Buddy model discovery requires an explicit Buddy OAuth account",
        ));
    }
    let mut recovery_attempted = false;
    let catalog = loop {
        match state
            .prepare_buddy_account_catalog(
                input.provider_type,
                &input.account_id,
                input.auth_identity_generation,
                std::time::Duration::from_secs(15),
                input.force_refresh,
            )
            .await
        {
            Ok(catalog) => break catalog,
            Err(crate::state::CodeBuddyRuntimeError::Upstream {
                rejected: Some(rejected),
                ..
            }) if !recovery_attempted => {
                recovery_attempted = true;
                state
                    .refresh_rejected_buddy_credential(
                        input.provider_type,
                        &input.account_id,
                        input.auth_identity_generation,
                        rejected,
                    )
                    .await
                    .map_err(map_managed_account_refresh_error)?;
            }
            Err(error) => {
                return Err(providers::buddy_management_api_error(
                    error,
                    input.provider_type,
                ))
            }
        }
    };
    state
        .remember_account_catalog(
            input.provider_type,
            &input.account_id,
            input.auth_identity_generation,
            SupplierDirectory::buddy(&catalog),
        )
        .await;
    Ok(json!({
        "providerType": input.provider_type,
        "accountId": input.account_id,
        "authIdentityGeneration": input.auth_identity_generation,
        "models": providers::buddy_catalog_models(input.provider_type, &catalog),
        "catalogExclusions": providers::buddy_catalog_exclusions(&catalog),
        "discovery": catalog.discovery.as_ref(),
        "pricing": &catalog.pricing,
        "source": if input.provider_type == ProviderType::WorkBuddyOAuth { "workbuddy_live_model_catalog" } else { "codebuddy_live_model_catalog" },
        "stale": catalog.stale,
        "fetchedAtMs": catalog.fetched_at_ms,
    }))
}

pub(in crate::api) async fn web_fetch_opencode_zen_models(
    state: &ServerState,
    args: &Value,
) -> Result<Value, ApiError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Request {
        #[serde(default)]
        force_refresh: bool,
    }
    let input: Request = serde_json::from_value(args.clone()).map_err(ApiError::bad_request)?;
    let client = state.http_client().await;
    let catalog = crate::proxy::opencode_zen::refresh_model_catalog(
        &client,
        &state.config_dir,
        input.force_refresh,
    )
    .await
    .map_err(ApiError::bad_gateway)?;
    let stored = state
        .providers
        .read()
        .await
        .providers
        .iter()
        .find(|p| {
            p.provider_type == ProviderType::OpenCodeZen
                && crate::domain::providers::bundle::surface_enabled(&p.provider)
        })
        .cloned();
    if let Some(stored) = stored {
        state
            .remember_supplier_catalog(
                &stored,
                SupplierDirectory::collect(
                    Some(catalog.fetched_at_ms),
                    catalog.stale,
                    catalog
                        .models
                        .iter()
                        .filter(|m| m.selectable)
                        .map(|m| (m.id.as_str(), Some(m.display_name.as_str()), None)),
                ),
            )
            .await;
    }
    serde_json::to_value(catalog.with_observations()).map_err(ApiError::internal)
}

pub(in crate::api) async fn web_fetch_models_for_config(
    state: &ServerState,
    args: &Value,
) -> Result<Value, ApiError> {
    let base_url = web_arg_string_any(args, &["baseUrl", "base_url"])?;
    let api_key = web_arg_string_any(args, &["apiKey", "api_key"])?;
    let models_url = web_optional_string_any(args, &["modelsUrl", "models_url"]);
    let url = models_url.unwrap_or_else(|| format!("{}/models", base_url.trim_end_matches('/')));
    let http_client = state.http_client().await;
    let mut headers = HeaderMap::new();
    headers.insert(
        reqwest::header::AUTHORIZATION,
        reqwest::header::HeaderValue::from_str(&format!("Bearer {api_key}"))
            .map_err(|_| ApiError::bad_request("invalid model discovery credentials"))?,
    );
    let fetched = providers::http_catalog::fetch(
        &http_client,
        url,
        headers,
        std::time::Duration::from_secs(30),
        providers::http_catalog::CatalogWire::Compatible,
        providers::CatalogAudience::Provider,
    )
    .await?;
    let models = fetched
        .models
        .into_iter()
        .map(|model| {
            json!({
                "id": model.id,
                "ownedBy": Value::Null,
                "displayName": model.display_name,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!(models))
}

pub(in crate::api) async fn web_update_share_users(
    state: &ServerState,
    args: &Value,
) -> Result<Share, ApiError> {
    use crate::domain::sharing::router_contract::{ShareGrantManager, ShareUserGrantEdit};
    use crate::domain::sharing::shares::{normalize_verified_email, SharePatchError};

    let raw = args
        .get("edits")
        .filter(|value| {
            value
                .as_object()
                .is_some_and(|edits| (1..=50).contains(&edits.len()))
        })
        .ok_or_else(|| ApiError::bad_request("edits must contain 1 to 50 users"))?;
    let edits: BTreeMap<String, ShareUserGrantEdit> =
        serde_json::from_value(raw.clone()).map_err(ApiError::bad_request)?;
    let id = web_arg_share_id(args)?;
    let market = state.market_identity().await;
    let rented = state.whole_rental(&id).await.is_some();
    {
        let shares = state.shares.read().await;
        let current = shares
            .get(&id)
            .ok_or_else(|| ApiError::not_found("share not found"))?;
        for (email, edit) in &edits {
            let previous = current.user_grants.get(email);
            if market
                .as_ref()
                .is_some_and(|(reserved, _)| reserved.eq_ignore_ascii_case(email.trim()))
                || previous.is_some_and(|g| g.role.starts_with("token_market"))
            {
                return Err(ApiError::conflict("TOKEN_MARKET_LISTING_REQUIRED"));
            }
            if normalize_verified_email(email).map_err(map_share_patch_error)? != *email {
                return Err(ApiError::bad_request(
                    "edits keys must be normalized emails",
                ));
            }
            if current
                .owner_email
                .as_deref()
                .is_some_and(|owner| owner.eq_ignore_ascii_case(email))
                || previous
                    .is_some_and(|g| g.role == "owner" || g.manager == ShareGrantManager::Owner)
            {
                return Err(ApiError::bad_request(
                    "share owner cannot also be a ShareTo user",
                ));
            }
            if previous
                .is_some_and(|g| g.active && g.manager == ShareGrantManager::RouterShareMarket)
            {
                return Err(map_share_patch_error(
                    SharePatchError::ManagedGrantReadOnly(email.clone()),
                ));
            }
            if let Some(policy) = &edit.policy {
                // Conversions, media consent and rental terms require their own flows.
                if rented
                    || policy.daily_quota
                    || policy.value_quota.is_some()
                    || policy.allowed_operations.is_some()
                    || !policy.allowed_apps.is_empty()
                    || previous.is_some_and(|g| {
                        g.policy.value_quota.is_some()
                            || g.pending_value_quota.is_some()
                            || g.policy.allowed_operations.is_some()
                            || !g.policy.allowed_apps.is_empty()
                    })
                {
                    return Err(ApiError::conflict("Use the Share editor for this policy"));
                }
            }
        }
        // Normalization of an unchanged enforced policy can cancel a distinct
        // scheduled USD policy. Never silently drop another user's schedule.
        if current.user_grants.iter().any(|(email, grant)| {
            grant.active && grant.pending_value_quota.is_some() && !edits.contains_key(email)
        }) {
            return Err(ApiError::conflict("Share has a scheduled quota change"));
        }
    }
    // The shared settings transaction checks accountResetV1 before refreshing
    // quotas, stages media permissions and rechecks each revision at commit.
    web_patch_share_settings(
        state,
        args,
        ShareSettingsPatch {
            user_grant_edits: Some(edits),
            ..Default::default()
        },
    )
    .await
}

pub(in crate::api) async fn web_patch_share_settings(
    state: &ServerState,
    args: &Value,
    mut patch: ShareSettingsPatch,
) -> Result<Share, ApiError> {
    let share_id = web_arg_share_id(args)?;
    if patch
        .edit_context
        .as_ref()
        .is_some_and(|ctx| ctx.token_market_email.is_some() || !ctx.market_targets.is_empty())
    {
        return Err(ApiError::conflict("TOKEN_MARKET_LISTING_REQUIRED"));
    }
    let edits_users = patch.user_grant_edits.is_some();
    let has_value_initializations =
        patch.user_value_usage_initializations.is_some() || patch.user_quota_conversions.is_some();
    let reference_guard = if patch.free_access.is_some() {
        Some(state.lock_reference_mutations().await)
    } else {
        None
    };
    let previous = state
        .shares
        .read()
        .await
        .get(&share_id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("share not found"))?;
    // Base the public-access decision and the commit on the same revision,
    // including when the Share was already public during preflight.
    if patch.free_access == Some(true) && patch.edit_context.is_none() {
        patch.edit_context = Some(
            crate::domain::sharing::router_contract::ShareSettingsEditContext {
                operation_id: uuid::Uuid::new_v4().to_string(),
                expected_config_revision: previous.config_revision,
                actor: None,
                requires_configured_support: None,
                token_market_email: None,
                market_web_search: None,
                market_targets: vec![],
            },
        );
    }
    // A settings patch keeps its current subdomain.
    let staged = if patch.free_access == Some(true) && !previous.free_access {
        stage_share_settings_patch(state, &previous, patch.clone()).await
    } else {
        previous.clone()
    };
    let config = state.config_snapshot().await;
    let consent =
        preflight_share_save_with_router(state, &config, Some(&previous), &staged).await?;
    let share = commit_share_save(state, [consent], async {
        match state
            .apply_share_settings_patch_immediate(&share_id, patch)
            .await
        {
            Ok(Ok(share)) => Ok(share),
            Ok(Err(error)) => Err(map_share_patch_error(error)),
            // Capability staging can return the same domain conflict wrapped in anyhow.
            Err(error) if edits_users => Err(match error
                .downcast::<crate::domain::sharing::shares::SharePatchError>(
            ) {
                Ok(error) => map_share_patch_error(error),
                Err(error) => ApiError::value_quota(error),
            }),
            Err(error) => Err(if has_value_initializations {
                ApiError::value_usage_edit(error)
            } else {
                ApiError::internal(error)
            }),
        }
    })
    .await?;
    drop(reference_guard);
    spawn_share_upsert_sync(state.clone(), share.clone());
    emit_share_event(state, "share.changed", &share, "settings_patched");
    Ok(share)
}

/// The Share as a settings patch would leave it, without saving anything. A
/// patch the dry run cannot apply falls back to the current Share with the
/// requested access, which is all the Router checks before the real commit.
async fn stage_share_settings_patch(
    state: &ServerState,
    previous: &Share,
    patch: ShareSettingsPatch,
) -> Share {
    let mut candidate = state.shares.read().await.clone();
    let share_id = previous.id.clone();
    let applied_at_ms = crate::infra::time::now_ms() as i64;
    let free_access = patch.free_access;
    let staged = state
        .query_usage(move |usage| {
            Ok(candidate
                .apply_settings_patch_with_usage(&share_id, patch, usage, applied_at_ms)
                .ok())
        })
        .await
        .ok()
        .flatten();
    staged.unwrap_or_else(|| {
        let mut staged = previous.clone();
        if let Some(free_access) = free_access {
            staged.free_access = free_access;
        }
        staged
    })
}

/// Stable codes for a Share save the Router refused, or could not confirm,
/// before anything was written locally.
const SHARE_FREE_ACCESS_MARKET_CONFLICT: &str =
    crate::clients::router::client::RouterCodedRejection::SHARE_FREE_ACCESS_MARKET_CONFLICT;
const SHARE_FREE_ACCESS_ROUTER_UNAVAILABLE: &str = "SHARE_FREE_ACCESS_ROUTER_UNAVAILABLE";

/// The reservations that protect a local Share write until its descriptor
/// reaches the Router. A failed commit releases the exact holds it acquired.
#[must_use = "commit the Share save with commit_share_save"]
pub(in crate::api) struct RouterSaveConsent {
    share_id: String,
    router: Option<ServerConfig>,
    free_access: Option<crate::clients::router::client::ShareSaveIntent>,
    subdomain: Option<crate::clients::router::client::ShareSaveIntent>,
}

impl RouterSaveConsent {
    fn for_share(share_id: &str) -> Self {
        Self {
            share_id: share_id.to_owned(),
            router: None,
            free_access: None,
            subdomain: None,
        }
    }

    pub(in crate::api) fn reserved_changes(&self) -> bool {
        self.free_access.is_some() || self.subdomain.is_some()
    }

    pub(in crate::api) fn router_share(
        &self,
    ) -> Option<&crate::clients::router::client::ShareSaveIntentCurrentShare> {
        self.free_access.as_ref()?.current_share.as_ref()
    }

    fn intents(
        &self,
    ) -> impl Iterator<
        Item = (
            crate::clients::router::client::ShareSaveIntentKind,
            &crate::clients::router::client::ShareSaveIntent,
        ),
    > {
        use crate::clients::router::client::ShareSaveIntentKind;
        self.free_access
            .iter()
            .map(|intent| (ShareSaveIntentKind::FreeAccess, intent))
            .chain(
                self.subdomain
                    .iter()
                    .map(|intent| (ShareSaveIntentKind::Subdomain, intent)),
            )
    }
}

/// Reserve a public access change and/or host rename without publishing them.
pub(in crate::api) async fn preflight_share_save_with_router(
    state: &ServerState,
    config: &ServerConfig,
    previous: Option<&Share>,
    staged: &Share,
) -> Result<RouterSaveConsent, ApiError> {
    let mut consent = RouterSaveConsent::for_share(&staged.id);
    let Some(previous) = previous else {
        return Ok(consent);
    };
    if !previous.free_access && staged.free_access {
        consent = preflight_share_free_access(state, config, &staged.id).await?;
    }
    if previous.tunnel_subdomain != staged.tunnel_subdomain
        && config.has_registered_router_identity()
    {
        let subdomain = staged
            .tunnel_subdomain
            .clone()
            .unwrap_or_else(|| staged.id.replace('_', "-"));
        match preflight_share_subdomain(state, config, &staged.id, &subdomain).await {
            Ok(intent) => {
                consent.router = Some(config.clone());
                consent.subdomain = Some(intent);
            }
            Err(error) => {
                cancel_share_save_intents(state, &consent, false).await;
                return Err(error);
            }
        }
    }
    Ok(consent)
}

pub(in crate::api) async fn preflight_share_free_access(
    state: &ServerState,
    config: &ServerConfig,
    share_id: &str,
) -> Result<RouterSaveConsent, ApiError> {
    if !config.has_registered_router_identity() {
        return Err(free_access_router_unavailable(
            "router installation is not registered",
        ));
    }
    if !state.router_supports_share_free_access_intent().await {
        return Err(free_access_router_unavailable(
            "the Router has not announced shareFreeAccessIntentV1",
        ));
    }
    let http_client = state.http_client().await;
    match crate::clients::router::client::reserve_share_free_access(&http_client, config, share_id)
        .await
    {
        Ok(intent) => {
            let mut consent = RouterSaveConsent::for_share(share_id);
            consent.router = Some(config.clone());
            consent.free_access = Some(intent);
            Ok(consent)
        }
        Err(error) => Err(
            match error
                .downcast_ref::<crate::clients::router::client::RouterCodedRejection>()
                .filter(|rejection| rejection.is_free_access_market_conflict())
            {
                Some(rejection) => free_access_market_conflict(rejection),
                None => free_access_router_unavailable(error),
            },
        ),
    }
}

async fn preflight_share_subdomain(
    state: &ServerState,
    config: &ServerConfig,
    share_id: &str,
    subdomain: &str,
) -> Result<crate::clients::router::client::ShareSaveIntent, ApiError> {
    if !state.router_supports_share_subdomain_intent().await {
        return Err(ApiError::service_unavailable_code(
            "SHARE_SUBDOMAIN_ROUTER_UNAVAILABLE",
            "The Router must announce shareSubdomainIntentV1 before reserving a Share address.",
        ));
    }
    let http = state.http_client().await;
    crate::clients::router::client::reserve_share_subdomain(&http, config, share_id, subdomain)
        .await
        .map_err(share_subdomain_preflight_error)
}

fn share_subdomain_preflight_error(error: anyhow::Error) -> ApiError {
    const HAS_TENANTS: &str = "SHARE_SUBDOMAIN_HAS_TENANTS";
    let Some(rejection) = error
        .downcast_ref::<crate::clients::router::client::RouterCodedRejection>()
        .filter(|rejection| rejection.status == 409)
    else {
        return ApiError::bad_gateway(error.to_string());
    };
    if rejection.code != HAS_TENANTS {
        return ApiError::conflict_code("SHARE_SUBDOMAIN_CONFLICT", error.to_string());
    }
    ApiError::conflict_code(HAS_TENANTS, &rejection.message).with_details(rejection.details.clone())
}

async fn cancel_share_save_intents(
    state: &ServerState,
    consent: &RouterSaveConsent,
    keep_subdomain: bool,
) {
    use crate::clients::router::client::ShareSaveIntentKind;
    let Some(config) = &consent.router else {
        return;
    };
    let http = state.http_client().await;
    for (kind, intent) in consent.intents() {
        if keep_subdomain && matches!(kind, ShareSaveIntentKind::Subdomain) {
            continue;
        }
        if let Err(error) = crate::clients::router::client::cancel_share_save_intent(
            &http,
            config,
            kind,
            &consent.share_id,
            &intent.intent_id,
        )
        .await
        {
            tracing::warn!(
                share_id = %consent.share_id,
                intent_id = %intent.intent_id,
                %error,
                "Router Share save intent cancellation will fall back to expiration"
            );
        }
    }
}

pub(in crate::api) async fn commit_share_save<T>(
    state: &ServerState,
    consents: impl IntoIterator<Item = RouterSaveConsent>,
    commit: impl std::future::Future<Output = Result<T, ApiError>>,
) -> Result<T, ApiError> {
    let consents = consents.into_iter().collect::<Vec<_>>();
    let now = chrono::Utc::now();
    let current = state.config_snapshot().await;
    let result = if consents.iter().any(|consent| {
        consent
            .intents()
            .any(|(_, intent)| intent.expires_at <= now)
            || consent.router.as_ref().is_some_and(|target| {
                target.router_api_base() != current.router_api_base()
                    || target.registered_router_identity() != current.registered_router_identity()
                    || target.share_client_subdomain() != current.share_client_subdomain()
            })
    }) {
        Err(ApiError::service_unavailable_code(
            "SHARE_SAVE_INTENT_EXPIRED",
            "The Router reservation expired or the Router settings changed. Save the Share again.",
        ))
    } else {
        commit.await
    };
    for consent in consents {
        if result.is_err() {
            cancel_share_save_intents(state, &consent, false).await;
        } else if consent.free_access.is_some()
            && !state
                .shares
                .read()
                .await
                .get(&consent.share_id)
                .is_some_and(|share| share.free_access)
        {
            cancel_share_save_intents(state, &consent, true).await;
        }
    }
    result
}

fn free_access_market_conflict(
    rejection: &crate::clients::router::client::RouterCodedRejection,
) -> ApiError {
    let mut error = ApiError::conflict_code(
        SHARE_FREE_ACCESS_MARKET_CONFLICT,
        "This Share still has a Share Market listing or rental on the Router, so it cannot become public free. Stop the listing and wait for the rentals to end first.",
    );
    error.retryable = Some(false);
    if !rejection.details.is_null() {
        error.details = Some(Box::new(rejection.details.clone()));
    }
    error
}

fn free_access_router_unavailable(reason: impl std::fmt::Display) -> ApiError {
    let mut error = ApiError::service_unavailable_code(
        SHARE_FREE_ACCESS_ROUTER_UNAVAILABLE,
        format!(
            "The Router could not confirm that this Share has no Share Market listing or rental, so public free access was not saved: {reason}"
        ),
    );
    error.retry_after_seconds = None;
    error
}

/// Where the saved Share stands on the Router, returned with every Share save
/// so the editor does not have to guess from revisions or error text.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct RouterSyncReport {
    /// `synced`, `pending`, `rejected` or `local_only`.
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl RouterSyncReport {
    pub(in crate::api) const SYNCED: &'static str = "synced";
    pub(in crate::api) const PENDING: &'static str = "pending";
    pub(in crate::api) const REJECTED: &'static str = "rejected";
    pub(in crate::api) const LOCAL_ONLY: &'static str = "local_only";

    fn new(status: &'static str) -> Self {
        Self {
            status,
            code: None,
            message: None,
        }
    }
}

/// Pushes a just-saved Share to the Router and reports the outcome. A coded
/// Router 4xx is `rejected`; anything else that leaves the Share unsynced is
/// `pending` and keeps retrying in the background.
pub(in crate::api) async fn sync_saved_share_to_router(
    state: &ServerState,
    share: &Share,
    filter_reserved: bool,
) -> RouterSyncReport {
    if !state
        .config_snapshot()
        .await
        .has_registered_router_identity()
    {
        return RouterSyncReport::new(RouterSyncReport::LOCAL_ONLY);
    }
    let result = Box::pin(crate::state::sync_share_after_save(
        state,
        &share.id,
        filter_reserved,
    ))
    .await;
    let error = match result {
        Ok(()) => None,
        Err(error) => {
            if let Some(rejection) =
                error.downcast_ref::<crate::clients::router::client::RouterCodedRejection>()
            {
                if rejection.is_free_access_market_conflict() {
                    return report_free_access_market_conflict(state, &share.id, rejection).await;
                }
                return RouterSyncReport {
                    status: RouterSyncReport::REJECTED,
                    code: Some(rejection.code.clone()),
                    message: Some(rejection.message.clone()).filter(|m| !m.is_empty()),
                };
            }
            tracing::warn!(
                share_id = %share.id,
                %error,
                "Share was saved locally; Router sync remains pending"
            );
            Some(error.to_string())
        }
    };
    let mut report = stored_router_sync_report(state, &share.id).await;
    if report.status == RouterSyncReport::PENDING && report.message.is_none() {
        report.message = error;
    }
    report
}

/// The Router refused the saved Share's public free descriptor because the
/// Share still has a Share Market listing or rental. Publish the private
/// revision when the sync path successfully withdrew public access.
async fn report_free_access_market_conflict(
    state: &ServerState,
    share_id: &str,
    rejection: &crate::clients::router::client::RouterCodedRejection,
) -> RouterSyncReport {
    let is_private = async || {
        state
            .shares
            .read()
            .await
            .get(share_id)
            .is_some_and(|share| !share.free_access)
    };
    if is_private().await {
        if let Err(error) = Box::pin(crate::state::sync_share_to_router_with_runtime_refresh(
            state, share_id,
        ))
        .await
        {
            tracing::warn!(
                share_id,
                %error,
                "Share with public free access withdrawn is waiting for its Router sync"
            );
        }
    }
    let detail = Some(rejection.message.trim())
        .filter(|message| !message.is_empty())
        .map(|message| format!(" Router: {message}"))
        .unwrap_or_default();
    let outcome = if is_private().await {
        "Public free access is off locally."
    } else {
        "The local Share has not been returned to private access."
    };
    RouterSyncReport {
        status: RouterSyncReport::REJECTED,
        code: Some(rejection.code.clone()),
        message: Some(format!(
            "The Router refused public free access because this Share still has a Share Market listing or rental. {outcome}{detail}"
        )),
    }
}

/// The Router sync state recorded on the stored Share.
pub(in crate::api) async fn stored_router_sync_report(
    state: &ServerState,
    share_id: &str,
) -> RouterSyncReport {
    let config = state.config_snapshot().await;
    let shares = state.shares.read().await;
    share_sync_snapshot(&config, shares.get(share_id))
}

fn share_sync_snapshot(config: &ServerConfig, share: Option<&Share>) -> RouterSyncReport {
    if !config.has_registered_router_identity() {
        return RouterSyncReport::new(RouterSyncReport::LOCAL_ONLY);
    }
    let Some(share) = share else {
        return RouterSyncReport::new(RouterSyncReport::PENDING);
    };
    if let Some(code) = share.router_recovery_code() {
        return RouterSyncReport {
            status: RouterSyncReport::REJECTED,
            code: Some(code.to_owned()),
            message: None,
        };
    }
    if share.router_last_sync_error.is_none()
        && share.router_synced_revision >= share.config_revision
    {
        return RouterSyncReport::new(RouterSyncReport::SYNCED);
    }
    RouterSyncReport {
        status: RouterSyncReport::PENDING,
        code: None,
        message: share.router_last_sync_error.clone(),
    }
}

pub(in crate::api) async fn web_provider_quota(
    state: &ServerState,
    headers: &HeaderMap,
    args: &Value,
    provider_type: ProviderType,
) -> Result<Value, ApiError> {
    let account_id = web_optional_string_any(args, &["accountId", "account_id"]);
    let account_id = match account_id {
        Some(account_id) => account_id,
        None => {
            let accounts = state.accounts.read().await;
            let account = if provider_type == ProviderType::CodexOAuth {
                accounts.active_codex_oauth_account()
            } else {
                accounts.find_for_provider(provider_type, None)
            };
            let Some(account) = account else {
                return Ok(subscription_quota_not_found(managed_auth_provider_label(
                    provider_type,
                )));
            };
            account.id.clone()
        }
    };
    let account = state
        .find_account_by_id(&account_id)
        .await
        .ok_or_else(|| ApiError::not_found("account not found"))?;
    ensure_provider_quota_account_type(&account, provider_type)?;
    let response = account_quota(
        State(state.clone()),
        headers.clone(),
        Path(account_id.clone()),
        Query(AccountQuotaQuery {
            refresh: Some(false),
            force: None,
        }),
    )
    .await?
    .0;
    let Some(account) = state.find_account_by_id(&account_id).await else {
        return Ok(Value::Null);
    };
    Ok(subscription_quota_from_response(
        &account,
        &response,
        managed_auth_provider_label(provider_type),
    ))
}

fn ensure_provider_quota_account_type(
    account: &Account,
    expected_provider_type: ProviderType,
) -> Result<(), ApiError> {
    if account.provider_type == expected_provider_type {
        return Ok(());
    }
    Err(ApiError::bad_request(format!(
        "account does not belong to {}",
        managed_auth_provider_label(expected_provider_type)
    )))
}

pub(in crate::api) async fn web_cached_oauth_quota(
    state: &ServerState,
    headers: &HeaderMap,
    args: &Value,
    refresh: bool,
    force: Option<bool>,
) -> Result<Value, ApiError> {
    require_session(state, headers).await?;
    let expected_provider_type = web_optional_auth_provider_type(args)?;
    if refresh {
        if let Some((_, reason)) = expected_provider_type.and_then(ProviderType::retirement) {
            return Err(ApiError::new(StatusCode::GONE, reason));
        }
    }
    let account_id = web_resolve_account_id(state, args).await?;
    let Some(account_id) = account_id else {
        return Ok(Value::Null);
    };
    let expected_auth_identity_generation = web_optional_u64(
        args,
        &["authIdentityGeneration", "auth_identity_generation"],
    );
    let account = state
        .find_account_by_id(&account_id)
        .await
        .ok_or_else(|| ApiError::not_found("account not found"))?;
    if let Some(expected_provider_type) = expected_provider_type {
        if account.provider_type != expected_provider_type {
            return Err(ApiError::bad_request(format!(
                "account does not belong to {}",
                managed_auth_provider_label(expected_provider_type)
            )));
        }
    }
    if expected_auth_identity_generation
        .is_some_and(|expected| account.auth_identity_generation != expected)
    {
        return Err(ApiError::conflict(
            "OAuth account identity changed; reload the Provider binding",
        ));
    }
    let auth_provider = expected_provider_type
        .map(|provider_type| managed_auth_provider_label(provider_type).to_string())
        .or_else(|| web_optional_string_any(args, &["authProvider", "auth_provider"]))
        .unwrap_or_else(|| "unknown".to_string());
    let provider_id = web_optional_string_any(args, &["providerId", "provider_id"]);
    let app_type = web_optional_string_any(args, &["appType", "app_type", "app"]);
    let response = account_quota(
        State(state.clone()),
        headers.clone(),
        Path(account_id.clone()),
        Query(AccountQuotaQuery {
            refresh: Some(refresh),
            force,
        }),
    )
    .await?
    .0;
    let Some(account) = state.find_account_by_id(&account_id).await else {
        return Ok(Value::Null);
    };
    if expected_auth_identity_generation
        .is_some_and(|expected| account.auth_identity_generation != expected)
    {
        return Err(ApiError::conflict(
            "OAuth account identity changed while quota was loading",
        ));
    }
    Ok(cached_oauth_quota_from_response(
        &auth_provider,
        &account,
        &response,
        provider_id.as_deref(),
        app_type.as_deref(),
        if refresh { "refresh" } else { "cache" },
    ))
}

pub(in crate::api) async fn web_subscription_quota(
    state: &ServerState,
    headers: &HeaderMap,
    tool: &str,
    force: bool,
) -> Result<Value, ApiError> {
    let Some(provider_type) = subscription_tool_provider_type(tool) else {
        return Err(ApiError::bad_request(format!(
            "unsupported subscription quota tool: {tool}"
        )));
    };
    let account_id = {
        let accounts = state.accounts.read().await;
        managed_auth_default_account_id(&accounts, provider_type).map(str::to_string)
    };
    let Some(account_id) = account_id else {
        return Ok(subscription_quota_not_found(tool));
    };
    let response = account_quota(
        State(state.clone()),
        headers.clone(),
        Path(account_id.clone()),
        Query(AccountQuotaQuery {
            refresh: Some(true),
            force: Some(force),
        }),
    )
    .await?
    .0;
    let Some(account) = state.find_account_by_id(&account_id).await else {
        return Ok(subscription_quota_not_found(tool));
    };
    Ok(subscription_quota_from_response(&account, &response, tool))
}

pub(in crate::api) async fn web_resolve_account_id(
    state: &ServerState,
    args: &Value,
) -> Result<Option<String>, ApiError> {
    if let Some(account_id) = web_optional_string_any(args, &["accountId", "account_id", "id"]) {
        return Ok(Some(account_id));
    }

    let provider_id = web_optional_string_any(args, &["providerId", "provider_id"]);
    let app = web_optional_string_any(args, &["appType", "app", "app_type"])
        .map(|app| parse_app_kind(&app))
        .transpose()?;
    if let (Some(app), Some(provider_id)) = (app, provider_id.as_deref()) {
        let provider = {
            let providers = state.providers.read().await;
            providers
                .providers
                .iter()
                .find(|provider| provider.app == app && provider.provider.id == provider_id)
                .cloned()
        };
        if let Some(provider) = provider {
            let accounts = state.accounts.read().await;
            return Ok(authoritative_managed_account(&provider, &accounts)
                .map(|account| account.id.clone()));
        }
    }

    let provider_type = web_optional_auth_provider_type(args)?;
    if let Some(provider_type) = provider_type {
        let accounts = state.accounts.read().await;
        let account = if provider_type == ProviderType::CodexOAuth {
            accounts.active_codex_oauth_account()
        } else {
            accounts.find_for_provider(provider_type, None)
        };
        return Ok(account.map(|account| account.id.clone()));
    }

    Ok(None)
}

pub(in crate::api) async fn web_share_upsert_input(
    state: &ServerState,
    args: &Value,
) -> Result<UpsertShareInput, ApiError> {
    let value = web_payload(args, &["params", "input", "share"]);
    reject_retired_share_input_fields(value)?;
    if let Ok(input) = serde_json::from_value::<UpsertShareInput>(value.clone()) {
        return Ok(input);
    }

    let bindings_value = value.get("bindings").ok_or_else(|| {
        ApiError::bad_request("share params.bindings or app/providerId is required")
    })?;
    let binding_map = serde_json::from_value::<BTreeMap<String, String>>(bindings_value.clone())
        .map_err(ApiError::bad_request)?;
    if binding_map.is_empty() || binding_map.len() > 3 {
        return Err(ApiError::bad_request(
            "share must have between one and three bindings",
        ));
    }
    let app_name = web_optional_string_any(value, &["appType", "app", "app_type"])
        .or_else(|| binding_map.keys().next().cloned())
        .ok_or_else(|| ApiError::bad_request("share app is required"))?;
    let app = parse_app_kind(&app_name)?;
    let provider_id = binding_map
        .get(app.as_str())
        .cloned()
        .or_else(|| web_optional_string_any(value, &["providerId", "provider_id"]))
        .ok_or_else(|| ApiError::bad_request("share providerId is required"))?;
    let provider_id = provider_id.trim().to_string();
    if provider_id.is_empty() {
        return Err(ApiError::bad_request("share providerId is required"));
    }
    let provider_type = web_provider_type_for_binding(state, app, &provider_id).await?;
    let mut bindings = Vec::with_capacity(binding_map.len());
    for (binding_app, binding_provider_id) in binding_map {
        let binding_app = parse_app_kind(&binding_app)?;
        let binding_provider_id = binding_provider_id.trim().to_string();
        if binding_provider_id.is_empty() {
            return Err(ApiError::bad_request("share providerId is required"));
        }
        let binding_provider_type =
            web_provider_type_for_binding(state, binding_app, &binding_provider_id).await?;
        bindings.push(ShareBinding {
            app: binding_app,
            provider_id: binding_provider_id,
            provider_type: binding_provider_type,
        });
    }
    let expires_at = web_optional_i64(value, &["expiresAt", "expires_at"]).or_else(|| {
        web_optional_i64(value, &["expiresInSecs", "expires_in_secs"]).and_then(|seconds| {
            (seconds > 0).then(|| (now_ms() as i64).saturating_add(seconds.saturating_mul(1000)))
        })
    });

    let user_grants =
        web_optional_deserialize::<BTreeMap<String, ShareUserGrant>>(value, "userGrants")?
            .unwrap_or_default();
    Ok(UpsertShareInput {
        id: web_optional_string_any(value, &["id", "shareId", "share_id"]),
        owner_email: web_optional_string_any(value, &["ownerEmail", "owner_email"]),
        app,
        provider_id,
        provider_type,
        display_name: web_optional_string_any(value, &["displayName", "name"]),
        enabled: web_optional_bool(value, &["enabled"]),
        status: web_optional_string_any(value, &["status"]),
        subscription_level: None,
        account_email: None,
        quota_percent: None,
        tunnel_subdomain: web_optional_string_any(value, &["tunnelSubdomain", "subdomain"]),
        token_limit: web_optional_u64(value, &["tokenLimit", "token_limit"]),
        parallel_limit: web_optional_u32(value, &["parallelLimit", "parallel_limit"]),
        expires_at,
        free_access: web_share_free_access(value)?,
        allow_personal_credits: web_optional_bool(
            value,
            &["allowPersonalCredits", "allow_personal_credits"],
        ),
        auto_consume_banked_reset: web_optional_bool(
            value,
            &["autoConsumeBankedReset", "auto_consume_banked_reset"],
        ),
        banked_reset_expiry_lead_minutes: web_optional_u32(
            value,
            &[
                "bankedResetExpiryLeadMinutes",
                "banked_reset_expiry_lead_minutes",
            ],
        ),
        previous_response_cache_enabled: web_optional_bool(
            value,
            &[
                "previousResponseCacheEnabled",
                "previous_response_cache_enabled",
            ],
        ),
        grok_media_policy: web_optional_deserialize(value, "grokMediaPolicy")?,
        auto_start: web_optional_bool(value, &["autoStart", "auto_start"]),
        description: web_optional_string_any(value, &["description"]),
        enabled_apps: None,
        bindings,
        runtime_snapshot: None,
        user_grants,
    })
}

pub(in crate::api) async fn web_update_share_owner_email(
    state: &ServerState,
    headers: &HeaderMap,
    args: &Value,
) -> Result<Share, ApiError> {
    require_session(state, headers).await?;
    let value = web_payload(args, &["params", "input"]);
    let share_id = web_arg_string_any(value, &["shareId", "share_id", "id"])?;
    let owner_email = web_arg_string_any(value, &["ownerEmail", "owner_email"])?;
    web_require_client_owner_target(state, &owner_email).await?;
    state
        .shares
        .read()
        .await
        .get(&share_id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("share not found"))
}

pub(in crate::api) async fn web_transfer_share_owner(
    state: &ServerState,
    headers: &HeaderMap,
    args: &Value,
) -> Result<Share, ApiError> {
    require_session(state, headers).await?;
    let value = web_payload(args, &["params", "input"]);
    let share_id = web_arg_string_any(value, &["shareId", "share_id", "id"])?;
    let target_email = web_arg_string_any(value, &["targetEmail", "target_email"])?;
    web_require_client_owner_target(state, &target_email).await?;
    state
        .shares
        .read()
        .await
        .get(&share_id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("share not found"))
}

async fn web_require_client_owner_target(
    state: &ServerState,
    target: &str,
) -> Result<String, ApiError> {
    let target =
        crate::domain::settings::config::normalize_email(target).map_err(ApiError::bad_request)?;
    let owner = state
        .config
        .read()
        .await
        .owner
        .email
        .clone()
        .ok_or_else(|| ApiError::conflict("client owner email is not configured"))?;
    if !owner.eq_ignore_ascii_case(&target) {
        return Err(ApiError::conflict(
            "share owner is managed by the client owner",
        ));
    }
    Ok(owner)
}

pub(in crate::api) async fn web_email_auth_request_code(
    state: &ServerState,
    args: &Value,
) -> Result<crate::clients::router::email_auth::EmailCodeRequestResponse, ApiError> {
    let router_domain = web_optional_string_any(args, &["routerDomain", "router_domain"]);
    let email = web_arg_string_any(args, &["email"])?;
    let config = ensure_email_router_config(state).await?;
    ensure_router_domain_matches(&config, router_domain.as_deref())?;
    let email = require_configured_owner_email(&config, &email)?;
    let http_client = state.http_client().await;
    crate::clients::router::email_auth::request_code(&http_client, &config, &email)
        .await
        .map_err(map_email_auth_error)
}

pub(in crate::api) async fn web_email_auth_verify_code(
    state: &ServerState,
    args: &Value,
) -> Result<crate::clients::router::email_auth::EmailAuthStatus, ApiError> {
    let router_domain = web_optional_string_any(args, &["routerDomain", "router_domain"]);
    let email = web_arg_string_any(args, &["email"])?;
    let code = web_arg_string_any(args, &["code"])?;
    let config = ensure_email_router_config(state).await?;
    ensure_router_domain_matches(&config, router_domain.as_deref())?;
    let email = require_configured_owner_email(&config, &email)?;
    let http_client = state.http_client().await;
    let router_session = crate::clients::router::email_auth::verify_client_web_code(
        &http_client,
        &config,
        &email,
        &code,
    )
    .await
    .map_err(map_email_auth_error)?;
    bind_verified_email_session(state, &config, &email, &router_session).await
}

pub(in crate::api) async fn web_email_auth_request_owner_change_code(
    state: &ServerState,
    args: &Value,
) -> Result<crate::clients::router::email_auth::EmailCodeRequestResponse, ApiError> {
    let config = ensure_email_router_config(state).await?;
    let email = web_arg_string_any(args, &["newEmail", "new_email"])?;
    crate::clients::router::email_auth::request_code(&state.http_client().await, &config, &email)
        .await
        .map_err(map_email_auth_error)
}

pub(in crate::api) async fn web_email_auth_change_owner_email(
    state: &ServerState,
    args: &Value,
) -> Result<crate::clients::router::email_auth::EmailAuthStatus, ApiError> {
    let router_domain = web_optional_string_any(args, &["routerDomain", "router_domain"]);
    let current_email = web_arg_string_any(args, &["currentEmail", "current_email"])?;
    let new_email = web_arg_string_any(args, &["newEmail", "new_email"])?;
    let config = ensure_email_router_config(state).await?;
    ensure_router_domain_matches(&config, router_domain.as_deref())?;
    let (current_email, new_email) =
        ensure_owner_change_allowed(&config, &current_email, &new_email)?;
    let http_client = state.http_client().await;
    let code = web_arg_string_any(args, &["code"])?;
    if code.len() != 6 || !code.bytes().all(|v| v.is_ascii_digit()) {
        return Err(ApiError::bad_request(
            "Enter the new owner's verification code",
        ));
    }
    let remote = crate::clients::router::email_auth::change_owner_email_at_installation(
        &http_client,
        &config,
        &current_email,
        &new_email,
        &code,
    )
    .await
    .map_err(crate::api::error::map_owner_change_error)?;
    if !remote.ok
        || !remote.old_email.eq_ignore_ascii_case(&current_email)
        || !remote.new_email.eq_ignore_ascii_case(&new_email)
    {
        return Err(ApiError::bad_gateway(
            "router accepted owner change but returned mismatched owner emails",
        ));
    }

    let mut next_config = config.clone();
    next_config.owner.email = Some(new_email.clone());
    state
        .replace_config(next_config.clone())
        .await
        .map_err(ApiError::internal)?;

    let updated_shares = state
        .try_mutate_shares_immediate(|store| store.bind_all_to_client_owner(&new_email))
        .await
        .map_err(ApiError::internal)?
        .map_err(map_share_patch_error)?;
    for share in &updated_shares {
        spawn_share_upsert_sync(state.clone(), share.clone());
        emit_share_event(state, "share.changed", share, "owner_email_changed");
    }

    let _references = state.lock_reference_mutations().await;
    let email_state = crate::clients::router::email_auth::load_state(&state.config_dir)
        .map_err(ApiError::internal)?;
    if let Some(email_state) = email_state {
        if email_state.email.eq_ignore_ascii_case(&current_email) {
            crate::clients::router::email_auth::clear_state(&state.config_dir)
                .map_err(ApiError::internal)?;
        }
    }

    Ok(crate::clients::router::email_auth::EmailAuthStatus {
        authenticated: false,
        email: Some(new_email),
        expires_at: None,
        router_domain: config.router.domain.clone(),
    })
}

pub(in crate::api) fn web_email_auth_get_status(
    state: &ServerState,
) -> Result<crate::clients::router::email_auth::EmailAuthStatus, ApiError> {
    crate::clients::router::email_auth::get_status(&state.config_dir).map_err(ApiError::internal)
}

pub(in crate::api) async fn web_email_auth_session_me(
    state: &ServerState,
) -> Result<crate::clients::router::email_auth::EmailSessionMeResponse, ApiError> {
    let config = state.config.read().await.clone();
    crate::clients::router::email_auth::session_me(&state.config_dir, &config)
        .map_err(ApiError::internal)
}

pub(in crate::api) async fn web_email_auth_logout(state: &ServerState) -> Result<Value, ApiError> {
    let _references = state.lock_reference_mutations().await;
    if state
        .shares
        .read()
        .await
        .shares
        .iter()
        .any(|share| share.owner_email.is_some())
    {
        return Err(ApiError::bad_request(
            "this server has shares; owner email auth cannot be logged out",
        ));
    }
    crate::clients::router::email_auth::clear_state(&state.config_dir)
        .map_err(ApiError::internal)?;
    Ok(json!({ "ok": true }))
}

async fn bind_verified_email_session(
    state: &ServerState,
    config: &ServerConfig,
    email: &str,
    router_session: &crate::clients::router::email_auth::RouterVerifyEmailCodeResponse,
) -> Result<crate::clients::router::email_auth::EmailAuthStatus, ApiError> {
    let verified_email =
        crate::clients::router::email_auth::normalize_email(&router_session.user.email)
            .map_err(map_email_auth_error)?;
    if verified_email != email {
        return Err(ApiError::unauthorized(
            "verified email does not match configured owner email",
        ));
    }
    let http_client = state.http_client().await;
    let owner_binding = crate::clients::router::email_auth::bind_owner_email(
        &http_client,
        config,
        email,
        &router_session.access_token,
    )
    .await
    .map_err(|error| {
        ApiError::new(
            StatusCode::from_u16(error.status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
            crate::clients::router::email_auth::humanize_remote_owner_binding_error(&error.message),
        )
    })?;
    let bound_email =
        crate::clients::router::email_auth::normalize_email(&owner_binding.owner_email)
            .map_err(map_email_auth_error)?;
    if !owner_binding.ok || bound_email != email {
        return Err(ApiError::bad_gateway(
            "router accepted email code but did not bind the configured owner email",
        ));
    }
    let email_state =
        crate::clients::router::email_auth::state_from_router_session(config, router_session)
            .map_err(map_email_auth_error)?;
    let _references = state.lock_reference_mutations().await;
    crate::clients::router::email_auth::save_state(&state.config_dir, &email_state)
        .map_err(ApiError::internal)?;
    Ok(crate::clients::router::email_auth::EmailAuthStatus {
        authenticated: true,
        email: Some(email.to_string()),
        expires_at: email_state.expires_at,
        router_domain: email_state.router_domain,
    })
}

fn ensure_owner_change_allowed(
    config: &ServerConfig,
    current_email: &str,
    new_email: &str,
) -> Result<(String, String), ApiError> {
    let current_email = crate::clients::router::email_auth::normalize_email(current_email)
        .map_err(map_email_auth_error)?;
    let new_email = crate::clients::router::email_auth::normalize_email(new_email)
        .map_err(map_email_auth_error)?;
    if current_email == new_email {
        return Err(ApiError::bad_request(
            "new owner email must be different from current owner email",
        ));
    }
    let configured_owner = config
        .owner
        .email
        .as_deref()
        .ok_or_else(|| ApiError::forbidden("owner email is not configured"))?
        .trim()
        .to_ascii_lowercase();
    if configured_owner != current_email {
        return Err(ApiError::unauthorized(
            "current email does not match configured owner email",
        ));
    }
    Ok((current_email, new_email))
}

fn ensure_router_domain_matches(
    config: &ServerConfig,
    router_domain: Option<&str>,
) -> Result<(), ApiError> {
    let Some(router_domain) = router_domain
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return Ok(());
    };
    let Some(configured_domain) = config.router.domain.as_deref() else {
        return Ok(());
    };
    if configured_domain.trim().eq_ignore_ascii_case(router_domain) {
        Ok(())
    } else {
        Err(ApiError::bad_request(
            "router domain does not match configured router",
        ))
    }
}

#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SaveProviderBundleShareCommand {
    /// Deprecated and ignored: every Share is publicly listed. Accepted so an
    /// older page that still sends it is not rejected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personal_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_only: Option<bool>,
    #[serde(default)]
    capability_policy: Option<crate::domain::sharing::capabilities::ShareCapabilityPolicy>,
    #[serde(default)]
    capability_consent: Option<crate::domain::sharing::capabilities::CapabilityConsent>,
    #[serde(skip)]
    validated_capability_policy:
        Option<crate::domain::sharing::capabilities::ShareCapabilityPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grant_capability_edits:
        Option<BTreeMap<String, crate::domain::sharing::capabilities::GrantCapabilityEdit>>,
    #[serde(skip)]
    validated_grant_capabilities: Option<crate::domain::sharing::capabilities::GrantCapabilities>,
    #[serde(default)]
    expected_account_cycle: Option<crate::domain::sharing::quota_cycle::AccountQuotaCycle>,
    bundle_id: String,
    #[serde(default)]
    share_id: Option<String>,
    #[serde(default)]
    expected_config_revision: Option<u64>,
    enabled: bool,
    subdomain: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    free_access: Option<bool>,
    token_limit: i64,
    parallel_limit: i64,
    expires_at: String,
    #[serde(default)]
    user_grants: Option<BTreeMap<String, ShareUserGrant>>,
    #[serde(default)]
    user_usage_edits: Option<BTreeMap<String, ShareUserUsageEdit>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_value_usage_initializations: Option<
        BTreeMap<
            String,
            crate::domain::sharing::router_contract::ShareUserValueUsageInitialization,
        >,
    >,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value_usage_operation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_quota_conversions:
        Option<BTreeMap<String, crate::domain::sharing::router_contract::ShareUserQuotaConversion>>,
    #[serde(default)]
    user_grant_edits:
        Option<BTreeMap<String, crate::domain::sharing::router_contract::ShareUserGrantEdit>>,
    #[serde(default)]
    share_usage_edit: Option<ShareTotalUsageEdit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resume: Option<bool>,
    #[serde(default)]
    allow_personal_credits: bool,
    #[serde(default)]
    auto_consume_banked_reset: bool,
    #[serde(default = "default_provider_bundle_banked_reset_expiry_lead_minutes")]
    banked_reset_expiry_lead_minutes: u32,
    #[serde(default = "default_provider_bundle_previous_response_cache_enabled")]
    previous_response_cache_enabled: bool,
    #[serde(default)]
    grok_media_policy: Option<GrokMediaPolicy>,
}

struct BundleShareFingerprints {
    current: String,
    legacy: String,
}

impl BundleShareFingerprints {
    fn new(command: &SaveProviderBundleShareCommand) -> Result<Self, ApiError> {
        use sha2::{Digest, Sha256};
        fn digest(payload: &Value) -> Result<String, ApiError> {
            Ok(format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(payload).map_err(ApiError::internal)?)
            ))
        }
        let mut payload = serde_json::to_value(command).map_err(ApiError::internal)?;
        payload.sort_all_objects();
        // The receipt exposes a SHA-256 hex digest scoped to [shareId, command].
        let current = digest(&json!([command.share_id, &payload]))?;
        // Historical receipts hashed a bare command with omitted media serialized as all-off.
        payload["grokMediaPolicy"] = json!(command.grok_media_policy.unwrap_or_default());
        payload.sort_all_objects();
        Ok(Self {
            current,
            legacy: digest(&payload)?,
        })
    }

    fn replay(
        &self,
        stored: &str,
        share: Option<&Share>,
        requested_media: Option<GrokMediaPolicy>,
    ) -> Result<Share, ApiError> {
        if stored != self.current && stored != self.legacy {
            return Err(ApiError::conflict_code(
                "quota_revision_conflict",
                "The initialization operation has a different payload",
            ));
        }
        let share = share.ok_or_else(|| ApiError::not_found("Share not found"))?;
        // Before this fix even a matching receipt could describe media flags
        // that were ignored. Never reapply its financial edits on a retry.
        if stored == self.legacy {
            if let Some(requested) = requested_media {
                crate::domain::sharing::shares::validate_grok_media_write(
                    Some(requested),
                    Some(&share.policy),
                    false,
                )
                .map_err(map_share_patch_error)?;
                if requested != share.grok_media_policy {
                    return Err(provider_bundle_share_conflict(
                        "media_permissions",
                        "The earlier save did not apply these media permissions. Reload the Share and save the media change separately.",
                    ));
                }
            }
        }
        Ok(share.clone())
    }
}

fn default_provider_bundle_banked_reset_expiry_lead_minutes() -> u32 {
    crate::domain::sharing::shares::DEFAULT_BANKED_RESET_EXPIRY_LEAD_MINUTES
}

fn default_provider_bundle_previous_response_cache_enabled() -> bool {
    true
}

fn provider_bundle_share_conflict(reason: &'static str, message: &'static str) -> ApiError {
    ApiError::conflict_code("tokenswitch_provider_bundle_share_conflict", message)
        .with_details(json!({"reason":reason}))
}

fn provider_bundle_share_target<'a>(
    store: &'a ShareStore,
    bundle_keys: &BTreeSet<(AppKind, String)>,
    command: &SaveProviderBundleShareCommand,
) -> Result<Option<&'a Share>, ApiError> {
    let mut matches = store.shares.iter().filter(|share| {
        share.status != "deleted"
            && share
                .bindings
                .iter()
                .any(|binding| bundle_keys.contains(&(binding.app, binding.provider_id.clone())))
    });
    let current = matches.next();
    if matches.next().is_some() {
        return Err(provider_bundle_share_conflict(
            "multiple_shares",
            "Provider Bundle is referenced by more than one Share",
        ));
    }
    match current {
        Some(current) => {
            if command.share_id.as_deref() != Some(current.id.as_str()) {
                return Err(provider_bundle_share_conflict(
                    "share_changed",
                    "Provider Bundle Share changed since this editor was opened",
                ));
            }
            let expected = command.expected_config_revision.ok_or_else(|| {
                provider_bundle_share_conflict(
                    "revision_required",
                    "expectedConfigRevision is required for an existing Provider Bundle Share",
                )
            })?;
            if current.config_revision != expected {
                return Err(ApiError::conflict_code(
                    "tokenswitch_share_revision_conflict",
                    format!(
                        "Share changed since this editor was opened (expected revision {expected}, current revision {})",
                        current.config_revision
                    ),
                ));
            }
            Ok(Some(current))
        }
        None => {
            if command.share_id.is_some() || command.expected_config_revision.is_some() {
                return Err(provider_bundle_share_conflict(
                    "share_changed",
                    "Provider Bundle Share no longer exists",
                ));
            }
            Ok(None)
        }
    }
}

fn provider_bundle_share_limits(
    command: &SaveProviderBundleShareCommand,
) -> Result<(Option<u64>, Option<u32>), ApiError> {
    let token_limit = match command.token_limit {
        -1 => None,
        value if value >= 0 => Some(value as u64),
        _ => {
            return Err(ApiError::bad_request(
                "tokenLimit must be -1 or a non-negative integer",
            ));
        }
    };
    let parallel_limit = match command.parallel_limit {
        -1 => None,
        value if value >= 0 => Some(
            u32::try_from(value)
                .map_err(|_| ApiError::bad_request("parallelLimit exceeds the supported range"))?,
        ),
        _ => {
            return Err(ApiError::bad_request(
                "parallelLimit must be -1 or a non-negative integer",
            ));
        }
    };
    Ok((token_limit, parallel_limit))
}

fn provider_bundle_share_expiration(value: &str) -> Result<i64, ApiError> {
    chrono::DateTime::parse_from_rfc3339(value.trim())
        .map(|value| value.timestamp_millis())
        .map_err(|_| ApiError::bad_request("expiresAt must be an RFC3339 timestamp"))
}

/// Operator-attributable trail for manual quota corrections.
///
/// The snapshot a rebase produces is indistinguishable from real traffic, so
/// who changed what has to be recorded at the moment it is applied.
fn log_share_usage_edits(
    share_id: &str,
    operator: Option<&str>,
    edits: &BTreeMap<String, ShareUserUsageEdit>,
) {
    for (email, edit) in edits {
        tracing::info!(
            share_id,
            operator = operator.unwrap_or("unattributed"),
            user_email = email.as_str(),
            action = ?edit.action,
            target_tokens = edit.target_tokens,
            source = ?edit.source,
            "Share user consumed-token baseline changed by an operator"
        );
    }
}

// Keep completions that landed during Router preflight on top of the correction.
fn with_pending_usage(edit: ShareTotalUsageEdit, before: u64, current: u64) -> ShareTotalUsageEdit {
    let base = match edit.action {
        ShareUserUsageEditAction::Clear => 0,
        ShareUserUsageEditAction::Set => match edit.tokens_used {
            Some(value) => value,
            None => return edit,
        },
    };
    ShareTotalUsageEdit {
        action: ShareUserUsageEditAction::Set,
        tokens_used: Some(base.saturating_add(current.saturating_sub(before))),
    }
}

fn log_share_total_usage_edit(share_id: &str, operator: Option<&str>, edit: &ShareTotalUsageEdit) {
    tracing::info!(
        share_id,
        operator = operator.unwrap_or("unattributed"),
        action = ?edit.action,
        tokens_used = edit.tokens_used,
        "Share total consumed-token counter changed by an operator"
    );
}

/// The Apps an existing Bundle Share keeps exposing across a Client save: its
/// own choice limited to the Bundle's current bindings. Falls back to the
/// enabled Surfaces only when nothing of that choice is still bound.
fn provider_bundle_share_apps(
    current: &Share,
    bound_apps: &BTreeSet<AppKind>,
    enabled_surface_apps: &BTreeSet<AppKind>,
) -> BTreeSet<AppKind> {
    let apps = match current.enabled_apps.as_ref() {
        Some(apps) => apps.intersection(bound_apps).copied().collect(),
        None => bound_apps.clone(),
    };
    if apps.is_empty() {
        enabled_surface_apps.clone()
    } else {
        apps
    }
}

fn owner_only_market_conflict(sale: &Value) -> bool {
    sale["daily"]["status"] == "active"
        || sale["token"]["status"] == "active"
        || sale["affectedBuyers"].as_u64().is_some_and(|n| n > 0)
}

fn check_owner_only(current: &Share, sale: Option<&Value>) -> Result<(), ApiError> {
    if !current.owner_only
        && (current
            .user_grants
            .values()
            .any(ShareUserGrant::active_market_grant)
            || sale.is_some_and(owner_only_market_conflict))
    {
        return Err(ApiError::conflict_code(
            "share_owner_only_in_market",
            "This share is rented or listed for sale.",
        ));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn stage_provider_bundle_share(
    store: &mut ShareStore,
    bundle_keys: &BTreeSet<(AppKind, String)>,
    bindings: &[ShareBinding],
    enabled_apps: &BTreeSet<AppKind>,
    capacity_pool_id: &str,
    bundle_name: &str,
    owner_email: &str,
    command: &SaveProviderBundleShareCommand,
    market_sale: Option<&Value>,
    create_share_id: Option<&str>,
    usage: &crate::domain::usage::store::UsageStore,
    applied_at_ms: i64,
    operator: Option<&str>,
) -> Result<Option<Share>, ApiError> {
    let current = provider_bundle_share_target(store, bundle_keys, command)?.cloned();
    if current.is_none() && !command.enabled {
        return Ok(None);
    }
    if current
        .as_ref()
        .is_some_and(|share| share.enabled && !command.enabled)
    {
        return Err(provider_bundle_share_conflict(
            "pause_unsupported",
            "Provider access cannot be paused separately",
        ));
    }
    let (token_limit, parallel_limit) = provider_bundle_share_limits(command)?;
    let expires_at = provider_bundle_share_expiration(&command.expires_at)?;
    // An omitted flag keeps the existing Share's access; a new Share is private.
    let free_access = command.free_access;
    let subdomain =
        (!command.subdomain.trim().is_empty()).then(|| command.subdomain.trim().to_string());
    let description = command
        .description
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);

    let bound_apps = bindings
        .iter()
        .map(|binding| binding.app)
        .collect::<BTreeSet<_>>();
    if let Some(current) = current {
        // Recheck live grants under the commit lock after Router preflight.
        if command.owner_only == Some(true) {
            check_owner_only(&current, market_sale)?;
        }
        // The Share keeps its own exposed Apps (a Router edit may have narrowed
        // them); the Bundle's Surface switches only limit what is callable.
        // Every Share is publicly listed. The field now only marks a
        // Provider-managed Share; a legacy `true` is cleared on save.
        let target = store
            .shares
            .iter_mut()
            .find(|s| s.id == current.id)
            .expect("existing bundle share");
        target.personal_only = Some(false);
        target.owner_only = command.owner_only.unwrap_or(current.owner_only);
        let share_apps = provider_bundle_share_apps(&current, &bound_apps, enabled_apps);
        let share = store
            .replace_bundle_configuration_with_usage(
                &current.id,
                bindings.to_vec(),
                capacity_pool_id.to_string(),
                subdomain,
                ShareSettingsPatch {
                    capability_policy: command.capability_policy.clone(),
                    capability_consent: command.capability_consent.clone(),
                    validated_capability_policy: command.validated_capability_policy.clone(),
                    grant_capability_edits: command.grant_capability_edits.clone(),
                    validated_grant_capabilities: command.validated_grant_capabilities.clone(),

                    expected_account_cycle: command.expected_account_cycle.clone(),
                    description: Some(description),
                    free_access,
                    token_limit: Some(command.token_limit),
                    parallel_limit: Some(command.parallel_limit),
                    expires_at: Some(command.expires_at.clone()),
                    allow_personal_credits: Some(command.allow_personal_credits),
                    auto_consume_banked_reset: Some(command.auto_consume_banked_reset),
                    banked_reset_expiry_lead_minutes: Some(
                        command.banked_reset_expiry_lead_minutes,
                    ),
                    previous_response_cache_enabled: Some(command.previous_response_cache_enabled),
                    grok_media_policy: command.grok_media_policy,
                    support: Some(crate::domain::sharing::shares::support_from_enabled_apps(
                        &share_apps,
                    )),
                    user_grants: command.user_grants.clone(),
                    user_grant_edits: command.user_grant_edits.clone(),
                    ..ShareSettingsPatch::default()
                },
                command.user_usage_edits.as_ref(),
                command.enabled,
                usage,
                applied_at_ms,
                operator,
            )
            .map_err(map_share_patch_error)?;
        if let Some(edits) = command.user_usage_edits.as_ref() {
            log_share_usage_edits(&share.id, operator, edits);
        }
        if let Some(edit) = command.share_usage_edit.as_ref() {
            store
                .apply_share_total_usage_edit(&share.id, edit, applied_at_ms)
                .map_err(map_share_patch_error)?;
            log_share_total_usage_edit(&share.id, operator, edit);
        }
        return Ok(if command.resume == Some(true) {
            store.resume_after_limit_edit(&current, applied_at_ms)
        } else {
            store.get(&share.id).cloned()
        });
    }

    let primary = bindings
        .iter()
        .find(|binding| enabled_apps.contains(&binding.app))
        .or(bindings.first())
        .expect("Provider Bundle has at least one Surface");
    let share = store
        .upsert_with_capacity(
            UpsertShareInput {
                id: create_share_id.map(str::to_string),
                owner_email: Some(owner_email.to_string()),
                app: primary.app,
                provider_id: primary.provider_id.clone(),
                provider_type: primary.provider_type,
                display_name: Some(bundle_name.to_string()),
                enabled: Some(true),
                status: Some("active".to_string()),
                subscription_level: None,
                account_email: None,
                quota_percent: None,
                tunnel_subdomain: subdomain,
                token_limit,
                parallel_limit,
                expires_at: Some(expires_at),
                free_access: Some(free_access.unwrap_or(false)),
                allow_personal_credits: Some(command.allow_personal_credits),
                auto_consume_banked_reset: Some(command.auto_consume_banked_reset),
                banked_reset_expiry_lead_minutes: Some(command.banked_reset_expiry_lead_minutes),
                previous_response_cache_enabled: Some(command.previous_response_cache_enabled),
                grok_media_policy: command.grok_media_policy,
                auto_start: Some(true),
                description,
                // A new Share exposes every bound App; the Surface switches
                // decide which of them are callable.
                enabled_apps: None,
                bindings: bindings.to_vec(),
                runtime_snapshot: None,
                user_grants: command.user_grants.clone().unwrap_or_default(),
            },
            Some(capacity_pool_id.to_string()),
        )
        .map_err(map_share_patch_error)?;
    let created = store
        .shares
        .iter_mut()
        .find(|s| s.id == share.id)
        .expect("created bundle share");
    created.personal_only = Some(false);
    created.owner_only = command.owner_only.unwrap_or(false);
    if let Some(edits) = command.user_usage_edits.as_ref() {
        let original = store
            .get(&share.id)
            .cloned()
            .ok_or_else(|| ApiError::not_found("share not found"))?;
        store
            .apply_user_usage_edits(&share.id, &original, edits, usage, applied_at_ms, operator)
            .map_err(map_share_patch_error)?;
        log_share_usage_edits(&share.id, operator, edits);
    }
    if let Some(edit) = command.share_usage_edit.as_ref() {
        store
            .apply_share_total_usage_edit(&share.id, edit, applied_at_ms)
            .map_err(map_share_patch_error)?;
        log_share_total_usage_edit(&share.id, operator, edit);
    }
    store
        .rebuild_user_usage_from_history(&share.id, usage, applied_at_ms)
        .map_err(map_share_patch_error)?;
    if let Some(source) = store.quota_cycle_sources.get(&share.id).cloned() {
        store
            .project_account_reset(&share.id, &source, usage, applied_at_ms)
            .map_err(map_share_patch_error)?;
    }
    store
        .validate_account_reset_configuration(
            &share.id,
            usage,
            command.expected_account_cycle.as_ref(),
        )
        .map_err(map_share_patch_error)?;
    Ok(Some(store.get(&share.id).cloned().expect(
        "new Provider Bundle Share remains in the candidate store",
    )))
}

#[cfg(test)]
pub(in crate::api) async fn web_save_provider_bundle_share(
    state: &ServerState,
    args: &Value,
    operator: Option<String>,
) -> Result<Option<Share>, ApiError> {
    Ok(Box::pin(web_save_provider_bundle_share_with_sync(
        state, args, operator,
    ))
    .await?
    .map(|(share, _)| share))
}

/// Saves the Bundle's Share and reports where it stands on the Router.
pub(in crate::api) async fn web_save_provider_bundle_share_with_sync(
    state: &ServerState,
    args: &Value,
    operator: Option<String>,
) -> Result<Option<(Share, RouterSyncReport)>, ApiError> {
    let value = web_payload(args, &["params", "input"]);
    reject_retired_share_input_fields(value)?;
    let mut command = serde_json::from_value::<SaveProviderBundleShareCommand>(value.clone())
        .map_err(ApiError::bad_request)?;
    if command.user_quota_conversions.is_some() && !state.quota_conversion_router_negotiated().await
    {
        return Err(ApiError::value_usage_edit(anyhow::anyhow!(
            "QUOTA_CONVERSION_ROUTER_UPGRADE_REQUIRED"
        )));
    }
    let initialization_operation = if command.capability_policy.is_some()
        || command.grant_capability_edits.is_some()
        || command.capability_consent.is_some()
        || command.user_value_usage_initializations.is_some()
        || command.user_quota_conversions.is_some()
    {
        let edits = command
            .user_value_usage_initializations
            .clone()
            .unwrap_or_default();
        let conversions = command.user_quota_conversions.clone().unwrap_or_default();
        let id = command
            .value_usage_operation_id
            .as_deref()
            .filter(|id| {
                !id.is_empty()
                    && id.len() <= 80
                    && id.trim() == *id
                    && !id.chars().any(char::is_control)
            })
            .ok_or_else(|| {
                ApiError::bad_request_code(
                    "quota_target_invalid",
                    "USD usage initialization requires an operation ID",
                )
            })?;
        if (edits.is_empty()
            && conversions.is_empty()
            && command.capability_policy.is_none()
            && command.grant_capability_edits.is_none()
            && command.capability_consent.is_none())
            || edits.len() > 500
            || conversions.len() > 500
            || command.share_id.is_none()
        {
            return Err(ApiError::bad_request_code(
                "quota_target_invalid",
                "USD usage initialization requires an existing Share and new users",
            ));
        }
        if command
            .user_usage_edits
            .as_ref()
            .is_some_and(|token_edits| {
                edits.keys().chain(conversions.keys()).any(|email| {
                    token_edits
                        .keys()
                        .any(|key| key.eq_ignore_ascii_case(email))
                })
            })
        {
            return Err(ApiError::bad_request_code(
                "quota_target_invalid",
                "Do not mix Token and USD usage edits for the same user",
            ));
        }
        Some((
            format!("bundle-value:{id}"),
            BundleShareFingerprints::new(&command)?,
        ))
    } else {
        None
    };
    let requests_account_reset = command.user_grants.as_ref().is_some_and(|grants| {
        grants.values().any(|grant| {
            grant.active
                && grant.policy.token_period
                    == crate::domain::sharing::router_contract::ShareTokenPeriod::AccountReset
        })
    }) || command.user_grant_edits.as_ref().is_some_and(|edits| {
        edits.values().any(|edit| {
            edit.policy.as_ref().is_some_and(|policy| {
                policy.token_period
                    == crate::domain::sharing::router_contract::ShareTokenPeriod::AccountReset
            })
        })
    });
    if requests_account_reset && !state.router_supports_account_reset().await {
        return Err(ApiError::conflict_code(
            "ACCOUNT_RESET_ROUTER_UPGRADE_REQUIRED",
            "Router must negotiate accountResetV1",
        ));
    }
    // Quota refresh can update grant projections. Reject known conflicts before it.
    let mut sale = None;
    if let Some(id) = &command.share_id {
        if command.owner_only == Some(true) {
            sale = state.market_sale(&state.config_snapshot().await, id).await;
            if let Some(share) = state.shares.read().await.get(id) {
                check_owner_only(share, sale.as_ref())?;
            }
        }
        state
            .refresh_share_account_quota(id)
            .await
            .map_err(ApiError::internal)?;
    }
    if command.bundle_id.trim().is_empty() || command.bundle_id != command.bundle_id.trim() {
        return Err(ApiError::bad_request(
            "bundleId must be non-empty and trimmed",
        ));
    }
    if command
        .share_id
        .as_deref()
        .is_some_and(|share_id| share_id.trim().is_empty() || share_id != share_id.trim())
    {
        return Err(ApiError::bad_request(
            "shareId must be non-empty and trimmed",
        ));
    }
    provider_bundle_share_limits(&command)?;
    provider_bundle_share_expiration(&command.expires_at)?;
    if !(crate::domain::sharing::shares::MIN_BANKED_RESET_EXPIRY_LEAD_MINUTES
        ..=crate::domain::sharing::shares::MAX_BANKED_RESET_EXPIRY_LEAD_MINUTES)
        .contains(&command.banked_reset_expiry_lead_minutes)
    {
        return Err(ApiError::bad_request(format!(
            "bankedResetExpiryLeadMinutes must be between {} and {}",
            crate::domain::sharing::shares::MIN_BANKED_RESET_EXPIRY_LEAD_MINUTES,
            crate::domain::sharing::shares::MAX_BANKED_RESET_EXPIRY_LEAD_MINUTES
        )));
    }

    let config = state.config.read().await.clone();
    let owner_email = config
        .share_owner_email()
        .ok_or_else(|| ApiError::conflict("client owner email is not configured"))?
        .to_string();
    let reference_guard = state.lock_reference_mutations().await;
    let providers = state.providers.read().await.clone();
    let accounts = state.accounts.read().await.clone();
    let usage = state.usage.read().await.clone();
    let shares = state.shares.read().await.clone();
    if let Some((operation_id, fingerprint)) = &initialization_operation {
        let permanent =
            crate::repository::server_sqlite::value_quota::conversion::settings_receipt(
                &state.config_dir,
                operation_id,
                command.share_id.as_deref().unwrap_or_default(),
                &state.config_snapshot().await,
            )
            .map_err(ApiError::internal)?;
        if let Some(receipt) = shares
            .applied_settings_operations
            .get(operation_id)
            .or(permanent.as_ref())
        {
            let replayed = fingerprint.replay(
                &receipt.patch_fingerprint,
                shares.get(command.share_id.as_deref().unwrap_or_default()),
                command.grok_media_policy,
            )?;
            let report = stored_router_sync_report(state, &replayed.id).await;
            return Ok(Some((replayed, report)));
        }
    }

    crate::domain::sharing::shares::validate_grok_media_write(
        command.grok_media_policy,
        command
            .share_id
            .as_deref()
            .and_then(|id| shares.get(id))
            .map(|share| &share.policy),
        command.capability_policy.is_some(),
    )
    .map_err(map_share_patch_error)?;
    if let Some(id) = command.share_id.as_deref() {
        let patch = state
            .prepare_capability_patch(
                id,
                ShareSettingsPatch {
                    capability_policy: command.capability_policy.clone(),
                    capability_consent: command.capability_consent.clone(),
                    grok_media_policy: command.grok_media_policy,
                    grant_capability_edits: command.grant_capability_edits.clone(),
                    user_grants: command.user_grants.clone(),
                    user_grant_edits: command.user_grant_edits.clone(),
                    token_limit: Some(command.token_limit),
                    edit_context: Some(
                        crate::domain::sharing::router_contract::ShareSettingsEditContext {
                            operation_id: command
                                .value_usage_operation_id
                                .clone()
                                .unwrap_or_else(|| "native-capability-preview".into()),
                            expected_config_revision: command.expected_config_revision.unwrap_or(0),
                            actor: operator.clone(),
                            requires_configured_support: None,
                            token_market_email: None,
                            market_web_search: None,
                            market_targets: vec![],
                        },
                    ),
                    ..Default::default()
                },
            )
            .await
            .map_err(ApiError::value_quota)?;
        command.validated_capability_policy = patch.validated_capability_policy;
        command.validated_grant_capabilities = patch.validated_grant_capabilities;
    } else if command.capability_policy.is_some()
        || command.capability_consent.is_some()
        || command.grant_capability_edits.is_some()
    {
        return Err(ApiError::bad_request(
            "Create the Share before granting media and tools",
        ));
    }
    let surfaces = providers
        .providers
        .iter()
        .filter(|stored| {
            crate::domain::providers::bundle::is_explicit_bundle_surface(&stored.provider)
                && crate::domain::providers::bundle::bundle_id(&stored.provider)
                    == Some(command.bundle_id.as_str())
        })
        .collect::<Vec<_>>();
    if surfaces.is_empty() {
        return Err(ApiError::not_found("Provider Bundle not found"));
    }
    let bundle_name = surfaces[0].public_name();
    let bundle_keys = surfaces
        .iter()
        .map(|stored| (stored.app, stored.provider.id.clone()))
        .collect::<BTreeSet<_>>();
    let mut bindings = surfaces
        .iter()
        .map(|stored| ShareBinding {
            app: stored.app,
            provider_id: stored.provider.id.clone(),
            provider_type: stored.provider_type,
        })
        .collect::<Vec<_>>();
    bindings.sort_by_key(|binding| binding.app);
    let enabled_apps = surfaces
        .iter()
        .filter(|stored| crate::domain::providers::bundle::surface_enabled(&stored.provider))
        .map(|stored| stored.app)
        .collect::<BTreeSet<_>>();
    if enabled_apps.is_empty() {
        return Err(provider_bundle_share_conflict(
            "no_enabled_surface",
            "Provider Bundle has no enabled Surface",
        ));
    }
    let root_key =
        crate::infra::credentials::load_root_key(&state.config_dir).map_err(ApiError::internal)?;
    let capacity_pool_id =
        crate::domain::sharing::credential_source::capacity_pool_id_for_bindings(
            &providers,
            &accounts,
            &bindings,
            &root_key.key,
        )
        .map_err(map_credential_source_error)?;

    let previous = provider_bundle_share_target(&shares, &bundle_keys, &command)?.cloned();
    if let Some((email, _)) = state.market_identity().await {
        let reserved = |s: &str| s.trim().eq_ignore_ascii_case(&email);
        if command.user_grants.as_ref().is_some_and(|rows| {
            rows.iter().any(|(k, g)| {
                reserved(k) || reserved(&g.email) || g.role.starts_with("token_market")
            })
        }) || command
            .user_grant_edits
            .as_ref()
            .is_some_and(|edits| edits.keys().any(|k| reserved(k)))
            || command
                .user_usage_edits
                .as_ref()
                .is_some_and(|e| e.keys().any(|k| reserved(k)))
            || command
                .user_value_usage_initializations
                .as_ref()
                .is_some_and(|e| e.keys().any(|k| reserved(k)))
            || command
                .user_quota_conversions
                .as_ref()
                .is_some_and(|e| e.keys().any(|k| reserved(k)))
            || command
                .grant_capability_edits
                .as_ref()
                .is_some_and(|e| e.keys().any(|k| reserved(k)))
        {
            return Err(ApiError::conflict("TOKEN_MARKET_LISTING_REQUIRED"));
        }
    }
    let mut staged = shares.clone();
    let staged_share = stage_provider_bundle_share(
        &mut staged,
        &bundle_keys,
        &bindings,
        &enabled_apps,
        &capacity_pool_id,
        &bundle_name,
        &owner_email,
        &command,
        sale.as_ref(),
        None,
        &usage,
        crate::infra::time::now_ms() as i64,
        operator.as_deref(),
    )?;
    if staged_share.is_none() {
        return Ok(None);
    }
    crate::domain::sharing::subscription_identity::validate_subscription_reference_graph_transition(
        &providers,
        &accounts,
        &shares,
        &providers,
        &accounts,
        &staged,
    )
    .map_err(|error| map_share_subscription_error(error, &shares))?;
    let staged_share = staged_share.expect("staged Provider Bundle Share exists");
    let create_share_id = previous.is_none().then_some(staged_share.id.clone());
    let subdomain_changed = previous
        .as_ref()
        .and_then(|share| share.tunnel_subdomain.as_deref())
        != staged_share.tunnel_subdomain.as_deref();
    let was_running = previous
        .as_ref()
        .is_some_and(crate::state::should_restore_share_tunnel);
    let _binding_mutation = if previous
        .as_ref()
        .is_some_and(|share| share.bindings != staged_share.bindings)
    {
        Some(
            state
                .lock_share_binding_mutation(&staged_share.id)
                .await
                .ok_or_else(share_in_flight_error)?,
        )
    } else {
        None
    };

    let consent =
        preflight_share_save_with_router(state, &config, previous.as_ref(), &staged_share).await?;

    let mut command_for_commit = command.clone();
    let previous_total = previous.as_ref().map(|share| share.tokens_used);
    let bundle_keys_for_commit = bundle_keys.clone();
    let bindings_for_commit = bindings.clone();
    let enabled_apps_for_commit = enabled_apps.clone();
    let capacity_pool_id_for_commit = capacity_pool_id.clone();
    let bundle_name_for_commit = bundle_name.clone();
    let owner_email_for_commit = owner_email.clone();
    let providers_for_commit = providers.clone();
    let accounts_for_commit = accounts.clone();
    let value_initializations = initialization_operation.as_ref().map(|(operation_id, _)| {
        crate::state::ValueUsageInitializationRequest {
            share_id: staged_share.id.clone(),
            operation_id: operation_id.clone(),
            actor: operator.clone().unwrap_or_else(|| owner_email.clone()),
            conversions: command.user_quota_conversions.clone().unwrap_or_default(),
            edits: command
                .user_value_usage_initializations
                .clone()
                .unwrap_or_default(),
        }
    });
    let has_value_initializations = value_initializations.is_some();
    let staged_share_id = staged_share.id.clone();
    let saved = commit_share_save(state, [consent], async {
        let sale = match &previous {
            Some(share) if command.owner_only == Some(true) && !share.owner_only =>
                state.market_sale(&config, &share.id).await,
            _ => None,
        };
        match state
        .try_mutate_share_quota_with_value_initializations(value_initializations, move |store, current_usage, applied_at_ms| {
            if let Some((operation_id, fingerprint)) = &initialization_operation {
                if let Some(receipt) = store.applied_settings_operations.get(operation_id) {
                    return fingerprint.replay(&receipt.patch_fingerprint, store.get(&staged_share_id), command.grok_media_policy);
                }
            }
            let current = store.clone();
            if command_for_commit.resume == Some(true) {
                if let (Some(edit), Some(before), Some(share)) = (command_for_commit.share_usage_edit, previous_total, store.get(&staged_share_id)) {
                    command_for_commit.share_usage_edit = Some(with_pending_usage(edit, before, share.tokens_used));
                }
            }
            let saved = stage_provider_bundle_share(
                store,
                &bundle_keys_for_commit,
                &bindings_for_commit,
                &enabled_apps_for_commit,
                &capacity_pool_id_for_commit,
                &bundle_name_for_commit,
                &owner_email_for_commit,
                &command_for_commit,
                sale.as_ref(),
                create_share_id.as_deref(),
                current_usage,
                applied_at_ms,
                operator.as_deref(),
            )?;
            crate::domain::sharing::subscription_identity::validate_subscription_reference_graph_transition(
                &providers_for_commit,
                &accounts_for_commit,
                &current,
                &providers_for_commit,
                &accounts_for_commit,
                store,
            )
            .map_err(|error| map_share_subscription_error(error, &current))?;
            let saved = saved.ok_or_else(|| {
                provider_bundle_share_conflict(
                    "share_changed",
                    "Provider Bundle Share disappeared before it could be committed",
                )
            })?;
            if let Some((operation_id, fingerprint)) = &initialization_operation {
                if store.applied_settings_operations.len() >= 4096 {
                    if let Some(id) = store.applied_settings_operations.keys().next().cloned() { store.applied_settings_operations.remove(&id); }
                }
                store.applied_settings_operations.insert(operation_id.clone(), crate::domain::sharing::router_contract::ShareSettingsReceipt {
                    operation_id: operation_id.clone(), patch_fingerprint: fingerprint.current.clone(), config_revision: saved.config_revision,
                });
            }
            Ok(saved)
        })
        .await
    {
        Ok(result) => result,
        Err(error) => Err(if has_value_initializations { ApiError::value_usage_edit(error) } else { ApiError::internal(error) }),
        }
    })
    .await?;
    drop(reference_guard);

    if !crate::state::should_restore_share_tunnel(&saved) {
        if was_running {
            crate::state::stop_share_tunnel(state, &saved.id).await;
        }
    } else if subdomain_changed && previous.is_some() {
        crate::state::force_reconnect_share_tunnel(
            state.clone(),
            saved.id.clone(),
            "provider_bundle_share_subdomain_changed",
        )
        .await;
    } else {
        crate::state::ensure_share_tunnel_running_for(
            state.clone(),
            &saved.id,
            "provider_bundle_share_saved",
        )
        .await;
    }
    let router_sync = sync_saved_share_to_router(state, &saved, false).await;
    let saved = state
        .shares
        .read()
        .await
        .get(&saved.id)
        .cloned()
        .unwrap_or(saved);
    emit_share_event(
        state,
        "share.changed",
        &saved,
        "provider_bundle_share_saved",
    );
    Ok(Some((saved, router_sync)))
}

pub(in crate::api) async fn web_save_provider_share(
    state: &ServerState,
    args: &Value,
    operator: Option<String>,
) -> Result<(Share, RouterSyncReport), ApiError> {
    let value = web_payload(args, &["params", "input"]);
    reject_retired_share_input_fields(value)?;
    if [
        "capabilityPolicy",
        "capabilityConsent",
        "grantCapabilityEdits",
    ]
    .iter()
    .any(|key| value.get(*key).is_some_and(|v| !v.is_null()))
    {
        return Err(ApiError::conflict_code(
            "CAPABILITY_UPGRADE_REQUIRED",
            "Use the Share permissions editor to preview and save media and tool permissions.",
        ));
    }
    let grok_media_policy = web_optional_deserialize(value, "grokMediaPolicy")?;
    let share_id = web_arg_string_any(value, &["shareId", "share_id", "id"])?;
    state
        .refresh_share_account_quota(&share_id)
        .await
        .map_err(ApiError::internal)?;
    let expected_account_cycle = web_optional_deserialize::<
        crate::domain::sharing::quota_cycle::AccountQuotaCycle,
    >(value, "expectedAccountCycle")?;
    let expected_config_revision = web_optional_i64(
        value,
        &["expectedConfigRevision", "expected_config_revision"],
    )
    .and_then(|revision| u64::try_from(revision).ok())
    .ok_or_else(|| ApiError::bad_request("expectedConfigRevision is required"))?;
    let subdomain = web_arg_string_any(value, &["subdomain"])?;
    let description = web_optional_string_any(value, &["description"]);
    // An omitted flag keeps the current access rather than closing it.
    let free_access = web_share_free_access(value)?;
    let user_grants =
        web_optional_deserialize::<BTreeMap<String, ShareUserGrant>>(value, "userGrants")?
            .unwrap_or_default();
    let user_usage_edits =
        web_optional_deserialize::<BTreeMap<String, ShareUserUsageEdit>>(value, "userUsageEdits")?;
    let resume = web_optional_deserialize::<bool>(value, "resume")?.unwrap_or(false);
    let share_usage_edit =
        web_optional_deserialize::<ShareTotalUsageEdit>(value, "shareUsageEdit")?;
    // Fail fast, before the remote subdomain claim below can produce an
    // external side effect.  The authoritative write still happens inside the
    // quota lock so a concurrent invocation cannot interleave with it.
    if share_usage_edit.as_ref().is_some_and(|edit| {
        edit.action == ShareUserUsageEditAction::Set && edit.tokens_used.is_none()
    }) {
        return Err(ApiError::bad_request(
            "shareUsageEdit.tokensUsed is required for action set",
        ));
    }
    let token_limit = web_optional_i64(value, &["tokenLimit", "token_limit"])
        .ok_or_else(|| ApiError::bad_request("tokenLimit is required"))?;
    let parallel_limit = web_optional_i64(value, &["parallelLimit", "parallel_limit"])
        .ok_or_else(|| ApiError::bad_request("parallelLimit is required"))?;
    let expires_at = web_arg_string_any(value, &["expiresAt", "expires_at"])?;

    let reference_guard = state.lock_reference_mutations().await;
    let usage_for_quota = state.usage.read().await.clone();
    let mut staged = state.shares.read().await.clone();
    let current = staged
        .get(&share_id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("share not found"))?;
    if current.config_revision != expected_config_revision {
        return Err(ApiError::conflict_code(
            "tokenswitch_share_revision_conflict",
            format!(
                "Share changed since this editor was opened (expected revision {}, current revision {})",
                expected_config_revision, current.config_revision
            ),
        ));
    }
    let subdomain_changed = current.tunnel_subdomain.as_deref() != Some(subdomain.as_str());
    let was_running = current.enabled && current.status == "active";

    let previous_total = current.tokens_used;
    let patch = ShareSettingsPatch {
        expected_account_cycle: expected_account_cycle.clone(),
        description: Some(description),
        free_access,
        token_limit: Some(token_limit),
        parallel_limit: Some(parallel_limit),
        expires_at: Some(expires_at),
        user_grants: Some(user_grants),
        grok_media_policy,
        ..ShareSettingsPatch::default()
    };
    staged
        .update_subdomain(&share_id, subdomain.clone())
        .map_err(map_share_patch_error)?;
    staged
        .apply_settings_patch_with_usage(
            &share_id,
            patch.clone(),
            &usage_for_quota,
            crate::infra::time::now_ms() as i64,
        )
        .map_err(map_share_patch_error)?;
    // Reject an impossible baseline before the remote subdomain claim below can
    // produce an external side effect.  This pass is validation only: the
    // authoritative rebase is written inside the quota lock, against the locked
    // Usage snapshot and the commit timestamp, so a request that lands between
    // this check and the commit still counts on top of the operator baseline
    // and a window rollover cannot strand the rebase in a stale window.
    if let Some(edits) = user_usage_edits.as_ref() {
        staged
            .clone()
            .apply_user_usage_edits(
                &share_id,
                &current,
                edits,
                &usage_for_quota,
                crate::infra::time::now_ms() as i64,
                operator.as_deref(),
            )
            .map_err(map_share_patch_error)?;
    }
    let candidate = staged
        .get(&share_id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("share not found"))?;
    staged
        .replace_configured_share(candidate.clone())
        .map_err(map_share_patch_error)?;

    let consent = {
        let config = state.config.read().await.clone();
        preflight_share_save_with_router(state, &config, Some(&current), &candidate).await?
    };

    let mutation_share_id = share_id.clone();
    let saved = commit_share_save(state, [consent], async {
        state
        .try_mutate_share_quota_immediate(move |store, usage, applied_at_ms| {
            let share_id = mutation_share_id;
            let current = store
                .get(&share_id)
                .ok_or_else(|| ApiError::not_found("share not found"))?;
            if current.config_revision != expected_config_revision {
                return Err(ApiError::conflict_code(
                    "tokenswitch_share_revision_conflict",
                    format!(
                        "Share changed since this editor was opened (expected revision {}, current revision {})",
                        expected_config_revision, current.config_revision
                    ),
                ));
            }
            let original = current.clone();
            // Apply the validated changes to live counters, never the preflight snapshot.
            store.update_subdomain(&share_id, subdomain).map_err(map_share_patch_error)?;
            let updated = store.apply_settings_patch_with_usage_edits(
                &share_id, patch, user_usage_edits.as_ref(), usage, applied_at_ms, operator.as_deref(),
            ).map_err(map_share_patch_error)?;
            store.replace_configured_share(updated).map_err(map_share_patch_error)?;
            store.validate_account_reset_configuration(&share_id, usage, expected_account_cycle.as_ref()).map_err(map_share_patch_error)?;
            if let Some(edits) = user_usage_edits.as_ref() {
                log_share_usage_edits(&share_id, operator.as_deref(), edits);
            }
            if let Some(edit) = share_usage_edit {
                let edit = if resume { with_pending_usage(edit, previous_total, original.tokens_used) } else { edit };
                store
                    .apply_share_total_usage_edit(&share_id, &edit, applied_at_ms)
                    .map_err(map_share_patch_error)?;
                log_share_total_usage_edit(&share_id, operator.as_deref(), &edit);
            }
            if resume {
                store.resume_after_limit_edit(&original, applied_at_ms)
            } else {
                store.get(&share_id).cloned()
            }.ok_or_else(|| ApiError::not_found("share not found"))
        })
        .await
        .map_err(ApiError::internal)?
    })
    .await?;
    drop(reference_guard);
    if resume && !crate::state::should_restore_share_tunnel(&saved) {
        if was_running {
            crate::state::stop_share_tunnel(state, &saved.id).await;
        }
    } else if subdomain_changed && was_running {
        crate::state::force_reconnect_share_tunnel(
            state.clone(),
            share_id.clone(),
            "share_subdomain_changed",
        )
        .await;
    } else if resume {
        crate::state::ensure_share_tunnel_running_for(state.clone(), &saved.id, "share_resumed")
            .await;
    }
    let router_sync = sync_saved_share_to_router(state, &saved, false).await;
    let saved = state
        .shares
        .read()
        .await
        .get(&share_id)
        .cloned()
        .unwrap_or(saved);
    emit_share_event(
        state,
        "share.changed",
        &saved,
        "provider_share_settings_saved",
    );
    Ok((saved, router_sync))
}

pub(in crate::api) fn expected_client_tunnel_url(
    client_subdomain: &str,
    router_domain: &str,
) -> Option<String> {
    let client_subdomain = client_subdomain.trim();
    let router_domain = router_domain.trim();
    if client_subdomain.is_empty() || router_domain.is_empty() {
        None
    } else {
        Some(format!("https://{client_subdomain}.{router_domain}"))
    }
}

pub(in crate::api) fn web_client_tunnel_share_status(
    runtime: Option<crate::clients::router::tunnel::TunnelRuntimeStatus>,
) -> Value {
    let last_error = runtime
        .as_ref()
        .and_then(|status| status.last_error.clone());
    let tunnel_status = runtime.as_ref().map(|status| status.status.clone());
    let blocked_reason_code = runtime
        .as_ref()
        .and_then(|status| status.blocked_reason_code.clone());
    let recovery_required = runtime
        .as_ref()
        .is_some_and(|status| status.status == "blocked");
    let info = runtime.and_then(|status| {
        let tunnel_url = status.tunnel_url.clone()?;
        Some(json!({
            "tunnelUrl": tunnel_url,
            "subdomain": status.subdomain.clone().unwrap_or_default(),
            "remotePort": status.remote_port.unwrap_or(0),
            "healthy": tunnel_runtime_is_healthy(status.status.as_str()),
            "status": status.status,
            "kind": status.kind,
            "generation": status.generation,
            "desiredGeneration": status.desired_generation,
            "transportState": status.transport_state,
            "startReason": status.start_reason,
        }))
    });
    json!({
        "info": info,
        "lastError": last_error,
        "tunnelStatus": tunnel_status,
        "blockedReasonCode": blocked_reason_code,
        "recoveryRequired": recovery_required,
        "requiresOwnerLogin": false,
    })
}

pub(in crate::api) async fn web_configure_share_tunnel(
    state: &ServerState,
    args: &Value,
) -> Result<(), ApiError> {
    let value = web_payload(args, &["config", "params", "input"]);
    let domain = web_optional_string_any(value, &["domain"])
        .ok_or_else(|| ApiError::bad_request("domain is required"))?;
    let _claim = state.lock_client_tunnel_claim().await;
    let config = state.config_snapshot().await;
    if config.has_registered_router_identity() {
        // Cached settings pages may still submit an installation choice.
        return config
            .check_registered_router(&UpdateRouterConfigInput {
                domain: Some(domain),
                url: web_optional_string_any(value, &["url"]),
                api_base: web_optional_string_any(value, &["apiBase"]),
                ..Default::default()
            })
            .map_err(|error| router_update_error(error.into()));
    }
    let domain =
        crate::domain::sharing::share_router_domain::normalize_share_router_domain(&domain)
            .map_err(ApiError::bad_request)?;
    let region =
        crate::domain::sharing::share_router_domain::share_router_region_for_domain(&domain);
    let needs_url = config
        .router
        .url
        .as_deref()
        .is_none_or(|url| url.trim().is_empty());
    state
        .update_router_config(UpdateRouterConfigInput {
            domain: Some(domain.clone()),
            region: region.map(str::to_owned),
            url: needs_url.then(|| format!("https://{domain}")),
            ..Default::default()
        })
        .await
        .map_err(router_update_error)?;
    state
        .apply_ui_settings_patch_immediate(json!({ "shareRouterDomain": domain }))
        .await
        .map_err(ApiError::internal)
}

struct ClientTunnelDisplay {
    runtime: Option<crate::clients::router::tunnel::TunnelRuntimeStatus>,
    current_spec: bool,
    expected_url: Option<String>,
}

impl ClientTunnelDisplay {
    // A stopped or disconnected tunnel can still carry its last published origin.
    fn public_url(&self) -> Option<&str> {
        self.runtime
            .as_ref()
            .filter(|_| self.current_spec)
            .and_then(|status| status.tunnel_url.as_deref())
            .filter(|url| is_public_client_origin(url))
            .or(self.expected_url.as_deref())
    }
}

// The same address is also shown before sign-in. Never pass through credentials
// or a path, query or fragment from a stored lease.
fn is_public_client_origin(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
    })
}

async fn client_tunnel_display(
    state: &ServerState,
    config: &ServerConfig,
    subdomain: &str,
) -> ClientTunnelDisplay {
    use crate::clients::router::tunnel::{client_tunnel_key, local_forward_addr};

    let settings = state.ui_settings.read().await.settings_for_frontend(config);
    let expected_url = settings["shareRouterDomain"]
        .as_str()
        .and_then(|domain| expected_client_tunnel_url(subdomain, domain))
        .filter(|url| is_public_client_origin(url));
    let runtime = state.tunnels.status(&client_tunnel_key()).await;
    let spec =
        crate::state::client_tunnel_spec_id(state, &local_forward_addr(state.bind_addr)).await;
    let current_spec = runtime.as_ref().and_then(|s| s.spec_id.as_deref()) == Some(spec.as_str());
    ClientTunnelDisplay {
        runtime,
        current_spec,
        expected_url,
    }
}

pub(in crate::api) async fn web_client_tunnel_state(state: &ServerState) -> Value {
    let config = state.config_snapshot().await;
    let subdomain = config.share_client_subdomain().unwrap_or_default();
    let display = client_tunnel_display(state, &config, subdomain).await;
    let tunnel_url = display.public_url().map(str::to_owned);
    let expected_tunnel_url = display.expected_url;
    let runtime = display
        .runtime
        .filter(|_| config.workspace.is_some() || display.current_spec);
    let owner_email = config.share_owner_email().unwrap_or_default().to_owned();
    let enabled = matches!(
        config.client.tunnel_status.as_deref(),
        Some("active") | Some("running") | Some("connected")
    ) || runtime
        .as_ref()
        .is_some_and(|status| tunnel_runtime_is_healthy(status.status.as_str()));
    if config.workspace.is_some() {
        return json!({"config":{"ownerEmail":owner_email,"subdomain":subdomain,"enabled":enabled,
            "autoStart":true,"tunnelUrl":expected_tunnel_url,"expectedUrl":expected_tunnel_url},
            "status":{"info":expected_tunnel_url.as_ref().map(|url|json!({"tunnelUrl":url,"subdomain":subdomain,
                "remotePort":0,"healthy":enabled,"status":if enabled {"connected"} else {"offline"}})),
                "lastError":null,"requiresOwnerLogin":false}});
    }
    let stopped = config.client_tunnel_stopped();
    let enabled = !stopped && crate::state::client_control_tunnel_ready(state).await;
    let mut status = web_client_tunnel_share_status(runtime.filter(|_| !stopped));
    if status["tunnelStatus"].is_null() {
        status["tunnelStatus"] = json!(config.client.tunnel_status);
    }
    if status["info"].is_object() {
        status["info"]["healthy"] = json!(enabled);
    }
    if !stopped && !enabled && status["recoveryRequired"] != true {
        let reason = if config
            .router
            .last_register_error
            .as_deref()
            .is_some_and(|error| error.starts_with("client_identity_recovery_required:"))
        {
            Some("client_identity_recovery_required")
        } else if config.client.tunnel_status.as_deref() == Some("claim_conflict") {
            Some("client_tunnel_subdomain_conflict")
        } else {
            None
        };
        if let Some(reason) = reason {
            status["recoveryRequired"] = json!(true);
            status["blockedReasonCode"] = json!(reason);
            status["tunnelStatus"] = json!("blocked");
            status["lastError"] = json!(config.router.last_register_error);
        }
    }
    let mut response = json!({
        "config": {
            "ownerEmail": owner_email,
            "subdomain": subdomain,
            "enabled": enabled,
            "autoStart": !stopped,
            "tunnelUrl": tunnel_url,
            "expectedUrl": expected_tunnel_url,
        }
    });
    if let Value::Object(ref mut map) = response {
        map.insert("status".into(), status);
    }
    response
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ShareHealthLevel {
    Healthy,
    Warning,
    Unhealthy,
}

impl ShareHealthLevel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Warning => "warning",
            Self::Unhealthy => "unhealthy",
        }
    }
}

fn tunnel_runtime_is_healthy(status: &str) -> bool {
    matches!(
        status,
        "connected" | "running" | "active" | "renewing" | "renewal_retrying"
    )
}

fn share_health_level(
    enabled: bool,
    share_status: &str,
    tunnel_status: &str,
    router_sync_error: Option<&str>,
    tunnel_error: Option<&str>,
    integrity_failed: bool,
) -> ShareHealthLevel {
    if integrity_failed || router_sync_error.is_some() {
        return ShareHealthLevel::Unhealthy;
    }
    match (enabled, share_status) {
        (false, "paused") => ShareHealthLevel::Healthy,
        // A retryable renewal error leaves the current forward active.
        (true, "active") if tunnel_status == "renewal_retrying" => ShareHealthLevel::Warning,
        (true, _) if tunnel_error.is_some() => ShareHealthLevel::Unhealthy,
        (true, "active") if tunnel_runtime_is_healthy(tunnel_status) => ShareHealthLevel::Healthy,
        _ => ShareHealthLevel::Warning,
    }
}

fn share_health_summary(
    router: ShareHealthLevel,
    client: ShareHealthLevel,
    shares: &[ShareHealthLevel],
) -> (ShareHealthLevel, usize, usize) {
    let mut overall = router.max(client);
    let mut share_issues = 0;
    for &level in shares {
        overall = overall.max(level);
        share_issues += usize::from(level != ShareHealthLevel::Healthy);
    }
    let issues = share_issues
        + usize::from(router != ShareHealthLevel::Healthy)
        + usize::from(client != ShareHealthLevel::Healthy);
    (overall, issues, share_issues)
}

#[cfg(test)]
mod share_health_tests {
    use super::{share_health_level, share_health_summary, ShareHealthLevel::*};

    #[test]
    fn active_share_requires_a_connected_tunnel() {
        let summary = |tunnel, error| {
            let level = share_health_level(true, "active", tunnel, None, error, false);
            let (overall, issues, share_issues) = share_health_summary(Healthy, Healthy, &[level]);
            (overall.as_str(), issues, share_issues)
        };
        let disconnected = [
            "starting",
            "leasing",
            "connecting",
            "waiting_client",
            "blocked",
            "retrying",
            "stopped",
            "reconnecting",
            "unknown",
            "",
        ];
        assert_eq!(
            disconnected.map(|status| summary(status, None)),
            [("warning", 1, 1); 10]
        );
        for status in ["connected", "running", "active", "renewing"] {
            assert_eq!(summary(status, None), ("healthy", 0, 0));
        }
        assert_eq!(summary("retrying", Some("failed")), ("unhealthy", 1, 1));
        assert_eq!(
            summary("renewal_retrying", Some("retry")),
            ("warning", 1, 1)
        );
    }

    #[test]
    fn paused_shares_only_count_when_faulted() {
        let paused = |sync, integrity| {
            share_health_level(
                false,
                "paused",
                "stopped",
                sync,
                Some("old error"),
                integrity,
            )
        };
        let overall = |level| share_health_summary(Healthy, Healthy, &[level]).0.as_str();
        assert_eq!(
            [
                overall(paused(None, false)),
                overall(paused(Some("sync failed"), false)),
                overall(paused(None, true)),
            ],
            ["healthy", "unhealthy", "unhealthy"]
        );
    }

    #[test]
    fn counts_each_limit_or_connection_issue() {
        let limit = |status| share_health_level(false, status, "", None, None, false);
        let shares = [limit("expired"), limit("exhausted"), limit("expired")];
        let (overall, issues, share_issues) = share_health_summary(Healthy, Healthy, &shares);
        assert_eq!((overall.as_str(), issues, share_issues), ("warning", 3, 3));
        assert_eq!(share_health_summary(Warning, Unhealthy, &shares).1, 5);
    }
}

pub(in crate::api) async fn web_share_health_status(state: &ServerState) -> Value {
    use crate::client_tunnel_provision::{
        derive_client_tunnel_claim_status, derive_client_tunnel_connectivity_status,
    };

    let config = state.config.read().await;
    let service_names = state
        .providers
        .read()
        .await
        .providers
        .iter()
        .filter_map(|stored| {
            crate::domain::providers::bundle::bundle_id(&stored.provider)
                .map(|id| (id.to_owned(), stored.provider.name.clone()))
        })
        .collect::<BTreeMap<_, _>>();
    let shares_store = state.shares.read().await;
    let ui_settings = state.ui_settings.read().await;
    let router_domain = ui_settings
        .settings_for_frontend(&config)
        .get("shareRouterDomain")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let client_runtime = state
        .tunnels
        .status(&crate::clients::router::tunnel::client_tunnel_key())
        .await;
    let tunnel_statuses = state.tunnels.statuses().await;
    let tunnel_by_key: BTreeMap<String, crate::clients::router::tunnel::TunnelRuntimeStatus> =
        tunnel_statuses
            .into_iter()
            .map(|status| (status.key.clone(), status))
            .collect();

    let router_last_error = shares_store
        .last_router_error
        .as_deref()
        .or(config.router.last_register_error.as_deref());
    let router_level = if router_last_error.is_some() {
        ShareHealthLevel::Unhealthy
    } else if shares_store.router_registered {
        ShareHealthLevel::Healthy
    } else {
        ShareHealthLevel::Warning
    };

    let client_subdomain = config
        .share_client_subdomain()
        .unwrap_or_default()
        .to_owned();
    let expected_tunnel_url = expected_client_tunnel_url(&client_subdomain, &router_domain);
    let active_tunnel_url = client_runtime
        .as_ref()
        .and_then(|status| status.tunnel_url.clone());
    let client_last_error = client_runtime
        .as_ref()
        .and_then(|status| status.last_error.clone())
        .or_else(|| {
            router_last_error
                .filter(|_| !shares_store.router_registered)
                .map(str::to_string)
        });
    let claim_status = derive_client_tunnel_claim_status(&config, router_last_error);
    let connectivity_status = derive_client_tunnel_connectivity_status(
        client_runtime.as_ref().map(|status| status.status.as_str()),
        client_last_error.as_deref(),
        claim_status,
    );
    let client_tunnel_level = match claim_status {
        "conflict" | "error" => ShareHealthLevel::Unhealthy,
        "unclaimed" => ShareHealthLevel::Warning,
        "claimed" => match connectivity_status {
            "connected" => ShareHealthLevel::Healthy,
            "connecting" => ShareHealthLevel::Warning,
            _ => ShareHealthLevel::Warning,
        },
        _ => ShareHealthLevel::Warning,
    };

    let mut share_items = Vec::new();
    let mut share_levels = Vec::with_capacity(shares_store.shares.len());
    for share in &shares_store.shares {
        let runtime =
            tunnel_by_key.get(&crate::clients::router::tunnel::share_tunnel_key(&share.id));
        let tunnel_status = runtime.map(|status| status.status.as_str()).unwrap_or("");
        let tunnel_error = share
            .integrity_error
            .as_ref()
            .map(|error| error.message.clone())
            .or_else(|| runtime.and_then(|status| status.last_error.clone()))
            .or_else(|| share.last_error.clone());
        let level = share_health_level(
            share.enabled,
            &share.status,
            tunnel_status,
            share.router_last_sync_error.as_deref(),
            tunnel_error.as_deref(),
            share.integrity_error.is_some(),
        );
        share_levels.push(level);
        share_items.push(json!({
            "id": share.id,
            "name": service_names.get(&share.provider_id)
                .or(share.display_name.as_ref())
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(&share.id),
            "status": level.as_str(),
            "shareStatus": share.status,
            "enabled": share.enabled,
            "routerLastSyncError": share.router_last_sync_error,
            "routerLastSyncedAtMs": share.router_last_synced_at_ms,
            "tunnelStatus": if tunnel_status.is_empty() { Value::Null } else { json!(tunnel_status) },
            "tunnelError": tunnel_error,
        }));
    }

    let stopped = config.client_tunnel_stopped();
    let (overall, issue_count, share_issue_count) = if stopped {
        // A deliberate stop is one installation-wide action, independent of Share count.
        (ShareHealthLevel::Warning, 1, 0)
    } else {
        share_health_summary(router_level, client_tunnel_level, &share_levels)
    };

    json!({
        "overall": overall.as_str(),
        "issueCount": issue_count,
        "shareIssueCount": share_issue_count,
        "router": {
            "status": router_level.as_str(),
            "domain": router_domain,
            "registered": shares_store.router_registered,
            "lastHeartbeatMs": shares_store.last_router_heartbeat_ms,
            "lastError": router_last_error,
        },
        "clientTunnel": {
            "status": if stopped { "warning" } else { client_tunnel_level.as_str() },
            "subdomain": client_subdomain,
            "claimStatus": claim_status,
            "connectivityStatus": if stopped { "stopped" } else { connectivity_status },
            "expectedUrl": expected_tunnel_url,
            "activeUrl": active_tunnel_url,
            "tunnelUrl": active_tunnel_url.clone().or(expected_tunnel_url.clone()),
            "lastError": client_last_error,
        },
        "shares": share_items,
    })
}

pub(in crate::api) async fn web_share_tunnel_status(
    state: &ServerState,
    share_id: &str,
) -> Result<Value, ApiError> {
    let share = state
        .shares
        .read()
        .await
        .get(share_id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("share not found"))?;
    let runtime_status = state
        .tunnels
        .status(&crate::clients::router::tunnel::share_tunnel_key(share_id))
        .await;
    let mut payload = web_client_tunnel_share_status(runtime_status);
    if let Some(object) = payload.as_object_mut() {
        object.insert("shareId".to_string(), json!(share.id));
        object.insert("status".to_string(), json!(share.status));
        if share.last_error.is_some() {
            object.insert("lastError".to_string(), json!(share.last_error));
        }
    }
    Ok(payload)
}

pub(in crate::api) async fn web_provider_type_for_binding(
    state: &ServerState,
    app: AppKind,
    provider_id: &str,
) -> Result<ProviderType, ApiError> {
    state
        .providers
        .read()
        .await
        .providers
        .iter()
        .find(|provider| provider.app == app && provider.provider.id == provider_id)
        .map(|provider| provider.provider_type)
        .ok_or_else(|| ApiError::not_found(format!("provider not found: {provider_id}")))
}

pub(in crate::api) fn web_create_backup_request(
    args: &Value,
) -> Result<Option<Json<CreateBackupRequest>>, ApiError> {
    if !web_has_payload(args) {
        return Ok(None);
    }
    let value = web_payload(args, &["input", "params"]);
    let request = serde_json::from_value::<CreateBackupRequest>(value.clone())
        .map_err(ApiError::bad_request)?;
    Ok(Some(Json(request)))
}

pub(in crate::api) fn web_client_tunnel_input(
    args: &Value,
) -> Result<UpdateClientTunnelInput, ApiError> {
    let value = web_payload(args, &["params", "input", "config"]);
    Ok(UpdateClientTunnelInput {
        tunnel_subdomain: web_optional_string_any(value, &["tunnelSubdomain", "subdomain"]),
        tunnel_status: web_optional_string_any(value, &["tunnelStatus", "status"]),
    })
}

pub(in crate::api) fn web_arg_share_id(args: &Value) -> Result<String, ApiError> {
    let value = web_payload(args, &["params", "input"]);
    web_arg_string_any(value, &["shareId", "share_id", "id"])
}

pub(in crate::api) fn web_share_with_grant_permissions(share: &Share) -> Result<Value, ApiError> {
    let mut value = serde_json::to_value(share).map_err(ApiError::internal)?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| ApiError::internal("share did not serialize as an object"))?;
    object.remove("grantCapabilities");
    if let Some(permissions) = &share.grant_capabilities {
        object.insert("grantCapabilityPolicy".into(), json!(true));
        let mut grants = share.user_grants.clone();
        for (email, grant) in &mut grants {
            if grant.manager
                != crate::domain::sharing::router_contract::ShareGrantManager::RouterShareMarket
            {
                grant.policy.allowed_operations = Some(
                    permissions
                        .get(email)
                        .map(|policy| policy.allowed_operations.clone())
                        .unwrap_or_default(),
                );
            }
        }
        object.insert(
            "userGrants".into(),
            serde_json::to_value(grants).map_err(ApiError::internal)?,
        );
    }
    Ok(value)
}

/// Read the sync state from the same snapshot as the share, without a
/// per-row lookup. Export payloads and immediate save receipts retain their
/// existing formats. A newer Router setting also survives in the stored report.
pub(in crate::api) fn web_share_status_json(
    config: &ServerConfig,
    share: &Share,
) -> Result<Value, ApiError> {
    let mut value = web_share_json(config, share)?;
    value["routerSync"] = json!(share_sync_snapshot(config, Some(share)));
    Ok(value)
}

pub(in crate::api) fn web_share_json(
    config: &ServerConfig,
    share: &Share,
) -> Result<Value, ApiError> {
    let mut value = web_share_with_grant_permissions(share)?;
    let Some(slug) = share.tunnel_subdomain.as_deref() else {
        return Ok(value);
    };
    let slug = crate::domain::router::ShareSlug::parse(slug)
        .map_err(|error| ApiError::conflict(error.to_string()))?;
    let client = config
        .share_client_subdomain()
        .ok_or_else(|| ApiError::conflict("client subdomain is not configured"))
        .and_then(|value| {
            crate::domain::router::ClientSubdomain::parse(value)
                .map_err(|error| ApiError::conflict(error.to_string()))
        })?;
    let label = format!("{slug}--{client}");
    value["shareSlug"] = json!(slug.as_str());
    value["subdomain"] = json!(label);
    if let Some(domain) = config.router.domain.as_deref() {
        value["tunnelUrl"] = json!(format!("https://{label}.{}", domain.trim()));
    }
    Ok(value)
}

pub(in crate::api) fn web_payload<'a>(args: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter().find_map(|key| args.get(*key)).unwrap_or(args)
}

pub(in crate::api) fn web_has_payload(args: &Value) -> bool {
    args.as_object().is_some_and(|object| !object.is_empty())
}

pub(in crate::api) fn web_arg_value_any<T>(args: &Value, keys: &[&str]) -> Result<T, ApiError>
where
    T: for<'de> Deserialize<'de>,
{
    let value = web_payload(args, keys).clone();
    serde_json::from_value(value).map_err(ApiError::bad_request)
}

pub(in crate::api) fn web_arg_string_any(args: &Value, keys: &[&str]) -> Result<String, ApiError> {
    web_optional_string_any(args, keys).ok_or_else(|| {
        ApiError::bad_request(format!("{} is required", keys.first().unwrap_or(&"value")))
    })
}

/// Anonymous direct access gets only the public address and a coarse state.
/// Never include a lease, diagnostics, or an upstream error in this response.
pub(in crate::api) async fn local_public_connection(
    state: &ServerState,
    config: &ServerConfig,
) -> Option<Value> {
    let subdomain = config
        .client
        .tunnel_subdomain
        .as_deref()
        .unwrap_or_default();
    let display = client_tunnel_display(state, config, subdomain).await;
    let url = display.public_url()?;
    let runtime = display.runtime.as_ref();
    let phase = runtime.map(|s| s.status.as_str());
    let status = if config.client_tunnel_stopped_with_runtime(phase) {
        "stopped"
    } else if crate::state::client_control_tunnel_ready(state).await {
        "connected"
    } else if matches!(phase, Some("retrying" | "blocked" | "failed"))
        || runtime.is_some_and(|s| s.last_error.is_some())
        || config.router.last_register_error.is_some()
        || matches!(
            config.client.tunnel_status.as_deref(),
            Some("claim_conflict" | "claim_failed")
        )
    {
        "failed"
    } else {
        "connecting"
    };
    Some(json!({"url": url, "status": status}))
}

pub(in crate::api) fn web_runtime_auth_required_payload(
    config: &ServerConfig,
    contract: &web_runtime::WebRuntimeContract,
) -> Value {
    json!({
        "mode": "client-login",
        "appMode": "server",
        "platform": "server",
        "status": "auth-required",
        "permissions": ["login"],
        "apps": ["claude", "codex", "gemini"],
        "providerContract": {
            "version": web_runtime::PROVIDER_CONTRACT_VERSION,
            "minSupported": web_runtime::PROVIDER_CONTRACT_MIN_SUPPORTED,
            "maxSupported": web_runtime::PROVIDER_CONTRACT_MAX_SUPPORTED
        },
        "auth": {
            "authenticated": false,
            "setupRequired": false,
            "ownerEmail": null,
            "methods": web_runtime_auth_methods(config)
        },
        "features": {
            "retained": contract.retained_features,
            "hidden": contract.hidden_features,
            "excluded": contract.excluded_features
        },
        "commands": contract.commands,
        "uiAutomation": {
            "allowed": contract.ui_automation_allowed
        }
    })
}

pub(in crate::api) fn web_runtime_auth_methods(config: &ServerConfig) -> Vec<&'static str> {
    crate::domain::web_auth::auth_methods(config).methods
}

pub(in crate::api) async fn web_proxy_takeover_status_json(state: &ServerState) -> Value {
    let providers = state.providers.read().await;
    fn app_takeover(
        providers: &crate::domain::providers::store::ProviderStore,
        app: AppKind,
    ) -> (bool, bool) {
        let has_provider = providers.providers.iter().any(|provider| {
            provider.app == app
                && crate::domain::providers::bundle::surface_enabled(&provider.provider)
        });
        // Server-native routing is always on for the three core apps.
        (has_provider, !has_provider)
    }

    let (claude, claude_pending) = app_takeover(&providers, AppKind::Claude);
    let (codex, codex_pending) = app_takeover(&providers, AppKind::Codex);
    let (gemini, gemini_pending) = app_takeover(&providers, AppKind::Gemini);

    json!({
        "claude": claude,
        "codex": codex,
        "gemini": gemini,
        "opencode": false,
        "openclaw": false,
        "hermes": false,
        "claude_pending": claude_pending,
        "codex_pending": codex_pending,
        "gemini_pending": gemini_pending,
    })
}

pub(in crate::api) async fn web_is_live_takeover_active(state: &ServerState) -> bool {
    let status = web_proxy_takeover_status_json(state).await;
    ["claude", "codex", "gemini"]
        .into_iter()
        .any(|app| status.get(app).and_then(Value::as_bool).unwrap_or(false))
}

pub(in crate::api) async fn web_proxy_status_json(state: &ServerState) -> Value {
    let providers = state.providers.read().await;
    let mut active_targets = Vec::new();
    for stored in providers
        .providers
        .iter()
        .filter(|provider| crate::domain::providers::bundle::surface_enabled(&provider.provider))
    {
        active_targets.push(json!({
            "app_type": stored.app.as_str(),
            "provider_id": stored.provider.id,
            "provider_name": stored.provider.name,
        }));
    }

    json!({
        "running": true,
        "address": state.bind_addr.ip().to_string(),
        "port": state.bind_addr.port(),
        "active_connections": 0,
        "total_requests": 0,
        "success_requests": 0,
        "failed_requests": 0,
        "success_rate": 100.0,
        "uptime_seconds": state.started_at.elapsed().as_secs(),
        "last_request_at": Value::Null,
        "last_error": Value::Null,
        "active_targets": active_targets,
    })
}

pub(in crate::api) fn web_optional_string_any(args: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        args.get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    })
}

pub(in crate::api) fn web_optional_bool(args: &Value, keys: &[&str]) -> Option<bool> {
    keys.iter()
        .find_map(|key| args.get(*key).and_then(Value::as_bool))
}

pub(in crate::api) fn web_optional_i64(args: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|key| {
        args.get(*key).and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_str().and_then(|value| value.trim().parse().ok()))
        })
    })
}

pub(in crate::api) fn web_optional_u64(args: &Value, keys: &[&str]) -> Option<u64> {
    web_optional_i64(args, keys).and_then(|value| (value >= 0).then_some(value as u64))
}

pub(in crate::api) fn web_optional_u32(args: &Value, keys: &[&str]) -> Option<u32> {
    web_optional_i64(args, keys).and_then(|value| u32::try_from(value).ok())
}

pub(in crate::api) fn web_optional_deserialize<T>(
    args: &Value,
    key: &str,
) -> Result<Option<T>, ApiError>
where
    T: for<'de> Deserialize<'de>,
{
    args.get(key)
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(ApiError::bad_request)
}

pub(in crate::api) fn web_share_free_access(args: &Value) -> Result<Option<bool>, ApiError> {
    Ok(web_optional_bool(args, &["freeAccess", "free_access"]))
}

fn reject_retired_share_input_fields(args: &Value) -> Result<(), ApiError> {
    if !args.is_object() {
        return Err(ApiError::bad_request("share input must be an object"));
    }
    if let Some(field) = find_retired_share_field(args) {
        return Err(ApiError::bad_request(format!(
            "retired Share field `{field}` is not accepted; use freeAccess/userGrants"
        )));
    }
    Ok(())
}

pub(in crate::api) fn web_optional_auth_provider_type(
    args: &Value,
) -> Result<Option<ProviderType>, ApiError> {
    web_optional_string_any(args, &["providerType", "provider_type", "authProvider"])
        .map(|value| web_parse_auth_provider_type(&value))
        .transpose()
}

pub(in crate::api) fn web_auth_provider_type(args: &Value) -> Result<ProviderType, ApiError> {
    web_optional_auth_provider_type(args)?
        .ok_or_else(|| ApiError::bad_request("authProvider is required"))
}

pub(in crate::api) fn web_parse_auth_provider_type(value: &str) -> Result<ProviderType, ApiError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "google_gemini_oauth" | "gemini_cli" => Ok(ProviderType::GeminiCli),
        "github_copilot" => Ok(ProviderType::GitHubCopilot),
        "codex_oauth" => Ok(ProviderType::CodexOAuth),
        "grok_oauth" => Ok(ProviderType::GrokOAuth),
        "muse_oauth" => Ok(ProviderType::MuseOAuth),
        "muse_web" => Ok(ProviderType::MuseWeb),
        "kimi_code" => Ok(ProviderType::KimiCode),
        "claude_oauth" => Ok(ProviderType::ClaudeOAuth),
        "antigravity_oauth" | "agy_oauth" => Err(ApiError::antigravity_retired()),
        "cursor_oauth" => Ok(ProviderType::CursorOAuth),
        "kiro_oauth" => Ok(ProviderType::KiroOAuth),
        "amazon_q" | "amazon-q" | "amazon_q_oauth" | "amazon-q-oauth" => {
            Ok(ProviderType::AmazonQOAuth)
        }
        other => web_parse_provider_type(other),
    }
}

pub(in crate::api) fn web_parse_provider_type(value: &str) -> Result<ProviderType, ApiError> {
    serde_json::from_value(Value::String(value.trim().to_string()))
        .map_err(|_| ApiError::bad_request(format!("invalid providerType: {value}")))
}

pub(in crate::api) fn managed_auth_provider_label(provider_type: ProviderType) -> &'static str {
    match provider_type {
        ProviderType::GitHubCopilot => "github_copilot",
        ProviderType::CodexOAuth => "codex_oauth",
        ProviderType::GrokOAuth => "grok_oauth",
        ProviderType::MuseOAuth | ProviderType::MuseWeb => provider_type.as_str(),
        ProviderType::KimiCode => "kimi_code",
        ProviderType::ClaudeOAuth => "claude_oauth",
        ProviderType::GeminiCli => "google_gemini_oauth",
        ProviderType::AntigravityOAuth => "antigravity_oauth",
        ProviderType::AgyOAuth => "agy_oauth",
        ProviderType::CursorOAuth => "cursor_oauth",
        ProviderType::KiroOAuth => "kiro_oauth",
        ProviderType::AmazonQOAuth => "amazon_q_oauth",
        ProviderType::QoderCosy => "qoder_cosy",
        ProviderType::DevinOAuth => "devin_oauth",
        ProviderType::CodeBuddyOAuth => "codebuddy_oauth",
        ProviderType::WorkBuddyOAuth => "workbuddy_oauth",
        ProviderType::TraeSolo | ProviderType::TraeRaw | ProviderType::TraeIntl => {
            provider_type.as_str()
        }
        ProviderType::DeepSeekAccount => "deepseek_account",
        _ => "unknown",
    }
}

pub(in crate::api) fn account_is_authenticated(account: &Account) -> bool {
    if account.provider_type.is_buddy_oauth() && account.needs_relogin {
        return false;
    }
    if account.provider_type == ProviderType::DevinOAuth {
        return crate::domain::devin::account_session(account).is_some();
    }
    if account.provider_type.is_retired() {
        return false;
    }
    account
        .access_token
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
        || account
            .api_key
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
        || account
            .refresh_token
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
}

pub(in crate::api) fn requires_reauthorization(account: &Account) -> bool {
    if account.provider_type == ProviderType::MuseOAuth {
        return account.needs_relogin
            || !(crate::domain::muse::can_infer(account)
                || crate::clients::oauth::muse::can_mint(
                    account,
                    crate::infra::time::now_ms() as i64,
                ));
    }
    account.needs_relogin || !account_is_authenticated(account)
}

pub(in crate::api) fn account_authenticated_at(account: &Account) -> i64 {
    account.quota_refreshed_at.unwrap_or(0)
}

pub(in crate::api) async fn web_deepseek_credential(
    state: &ServerState,
    args: &Value,
    verify_only: bool,
) -> Result<Value, ApiError> {
    let client =
        crate::clients::deepseek::DeepSeekWebClient::with_http_client(state.http_client().await);
    check_and_save_deepseek_credential(state, args, verify_only, &client).await
}

pub(in crate::api) async fn check_and_save_deepseek_credential(
    state: &ServerState,
    args: &Value,
    verify_only: bool,
    client: &crate::clients::deepseek::DeepSeekWebClient,
) -> Result<Value, ApiError> {
    use crate::clients::deepseek::client::DeepSeekClientError;
    use crate::domain::accounts::managers::{
        manager_for, normalize_deepseek_token, AccountManager,
    };
    if state.credential_persistence_degraded() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Account storage unavailable",
        ));
    }
    let kind = ProviderType::DeepSeekAccount;
    let id = web_optional_string_any(args, &["accountId"]);
    let previous = if let Some(id) = id.as_deref() {
        let store = state.accounts.read().await;
        let account = store
            .find_for_provider(kind, Some(id))
            .ok_or_else(|| ApiError::not_found("DeepSeek account not found"))?;
        Some((account.clone(), store.account_incarnation(id)))
    } else {
        None
    };
    let check_current = |store: &AccountStore| -> Result<(), ApiError> {
        if let Some((old, incarnation)) = &previous {
            if store.account_incarnation(&old.id) != *incarnation
                || !store
                    .find_for_provider(kind, Some(&old.id))
                    .is_some_and(|a| {
                        a.auth_identity_generation == old.auth_identity_generation
                            && a.token_refresh_generation == old.token_refresh_generation
                    })
            {
                return Err(ApiError::bad_request(
                    "DeepSeek account changed during verification",
                ));
            }
        }
        Ok(())
    };
    let raw = if verify_only {
        previous
            .as_ref()
            .and_then(|(account, _)| account.access_token.clone())
            .ok_or_else(|| ApiError::bad_request("DeepSeek token missing"))?
    } else {
        ["accessToken", "access_token", "token"]
            .iter()
            .find_map(|key| args[*key].as_str())
            .ok_or_else(|| ApiError::bad_request("DeepSeek token missing"))?
            .to_owned()
    };
    let token = normalize_deepseek_token(&raw).map_err(ApiError::bad_request)?;
    let wrapped = token != raw;
    let verify =
        verify_only || previous.is_some() || web_optional_bool(args, &["verify"]).unwrap_or(false);
    if verify {
        let status = match client.verify_token(&token).await {
            Ok(()) => "valid",
            Err(error) if error.is_authentication_failure() => "invalid",
            Err(
                DeepSeekClientError::WafChallenge { .. }
                | DeepSeekClientError::Upstream {
                    status_code: 403, ..
                },
            ) => "blocked",
            Err(DeepSeekClientError::Network { .. }) => "network_error",
            Err(_) => "unknown",
        };
        if verify_only {
            let store = state.accounts.read().await;
            check_current(&store)?;
            return Ok(json!({"status":status,"checkedAt":now_ms(),"needsNormalization":wrapped}));
        }
        if status != "valid" {
            return Err(ApiError::bad_request(format!(
                "DeepSeek verification failed ({status}). Credentials unchanged."
            )));
        }
    }
    let email = match &previous {
        Some((old, _)) => old.email.clone(),
        None => web_optional_string_any(args, &["email", "mobile", "identifier"]),
    };
    let input = UpsertAccountInput {
        id,
        provider_type: kind,
        email,
        access_token: Some(token),
        refresh_token: None,
        id_token: None,
        token_type: Some("Bearer".to_string()),
        api_key: None,
        extra_headers: None,
        scopes: Vec::new(),
        profile: Some(json!({ "source": "deepseek_access_token_import" })),
        raw: Some(json!({
            "source": "deepseek_access_token_import",
            "importedAtMs": now_ms(),
        })),
        subscription_level: None,
        entitlement_status: None,
        quota_percent: None,
        quota: None,
        quota_refreshed_at: None,
        quota_next_refresh_at: None,
        expires_at: None,
        rate_limited_until: None,
        last_refresh_error: None,
    };

    let guard = state.lock_managed_auth_operations().await;
    let account = state
        .try_mutate_accounts_immediate(|store| {
            check_current(store)?;
            manager_for(kind)
                .finish_login(store, input)
                .map_err(ApiError::bad_request)
        })
        .await
        .map_err(map_account_write_error)??;
    drop(guard);
    if previous.is_some() {
        let state = state.clone();
        let id = account.id.clone();
        tokio::spawn(async move {
            use crate::api::provider_health_scheduler::{
                probe_provider_and_record, project_recorded_probe_to_active_shares,
                ProviderProbeTarget,
            };
            let providers: Vec<_> = state
                .providers
                .read()
                .await
                .providers
                .iter()
                .filter(|p| {
                    crate::domain::providers::runtime::managed_account_binding_with_generation(p)
                        == Some((kind, id.as_str(), account.auth_identity_generation))
                })
                .cloned()
                .collect();
            let config = web_provider_health_check_config(&state).await;
            for provider in providers {
                if let Ok(probe) = probe_provider_and_record(
                    &state,
                    &provider,
                    &config,
                    "tokenswitch-manual",
                    ProviderProbeTarget::TestModel,
                )
                .await
                {
                    let _ = project_recorded_probe_to_active_shares(
                        &state,
                        &provider,
                        &probe,
                        "tokenswitch-manual",
                    )
                    .await;
                }
            }
        });
    }
    let accounts = state.accounts.read().await;
    Ok(deepseek_account_json(
        &account,
        managed_auth_default_account_id(&accounts, kind),
    ))
}

pub(in crate::api) fn deepseek_account_status_json(accounts: &AccountStore) -> Value {
    let matching = accounts
        .accounts
        .iter()
        .filter(|account| account.provider_type == ProviderType::DeepSeekAccount)
        .collect::<Vec<_>>();
    let default_account_id = matching.first().map(|account| account.id.as_str());
    let mapped = matching
        .iter()
        .map(|account| deepseek_account_json(account, default_account_id))
        .collect::<Vec<_>>();
    json!({
        "authenticated": matching
            .iter()
            .any(|account| account_is_authenticated(account)),
        "default_account_id": default_account_id,
        "accounts": mapped,
    })
}

pub(in crate::api) fn deepseek_account_json(
    account: &Account,
    default_account_id: Option<&str>,
) -> Value {
    json!({
        "id": account.id,
        "login": account.email.clone().unwrap_or_else(|| account.id.clone()),
        "authenticated_at": account_authenticated_at(account),
        "is_default": default_account_id == Some(account.id.as_str()),
        "has_password": false,
        "credential_kind": "access_token",
    })
}

#[cfg(test)]
mod managed_auth_provider_label_tests {
    use super::*;

    #[test]
    fn managed_accounts_report_reauthorization_and_allow_muse_key_reissue() {
        use ProviderType::*;
        for product in [
            ClaudeOAuth,
            CodexOAuth,
            GrokOAuth,
            KimiCode,
            GitHubCopilot,
            KiroOAuth,
            AmazonQOAuth,
            MuseOAuth,
            MuseWeb,
            QoderCosy,
            DevinOAuth,
            TraeSolo,
            TraeRaw,
            TraeIntl,
            CodeBuddyOAuth,
            WorkBuddyOAuth,
        ] {
            let mut account: Account = serde_json::from_value(json!({
                "providerType":product,"id":"fixture","accessToken":"fixture"
            }))
            .unwrap();
            for expired in [false, true] {
                account.needs_relogin = expired;
                assert_eq!(
                    map_managed_auth_account(&account, product.as_str(), None)
                        ["requiresReauthorization"],
                    expired,
                    "{product:?}"
                );
            }
            if product == MuseOAuth {
                account.access_token = None;
                account.needs_relogin = false;
                account.raw = Some(json!({"museDeviceAccessToken":"dca:fixture"}));
                let summary = map_managed_auth_account(&account, product.as_str(), None);
                assert_eq!(summary["museCredentials"]["canReissue"], true);
                assert_eq!(summary["requiresReauthorization"], false);
            }
        }
    }

    #[test]
    fn canonical_free_access_is_read_directly() {
        assert_eq!(
            web_share_free_access(&json!({ "freeAccess": true })).unwrap(),
            Some(true)
        );
        assert_eq!(
            web_share_free_access(&json!({ "freeAccess": false })).unwrap(),
            Some(false)
        );
        assert_eq!(web_share_free_access(&json!({})).unwrap(), None);
    }

    #[test]
    fn agy_and_antigravity_keep_distinct_auth_provider_labels() {
        assert_eq!(
            managed_auth_provider_label(ProviderType::AntigravityOAuth),
            "antigravity_oauth"
        );
        assert_eq!(
            managed_auth_provider_label(ProviderType::AgyOAuth),
            "agy_oauth"
        );
        assert_eq!(
            managed_auth_provider_label(ProviderType::DeepSeekAccount),
            "deepseek_account"
        );
        assert_eq!(
            managed_auth_provider_label(ProviderType::KimiCode),
            "kimi_code"
        );
        assert_eq!(
            managed_auth_provider_label(ProviderType::QoderCosy),
            "qoder_cosy"
        );
        assert_eq!(
            managed_auth_provider_label(ProviderType::CodeBuddyOAuth),
            "codebuddy_oauth"
        );
        assert_eq!(
            managed_auth_provider_label(ProviderType::TraeSolo),
            "trae_solo"
        );
        assert_eq!(
            web_parse_auth_provider_type("kimi_code").unwrap(),
            ProviderType::KimiCode
        );
        assert_eq!(
            web_parse_auth_provider_type("qoder_cosy").unwrap(),
            ProviderType::QoderCosy
        );
        assert_eq!(
            managed_auth_provider_label(ProviderType::AmazonQOAuth),
            "amazon_q_oauth"
        );
        for alias in ["amazon_q", "amazon-q", "amazon_q_oauth", "amazon-q-oauth"] {
            assert_eq!(
                web_parse_auth_provider_type(alias).unwrap(),
                ProviderType::AmazonQOAuth
            );
        }
    }

    #[test]
    fn deepseek_status_maps_real_account_store_records() {
        let accounts: AccountStore = serde_json::from_value(json!({
            "accounts": [
                {
                    "id": "deepseek-1",
                    "providerType": "deepseek_account",
                    "email": "owner@example.com",
                    "accessToken": "deepseek-token"
                },
                {
                    "id": "codex-1",
                    "providerType": "codex_oauth",
                    "accessToken": "codex-token"
                }
            ]
        }))
        .expect("account store");

        let status = deepseek_account_status_json(&accounts);

        assert_eq!(status["authenticated"], true);
        assert_eq!(status["default_account_id"], "deepseek-1");
        assert_eq!(status["accounts"].as_array().map(Vec::len), Some(1));
        assert_eq!(status["accounts"][0]["id"], "deepseek-1");
        assert_eq!(status["accounts"][0]["login"], "owner@example.com");
        assert_eq!(status["accounts"][0]["is_default"], true);
        assert_eq!(status["accounts"][0]["has_password"], false);
        assert_eq!(status["accounts"][0]["credential_kind"], "access_token");
    }

    #[test]
    fn codex_default_account_uses_explicit_active_selection() {
        let accounts: AccountStore = serde_json::from_value(json!({
            "accounts": [
                {
                    "id": "codex-first",
                    "providerType": "codex_oauth",
                    "accessToken": "first-token"
                },
                {
                    "id": "codex-active",
                    "providerType": "codex_oauth",
                    "accessToken": "active-token"
                }
            ],
            "activeCodexOauthAccountId": "codex-active"
        }))
        .expect("account store");

        assert_eq!(
            managed_auth_default_account_id(&accounts, ProviderType::CodexOAuth),
            Some("codex-active")
        );
    }

    #[test]
    fn provider_quota_rejects_an_account_from_another_auth_provider() {
        let account: Account = serde_json::from_value(json!({
            "id": "gemini-account",
            "providerType": "gemini_cli",
            "accessToken": "gemini-token"
        }))
        .expect("account");

        let error = ensure_provider_quota_account_type(&account, ProviderType::CodexOAuth)
            .expect_err("Codex quota must reject a Gemini account id");
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.message.contains("codex_oauth"));
    }
}

pub(in crate::api) fn managed_auth_default_account_id(
    accounts: &AccountStore,
    provider_type: ProviderType,
) -> Option<&str> {
    if provider_type == ProviderType::CodexOAuth {
        return accounts
            .active_codex_oauth_account()
            .map(|account| account.id.as_str());
    }
    accounts
        .accounts
        .iter()
        .find(|account| account.provider_type == provider_type)
        .map(|account| account.id.as_str())
}

fn subscription_expiry_rfc3339(timestamp_ms: Option<i64>) -> Option<String> {
    timestamp_ms.and_then(|timestamp_ms| {
        chrono::DateTime::<chrono::Utc>::from_timestamp_millis(timestamp_ms)
            .map(|timestamp| timestamp.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    })
}

pub(in crate::api) fn map_managed_auth_account(
    account: &Account,
    provider_label: &str,
    default_account_id: Option<&str>,
) -> Value {
    let workspaces = crate::domain::accounts::store::codex_workspace_options(account);
    let selected_workspace_id =
        crate::domain::accounts::store::effective_codex_workspace_id(account);
    use crate::domain::accounts::subscription_expiry::{
        automatic_subscription_expires_at_ms, recurring_subscription_expires_at_ms,
        resolved_subscription_expiry_at, supports_manual_expiry, SubscriptionExpirySource,
    };

    let now_ms = crate::infra::time::now_ms().min(i64::MAX as u128) as i64;
    let subscription_expiry = resolved_subscription_expiry_at(account, now_ms);
    let supports_manual = supports_manual_expiry(subscription_expiry.capability);
    let legacy_manual_expires_at = supports_manual
        .then_some(account.manual_subscription_expires_at_ms)
        .flatten()
        .and_then(|timestamp_ms| subscription_expiry_rfc3339(Some(timestamp_ms)));
    let rule_next_expires_at = supports_manual
        .then(|| recurring_subscription_expires_at_ms(account, now_ms))
        .flatten()
        .and_then(|timestamp_ms| subscription_expiry_rfc3339(Some(timestamp_ms)));
    let automatic_expires_at = automatic_subscription_expires_at_ms(account)
        .and_then(|timestamp_ms| subscription_expiry_rfc3339(Some(timestamp_ms)));
    let effective_expires_at = subscription_expiry_rfc3339(subscription_expiry.expires_at_ms);
    let expiry_source = subscription_expiry.source.map(|source| match source {
        SubscriptionExpirySource::Automatic => "automatic",
        SubscriptionExpirySource::RecurringRule => "recurring_rule",
        SubscriptionExpirySource::LegacyManual => "manual",
    });
    let expiry_kind = subscription_expiry.source.map(|source| match source {
        SubscriptionExpirySource::Automatic => "subscription",
        SubscriptionExpirySource::RecurringRule => "recurring_billing_period",
        SubscriptionExpirySource::LegacyManual => "billing_period",
    });
    let qoder = (account.provider_type == ProviderType::QoderCosy)
        .then(|| crate::domain::qoder::QoderAccountProfile::parse(account.profile.as_ref()).ok())
        .flatten()
        .map(|profile| {
            json!({
                "site": profile.site,
                "credentialRail": profile.credential_rail,
            })
        });
    let buddy = account
        .provider_type
        .is_buddy_oauth()
        .then(|| {
            crate::domain::codebuddy::CodeBuddyAccountProfile::parse_for(
                account.provider_type,
                account.profile.as_ref(),
            )
            .ok()
        })
        .flatten()
        .map(|profile| {
            let mut buddy = json!({ "site": profile.site });
            // Older clients use the desktop guide alone. The server rechecks
            // binding, identity and upstream status separately for every write.
            if account.provider_type == ProviderType::CodeBuddyOAuth
                && crate::domain::accounts::checkin::unsupported_reason(account).is_none()
            {
                buddy["checkinGuide"] = json!(true);
                buddy["checkinSupported"] = json!(true);
            }
            buddy
        });
    let mut summary = json!({
        "requiresReauthorization": requires_reauthorization(account),
        "entitlementStatus":account.entitlement_status,
        "id": account.id,
        "provider": provider_label,
        "authIdentityGeneration": account.auth_identity_generation,
        "login": account.email.clone().unwrap_or_else(|| account.id.clone()),
        "email": account.email,
        "subscriptionLevel": crate::api::types::account_subscription_level_public_view(account),
        "displayName": crate::domain::codebuddy::buddy_account_display_name(account),
        "avatar_url": Value::Null,
        "authenticated_at": account_authenticated_at(account),
        "is_default": default_account_id == Some(account.id.as_str()),
        "github_domain": "github.com",
        "workspaces": workspaces,
        "selected_workspace_id": selected_workspace_id,
        "qoder": qoder,
        "buddy": buddy,
        "subscriptionExpiry": {
            "capability": subscription_expiry.capability,
            "rule": if supports_manual { account.manual_subscription_expiry_rule.as_ref() } else { None },
            "ruleNextExpiresAt": rule_next_expires_at,
            "automaticExpiresAt": automatic_expires_at,
            "legacyManualExpiresAt": legacy_manual_expires_at,
            "manualExpiresAt": legacy_manual_expires_at,
            "effectiveExpiresAt": effective_expires_at,
            "source": expiry_source,
            "kind": expiry_kind,
        }
    });
    let profile = account.profile.as_ref().unwrap_or(&Value::Null);
    let raw = account.raw.as_ref().unwrap_or(&Value::Null);
    if account.provider_type == ProviderType::GitHubCopilot {
        if let Some(domain) = profile["githubDomain"]
            .as_str()
            .or_else(|| raw["githubDomain"].as_str())
            .and_then(|d| crate::clients::oauth::copilot_device::normalize_github_domain(d).ok())
        {
            summary["github_domain"] = json!(domain);
        }
    }
    summary["canReauthorize"] = json!(match account.provider_type {
        ProviderType::ClaudeOAuth =>
            profile["credentialCapability"] != "access_only_setup_token"
                && !account.id.starts_with("claude-oauth-")
                && !(account.refresh_token.is_none()
                    && crate::domain::accounts::oauth::claude_scope_is_inference_only(Some(
                        &account.scopes.join(" ")
                    ))),
        ProviderType::MuseOAuth =>
            crate::clients::oauth::muse::device_token(account).is_some() && account.email.is_some(),
        ProviderType::MuseWeb => false,
        ProviderType::QoderCosy => qoder_reauthorization_machine(account).is_some(),
        ProviderType::KiroOAuth => {
            let method = crate::clients::oauth::kiro::account_auth_kind(account);
            let social = profile["provider"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            if method == "social" && matches!(social.as_str(), "google" | "github") {
                summary["kiroLoginProvider"] = json!(social);
            }
            if crate::domain::providers::kiro::is_enterprise_auth_method(method) {
                [
                    "/userId",
                    "/user_id",
                    "/sub",
                    "/tokenResponse/sub",
                    "/tokenResponse/userId",
                    "/kiroUsageLimits/userInfo/userId",
                ]
                .iter()
                .any(|path| {
                    raw.pointer(path)
                        .or_else(|| profile.pointer(path))
                        .and_then(Value::as_str)
                        .is_some()
                })
            } else {
                (method == "builder_id" || summary["kiroLoginProvider"].is_string())
                    && (account
                        .email
                        .as_deref()
                        .is_some_and(|email| !email.trim().is_empty())
                        || kiro_personal_ids(account.raw.as_ref()).next().is_some())
            }
        }
        _ => true,
    });
    if account.provider_type == ProviderType::ClaudeOAuth {
        summary["limitResetsSupported"] = json!(
            crate::domain::accounts::claude_limit_resets::supported(account)
        );
    }
    if account.provider_type == ProviderType::KiroOAuth {
        summary["kiroOrganization"] =
            json!(crate::domain::providers::kiro::is_enterprise_auth_method(
                crate::clients::oauth::kiro::account_auth_kind(account)
            ));
    }
    if account.provider_type == ProviderType::MuseOAuth {
        let now = crate::infra::time::now_ms() as i64;
        summary["museCredentials"] = json!({
            "canInfer":crate::domain::muse::can_infer(account),
            "keyRejected":crate::domain::muse::key_rejected(account),
            "deviceRevoked":account.profile.as_ref().is_some_and(|p|p["deviceRevoked"]==true),
            "canReissue":!account.needs_relogin && crate::clients::oauth::muse::can_mint(account,now),
            "expiresAtMs":crate::clients::oauth::muse::device_expiry(account),
            "issuanceFailed":account.last_refresh_error.is_some()
        });
    }
    if matches!(
        account.provider_type,
        ProviderType::MuseOAuth | ProviderType::MuseWeb
    ) {
        let quota = crate::api::types::account_quota_public_view(account, account.quota.as_ref());
        let tiers = quota.as_ref().map(|q| {
            q.tiers
                .iter()
                .filter(|t| matches!(t.name.as_str(), "weekly" | "window"))
                .map(|t| {
                    let info=q.extra_usage.as_ref().unwrap_or(&Value::Null);
                    let code=account.provider_type==ProviderType::MuseOAuth;
                    let observed=if code {info[&t.name]["observedAtMs"].as_i64()}else{account.quota_refreshed_at};
                    let stale=code && crate::domain::muse::window_stale(&t.name,t.resets_at,info,crate::infra::time::now_ms() as i64);
                    json!({"name":t.name,"utilization":if stale {None}else{t.utilization},"resetsAt":t.resets_at,
                        "observedAtMs":observed,"stale":stale,"windowDurationMins":info[&t.name]["windowDurationMins"].as_u64()})
                })
                .collect::<Vec<_>>()
        });
        let extra=quota.as_ref().and_then(|q|q.extra_usage.as_ref()).map(|v|json!({
            "resetText":v["resetText"].as_str(),"balance":v["balance"].as_str(),"extraUsedPercent":v["extraUsedPercent"].as_f64()
        }));
        summary["museQuota"] =
            json!({"tiers":tiers,"extra":extra,"observedAtMs":account.quota_refreshed_at});
        if let Some(health) = account.profile.as_ref().and_then(|p| p.get("museHealth")) {
            summary["museHealth"] = json!({"authentication":health["authentication"].as_str(),
                "workspace":health["workspace"].as_str(),"page":health["page"].as_str(),"observedAtMs":health["observedAtMs"].as_i64()});
        }
    }
    if account.provider_type.is_buddy_oauth() && account.needs_relogin {
        let failure = account
            .raw
            .as_ref()
            .and_then(|raw| raw.get("buddyRefreshFailure"));
        summary["reauthorizationReason"] = json!(match failure.and_then(|f| f["code"].as_str()) {
            Some("invalid_grant") => "invalid_grant",
            _ => "authorization_required",
        });
        summary["reauthorizationSinceMs"] = json!(failure.and_then(|f| f["atMs"].as_i64()));
    }
    if account.provider_type == ProviderType::DevinOAuth {
        summary["displayName"] = account
            .profile
            .as_ref()
            .and_then(|profile| profile["displayName"].as_str())
            .filter(|value| !value.trim().is_empty())
            .map(|value| json!(value))
            .unwrap_or(Value::Null);
    }
    summary
}

pub(in crate::api) fn managed_auth_is_cli_oauth_flow(oauth_flow_mode: Option<&str>) -> bool {
    matches!(
        oauth_flow_mode
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("cli") | Some("cli_manual") | Some("browser") | Some("cli_oauth") | Some("clioauth")
    )
}

pub(in crate::api) fn web_managed_auth_redirect_uri(
    state: &ServerState,
    headers: &HeaderMap,
    args: &Value,
    provider_type: ProviderType,
    oauth_flow_mode: Option<&str>,
) -> String {
    if provider_type == ProviderType::CodexOAuth && managed_auth_is_cli_oauth_flow(oauth_flow_mode)
    {
        return crate::domain::accounts::oauth::CODEX_CLI_REDIRECT_URI.to_string();
    }
    if provider_type == ProviderType::ClaudeOAuth
        && matches!(
            oauth_flow_mode
                .map(str::trim)
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("web_paste") | Some("webpaste")
        )
    {
        return CLAUDE_WEB_PASTE_REDIRECT_URI.to_string();
    }
    if provider_type == ProviderType::GrokOAuth {
        return XAI_LOOPBACK_REDIRECT_URI.to_string();
    }
    if let Some(uri) = web_optional_string_any(args, &["redirectUri", "redirect_uri"]) {
        return uri;
    }
    if let Some(host) = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get(header::HOST))
    {
        if let Ok(host_str) = host.to_str() {
            let scheme = headers
                .get("x-forwarded-proto")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("http");
            return format!("{scheme}://{host_str}/api/accounts/login/callback");
        }
    }
    default_account_login_redirect_uri(state)
}

pub(in crate::api) fn map_managed_auth_device_code(
    provider_label: &str,
    device_code: &str,
    user_code: &str,
    verification_uri: &str,
    expires_in: u64,
    interval: u64,
) -> Value {
    json!({
        "flow": "device",
        "provider": provider_label,
        "device_code": device_code,
        "user_code": user_code,
        "verification_uri": verification_uri,
        "expires_in": expires_in,
        "interval": interval,
    })
}

pub(in crate::api) fn map_managed_auth_browser_login(
    provider_label: &str,
    login: &OAuthLoginStart,
    cli_prefix: bool,
    expires_in: u64,
    interval: u64,
) -> Value {
    let device_code = if cli_prefix {
        format!("manual:{}", login.session_id)
    } else {
        login.state.clone()
    };
    json!({
        "flow": if cli_prefix { "cli_manual" } else { "browser" },
        "session_id": login.session_id,
        "provider": provider_label,
        "device_code": device_code,
        "user_code": "",
        "verification_uri": login.authorize_url,
        "expires_in": expires_in,
        "interval": interval,
    })
}

pub(in crate::api) async fn web_managed_auth_account_by_id(
    state: &ServerState,
    account_id: &str,
    provider_label: &str,
) -> Result<Value, ApiError> {
    let accounts = state.accounts.read().await;
    let account = accounts
        .accounts
        .iter()
        .find(|account| {
            account.id == account_id
                && managed_auth_provider_label(account.provider_type) == provider_label
        })
        .ok_or_else(|| ApiError::not_found("account not found"))?;
    let default_account_id = managed_auth_default_account_id(&accounts, account.provider_type);
    Ok(map_managed_auth_account(
        account,
        provider_label,
        default_account_id,
    ))
}

pub(in crate::api) async fn web_managed_auth_start_login(
    state: ServerState,
    headers: HeaderMap,
    args: &Value,
) -> Result<Value, ApiError> {
    let provider_type = web_auth_provider_type(args)?;
    crate::domain::accounts::oauth::ensure_oauth_available(provider_type)
        .map_err(ApiError::bad_request)?;
    let provider_label = managed_auth_provider_label(provider_type);
    let oauth_flow_mode = web_optional_string_any(args, &["oauthFlowMode", "oauth_flow_mode"]);
    let oauth_flow_mode_ref = oauth_flow_mode.as_deref();
    if provider_type == ProviderType::CodexOAuth
        && managed_auth_is_cli_oauth_flow(oauth_flow_mode_ref)
    {
        require_secure_manual_cli_origin(&state, &headers).await?;
    }

    let target: ReauthorizationRequest =
        serde_json::from_value(args.clone()).map_err(ApiError::bad_request)?;
    match provider_type {
        ProviderType::GitHubCopilot => {
            let response = start_copilot_device_login(
                State(state),
                headers,
                Json(StartCopilotDeviceLoginRequest {
                    target,
                    github_domain: web_optional_string_any(
                        args,
                        &["githubDomain", "github_domain"],
                    ),
                }),
            )
            .await?
            .0;
            Ok(map_managed_auth_device_code(
                provider_label,
                &response.device.device_code,
                &response.device.user_code,
                &response.device.verification_uri,
                response.device.expires_in,
                response.device.interval,
            ))
        }
        ProviderType::KiroOAuth => {
            if args["kiroLoginProvider"] == "organization" {
                return kiro_organization::start(&state, &headers, target).await;
            }
            let response = start_kiro_device_login(
                State(state),
                headers,
                Json(StartKiroDeviceLoginRequest {
                    target,
                    region: web_optional_string_any(args, &["region"]),
                    start_url: web_optional_string_any(args, &["startUrl", "start_url"]),
                    issuer_url: web_optional_string_any(args, &["issuerUrl", "issuer_url"]),
                    login_provider: web_optional_string_any(
                        args,
                        &["kiroLoginProvider", "kiro_login_provider", "loginProvider"],
                    ),
                }),
            )
            .await?
            .0;
            Ok(map_managed_auth_device_code(
                provider_label,
                &response.device.device_code,
                &response.device.user_code,
                &response.device.verification_uri,
                response.device.expires_in,
                response.device.interval,
            ))
        }
        ProviderType::AmazonQOAuth => {
            let response = start_amazon_q_device_login(
                State(state),
                headers,
                Json(StartAmazonQDeviceLoginRequest { target }),
            )
            .await?
            .0;
            Ok(map_managed_auth_device_code(
                provider_label,
                &response.device.device_code,
                &response.device.user_code,
                &response.device.verification_uri,
                response.device.expires_in,
                response.device.interval,
            ))
        }
        ProviderType::MuseOAuth => {
            let response = start_muse_device_login(
                State(state),
                headers,
                Json(StartMuseDeviceLoginRequest { target }),
            )
            .await?
            .0;
            Ok(map_managed_auth_device_code(
                provider_label,
                &response.device.device_code,
                &response.device.user_code,
                &response.device.verification_uri,
                response.device.expires_in,
                response.device.interval,
            ))
        }
        ProviderType::KimiCode => {
            let response = start_kimi_device_login(
                State(state),
                headers,
                Json(StartKimiDeviceLoginRequest { target }),
            )
            .await?
            .0;
            Ok(map_managed_auth_device_code(
                provider_label,
                &response.device.device_code,
                &response.device.user_code,
                &response.device.verification_uri,
                response.device.expires_in,
                response.device.interval,
            ))
        }
        ProviderType::DevinOAuth => {
            super::super::devin::start_login(&state, &headers, target).await
        }
        ProviderType::QoderCosy => {
            let site = web_optional_string_any(args, &["qoderSite", "qoder_site", "site"]);
            let response = start_qoder_device_login(
                State(state),
                headers,
                Json(StartQoderDeviceLoginRequest { target, site }),
            )
            .await?
            .0;
            Ok(json!({
                "flow": "device",
                "provider": provider_label,
                "device_code": response.device.device_code,
                "state": response.device.state,
                "user_code": "",
                "verification_uri": response.device.verification_uri_complete,
                "verification_uri_complete": response.device.verification_uri_complete,
                "expires_in": response.device.expires_in,
                "interval": response.device.interval,
                "site": response.device.site,
            }))
        }
        ProviderType::CodeBuddyOAuth | ProviderType::WorkBuddyOAuth => {
            let site = crate::domain::codebuddy::CodeBuddySite::parse(
                web_optional_string_any(
                    args,
                    &[
                        "workBuddySite",
                        "codeBuddySite",
                        "codebuddySite",
                        "codebuddy_site",
                        "site",
                    ],
                )
                .as_deref()
                .unwrap_or("intl"),
            )
            .map_err(ApiError::bad_request)?;
            let response = start_buddy_login(
                provider_type,
                State(state),
                headers,
                Json(StartCodeBuddyLoginRequest {
                    target,

                    site: site.as_str().to_string(),
                }),
            )
            .await?
            .0;
            Ok(json!({
                "flow": "browser",
                "provider": provider_label,
                "device_code": response.login.flow_id,
                "user_code": "",
                "verification_uri": response.login.auth_url,
                "expires_in": response.login.expires_in,
                "interval": response.login.interval,
                "site": response.login.site,
            }))
        }
        ProviderType::TraeSolo | ProviderType::TraeRaw | ProviderType::TraeIntl => {
            let response = start_trae_login(
                State(state),
                headers,
                Json(StartTraeLoginRequest {
                    target,
                    provider_type: Some(provider_type),
                }),
            )
            .await?
            .0;
            Ok(json!({
                "flow": "browser",
                "provider": provider_label,
                "device_code": response.login.flow_id,
                "user_code": "",
                "verification_uri": response.login.auth_url,
                "expires_in": response.login.expires_in,
                "interval": 2,
            }))
        }
        ProviderType::CodexOAuth if !managed_auth_is_cli_oauth_flow(oauth_flow_mode_ref) => {
            let response = start_codex_device_login(
                State(state),
                headers,
                Json(StartCodexDeviceLoginRequest { target }),
            )
            .await?
            .0;
            Ok(map_managed_auth_device_code(
                provider_label,
                &response.device.device_code,
                &response.device.user_code,
                &response.device.verification_uri,
                response.device.expires_in,
                response.device.interval,
            ))
        }
        _ => {
            let redirect_uri = Some(web_managed_auth_redirect_uri(
                &state,
                &headers,
                args,
                provider_type,
                oauth_flow_mode_ref,
            ));
            let response = start_account_login(
                State(state),
                headers,
                Json(StartAccountLoginRequest {
                    target,
                    provider_type,
                    redirect_uri,
                }),
            )
            .await?
            .0;
            let (expires_in, interval, cli_prefix) = match provider_type {
                ProviderType::CodexOAuth => {
                    (300, 2, managed_auth_is_cli_oauth_flow(oauth_flow_mode_ref))
                }
                ProviderType::CursorOAuth => (300, 2, false),
                _ => (300, 5, false),
            };
            Ok(map_managed_auth_browser_login(
                provider_label,
                &response.login,
                cli_prefix,
                expires_in,
                interval,
            ))
        }
    }
}

pub(in crate::api) async fn web_managed_auth_poll_for_account(
    state: ServerState,
    headers: HeaderMap,
    args: &Value,
) -> Result<Value, ApiError> {
    let provider_type = web_auth_provider_type(args)?;
    let provider_label = managed_auth_provider_label(provider_type);
    let device_code = web_arg_string_any(args, &["deviceCode", "device_code"])?;

    match provider_type {
        ProviderType::GitHubCopilot => {
            let response = poll_copilot_device_login(
                State(state.clone()),
                headers,
                Json(PollCopilotDeviceLoginRequest {
                    device_code,
                    github_domain: web_optional_string_any(
                        args,
                        &["githubDomain", "github_domain"],
                    ),
                }),
            )
            .await?
            .0;
            if response.pending {
                return Ok(Value::Null);
            }
            let account_id = response
                .account
                .as_ref()
                .map(|account| account.id.as_str())
                .ok_or_else(|| {
                    ApiError::bad_gateway("copilot device flow completed without account")
                })?;
            web_managed_auth_account_by_id(&state, account_id, provider_label).await
        }
        ProviderType::KiroOAuth => {
            let response = poll_kiro_device_login(
                State(state.clone()),
                headers,
                Json(PollKiroDeviceLoginRequest { device_code }),
            )
            .await?
            .0;
            if response.pending {
                return Ok(Value::Null);
            }
            let account_id = response
                .account
                .as_ref()
                .map(|account| account.id.as_str())
                .ok_or_else(|| {
                    ApiError::bad_gateway("kiro device flow completed without account")
                })?;
            web_managed_auth_account_by_id(&state, account_id, provider_label).await
        }
        ProviderType::AmazonQOAuth => {
            let response = poll_amazon_q_device_login(
                State(state.clone()),
                headers,
                Json(PollAmazonQDeviceLoginRequest { device_code }),
            )
            .await?
            .0;
            if response.pending {
                return Ok(Value::Null);
            }
            let account_id = response
                .account
                .as_ref()
                .map(|account| account.id.as_str())
                .ok_or_else(|| {
                    ApiError::bad_gateway("Amazon Q device flow completed without account")
                })?;
            web_managed_auth_account_by_id(&state, account_id, provider_label).await
        }
        ProviderType::MuseOAuth => {
            let response = poll_muse_device_login(
                State(state.clone()),
                headers,
                Json(PollMuseDeviceLoginRequest { device_code }),
            )
            .await?
            .0;
            if response.pending && args["detailed"] == true {
                return Ok(json!(response));
            }
            if response.pending {
                return Ok(Value::Null);
            }
            let account_id = response
                .account
                .as_ref()
                .map(|account| account.id.as_str())
                .ok_or_else(|| {
                    ApiError::bad_gateway("Muse device flow completed without account")
                })?;
            web_managed_auth_account_by_id(&state, account_id, provider_label).await
        }
        ProviderType::KimiCode => {
            let response = poll_kimi_device_login(
                State(state.clone()),
                headers,
                Json(PollKimiDeviceLoginRequest { device_code }),
            )
            .await?
            .0;
            if response.pending {
                return Ok(Value::Null);
            }
            let account_id = response
                .account
                .as_ref()
                .map(|account| account.id.as_str())
                .ok_or_else(|| {
                    ApiError::bad_gateway("Kimi device flow completed without account")
                })?;
            web_managed_auth_account_by_id(&state, account_id, provider_label).await
        }
        ProviderType::QoderCosy => {
            let flow_state = web_arg_string_any(args, &["flowState", "flow_state", "state"])?;
            let response = poll_qoder_device_login(
                State(state.clone()),
                headers,
                Json(PollQoderDeviceLoginRequest {
                    device_code,
                    state: flow_state,
                }),
            )
            .await?
            .0;
            if response.pending {
                return Ok(Value::Null);
            }
            let account_id = response
                .account
                .as_ref()
                .map(|account| account.id.as_str())
                .ok_or_else(|| {
                    ApiError::bad_gateway("Qoder device flow completed without account")
                })?;
            web_managed_auth_account_by_id(&state, account_id, provider_label).await
        }
        ProviderType::CodeBuddyOAuth | ProviderType::WorkBuddyOAuth => {
            let response = poll_buddy_login(
                provider_type,
                State(state.clone()),
                headers,
                Json(PollCodeBuddyLoginRequest {
                    flow_id: device_code,
                }),
            )
            .await?
            .0;
            if response.pending {
                return Ok(Value::Null);
            }
            let account_id = response
                .account
                .as_ref()
                .map(|account| account.id.as_str())
                .ok_or_else(|| {
                    ApiError::bad_gateway("CodeBuddy login completed without account")
                })?;
            web_managed_auth_account_by_id(&state, account_id, provider_label).await
        }
        ProviderType::TraeSolo | ProviderType::TraeRaw | ProviderType::TraeIntl => {
            let response = trae_login_status(
                State(state.clone()),
                headers,
                Json(TraeLoginStatusRequest {
                    flow_id: device_code,
                }),
            )
            .await?
            .0;
            if response.pending {
                return Ok(Value::Null);
            }
            let account_id = response
                .account
                .as_ref()
                .map(|account| account.id.as_str())
                .ok_or_else(|| ApiError::bad_gateway("Trae login completed without account"))?;
            web_managed_auth_account_by_id(&state, account_id, provider_label).await
        }
        ProviderType::CodexOAuth
            if !device_code.starts_with("cli:") && !device_code.starts_with("manual:") =>
        {
            let response = poll_codex_device_login(
                State(state.clone()),
                headers,
                Json(PollCodexDeviceLoginRequest { device_code }),
            )
            .await?
            .0;
            if response.pending {
                return Ok(Value::Null);
            }
            let account_id = response
                .account
                .as_ref()
                .map(|account| account.id.as_str())
                .ok_or_else(|| {
                    ApiError::bad_gateway("codex device flow completed without account")
                })?;
            web_managed_auth_account_by_id(&state, account_id, provider_label).await
        }
        _ => {
            let principal = require_web_admin_session(&state, &headers).await?;
            let principal_id = principal.oauth_binding_id();
            let manual_session_id = device_code.strip_prefix("manual:");
            let poll_state = manual_session_id.is_none().then(|| {
                device_code
                    .strip_prefix("cli:")
                    .unwrap_or(device_code.as_str())
            });
            let managed_auth_operation = state.lock_managed_auth_operations().await;
            let poll_status = state
                .mutate_oauth_logins(|store| {
                    store.poll_state_for_principal(
                        manual_session_id,
                        poll_state,
                        &principal_id,
                        now_ms() as i64,
                    )
                })
                .await;
            drop(managed_auth_operation);
            match poll_status {
                Ok(OAuthSessionPollState::Pending) => return Ok(Value::Null),
                Err(OAuthLoginError::NotFound) => {
                    return Err(oauth_login_api_error(OAuthLoginError::NotFound));
                }
                Err(OAuthLoginError::Expired) => {
                    return Err(oauth_login_api_error(OAuthLoginError::Expired));
                }
                Err(OAuthLoginError::AlreadyConsumed) => return Ok(Value::Null),
                Err(error) => return Err(oauth_login_api_error(error)),
                Ok(OAuthSessionPollState::Ready | OAuthSessionPollState::Completed) => {}
            }

            let finish_result = finish_account_login(
                State(state.clone()),
                headers,
                Json(FinishAccountLoginRequest {
                    state: poll_state.map(str::to_string),
                    session_id: manual_session_id.map(str::to_string),
                    code: None,
                    execute_token_exchange: Some(true),
                    expected_provider_type: Some(provider_type),
                }),
            )
            .await;

            match finish_result {
                Ok(response) => {
                    let account_id = response
                        .0
                        .account
                        .as_ref()
                        .map(|account| account.id.as_str())
                        .ok_or_else(|| {
                            ApiError::bad_gateway("oauth login did not import account")
                        })?;
                    web_managed_auth_account_by_id(&state, account_id, provider_label).await
                }
                Err(error)
                    if (error.status == StatusCode::CONFLICT && error.code.is_none())
                        || error.message.contains("authorization_pending") =>
                {
                    Ok(Value::Null)
                }
                Err(error) => Err(error),
            }
        }
    }
}

pub(in crate::api) async fn web_managed_auth_cancel_login(
    state: ServerState,
    headers: HeaderMap,
    args: &Value,
) -> Result<Value, ApiError> {
    let provider_type = web_auth_provider_type(args)?;
    let device_code = web_arg_string_any(args, &["deviceCode", "device_code"])?;
    if provider_type == ProviderType::CodexOAuth
        && !device_code.starts_with("cli:")
        && !device_code.starts_with("manual:")
    {
        let response = cancel_codex_device_login(
            State(state),
            headers,
            Json(CancelCodexDeviceLoginRequest { device_code }),
        )
        .await?
        .0;
        return Ok(json!(response));
    }
    if provider_type == ProviderType::DevinOAuth {
        return super::super::devin::cancel_login(&state, &headers, &device_code).await;
    }
    if provider_type == ProviderType::QoderCosy {
        let response = cancel_qoder_device_login(
            State(state),
            headers,
            Json(CancelQoderDeviceLoginRequest { device_code }),
        )
        .await?
        .0;
        return Ok(json!(response));
    }
    if provider_type.is_buddy_oauth() {
        let response = cancel_buddy_login(
            provider_type,
            State(state),
            headers,
            Json(CancelCodeBuddyLoginRequest {
                flow_id: device_code,
            }),
        )
        .await?
        .0;
        return Ok(json!(response));
    }
    if provider_type.is_trae() {
        let response = cancel_trae_login(
            State(state),
            headers,
            Json(CancelTraeLoginRequest {
                flow_id: device_code,
            }),
        )
        .await?
        .0;
        return Ok(json!(response));
    }
    if matches!(
        provider_type,
        ProviderType::GitHubCopilot
            | ProviderType::KiroOAuth
            | ProviderType::AmazonQOAuth
            | ProviderType::KimiCode
            | ProviderType::MuseOAuth
    ) {
        let principal = require_web_admin_session(&state, &headers).await?;
        let managed_auth_operation = state.lock_managed_auth_operations().await;
        let cancelled = state
            .remove_device_flow_for_principal_under_managed_auth_guard(
                &managed_auth_operation,
                provider_type,
                &device_code,
                &principal.oauth_binding_id(),
                now_ms() as i64,
            )
            .await;
        drop(managed_auth_operation);
        return Ok(json!({"ok": true, "cancelled": cancelled}));
    }
    let manual_session_id = device_code.strip_prefix("manual:").map(str::to_string);
    let oauth_state = manual_session_id.is_none().then(|| {
        device_code
            .strip_prefix("cli:")
            .unwrap_or(device_code.as_str())
            .to_string()
    });
    let response = cancel_account_login(
        State(state),
        headers,
        Json(CancelAccountLoginRequest {
            session_id: manual_session_id,
            state: oauth_state,
            expected_provider_type: Some(provider_type),
        }),
    )
    .await?
    .0;
    Ok(json!({
        "ok": response.ok,
        "cancelled": response.login.status == OAuthLoginStatus::Cancelled,
        "status": response.login.status,
    }))
}

pub(in crate::api) async fn require_secure_manual_cli_origin(
    state: &ServerState,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    let direct_authority = first_header_authority(headers, header::HOST);
    let forwarded_authority = first_header_authority(headers, "x-forwarded-host");

    if state.bind_addr.ip().is_loopback()
        && forwarded_authority.is_none()
        && direct_authority.as_ref().is_some_and(authority_is_loopback)
    {
        return Ok(());
    }

    let presented_authority = forwarded_authority.or(direct_authority).ok_or_else(|| {
        ApiError::forbidden("manual CLI OAuth requires an identifiable Client URL origin")
    })?;
    let scheme = first_header_value(headers, "x-forwarded-proto");
    if scheme.as_deref() != Some("https") {
        return Err(ApiError::forbidden(
            "manual CLI OAuth requires HTTPS when accessed through a non-loopback Client URL",
        ));
    }

    let expected_authority = configured_client_authority(state).await.ok_or_else(|| {
        ApiError::forbidden(
            "manual CLI OAuth through a remote URL requires a configured Client URL",
        )
    })?;
    let signed_ingress_authority =
        first_header_authority(headers, "x-tokenswitch-client-tunnel-host");
    if signed_ingress_authority.as_ref() != Some(&expected_authority)
        || presented_authority != expected_authority
    {
        return Err(ApiError::forbidden(
            "manual CLI OAuth is only available through the signed configured Client URL",
        ));
    }

    let origin = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| url::Url::parse(value.trim()).ok());
    let origin_is_expected = origin.as_ref().is_some_and(|origin| {
        origin.scheme() == "https"
            && url_authority(origin).as_ref() == Some(&expected_authority)
            && origin.path() == "/"
            && origin.query().is_none()
            && origin.fragment().is_none()
    });
    if !origin_is_expected {
        return Err(ApiError::forbidden(
            "manual CLI OAuth requires a same-origin HTTPS Client URL request",
        ));
    }
    Ok(())
}

pub(in crate::api) async fn configured_client_url(state: &ServerState) -> Option<String> {
    let config = state.config_snapshot().await;
    let router_domain = state
        .ui_settings
        .read()
        .await
        .settings_for_frontend(&config)
        .get("shareRouterDomain")
        .and_then(Value::as_str)
        .map(str::to_string)?;
    let client_subdomain = config.share_client_subdomain()?;
    expected_client_tunnel_url(client_subdomain, &router_domain)
}

async fn configured_client_authority(state: &ServerState) -> Option<(String, Option<u16>)> {
    let url = configured_client_url(state).await?;
    url::Url::parse(&url)
        .ok()
        .and_then(|url| url_authority(&url))
}

fn first_header_value(headers: &HeaderMap, name: impl header::AsHeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_ascii_lowercase)
}

fn first_header_authority(
    headers: &HeaderMap,
    name: impl header::AsHeaderName,
) -> Option<(String, Option<u16>)> {
    let value = first_header_value(headers, name)?;
    let url = url::Url::parse(&format!("http://{value}")).ok()?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let (host, port) = url_authority(&url)?;
    Some((host, port.filter(|port| *port != 443)))
}

fn url_authority(url: &url::Url) -> Option<(String, Option<u16>)> {
    Some((url.host_str()?.to_ascii_lowercase(), url.port()))
}

fn authority_is_loopback(authority: &(String, Option<u16>)) -> bool {
    let hostname = authority.0.as_str();
    hostname.eq_ignore_ascii_case("localhost")
        || hostname.to_ascii_lowercase().ends_with(".localhost")
        || hostname
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

pub(in crate::api) async fn web_managed_auth_remove_account(
    state: ServerState,
    headers: HeaderMap,
    args: &Value,
) -> Result<Value, ApiError> {
    let provider_type = web_auth_provider_type(args)?;
    let account_id = web_arg_string_any(args, &["accountId", "account_id"])?;
    let exists = state
        .accounts
        .read()
        .await
        .accounts
        .iter()
        .any(|account| account.id == account_id && account.provider_type == provider_type);
    if !exists {
        return Err(ApiError::not_found("account not found"));
    }
    let _ = delete_account(State(state), headers, Path(account_id)).await?;
    Ok(Value::Null)
}

pub(in crate::api) async fn web_managed_auth_set_default_account(
    state: ServerState,
    headers: HeaderMap,
    args: &Value,
) -> Result<Value, ApiError> {
    require_session(&state, &headers).await?;
    let provider_type = web_auth_provider_type(args)?;
    provider_type
        .ensure_active()
        .map_err(ApiError::bad_request)?;
    let account_id = web_arg_string_any(args, &["accountId", "account_id"])?;
    if provider_type == ProviderType::CodexOAuth {
        state
            .select_active_codex_oauth_account_command(&account_id)
            .await
            .map_err(ApiError::internal)?
            .map_err(map_codex_active_account_selection_error)?;
        return Ok(Value::Null);
    }
    let default_changed = state
        .try_mutate_accounts_immediate(|store| {
            let default_changed = store
                .accounts
                .iter()
                .find(|account| account.provider_type == provider_type)
                .is_none_or(|account| account.id != account_id);
            let Some(index) = store.accounts.iter().position(|account| {
                account.id == account_id && account.provider_type == provider_type
            }) else {
                return Err(ApiError::not_found("account not found"));
            };
            let account = store.accounts.remove(index);
            let insert_at = store
                .accounts
                .iter()
                .position(|item| item.provider_type == provider_type)
                .unwrap_or(store.accounts.len());
            store.accounts.insert(insert_at, account);
            Ok(default_changed)
        })
        .await
        .map_err(map_account_write_error)??;
    if default_changed {
        state
            .refresh_account_subscription_metadata(provider_type, None)
            .await
            .map_err(ApiError::internal)?;
    }
    Ok(Value::Null)
}

pub(in crate::api) async fn web_managed_auth_set_manual_subscription_expiry(
    state: ServerState,
    headers: HeaderMap,
    args: &Value,
) -> Result<Value, ApiError> {
    require_session(&state, &headers).await?;
    let provider_type = web_auth_provider_type(args)?;
    let provider_label = managed_auth_provider_label(provider_type);
    let account_id = web_arg_string_any(args, &["accountId", "account_id"])?;
    let expires_at = args
        .get("expiresAt")
        .or_else(|| args.get("expires_at"))
        .ok_or_else(|| ApiError::bad_request("expiresAt is required"))?;
    let expires_at_ms = match expires_at {
        Value::Null => None,
        Value::String(value) => {
            let value = value.trim();
            if value.is_empty() {
                return Err(ApiError::bad_request(
                    "expiresAt must be an RFC3339 timestamp or null",
                ));
            }
            Some(
                chrono::DateTime::parse_from_rfc3339(value)
                    .map_err(|_| {
                        ApiError::bad_request("expiresAt must be a valid RFC3339 timestamp")
                    })?
                    .timestamp_millis(),
            )
        }
        _ => {
            return Err(ApiError::bad_request(
                "expiresAt must be an RFC3339 timestamp or null",
            ));
        }
    };

    state
        .set_manual_subscription_expiry_and_sync(provider_type, &account_id, expires_at_ms)
        .await
        .map_err(ApiError::internal)?
        .map_err(|error| match error {
            crate::domain::accounts::store::ManualSubscriptionExpiryError::NotFound(_) => {
                ApiError::not_found("account not found")
            }
            crate::domain::accounts::store::ManualSubscriptionExpiryError::Unsupported(_) => {
                ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, error.to_string())
            }
            crate::domain::accounts::store::ManualSubscriptionExpiryError::InvalidTimestamp => {
                ApiError::bad_request(error)
            }
            crate::domain::accounts::store::ManualSubscriptionExpiryError::InvalidRule(_) => {
                ApiError::bad_request(error)
            }
        })?;

    web_managed_auth_account_by_id(&state, &account_id, provider_label).await
}

pub(in crate::api) async fn web_managed_auth_set_subscription_expiry_rule(
    state: ServerState,
    headers: HeaderMap,
    args: &Value,
) -> Result<Value, ApiError> {
    require_session(&state, &headers).await?;
    let provider_type = web_auth_provider_type(args)?;
    let provider_label = managed_auth_provider_label(provider_type);
    let account_id = web_arg_string_any(args, &["accountId", "account_id"])?;
    let rule = args
        .get("rule")
        .ok_or_else(|| ApiError::bad_request("rule is required"))?;
    let draft = if rule.is_null() {
        None
    } else {
        Some(
            serde_json::from_value::<
                crate::domain::accounts::subscription_expiry::SubscriptionExpiryRuleDraft,
            >(rule.clone())
            .map_err(|error| {
                ApiError::bad_request(format!("invalid subscription expiry rule: {error}"))
            })?,
        )
    };

    state
        .set_subscription_expiry_rule_and_sync(provider_type, &account_id, draft)
        .await
        .map_err(ApiError::internal)?
        .map_err(|error| match error {
            crate::domain::accounts::store::ManualSubscriptionExpiryError::NotFound(_) => {
                ApiError::not_found("account not found")
            }
            crate::domain::accounts::store::ManualSubscriptionExpiryError::Unsupported(_) => {
                ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, error.to_string())
            }
            crate::domain::accounts::store::ManualSubscriptionExpiryError::InvalidTimestamp
            | crate::domain::accounts::store::ManualSubscriptionExpiryError::InvalidRule(_) => {
                ApiError::bad_request(error)
            }
        })?;

    web_managed_auth_account_by_id(&state, &account_id, provider_label).await
}

pub(in crate::api) async fn web_managed_auth_set_workspace(
    state: ServerState,
    headers: HeaderMap,
    args: &Value,
) -> Result<Value, ApiError> {
    require_session(&state, &headers).await?;
    let provider_type = web_auth_provider_type(args)?;
    if provider_type != ProviderType::CodexOAuth {
        return Err(ApiError::bad_request(
            "workspace selection is only available for codex_oauth accounts",
        ));
    }
    let account_id = web_arg_string_any(args, &["accountId", "account_id"])?;
    let workspace_id = web_arg_string_any(args, &["workspaceId", "workspace_id"])?;
    if let Some(share_id) = web_optional_string_any(args, &["shareId", "share_id"]) {
        let expected_config_revision = web_optional_i64(
            args,
            &["expectedConfigRevision", "expected_config_revision"],
        )
        .and_then(|revision| u64::try_from(revision).ok())
        .ok_or_else(|| ApiError::bad_request("expectedConfigRevision is required"))?;
        let result = state
            .rebind_codex_workspace_for_share_command(
                &share_id,
                &account_id,
                &workspace_id,
                expected_config_revision,
            )
            .await
            .map_err(ApiError::internal)?
            .map_err(map_codex_workspace_rebind_error)?;
        crate::state::stop_share_tunnel(&state, &share_id).await;
        if result.identity_changed {
            spawn_share_upsert_sync(state.clone(), result.share.clone());
            emit_share_event(
                &state,
                "share.changed",
                &result.share,
                "codex_workspace_rebound",
            );
        }
        return Ok(map_managed_auth_account(
            &result.account,
            managed_auth_provider_label(ProviderType::CodexOAuth),
            None,
        ));
    }

    let account = state
        .select_codex_workspace_command(&account_id, &workspace_id)
        .await
        .map_err(ApiError::internal)?
        .map_err(map_codex_workspace_rebind_error)?;
    Ok(map_managed_auth_account(
        &account,
        managed_auth_provider_label(ProviderType::CodexOAuth),
        None,
    ))
}

pub(in crate::api) async fn web_managed_auth_logout(
    state: ServerState,
    headers: HeaderMap,
    args: &Value,
) -> Result<Value, ApiError> {
    let principal = require_web_admin_session(&state, &headers).await?;
    let provider_type = web_auth_provider_type(args)?;
    provider_type
        .ensure_active()
        .map_err(ApiError::bad_request)?;
    let managed_auth_operation = state.lock_managed_auth_operations().await;
    let reference_guard = state.lock_reference_mutations().await;
    let account_ids = state
        .accounts
        .read()
        .await
        .accounts
        .iter()
        .filter(|account| account.provider_type == provider_type)
        .map(|account| account.id.clone())
        .collect::<Vec<_>>();
    let account_id_set = account_ids.iter().cloned().collect::<BTreeSet<_>>();
    let provider_keys = state
        .providers
        .read()
        .await
        .providers
        .iter()
        .filter(|stored| {
            crate::domain::providers::runtime::managed_account_binding(stored).is_some_and(
                |(account_provider_type, account_id)| {
                    account_provider_type == provider_type && account_id_set.contains(account_id)
                },
            )
        })
        .map(|stored| (stored.app, stored.provider.id.clone()))
        .collect::<BTreeSet<_>>();
    if !provider_keys.is_empty() {
        return Err(ApiError::conflict_code(
            "tokenswitch_account_in_use",
            format!(
                "account is still referenced by {} Provider(s)",
                provider_keys.len()
            ),
        ));
    }
    if !account_ids.is_empty() {
        state
            .try_mutate_accounts_immediate_under_reference_guard(|store| {
                for account_id in &account_ids {
                    manager_for(provider_type)
                        .revoke_or_delete(store, account_id)
                        .map_err(ApiError::bad_request)?;
                }
                Ok(())
            })
            .await
            .map_err(map_account_write_error)??;
    }
    state
        .cancel_managed_auth_for_principal_under_operation_guard(
            &managed_auth_operation,
            provider_type,
            &principal.oauth_binding_id(),
            now_ms() as i64,
        )
        .await;
    drop(reference_guard);
    drop(managed_auth_operation);
    Ok(Value::Null)
}

pub(in crate::api) fn web_arg_app_type(args: &Value) -> Result<AppKind, ApiError> {
    let app = web_arg_string_any(args, &["appType", "app", "app_type"])?;
    parse_app_kind(&app)
}

pub(in crate::api) fn web_arg_app(args: &Value) -> Result<AppKind, ApiError> {
    web_arg_string(args, "app")
        .or_else(|_| web_arg_string(args, "appType"))
        .and_then(|value| parse_app_kind(&value))
}

pub(in crate::api) fn web_arg_string(args: &Value, key: &str) -> Result<String, ApiError> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| ApiError::bad_request(format!("{key} is required")))
}

pub(in crate::api) fn web_arg_value<T>(args: &Value, key: &str) -> Result<T, ApiError>
where
    T: for<'de> Deserialize<'de>,
{
    let value = args
        .get(key)
        .cloned()
        .ok_or_else(|| ApiError::bad_request(format!("{key} is required")))?;
    serde_json::from_value(value).map_err(ApiError::bad_request)
}

pub(in crate::api) fn web_runtime_support_label(support: WebRuntimeCommandSupport) -> &'static str {
    match support {
        WebRuntimeCommandSupport::Native => "native",
        WebRuntimeCommandSupport::Shim => "shim",
        WebRuntimeCommandSupport::Excluded => "excluded",
    }
}
