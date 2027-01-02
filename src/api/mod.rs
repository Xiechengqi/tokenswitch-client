use std::convert::Infallible;
use std::future::IntoFuture;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub mod web;

pub(in crate::api) mod accounts;
pub(in crate::api) mod backup;
mod backup_transfer;
pub(crate) mod control;
pub(in crate::api) mod debug;
mod devin;
pub(crate) mod edge;
pub(crate) mod error;
pub(in crate::api) mod events;
pub(crate) mod invoke;
mod kiro_organization;
pub(in crate::api) mod logs;
mod market_workspace;
pub(in crate::api) mod models;
pub(in crate::api) mod provider_health_scheduler;
pub(in crate::api) mod providers;
mod request_audit;
pub(in crate::api) mod router;
pub(in crate::api) mod self_update;
pub(in crate::api) mod server_store;
pub(crate) mod service_alerts;
pub(crate) mod session;
pub(in crate::api) mod settings;
pub(in crate::api) mod shares;
pub(in crate::api) mod subscription_quota;
mod supplier_models;
use crate::state::provider_model_menu::supplier_models::Catalog as SupplierDirectory;
pub(crate) mod terminal;
mod tunnel_body;
pub(in crate::api) mod types;
pub(crate) mod usage;

pub(in crate::api) use accounts::*;
pub(in crate::api) use backup::*;
pub(crate) use control::{
    control_abort_client_subdomain_adoption, control_account_reset_details,
    control_apply_share_settings, control_client_log_tail,
    control_commit_client_subdomain_adoption, control_edit_value_usage,
    control_legacy_quota_credit, control_prepare_client_subdomain_adoption,
    control_prepare_quota_history, control_preview_account_reset,
    control_preview_share_capabilities, control_preview_value_quota,
    control_quota_conversion_receipt, control_refresh_share_usage, control_value_quota_breakdown,
    control_verify_share_account_recovery, share_router_catalog, share_router_health,
    share_router_model_health, share_router_model_health_batch, share_router_model_health_batch_v2,
    share_router_request_logs, share_router_runtime, share_router_zen_observations,
};
pub use control::{
    control_signature, control_signature_for_method, refresh_share_usage_items,
    ControlRefreshShareUsageItem,
};
pub(in crate::api) use debug::*;
pub use error::ApiError;
pub(crate) use error::{
    map_account_write_error, map_amazon_q_device_error, map_codebuddy_client_error,
    map_codex_active_account_selection_error, map_codex_device_error,
    map_codex_workspace_rebind_error, map_copilot_device_error, map_email_auth_error,
    map_grok_device_error, map_kimi_device_error, map_kiro_device_error, map_qoder_client_error,
    map_share_patch_error, map_share_subscription_error, map_trae_client_error, ErrorResponse,
    InferenceApiError, InferenceSurface,
};
pub(in crate::api) use events::*;
#[cfg(test)]
pub(in crate::api) use invoke::dispatch::web_invoke_compat;
pub(in crate::api) use invoke::handlers::*;
pub(in crate::api) use logs::*;
pub(in crate::api) use models::*;
pub(in crate::api) use providers::*;
pub(in crate::api) use router::*;
pub(in crate::api) use self_update::*;
pub(crate) use session::{
    generate_session_token, require_event_session, require_session, require_web_admin_session,
    resolve_web_admin_principal,
};
pub(in crate::api) use settings::*;
pub(in crate::api) use shares::*;
pub(in crate::api) use subscription_quota::*;
pub(in crate::api) use types::*;
pub(in crate::api) use usage::*;

use anyhow::Context;
use axum::body::{Body, Bytes};
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::DefaultBodyLimit;
use axum::extract::Path;
use axum::extract::Request;
use axum::extract::State;
use axum::extract::{Query, RawQuery};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post, put};
use axum::{Json, Router};
use futures_util::Stream;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tower_http::cors::CorsLayer;
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;

use request_audit::{
    audit_inference_request, is_inference_path, new_transport_request_id, record_ingress_rejection,
};

use crate::api::web::assets as web_assets;
use crate::api::web::coverage::ProviderCoverage;
use crate::api::web::runtime::{self as web_runtime, WebRuntimeCommandSupport};
use crate::build_info::build_info;
use crate::clients::oauth::quota::{refresh_account_quota, QuotaRefreshResult};
use crate::clients::oauth::refresh::{
    execute_oauth_json_request, execute_oauth_token_request, provider_native_refresh_available,
    AccountRefreshFailure,
};

use crate::domain::accounts::login::{
    OAuthLoginError, OAuthLoginFinish, OAuthLoginFinishAttempt, OAuthLoginStart, OAuthLoginStatus,
    OAuthSessionPollState,
};
use crate::domain::accounts::managers::{
    manager_for, AccountManager, AccountRefreshFlightFailure, AccountRefreshFlightFailureDetails,
    AccountRefreshFlightStage,
};
use crate::domain::accounts::oauth::{
    build_profile_request, build_refresh_request, oauth_provider_spec, token_expires_soon,
    upsert_input_from_login_response, upsert_input_from_verified_grok_login_response,
    upsert_input_from_verified_openai_login_response, OAuthAuthorizeFlow, OAuthHttpRequest,
};
use crate::domain::accounts::store::{Account, UpsertAccountInput};
use crate::domain::providers::model::{
    classify_provider_response, AppKind, Provider, ProviderType, ProviderTypeRequest,
    ProviderTypeResponse,
};
use crate::domain::providers::runtime::{RuntimeAuthRef, RuntimeConfigurationState};
use crate::domain::providers::store::{ProviderSortUpdate, ProviderStore, StoredProvider};
use crate::domain::settings::config::{
    ServerConfig, UpdateClientTunnelInput, UpdateRouterConfigInput,
};
use crate::domain::settings::ui_settings;
use crate::domain::sharing::shares::{
    Share, ShareBinding, ShareDeleteTombstone, ShareStore, UpsertShareInput,
};
use crate::proxy::adapters::ProviderAdapter;
use crate::proxy::{self, ProxyRoute};
use crate::state::{ServerEvent, ServerState, Session, ShareInFlightGuard};

pub const APPLY_SHARE_SETTINGS_PATH: &str = "/_ctl/apply_share_settings";
pub const REFRESH_SHARE_USAGE_PATH: &str = "/_ctl/refresh_share_usage";
pub const VERIFY_SHARE_ACCOUNT_RECOVERY_PATH: &str = "/_ctl/verify_share_account_recovery";
pub const PREPARE_CLIENT_SUBDOMAIN_ADOPTION_PATH: &str = "/_ctl/client-subdomain-adoption/prepare";
pub const COMMIT_CLIENT_SUBDOMAIN_ADOPTION_PATH: &str = "/_ctl/client-subdomain-adoption/commit";
pub const ABORT_CLIENT_SUBDOMAIN_ADOPTION_PATH: &str = "/_ctl/client-subdomain-adoption/abort";
pub const CLIENT_LOG_TAIL_PATH: &str = "/_ctl/logs/tail";
pub const PROCESS_SHUTDOWN_PATH: &str = "/_ctl/process/shutdown";
const HTTP_SHUTDOWN_DEADLINE: Duration = Duration::from_secs(40);
const MANAGED_REFRESH_SHUTDOWN_DEADLINE: Duration = Duration::from_secs(35);

pub async fn serve(state: ServerState) -> anyhow::Result<()> {
    state
        .market_workspace
        .seal_expired(chrono::Utc::now().timestamp())?;
    let config = state.config_snapshot().await;
    if !config.is_initialized() {
        crate::setup::log_setup_required_hints(&state);
    } else if !config.is_local_setup_complete() {
        tracing::warn!(
            reason_code = "router_configuration_required",
            "Local setup is complete; repair the Router configuration through the existing local console"
        );
    } else if !config.is_router_client_ready() {
        tracing::info!(
            installation_id = ?config.router.identity.as_ref().map(|identity| &identity.installation_id),
            subdomain = ?config.client.tunnel_subdomain,
            "Local setup is complete; Router registration and Client tunnel recovery continue in the background"
        );
    }

    let app = app_router(state.clone());

    let listener = tokio::net::TcpListener::bind(state.bind_addr)
        .await
        .with_context(|| format!("bind {}", state.bind_addr))?;

    state.runtime_wal.retain(&state.config_dir);
    crate::infra::startup::ready();
    state.spawn_store_check();
    let restoring = state.clone();
    tokio::spawn(async move {
        crate::state::restore_tunnels(restoring.clone()).await;
        crate::state::watch_tunnel_resume(restoring).await;
    });
    provider_health_scheduler::spawn_share_model_health_scheduler(state.clone());
    supplier_models::spawn(state.clone());
    tracing::info!("tokenswitch-client listening on {}", state.bind_addr);
    let mut shutdown = state.subscribe_shutdown();
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal(state.clone()))
    .into_future();
    tokio::pin!(server);

    let completed = tokio::select! {
        result = &mut server => Some(result),
        changed = shutdown.changed() => {
            if changed.is_err() {
                tracing::warn!("server shutdown coordinator closed unexpectedly");
            }
            None
        }
    };

    if let Some(result) = completed {
        if state.is_shutting_down()
            && !state
                .drain_managed_account_refreshes(MANAGED_REFRESH_SHUTDOWN_DEADLINE)
                .await
        {
            tracing::error!(
                "managed OAuth refresh owners did not drain before the shutdown deadline"
            );
        }
        state.drain_usage_finalizers().await;
        state.flush_deferred_usage().await;
        state.flush_share_counters().await;
        state.runtime_wal.release();
        flush_kiro_prompt_cache().await;
        return result.context("serve http");
    }

    let (server_result, refreshes_drained) = tokio::join!(
        tokio::time::timeout(HTTP_SHUTDOWN_DEADLINE, &mut server),
        state.drain_managed_account_refreshes(MANAGED_REFRESH_SHUTDOWN_DEADLINE),
    );
    if !refreshes_drained {
        tracing::error!("managed OAuth refresh owners did not drain before the shutdown deadline");
    }
    state.drain_usage_finalizers().await;
    state.flush_deferred_usage().await;
    state.flush_share_counters().await;
    state.runtime_wal.release();
    flush_kiro_prompt_cache().await;
    match server_result {
        Ok(result) => result.context("serve http"),
        Err(_) => {
            tracing::error!(
                deadline_secs = HTTP_SHUTDOWN_DEADLINE.as_secs(),
                "HTTP connections did not drain before the shutdown deadline; forcing close"
            );
            Ok(())
        }
    }
}

async fn flush_kiro_prompt_cache() {
    if let Err(error) = tokio::task::spawn_blocking(crate::proxy::kiro::shutdown_prompt_cache).await
    {
        tracing::warn!(%error, "Kiro prompt-cache shutdown task panicked");
    }
}

async fn shutdown_signal(state: ServerState) {
    #[cfg(unix)]
    {
        let terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate());
        match terminate {
            Ok(mut terminate) => {
                let mut shutdown = state.subscribe_shutdown();
                tokio::select! {
                    _ = shutdown.wait_for(|stopping| *stopping) => {}
                    result = tokio::signal::ctrl_c() => {
                        if let Err(error) = result {
                            tracing::warn!(%error, "failed to listen for Ctrl-C");
                        }
                    }
                    _ = terminate.recv() => {}
                }
            }
            Err(error) => {
                tracing::warn!(%error, "failed to listen for SIGTERM");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }

    state.begin_shutdown();
    state.begin_managed_account_refresh_shutdown();
}

async fn private_auth_response(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

pub fn app_router(state: ServerState) -> Router {
    state.supplier_cache();
    let web_json = Router::new()
        .route("/web-api/market/workspace", get(market_workspace::view))
        .route(
            "/web-api/context",
            get(web_runtime_context).layer(axum::middleware::map_response(private_auth_response)),
        )
        .route("/web-api/usage/overview", get(usage_overview))
        .route("/web-api/usage/trends", get(usage_trends))
        .route("/web-api/usage/facets", get(usage_facets))
        .route(
            "/web-api/usage/provider-bundles",
            get(usage_provider_bundles),
        )
        .route("/web-api/usage/models", get(usage_models))
        .route("/web-api/usage/shares", get(usage_shares))
        .route("/web-api/usage/clients", get(usage_clients))
        .route("/web-api/usage/requests/:id", get(usage_request_detail))
        .route("/web-api/usage/requests", get(usage_requests))
        .route("/web-api/invoke/*command", post(web_invoke_http))
        .route_layer(middleware::from_fn(web::compression::compress));
    let mut app = Router::new()
        .merge(web_json)
        .route("/_ctl/market/status", post(market_workspace::control))
        .route("/_ctl/market/check", post(market_workspace::control))
        .route("/_ctl/market/command", post(market_workspace::control))
        .route("/_ctl/market/upgrade", post(market_workspace::control))
        .route("/_ctl/market/upgrade-status", post(market_workspace::control))
        .route("/_ctl/market/restart", post(market_workspace::control))
        .route("/_ctl/market/restart-status", post(market_workspace::control))
        .route("/_ctl/process/uninstall", post(self_update::control_process_uninstall))
        .route(PROCESS_SHUTDOWN_PATH, post(self_update::control_process_shutdown))
        .route("/web-api/market/upgrade-policy", post(market_workspace::upgrade_policy))
        .route("/web-api/market/move/hold", post(market_workspace::moves::command))
        .route("/web-api/market/move/import", post(market_workspace::moves::command).layer(DefaultBodyLimit::max(crate::market_lease::moves::MAX_BYTES)))
        .route("/web-api/market/move/release", post(market_workspace::moves::command))
        .route("/web-api/market/token", post(market_workspace::token))
        .route("/web-api/market/backups", get(market_workspace::backups).post(market_workspace::export))
        .route("/web-api/market/backups/:id/restore",post(market_workspace::restore))
        .route("/health", get(health))
        .route("/ready", get(readiness))
        .route("/metrics", get(prometheus_metrics))
        .route("/version", get(version))
        .route("/_share-router/health", get(share_router_health))
        .route("/_share-router/supplier-models", get(control::share_router_supplier_models))
        .route(crate::clients::router::ingress::WS_INTERRUPT, post(|| async { StatusCode::FORBIDDEN }))
        .route(
            "/_share-router/request-logs",
            get(share_router_request_logs),
        )
        .route("/_share-router/share-runtime", get(share_router_runtime))
        .route("/_share-router/model-catalog", get(share_router_catalog))
        .route("/_share-router/zen-observations",post(share_router_zen_observations).layer(DefaultBodyLimit::max(4096)))
        .route(
            "/_share-router/model-health",
            post(share_router_model_health),
        )
        .route(
            "/_share-router/model-health/batch",
            post(share_router_model_health_batch),
        )
        .route(
            "/_share-router/model-health/batch-v2",
            post(share_router_model_health_batch_v2),
        )
        .route(
            APPLY_SHARE_SETTINGS_PATH,
            post(control_apply_share_settings),
        )
        .route(REFRESH_SHARE_USAGE_PATH, post(control_refresh_share_usage))
        .route("/_ctl/legacy_quota_credit",post(control_legacy_quota_credit))
        .route("/_ctl/value_quota_breakdown", post(control_value_quota_breakdown))
        .route("/_ctl/account_reset_details", post(control_account_reset_details))
        .route(
            "/_ctl/preview_account_reset",
            post(control_preview_account_reset),
        )
        .route("/_ctl/prepare_quota_history", post(control_prepare_quota_history))
        .route("/_ctl/quota_conversion_receipt",post(control_quota_conversion_receipt))
        .route(
            "/_ctl/preview_share_capabilities", post(control_preview_share_capabilities),
        )
        .route(
            "/_ctl/preview_value_quota",
            post(control_preview_value_quota),
        )
        .route("/_ctl/edit_value_usage", post(control_edit_value_usage))
        .route(
            VERIFY_SHARE_ACCOUNT_RECOVERY_PATH,
            post(control_verify_share_account_recovery),
        )
        .route(
            PREPARE_CLIENT_SUBDOMAIN_ADOPTION_PATH,
            post(control_prepare_client_subdomain_adoption),
        )
        .route(
            COMMIT_CLIENT_SUBDOMAIN_ADOPTION_PATH,
            post(control_commit_client_subdomain_adoption),
        )
        .route(
            ABORT_CLIENT_SUBDOMAIN_ADOPTION_PATH,
            post(control_abort_client_subdomain_adoption),
        )
        .route(CLIENT_LOG_TAIL_PATH, get(control_client_log_tail))
        .route("/api/setup/status", get(setup_status).layer(axum::middleware::map_response(private_auth_response)))
        .route("/api/setup/check-router", post(setup_check_router))
        .route(
            "/api/setup/suggest-subdomain",
            post(setup_suggest_subdomain),
        )
        .route("/api/setup/check-subdomain", post(setup_check_subdomain))
        .route("/api/setup/validate", post(setup_validate))
        .route("/api/setup/bootstrap", post(setup_bootstrap))
        .route("/api/setup", post(setup))
        .route("/api/auth/login", post(login))
        // Local password and email sign-in were removed; owners sign in on the Router.
        .route("/api/auth/password", put(local_sign_in_removed))
        .route("/api/auth/email/request-code", post(local_sign_in_removed))
        .route("/api/auth/email/verify-code", post(local_sign_in_removed))
        .route("/api/auth/me", get(auth_me))
        .route("/api/auth/api-token", post(rotate_api_token))
        .route("/api/admin/version", get(admin_version))
        .route("/api/admin/restart", post(admin_restart))
        .route("/api/admin/rollback", post(admin_rollback))
        .route("/api/admin/upgrade", post(admin_upgrade_start))
        .route("/api/admin/upgrade/stream", get(admin_upgrade_stream))
        .route("/api/admin/upgrade/status", get(admin_upgrade_status))
        .route("/api/admin/logs/tail", get(admin_logs_tail))
        .route("/api/events", get(events))
        .route("/api/backup", get(list_backups).post(create_backup))
        .route("/api/backups", get(list_backups).post(create_backup))
        .route("/api/backup/:id/restore", post(restore_backup))
        .route("/api/backups/:id/restore", post(restore_backup))
        .route("/api/config", get(config_snapshot))
        .route(
            "/api/provider-bundles",
            get(list_provider_bundles).post(create_provider_bundle),
        )
        .route(
            "/api/provider-bundles/order",
            put(update_provider_bundle_order),
        )
        .route(
            "/api/provider-bundles/validate-draft",
            post(validate_provider_bundle_draft),
        )
        .route(
            "/api/provider-bundles/check-draft",
            post(providers::draft_check::check_provider_bundle_draft),
        )
        .route(
            "/api/provider-bundles/:id",
            get(get_provider_bundle)
                .patch(update_provider_bundle)
                .delete(delete_provider_bundle),
        )
        .route(
            "/api/provider-bundles/:id/delete-preview",
            get(provider_bundle_delete_preview),
        )
        .route(
            "/api/provider-bundles/:id/rebind-custom",
            post(rebind_custom_provider_bundle),
        )
        .route(
            "/api/provider-bundles/:id/share-preflight",
            get(provider_bundle_share_preflight),
        )
        .route("/api/providers", get(list_providers).post(create_provider))
        .route(
            "/api/providers/:id",
            get(get_provider)
                .patch(update_provider)
                .delete(delete_provider),
        )
        .route("/api/providers/export", get(export_providers))
        .route("/api/providers/import", post(import_providers))
        .route(
            "/api/providers/account-bindings/migration",
            get(preview_provider_account_binding_migration)
                .post(apply_provider_account_binding_migration),
        )
        .route("/api/providers/health", get(provider_health))
        .route(
            "/api/providers/storage-migration",
            get(provider_storage_migration),
        )
        .route("/api/providers/test", post(test_providers))
        .route("/api/providers/:id/test", post(test_provider))
        .route(
            "/api/providers/:id/inference-test",
            post(test_provider_inference),
        )
        .route("/api/providers/:id/codex-image-test",post(test_codex_image))
        .route(
            "/api/providers/:id/coding-plan-quota",
            get(get_coding_plan_quota).post(refresh_coding_plan_quota),
        )
        .route(
            "/api/providers/:id/account-usage",
            get(get_provider_account_usage).post(refresh_provider_account_usage),
        )
        .route(
            "/api/providers/:id/fetch-models",
            post(fetch_provider_models),
        )
        .route(
            "/api/providers/:id/delete-preview",
            get(provider_delete_preview),
        )
        .route(
            "/api/providers/:id/adopt-profile",
            post(adopt_provider_profile),
        )
        .route(
            "/api/providers/:id/rebind-custom",
            post(rebind_custom_provider),
        )
        .route(
            "/api/providers/:id/clone-as-custom",
            post(clone_provider_as_custom),
        )
        .route(
            "/api/providers/from-preset",
            post(create_provider_from_preset),
        )
        .route("/api/provider-presets", get(provider_presets))
        .route("/api/provider-registry", get(provider_registry))
        .route("/api/provider-coverage", get(provider_coverage))
        .route("/api/provider-matrix", get(provider_matrix))
        .route("/api/provider-type", post(provider_type))
        .route("/api/accounts", get(list_accounts).post(upsert_account))
        .route(
            "/api/accounts/codex/active",
            post(select_active_codex_oauth_account),
        )
        .route("/api/accounts/capabilities", get(account_capabilities))
        .route(
            "/api/accounts/import-templates",
            get(account_import_templates),
        )
        .route(
            "/api/accounts/claude/credentials/import",
            post(import_claude_credentials),
        )
        .route(
            "/api/accounts/grok/auth-json/import",
            post(import_grok_auth_json),
        )
        .route(
            "/api/accounts/kiro/credentials/import",
            post(import_kiro_credentials_json),
        )
        .route(
            "/api/accounts/kiro/local/import",
            post(import_kiro_local_credentials),
        )
        .route(
            "/api/accounts/kiro/api-key/import",
            post(import_kiro_api_key),
        )
        .route("/api/accounts/login/start", post(start_account_login))
        .route("/api/accounts/login/callback", get(account_login_callback))
        .route("/api/accounts/login/finish", post(finish_account_login))
        .route("/api/accounts/login/cancel", post(cancel_account_login))
        .route(
            "/web-api/oauth/claude-cli/callback",
            get(claude_cli_oauth_callback),
        )
        .route(
            "/api/accounts/copilot/device/start",
            post(start_copilot_device_login),
        )
        .route(
            "/api/accounts/copilot/device/poll",
            post(poll_copilot_device_login),
        )
        .route(
            "/api/accounts/kiro/device/start",
            post(start_kiro_device_login),
        )
        .route(
            "/api/accounts/kiro/device/poll",
            post(poll_kiro_device_login),
        )
        .route(
            "/api/accounts/amazon-q/device/start",
            post(start_amazon_q_device_login),
        )
        .route(
            "/api/accounts/amazon-q/device/poll",
            post(poll_amazon_q_device_login),
        )
        .route(
            "/api/accounts/codex/device/start",
            post(start_codex_device_login),
        )
        .route(
            "/api/accounts/codex/device/poll",
            post(poll_codex_device_login),
        )
        .route(
            "/api/accounts/codex/device/cancel",
            post(cancel_codex_device_login),
        )
        .route(
            "/api/accounts/grok/device/start",
            post(start_grok_device_login),
        )
        .route(
            "/api/accounts/grok/device/poll",
            post(poll_grok_device_login),
        )
        .route(
            "/api/accounts/grok/device/cancel",
            post(cancel_grok_device_login),
        )
        .route(
            "/api/accounts/muse/device/start",
            post(start_muse_device_login),
        )
        .route(
            "/api/accounts/muse/device/poll",
            post(poll_muse_device_login),
        )
        .route(
            "/api/accounts/muse/device/cancel",
            post(cancel_muse_device_login),
        )
        .route(
            "/api/accounts/kimi/device/start",
            post(start_kimi_device_login),
        )
        .route(
            "/api/accounts/kimi/device/poll",
            post(poll_kimi_device_login),
        )
        .route(
            "/api/accounts/kimi/device/cancel",
            post(cancel_kimi_device_login),
        )
        .route(
            "/api/accounts/qoder/device/start",
            post(start_qoder_device_login),
        )
        .route(
            "/api/accounts/qoder/device/poll",
            post(poll_qoder_device_login),
        )
        .route(
            "/api/accounts/qoder/device/cancel",
            post(cancel_qoder_device_login),
        )
        .route("/api/accounts/buddy/import", post(import_buddy_credentials))
        .route(
            "/api/accounts/codebuddy/login/start",
            post(start_codebuddy_login),
        )
        .route(
            "/api/accounts/workbuddy/login/start",
            post(start_workbuddy_login),
        )
        .route(
            "/api/accounts/codebuddy/login/poll",
            post(poll_codebuddy_login),
        )
        .route(
            "/api/accounts/workbuddy/login/poll",
            post(poll_workbuddy_login),
        )
        .route(
            "/api/accounts/codebuddy/login/cancel",
            post(cancel_codebuddy_login),
        )
        .route(
            "/api/accounts/workbuddy/login/cancel",
            post(cancel_workbuddy_login),
        )
        .route("/api/accounts/trae/login/start", post(start_trae_login))
        .route("/api/accounts/trae/login/status", post(trae_login_status))
        .route(
            "/api/accounts/trae/login/complete",
            post(complete_trae_login),
        )
        .route("/api/accounts/trae/login/cancel", post(cancel_trae_login))
        .route(
            "/authorize",
            get(trae_login_callback),
        )
        .route("/api/accounts/qoder/pat/import", post(import_qoder_pat))
        .route("/api/accounts/:id", delete(delete_account))
        .route(
            "/api/accounts/:id/delete-preview",
            get(account_delete_preview),
        )
        .route("/api/accounts/:id/refresh", post(refresh_account))
        .route("/api/accounts/:id/refresh-plan", get(account_refresh_plan))
        .route("/api/accounts/:id/quota", get(account_quota))
        .route("/api/accounts/:id/workbuddy-activities", get(activity_view))
        .route("/api/accounts/:id/workbuddy-activities/refresh", post(activity_refresh))
        .route("/api/accounts/:id/workbuddy-activities/policy", put(activity_policy))
        .route("/api/accounts/:id/workbuddy-activities/operations", post(activity_run))
        .route("/api/accounts/:id/workbuddy-activities/operations/:operation", get(activity_operation))
        .route(
            "/api/accounts/:id/checkin",
            get(account_checkin)
                .put(set_account_checkin_policy)
                .post(run_account_checkin),
        )
        .route("/api/provider-limits", get(provider_limits))
        .route(
            "/api/providers/:id/limits",
            get(provider_limits_for_provider),
        )
        .route(
            "/api/usage/router-sync/retry",
            post(retry_usage_router_sync),
        )
        .route("/api/shares", get(list_shares).post(upsert_share))
        .route("/api/shares/reuse-candidates", get(share_reuse_candidates))
        .route("/api/shares/export", get(export_shares))
        .route("/api/shares/import", post(import_shares))
        .route("/api/shares/:id", delete(delete_share))
        .route("/api/shares/:id/connect-info", get(share_connect_info))
        .route("/api/shares/:id/subdomain", post(update_share_subdomain))
        .route("/api/shares/:id/binding", post(update_share_binding))
        .route("/api/shares/:id/bindings", post(add_share_binding))
        .route(
            "/api/shares/:id/bindings/remove",
            post(remove_share_binding),
        )
        .route("/api/shares/:id/pause", post(pause_share))
        .route("/api/shares/:id/resume", post(resume_share))
        .route("/api/shares/:id/tunnel/start", post(start_share_tunnel))
        .route("/api/shares/:id/tunnel/stop", post(stop_share_tunnel))
        .route("/api/shares/tunnels/restore", post(restore_share_tunnels))
        .route("/api/shares/:id/reset-usage", post(reset_share_usage))
        .route(
            "/api/shares/runtime-snapshot",
            post(refresh_share_snapshots),
        )
        .route(
            "/api/router/config",
            get(router_config).post(update_router_config),
        )
        .route(
            "/api/router/client-tunnel",
            get(client_tunnel_status).post(update_client_tunnel),
        )
        .route("/api/router/client-tunnel/claim", post(claim_client_tunnel))
        .route(
            "/api/router/client-tunnel/lease",
            post(issue_client_tunnel_lease),
        )
        .route("/api/router/client-tunnel/reconnect", post(reconnect_client_tunnel))
        .route("/api/router/client-tunnel/stop", post(stop_client_tunnel))
        .route(
            "/web-api/router/client-tunnel/subdomain-check",
            get(web_client_tunnel_subdomain_check),
        )
        .route("/api/router/tunnels", get(router_tunnels))
        .route("/api/router/heartbeat", post(router_heartbeat))
        .route("/api/router/status", get(router_status))
        .route("/api/router/diagnostics", get(router_diagnostics))
        .route("/api/router/register", post(router_register))
        .route(
            "/api/router/share-edits/pull",
            post(router_pull_share_edits),
        )
        .route("/api/proxy/capabilities", get(proxy_capabilities))
        .route("/web-api/auth/methods", get(web_auth_methods).layer(axum::middleware::map_response(private_auth_response)))
        // Older Web bundles: answer with a clear "sign in on the Router" error.
        .route("/web-api/auth/email/request-code", post(local_sign_in_removed))
        .route("/web-api/auth/email/verify-code", post(local_sign_in_removed))
        .route("/web-api/auth/password/*path", post(local_sign_in_removed))
        .route("/web-api/auth/session/refresh", post(local_sign_in_removed))
        .route(
            "/web-api/oauth/openai-cli/callback",
            get(openai_cli_oauth_callback),
        )
        .route("/web-api/owner/backup",post(market_workspace::owner_export))
        .route(
            "/web-api/backups/:id/download",
            post(backup_transfer::download),
        )
        .route(
            "/web-api/backup-imports",
            post(backup_transfer::start_import),
        )
        .route(
            "/web-api/backup-imports/:id",
            get(backup_transfer::import_status)
                .post(backup_transfer::append_import)
                .delete(backup_transfer::cancel_import)
                .layer(DefaultBodyLimit::max(
                    crate::state::backup_transfer::UPLOAD_CHUNK_BYTES,
                )),
        )
        .route("/web-api/debug/*path", axum::routing::any(debug_api))
        .route(
            "/web-api/terminal/stream",
            get(crate::api::terminal::terminal_stream),
        )
        .route(
            "/web-api/terminal/input",
            post(crate::api::terminal::terminal_input),
        )
        .route(
            "/web-api/terminal/resize",
            post(crate::api::terminal::terminal_resize),
        )
        .route(
            "/web-api/terminal/session/end",
            post(crate::api::terminal::terminal_session_end),
        )
        .route("/web-api/events", get(events))
        .route("/web-api/debug/runtime", get(debug_runtime))
        .route("/web-api/debug/diagnostics", get(debug_diagnostics))
        .route("/web-api/debug/logs/tail", get(debug_logs_tail))
        .route("/web-api/debug/restart", post(debug_restart))
        .route(
            "/web-api/debug/operations/:operation_id",
            get(debug_restart_status),
        )
        .route("/web-api/debug/upgrade", post(debug_upgrade_start))
        .route("/web-api/debug/upgrade/status", get(debug_upgrade_status))
        .route("/web-api/debug/upgrade/stream", get(debug_upgrade_stream))
        .route(
            "/web-api/admin/upgrade/stream",
            get(crate::api::self_update::admin_upgrade_stream),
        )
        .route(
            "/web-api/admin/upgrade/status",
            get(crate::api::self_update::admin_upgrade_status),
        )
        .route(
            "/web-api/admin/logs/tail",
            get(crate::api::logs::admin_logs_tail),
        )
        .merge(inference_router(state.clone()))
        .layer(middleware::from_fn_with_state(state.clone(), market_workspace::authorize))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            verify_router_ingress,
        ))
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http().make_span_with(|request: &Request| {
            // OAuth callbacks carry single-use codes in their query string.
            // Preserve request tracing without recording query credentials.
            tracing::debug_span!("request", method = %request.method(), uri = request.uri().path(), version = ?request.version())
        }))
        .with_state(state.clone());

    match state.web_dist_dir.as_ref() {
        Some(web_dist_dir) if web_dist_dir.is_dir() => {
            app = app.fallback_service(ServeDir::new(web_dist_dir));
        }
        Some(web_dist_dir) => {
            tracing::warn!(
                web_dist_dir = %web_dist_dir.display(),
                "configured web dist directory is missing; using embedded web assets"
            );
            app = app.fallback(embedded_web_asset);
        }
        None if web_assets::asset_count() > 0 => {
            app = app.fallback(embedded_web_asset);
        }
        None => {
            app = app.fallback(web_dist_missing);
        }
    }
    // Observe the transport headers before ingress verification strips them.
    // Cover fallback assets served through the client-web tunnel as well.
    app = app.layer(middleware::from_fn(edge::finish_tunnel_http));
    app
}

fn inference_router(state: ServerState) -> Router<ServerState> {
    // 启动时定格的本地上限。它只是内存兜底：Router ingress 请求的真正策略闸门是
    // `verify_router_ingress` 里的 `min(本地上限, Router 声明上限)`。
    let limits = state.request_body_limits;
    Router::new()
        .route("/v1/models", get(proxy_models_or_manifest))
        .route("/models", get(proxy_models_or_manifest))
        .route(
            "/backend-api/codex/models",
            get(proxy_codex_models_manifest),
        )
        .route("/v1/messages", post(proxy_claude_messages))
        .route("/claude/v1/messages", post(proxy_claude_messages))
        .route("/v1/messages/count_tokens", post(proxy_claude_count_tokens))
        .route(
            "/claude/v1/messages/count_tokens",
            post(proxy_claude_count_tokens),
        )
        .route("/v1/chat/completions", post(proxy_codex_chat_completions))
        .route(
            "/v1/v1/chat/completions",
            post(proxy_codex_chat_completions),
        )
        .route("/chat/completions", post(proxy_codex_chat_completions))
        .route(
            "/codex/v1/chat/completions",
            post(proxy_codex_chat_completions),
        )
        .route(
            "/v1/responses",
            post(proxy_codex_responses).get(proxy_codex_responses_ws),
        )
        .route(
            "/v1/responses/:id",
            get(proxy_response_resource).delete(proxy_response_resource),
        )
        .route("/v1/responses/:id/cancel", post(proxy_response_resource))
        .route(
            "/v1/responses/compact",
            post(proxy_codex_responses_compact).get(proxy_codex_responses_compact_ws),
        )
        .route(
            "/v1/v1/responses",
            post(proxy_codex_responses).get(proxy_codex_responses_ws),
        )
        .route(
            "/v1/v1/responses/compact",
            post(proxy_codex_responses_compact).get(proxy_codex_responses_compact_ws),
        )
        .route(
            "/responses",
            post(proxy_codex_responses).get(proxy_codex_responses_ws),
        )
        .route(
            "/responses/compact",
            post(proxy_codex_responses_compact).get(proxy_codex_responses_compact_ws),
        )
        .route(
            "/codex/v1/responses",
            post(proxy_codex_responses).get(proxy_codex_responses_ws),
        )
        .route(
            "/codex/v1/responses/compact",
            post(proxy_codex_responses_compact),
        )
        .route("/backend-api/codex/responses", post(proxy_codex_responses))
        .route(
            "/backend-api/codex/responses/compact",
            post(proxy_codex_responses_compact),
        )
        .route(
            "/v1/responses/input_tokens",
            post(proxy_responses_input_tokens),
        )
        .route(
            "/responses/input_tokens",
            post(proxy_responses_input_tokens),
        )
        .route("/muse-code/models", get(muse_cli))
        .route("/muse-code/config", get(muse_cli))
        .route("/muse-code/search", post(muse_cli))
        .route("/muse-code/browser_open", post(muse_cli))
        .route("/v1/muse-code/models", get(muse_cli))
        .route("/v1/muse-code/config", get(muse_cli))
        .route("/v1/muse-code/search", post(muse_cli))
        .route("/v1/muse-code/browser_open", post(muse_cli))
        .route("/alpha/search", post(proxy_codex_alpha_search))
        .route("/v1/alpha/search", post(proxy_codex_alpha_search))
        .route(
            "/backend-api/codex/alpha/search",
            post(proxy_codex_alpha_search),
        )
        .route(
            "/v1/images/files/:token",
            get(ephemeral_image_file).head(ephemeral_image_file),
        )
        .route(
            "/v1/images/generations",
            post(proxy_images_generations).layer(DefaultBodyLimit::max(limits.image_bytes)),
        )
        .route(
            "/images/generations",
            post(proxy_images_generations).layer(DefaultBodyLimit::max(limits.image_bytes)),
        )
        .route(
            "/v1/images/edits",
            post(proxy_images_edits).layer(DefaultBodyLimit::max(limits.image_bytes)),
        )
        .route(
            "/images/edits",
            post(proxy_images_edits).layer(DefaultBodyLimit::max(limits.image_bytes)),
        )
        .route(
            "/v1/videos",
            post(proxy_grok_videos_generations).layer(DefaultBodyLimit::max(limits.media_bytes)),
        )
        .route(
            "/v1/videos/generations",
            post(proxy_grok_videos_generations).layer(DefaultBodyLimit::max(limits.media_bytes)),
        )
        .route(
            "/videos/generations",
            post(proxy_grok_videos_generations).layer(DefaultBodyLimit::max(limits.media_bytes)),
        )
        .route(
            "/v1/muse/media/:id",
            get(muse_media_status).delete(muse_media_cancel),
        )
        .route("/v1/muse/media/:id/content", get(muse_media_content))
        .route("/v1/videos/:id/content", get(proxy_video_content))
        .route(
            "/v1/videos/:request_id",
            get(proxy_grok_video_status).delete(muse_media_cancel),
        )
        .route("/videos/:request_id", get(proxy_grok_video_status))
        .route("/v1/models/*path", post(proxy_gemini_model_action))
        .route("/v1beta/*path", any(proxy_gemini))
        .route("/gemini/v1/*path", any(proxy_gemini))
        .route("/gemini/v1beta/*path", any(proxy_gemini))
        // 兜底内存上限：覆盖所有上面未单独放宽的推理路由（`/v1/responses`、
        // `/v1/messages` 等）。路由级 layer 更靠内，因此图片/视频档仍然生效。
        .layer(DefaultBodyLimit::max(limits.default_bytes))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            require_router_share_ingress,
        ))
        .layer(middleware::from_fn_with_state(
            state,
            audit_inference_request,
        ))
}

async fn require_router_share_ingress(
    State(state): State<ServerState>,
    mut request: Request,
    next: Next,
) -> Response {
    if let Some(context) = request
        .extensions()
        .get::<crate::clients::router::ingress::IngressContext>()
    {
        if context.share_id.is_none() {
            return ApiError::forbidden("inference requires a Router Share binding")
                .into_response();
        }
        return next.run(request).await;
    }
    let loopback = request
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .is_some_and(|peer| peer.0.ip().is_loopback());
    let (_, grant, live) = state.market_workspace.access();
    if let Some(grant) = grant.filter(|_| {
        loopback
            && live
            && session::bearer_token(request.headers())
                .is_some_and(|v| state.market_workspace.token_matches(v))
    }) {
        let share = request.headers().get("x-workspace-share").cloned();
        if let Some(share) =
            share.filter(|h| h.to_str().is_ok_and(|v| !v.is_empty() && v.len() <= 512))
        {
            let known = state
                .shares
                .read()
                .await
                .get(share.to_str().unwrap_or_default())
                .is_some();
            if known {
                let headers = request.headers_mut();
                headers.remove(axum::http::header::AUTHORIZATION);
                headers.insert("x-tokenswitch-share-id", share);
                if let Ok(email) = grant.tenant_email.parse() {
                    headers.insert("x-tokenswitch-user-email", email);
                    let limit = state.request_body_limits.for_path(request.uri().path());
                    let permit = match edge::admit(&state, &mut request, limit) {
                        Ok(permit) => permit,
                        Err(status) => return edge::reject(status),
                    };
                    return edge::hold(next.run(request).await, permit);
                }
            }
        }
        return ApiError::forbidden("select a Share in this workspace").into_response();
    }
    ApiError::unauthorized("inference requires signed Router Share ingress").into_response()
}

fn responses_identity(
    state: &ServerState,
    context: &crate::clients::router::ingress::IngressContext,
) -> Option<proxy::codex_session::Identity> {
    use sha2::{Digest, Sha256};
    let session = context.responses_session.as_ref()?;
    let scope = serde_json::to_vec(&(
        state.process_instance_id.as_str(),
        &context.router_id,
        &context.installation_id,
        &context.route_id,
        &context.share_id,
        &context.user_email,
        &session.connection,
        session.generation,
    ))
    .ok()?;
    Some(proxy::codex_session::Identity {
        scope: hex::encode(Sha256::digest(scope)),
        turn: session.turn,
        request: session
            .interrupt_request
            .clone()
            .unwrap_or_else(|| context.request_id.clone()),
    })
}

async fn verify_router_ingress(
    State(state): State<ServerState>,
    mut request: Request,
    next: Next,
) -> Response {
    use crate::clients::router::ingress::{INGRESS_CONTEXT_HEADER, INGRESS_SIGNATURE_HEADER};

    if state.is_shutting_down()
        || (state.lifecycle_stopping()
            && !matches!(
                request.uri().path(),
                PROCESS_SHUTDOWN_PATH | "/_ctl/process/uninstall"
            ))
    {
        return (StatusCode::SERVICE_UNAVAILABLE, "Client is stopping").into_response();
    }
    let transport_request_id = new_transport_request_id();
    request
        .extensions_mut()
        .insert(transport_request_id.clone());
    let audit_method = request.method().clone();
    let audit_path = request.uri().path().to_string();
    let encoded = request
        .headers()
        .get(INGRESS_CONTEXT_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let signature = request
        .headers()
        .get(INGRESS_SIGNATURE_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    // Router 声明的请求体上限。必须在下面的剥离循环之前读取。
    let router_declared = router_declared_body_limit(request.headers());
    for name in [
        INGRESS_CONTEXT_HEADER,
        INGRESS_SIGNATURE_HEADER,
        crate::clients::router::ingress::INGRESS_BODY_LIMIT_HEADER,
        tunnel_body::CAPABILITY,
        crate::clients::router::ingress::INTERNAL_INGRESS_ERROR_HEADER,
        "x-tokenswitch-share-id",
        "x-tokenswitch-share-subdomain",
        "x-tokenswitch-share-host",
        "x-tokenswitch-user-email",
        "x-tokenswitch-user-country",
        "x-tokenswitch-user-country-iso3",
        "x-tokenswitch-request-id",
        "x-tokenswitch-health-check",
        "x-tokenswitch-data-source",
        "x-tokenswitch-source",
        "x-tokenswitch-web-user-email",
        "x-tokenswitch-web-role",
        "x-tokenswitch-installation-id",
        "x-tokenswitch-client-tunnel-subdomain",
        "x-tokenswitch-client-tunnel-host",
    ] {
        request.headers_mut().remove(name);
    }

    let received = std::time::Instant::now();
    let context = match (encoded, signature) {
        (None, None) => None,
        (Some(encoded), Some(signature)) => {
            let config = state.config.read().await;
            let Some(identity) = config.registered_router_identity() else {
                return audited_router_ingress_rejection(
                    &state,
                    &audit_method,
                    &audit_path,
                    &transport_request_id,
                    "router_identity_unavailable",
                    None,
                );
            };
            let Some(control_secret) = identity.control_secret.as_deref() else {
                return audited_router_ingress_rejection(
                    &state,
                    &audit_method,
                    &audit_path,
                    &transport_request_id,
                    "control_secret_unavailable",
                    None,
                );
            };
            let router_id = match crate::clients::router::client::tunnel_router_id(&config) {
                Ok(router_id) => router_id,
                Err(_) => {
                    return audited_router_ingress_rejection(
                        &state,
                        &audit_method,
                        &audit_path,
                        &transport_request_id,
                        "router_binding_invalid",
                        None,
                    );
                }
            };
            let now_ms = chrono::Utc::now().timestamp_millis();
            match crate::clients::router::ingress::verify_envelope(
                &encoded,
                &signature,
                control_secret,
                &router_id,
                &identity.installation_id,
                now_ms,
            ) {
                Ok(context) => Some(context),
                Err(error) => {
                    let timing = error.timing();
                    tracing::warn!(
                        error = %error,
                        ingress_error = error.code(),
                        ingress_age_ms = timing.map(|(issued_at_ms, now_ms)| now_ms.saturating_sub(issued_at_ms)),
                        "router ingress context rejected"
                    );
                    return audited_router_ingress_rejection(
                        &state,
                        &audit_method,
                        &audit_path,
                        &transport_request_id,
                        error.code(),
                        timing,
                    );
                }
            }
        }
        _ => {
            return audited_router_ingress_rejection(
                &state,
                &audit_method,
                &audit_path,
                &transport_request_id,
                "headers_incomplete",
                None,
            );
        }
    };

    let Some(context) = context else {
        let mut response = next.run(request).await;
        strip_internal_ingress_response_headers(&mut response);
        return response;
    };
    if context.signature_version != crate::clients::router::ingress::SIGNATURE_VERSION_V2
        && (context.token_market.is_some()
            || !state.accept_market_context(&context, &[], &mut false).await)
    {
        return audited_router_ingress_rejection(
            &state,
            &audit_method,
            &audit_path,
            &transport_request_id,
            "token_market_scope_mismatch",
            None,
        );
    }
    let body_limit = resolve_router_ingress_body_limit(
        &state.request_body_limits,
        request.uri().path(),
        router_declared,
    );
    let control = context
        .responses_session
        .as_ref()
        .is_some_and(|s| s.interrupt_request.is_some());
    let body_limit = if control {
        4096
    } else if context.share_id.is_some() && edge::control_read(&request) {
        0
    } else {
        body_limit
    };
    let permit = if control {
        match crate::infra::resources::start(crate::infra::resources::Work::Control) {
            Ok(permit) => Some(std::sync::Arc::new(permit)),
            Err(_) => return edge::reject(StatusCode::SERVICE_UNAVAILABLE),
        }
    } else if context.share_id.is_some() {
        match edge::admit_upload(&state, &mut request, body_limit, context.tunnel_zstd_bytes) {
            Ok(permit) => permit,
            Err(status) => {
                let reason = if status == StatusCode::PAYLOAD_TOO_LARGE {
                    "request_body_too_large"
                } else {
                    "tokenswitch_client_capacity"
                };
                record_ingress_rejection(
                    &state,
                    &audit_method,
                    &audit_path,
                    &transport_request_id,
                    reason,
                    status,
                );
                // The request has not reached inference. No account or
                // share data is needed to report this admission failure.
                let mut response = edge::reject(status);
                if context.token_market.is_some() && status == StatusCode::SERVICE_UNAVAILABLE {
                    response.headers_mut().insert(
                        "x-tokenswitch-internal-market-error",
                        HeaderValue::from_static("tokenswitch_client_capacity"),
                    );
                }
                return response;
            }
        }
    } else {
        None
    };
    // Claim the verified envelope before awaiting a potentially long body.
    // Otherwise two parallel uploads can both finish after the replay TTL.
    match state.accept_router_ingress_request(&context, chrono::Utc::now().timestamp_millis()) {
        crate::clients::router::ingress::IngressReplayDecision::Accepted => {}
        crate::clients::router::ingress::IngressReplayDecision::Replay => {
            return audited_router_ingress_rejection(
                &state,
                &audit_method,
                &audit_path,
                &transport_request_id,
                "replayed_request_id",
                None,
            );
        }
        crate::clients::router::ingress::IngressReplayDecision::Capacity => {
            return audited_router_ingress_rejection(
                &state,
                &audit_method,
                &audit_path,
                &transport_request_id,
                "replay_cache_capacity",
                None,
            );
        }
    }
    let mut market_search = false;
    if context.signature_version == crate::clients::router::ingress::SIGNATURE_VERSION_V2 {
        let method = request.method().as_str().to_string();
        let path_and_query = request
            .uri()
            .path_and_query()
            .map(|target| target.as_str().to_string())
            .unwrap_or_else(|| "/".to_string());
        let (mut parts, body) = request.into_parts();
        let body = match tunnel_body::read(
            body,
            &mut parts.headers,
            body_limit,
            context.share_id.is_some(),
            context.tunnel_zstd_bytes,
            permit.clone(),
        )
        .await
        {
            Ok(body) => body,
            Err(error) => {
                let status = error.status();
                record_ingress_rejection(
                    &state,
                    &audit_method,
                    &audit_path,
                    &transport_request_id,
                    error.code(),
                    status,
                );
                let mut response = status.into_response();
                response.headers_mut().insert(
                    crate::clients::router::ingress::INTERNAL_INGRESS_ERROR_HEADER,
                    HeaderValue::from_static(error.code()),
                );
                return response;
            }
        };
        let body_sha256 = crate::clients::router::ingress::body_sha256_hex(&body);
        if let Err(error) = crate::clients::router::ingress::verify_request_binding(
            &context,
            &method,
            &path_and_query,
            &body_sha256,
        ) {
            tracing::warn!(
                error = %error,
                ingress_error = error.code(),
                "router ingress request binding rejected"
            );
            return audited_router_ingress_rejection(
                &state,
                &audit_method,
                &audit_path,
                &transport_request_id,
                error.code(),
                None,
            );
        }
        if let Some(code) = crate::state::token_market::permit_rejection(&context, received) {
            let mut response = StatusCode::CONFLICT.into_response();
            response.headers_mut().insert(
                "x-tokenswitch-internal-market-error",
                HeaderValue::from_static(code),
            );
            return response;
        }
        if !state
            .accept_market_context(&context, &body, &mut market_search)
            .await
        {
            return audited_router_ingress_rejection(
                &state,
                &audit_method,
                &audit_path,
                &transport_request_id,
                "token_market_scope_mismatch",
                None,
            );
        }
        if control {
            let Some(id) = responses_identity(&state, &context) else {
                return StatusCode::FORBIDDEN.into_response();
            };
            return match proxy::codex_session::interrupt(id, &body).await {
                Ok(ack) => Json(ack).into_response(),
                Err(status) => status.into_response(),
            };
        }
        request = Request::from_parts(parts, Body::from(body));
    }
    request.extensions_mut().insert(context.clone());
    request
        .extensions_mut()
        .insert(IngressBodyLimit(body_limit));
    let headers = request.headers_mut();
    for (name, value) in [
        ("x-tokenswitch-share-id", context.share_id.as_deref()),
        (
            "x-tokenswitch-share-subdomain",
            context.public_host.split('.').next(),
        ),
        (
            "x-tokenswitch-share-host",
            context
                .share_id
                .as_ref()
                .map(|_| context.public_host.as_str()),
        ),
        ("x-tokenswitch-user-email", context.user_email.as_deref()),
        (
            "x-tokenswitch-user-country",
            context.user_country.as_deref(),
        ),
        (
            "x-tokenswitch-request-id",
            Some(context.request_id.as_str()),
        ),
    ] {
        if let Some(value) = value.and_then(|value| value.parse().ok()) {
            headers.insert(name, value);
        }
    }
    if context.is_health_check {
        headers.insert("x-tokenswitch-health-check", HeaderValue::from_static("1"));
    }
    if context.share_id.is_none() {
        for (name, value) in [
            (
                "x-tokenswitch-web-user-email",
                context.user_email.as_deref(),
            ),
            ("x-tokenswitch-web-role", context.user_role.as_deref()),
            (
                "x-tokenswitch-installation-id",
                Some(context.installation_id.as_str()),
            ),
            (
                "x-tokenswitch-client-tunnel-subdomain",
                context.public_host.split('.').next(),
            ),
            (
                "x-tokenswitch-client-tunnel-host",
                Some(context.public_host.as_str()),
            ),
        ] {
            if let Some(value) = value.and_then(|value| value.parse().ok()) {
                headers.insert(name, value);
            }
        }
    }
    let gate = state.market_gate(&context, received, market_search).await;
    let mut response = if let Some(gate) = gate.clone() {
        crate::state::token_market::EXECUTION
            .scope(gate, next.run(request))
            .await
    } else if context.token_market.is_some() {
        return audited_router_ingress_rejection(
            &state,
            &audit_method,
            &audit_path,
            &transport_request_id,
            "token_market_scope_mismatch",
            None,
        );
    } else if context.share_id.is_none() {
        edge::web_stream(request, next).await
    } else if let Some(id) = responses_identity(&state, &context) {
        request.headers_mut().insert(
            "x-tokenswitch-responses-websocket",
            HeaderValue::from_static("1"),
        );
        proxy::codex_session::SIGNED
            .scope(id, next.run(request))
            .await
    } else {
        next.run(request).await
    };
    if response.status().is_success() && gate.as_ref().is_some_and(|g| !g.sent()) {
        return audited_router_ingress_rejection(
            &state,
            &audit_method,
            &audit_path,
            &transport_request_id,
            "token_market_scope_mismatch",
            None,
        );
    }
    strip_internal_ingress_response_headers(&mut response);
    // Only locally derived facts may cross a verified Share ingress.
    if context.responses_session.is_some() && response.status().is_success() {
        let mode = response
            .extensions()
            .get::<proxy::WsTransfer>()
            .map_or("http_bridge", |v| v.0);
        response.headers_mut().insert(
            "x-tokenswitch-internal-responses-transport",
            HeaderValue::from_static(mode),
        );
    }
    if let Some(share_id) = context.share_id.as_deref() {
        use crate::state::ClaudeLimitSignal;
        if response.status() == StatusCode::TOO_MANY_REQUESTS
            && matches!(
                audit_path.strip_prefix("/claude").unwrap_or(&audit_path),
                "/v1/messages" | "/v1/messages/count_tokens"
            )
        {
            let mut signal = response.extensions_mut().remove::<ClaudeLimitSignal>();
            if response
                .extensions()
                .get::<error::LocalInferenceCode>()
                .is_some_and(|code| code.0 == "tokenswitch_rate_limited")
            {
                signal = match response
                    .headers()
                    .get("x-tokenswitch-error-scope")
                    .and_then(|s| s.to_str().ok())
                {
                    Some("model_rate_limit") => Some(ClaudeLimitSignal("model".to_owned())),
                    Some("account_rate_limit") => {
                        state.claude_shared_limit_signal(share_id, None).await
                    }
                    _ => None,
                };
            }
            if let Some(value) = signal.and_then(|s| HeaderValue::from_str(&s.0).ok()) {
                response
                    .headers_mut()
                    .insert(ClaudeLimitSignal::HEADER, value);
            }
        }
        if let Some(signal) = response
            .extensions()
            .get::<proxy::policy::Signal>()
            .copied()
        {
            response.headers_mut().insert(
                proxy::policy::HEADER,
                HeaderValue::from_static(signal.reason()),
            );
        }
    }
    if let Some(meta) = &context.token_market {
        if let Some((current, limit)) =
            proxy::market_capacity(&state, &meta.app, &meta.provider_id).await
        {
            if let Ok(v) = HeaderValue::from_str(&format!("{current}/{limit}")) {
                response
                    .headers_mut()
                    .insert("x-tokenswitch-internal-market-load", v);
            }
        }
        if let Some(code) = gate.as_ref().filter(|g| !g.sent()).and_then(|g| {
            g.refusal().or_else(|| {
                response
                    .extensions()
                    .get::<error::LocalInferenceCode>()
                    .map(|x| x.0)
            })
        }) {
            response.headers_mut().insert(
                "x-tokenswitch-internal-market-error",
                HeaderValue::from_static(code),
            );
        }
    }
    edge::hold(response, permit)
}

fn audited_router_ingress_rejection(
    state: &ServerState,
    method: &Method,
    path: &str,
    transport_request_id: &request_audit::TransportRequestId,
    code: &'static str,
    timing: Option<(i64, i64)>,
) -> Response {
    if is_inference_path(path) {
        record_ingress_rejection(
            state,
            method,
            path,
            transport_request_id,
            code,
            StatusCode::UNAUTHORIZED,
        );
    }
    router_ingress_rejection(code, timing)
}

/// Router 未声明上限时的兜底档位。等于本特性上线前的硬编码值，
/// 因此旧版 Router 转发过来的请求行为完全不变。
fn legacy_router_ingress_body_limit(path: &str) -> usize {
    match path {
        "/v1/images/generations" | "/images/generations" | "/v1/images/edits" | "/images/edits" => {
            proxy::CODEX_IMAGES_REQUEST_BODY_LIMIT_BYTES
        }
        "/v1/videos" | "/v1/videos/generations" | "/videos/generations" => {
            proxy::MEDIA_REQUEST_BODY_LIMIT_BYTES
        }
        _ => proxy::LEGACY_REQUEST_BODY_LIMIT_BYTES,
    }
}

/// 解析 Router 声明的上限。缺失、空、非数字、为 0 都视为"未声明"。
///
/// 该头不参与 ingress 签名，但也无需参与：调用方永远取 `min(本地上限, 声明值)`，
/// 伪造只能把自己的上限压低。Router 侧还会剥离来自公网的同名头。
fn router_declared_body_limit(headers: &axum::http::HeaderMap) -> Option<usize> {
    headers
        .get(crate::clients::router::ingress::INGRESS_BODY_LIMIT_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(|value| usize::try_from(value).unwrap_or(usize::MAX))
}

/// 本次 ingress 请求的生效上限。
///
/// - Router 声明了 → `min(本地上限, 声明值)`。Router 调大后 Client 自动跟随，
///   卖家的本地上限仍是不可逾越的天花板。
/// - Router 未声明（旧版 Router）→ 取本地上限和旧版上限的较小值。
fn resolve_router_ingress_body_limit(
    limits: &crate::domain::settings::config::RequestBodyLimits,
    path: &str,
    declared: Option<usize>,
) -> usize {
    match declared {
        Some(declared) => limits.for_path(path).min(declared),
        None => limits
            .for_path(path)
            .min(legacy_router_ingress_body_limit(path)),
    }
}

fn router_ingress_rejection(code: &'static str, timing: Option<(i64, i64)>) -> Response {
    use crate::clients::router::ingress::{
        INTERNAL_INGRESS_AGE_MS_HEADER, INTERNAL_INGRESS_ERROR_HEADER,
        INTERNAL_INGRESS_SERVER_TIME_MS_HEADER,
    };

    let mut response = StatusCode::UNAUTHORIZED.into_response();
    response.headers_mut().insert(
        INTERNAL_INGRESS_ERROR_HEADER,
        HeaderValue::from_static(code),
    );
    if let Some((issued_at_ms, now_ms)) = timing {
        if let Ok(value) = HeaderValue::from_str(&now_ms.saturating_sub(issued_at_ms).to_string()) {
            response
                .headers_mut()
                .insert(INTERNAL_INGRESS_AGE_MS_HEADER, value);
        }
        if let Ok(value) = HeaderValue::from_str(&now_ms.to_string()) {
            response
                .headers_mut()
                .insert(INTERNAL_INGRESS_SERVER_TIME_MS_HEADER, value);
        }
    }
    response
}

fn strip_internal_ingress_response_headers(response: &mut Response) {
    use crate::clients::router::ingress::{
        INTERNAL_INGRESS_AGE_MS_HEADER, INTERNAL_INGRESS_ERROR_HEADER,
        INTERNAL_INGRESS_SERVER_TIME_MS_HEADER,
    };

    for name in [
        INTERNAL_INGRESS_ERROR_HEADER,
        INTERNAL_INGRESS_AGE_MS_HEADER,
        INTERNAL_INGRESS_SERVER_TIME_MS_HEADER,
        "x-tokenswitch-internal-market-load",
        "x-tokenswitch-internal-market-error",
        proxy::policy::HEADER,
        crate::state::ClaudeLimitSignal::HEADER,
        tunnel_body::CAPABILITY,
        crate::clients::router::ingress::WS_CAPABILITY,
        "x-tokenswitch-internal-responses-transport",
    ] {
        response.headers_mut().remove(name);
    }
    // Only the control handler can attach this extension after authenticating
    // the health GET. No provider or public request header can advertise it.
    if response
        .extensions_mut()
        .remove::<tunnel_body::Advertise>()
        .is_some()
        && response.status().is_success()
    {
        response.headers_mut().insert(
            tunnel_body::CAPABILITY,
            HeaderValue::from_static(tunnel_body::ZSTD),
        );
        response.headers_mut().insert(
            crate::clients::router::ingress::WS_CAPABILITY,
            HeaderValue::from_static("v1"),
        );
    }
}

async fn embedded_web_asset(method: Method, uri: Uri, headers: HeaderMap) -> Response {
    if !matches!(method, Method::GET | Method::HEAD) {
        return web_dist_missing_response();
    }
    let Some(asset) = web_assets::asset_for_uri_path(uri.path()) else {
        return web_dist_missing_response();
    };

    asset.response(&method, &headers)
}

fn web_dist_missing_response() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(ErrorResponse {
            ok: false,
            error: "web dist asset not found".to_string(),
            code: None,
            error_type: None,
            status: Some(StatusCode::NOT_FOUND.as_u16()),
            retryable: None,
            retry_after_seconds: None,
            details: None,
        }),
    )
        .into_response()
}

async fn health(State(state): State<ServerState>) -> Json<HealthResponse> {
    let degraded = state.credential_persistence_degraded();
    let database_integrity_warning =
        crate::repository::server_sqlite::integrity::warning(&state.config_dir)
            .unwrap_or(Some("SQLite verification status unavailable"));
    Json(HealthResponse {
        ok: true,
        database_integrity_warning,
        status: if degraded || database_integrity_warning.is_some() {
            "degraded"
        } else {
            "healthy"
        },
        credential_persistence_degraded: degraded,
        config_dir: state.config_dir.display().to_string(),
        web_dist_dir: state
            .web_dist_dir
            .as_ref()
            .map(|path| path.display().to_string()),
        embedded_web_assets: web_assets::asset_count(),
        unix_ms: now_ms(),
    })
}

async fn readiness(State(state): State<ServerState>) -> Response {
    let mut reasons = Vec::new();
    if state.credential_persistence_degraded() {
        reasons.push("oauth_credential_persistence_degraded");
    }
    let ready = reasons.is_empty();
    // Shown for diagnosis only. Accounting faults do not stop API calls, so
    // they must not take the Client out of service either.
    if state.quota_usage_is_degraded() {
        reasons.push("quota_usage_persistence_degraded");
    }
    (
        if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        Json(ReadinessResponse {
            process_id: std::process::id(),
            process_instance_id: state.process_instance_id.clone(),
            ok: ready,
            status: if ready { "ready" } else { "degraded" },
            reasons,
        }),
    )
        .into_response()
}

async fn prometheus_metrics() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        crate::metrics::render(),
    )
}

async fn version(State(state): State<ServerState>) -> Json<VersionResponse> {
    Json(VersionResponse {
        build: build_info(),
        process_id: std::process::id(),
        process_instance_id: state.process_instance_id.clone(),
    })
}

async fn provider_coverage(State(state): State<ServerState>) -> Json<ProviderCoverage> {
    Json(state.provider_coverage.clone())
}

async fn provider_matrix() -> Json<crate::domain::providers::matrix::ProviderMatrix> {
    Json(crate::domain::providers::matrix::provider_matrix())
}

async fn provider_type(Json(input): Json<ProviderTypeRequest>) -> Json<ProviderTypeResponse> {
    Json(classify_provider_response(input.app, &input.provider))
}

async fn proxy_capabilities() -> Json<ProxyCapabilitiesResponse> {
    Json(ProxyCapabilitiesResponse {
        ok: true,
        capabilities: proxy::capabilities(),
    })
}

async fn proxy_models(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<ModelsQuery>,
) -> Result<Json<OpenAiModelsResponse>, InferenceApiError> {
    let app = query.app.unwrap_or(AppKind::Codex);
    let surface = inference_surface_for_app(app);
    let request_id = inference_request_id(&headers);
    // Dispatch by the signed Share's binding. Admission below rechecks the binding
    // before fetching, and revalidates it after the asynchronous catalog read.
    let share_id = headers
        .get("x-tokenswitch-share-id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim);
    let native_codex = {
        let shares = state.shares.read().await;
        share_id
            .and_then(|id| shares.get(id))
            .and_then(|share| share.bindings.iter().find(|b| b.app == app))
            .is_some_and(|binding| binding.provider_type == ProviderType::CodexOAuth)
    };
    if native_codex {
        let (execution, access) = proxy::bind_codex_models_manifest(
            &state,
            app,
            &headers,
            query.expected_share_id.as_deref(),
            query.expected_provider_id.as_deref(),
        )
        .await
        .map_err(|e| InferenceApiError::proxy(surface, request_id.clone(), e))?;
        if !execution.driver_is("oauth.openai_codex") {
            return Err(InferenceApiError::proxy(
                surface,
                request_id,
                proxy::ProxyError::conflict("Codex model catalog binding changed"),
            ));
        }
        let catalog = models::discovered_share_models_for_execution(&state, &execution)
            .await
            .map_err(|e| InferenceApiError::api(surface, request_id.clone(), e))?;
        access
            .revalidate(&state, &execution)
            .await
            .map_err(|e| InferenceApiError::proxy(surface, request_id, e))?;
        return Ok(Json(catalog));
    }
    let (provider_id, _share_guard) = validate_router_share_surface(&state, &headers, app)
        .await
        .map_err(|error| InferenceApiError::proxy(surface, request_id.clone(), error))?;
    ensure_models_expected_binding(
        query.expected_share_id.as_deref(),
        query.expected_provider_id.as_deref(),
        headers
            .get("x-tokenswitch-share-id")
            .and_then(|value| value.to_str().ok()),
        &provider_id,
    )
    .map_err(|error| InferenceApiError::proxy(surface, request_id.clone(), error))?;
    proxy_models_for_selection(&state, Some(app), Some(&provider_id))
        .await
        .map_err(|error| InferenceApiError::api(surface, request_id, error))
}

fn ensure_models_expected_binding(
    expected_share_id: Option<&str>,
    expected_provider_id: Option<&str>,
    signed_share_id: Option<&str>,
    selected_provider_id: &str,
) -> Result<(), proxy::ProxyError> {
    if expected_share_id.is_some_and(|expected| Some(expected) != signed_share_id)
        || expected_provider_id.is_some_and(|expected| expected != selected_provider_id)
    {
        return Err(proxy::ProxyError::conflict(
            "model catalog Share or Provider binding differs from the requested scope",
        ));
    }
    Ok(())
}

pub(super) async fn validate_router_share_surface(
    state: &ServerState,
    headers: &HeaderMap,
    app: AppKind,
) -> Result<(String, ShareInFlightGuard), proxy::ProxyError> {
    // Only catalog reads and local input-token estimates use this entry point.
    validate_router_asset_surface(state, headers, app, true).await
}

async fn validate_router_asset_surface(
    state: &ServerState,
    headers: &HeaderMap,
    app: AppKind,
    allow_value_quota: bool,
) -> Result<(String, ShareInFlightGuard), proxy::ProxyError> {
    let share_id = headers
        .get("x-tokenswitch-share-id")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            proxy::ProxyError::unauthorized("inference requires signed Router Share ingress")
        })?;
    let user_email = headers
        .get("x-tokenswitch-user-email")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty());
    // The same grant, binding and concurrency checks apply to free reads.
    let request_id = inference_request_id(headers);
    let (_, guard) = if allow_value_quota {
        proxy::validate_and_acquire_share_invocation_value_operation(
            state,
            request_id.as_deref(),
            share_id,
            app,
            user_email,
        )
        .await?
    } else {
        proxy::validate_and_acquire_share_invocation(
            state,
            request_id.as_deref(),
            share_id,
            app,
            user_email,
        )
        .await?
    };
    let provider_id = state
        .shares
        .read()
        .await
        .get(share_id)
        .and_then(|share| share.bindings.iter().find(|binding| binding.app == app))
        .map(|binding| binding.provider_id.clone())
        .ok_or_else(|| proxy::ProxyError::conflict("Share binding changed during validation"))?;
    let providers = state.providers.read().await;
    let stored = providers
        .providers
        .iter()
        .find(|p| p.app == app && p.provider.id == provider_id);
    if let Some(error) = stored.and_then(|p| proxy::ProxyError::retired_provider(p.provider_type)) {
        return Err(error);
    }
    let provider_enabled = stored.is_some_and(|p| {
        p.supports_client_app() && crate::domain::providers::bundle::surface_enabled(&p.provider)
    });
    if !provider_enabled {
        return Err(proxy::ProxyError::not_found(format!(
            "enabled Share provider not found: {provider_id}"
        )));
    }
    Ok((provider_id, guard))
}

fn inference_surface_for_app(app: AppKind) -> InferenceSurface {
    match app {
        AppKind::Claude => InferenceSurface::Anthropic,
        AppKind::Codex => InferenceSurface::OpenAi,
        AppKind::Gemini => InferenceSurface::Gemini,
    }
}

fn inference_request_id(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-tokenswitch-request-id")
        .or_else(|| headers.get("x-request-id"))
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

async fn proxy_models_for_selection(
    state: &ServerState,
    app: Option<AppKind>,
    provider_id: Option<&str>,
) -> Result<Json<OpenAiModelsResponse>, ApiError> {
    let providers = state.providers.read().await.clone();
    proxy_models_in_store(state, &providers, app, provider_id).await
}

async fn proxy_models_in_store(
    state: &ServerState,
    providers: &ProviderStore,
    app: Option<AppKind>,
    provider_id: Option<&str>,
) -> Result<Json<OpenAiModelsResponse>, ApiError> {
    let plan = app
        .zip(provider_id)
        .and_then(|(app, id)| providers.runtime_plan(app, id));
    // Legacy Providers may have local discovery data without a compiled plan.
    if plan.is_none() {
        if let Some(stored) = providers
            .providers
            .iter()
            .find(|p| Some(p.app) == app && Some(p.provider.id.as_str()) == provider_id)
        {
            if !matches!(
                crate::domain::providers::model_routing::configured_request_filter(
                    &stored.provider.settings_config
                ),
                Ok(None)
            ) {
                return Err(ApiError::conflict(
                    "The bound Provider model policy cannot be loaded",
                ));
            }
        }
    }
    let mut catalog = unfiltered_models_in_store(state, providers, app, provider_id).await?;
    if let Some(filter) = plan.as_ref().and_then(|p| p.model_policy.request_filter()) {
        let allows = |id: &str| {
            filter.allows(if app == Some(AppKind::Gemini) {
                id.strip_prefix("models/").unwrap_or(id)
            } else {
                id
            })
        };
        catalog.data.retain(|row| allows(&row.id));
        if let Some(cli) = &mut catalog.claude_code {
            cli.models.retain(|row| allows(&row.id));
            cli.alternatives_v2.retain(|row| allows(&row.id));
        }
        if let Some(cli) = &mut catalog.codex_cli {
            cli.models.retain(|row| allows(&row.id));
            cli.alternatives_v2.retain(|row| allows(&row.id));
        }
        if let Some(rows) = &mut catalog.catalog_entries {
            rows.retain(|row| allows(&row.model_key));
        }
    }
    Ok(catalog)
}

async fn unfiltered_models_in_store(
    state: &ServerState,
    providers: &ProviderStore,
    app: Option<AppKind>,
    provider_id: Option<&str>,
) -> Result<Json<OpenAiModelsResponse>, ApiError> {
    if app == Some(AppKind::Gemini)
        && !providers.providers.iter().any(|stored| {
            stored.app == AppKind::Gemini
                && Some(stored.provider.id.as_str()) == provider_id
                && stored.supports_client_app()
                && crate::domain::providers::bundle::surface_enabled(&stored.provider)
        })
    {
        return Err(ApiError::bad_request(
            "This Provider does not support the Gemini API",
        ));
    }
    if let Some(provider) = providers.providers.iter().find(|p| {
        app == Some(p.app)
            && provider_id == Some(p.provider.id.as_str())
            && (matches!(
                p.provider_type,
                ProviderType::GitHubCopilot
                    | ProviderType::ClaudeOAuth
                    | ProviderType::DevinOAuth
                    | ProviderType::MuseOAuth
                    | ProviderType::MuseWeb
            ) || p.resource.profile_id.is_some() && providers.runtime_plan(p.app,&p.provider.id).is_some_and(|plan|
                plan.coding_plan.is_some() || plan.driver_id.as_str().starts_with("http.")
                && plan.upstream_protocol!=crate::domain::providers::registry::UpstreamProtocol::Bedrock
                && matches!(plan.model_policy,crate::domain::providers::runtime::RuntimeModelPolicy::Passthrough{..}))
             || p
                .gemini_ingress()
                .is_some_and(|binding| binding.driver_id == "http.gemini_native"))
    }) {
        return models::discovered_share_models(state, providers, provider)
            .await
            .map(Json);
    }
    // Discovery and generation share the same exact managed-account catalog.
    // Never expose configured aliases when entitlement could not be verified.
    if let Some(provider) = providers.providers.iter().find(|provider| {
        provider.provider_type.is_buddy_oauth()
            && app == Some(provider.app)
            && provider_id == Some(provider.provider.id.as_str())
    }) {
        let execution = proxy::provider_ops::ProviderExecution::from_store_for_operation(
            providers,
            provider.clone(),
        )
        .map_err(ApiError::proxy)?;
        let runtime = providers::bound_buddy_runtime(state, &execution, None).await?;
        return Ok(Json(models::buddy_share_models(&execution, &runtime)));
    }
    let mut data = openai_model_list(&providers.providers, app, provider_id);
    let claude_catalog = resolve_claude_catalog_provider(providers, app, provider_id)
        .map(|_| crate::clients::oauth::claude_models::static_claude_model_catalog());
    let kimi_catalog = append_kimi_models(state, providers, app, provider_id, &mut data).await;
    let trae_catalog = append_trae_models(state, providers, app, provider_id, &mut data).await?;
    let qoder_catalog = append_qoder_models(state, providers, app, provider_id, &mut data).await?;
    let kiro_provider = resolve_kiro_catalog_provider(providers, app, provider_id).cloned();
    let kiro_catalog = if let Some(provider) = kiro_provider.as_ref() {
        if let Some((account_id, expected_generation)) =
            kiro_catalog_managed_account_binding(providers, provider)
        {
            let plan = providers
                .runtime_plan(provider.app, &provider.provider.id)
                .expect("validated Kiro binding has a runtime plan");
            #[cfg(test)]
            let endpoint_override = plan
                .driver_options
                .get("testKiroModelsUrl")
                .and_then(Value::as_str)
                .map(str::to_string);
            #[cfg(not(test))]
            let endpoint_override: Option<String> = None;
            Some(
                state
                    .kiro_model_catalog(
                        provider.app,
                        &provider.provider.id,
                        plan.provider_revision,
                        &plan.runtime_fingerprint,
                        &account_id,
                        expected_generation,
                        endpoint_override.as_deref(),
                        std::time::Duration::from_secs(10),
                    )
                    .await,
            )
        } else {
            Some(
                crate::clients::oauth::kiro_runtime::unavailable_model_catalog(
                    "managed_account_binding_unavailable",
                ),
            )
        }
    } else {
        None
    };
    if let (Some(provider), Some(catalog)) = (kiro_provider.as_ref(), kiro_catalog.as_ref()) {
        state
            .remember_supplier_catalog(
                provider,
                SupplierDirectory::collect(
                    catalog.fetched_at_ms,
                    catalog.stale,
                    catalog.descriptors.iter().map(|m| {
                        (
                            m.model_id.as_str(),
                            m.display_name.as_deref(),
                            m.capabilities.rate_multiplier.as_ref(),
                        )
                    }),
                ),
            )
            .await;
        // A live bound-account catalog replaces the static fallback for this exact Provider.
        data.clear();
        let owned_by = model_owner(provider);
        for descriptor in &catalog.descriptors {
            data.push(OpenAiModel {
                route_details: ModelRouteDetails {
                    reasoning_effort_policy: descriptor.capabilities.effort_policy(),
                    rate_multiplier: descriptor.capabilities.rate_multiplier.clone(),
                    rate_unit: descriptor.capabilities.rate_unit.clone(),
                    ..Default::default()
                },
                gemini_methods: None,
                id: descriptor.model_id.clone(),
                object: "model",
                owned_by: owned_by.clone(),
                reasoning_efforts: descriptor.capabilities.reasoning_efforts.clone(),
                input_modalities: descriptor.supported_input_types.as_ref().map(|types| {
                    types
                        .iter()
                        .filter(|v| matches!(v.as_str(), "text" | "image"))
                        .cloned()
                        .collect()
                }),
                context_window: descriptor.max_input_tokens,
                supports_tools: None,
                max_output_tokens: descriptor.max_output_tokens,
            });
        }
        data.sort_by(|left, right| left.id.cmp(&right.id));
    }
    let amazon_q_provider = resolve_amazon_q_catalog_provider(providers, app, provider_id).cloned();
    let amazon_q_catalog = if let Some(provider) = amazon_q_provider.as_ref() {
        if let Some((account_id, expected_generation)) =
            amazon_q_catalog_managed_account_binding(providers, provider)
        {
            let plan = providers
                .runtime_plan(provider.app, &provider.provider.id)
                .expect("validated Amazon Q binding has a runtime plan");
            #[cfg(test)]
            let endpoint_override = plan
                .driver_options
                .get("testAmazonQModelsUrl")
                .and_then(Value::as_str)
                .map(str::to_string);
            #[cfg(not(test))]
            let endpoint_override: Option<String> = None;
            Some(
                state
                    .amazon_q_model_catalog(
                        provider.app,
                        &provider.provider.id,
                        plan.provider_revision,
                        &plan.runtime_fingerprint,
                        &account_id,
                        expected_generation,
                        endpoint_override.as_deref(),
                        std::time::Duration::from_secs(10),
                    )
                    .await,
            )
        } else {
            Some(
                crate::clients::oauth::amazon_q_runtime::unavailable_model_catalog(
                    "managed_account_binding_unavailable",
                ),
            )
        }
    } else {
        None
    };
    if let (Some(provider), Some(catalog)) = (amazon_q_provider.as_ref(), amazon_q_catalog.as_ref())
    {
        state
            .remember_supplier_catalog(
                provider,
                SupplierDirectory::collect(
                    catalog.fetched_at_ms,
                    catalog.stale,
                    catalog
                        .descriptors
                        .iter()
                        .map(|m| (m.model_id.as_str(), m.display_name.as_deref(), None)),
                ),
            )
            .await;
        data.clear();
        let owned_by = model_owner(provider);
        for descriptor in &catalog.descriptors {
            if !data.iter().any(|model| model.id == descriptor.model_id) {
                data.push(OpenAiModel {
                    route_details: Default::default(),
                    gemini_methods: None,
                    id: descriptor.model_id.clone(),
                    object: "model",
                    owned_by: owned_by.clone(),
                    reasoning_efforts: None,
                    input_modalities: descriptor.supported_input_types.clone(),
                    context_window: descriptor.max_input_tokens,
                    supports_tools: None,
                    max_output_tokens: descriptor.max_output_tokens,
                });
            }
        }
        data.sort_by(|left, right| left.id.cmp(&right.id));
    }
    let grok_provider = resolve_grok_catalog_provider(providers, app, provider_id).cloned();
    let grok_catalog = if let Some(provider) = grok_provider.as_ref() {
        let execution = proxy::provider_ops::ProviderExecution::from_store_for_operation(
            providers,
            provider.clone(),
        )
        .map_err(ApiError::proxy)?;
        let timeout = execution.request_timeout();
        let catalog = fetch_bound_grok_model_catalog(state, &execution, timeout).await?;
        state
            .remember_supplier_catalog(
                provider,
                SupplierDirectory::collect(
                    catalog.fetched_at_ms,
                    catalog.stale,
                    catalog.models.iter().map(|id| (id.as_str(), None, None)),
                ),
            )
            .await;
        Some(catalog)
    } else {
        None
    };
    let opencode_zen_provider =
        resolve_opencode_zen_catalog_provider(providers, app, provider_id).cloned();
    let opencode_zen_catalog = if opencode_zen_provider.is_some() {
        let client = state.http_client().await;
        Some(
            crate::proxy::opencode_zen::refresh_model_catalog(&client, &state.config_dir, false)
                .await
                .map_err(|message| ApiError::new(StatusCode::BAD_GATEWAY, message))?,
        )
    } else {
        None
    };
    if let (Some(provider), Some(catalog)) = (
        opencode_zen_provider.as_ref(),
        opencode_zen_catalog.as_ref(),
    ) {
        state
            .remember_supplier_catalog(
                provider,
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
        data.clear();
        let owned_by = model_owner(provider);
        let plan = providers
            .runtime_plan(provider.app, &provider.provider.id)
            .ok_or_else(|| ApiError::conflict("OpenCode Zen model discovery binding changed"))?;
        for model in &catalog.models {
            let Some(efforts) =
                model.share_efforts(provider.app, &plan.model_policy, catalog.stale)
            else {
                continue;
            };
            data.push(OpenAiModel {
                route_details: Default::default(),
                gemini_methods: None,
                id: model.id.clone(),
                object: "model",
                owned_by: owned_by.clone(),
                reasoning_efforts: (!efforts.is_empty()).then_some(efforts),
                input_modalities: Some(if model.effective_capabilities["images"] == true {
                    vec!["text".into(), "image".into()]
                } else {
                    vec!["text".into()]
                }),
                context_window: model.context_window,
                supports_tools: Some(model.capabilities.tools != Some(false)),
                max_output_tokens: model.max_output_tokens,
            });
        }
        data.sort_by(|left, right| left.id.cmp(&right.id));
    }
    if let (Some(provider), Some(catalog)) = (grok_provider.as_ref(), grok_catalog.as_ref()) {
        data.clear();
        let owned_by = model_owner(provider);
        let plan = providers
            .runtime_plan(provider.app, &provider.provider.id)
            .ok_or_else(|| ApiError::conflict("Grok model discovery binding changed"))?;
        let fixed = match &plan.model_policy {
            crate::domain::providers::runtime::RuntimeModelPolicy::Single { upstream_model } => {
                Some(crate::domain::providers::model_routing::normalize_grok_model(upstream_model))
            }
            crate::domain::providers::runtime::RuntimeModelPolicy::Passthrough { .. } => None,
        };
        for id in &catalog.models {
            if catalog
                .capabilities
                .get(id)
                .is_some_and(|c| c.text_output == Some(false))
                || fixed.as_ref().is_some_and(|model| model != id)
                || crate::domain::providers::model_routing::grok_requires_explicit_model_selection(
                    id,
                )
            {
                continue;
            }
            let capability = catalog.capabilities.get(id).filter(|_| !catalog.stale);
            let reasoning = capability.filter(|cap| cap.supports_reasoning_effort != Some(false));
            data.push(OpenAiModel {
                route_details: ModelRouteDetails {
                    upstream_default_reasoning_effort: reasoning
                        .and_then(|cap| cap.default_reasoning_effort.clone()),
                    ..Default::default()
                },
                gemini_methods: None,
                id: id.clone(),
                object: "model",
                owned_by: owned_by.clone(),
                reasoning_efforts: reasoning
                    .filter(|cap| !cap.reasoning_efforts.is_empty())
                    .map(|cap| cap.reasoning_efforts.clone()),
                input_modalities: None,
                context_window: capability.and_then(|cap| cap.context_window),
                supports_tools: None,
                max_output_tokens: capability.and_then(|cap| cap.max_completion_tokens),
            });
        }
        data.sort_by(|left, right| left.id.cmp(&right.id));
    }
    let zen_connections = opencode_zen_provider
        .as_ref()
        .zip(opencode_zen_catalog.as_ref())
        .and_then(|(provider, catalog)| {
            let plan = providers.runtime_plan(provider.app, &provider.provider.id)?;
            Some((
                provider.app,
                catalog.cli_connections(provider.app, &plan.model_policy),
            ))
        });
    let (claude_code, codex_cli) = match zen_connections {
        Some((AppKind::Claude, connections)) => (Some(connections), None),
        Some((AppKind::Codex, connections)) => (None, Some(connections)),
        _ => (None, None),
    };
    Ok(Json(OpenAiModelsResponse {
        object: "list",
        data,
        claude_code,
        codex_cli,
        catalog_entries: qoder_catalog
            .as_ref()
            .map(|catalog| catalog.entries.clone()),
        source: opencode_zen_catalog
            .as_ref()
            .map(|catalog| catalog.source.to_string())
            .or_else(|| {
                grok_catalog
                    .as_ref()
                    .map(|catalog| catalog.source.to_string())
            })
            .or_else(|| trae_catalog.as_ref().map(|catalog| catalog.source.clone()))
            .or_else(|| {
                qoder_catalog
                    .as_ref()
                    .map(|_| QODER_CATALOG_SOURCE.to_string())
            })
            .or_else(|| {
                kimi_catalog
                    .as_ref()
                    .map(|catalog| catalog.source.to_string())
            })
            .or_else(|| {
                kiro_catalog
                    .as_ref()
                    .map(|catalog| catalog.source.to_string())
            })
            .or_else(|| {
                amazon_q_catalog
                    .as_ref()
                    .map(|catalog| catalog.source.to_string())
            })
            .or_else(|| {
                claude_catalog
                    .as_ref()
                    .map(|catalog| catalog.source.to_string())
            }),
        stale: opencode_zen_catalog
            .as_ref()
            .map(|catalog| catalog.stale)
            .or_else(|| grok_catalog.as_ref().map(|catalog| catalog.stale))
            .or_else(|| trae_catalog.as_ref().map(|catalog| catalog.stale))
            .or_else(|| qoder_catalog.as_ref().map(|_| false))
            .or_else(|| kimi_catalog.as_ref().map(|catalog| catalog.stale))
            .or_else(|| kiro_catalog.as_ref().map(|catalog| catalog.stale))
            .or_else(|| amazon_q_catalog.as_ref().map(|catalog| catalog.stale))
            .or_else(|| claude_catalog.as_ref().map(|catalog| catalog.stale)),
        fetched_at_ms: opencode_zen_catalog
            .as_ref()
            .map(|catalog| catalog.fetched_at_ms)
            .or_else(|| grok_catalog.and_then(|catalog| catalog.fetched_at_ms))
            .or_else(|| trae_catalog.as_ref().map(|catalog| catalog.fetched_at_ms))
            .or_else(|| qoder_catalog.as_ref().map(|catalog| catalog.fetched_at_ms))
            .or_else(|| {
                kimi_catalog.as_ref().and_then(|catalog| {
                    (catalog.fetched_at_ms > 0).then_some(catalog.fetched_at_ms)
                })
            })
            .or_else(|| kiro_catalog.and_then(|catalog| catalog.fetched_at_ms))
            .or_else(|| amazon_q_catalog.and_then(|catalog| catalog.fetched_at_ms))
            .or_else(|| claude_catalog.map(|catalog| catalog.fetched_at_ms)),
    }))
}

#[derive(Debug, Clone)]
struct TraeCatalogUse {
    source: String,
    stale: bool,
    fetched_at_ms: i64,
}

async fn append_trae_models(
    state: &ServerState,
    providers: &ProviderStore,
    app: Option<AppKind>,
    provider_id: Option<&str>,
    data: &mut Vec<OpenAiModel>,
) -> Result<Option<TraeCatalogUse>, ApiError> {
    let Some(provider) = resolve_trae_catalog_provider(providers, app, provider_id) else {
        return Ok(None);
    };
    data.clear();
    let execution = proxy::provider_ops::ProviderExecution::from_store_for_operation(
        providers,
        provider.clone(),
    )
    .map_err(ApiError::proxy)?;
    let timeout_ms = execution.plan.transport_policy.timeout_ms.max(1);
    let fetched =
        crate::api::providers::fetch_provider_models_inner(state, &execution, Some(timeout_ms))
            .await?;
    let owner = model_owner(provider);
    for model in fetched.models {
        let reasoning_efforts = model
            .raw
            .pointer("/capabilities/reasoningEfforts")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .filter(|values| !values.is_empty());
        let caps = &model.raw["capabilities"];
        let positive = |key: &str| caps[key].as_u64().filter(|value| *value > 0);
        let max_mode = caps["maxMode"].as_bool() == Some(true);
        let upper = positive("contextWindowMax");
        let context_window = positive("contextWindow").or_else(|| upper.filter(|_| !max_mode));
        let mut modalities = vec!["text".to_owned()];
        if caps["channelAcceptsImages"] == true && caps["images"] == true {
            modalities.push("image".to_owned());
        }
        data.push(OpenAiModel {
            route_details: ModelRouteDetails {
                max_mode_context_window: upper.filter(|_| max_mode),
                ..Default::default()
            },
            gemini_methods: None,
            max_output_tokens: positive("maxOutputTokens"),
            id: model.id,
            object: "model",
            owned_by: owner.clone(),
            reasoning_efforts,
            input_modalities: Some(modalities),
            context_window,
            supports_tools: caps["tools"].as_bool(),
        });
    }
    data.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(Some(TraeCatalogUse {
        source: fetched
            .source
            .unwrap_or_else(|| "trae_live_model_catalog".to_string()),
        stale: fetched.stale.unwrap_or(false),
        fetched_at_ms: fetched.fetched_at_ms.unwrap_or_default(),
    }))
}

#[derive(Debug, Clone)]
struct QoderCatalogUse {
    fetched_at_ms: i64,
    entries: Vec<crate::proxy::qoder_runtime::QoderCatalogEntry>,
}

async fn append_qoder_models(
    state: &ServerState,
    providers: &ProviderStore,
    app: Option<AppKind>,
    provider_id: Option<&str>,
    data: &mut Vec<OpenAiModel>,
) -> Result<Option<QoderCatalogUse>, ApiError> {
    let Some(provider) = resolve_qoder_catalog_provider(providers, app, provider_id) else {
        return Ok(None);
    };
    data.clear();
    let execution = proxy::provider_ops::ProviderExecution::from_store_for_operation(
        providers,
        provider.clone(),
    )
    .map_err(ApiError::proxy)?;
    let runtime = bound_qoder_catalog(state, &execution, execution.request_timeout()).await?;

    let owner = model_owner(provider);
    data.extend(
        runtime
            .catalog
            .public_models(runtime.session.session.site)
            .into_iter()
            .map(|model| OpenAiModel {
                route_details: Default::default(),
                gemini_methods: None,
                id: model.id,
                object: "model",
                owned_by: owner.clone(),
                reasoning_efforts: (!model.route.reasoning_efforts.is_empty())
                    .then_some(model.route.reasoning_efforts),
                input_modalities: Some(model.route.input_modalities),
                context_window: model.route.max_input_tokens,
                supports_tools: Some(model.route.supports_tools),
                max_output_tokens: model.route.max_output_tokens,
            }),
    );
    data.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(Some(QoderCatalogUse {
        fetched_at_ms: runtime.catalog.fetched_at_ms,
        entries: runtime.catalog.catalog_entries.clone(),
    }))
}

const QODER_CATALOG_SOURCE: &str = "qoder_live_model_catalog";

async fn bound_qoder_catalog(
    state: &ServerState,
    execution: &proxy::provider_ops::ProviderExecution,
    timeout: Duration,
) -> Result<crate::proxy::qoder_runtime::PreparedQoderRuntime, ApiError> {
    let provider = &execution.stored;
    let invalid =
        || ApiError::conflict("Qoder model discovery requires one exact managed Account binding");
    let Some((ProviderType::QoderCosy, account_id, generation)) =
        execution.managed_account_identity_target()
    else {
        return Err(invalid());
    };
    if provider.provider_type != ProviderType::QoderCosy
        || !execution.driver_is("special.qoder_cosy")
        || execution.plan.configuration_state == RuntimeConfigurationState::NeedsAttention
        || account_id.trim().is_empty()
    {
        return Err(invalid());
    }
    let incarnation = state
        .accounts
        .read()
        .await
        .account_incarnation(account_id)
        .ok_or_else(invalid)?;
    let mut recovery_attempted = false;
    loop {
        match state
            .prepare_qoder_runtime(
                provider.app,
                &provider.provider.id,
                provider.resource.revision,
                &execution.plan.runtime_fingerprint,
                account_id,
                generation,
                timeout,
            )
            .await
        {
            Ok(runtime) if runtime.account_incarnation == incarnation => {
                let rows = runtime.catalog.public_models(runtime.session.session.site);
                let catalog = SupplierDirectory::collect(
                    Some(runtime.catalog.fetched_at_ms),
                    false,
                    rows.iter().map(|m| {
                        (
                            m.route.model_key.as_str(),
                            Some(m.route.display_name.as_deref().unwrap_or(&m.id)),
                            None,
                        )
                    }),
                );
                state.remember_supplier_catalog(provider, catalog).await;
                return Ok(runtime);
            }
            Ok(_) => return Err(invalid()),
            Err(error) if error.is_authentication_failure() && !recovery_attempted => {
                recovery_attempted = true;
                let (account, _) = state
                    .find_account_for_provider_with_incarnation(ProviderType::QoderCosy, account_id)
                    .await
                    .filter(|(account, current)| {
                        *current == incarnation && account.auth_identity_generation == generation
                    })
                    .ok_or_else(invalid)?;
                let profile =
                    crate::domain::qoder::QoderAccountProfile::parse(account.profile.as_ref())
                        .map_err(ApiError::bad_request)?;
                if profile.credential_rail != crate::domain::qoder::QoderCredentialRail::PatJobToken
                {
                    state
                        .refresh_managed_account_now_for_generation(
                            ProviderType::QoderCosy,
                            account_id,
                            generation,
                        )
                        .await
                        .map_err(qoder_refresh_api_error)?;
                }
            }
            Err(error) => return Err(qoder_runtime_api_error(error)),
        }
    }
}

fn qoder_refresh_api_error(error: crate::state::ManagedAccountRefreshError) -> ApiError {
    match error {
        crate::state::ManagedAccountRefreshError::NotFound => {
            ApiError::not_found("Qoder managed Account not found")
        }
        crate::state::ManagedAccountRefreshError::IdentityChanged { .. }
        | crate::state::ManagedAccountRefreshError::Conflict { .. } => {
            ApiError::conflict("Qoder Account identity changed during model discovery")
        }
        crate::state::ManagedAccountRefreshError::InactiveCodexAccount => {
            ApiError::conflict("Qoder Account is not active")
        }
        crate::state::ManagedAccountRefreshError::CredentialPersistenceDegraded => {
            ApiError::service_unavailable_code(
                "qoder_credential_persistence_degraded",
                "Qoder credentials are waiting for durable persistence",
            )
        }
        crate::state::ManagedAccountRefreshError::Refresh { status_code, .. } => ApiError::new(
            StatusCode::from_u16(status_code).unwrap_or(StatusCode::BAD_GATEWAY),
            "Qoder same-account refresh failed during model discovery",
        ),
    }
}

fn qoder_runtime_api_error(error: crate::state::QoderRuntimeError) -> ApiError {
    match error {
        crate::state::QoderRuntimeError::NotFound => {
            ApiError::not_found("Qoder managed Account not found")
        }
        crate::state::QoderRuntimeError::IdentityChanged => {
            ApiError::conflict("Qoder Provider or Account identity changed during model discovery")
        }
        crate::state::QoderRuntimeError::MemoryCapacity => ApiError::service_unavailable_code(
            "tokenswitch_request_memory_exhausted",
            "Local process memory capacity is exhausted",
        ),
        crate::state::QoderRuntimeError::CredentialPersistenceDegraded => {
            ApiError::service_unavailable_code(
                "qoder_credential_persistence_degraded",
                "Qoder credentials are waiting for durable persistence",
            )
        }
        crate::state::QoderRuntimeError::InvalidAccount(message) => ApiError::bad_request(message),
        crate::state::QoderRuntimeError::Refresh(error) => qoder_refresh_api_error(error),
        crate::state::QoderRuntimeError::Upstream {
            status_code,
            retryable,
            ..
        } => {
            let status = StatusCode::from_u16(status_code).unwrap_or(StatusCode::BAD_GATEWAY);
            ApiError::new(
                if retryable && status != StatusCode::TOO_MANY_REQUESTS {
                    StatusCode::BAD_GATEWAY
                } else {
                    status
                },
                "Qoder live model discovery failed for the bound Account",
            )
        }
    }
}

async fn append_kimi_models(
    state: &ServerState,
    providers: &ProviderStore,
    app: Option<AppKind>,
    provider_id: Option<&str>,
    data: &mut Vec<OpenAiModel>,
) -> Option<crate::proxy::kimi_runtime::KimiModelCatalog> {
    let provider = resolve_kimi_catalog_provider(providers, app, provider_id)?;
    data.clear();
    let Some(plan) = providers.runtime_plan(provider.app, &provider.provider.id) else {
        return Some(crate::proxy::kimi_runtime::unavailable_catalog());
    };
    #[cfg(test)]
    let endpoint_override = provider
        .provider
        .settings_config
        .get("testKimiModelsUrl")
        .and_then(Value::as_str);
    let catalog = state
        .kimi_model_catalog(
            &plan,
            Duration::from_millis(plan.transport_policy.timeout_ms.max(1)),
            false,
            #[cfg(test)]
            endpoint_override,
        )
        .await;
    if catalog.fetched_at_ms > 0 {
        state
            .remember_supplier_catalog(
                provider,
                SupplierDirectory::collect(
                    Some(catalog.fetched_at_ms),
                    catalog.stale,
                    catalog.models.iter().map(|m| {
                        (
                            m.id.as_str(),
                            m.raw
                                .get("displayName")
                                .or_else(|| m.raw.get("display_name"))
                                .and_then(Value::as_str),
                            None,
                        )
                    }),
                ),
            )
            .await;
    }
    data.extend(kimi_share_rows(
        provider,
        &plan.model_policy,
        &catalog.models,
    ));
    Some(catalog)
}

fn kimi_share_rows(
    provider: &StoredProvider,
    policy: &crate::domain::providers::runtime::RuntimeModelPolicy,
    models: &[crate::proxy::kimi_runtime::KimiCatalogModel],
) -> Vec<OpenAiModel> {
    let mut data = Vec::new();
    let owner = model_owner(provider);
    for (alias, row) in crate::proxy::kimi::catalog_aliases(models, policy) {
        let caps = row.capabilities();
        data.push(OpenAiModel {
            route_details: ModelRouteDetails {
                upstream_default_reasoning_effort: caps.upstream_default_reasoning_effort,
                default_reasoning_effort: caps.default_reasoning_effort,
                ..Default::default()
            },
            gemini_methods: None,
            id: alias.to_owned(),
            object: "model",
            owned_by: owner.clone(),
            reasoning_efforts: caps.reasoning_efforts,
            input_modalities: caps.input_modalities,
            context_window: caps.context_window,
            supports_tools: caps.supports_tools,
            max_output_tokens: caps.max_output_tokens,
        });
    }
    data.sort_by(|left, right| left.id.cmp(&right.id));
    data
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelsDispatchQuery {
    // Only the signed control handler selects the compact catalog.
    #[serde(skip)]
    view: models::codex::CatalogView,
    #[serde(default)]
    app: Option<AppKind>,
    #[serde(default, rename = "client_version")]
    client_version: Option<String>,
    #[serde(default)]
    expected_share_id: Option<String>,
    #[serde(default)]
    expected_provider_id: Option<String>,
}

async fn proxy_models_or_manifest(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<ModelsDispatchQuery>,
) -> Result<Response, InferenceApiError> {
    let grok_shell = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().contains("grok-shell"));
    if !grok_shell
        && query.app.is_none_or(|app| app == AppKind::Codex)
        && query
            .client_version
            .as_deref()
            .is_some_and(|version| !version.trim().is_empty())
    {
        return serve_codex_models_manifest(
            state,
            headers,
            CodexModelsManifestQuery {
                client_version: query.client_version,
                expected_share_id: query.expected_share_id,
                expected_provider_id: query.expected_provider_id,
            },
            Some(query.view),
        )
        .await;
    }

    let catalog = proxy_models(
        State(state),
        headers,
        Query(ModelsQuery {
            app: query.app,
            expected_share_id: query.expected_share_id,
            expected_provider_id: query.expected_provider_id,
        }),
    )
    .await?;
    if grok_shell {
        return Ok(Json(grok_shell_model_list(catalog.0)).into_response());
    }
    Ok(catalog.into_response())
}

fn grok_shell_model_list(catalog: OpenAiModelsResponse) -> Value {
    let data = catalog
        .data
        .into_iter()
        .map(|model| {
            let mut row = json!({
                "id": model.id,
                "model": model.id,
                "name": model.id,
                "api_backend": "responses",
                "supported_in_api": true,
            });
            if let Some(context) = model.context_window {
                row["context_window"] = json!(context);
            }
            if let Some(efforts) = model.reasoning_efforts {
                row["reasoning_efforts"] = json!(efforts
                    .into_iter()
                    .filter(|effort| !effort.trim().is_empty())
                    .map(|effort| json!({"value": effort}))
                    .collect::<Vec<_>>());
            }
            row
        })
        .collect::<Vec<_>>();
    json!({"object":"list","data":data})
}

#[cfg(test)]
mod grok_shell_model_list_tests {
    use super::*;

    #[test]
    fn grok_shell_catalog_uses_responses_backend_shape() {
        let catalog = OpenAiModelsResponse {
            object: "list",
            data: vec![OpenAiModel {
                route_details: Default::default(),
                gemini_methods: None,
                id: "swe-2-1-max".into(),
                object: "model",
                owned_by: "devin".into(),
                reasoning_efforts: Some(vec!["high".into(), "max".into()]),
                input_modalities: None,
                context_window: Some(272000),
                supports_tools: None,
                max_output_tokens: None,
            }],
            source: None,
            stale: None,
            fetched_at_ms: None,
            claude_code: None,
            codex_cli: None,
            catalog_entries: None,
        };
        let projected = grok_shell_model_list(catalog);
        let row = &projected["data"][0];
        assert_eq!(row["model"], "swe-2-1-max");
        assert_eq!(row["name"], "swe-2-1-max");
        assert_eq!(row["api_backend"], "responses");
        assert_eq!(row["supported_in_api"], true);
        assert_eq!(row["context_window"], 272000);
        assert_eq!(row["reasoning_efforts"][1], json!({"value":"max"}));
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexModelsManifestQuery {
    #[serde(default, rename = "client_version")]
    client_version: Option<String>,
    expected_share_id: Option<String>,
    expected_provider_id: Option<String>,
}

async fn proxy_codex_models_manifest(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(query): Query<CodexModelsManifestQuery>,
) -> Result<Response, InferenceApiError> {
    serve_codex_models_manifest(state, headers, query, None).await
}

async fn serve_codex_models_manifest(
    state: ServerState,
    headers: HeaderMap,
    query: CodexModelsManifestQuery,
    share_view: Option<models::codex::CatalogView>,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    let surface = InferenceSurface::OpenAi;
    let (execution, access) = proxy::bind_codex_models_manifest(
        &state,
        AppKind::Codex,
        &headers,
        query.expected_share_id.as_deref(),
        query.expected_provider_id.as_deref(),
    )
    .await
    .map_err(|error| InferenceApiError::proxy(surface, request_id.clone(), error))?;
    if let Some(view) = share_view.filter(|_| !execution.driver_is("oauth.openai_codex")) {
        let timeout = execution.request_timeout().min(Duration::from_secs(15));
        let manifest = tokio::time::timeout(
            timeout,
            models::codex_share_manifest(&state, &execution, view, headers),
        )
        .await
        .map_err(|_| {
            InferenceApiError::api(
                surface,
                request_id.clone(),
                ApiError::new(StatusCode::GATEWAY_TIMEOUT, "Share model catalog timed out"),
            )
        })?
        .map_err(|error| InferenceApiError::api(surface, request_id.clone(), error))?;
        access
            .revalidate(&state, &execution)
            .await
            .map_err(|error| InferenceApiError::proxy(surface, request_id.clone(), error))?;
        return Ok(manifest);
    }
    proxy::forward_codex_models_manifest(
        state,
        headers,
        execution,
        access,
        query.client_version.as_deref(),
    )
    .await
    .map_err(|error| InferenceApiError::proxy(surface, request_id, error))
}

async fn muse_cli(
    State(state): State<ServerState>,
    headers: HeaderMap,
    uri: axum::extract::OriginalUri,
    body: Bytes,
) -> Result<Response, InferenceApiError> {
    let request = inference_request_id(&headers);
    proxy::muse_cli(state, headers, uri.0, body)
        .await
        .map_err(|e| InferenceApiError::proxy(InferenceSurface::OpenAi, request, e))
}

async fn proxy_codex_alpha_search(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    proxy::forward_codex_alpha_search(state, headers, body)
        .await
        .map_err(|error| InferenceApiError::proxy(InferenceSurface::OpenAi, request_id, error))
}

async fn proxy_responses_input_tokens(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    let (provider_id, _share_guard) =
        validate_router_share_surface(&state, &headers, AppKind::Codex)
            .await
            .map_err(|error| {
                InferenceApiError::proxy(InferenceSurface::OpenAi, request_id.clone(), error)
            })?;
    let plan = state
        .provider_runtime_plan(AppKind::Codex, &provider_id)
        .await
        .ok_or_else(|| {
            InferenceApiError::proxy(
                InferenceSurface::OpenAi,
                request_id.clone(),
                proxy::ProxyError::conflict("The bound Provider runtime is unavailable"),
            )
        })?;
    let native = plan.driver_id.as_str() == "oauth.openai_codex"
        || plan.profile_id.as_str() == "codex.openai_api_key";
    let result = if native {
        let decoded = proxy::decode_request_body_for_proxy_with_limit(
            &headers,
            body,
            state.request_body_limits.default_bytes,
        )
        .map_err(|e| InferenceApiError::proxy(InferenceSurface::OpenAi, request_id.clone(), e))?;
        proxy::openai_estimate::response(decoded, &plan.model_policy, false).await
    } else {
        responses_input_tokens_with_policy(
            &headers,
            body,
            state.request_body_limits.default_bytes,
            Some(&plan.model_policy),
        )
    };
    if let Err(error) = &result {
        if error.error_code() == "provider_requested_model_filtered" {
            let stored = state
                .providers
                .read()
                .await
                .providers
                .iter()
                .find(|p| p.app == AppKind::Codex && p.provider.id == provider_id)
                .cloned();
            if let Some(stored) = stored {
                let context = proxy::request_context_from_headers(&headers);
                proxy::record_model_block(&state, &stored, &context, error, false).await;
            }
        }
    }
    result.map_err(|error| {
        if native {
            InferenceApiError::proxy(InferenceSurface::OpenAi, request_id, error)
        } else {
            InferenceApiError::api(InferenceSurface::OpenAi, request_id, ApiError::proxy(error))
        }
    })
}

/// Estimates input tokens for `/v1/responses/input_tokens`.
///
/// `decoded_limit` is the default-lane cap from [`ServerState::request_body_limits`], so this
/// endpoint tracks the Router-driven ceiling instead of a private constant. Wire bytes were
/// already bounded by the ingress gate and the route's `DefaultBodyLimit`; this check only
/// backstops post-decompression growth.
#[cfg(test)]
fn responses_input_tokens_response(
    headers: &HeaderMap,
    body: Bytes,
    decoded_limit: usize,
) -> Result<Response, ApiError> {
    responses_input_tokens_with_policy(headers, body, decoded_limit, None).map_err(ApiError::proxy)
}

fn responses_input_tokens_with_policy(
    headers: &HeaderMap,
    body: Bytes,
    decoded_limit: usize,
    policy: Option<&crate::domain::providers::runtime::RuntimeModelPolicy>,
) -> Result<Response, proxy::ProxyError> {
    let body =
        crate::proxy::decode_request_body_for_proxy_with_limit(headers, body, decoded_limit)?;
    let request = serde_json::from_slice::<Value>(&body).map_err(|error| {
        proxy::ProxyError::bad_request(format!("invalid token count JSON: {error}"))
    })?;
    if let Some(policy) = policy {
        proxy::ProxyError::check_requested_model(
            policy,
            request.get("model").and_then(Value::as_str),
        )?;
    }
    let input_tokens = crate::proxy::responses_estimate::estimate_responses_input_tokens(&request)
        .map_err(proxy::ProxyError::bad_request)?;
    let mut response = Json(json!({
        "object": "response.input_tokens",
        "input_tokens": input_tokens,
        "estimated": true,
        "estimation_method": "cursor_canonical_prompt_characters"
    }))
    .into_response();
    response.headers_mut().insert(
        "x-tokenswitch-token-count",
        HeaderValue::from_static("estimated"),
    );
    Ok(response)
}

#[cfg(test)]
mod responses_input_token_tests {
    use std::io::Write;

    use flate2::write::GzEncoder;
    use flate2::Compression;

    use super::*;

    #[tokio::test]
    async fn compressed_input_token_request_is_bounded_after_decode() {
        let limit = 2 * 1024 * 1024;
        let oversized = json!({"input": "x".repeat(limit)}).to_string();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(oversized.as_bytes()).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::CONTENT_ENCODING,
            HeaderValue::from_static("gzip"),
        );

        let error =
            responses_input_tokens_response(&headers, Bytes::from(compressed), limit).unwrap_err();

        assert_eq!(error.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(error.message.contains("2097152 byte limit"));
    }

    #[tokio::test]
    async fn input_token_limit_follows_the_configured_default_lane() {
        let payload = json!({"input": "x".repeat(4 * 1024)}).to_string();
        let body = Bytes::from(payload);
        let headers = HeaderMap::new();

        // The legacy hardcoded ceiling was 2 MiB; a smaller configured lane must now bind.
        let error = responses_input_tokens_response(&headers, body.clone(), 1024).unwrap_err();
        assert_eq!(error.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(error.message.contains("1024 byte limit"));

        // ...and a larger configured lane must let the same body through.
        let response =
            responses_input_tokens_response(&headers, body, 8 * 1024 * 1024).expect("within limit");
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[test]
    fn input_token_estimate_rejects_invalid_tool_schema() {
        let body = Bytes::from(
            json!({
                "input":"lookup",
                "tools":[{
                    "type":"function",
                    "name":"lookup",
                    "parameters":{"type":"object","properties":{"q":{"type":"wat"}}}
                }]
            })
            .to_string(),
        );
        let error =
            responses_input_tokens_response(&HeaderMap::new(), body, 1024 * 1024).unwrap_err();
        assert_eq!(error.status, StatusCode::BAD_REQUEST);
        assert!(error.message.contains("invalid_tool_schema"));
    }
}

fn resolve_grok_catalog_provider<'a>(
    providers: &'a crate::domain::providers::store::ProviderStore,
    app: Option<AppKind>,
    provider_id: Option<&str>,
) -> Option<&'a StoredProvider> {
    let provider_id = provider_id.map(str::trim).filter(|id| !id.is_empty())?;
    let mut matches = providers.providers.iter().filter(|provider| {
        provider.provider_type == ProviderType::GrokOAuth
            && provider.provider.id == provider_id
            && app.is_none_or(|app| provider.app == app)
    });
    let provider = matches.next()?;
    matches.next().is_none().then_some(provider)
}

fn resolve_kimi_catalog_provider<'a>(
    providers: &'a crate::domain::providers::store::ProviderStore,
    app: Option<AppKind>,
    provider_id: Option<&str>,
) -> Option<&'a StoredProvider> {
    let provider_id = provider_id.map(str::trim).filter(|id| !id.is_empty())?;
    let mut matches = providers.providers.iter().filter(|provider| {
        provider.provider_type == ProviderType::KimiCode
            && provider.provider.id == provider_id
            && app.is_none_or(|app| provider.app == app)
    });
    let provider = matches.next()?;
    matches.next().is_none().then_some(provider)
}

fn resolve_qoder_catalog_provider<'a>(
    providers: &'a crate::domain::providers::store::ProviderStore,
    app: Option<AppKind>,
    provider_id: Option<&str>,
) -> Option<&'a StoredProvider> {
    let provider_id = provider_id.map(str::trim).filter(|id| !id.is_empty())?;
    let mut matches = providers.providers.iter().filter(|provider| {
        provider.provider_type == ProviderType::QoderCosy
            && provider.provider.id == provider_id
            && app.is_none_or(|app| provider.app == app)
    });
    let provider = matches.next()?;
    matches.next().is_none().then_some(provider)
}

fn resolve_opencode_zen_catalog_provider<'a>(
    providers: &'a crate::domain::providers::store::ProviderStore,
    app: Option<AppKind>,
    provider_id: Option<&str>,
) -> Option<&'a StoredProvider> {
    let provider_id = provider_id.map(str::trim).filter(|id| !id.is_empty())?;
    let mut matches = providers.providers.iter().filter(|provider| {
        provider.provider_type == ProviderType::OpenCodeZen
            && provider.provider.id == provider_id
            && app.is_none_or(|app| provider.app == app)
    });
    let provider = matches.next()?;
    matches.next().is_none().then_some(provider)
}

fn resolve_trae_catalog_provider<'a>(
    providers: &'a crate::domain::providers::store::ProviderStore,
    app: Option<AppKind>,
    provider_id: Option<&str>,
) -> Option<&'a StoredProvider> {
    let provider_id = provider_id.map(str::trim).filter(|id| !id.is_empty())?;
    let mut matches = providers.providers.iter().filter(|provider| {
        provider.provider_type.is_trae()
            && provider.provider.id == provider_id
            && app.is_none_or(|app| provider.app == app)
    });
    let provider = matches.next()?;
    matches.next().is_none().then_some(provider)
}

fn resolve_claude_catalog_provider<'a>(
    providers: &'a crate::domain::providers::store::ProviderStore,
    app: Option<AppKind>,
    provider_id: Option<&str>,
) -> Option<&'a StoredProvider> {
    let provider_id = provider_id.map(str::trim).filter(|id| !id.is_empty())?;
    let mut matches = providers.providers.iter().filter(|provider| {
        provider.provider_type == ProviderType::ClaudeOAuth
            && provider.provider.id == provider_id
            && app.is_none_or(|app| provider.app == app)
    });
    let provider = matches.next()?;
    matches.next().is_none().then_some(provider)
}

fn resolve_kiro_catalog_provider<'a>(
    providers: &'a crate::domain::providers::store::ProviderStore,
    app: Option<AppKind>,
    provider_id: Option<&str>,
) -> Option<&'a StoredProvider> {
    let provider_id = provider_id.map(str::trim).filter(|id| !id.is_empty())?;
    let mut matches = providers.providers.iter().filter(|provider| {
        provider.provider_type == ProviderType::KiroOAuth
            && provider.provider.id == provider_id
            && app.is_none_or(|app| provider.app == app)
    });
    let provider = matches.next()?;
    matches.next().is_none().then_some(provider)
}

fn resolve_amazon_q_catalog_provider<'a>(
    providers: &'a crate::domain::providers::store::ProviderStore,
    app: Option<AppKind>,
    provider_id: Option<&str>,
) -> Option<&'a StoredProvider> {
    let provider_id = provider_id.map(str::trim).filter(|id| !id.is_empty())?;
    let mut matches = providers.providers.iter().filter(|provider| {
        provider.provider_type == ProviderType::AmazonQOAuth
            && provider.provider.id == provider_id
            && app.is_none_or(|app| provider.app == app)
    });
    let provider = matches.next()?;
    matches.next().is_none().then_some(provider)
}

fn kiro_catalog_managed_account_binding(
    providers: &crate::domain::providers::store::ProviderStore,
    provider: &StoredProvider,
) -> Option<(String, u64)> {
    let plan = providers.runtime_plan(provider.app, &provider.provider.id)?;
    if plan.provider_revision != provider.resource.revision
        || plan.configuration_state == RuntimeConfigurationState::NeedsAttention
        || plan.driver_id.as_str() != "special.kiro"
    {
        return None;
    }
    match &plan.auth_ref {
        RuntimeAuthRef::ManagedAccount {
            account_id,
            expected_provider_type: ProviderType::KiroOAuth,
            auth_identity_generation,
        } if !account_id.trim().is_empty() => Some((account_id.clone(), *auth_identity_generation)),
        _ => None,
    }
}

fn amazon_q_catalog_managed_account_binding(
    providers: &crate::domain::providers::store::ProviderStore,
    provider: &StoredProvider,
) -> Option<(String, u64)> {
    let plan = providers.runtime_plan(provider.app, &provider.provider.id)?;
    if plan.provider_revision != provider.resource.revision
        || plan.configuration_state == RuntimeConfigurationState::NeedsAttention
        || plan.driver_id.as_str() != "special.amazon_q"
    {
        return None;
    }
    match &plan.auth_ref {
        RuntimeAuthRef::ManagedAccount {
            account_id,
            expected_provider_type: ProviderType::AmazonQOAuth,
            auth_identity_generation,
        } if !account_id.trim().is_empty() => Some((account_id.clone(), *auth_identity_generation)),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod grok_catalog_provider_tests {
    include!("codex_ws_turn_tests.rs");
    use super::*;
    use crate::domain::providers::credentials::CredentialPatch;
    use crate::domain::providers::model::{AuthBinding, Provider, ProviderMeta};
    use crate::domain::providers::registry::ProfileId;
    use crate::domain::providers::store::ProviderStore;
    use crate::domain::settings::config::RouterIdentity;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    use hmac::{Hmac, Mac};
    use sha2::Sha256;
    use tower::ServiceExt;

    const TEST_ROUTER_DOMAIN: &str = "router.test";
    const TEST_INSTALLATION_ID: &str = "inst-api-tests";
    const TEST_CONTROL_SECRET: &str = "api-test-control-secret-0123456789";
    static TEST_INGRESS_REQUEST_SEQUENCE: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(1);

    fn unique_test_ingress_request_id(prefix: &str) -> String {
        format!(
            "{prefix}-{}",
            TEST_INGRESS_REQUEST_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )
    }

    fn catalog_test_state(name: &str) -> ServerState {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        crate::state::ServerStateInner::load(
            crate::cli::Cli {
                host: std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                port: 0,
                config_dir: Some(
                    std::env::temp_dir()
                        .join(format!("tokenswitch-client-model-catalog-{name}-{nanos}")),
                ),
                web_dist_dir: None,
                log_level: "warn".to_string(),
                command: None,
            },
            std::sync::Arc::new(crate::logging::LogCapture::new(
                crate::logging::RING_BUFFER_CAPACITY,
            )),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn credentials_cannot_be_published_or_reused_from_a_stale_login() {
        let state = catalog_test_state("credential-race");
        let before = state.config.read().await.credential_snapshot();
        let mut changed = before.clone();
        changed.set_api_token("fresh-local-api-token").unwrap();
        state
            .publish_credentials(before.clone(), changed.clone())
            .await
            .unwrap();
        assert!(super::edge::recheck(&state, &before).await.is_err());
        assert!(state
            .publish_credentials(before.clone(), before)
            .await
            .is_err());
        let auth = state.config.read().await.credential_snapshot();
        assert!(auth.verify_api_token("fresh-local-api-token"));
        let dir = state.config_dir.clone();
        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn bounded_lifetime_and_cancellation() {
        use crate::infra::resources::{self, Work};
        // Exercise a real single-slot controller, isolated from other tests.
        if std::env::var("TOKENSWITCH_TEST_SINGLE_SLOT").is_err() {
            let result = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["bounded_lifetime_and_cancellation", "--nocapture"])
                .env("TOKENSWITCH_TEST_SINGLE_SLOT", "1")
                .env("TOKENSWITCH_MEMORY_LIMIT_MB", "128")
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
            return;
        }
        let state = catalog_test_state("edge-lease");
        let mut request = Request::builder()
            .method("GET")
            .header("upgrade", "websocket")
            .body(Body::from("abcd"))
            .unwrap();
        assert_eq!(
            super::edge::admit(&state, &mut request, 3).unwrap_err(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        let permit = super::edge::admit(&state, &mut request, 4).unwrap();
        drop(request);
        let response = super::edge::hold(Body::from("hello").into_response(), permit);
        assert!(resources::start(Work::Inference).is_err());
        let mut control = Request::builder()
            .uri("/_share-router/share-runtime?shareId=test")
            .body(Body::empty())
            .unwrap();
        let first = super::edge::admit(&state, &mut control, 0).unwrap();
        let second = super::edge::admit(&state, &mut control, 0).unwrap();
        assert_eq!(
            super::edge::admit(&state, &mut control, 0).unwrap_err(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        drop((first, second));
        *control.body_mut() = Body::from("x");
        assert_eq!(
            super::edge::admit(&state, &mut control, 0).unwrap_err(),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        *control.body_mut() = Body::empty();
        *control.method_mut() = axum::http::Method::POST;
        assert!(super::edge::admit(&state, &mut control, 4).is_err());
        *control.method_mut() = axum::http::Method::GET;
        *control.uri_mut() = "/_share-router/model-health".parse().unwrap();
        assert!(super::edge::admit(&state, &mut control, 4).is_err());
        let query = resources::start(Work::Dashboard).unwrap();
        let background = resources::start(Work::Background).unwrap();
        let waiting = tokio::spawn(resources::password(20));
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        assert!(resources::password(20).await.is_err());
        waiting.abort();
        assert!(waiting.await.unwrap_err().is_cancelled());
        drop((response, query, background));
        assert!(resources::password(21).await.is_err());
        assert!(resources::password(19).await.is_err());
        let (started, ready) = tokio::sync::oneshot::channel();
        let (finish, done) = std::sync::mpsc::channel();
        let job = tokio::spawn(super::edge::hash_work(None, move || {
            let _ = started.send(());
            let _ = done.recv_timeout(std::time::Duration::from_secs(4));
        }));
        ready.await.unwrap();
        job.abort();
        let _ = job.await;
        assert!(resources::start(Work::Inference).is_err());
        finish.send(()).unwrap();
        let _next = resources::password(resources::password_cost(None))
            .await
            .unwrap();
        let dir = state.config_dir.clone();
        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
    }

    pub(super) async fn request_json(
        state: &ServerState,
        request: Request,
        expected: StatusCode,
    ) -> Value {
        let limit = if request
            .uri()
            .query()
            .is_some_and(|q| q.contains("client_version="))
        {
            8 * 1024 * 1024
        } else {
            128 * 1024
        };
        let response = app_router(state.clone()).oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), limit)
            .await
            .unwrap();
        assert_eq!(status, expected, "{}", String::from_utf8_lossy(&body));
        serde_json::from_slice(&body).unwrap()
    }

    pub(super) async fn signed_catalog_get(
        state: &ServerState,
        share: &str,
        path: &str,
        expected: StatusCode,
    ) -> Value {
        let req = Request::builder().uri(path).body(Body::empty()).unwrap();
        let signed = router_ingress_request(req, "bound-catalog", Some(share)).await;
        request_json(state, signed, expected).await
    }

    pub(super) async fn admin_catalog(
        state: &ServerState,
        provider: &str,
        expected: StatusCode,
    ) -> Value {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/providers/{provider}/fetch-models"))
            .header("authorization", "Bearer catalog-admin")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"app":"codex","timeoutMs":3000}"#))
            .unwrap();
        request_json(state, request, expected).await
    }

    pub(super) async fn configure_test_router(state: &ServerState) {
        let mut config = state.config_snapshot().await;
        config.router.domain = Some(TEST_ROUTER_DOMAIN.to_string());
        config.router.identity = Some(RouterIdentity {
            installation_id: TEST_INSTALLATION_ID.to_string(),
            public_key: "public-key".to_string(),
            private_key: "private-key".to_string(),
            control_secret: Some(TEST_CONTROL_SECRET.to_string()),
        });
        state.replace_config(config).await.unwrap();
    }

    async fn configure_test_share(state: &ServerState, share_id: &str, app: AppKind) {
        configure_test_share_with_provider_type(state, share_id, app, ProviderType::GrokOAuth)
            .await;
    }

    async fn configure_test_share_with_provider_type(
        state: &ServerState,
        share_id: &str,
        app: AppKind,
        provider_type: ProviderType,
    ) {
        let provider_id = format!("{share_id}-provider");
        let provider_id_for_store = provider_id.clone();
        let provider_name = format!("{share_id} Provider");
        let managed_account_id = format!("{share_id}-account");
        if provider_type == ProviderType::ClaudeOAuth {
            let account_id = managed_account_id.clone();
            state
                .mutate_accounts_immediate(move |accounts| {
                    accounts.upsert(
                        serde_json::from_value(json!({
                            "id": account_id,
                            "providerType": "claude_oauth",
                            "accessToken": "test-access-token",
                            "expiresAt": i64::MAX / 2
                        }))
                        .unwrap(),
                    );
                })
                .await
                .unwrap();
        }
        let auth_binding = (provider_type == ProviderType::ClaudeOAuth).then(|| AuthBinding {
            source: Some("account_store".to_string()),
            auth_provider: Some(provider_type.as_str().to_string()),
            account_id: Some(managed_account_id),
            auth_identity_generation: Some(1),
        });
        state
            .mutate_providers_immediate(move |providers| {
                providers.upsert(
                    app,
                    Provider {
                        id: provider_id_for_store,
                        name: provider_name,
                        settings_config: json!({}),
                        category: None,
                        meta: Some(ProviderMeta {
                            provider_type: Some(provider_type.as_str().to_string()),
                            auth_binding,
                            ..Default::default()
                        }),
                        extra: Default::default(),
                    },
                )
            })
            .await
            .unwrap();
        configure_test_share_binding(state, share_id, app, provider_id, provider_type).await;
    }

    pub(super) async fn configure_test_share_binding(
        state: &ServerState,
        share_id: &str,
        app: AppKind,
        provider_id: String,
        provider_type: ProviderType,
    ) {
        state
            .mutate_shares_immediate(|shares| {
                shares
                    .upsert(UpsertShareInput {
                        id: Some(share_id.to_string()),
                        owner_email: Some("owner@example.com".to_string()),
                        app,
                        provider_id: provider_id.clone(),
                        provider_type,
                        display_name: Some(share_id.to_string()),
                        enabled: Some(true),
                        status: Some("active".to_string()),
                        subscription_level: None,
                        account_email: None,
                        quota_percent: None,
                        tunnel_subdomain: Some(share_id.to_string()),
                        token_limit: None,
                        parallel_limit: None,
                        expires_at: None,
                        free_access: Some(false),
                        allow_personal_credits: None,
                        auto_consume_banked_reset: None,
                        banked_reset_expiry_lead_minutes: None,
                        previous_response_cache_enabled: None,
                        grok_media_policy: None,
                        auto_start: Some(true),
                        description: None,
                        enabled_apps: None,
                        bindings: vec![ShareBinding {
                            app,
                            provider_id,
                            provider_type,
                        }],
                        runtime_snapshot: None,
                        user_grants: Default::default(),
                    })
                    .unwrap()
            })
            .await
            .unwrap();
    }

    pub(super) async fn router_ingress_request(
        request: Request,
        request_id: &str,
        share_id: Option<&str>,
    ) -> Request {
        router_ingress_request_at(
            request,
            request_id,
            share_id,
            chrono::Utc::now().timestamp_millis(),
        )
        .await
    }

    async fn router_ingress_request_at(
        request: Request,
        request_id: &str,
        share_id: Option<&str>,
        issued_at_ms: i64,
    ) -> Request {
        router_ingress_request_with_version_at(
            request,
            &unique_test_ingress_request_id(request_id),
            share_id,
            crate::clients::router::ingress::SIGNATURE_VERSION_V2,
            issued_at_ms,
        )
        .await
    }

    async fn router_ingress_request_with_version_at(
        request: Request,
        request_id: &str,
        share_id: Option<&str>,
        signature_version: u8,
        issued_at_ms: i64,
    ) -> Request {
        signed_catalog_request(
            request,
            request_id,
            share_id,
            signature_version,
            issued_at_ms,
            "share--client.router.test",
            "owner@example.com",
        )
        .await
    }
    /// Every route that moves a backup file in or out.
    fn backup_file_requests(id: &str) -> [(&'static str, String, Value); 5] {
        let import = "/web-api/backup-imports/00000000-0000-4000-8000-000000000001";
        [
            (
                "POST",
                format!("/web-api/backups/{id}/download"),
                json!({"password": "a synthetic password"}),
            ),
            (
                "POST",
                "/web-api/backup-imports".into(),
                json!({"password": "a synthetic password", "size": 100, "header": ""}),
            ),
            ("POST", format!("{import}?offset=57"), Value::Null),
            ("GET", import.into(), Value::Null),
            ("DELETE", import.into(), Value::Null),
        ]
    }

    async fn signed_backup_request(
        app: &Router,
        method: &str,
        path: &str,
        body: impl Into<Body>,
        who: &str,
        label: &str,
    ) -> (StatusCode, axum::body::Bytes) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.into())
            .unwrap();
        let request = signed_catalog_request(
            request,
            &unique_test_ingress_request_id("backup-files"),
            None,
            crate::clients::router::ingress::SIGNATURE_VERSION_V2,
            chrono::Utc::now().timestamp_millis(),
            &format!("{label}.router.test"),
            who,
        )
        .await;
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024 * 1024)
            .await
            .unwrap();
        (status, body)
    }

    #[tokio::test]
    async fn backup_files_move_only_for_the_installation_owner() {
        let state = catalog_test_state("backup-files");
        configure_test_router(&state).await;
        let owner = "owner@example.com";
        let mut config = state.config_snapshot().await;
        config.owner.email = Some(owner.into());
        config.client.tunnel_subdomain = Some("seller-client".into());
        state.replace_config(config).await.unwrap();
        let id = state.create_consistent_backup(None).await.unwrap().id;
        let app = app_router(state.clone());
        for (method, path, body) in backup_file_requests(&id) {
            let (status, _) = signed_backup_request(
                &app,
                method,
                &path,
                body.to_string(),
                "someone@example.com",
                "seller-client",
            )
            .await;
            assert!(
                matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN),
                "{method} {path}: {status}"
            );
            let request = Request::builder()
                .method(method)
                .uri(&path)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let status = app.clone().oneshot(request).await.unwrap().status();
            assert!(
                matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN),
                "unsigned {method} {path}: {status}"
            );
        }

        let send = |method, path: String, body: Vec<u8>| {
            let app = app.clone();
            async move { signed_backup_request(&app, method, &path, body, owner, "seller-client").await }
        };
        let download = format!("/web-api/backups/{id}/download");
        let (status, body) = send(
            "POST",
            download.clone(),
            json!({"password": "too short"}).to_string().into_bytes(),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!String::from_utf8_lossy(&body).contains("too short"));
        let error: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(error["code"], "BACKUP_PASSWORD_LENGTH");

        let password = "a synthetic password";
        let (status, file) = send(
            "POST",
            download,
            json!({ "password": password }).to_string().into_bytes(),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(file.starts_with(b"TSBACKUP"));

        let begin = |password: &str| {
            json!({
                "password": password,
                "size": file.len(),
                "header": base64::engine::general_purpose::STANDARD.encode(&file[..57]),
            })
            .to_string()
            .into_bytes()
        };
        for (password, last) in [("a wrong password", "failed"), (password, "ready")] {
            let (status, body) =
                send("POST", "/web-api/backup-imports".into(), begin(password)).await;
            assert_eq!(status, StatusCode::OK);
            let mut import: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(import["phase"], "receiving");
            assert_eq!(import["offset"], 57);
            let path = format!(
                "/web-api/backup-imports/{}",
                import["importId"].as_str().unwrap()
            );
            let step = import["chunkBytes"].as_u64().unwrap() as usize;
            while import["phase"] == "receiving" {
                let from = import["offset"].as_u64().unwrap() as usize;
                let piece = file[from..file.len().min(from + step)].to_vec();
                let (status, body) = send("POST", format!("{path}?offset={from}"), piece).await;
                import = serde_json::from_slice(&body).unwrap();
                if last == "failed" {
                    assert_eq!(status, StatusCode::BAD_REQUEST);
                    assert_eq!(import["code"], "BACKUP_PASSWORD_OR_DAMAGED");
                    break;
                }
                assert_eq!(status, StatusCode::OK, "{import}");
            }
            for _ in 0..500 {
                if import["phase"] != "checking" {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                let (_, body) = send("GET", path.clone(), Vec::new()).await;
                import = serde_json::from_slice(&body).unwrap();
            }
            if last == "ready" {
                assert_eq!(import["phase"], "ready", "{import}");
                let imported = import["backupId"].as_str().unwrap();
                let backups = state.list_backups_command().await.unwrap();
                assert!(backups.iter().any(|backup| backup.id == imported));
            }
        }
        let oversized = vec![0; crate::state::backup_transfer::UPLOAD_CHUNK_BYTES + 1];
        let (status, _) = send(
            "POST",
            "/web-api/backup-imports/any?offset=57".into(),
            oversized,
        )
        .await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn a_client_in_the_market_does_not_become_another_installation() {
        let state = catalog_test_state("backup-market");
        configure_test_router(&state).await;
        let owner = "owner@example.com";
        let mut config = state.config_snapshot().await;
        config.owner.email = Some(owner.into());
        config.client.tunnel_subdomain = Some("seller-client".into());
        state.replace_config(config).await.unwrap();
        configure_test_share(&state, "rented-share", AppKind::Codex).await;
        let id = state.create_consistent_backup(None).await.unwrap().id;
        let backups = state.config_dir.join("backups");
        let path = backups.join(&id).join("server.json");
        let mut other: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        other["router"]["identity"]["installationId"] = json!("the-original");
        std::fs::write(&path, other.to_string()).unwrap();
        let app = app_router(state.clone());
        let restore = || async {
            let (status, body) = signed_backup_request(
                &app,
                "POST",
                "/web-api/invoke/restore_db_backup",
                json!({"filename": id, "originalStopped": true}).to_string(),
                owner,
                "seller-client",
            )
            .await;
            assert!(!state.restart_in_place_required());
            assert!(!backups.join("startup-restore.json").exists());
            let error: Value = serde_json::from_slice(&body).unwrap();
            let code = error["code"]
                .as_str()
                .unwrap_or_else(|| panic!("no code: {status} {error}"));
            (status, code.to_owned())
        };

        // A Share whose rental still has to be settled.
        let settle = |pending: bool| {
            state.mutate_shares_immediate(move |store| {
                for share in &mut store.shares {
                    share.pending_market_termination_acks = pending
                        .then(|| ("operation".to_owned(), "entitlement".to_owned()))
                        .into_iter()
                        .collect();
                }
            })
        };
        settle(true).await.unwrap();
        assert_eq!(
            restore().await,
            (StatusCode::CONFLICT, "BACKUP_SHARES_RENTED".into())
        );
        settle(false).await.unwrap();

        // The whole Client is for sale. The page is told so before the restore
        // looks at it, and the restore itself refuses as well.
        let list = crate::market_lease::Command {
            sequence: 1,
            action: crate::market_lease::Operation::List {
                owner_email: owner.into(),
            },
        };
        let now = chrono::Utc::now().timestamp();
        state
            .market_workspace
            .apply(list, owner, now, true)
            .unwrap();
        assert_eq!(
            restore().await,
            (StatusCode::FORBIDDEN, "unlist_first".into())
        );
        let error = state.restart_into_backup(id.clone()).await.unwrap_err();
        let error = backup_transfer::api_error(error);
        assert_eq!(error.status, StatusCode::CONFLICT);
        assert_eq!(error.code, Some("BACKUP_CLIENT_LISTED"));
        assert!(!state.restart_in_place_required());
        assert!(!backups.join("startup-restore.json").exists());
    }

    #[tokio::test]
    async fn a_backup_of_another_installation_needs_the_owner_and_a_stopped_original() {
        let state = catalog_test_state("backup-other-install");
        configure_test_router(&state).await;
        let owner = "owner@example.com";
        let mut config = state.config_snapshot().await;
        config.owner.email = Some(owner.into());
        config.client.tunnel_subdomain = Some("seller-client".into());
        state.replace_config(config.clone()).await.unwrap();
        let id = state.create_consistent_backup(None).await.unwrap().id;
        // The same files, as another installation would have written them.
        let path = state
            .config_dir
            .join("backups")
            .join(&id)
            .join("server.json");
        let mut other: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        other["router"]["identity"]["installationId"] = json!("the-original");
        std::fs::write(&path, other.to_string()).unwrap();

        let app = app_router(state.clone());
        let (status, body) = signed_backup_request(
            &app,
            "POST",
            "/web-api/invoke/list_db_backups",
            "{}",
            owner,
            "seller-client",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let list: Value = serde_json::from_slice(&body).unwrap();
        let original = &list[0]["otherInstallation"];
        assert_eq!(original["ownerEmail"], owner);
        assert!(original["url"]
            .as_str()
            .unwrap()
            .starts_with("https://seller-client."));
        for args in [
            json!({"filename": id}),
            json!({"filename": id, "originalStopped": false}),
        ] {
            let (status, body) = signed_backup_request(
                &app,
                "POST",
                "/web-api/invoke/restore_db_backup",
                args.to_string(),
                owner,
                "seller-client",
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT);
            let error: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(error["code"], "BACKUP_ORIGINAL_NOT_STOPPED");
        }
        assert!(!state.restart_in_place_required());
        let (status, body) = signed_backup_request(
            &app,
            "POST",
            "/web-api/invoke/restore_db_backup",
            json!({"filename": id, "originalStopped": true}).to_string(),
            owner,
            "seller-client",
        )
        .await;
        let result: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["restarting"]["ownerEmail"], owner);
        assert!(state.restart_in_place_required());
        // Until that restart, this is still the installation it was.
        assert_eq!(
            state.config_snapshot().await.router.identity,
            config.router.identity
        );
    }

    async fn signed_catalog_request(
        request: Request,
        request_id: &str,
        share_id: Option<&str>,
        signature_version: u8,
        issued_at_ms: i64,
        host: &str,
        email: &str,
    ) -> Request {
        let method = request.method().as_str().to_string();
        let path_and_query = request
            .uri()
            .path_and_query()
            .map(|target| target.as_str().to_string())
            .unwrap_or_else(|| "/".to_string());
        let (parts, body) = request.into_parts();
        let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        let (method, path_and_query, body_sha256) =
            if signature_version == crate::clients::router::ingress::SIGNATURE_VERSION_V2 {
                (
                    method,
                    path_and_query,
                    crate::clients::router::ingress::body_sha256_hex(&body),
                )
            } else {
                (String::new(), String::new(), String::new())
            };
        let context = crate::clients::router::ingress::IngressContext {
            responses_session: parts
                .extensions
                .get::<crate::clients::router::ingress::ResponsesSession>()
                .cloned(),
            tunnel_zstd_bytes: None,
            token_market: parts
                .extensions
                .get::<crate::clients::router::ingress::TokenMarketContext>()
                .cloned(),
            signature_version,
            protocol_epoch: crate::clients::router::ingress::PROTOCOL_EPOCH.to_string(),
            router_id: TEST_ROUTER_DOMAIN.to_string(),
            route_id: share_id
                .map(|share_id| format!("share:{share_id}"))
                .unwrap_or_else(|| format!("client:{TEST_INSTALLATION_ID}")),
            installation_id: TEST_INSTALLATION_ID.to_string(),
            target_lane_id: TEST_INSTALLATION_ID.to_string(),
            public_host: host.to_owned(),
            share_id: share_id.map(str::to_string),
            request_id: request_id.to_string(),
            user_email: (!email.is_empty()).then(|| email.to_owned()),
            user_role: (share_id.is_none() && !email.is_empty()).then(|| "owner".to_string()),
            user_country: Some("JP".to_string()),
            is_health_check: false,
            method,
            path_and_query,
            body_sha256,
            issued_at_ms,
        };
        let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&context).unwrap());
        let mut mac = Hmac::<Sha256>::new_from_slice(TEST_CONTROL_SECRET.as_bytes()).unwrap();
        mac.update(match signature_version {
            crate::clients::router::ingress::SIGNATURE_VERSION_V1 => {
                b"tokenswitch-router-ingress-v1\n"
            }
            crate::clients::router::ingress::SIGNATURE_VERSION_V2 => {
                b"tokenswitch-router-ingress-v2\n"
            }
            _ => panic!("unsupported test signature version"),
        });
        mac.update(crate::clients::router::ingress::PROTOCOL_EPOCH.as_bytes());
        mac.update(b"\n");
        mac.update(encoded.as_bytes());
        let signature = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        let mut request = Request::from_parts(parts, Body::from(body));
        request.headers_mut().insert(
            crate::clients::router::ingress::INGRESS_CONTEXT_HEADER,
            encoded.parse().unwrap(),
        );
        request.headers_mut().insert(
            crate::clients::router::ingress::INGRESS_SIGNATURE_HEADER,
            signature.parse().unwrap(),
        );
        request
    }

    #[tokio::test]
    async fn terminal_local_and_signed_router_owner_share_one_session() {
        let state = catalog_test_state("terminal-owner");
        configure_test_router(&state).await;
        let mut config = state.config_snapshot().await;
        config.owner.email = Some("Owner@example.com".into());
        config.client.tunnel_subdomain = Some("seller-client".into());
        config.enable_web_terminal = true;
        state.replace_config(config).await.unwrap();
        // A local API token session stands in for the installation owner.
        let session = issue_login_response(&state).await;
        let app = app_router(state.clone());
        let local = Request::builder()
            .uri("/web-api/terminal/stream")
            .header("authorization", format!("Bearer {}", session.token))
            .body(Body::empty())
            .unwrap();
        let stream = app.clone().oneshot(local).await.unwrap();
        assert_eq!(stream.status(), StatusCode::OK);
        drop(stream);

        let owner = "owner@example.com";
        let other = "other@example.com";
        for (email, path, body, expected) in [
            (other, "stream", "", StatusCode::CONFLICT),
            (other, "session/end", "", StatusCode::CONFLICT),
            (owner, "stream", "", StatusCode::OK),
            (owner, "resize", r#"{"c":100,"r":30}"#, StatusCode::OK),
            (owner, "input", r#"{"d":"Cg=="}"#, StatusCode::OK),
            (owner, "session/end", "", StatusCode::OK),
        ] {
            let request = Request::builder()
                .method(if path == "stream" { "GET" } else { "POST" })
                .uri(format!("/web-api/terminal/{path}"))
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap();
            let signed = signed_catalog_request(
                request,
                &unique_test_ingress_request_id("terminal"),
                None,
                crate::clients::router::ingress::SIGNATURE_VERSION_V2,
                chrono::Utc::now().timestamp_millis(),
                "seller-client.router.test",
                email,
            )
            .await;
            let response = app.clone().oneshot(signed).await.unwrap();
            assert_eq!(response.status(), expected, "{email} {path}");
        }
        assert!(state.terminal.current_owner().await.is_none());
    }

    #[tokio::test]
    async fn web_json_layer_is_not_on_inference_or_control_routes() {
        let app = app_router(catalog_test_state("web-json-routes"));
        for path in [
            "/web-api/context",
            "/v1/messages",
            "/v1beta/models",
            "/_ctl/market/status",
            "/_share-router/health",
            "/share/test/v1/messages",
        ] {
            let mut request = Request::builder()
                .uri(path)
                .header(header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap();
            if path != "/web-api/context" {
                *request.method_mut() = http::Method::POST;
            }
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(
                response
                    .extensions()
                    .get::<web::compression::Visited>()
                    .is_some(),
                path == "/web-api/context",
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn market_workspace_roles_and_export_use_the_live_lease() {
        use crate::market_lease::{Command, Grant, Operation, Workspace};
        let physical = catalog_test_state("market-roles");
        let root = physical.config_dir.clone();
        configure_test_router(&physical).await;
        let owner = "owner@example.com";
        let tenant = "tenant@example.com";
        let alias = "rent-0123456789abcdef0123";
        let lease = "00000000-0000-4000-8000-000000000001";
        let mut config = physical.config_snapshot().await;
        config.owner.email = Some(owner.into());
        config.client.tunnel_subdomain = Some("seller-client".into());
        physical.replace_config(config).await.unwrap();
        configure_test_share(&physical, "host-only", AppKind::Codex).await;
        let now = chrono::Utc::now().timestamp();
        physical
            .market_workspace
            .apply(
                Command {
                    sequence: 1,
                    action: Operation::List {
                        owner_email: owner.into(),
                    },
                },
                owner,
                now,
                true,
            )
            .unwrap();
        physical
            .market_workspace
            .apply(
                Command {
                    sequence: 2,
                    action: Operation::Begin {
                        grant: Grant {
                            buyer_id: None,
                            lease_id: lease.into(),
                            alias: alias.into(),
                            tenant_email: tenant.into(),
                            expires_at: now + 3600,
                        },
                    },
                },
                owner,
                now,
                true,
            )
            .unwrap();
        drop(physical);
        let cli = crate::cli::Cli {
            host: std::net::Ipv4Addr::LOCALHOST.into(),
            port: 0,
            config_dir: Some(root.clone()),
            web_dist_dir: None,
            log_level: "warn".into(),
            command: None,
        };
        let state = crate::state::ServerStateInner::load(
            cli,
            std::sync::Arc::new(crate::logging::LogCapture::new(8)),
        )
        .unwrap();
        assert_ne!(state.config_dir, root);
        use super::session::{resolve_web_admin_principal, WebPrincipalSource};
        let mut sources = HeaderMap::new();
        state
            .push_session(crate::state::Session {
                token: "local-owner-session".into(),
            })
            .await;
        sources.insert(
            header::AUTHORIZATION,
            "Bearer local-owner-session".parse().unwrap(),
        );
        assert!(resolve_web_admin_principal(&state, &sources)
            .await
            .unwrap()
            .is_none());
        sources.insert("x-tokenswitch-web-user-email", owner.parse().unwrap());
        assert!(resolve_web_admin_principal(&state, &sources)
            .await
            .unwrap()
            .is_none());
        sources.insert("x-tokenswitch-web-user-email", tenant.parse().unwrap());
        assert!(resolve_web_admin_principal(&state, &sources)
            .await
            .unwrap()
            .is_none());
        sources.insert(
            "x-tokenswitch-client-tunnel-subdomain",
            alias.parse().unwrap(),
        );
        assert_eq!(
            resolve_web_admin_principal(&state, &sources)
                .await
                .unwrap()
                .unwrap()
                .source,
            WebPrincipalSource::LeaseTenant
        );
        configure_test_share(&state, "tenant-visible", AppKind::Codex).await;
        let app = app_router(state.clone());
        for (method, path, who, label, expected) in [
            (
                "GET",
                "/web-api/market/workspace",
                tenant,
                alias,
                StatusCode::OK,
            ),
            (
                "POST",
                "/web-api/market/token",
                owner,
                "seller-client",
                StatusCode::FORBIDDEN,
            ),
            (
                "GET",
                "/web-api/market/workspace",
                owner,
                "seller-client",
                StatusCode::FORBIDDEN,
            ),
            (
                "GET",
                "/web-api/market/workspace",
                owner,
                alias,
                StatusCode::FORBIDDEN,
            ),
            ("GET", "/api/config", tenant, alias, StatusCode::FORBIDDEN),
            (
                "GET",
                "/web-api/terminal/stream",
                owner,
                "seller-client",
                StatusCode::FORBIDDEN,
            ),
            (
                "POST",
                "/web-api/auth/password/login",
                owner,
                "seller-client",
                StatusCode::FORBIDDEN,
            ),
            (
                "POST",
                "/web-api/auth/password/set",
                tenant,
                alias,
                StatusCode::FORBIDDEN,
            ),
            (
                "POST",
                "/web-api/auth/password/setup",
                tenant,
                alias,
                StatusCode::FORBIDDEN,
            ),
            (
                "POST",
                "/web-api/auth/password/set",
                owner,
                "seller-client",
                StatusCode::FORBIDDEN,
            ),
            (
                "POST",
                "/api/accounts/kiro/local/import",
                tenant,
                alias,
                StatusCode::FORBIDDEN,
            ),
            (
                "GET",
                "/web-api/terminal/stream",
                tenant,
                alias,
                StatusCode::FORBIDDEN,
            ),
            (
                "POST",
                "/web-api/invoke/list_shares",
                owner,
                "seller-client",
                StatusCode::FORBIDDEN,
            ),
            ("GET", "/api/accounts", tenant, alias, StatusCode::OK),
            (
                "POST",
                "/web-api/market/token",
                tenant,
                alias,
                StatusCode::OK,
            ),
            (
                "POST",
                "/web-api/market/backups",
                tenant,
                alias,
                StatusCode::OK,
            ),
        ] {
            let request = Request::builder()
                .method(method)
                .uri(path)
                .body(Body::empty())
                .unwrap();
            let request = signed_catalog_request(
                request,
                &unique_test_ingress_request_id("workspace"),
                None,
                crate::clients::router::ingress::SIGNATURE_VERSION_V2,
                chrono::Utc::now().timestamp_millis(),
                &format!("{label}.router.test"),
                who,
            )
            .await;
            let response = app.clone().oneshot(request).await.unwrap();
            let code = response.status();
            let body = axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024)
                .await
                .unwrap();
            assert_eq!(
                code,
                expected,
                "{method} {path}: {}",
                String::from_utf8_lossy(&body[..body.len().min(180)])
            );
            if path == "/web-api/market/backups" {
                let mut archive = zip::ZipArchive::new(std::io::Cursor::new(body)).unwrap();
                let first = archive.by_index(0).unwrap();
                assert_eq!(first.name(), "workspace.json");
                assert_eq!(first.compression(), zip::CompressionMethod::Stored);
                assert_eq!(
                    serde_json::from_reader::<_, Value>(first).unwrap()["leaseId"],
                    lease
                );
                let manifest = archive
                    .file_names()
                    .find(|n| n.ends_with("/manifest.json"))
                    .unwrap()
                    .to_owned();
                let manifest: crate::infra::backup::BackupManifest =
                    serde_json::from_reader(archive.by_name(&manifest).unwrap()).unwrap();
                assert!(manifest
                    .files
                    .iter()
                    .all(|f| crate::market_lease::portable_name(&f.file_name)));
                let db = manifest
                    .files
                    .iter()
                    .find(|f| f.file_name == "server-store.sqlite3")
                    .unwrap();
                assert!(db.compression.is_none() && db.compressed_size_bytes.is_none());
                let path = format!("{}/{}", manifest.id, db.file_name);
                assert_eq!(archive.by_name(&path).unwrap().size(), db.size_bytes);
                state.restore_backup_command(manifest.id).await.unwrap();
                assert_eq!(
                    state.config_snapshot().await.share_owner_email(),
                    Some(tenant)
                );
            } else if path == "/web-api/market/workspace" && code == StatusCode::OK {
                let payload: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(payload["role"], "tenant");
                assert_eq!(payload["leaseId"], lease);
                assert!(payload.get("maintenance").is_none());
            }
        }
        // A new lease has no settings file. Only workspace preferences may
        // be persisted, even when a valid language accompanies a host field.
        for (command, args, expected, language) in [
            (
                "get_tunnel_status",
                json!({"shareIds":["host-only","absent","tenant-visible"]}),
                StatusCode::OK,
                None,
            ),
            ("get_settings", json!({}), StatusCode::OK, Some("zh")),
            (
                "save_settings",
                json!({"settings":{"language":"ja"}}),
                StatusCode::OK,
                None,
            ),
            (
                "save_settings",
                json!({"settings":{"language":"other"}}),
                StatusCode::FORBIDDEN,
                None,
            ),
            (
                "save_settings",
                json!({"settings":{"language":"en","backupRetainCount":10}}),
                StatusCode::FORBIDDEN,
                None,
            ),
            ("get_settings", json!({}), StatusCode::OK, Some("ja")),
        ] {
            let request = Request::builder()
                .method("POST")
                .uri(format!("/web-api/invoke/{command}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(args.to_string()))
                .unwrap();
            let request = signed_catalog_request(
                request,
                &unique_test_ingress_request_id("workspace-settings"),
                None,
                crate::clients::router::ingress::SIGNATURE_VERSION_V2,
                chrono::Utc::now().timestamp_millis(),
                &format!("{alias}.router.test"),
                tenant,
            )
            .await;
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), expected, "{command}");
            if command == "get_tunnel_status" {
                let body = axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap();
                let statuses: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(statuses.as_array().unwrap().len(), 1);
                assert_eq!(statuses[0]["shareId"], "tenant-visible");
                continue;
            }
            if let Some(lang) = language {
                let body = axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap();
                let settings: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(settings["language"], lang);
                assert!(settings.get("backupRetainCount").is_none());
                assert!(settings.get("upgradePolicy").is_none());
            }
        }
        // Backup files belong to the installation. While it is rented out,
        // neither side may take one away or bring one in.
        let id = state.create_consistent_backup(None).await.unwrap().id;
        for (who, label) in [(tenant, alias), (owner, "seller-client")] {
            for (method, path, body) in backup_file_requests(&id) {
                let (status, _) =
                    signed_backup_request(&app, method, &path, body.to_string(), who, label).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{who} {method} {path}");
            }
        }
        let policy = crate::domain::settings::config::UpgradePolicyConfig {
            auto_upgrade_enabled: true,
            auto_upgrade_check_interval_minutes: 27,
            delegate_upgrade_to_router_owner: false,
        };
        let original =
            crate::domain::settings::config::ServerConfig::load_or_default(&root).unwrap();
        state.set_tenant_upgrade_policy(policy).await.unwrap();
        let persisted =
            crate::domain::settings::config::ServerConfig::load_or_default(&root).unwrap();
        assert_eq!(persisted.enable_web_terminal, original.enable_web_terminal);
        assert_eq!(
            persisted.upgrade_policy.auto_upgrade_check_interval_minutes,
            original.upgrade_policy.auto_upgrade_check_interval_minutes
        );
        assert_eq!(persisted.owner.email.as_deref(), Some(owner));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/accounts")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            Workspace::open(root.clone()).unwrap().view().events.len(),
            0
        );
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn ingress_freshness_rejections_include_internal_diagnostics() {
        let state = catalog_test_state("ingress-freshness-diagnostics");
        configure_test_router(&state).await;
        let app = app_router(state);
        let now_ms = chrono::Utc::now().timestamp_millis();

        for (issued_at_ms, expected_code) in [
            (
                now_ms - crate::clients::router::ingress::DEFAULT_MAX_CONTEXT_AGE_MS - 1_000,
                "expired",
            ),
            (
                now_ms + crate::clients::router::ingress::DEFAULT_FUTURE_CLOCK_SKEW_MS + 1_000,
                "future_timestamp",
            ),
        ] {
            let response = app
                .clone()
                .oneshot(
                    router_ingress_request_at(
                        axum::http::Request::builder()
                            .uri("/web-api/auth/methods")
                            .body(Body::empty())
                            .unwrap(),
                        "freshness-rejection",
                        None,
                        issued_at_ms,
                    )
                    .await,
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(
                response
                    .headers()
                    .get(crate::clients::router::ingress::INTERNAL_INGRESS_ERROR_HEADER)
                    .and_then(|value| value.to_str().ok()),
                Some(expected_code)
            );
            assert!(response
                .headers()
                .contains_key(crate::clients::router::ingress::INTERNAL_INGRESS_AGE_MS_HEADER));
            assert!(response.headers().contains_key(
                crate::clients::router::ingress::INTERNAL_INGRESS_SERVER_TIME_MS_HEADER
            ));
            assert!(axum::body::to_bytes(response.into_body(), 1)
                .await
                .unwrap()
                .is_empty());
        }
    }

    #[tokio::test]
    async fn claude_oauth_models_route_prefers_live_account_and_supplements_known_capabilities() {
        let state = catalog_test_state("claude-oauth-live-models");
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let router=Router::new().route("/models",get(||async{Json(json!({"data":[{"id":"claude-opus-5-5"},{"id":"claude-opus-5-6"},{"id":"claude-sonnet-5-6"},{"id":"new-text-model"},{"id":"hidden-model","disabled":true}],"has_more":false}))}));
        tokio::spawn(async move {
            axum::serve(socket, router).await.unwrap();
        });
        configure_test_router(&state).await;
        configure_test_share_with_provider_type(
            &state,
            "share-claude-models",
            AppKind::Claude,
            ProviderType::ClaudeOAuth,
        )
        .await;
        state
            .mutate_accounts_immediate(move |accounts| {
                accounts
                    .accounts
                    .iter_mut()
                    .find(|a| a.id == "share-claude-models-account")
                    .unwrap()
                    .raw = Some(json!({"testClaudeModelsUrl":format!("http://{address}/models")}));
            })
            .await
            .unwrap();
        let app = app_router(state);

        let response = app
            .oneshot(
                router_ingress_request(
                    Request::builder()
                        .method(Method::GET)
                        .uri("/v1/models?app=claude")
                        .body(Body::empty())
                        .unwrap(),
                    "claude-oauth-models",
                    Some("share-claude-models"),
                )
                .await,
            )
            .await
            .unwrap();

        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["object"], "list");
        assert_eq!(body["source"], "claude_oauth_models");
        assert_eq!(body["stale"], false);
        assert!(body["fetchedAtMs"].is_number());
        let models = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|model| model["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            models,
            [
                "claude-opus-5-5",
                "claude-opus-5-6",
                "claude-sonnet-5-6",
                "new-text-model"
            ]
        );
        let opus = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|model| model["id"] == "claude-opus-5-5")
            .unwrap();
        assert_eq!(opus["contextWindow"], 1_000_000);
        assert_eq!(opus["inputModalities"], json!(["text", "image"]));
        assert_eq!(
            opus["reasoningEfforts"],
            json!(["low", "medium", "high", "xhigh", "max"])
        );
        assert_eq!(opus["supportsTools"], true);
        for model in ["claude-opus-5-6", "claude-sonnet-5-6"] {
            let item = body["data"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["id"] == model)
                .unwrap();
            assert_eq!(item["contextWindow"], 1_000_000);
            assert_eq!(item["maxOutputTokens"], 128_000);
            assert_eq!(item["reasoningEfforts"], opus["reasoningEfforts"]);
            assert_eq!(item["inputModalities"], json!(["text", "image"]));
            assert_eq!(item["supportsTools"], true);
        }
    }

    #[tokio::test]
    async fn model_catalog_receipt_scope_checks_signed_share_before_selection() {
        let state = catalog_test_state("model-catalog-receipt-scope");
        configure_test_router(&state).await;
        configure_test_share_with_provider_type(
            &state,
            "share-catalog-scope",
            AppKind::Claude,
            ProviderType::ClaudeOAuth,
        )
        .await;
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = socket.local_addr().unwrap();
        let router = Router::new().route(
            "/models",
            get(|| async { Json(json!({"data":[],"has_more":false})) }),
        );
        tokio::spawn(async move {
            axum::serve(socket, router).await.unwrap();
        });
        state
            .mutate_accounts_immediate(move |accounts| {
                accounts
                    .accounts
                    .iter_mut()
                    .find(|a| a.id == "share-catalog-scope-account")
                    .unwrap()
                    .raw = Some(json!({"testClaudeModelsUrl":format!("http://{address}/models")}));
            })
            .await
            .unwrap();
        let app = app_router(state);
        for (suffix, expected_status) in [
            (
                "expectedShareId=share-catalog-scope&expectedProviderId=share-catalog-scope-provider",
                StatusCode::OK,
            ),
            (
                "expectedShareId=other-share&expectedProviderId=share-catalog-scope-provider",
                StatusCode::CONFLICT,
            ),
            (
                "expectedShareId=share-catalog-scope&expectedProviderId=other-provider",
                StatusCode::CONFLICT,
            ),
        ] {
            let response = app
                .clone()
                .oneshot(
                    router_ingress_request(
                        Request::builder()
                            .method(Method::GET)
                            .uri(format!("/v1/models?app=claude&{suffix}"))
                            .body(Body::empty())
                            .unwrap(),
                        "catalog-receipt-scope",
                        Some("share-catalog-scope"),
                    )
                    .await,
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected_status, "{suffix}");
        }
    }

    #[tokio::test]
    async fn signed_cursor_shares_preserve_the_binding_but_cannot_list_count_or_generate() {
        let state = catalog_test_state("retired-cursor-ingress");
        configure_test_router(&state).await;
        for kind in [ProviderType::CursorOAuth, ProviderType::CursorApiKey] {
            let id = kind.as_str();
            configure_test_share_with_provider_type(&state, id, AppKind::Codex, kind).await;
            assert!(state
                .provider_runtime_plan(AppKind::Codex, &format!("{id}-provider"))
                .await
                .is_none());
            let app = app_router(state.clone());
            for (method, path) in [
                (Method::GET, "/v1/models?app=codex"),
                (Method::GET, "/v1/models?client_version=1.0"),
                (Method::POST, "/v1/responses/input_tokens"),
                (Method::POST, "/v1/responses"),
            ] {
                let req = router_ingress_request(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"model":"composer-2.5","input":"ping"}"#))
                        .unwrap(),
                    "retired-cursor-client",
                    Some(id),
                )
                .await;
                assert_eq!(
                    app.clone().oneshot(req).await.unwrap().status(),
                    StatusCode::GONE,
                    "{id} {path}"
                );
            }
            let shares = state.shares.read().await;
            assert_eq!(shares.get(id).unwrap().bindings[0].provider_type, kind);
        }
    }

    #[tokio::test]
    async fn signed_claude_shares_cannot_forward_with_retired_antigravity_bindings() {
        let state = catalog_test_state("retired-antigravity-claude");
        configure_test_router(&state).await;
        let app = app_router(state.clone());
        for kind in [ProviderType::AntigravityOAuth, ProviderType::AgyOAuth] {
            let id = kind.as_str();
            configure_test_share_with_provider_type(&state, id, AppKind::Claude, kind).await;
            for (method, path) in [
                (Method::GET, "/v1/models?app=claude"),
                (Method::POST, "/v1/messages"),
                (Method::POST, "/v1/messages/count_tokens"),
            ] {
                let req = router_ingress_request(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header("content-type", "application/json")
                        .body(Body::from(r#"{"model":"prior-model","max_tokens":8,"messages":[{"role":"user","content":"test"}]}"#))
                        .unwrap(),
                    "retired-claude",
                    Some(id),
                )
                .await;
                let resp = app.clone().oneshot(req).await.unwrap();
                assert_eq!(resp.status(), StatusCode::GONE, "{id} {path}");
                assert_eq!(
                    resp.headers()["x-tokenswitch-error-code"],
                    proxy::ProxyError::ANTIGRAVITY_RETIRED_CODE
                );
                if kind == ProviderType::AntigravityOAuth {
                    axum::body::to_bytes(resp.into_body(), 8192).await.unwrap();
                }
            }
            assert!(state.usage_snapshot().await.logs.is_empty());
        }
    }

    #[tokio::test]
    async fn signed_share_cannot_discover_or_invoke_retired_gemini() {
        const SHARE: &str = "retired-gemini";
        let state = catalog_test_state(SHARE);
        configure_test_router(&state).await;
        configure_test_share_with_provider_type(
            &state,
            SHARE,
            AppKind::Gemini,
            ProviderType::GrokOAuth,
        )
        .await;
        assert!(state
            .provider_runtime_plan(AppKind::Gemini, "retired-gemini-provider")
            .await
            .is_none());
        let app = app_router(state);
        for (method, path) in [
            (Method::GET, "/v1beta/models"),
            (Method::GET, "/gemini/v1/models/demo"),
            (Method::GET, "/v1/models?app=gemini"),
            (Method::GET, "/v1/models?app=gemini&client_version=0.99.0"),
            (Method::POST, "/v1beta/models/demo:generateContent"),
            (
                Method::POST,
                "/gemini/v1beta/models/demo:streamGenerateContent",
            ),
            (Method::POST, "/v1/models/demo:countTokens"),
        ] {
            let req = router_ingress_request(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
                "retired-gemini-client",
                Some(SHARE),
            )
            .await;
            let response = app.clone().oneshot(req).await.unwrap();
            assert!(
                response.status().is_client_error(),
                "{path}: {}",
                response.status()
            );
        }
    }

    #[tokio::test]
    async fn ingress_tunnel_zstd_restores_signed_bytes_and_rejects_replay() {
        use crate::clients::router::ingress;
        let state = catalog_test_state("tunnel-encoding");
        configure_test_router(&state).await;
        let app = Router::new()
            .route(
                "/v1/messages",
                post(|req: Request| async move {
                    assert_eq!(req.headers()[header::CONTENT_LENGTH], "65536");
                    assert!(!req.headers().contains_key(tunnel_body::CAPABILITY));
                    let body = axum::body::to_bytes(req.into_body(), 65536).await.unwrap();
                    assert!(body.iter().all(|&b| b == 42));
                    StatusCode::OK
                }),
            )
            .layer(axum::middleware::from_fn_with_state(
                state,
                verify_router_ingress,
            ));
        let request = |id: &'static str, value: u8| async move {
            let mut req = router_ingress_request_with_version_at(
                Request::builder()
                    .method(Method::POST)
                    .uri("/v1/messages?beta=true")
                    .header(tunnel_body::CAPABILITY, "fake")
                    .body(Body::from(vec![42; 65536]))
                    .unwrap(),
                id,
                Some("share-zstd"),
                ingress::SIGNATURE_VERSION_V2,
                chrono::Utc::now().timestamp_millis(),
            )
            .await;
            let raw = URL_SAFE_NO_PAD
                .decode(req.headers()[ingress::INGRESS_CONTEXT_HEADER].as_bytes())
                .unwrap();
            let mut ctx: ingress::IngressContext = serde_json::from_slice(&raw).unwrap();
            ctx.tunnel_zstd_bytes = Some(65536);
            let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&ctx).unwrap());
            let mut mac = Hmac::<Sha256>::new_from_slice(TEST_CONTROL_SECRET.as_bytes()).unwrap();
            mac.update(
                format!(
                    "tokenswitch-router-ingress-v2\n{}\n{encoded}",
                    ingress::PROTOCOL_EPOCH
                )
                .as_bytes(),
            );
            req.headers_mut()
                .insert(ingress::INGRESS_CONTEXT_HEADER, encoded.parse().unwrap());
            req.headers_mut().insert(
                ingress::INGRESS_SIGNATURE_HEADER,
                URL_SAFE_NO_PAD
                    .encode(mac.finalize().into_bytes())
                    .parse()
                    .unwrap(),
            );
            let frame = zstd::bulk::compress(&vec![value; 65536], 1).unwrap();
            req.headers_mut()
                .insert(header::CONTENT_LENGTH, frame.len().into());
            *req.body_mut() = Body::from(frame);
            req
        };
        let ok = app
            .clone()
            .oneshot(request("valid", 42).await)
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        assert!(!ok.headers().contains_key(tunnel_body::CAPABILITY));
        for (id, byte, reason) in [
            ("valid", 42, "replayed_request_id"),
            ("modified", 43, "body_digest_mismatch"),
        ] {
            let resp = app.clone().oneshot(request(id, byte).await).await.unwrap();
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(
                resp.headers()[ingress::INTERNAL_INGRESS_ERROR_HEADER],
                reason
            );
        }
    }

    #[tokio::test]
    async fn ingress_v2_rejects_request_binding_tampering_and_replay() {
        let state = catalog_test_state("ingress-v2-binding");
        configure_test_router(&state).await;
        let app = app_router(state);

        let mut method_tampered = router_ingress_request(
            Request::builder()
                .method(Method::GET)
                .uri("/web-api/auth/methods")
                .body(Body::empty())
                .unwrap(),
            "method-tamper",
            None,
        )
        .await;
        *method_tampered.method_mut() = Method::POST;

        let mut path_tampered = router_ingress_request(
            Request::builder()
                .method(Method::GET)
                .uri("/web-api/auth/methods?source=signed")
                .body(Body::empty())
                .unwrap(),
            "path-tamper",
            None,
        )
        .await;
        *path_tampered.uri_mut() = "/web-api/auth/methods?source=changed".parse().unwrap();

        let mut body_tampered = router_ingress_request(
            Request::builder()
                .method(Method::POST)
                .uri("/web-api/auth/methods")
                .body(Body::from("signed"))
                .unwrap(),
            "body-tamper",
            None,
        )
        .await;
        *body_tampered.body_mut() = Body::from("changed");

        for (request, expected_code) in [
            (method_tampered, "method_mismatch"),
            (path_tampered, "path_mismatch"),
            (body_tampered, "body_digest_mismatch"),
        ] {
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert_eq!(
                response
                    .headers()
                    .get(crate::clients::router::ingress::INTERNAL_INGRESS_ERROR_HEADER)
                    .and_then(|value| value.to_str().ok()),
                Some(expected_code)
            );
        }

        let replay_request_id = "fixed-replay-request-id";
        let first = router_ingress_request_with_version_at(
            Request::builder()
                .method(Method::GET)
                .uri("/web-api/auth/methods")
                .body(Body::empty())
                .unwrap(),
            replay_request_id,
            None,
            crate::clients::router::ingress::SIGNATURE_VERSION_V2,
            chrono::Utc::now().timestamp_millis(),
        )
        .await;
        let second = router_ingress_request_with_version_at(
            Request::builder()
                .method(Method::GET)
                .uri("/web-api/auth/methods")
                .body(Body::empty())
                .unwrap(),
            replay_request_id,
            None,
            crate::clients::router::ingress::SIGNATURE_VERSION_V2,
            chrono::Utc::now().timestamp_millis(),
        )
        .await;

        let first = app.clone().oneshot(first).await.unwrap();
        assert_ne!(first.status(), StatusCode::UNAUTHORIZED);
        let replay = app.oneshot(second).await.unwrap();
        assert_eq!(replay.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            replay
                .headers()
                .get(crate::clients::router::ingress::INTERNAL_INGRESS_ERROR_HEADER)
                .and_then(|value| value.to_str().ok()),
            Some("replayed_request_id")
        );
    }

    #[test]
    fn normal_ingress_responses_cannot_spoof_internal_diagnostics() {
        let mut response = StatusCode::UNAUTHORIZED.into_response();
        response.headers_mut().insert(
            crate::clients::router::ingress::INTERNAL_INGRESS_ERROR_HEADER,
            HeaderValue::from_static("expired"),
        );
        response.headers_mut().insert(
            crate::clients::router::ingress::INTERNAL_INGRESS_AGE_MS_HEADER,
            HeaderValue::from_static("31000"),
        );
        response
            .headers_mut()
            .insert("x-application-header", HeaderValue::from_static("kept"));

        response.headers_mut().insert(
            proxy::policy::HEADER,
            HeaderValue::from_static("cyber_policy"),
        );
        let internal = [
            crate::state::ClaudeLimitSignal::HEADER,
            "x-tokenswitch-internal-market-load",
            "x-tokenswitch-internal-market-error",
        ];
        for name in internal {
            response
                .headers_mut()
                .append(name, HeaderValue::from_static("spoofed"));
            response
                .headers_mut()
                .append(name, HeaderValue::from_static("duplicated"));
        }
        strip_internal_ingress_response_headers(&mut response);
        for name in internal {
            assert!(!response.headers().contains_key(name));
        }

        assert!(!response.headers().contains_key(proxy::policy::HEADER));
        assert!(response
            .headers()
            .get(crate::clients::router::ingress::INTERNAL_INGRESS_ERROR_HEADER)
            .is_none());
        assert_eq!(
            response.headers().get("x-application-header"),
            Some(&HeaderValue::from_static("kept"))
        );
    }

    fn grok_provider(id: &str) -> StoredProvider {
        StoredProvider {
            app: AppKind::Codex,
            provider: Provider {
                id: id.to_string(),
                name: id.to_string(),
                settings_config: json!({}),
                category: None,
                meta: None,
                extra: Default::default(),
            },
            provider_type: ProviderType::GrokOAuth,
            provider_type_id: ProviderType::GrokOAuth.as_str().to_string(),
            resource: Default::default(),
        }
    }

    #[test]
    fn untargeted_model_catalog_does_not_select_an_arbitrary_grok_account() {
        let providers = ProviderStore {
            providers: vec![grok_provider("grok-first"), grok_provider("grok-second")],
            ..Default::default()
        };

        assert!(resolve_grok_catalog_provider(&providers, None, None).is_none());
    }

    #[test]
    fn model_catalog_requires_an_explicit_route_or_share_binding() {
        let providers = ProviderStore {
            providers: vec![grok_provider("grok-first"), grok_provider("grok-current")],
            ..Default::default()
        };
        let explicit = resolve_grok_catalog_provider(&providers, None, Some("grok-first")).unwrap();
        assert_eq!(explicit.provider.id, "grok-first");

        assert!(resolve_grok_catalog_provider(&providers, Some(AppKind::Codex), None).is_none());
    }

    #[test]
    fn provider_id_without_app_must_identify_one_grok_provider() {
        let mut claude = grok_provider("shared-id");
        claude.app = AppKind::Claude;
        let providers = ProviderStore {
            providers: vec![grok_provider("shared-id"), claude],
            ..Default::default()
        };

        assert!(resolve_grok_catalog_provider(&providers, None, Some("shared-id")).is_none());
        assert_eq!(
            resolve_grok_catalog_provider(&providers, Some(AppKind::Codex), Some("shared-id"),)
                .unwrap()
                .app,
            AppKind::Codex,
        );
    }

    #[tokio::test]
    async fn media_routes_override_the_default_body_limit_but_remain_bounded() {
        let state = catalog_test_state("media-body-limit");
        configure_test_router(&state).await;
        let app = app_router(state);

        let above_default = router_ingress_request(
            axum::http::Request::builder()
                .method(Method::POST)
                .uri("/v1/images/edits")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(vec![b' '; 2 * 1024 * 1024 + 1]))
                .unwrap(),
            "media-above-default",
            Some("share-media"),
        )
        .await;
        let accepted_by_extractor = app.clone().oneshot(above_default).await.unwrap();
        assert_ne!(
            accepted_by_extractor.status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );

        let codex_envelope = router_ingress_request(
            axum::http::Request::builder()
                .method(Method::POST)
                .uri("/v1/images/edits")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(vec![
                    b' ';
                    proxy::MEDIA_REQUEST_BODY_LIMIT_BYTES + 1
                ]))
                .unwrap(),
            "media-codex-envelope",
            Some("share-media"),
        )
        .await;
        let accepted_codex_envelope = app.clone().oneshot(codex_envelope).await.unwrap();
        assert_ne!(
            accepted_codex_envelope.status(),
            StatusCode::PAYLOAD_TOO_LARGE
        );

        let above_images_envelope = router_ingress_request(
            axum::http::Request::builder()
                .method(Method::POST)
                .uri("/v1/images/edits")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(vec![
                    b' ';
                    proxy::CODEX_IMAGES_REQUEST_BODY_LIMIT_BYTES
                        + 1
                ]))
                .unwrap(),
            "media-above-images-envelope",
            Some("share-media"),
        )
        .await;
        let rejected = app.oneshot(above_images_envelope).await.unwrap();
        assert_eq!(rejected.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[test]
    fn router_declared_body_limit_ignores_absent_and_malformed_headers() {
        let name = axum::http::HeaderName::from_static(
            crate::clients::router::ingress::INGRESS_BODY_LIMIT_HEADER,
        );
        assert_eq!(router_declared_body_limit(&HeaderMap::new()), None);
        for raw in ["", "   ", "abc", "0", "-1", "1.5", "12mb"] {
            let mut headers = HeaderMap::new();
            headers.insert(name.clone(), raw.parse().unwrap());
            assert_eq!(router_declared_body_limit(&headers), None, "{raw:?}");
        }

        let mut headers = HeaderMap::new();
        headers.insert(name, " 10485760 ".parse().unwrap());
        assert_eq!(router_declared_body_limit(&headers), Some(10 * 1024 * 1024));
    }

    #[test]
    fn effective_ingress_body_limit_is_the_minimum_of_local_and_declared() {
        let limits = crate::domain::settings::config::RequestBodyLimits {
            default_bytes: 16 * 1024 * 1024,
            media_bytes: 64 * 1024 * 1024,
            image_bytes: 48 * 1024 * 1024,
            memory_budget_bytes: 256 * 1024 * 1024,
        };

        // Router 声明更低 → 跟随 Router。
        assert_eq!(
            resolve_router_ingress_body_limit(&limits, "/v1/responses", Some(4 * 1024 * 1024)),
            4 * 1024 * 1024
        );
        // Router 声明更高 → 被本地上限封顶，卖家仍握有天花板。
        assert_eq!(
            resolve_router_ingress_body_limit(&limits, "/v1/responses", Some(512 * 1024 * 1024)),
            16 * 1024 * 1024
        );
        // 按档位取本地上限。
        assert_eq!(
            resolve_router_ingress_body_limit(
                &limits,
                "/v1/videos/generations",
                Some(512 * 1024 * 1024)
            ),
            64 * 1024 * 1024
        );
        assert_eq!(
            resolve_router_ingress_body_limit(&limits, "/v1/images/edits", Some(512 * 1024 * 1024)),
            48 * 1024 * 1024
        );
        // 旧版 Router 未声明 → 历史硬编码档位，行为不变。
        assert_eq!(
            resolve_router_ingress_body_limit(&limits, "/v1/responses", None),
            proxy::LEGACY_REQUEST_BODY_LIMIT_BYTES
        );
        assert_eq!(
            resolve_router_ingress_body_limit(&limits, "/v1/videos/generations", None),
            proxy::MEDIA_REQUEST_BODY_LIMIT_BYTES
        );
        assert_eq!(
            resolve_router_ingress_body_limit(&limits, "/v1/images/generations", None),
            proxy::CODEX_IMAGES_REQUEST_BODY_LIMIT_BYTES
        );
    }

    #[tokio::test]
    async fn router_declared_body_limit_replaces_the_legacy_ingress_ceiling() {
        let state = catalog_test_state("declared-body-limit");
        configure_test_router(&state).await;
        let app = app_router(state);
        let declared = 4 * 1024 * 1024;
        let header_name = axum::http::HeaderName::from_static(
            crate::clients::router::ingress::INGRESS_BODY_LIMIT_HEADER,
        );

        // 声明值高于历史 2 MiB 兜底：本地默认档是 Router 的最大档位，
        // 因此 min() 落在声明值上，请求不再被 ingress 闸门拒绝。
        let mut within = router_ingress_request(
            axum::http::Request::builder()
                .method(Method::POST)
                .uri("/v1/responses")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(vec![b' '; declared - 1]))
                .unwrap(),
            "declared-within",
            Some("share-declared"),
        )
        .await;
        within
            .headers_mut()
            .insert(header_name.clone(), declared.to_string().parse().unwrap());
        let accepted = app.clone().oneshot(within).await.unwrap();
        assert_ne!(accepted.status(), StatusCode::PAYLOAD_TOO_LARGE);

        // 超过声明值 → 在占用 Share 并发之前就 413。
        let mut oversized = router_ingress_request(
            axum::http::Request::builder()
                .method(Method::POST)
                .uri("/v1/responses")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(vec![b' '; declared + 1]))
                .unwrap(),
            "declared-oversized",
            Some("share-declared"),
        )
        .await;
        oversized
            .headers_mut()
            .insert(header_name, declared.to_string().parse().unwrap());
        let rejected = app.clone().oneshot(oversized).await.unwrap();
        assert_eq!(rejected.status(), StatusCode::PAYLOAD_TOO_LARGE);

        // 同样大小、但 Router 未声明（旧版 Router）→ 沿用 2 MiB 兜底，仍然 413。
        let legacy = router_ingress_request(
            axum::http::Request::builder()
                .method(Method::POST)
                .uri("/v1/responses")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(vec![
                    b' ';
                    proxy::LEGACY_REQUEST_BODY_LIMIT_BYTES + 1
                ]))
                .unwrap(),
            "declared-legacy",
            Some("share-declared"),
        )
        .await;
        let rejected_legacy = app.oneshot(legacy).await.unwrap();
        assert_eq!(rejected_legacy.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn ephemeral_image_capability_url_supports_get_head_and_rejects_invalid_tokens() {
        let state = catalog_test_state("ephemeral-image-download");
        configure_test_router(&state).await;
        configure_test_share(&state, "share-image", AppKind::Codex).await;
        let image = Bytes::from_static(b"\x89PNG\r\n\x1a\nfixture");
        let handle = state
            .store_image_capability(image.clone(), "image/png".to_string())
            .await
            .unwrap();
        let path = format!("/v1/images/files/{}", handle.token);
        let app = app_router(state);

        for method in [Method::GET, Method::HEAD] {
            let unsigned = app
                .clone()
                .oneshot(
                    axum::http::Request::builder()
                        .method(method.clone())
                        .uri(&path)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(unsigned.status(), StatusCode::UNAUTHORIZED);

            let client_ingress = app
                .clone()
                .oneshot(
                    router_ingress_request(
                        axum::http::Request::builder()
                            .method(method.clone())
                            .uri(&path)
                            .body(Body::empty())
                            .unwrap(),
                        &format!("image-client-{}", method.as_str().to_ascii_lowercase()),
                        None,
                    )
                    .await,
                )
                .await
                .unwrap();
            assert_eq!(client_ingress.status(), StatusCode::FORBIDDEN);
        }

        let get_response = app
            .clone()
            .oneshot(
                router_ingress_request(
                    axum::http::Request::builder()
                        .method(Method::GET)
                        .uri(&path)
                        .body(Body::empty())
                        .unwrap(),
                    "image-get",
                    Some("share-image"),
                )
                .await,
            )
            .await
            .unwrap();
        assert_eq!(get_response.status(), StatusCode::OK);
        assert_eq!(get_response.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(
            get_response.headers()[header::CACHE_CONTROL],
            "private, no-store, max-age=0"
        );
        assert_eq!(get_response.headers()["x-content-type-options"], "nosniff");
        let body = axum::body::to_bytes(get_response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(body, image);

        let head_response = app
            .clone()
            .oneshot(
                router_ingress_request(
                    axum::http::Request::builder()
                        .method(Method::HEAD)
                        .uri(&path)
                        .body(Body::empty())
                        .unwrap(),
                    "image-head",
                    Some("share-image"),
                )
                .await,
            )
            .await
            .unwrap();
        assert_eq!(head_response.status(), StatusCode::OK);
        assert_eq!(head_response.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(head_response.headers()[header::CONTENT_LENGTH], "15");
        assert_eq!(
            head_response.headers()[header::CACHE_CONTROL],
            "private, no-store, max-age=0"
        );
        assert_eq!(head_response.headers()["x-content-type-options"], "nosniff");
        assert!(axum::body::to_bytes(head_response.into_body(), 1024)
            .await
            .unwrap()
            .is_empty());

        for invalid_path in [
            "/v1/images/files/not-a-token".to_string(),
            format!("/v1/images/files/{}", "0".repeat(64)),
        ] {
            let response = app
                .clone()
                .oneshot(
                    router_ingress_request(
                        axum::http::Request::builder()
                            .method(Method::GET)
                            .uri(invalid_path)
                            .body(Body::empty())
                            .unwrap(),
                        "image-invalid",
                        Some("share-image"),
                    )
                    .await,
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
    }

    #[tokio::test]
    async fn inference_requires_signed_share_ingress_and_route_key_paths_are_gone() {
        let state = catalog_test_state("share-ingress-only");
        configure_test_router(&state).await;
        let app = app_router(state);

        let unsigned = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/v1/messages")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unsigned.status(), StatusCode::UNAUTHORIZED);

        let client_ingress = app
            .clone()
            .oneshot(
                router_ingress_request(
                    Request::builder()
                        .method(Method::POST)
                        .uri("/v1/messages")
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from("{}"))
                        .unwrap(),
                    "client-inference",
                    None,
                )
                .await,
            )
            .await
            .unwrap();
        assert_eq!(client_ingress.status(), StatusCode::FORBIDDEN);

        for (method, uri, body) in [
            (Method::GET, "/v1/models", Body::empty()),
            (Method::POST, "/v1/responses/input_tokens", Body::from("{}")),
            (Method::GET, "/v1beta/models", Body::empty()),
        ] {
            let response = app
                .clone()
                .oneshot(
                    router_ingress_request(
                        Request::builder()
                            .method(method)
                            .uri(uri)
                            .header(header::CONTENT_TYPE, "application/json")
                            .body(body)
                            .unwrap(),
                        &format!("missing-share-{uri}"),
                        Some("missing-share"),
                    )
                    .await,
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
        }

        let legacy_route = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/r/provider/v1/messages")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(legacy_route.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn auxiliary_inference_routes_reject_disabled_share_surfaces() {
        let state = catalog_test_state("disabled-share-surface");
        configure_test_router(&state).await;
        configure_test_share(&state, "share-disabled", AppKind::Codex).await;
        // Inject historical drift through the test-only replacement hook. A
        // production Provider commit correctly rejects disabling the last
        // enabled binding of an active Share; this route still has to fail
        // closed if such an invalid snapshot is loaded or observed.
        let mut providers = state.providers_snapshot().await;
        let provider = providers
            .providers
            .iter_mut()
            .find(|stored| {
                stored.app == AppKind::Codex && stored.provider.id == "share-disabled-provider"
            })
            .unwrap();
        provider
            .provider
            .extra
            .insert("bundleId".to_string(), json!("share-disabled-provider"));
        provider
            .provider
            .extra
            .insert("familyId".to_string(), json!("family.grok_oauth"));
        provider
            .provider
            .extra
            .insert("surfaceEnabled".to_string(), json!(false));
        providers
            .bundle_order
            .push("share-disabled-provider".to_string());
        state.replace_provider_store_for_test(providers).await;
        let app = app_router(state);

        let response = app
            .oneshot(
                router_ingress_request(
                    Request::builder()
                        .method(Method::GET)
                        .uri("/v1/models")
                        .body(Body::empty())
                        .unwrap(),
                    "disabled-share-surface",
                    Some("share-disabled"),
                )
                .await,
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn model_catalog_stops_before_upstream_when_refresh_enters_degraded_mode() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let token_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let model_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let token_requests_for_route = std::sync::Arc::clone(&token_requests);
        let model_requests_for_route = std::sync::Arc::clone(&model_requests);
        let upstream = Router::new()
            .route(
                "/token",
                post(move || {
                    let requests = std::sync::Arc::clone(&token_requests_for_route);
                    async move {
                        requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Json(json!({
                            "access_token": "rotated-model-access",
                            "refresh_token": "rotated-model-refresh",
                            "expires_in": 3_600
                        }))
                    }
                }),
            )
            .route(
                "/models",
                get(move || {
                    let requests = std::sync::Arc::clone(&model_requests_for_route);
                    async move {
                        requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Json(json!({"data": [{"id": "must-not-be-requested"}]}))
                    }
                }),
            );
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });

        let state = catalog_test_state("refresh-degraded");
        let token_url = format!("http://{address}/token");
        state
            .mutate_accounts_immediate(move |accounts| {
                accounts.upsert(
                    serde_json::from_value(json!({
                        "id": "grok-degraded-model-account",
                        "providerType": "grok_oauth",
                        "accessToken": "expiring-model-access",
                        "refreshToken": "unique-degraded-model-refresh",
                        "expiresAt": 1,
                        "profile": {
                            "verifiedGrokClaims": {"subject": "grok-degraded-model-subject"}
                        },
                        "raw": {"testOAuthTokenUrl": token_url}
                    }))
                    .unwrap(),
                );
            })
            .await
            .unwrap();
        let models_url = format!("http://{address}/models");
        state
            .mutate_providers_immediate(move |providers| {
                providers.upsert(
                    AppKind::Codex,
                    Provider {
                        id: "grok-degraded-model-provider".to_string(),
                        name: "Grok degraded model provider".to_string(),
                        settings_config: json!({"testGrokModelsUrl": models_url}),
                        category: None,
                        meta: Some(ProviderMeta {
                            provider_type: Some("grok_oauth".to_string()),
                            auth_binding: Some(AuthBinding {
                                source: Some("account_store".to_string()),
                                auth_provider: Some("grok_oauth".to_string()),
                                account_id: Some("grok-degraded-model-account".to_string()),
                                auth_identity_generation: Some(1),
                            }),
                            ..Default::default()
                        }),
                        extra: Default::default(),
                    },
                );
            })
            .await
            .unwrap();
        state.inject_account_refresh_persist_failures(1);

        let error = proxy_models_for_selection(
            &state,
            Some(AppKind::Codex),
            Some("grok-degraded-model-provider"),
        )
        .await
        .unwrap_err();

        assert_eq!(error.status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(state.credential_persistence_degraded());
        assert_eq!(token_requests.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(model_requests.load(std::sync::atomic::Ordering::SeqCst), 0);
        server.abort();
    }

    #[tokio::test]
    async fn model_catalog_stops_before_models_when_token_refresh_fails() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let token_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let model_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let token_requests_for_route = std::sync::Arc::clone(&token_requests);
        let model_requests_for_route = std::sync::Arc::clone(&model_requests);
        let upstream = Router::new()
            .route(
                "/token",
                post(move || {
                    let requests = std::sync::Arc::clone(&token_requests_for_route);
                    async move {
                        requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error": "invalid_grant"})),
                        )
                    }
                }),
            )
            .route(
                "/models",
                get(move || {
                    let requests = std::sync::Arc::clone(&model_requests_for_route);
                    async move {
                        requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Json(json!({"data": [{"id": "must-not-be-requested"}]}))
                    }
                }),
            );
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });

        let state = catalog_test_state("refresh-rejected");
        let token_url = format!("http://{address}/token");
        state
            .mutate_accounts_immediate(move |accounts| {
                accounts.upsert(
                    serde_json::from_value(json!({
                        "id": "grok-refresh-rejected-account",
                        "providerType": "grok_oauth",
                        "accessToken": "stale-model-access",
                        "refreshToken": "rejected-model-refresh",
                        "expiresAt": 1,
                        "profile": {
                            "verifiedGrokClaims": {"subject": "grok-refresh-rejected-subject"}
                        },
                        "raw": {"testOAuthTokenUrl": token_url}
                    }))
                    .unwrap(),
                );
            })
            .await
            .unwrap();
        let models_url = format!("http://{address}/models");
        state
            .mutate_providers_immediate(move |providers| {
                providers.upsert(
                    AppKind::Codex,
                    Provider {
                        id: "grok-refresh-rejected-provider".to_string(),
                        name: "Grok refresh rejected provider".to_string(),
                        settings_config: json!({"testGrokModelsUrl": models_url}),
                        category: None,
                        meta: Some(ProviderMeta {
                            provider_type: Some("grok_oauth".to_string()),
                            auth_binding: Some(AuthBinding {
                                source: Some("account_store".to_string()),
                                auth_provider: Some("grok_oauth".to_string()),
                                account_id: Some("grok-refresh-rejected-account".to_string()),
                                auth_identity_generation: Some(1),
                            }),
                            ..Default::default()
                        }),
                        extra: Default::default(),
                    },
                );
            })
            .await
            .unwrap();

        let error = proxy_models_for_selection(
            &state,
            Some(AppKind::Codex),
            Some("grok-refresh-rejected-provider"),
        )
        .await
        .unwrap_err();

        assert!(matches!(
            error.status,
            StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED
        ));
        assert!(!state.credential_persistence_degraded());
        assert_eq!(token_requests.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(model_requests.load(std::sync::atomic::Ordering::SeqCst), 0);
        server.abort();
    }

    #[tokio::test]
    async fn model_catalog_rejects_unbound_or_stale_binding_without_upstream_requests() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let token_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let model_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let token_requests_for_route = std::sync::Arc::clone(&token_requests);
        let model_requests_for_route = std::sync::Arc::clone(&model_requests);
        let upstream = Router::new()
            .route(
                "/token",
                post(move || {
                    let requests = std::sync::Arc::clone(&token_requests_for_route);
                    async move {
                        requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Json(json!({"access_token": "must-not-be-requested"}))
                    }
                }),
            )
            .route(
                "/models",
                get(move || {
                    let requests = std::sync::Arc::clone(&model_requests_for_route);
                    async move {
                        requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Json(json!({"data": [{"id": "must-not-be-requested"}]}))
                    }
                }),
            );
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });

        let state = catalog_test_state("invalid-managed-binding");
        let token_url = format!("http://{address}/token");
        state
            .mutate_accounts_immediate(move |accounts| {
                accounts.upsert(
                    serde_json::from_value(json!({
                        "id": "grok-invalid-binding-account",
                        "providerType": "grok_oauth",
                        "accessToken": "expiring-invalid-binding-access",
                        "refreshToken": "invalid-binding-refresh",
                        "expiresAt": 1,
                        "profile": {
                            "verifiedGrokClaims": {"subject": "invalid-binding-subject"}
                        },
                        "raw": {"testOAuthTokenUrl": token_url}
                    }))
                    .unwrap(),
                );
            })
            .await
            .unwrap();
        let models_url = format!("http://{address}/models");
        state
            .mutate_providers_immediate(move |providers| {
                for (id, auth_binding) in [
                    ("grok-unbound-model-provider", None),
                    (
                        "grok-stale-model-provider",
                        Some(AuthBinding {
                            source: Some("account_store".to_string()),
                            auth_provider: Some("grok_oauth".to_string()),
                            account_id: Some("grok-invalid-binding-account".to_string()),
                            auth_identity_generation: Some(2),
                        }),
                    ),
                ] {
                    providers.upsert(
                        AppKind::Codex,
                        Provider {
                            id: id.to_string(),
                            name: id.to_string(),
                            settings_config: json!({"testGrokModelsUrl": models_url}),
                            category: None,
                            meta: Some(ProviderMeta {
                                provider_type: Some("grok_oauth".to_string()),
                                auth_binding,
                                ..Default::default()
                            }),
                            extra: Default::default(),
                        },
                    );
                }
            })
            .await
            .unwrap();

        for provider_id in ["grok-unbound-model-provider", "grok-stale-model-provider"] {
            let error = proxy_models_for_selection(&state, Some(AppKind::Codex), Some(provider_id))
                .await
                .unwrap_err();
            assert!(matches!(
                error.status,
                StatusCode::BAD_REQUEST | StatusCode::CONFLICT
            ));
        }

        assert_eq!(token_requests.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(model_requests.load(std::sync::atomic::Ordering::SeqCst), 0);
        server.abort();
    }

    #[tokio::test]
    async fn model_catalog_uses_only_the_runtime_bound_account() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let observed_authorization = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let observed_for_route = std::sync::Arc::clone(&observed_authorization);
        let upstream = Router::new().route(
            "/models",
            get(move |headers: HeaderMap| {
                let observed = std::sync::Arc::clone(&observed_for_route);
                async move {
                    *observed.lock().unwrap() = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    Json(json!({"data": [{"id": "grok-runtime-bound", "context_window": 12000, "reasoning_efforts": ["high"]}, {"id": "cursor-composer-fast"}, {"id":"composer-2.5"}, {"id":"cursor-agent"}]}))
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });

        let state = catalog_test_state("runtime-bound-account");
        state
            .mutate_accounts_immediate(|accounts| {
                for (id, access_token) in [
                    ("grok-model-distractor", "distractor-access"),
                    ("grok-model-bound", "runtime-bound-access"),
                ] {
                    accounts.upsert(
                        serde_json::from_value(json!({
                            "id": id,
                            "providerType": "grok_oauth",
                            "accessToken": access_token,
                            "expiresAt": i64::MAX / 2,
                            "profile": {
                                "verifiedGrokClaims": {"subject": format!("{id}-subject")}
                            }
                        }))
                        .unwrap(),
                    );
                }
            })
            .await
            .unwrap();
        let models_url = format!("http://{address}/models");
        state
            .mutate_providers_immediate(move |providers| {
                let mut passthrough = providers.upsert(
                    AppKind::Codex,
                    Provider {
                        id: "grok-runtime-bound-provider".to_string(),
                        name: "Grok runtime-bound provider".to_string(),
                        settings_config: json!({"testGrokModelsUrl": models_url, "modelMapping":{"mode":"single","upstreamModel":"grok-runtime-bound"}}),
                        category: None,
                        meta: Some(ProviderMeta {
                            provider_type: Some("grok_oauth".to_string()),
                            auth_binding: Some(AuthBinding {
                                source: Some("account_store".to_string()),
                                auth_provider: Some("grok_oauth".to_string()),
                                account_id: Some("grok-model-bound".to_string()),
                                auth_identity_generation: Some(1),
                            }),
                            ..Default::default()
                        }),
                        extra: Default::default(),
                    },
                );
                passthrough.provider.id = "grok-passthrough-provider".into();
                passthrough.provider.settings_config["modelMapping"] = json!({"mode":"passthrough"});
                let profile = crate::domain::providers::registry::profile_by_id("codex.grok_oauth").unwrap();
                passthrough.resource.profile_id = Some(profile.profile_id.clone());
                passthrough.resource.profile_schema_revision = Some(profile.profile_schema_revision);
                providers.upsert_with_resource(AppKind::Codex, passthrough.provider, passthrough.resource);
            })
            .await
            .unwrap();

        let response = proxy_models_for_selection(
            &state,
            Some(AppKind::Codex),
            Some("grok-runtime-bound-provider"),
        )
        .await
        .unwrap()
        .0;

        assert_eq!(response.source.as_deref(), Some("upstream"));
        assert_eq!(response.data.len(), 1);
        assert_eq!(response.data[0].id, "grok-runtime-bound");
        assert_eq!(response.data[0].context_window, Some(12000));
        assert_eq!(
            response.data[0].reasoning_efforts.as_ref().unwrap(),
            &["high"]
        );
        assert_eq!(
            observed_authorization.lock().unwrap().as_str(),
            "Bearer runtime-bound-access"
        );
        let passthrough = proxy_models_for_selection(
            &state,
            Some(AppKind::Codex),
            Some("grok-passthrough-provider"),
        )
        .await
        .unwrap()
        .0;
        let ids = passthrough
            .data
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(ids, ["grok-composer-2.5-fast", "grok-runtime-bound"]);
        server.abort();
    }

    #[tokio::test]
    async fn kiro_share_catalog_replaces_static_fallback_without_account_union() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let observed_authorization = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let observed_for_route = std::sync::Arc::clone(&observed_authorization);
        let upstream = Router::new().route(
            "/models",
            get(move |headers: HeaderMap| {
                let observed = std::sync::Arc::clone(&observed_for_route);
                async move {
                    *observed.lock().unwrap() = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    Json(json!({"models": [{"modelId":"kiro-runtime-only","supportedInputTypes":["TEXT","IMAGE"],"tokenLimits":{"maxInputTokens":200000,"maxOutputTokens":64000}},{"modelId":"minimal"}]}))
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });

        let state = catalog_test_state("kiro-runtime-bound-account");
        state
            .mutate_accounts_immediate(|accounts| {
                for (id, access_token) in [
                    ("kiro-model-distractor", "kiro-distractor-access"),
                    ("kiro-model-bound", "kiro-runtime-bound-access"),
                ] {
                    accounts.upsert(
                        serde_json::from_value(json!({
                            "id": id,
                            "providerType": "kiro_oauth",
                            "accessToken": access_token,
                            "expiresAt": i64::MAX / 2,
                            "profile": {
                                "profileArn": "arn:aws:codewhisperer:us-east-1:123456789012:profile/test",
                                "apiRegion": "us-east-1",
                                "machineId": id,
                                "authMethod": "social"
                            }
                        }))
                        .unwrap(),
                    );
                }
            })
            .await
            .unwrap();
        let models_url = format!("http://{address}/models");
        state
            .mutate_providers_immediate(move |providers| {
                providers.upsert(
                    AppKind::Codex,
                    Provider {
                        id: "kiro-runtime-bound-provider".to_string(),
                        name: "Kiro runtime-bound provider".to_string(),
                        settings_config: json!({"testKiroModelsUrl": models_url}),
                        category: None,
                        meta: Some(ProviderMeta {
                            provider_type: Some("kiro_oauth".to_string()),
                            auth_binding: Some(AuthBinding {
                                source: Some("account_store".to_string()),
                                auth_provider: Some("kiro_oauth".to_string()),
                                account_id: Some("kiro-model-bound".to_string()),
                                auth_identity_generation: Some(1),
                            }),
                            ..Default::default()
                        }),
                        extra: Default::default(),
                    },
                );
            })
            .await
            .unwrap();

        let response = proxy_models_for_selection(
            &state,
            Some(AppKind::Codex),
            Some("kiro-runtime-bound-provider"),
        )
        .await
        .unwrap()
        .0;

        assert_eq!(
            response.source.as_deref(),
            Some("kiro_list_available_models")
        );
        assert_eq!(
            response
                .data
                .iter()
                .map(|model| model.id.as_str())
                .collect::<Vec<_>>(),
            ["kiro-runtime-only", "minimal"]
        );
        assert_eq!(response.data[0].context_window, Some(200_000));
        assert_eq!(response.data[0].max_output_tokens, Some(64_000));
        assert_eq!(
            response.data[0].input_modalities.as_ref().unwrap(),
            &["image", "text"]
        );
        assert_eq!(response.data[1].context_window, None);
        assert_eq!(response.data[1].max_output_tokens, None);
        assert_eq!(response.data[1].input_modalities, None);
        assert_eq!(
            observed_authorization.lock().unwrap().as_str(),
            "Bearer kiro-runtime-bound-access"
        );
        server.abort();
    }

    #[tokio::test]
    async fn kiro_share_catalog_hides_static_models_while_idc_profile_is_unresolved() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let model_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let requests_for_route = std::sync::Arc::clone(&model_requests);
        let upstream = Router::new().route(
            "/models",
            get(move || {
                let requests = std::sync::Arc::clone(&requests_for_route);
                async move {
                    requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Json(json!({"models": [{"modelId": "must-not-be-requested"}]}))
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });

        let state = catalog_test_state("kiro-unresolved-idc-catalog");
        state
            .mutate_accounts_immediate(|accounts| {
                accounts.upsert(
                    serde_json::from_value(json!({
                        "id": "kiro-unresolved-idc-account",
                        "providerType": "kiro_oauth",
                        "accessToken": "rotated-but-unresolved-access",
                        "expiresAt": i64::MAX / 2,
                        "profile": {
                            "authMethod": "idc",
                            "authRegion": "eu-north-1",
                            "runtimeRegion": "eu-central-1",
                            "profileProvenance": "profile_resolution_required"
                        },
                        "raw": {
                            "authMethod": "idc",
                            "profileProvenance": "profile_resolution_required"
                        }
                    }))
                    .unwrap(),
                );
            })
            .await
            .unwrap();
        let models_url = format!("http://{address}/models");
        state
            .mutate_providers_immediate(move |providers| {
                providers.upsert(
                    AppKind::Codex,
                    Provider {
                        id: "kiro-unresolved-idc-provider".to_string(),
                        name: "Kiro unresolved IdC provider".to_string(),
                        settings_config: json!({
                            "testKiroModelsUrl": models_url,
                            "models": ["configured-model-must-be-hidden"]
                        }),
                        category: None,
                        meta: Some(ProviderMeta {
                            provider_type: Some("kiro_oauth".to_string()),
                            auth_binding: Some(AuthBinding {
                                source: Some("account_store".to_string()),
                                auth_provider: Some("kiro_oauth".to_string()),
                                account_id: Some("kiro-unresolved-idc-account".to_string()),
                                auth_identity_generation: Some(1),
                            }),
                            ..Default::default()
                        }),
                        extra: Default::default(),
                    },
                );
            })
            .await
            .unwrap();

        let response = proxy_models_for_selection(
            &state,
            Some(AppKind::Codex),
            Some("kiro-unresolved-idc-provider"),
        )
        .await
        .unwrap()
        .0;

        assert!(response.data.is_empty());
        assert_eq!(response.source.as_deref(), Some("kiro_identity_unresolved"));
        assert_eq!(response.stale, Some(false));
        assert_eq!(response.fetched_at_ms, None);
        assert_eq!(model_requests.load(std::sync::atomic::Ordering::SeqCst), 0);
        server.abort();
    }

    async fn configure_kimi_catalog_fixture(
        state: &ServerState,
        provider_id: &str,
        models_url: String,
        accounts: &[(&str, &str)],
        bound_account_id: &str,
        bound_refresh_token: Option<&str>,
        token_url: Option<String>,
    ) {
        let accounts = accounts
            .iter()
            .map(|(id, access_token)| ((*id).to_string(), (*access_token).to_string()))
            .collect::<Vec<_>>();
        let bound_account_id_for_store = bound_account_id.to_string();
        let bound_refresh_token = bound_refresh_token.map(str::to_string);
        state
            .mutate_accounts_immediate(move |store| {
                for (id, access_token) in accounts {
                    let is_bound = id == bound_account_id_for_store;
                    store.upsert(
                        serde_json::from_value(json!({
                            "id": id,
                            "providerType": "kimi_code",
                            "accessToken": access_token,
                            "refreshToken": is_bound.then(|| bound_refresh_token.clone()).flatten(),
                            "expiresAt": i64::MAX / 2,
                            "profile": {
                                "userId": "kimi-catalog-user",
                                "kimiDevice": {
                                    "deviceId": if is_bound { "bound-kimi-device" } else { "distractor-kimi-device" },
                                    "deviceName": "fixture",
                                    "deviceModel": "fixture-model",
                                    "osVersion": "fixture-os"
                                }
                            },
                            "raw": is_bound.then(|| token_url.as_ref().map(|url| json!({"testOAuthTokenUrl": url}))).flatten()
                        }))
                        .unwrap(),
                    );
                }
            })
            .await
            .unwrap();
        let provider_id_for_store = provider_id.to_string();
        let bound_account_id = bound_account_id.to_string();
        state
            .mutate_providers_immediate(move |providers| {
                providers.upsert_with_resource(
                    AppKind::Codex,
                    Provider {
                        id: provider_id_for_store.clone(),
                        name: "Kimi catalog fixture".to_string(),
                        settings_config: json!({
                            "testKimiModelsUrl": models_url,
                            "modelMapping":{"mode":"passthrough"},
                            "models": ["configured-model-must-not-survive"],
                            "modelCatalog": [{"id": "configured-catalog-must-not-survive"}]
                        }),
                        category: None,
                        meta: Some(ProviderMeta {
                            provider_type: Some("kimi_code".to_string()),
                            auth_binding: Some(AuthBinding {
                                source: Some("account_store".to_string()),
                                auth_provider: Some("kimi_code".to_string()),
                                account_id: Some(bound_account_id),
                                auth_identity_generation: Some(1),
                            }),
                            ..Default::default()
                        }),
                        extra: Default::default(),
                    },
                    crate::domain::providers::store::ProviderResourceMetadata {
                        profile_id: Some(ProfileId::parse("codex.kimi_code").unwrap()),
                        profile_schema_revision: Some(1),
                        ..Default::default()
                    },
                );
            })
            .await
            .unwrap();
    }

    async fn seed_kimi_stale_catalog(
        state: &ServerState,
        provider_id: &str,
        account_id: &str,
        models: &[&str],
    ) -> crate::proxy::kimi_runtime::KimiModelCatalogScope {
        let (app, provider_revision, runtime_fingerprint) = {
            let providers = state.providers.read().await;
            let stored = providers
                .providers
                .iter()
                .find(|stored| stored.provider.id == provider_id)
                .unwrap();
            let plan = providers.runtime_plan(stored.app, provider_id).unwrap();
            (
                stored.app,
                stored.resource.revision,
                plan.runtime_fingerprint.clone(),
            )
        };
        let accounts = state.accounts_snapshot().await;
        let credential =
            crate::proxy::kimi_runtime::KimiCredentialScope::from_store(&accounts, account_id)
                .unwrap();
        let scope = crate::proxy::kimi_runtime::KimiModelCatalogScope::derive(
            app.as_str(),
            provider_id,
            provider_revision,
            &runtime_fingerprint,
            &credential,
        );
        let fetched_at_ms = (crate::infra::time::now_ms().min(i64::MAX as u128) as i64)
            .saturating_sub(crate::proxy::kimi_runtime::KIMI_MODEL_CATALOG_TTL_MS)
            .saturating_sub(1);
        state
            .kimi_model_catalogs
            .insert(
                scope.clone(),
                models.iter().map(|model| (*model).to_string()).collect(),
                fetched_at_ms,
            )
            .await;
        scope
    }

    fn qoder_test_site(
        rail: crate::domain::qoder::QoderCredentialRail,
    ) -> crate::domain::qoder::QoderSite {
        match rail {
            crate::domain::qoder::QoderCredentialRail::CnOauth => {
                crate::domain::qoder::QoderSite::Cn
            }
            _ => crate::domain::qoder::QoderSite::Global,
        }
    }

    async fn configure_qoder_catalog_fixture(
        state: &ServerState,
        provider_id: &str,
        origin: &str,
        rail: crate::domain::qoder::QoderCredentialRail,
        accounts: &[(&str, &str)],
        bound_account_id: &str,
    ) {
        let site = qoder_test_site(rail);
        let accounts = accounts
            .iter()
            .map(|(id, uid)| ((*id).to_string(), (*uid).to_string()))
            .collect::<Vec<_>>();
        let origin_for_store = origin.to_string();
        state
            .mutate_accounts_immediate(move |store| {
                for (index, (id, uid)) in accounts.into_iter().enumerate() {
                    let refresh_mode = match site {
                        crate::domain::qoder::QoderSite::Global => "cosy",
                        crate::domain::qoder::QoderSite::Cn => "qodercn20",
                    };
                    let machine_id = match site {
                        crate::domain::qoder::QoderSite::Global => {
                            format!("{:036x}", index + 1)
                        }
                        crate::domain::qoder::QoderSite::Cn => {
                            format!("00000000-0000-4000-8000-{:012x}", index + 1)
                        }
                    };
                    let pat = rail == crate::domain::qoder::QoderCredentialRail::PatJobToken;
                    store.upsert(
                        serde_json::from_value(json!({
                            "id": id,
                            "providerType": "qoder_cosy",
                            "accessToken": (!pat).then(|| format!("qoder-access-{uid}")),
                            "refreshToken": (!pat).then(|| format!("qoder-refresh-{uid}")),
                            "apiKey":pat.then(|| format!("pt-{uid}")),
                            "expiresAt": i64::MAX / 2,
                            "profile": {
                                "site": site.as_str(),
                                "credentialRail": rail.as_str(),
                                "refreshMode": refresh_mode,
                                "uid": uid,
                                "aid": format!("aid-{uid}"),
                                "name": "Qoder Catalog Fixture",
                                "userType": "personal_standard",
                                "machineId": machine_id,
                                "machineType": "5"
                            },
                            "raw": {
                                "qoderSecrets": {"machineToken": format!("machine-token-{uid}")},
                                "testQoderEndpoints": {
                                    "openapiBaseUrl": origin_for_store,
                                    "centerBaseUrl": origin_for_store,
                                    "gatewayBaseUrl": origin_for_store,
                                    "jobGatewayBaseUrl": origin_for_store
                                }
                            }
                        }))
                        .unwrap(),
                    );
                }
            })
            .await
            .unwrap();
        let provider_id = provider_id.to_string();
        let bound_account_id = bound_account_id.to_string();
        state
            .mutate_providers_immediate(move |providers| {
                providers.upsert(
                    AppKind::Codex,
                    Provider {
                        id: provider_id,
                        name: "Qoder catalog fixture".to_string(),
                        settings_config: json!({"models": ["configured-model-must-not-survive"]}),
                        category: None,
                        meta: Some(ProviderMeta {
                            provider_type: Some("qoder_cosy".to_string()),
                            auth_binding: Some(AuthBinding {
                                source: Some("account_store".to_string()),
                                auth_provider: Some("qoder_cosy".to_string()),
                                account_id: Some(bound_account_id),
                                auth_identity_generation: Some(1),
                            }),
                            ..Default::default()
                        }),
                        extra: Default::default(),
                    },
                );
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn kimi_catalog_uses_only_bound_account_and_admits_new_native_ids() {
        verify_kimi_share_catalog_and_generation(true).await;
    }

    #[tokio::test]
    async fn kimi_share_shadow_authority_rejects_generation_before_upstream() {
        verify_kimi_share_catalog_and_generation(false).await;
    }

    async fn verify_kimi_share_catalog_and_generation(committed: bool) {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let observed = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
        let observed_for_route = std::sync::Arc::clone(&observed);
        let upstream = Router::new().route(
            "/models",
            get(move |headers: HeaderMap| {
                let observed = std::sync::Arc::clone(&observed_for_route);
                async move {
                    let mut observations = observed.lock().unwrap();
                    observations.push((
                        headers
                            .get(header::AUTHORIZATION)
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_string(),
                        headers
                            .get("x-msh-device-id")
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_string(),
                    ));
                    if observations.len() > 1 {
                        return Json(json!({"data": []}));
                    }
                    Json(json!({
                        "data": [
                            {"id": "kimi-for-coding"},
                            {"id": "k3", "display_name": "Kimi K3", "protocol": "anthropic", "context_length":1048576,"supports_tool_use":true,
                             "think_efforts":{"valid_efforts":["low","high","max","future"],"default_effort":"high"},"modalities":{"input":["text","image","video"]}},
                            {"id": "future-unreviewed-model"}
                        ]
                    }))
                }
            }),
        );
        let generations = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let captured = generations.clone();
        let upstream = upstream.route(
            "/coding/v1/chat/completions",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let captured = captured.clone();
                async move {
                    assert_eq!(
                        headers.get(header::AUTHORIZATION).unwrap(),
                        "Bearer bound-token"
                    );
                    assert_eq!(headers.get("x-msh-device-id").unwrap(), "bound-kimi-device");
                    captured
                        .lock()
                        .unwrap()
                        .push(body["model"].as_str().unwrap().to_owned());
                    (
                        StatusCode::FORBIDDEN,
                        Json(json!({"error":{"message":"model access withdrawn"}})),
                    )
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });
        let state = catalog_test_state("kimi-bound-account");
        if committed {
            crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
        }
        assert_eq!(
            crate::repository::server_sqlite::is_committed(&state.config_dir).unwrap(),
            committed
        );
        configure_kimi_catalog_fixture(
            &state,
            "kimi-bound-provider",
            format!("http://{address}/models"),
            &[
                ("kimi-distractor", "distractor-token"),
                ("kimi-bound", "bound-token"),
            ],
            "kimi-bound",
            None,
            None,
        )
        .await;

        state
            .mutate_providers_immediate(move |providers| {
                let mut stored = providers
                    .providers
                    .iter()
                    .find(|p| p.provider.id == "kimi-bound-provider")
                    .unwrap()
                    .clone();
                stored.provider.settings_config["testRuntimeEndpoint"] =
                    json!(format!("http://{address}/coding/v1"));
                providers.upsert_with_resource(stored.app, stored.provider, stored.resource);
            })
            .await
            .unwrap();
        let plan = state
            .provider_runtime_plan(AppKind::Codex, "kimi-bound-provider")
            .await
            .unwrap();
        assert!(matches!(
            plan.model_policy,
            crate::domain::providers::runtime::RuntimeModelPolicy::Passthrough {
                request_filter: None
            }
        ));
        state
            .push_session(Session {
                token: "catalog-admin".into(),
            })
            .await;
        configure_test_router(&state).await;
        configure_test_share_binding(
            &state,
            "kimi-share",
            AppKind::Codex,
            "kimi-bound-provider".into(),
            ProviderType::KimiCode,
        )
        .await;
        let admin = admin_catalog(&state, "kimi-bound-provider", StatusCode::OK).await;
        assert_eq!(admin["source"], "coding_v1_models");
        assert_eq!(admin["stale"], false);
        assert_eq!(admin["models"].as_array().unwrap().len(), 3);
        assert_eq!(admin["models"][0]["id"], "future-unreviewed-model");
        assert_eq!(admin["models"][1]["upstreamModel"], "k3");
        assert_eq!(admin["models"][1]["displayName"], "Kimi K3");
        assert_eq!(admin["models"][1]["raw"]["protocol"], "anthropic");
        let share_request = || {
            Request::builder()
                .uri("/v1/models?app=codex")
                .body(Body::empty())
                .unwrap()
        };
        let response = request_json(
            &state,
            router_ingress_request(share_request(), "kimi-catalog", Some("kimi-share")).await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(response["fetchedAtMs"], admin["fetchedAtMs"]);
        assert_eq!(response["source"], "coding_v1_models");
        let menu = signed_catalog_get(&state, "kimi-share", SHARE_MENU_PATH, StatusCode::OK).await;
        assert!(menu_slugs(&menu).contains(&"kimi-k3"));
        assert!(menu_slugs(&menu).contains(&"future-unreviewed-model"));
        assert_eq!(
            menu["models"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["slug"] == "kimi-k3")
                .unwrap()["default_reasoning_level"],
            "max"
        );
        let public = response["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert!(public.contains(&"kimi-k3") && public.contains(&"sonnet"));
        let k3 = response["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == "kimi-k3")
            .unwrap();
        assert_eq!(k3["contextWindow"], 1048576);
        assert_eq!(k3["supportsTools"], true);
        assert_eq!(k3["upstreamDefaultReasoningEffort"], "high");
        assert_eq!(k3["defaultReasoningEffort"], "max");
        assert_eq!(k3["reasoningEfforts"], json!(["low", "high", "max"]));
        assert_eq!(k3["inputModalities"], json!(["text", "image"]));
        assert!(!public.contains(&"kimi-for-coding-highspeed"));
        assert!(public.contains(&"future-unreviewed-model"));
        assert!(!public.iter().any(|id| id.contains("configured")));
        assert_eq!(
            observed.lock().unwrap().as_slice(),
            &[("Bearer bound-token".into(), "bound-kimi-device".into())]
        );
        if committed {
            let request=Request::builder().method(Method::POST).uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE,"application/json")
                .body(Body::from(json!({"model":"future-unreviewed-model","messages":[{"role":"user","content":"hello"}],"stream":false}).to_string())).unwrap();
            let signed =
                router_ingress_request(request, "kimi-current-catalog", Some("kimi-share")).await;
            request_json(&state, signed, StatusCode::FORBIDDEN).await;
            assert_eq!(
                generations.lock().unwrap().as_slice(),
                &["future-unreviewed-model"]
            );
        }
        let revoked = admin_catalog(&state, "kimi-bound-provider", StatusCode::OK).await;
        assert_eq!(revoked["models"], json!([]));
        assert_eq!(revoked["source"], "coding_v1_models");
        let share = request_json(
            &state,
            router_ingress_request(share_request(), "kimi-empty", Some("kimi-share")).await,
            StatusCode::OK,
        )
        .await;
        assert_eq!(share["data"], json!([]));
        assert_eq!(share["fetchedAtMs"], revoked["fetchedAtMs"]);
        assert_eq!(observed.lock().unwrap().len(), 2);
        for model in ["future-unreviewed-model", "kimi-k3"] {
            let body = json!({"model":model,"messages":[{"role":"user","content":"hello"}],"stream":false});
            let request = Request::builder()
                .method(Method::POST)
                .uri("/v1/chat/completions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let signed =
                router_ingress_request(request, "kimi-after-catalog", Some("kimi-share")).await;
            request_json(&state, signed, StatusCode::FORBIDDEN).await;
        }
        let expected: &[&str] = if committed {
            &["future-unreviewed-model"]
        } else {
            &[]
        };
        assert_eq!(generations.lock().unwrap().as_slice(), expected);
        assert_eq!(observed.lock().unwrap().len(), 2);
        server.abort();
    }

    #[tokio::test]
    async fn kimi_admission_cannot_survive_catalog_withdrawal_and_restore() {
        use crate::proxy::kimi_runtime::{KimiCredentialScope, KimiModelCatalogScope};
        let state = catalog_test_state("kimi-admission");
        let provider = "kimi-prepared";
        configure_kimi_catalog_fixture(
            &state,
            provider,
            "http://127.0.0.1:1/models".into(),
            &[("account", "synthetic")],
            "account",
            None,
            None,
        )
        .await;
        let providers = state.providers_snapshot().await;
        let plan = providers.runtime_plan(AppKind::Codex, provider).unwrap();
        let accounts = state.accounts_snapshot().await;
        let credential = KimiCredentialScope::from_store(&accounts, "account").unwrap();
        let scope = KimiModelCatalogScope::for_plan(&plan, &credential);
        let now = crate::infra::time::now_ms() as i64;
        let insert = |models| state.kimi_model_catalogs.insert(scope.clone(), models, now);
        let old = insert(vec!["k3".into()]).await;
        let snapshot = old.weak_snapshot();
        assert!(state.kimi_catalog_snapshot_current(&plan, &snapshot).await);
        insert(vec![]).await;
        assert!(!state.kimi_catalog_snapshot_current(&plan, &snapshot).await);
        let restored = insert(vec!["k3".into()]).await;
        assert!(!state.kimi_catalog_snapshot_current(&plan, &snapshot).await);
        assert!(
            state
                .kimi_catalog_snapshot_current(&plan, &restored.weak_snapshot())
                .await
        );
    }

    #[tokio::test]
    async fn kimi_authoritative_empty_catalog_hides_every_static_alias() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let upstream = Router::new().route("/models", get(|| async { Json(json!({"data": []})) }));
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });
        let state = catalog_test_state("kimi-empty-catalog");
        configure_kimi_catalog_fixture(
            &state,
            "kimi-empty-provider",
            format!("http://{address}/models"),
            &[("kimi-empty-account", "empty-token")],
            "kimi-empty-account",
            None,
            None,
        )
        .await;

        let response =
            proxy_models_for_selection(&state, Some(AppKind::Codex), Some("kimi-empty-provider"))
                .await
                .unwrap()
                .0;
        assert!(response.data.is_empty());
        assert_eq!(response.source.as_deref(), Some("coding_v1_models"));
        assert_eq!(response.stale, Some(false));
        let account = state
            .find_account_for_provider(ProviderType::KimiCode, "kimi-empty-account")
            .await
            .unwrap();
        let projection =
            crate::domain::accounts::capability_evidence::account_capability_projections(
                &account,
                crate::infra::time::now_ms() as i64,
            )
            .pop()
            .unwrap();
        assert_eq!(
            projection.dimensions
                [crate::domain::accounts::capability_evidence::MODEL_CATALOG_DIMENSION]
                .state,
            crate::domain::accounts::capability_evidence::AccountCapabilityState::Supported
        );
        assert_eq!(
            projection.dimensions
                [crate::domain::accounts::capability_evidence::MODEL_ENTITLEMENT_DIMENSION]
                .state,
            crate::domain::accounts::capability_evidence::AccountCapabilityState::Unsupported
        );
        server.abort();
    }

    #[tokio::test]
    async fn kimi_catalog_401_refreshes_and_replays_only_the_bound_account_once() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let token_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let model_authorizations = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let token_requests_for_route = std::sync::Arc::clone(&token_requests);
        let model_authorizations_for_route = std::sync::Arc::clone(&model_authorizations);
        let refreshed_access = "e30.eyJ1c2VyX2lkIjoia2ltaS1jYXRhbG9nLXVzZXIifQ.rotated";
        let refreshed_access_for_route = refreshed_access.to_string();
        let upstream = Router::new()
            .route(
                "/token",
                post(move || {
                    let requests = std::sync::Arc::clone(&token_requests_for_route);
                    let access = refreshed_access_for_route.clone();
                    async move {
                        requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Json(json!({
                            "access_token": access,
                            "refresh_token": "rotated-kimi-refresh",
                            "expires_in": 3600,
                            "token_type": "Bearer"
                        }))
                    }
                }),
            )
            .route(
                "/models",
                get(move |headers: HeaderMap| {
                    let authorizations = std::sync::Arc::clone(&model_authorizations_for_route);
                    async move {
                        let authorization = headers
                            .get(header::AUTHORIZATION)
                            .and_then(|value| value.to_str().ok())
                            .unwrap_or_default()
                            .to_string();
                        authorizations.lock().unwrap().push(authorization.clone());
                        if authorization == "Bearer initial-kimi-token" {
                            (StatusCode::UNAUTHORIZED, Json(json!({"error": "expired"})))
                        } else {
                            (StatusCode::OK, Json(json!({"data": [{"id": "k3"}]})))
                        }
                    }
                }),
            );
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });
        let state = catalog_test_state("kimi-same-account-401");
        configure_kimi_catalog_fixture(
            &state,
            "kimi-401-provider",
            format!("http://{address}/models"),
            &[
                ("kimi-401-distractor", "distractor-kimi-token"),
                ("kimi-401-bound", "initial-kimi-token"),
            ],
            "kimi-401-bound",
            Some("initial-kimi-refresh"),
            Some(format!("http://{address}/token")),
        )
        .await;

        let response =
            proxy_models_for_selection(&state, Some(AppKind::Codex), Some("kimi-401-provider"))
                .await
                .unwrap()
                .0;
        assert_eq!(response.source.as_deref(), Some("coding_v1_models"));
        assert!(response.data.iter().any(|model| model.id == "k3"));
        assert_eq!(token_requests.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            model_authorizations.lock().unwrap().as_slice(),
            &[
                "Bearer initial-kimi-token".to_string(),
                format!("Bearer {refreshed_access}")
            ]
        );
        let account = state
            .find_account_for_provider(ProviderType::KimiCode, "kimi-401-bound")
            .await
            .unwrap();
        assert_eq!(account.token_refresh_generation, 2);
        assert_eq!(account.access_token.as_deref(), Some(refreshed_access));
        server.abort();
    }

    #[tokio::test]
    async fn kimi_catalog_transient_failure_uses_only_exact_scope_stale() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let requests_for_route = std::sync::Arc::clone(&requests);
        let upstream = Router::new().route(
            "/models",
            get(move || {
                let requests = std::sync::Arc::clone(&requests_for_route);
                async move {
                    requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({"error": "temporary"})),
                    )
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });
        let models_url = format!("http://{address}/models");

        let state_with_stale = catalog_test_state("kimi-exact-stale");
        configure_kimi_catalog_fixture(
            &state_with_stale,
            "kimi-exact-stale-provider",
            models_url.clone(),
            &[("kimi-exact-stale-account", "stale-token")],
            "kimi-exact-stale-account",
            None,
            None,
        )
        .await;
        seed_kimi_stale_catalog(
            &state_with_stale,
            "kimi-exact-stale-provider",
            "kimi-exact-stale-account",
            &["k3"],
        )
        .await;
        let cached = proxy_models_for_selection(
            &state_with_stale,
            Some(AppKind::Codex),
            Some("kimi-exact-stale-provider"),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(cached.source.as_deref(), Some("kimi_models_cache"));
        assert_eq!(cached.stale, Some(true));
        assert!(cached.data.iter().any(|model| model.id == "kimi-k3"));

        let state_without_stale = catalog_test_state("kimi-no-static-fallback");
        configure_kimi_catalog_fixture(
            &state_without_stale,
            "kimi-no-cache-provider",
            models_url,
            &[("kimi-no-cache-account", "no-cache-token")],
            "kimi-no-cache-account",
            None,
            None,
        )
        .await;
        let unavailable = proxy_models_for_selection(
            &state_without_stale,
            Some(AppKind::Codex),
            Some("kimi-no-cache-provider"),
        )
        .await
        .unwrap()
        .0;
        assert!(unavailable.data.is_empty());
        assert_eq!(
            unavailable.source.as_deref(),
            Some("kimi_models_unavailable")
        );
        assert_eq!(unavailable.stale, Some(false));
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn kimi_catalog_protocol_drift_invalidates_stale_instead_of_authorizing_it() {
        for (fixture, payload) in [
            ("malformed", json!({"data": {"id": "k3"}})),
            ("missing-array", json!({"unexpected": []})),
            ("missing-id", json!({"data": [{}]})),
            ("invalid-id", json!({"data": [{"id": " invalid "}]})),
        ] {
            let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            let address = listener.local_addr().unwrap();
            let upstream_payload = payload.clone();
            let upstream = Router::new().route(
                "/models",
                get(move || {
                    let payload = upstream_payload.clone();
                    async move { Json(payload) }
                }),
            );
            let server = tokio::spawn(async move {
                axum::serve(listener, upstream).await.unwrap();
            });
            let state = catalog_test_state(&format!("kimi-{fixture}-catalog"));
            let provider_id = format!("kimi-{fixture}-provider");
            let account_id = format!("kimi-{fixture}-account");
            configure_kimi_catalog_fixture(
                &state,
                &provider_id,
                format!("http://{address}/models"),
                &[(&account_id, "protocol-drift-token")],
                &account_id,
                None,
                None,
            )
            .await;
            let scope = seed_kimi_stale_catalog(&state, &provider_id, &account_id, &["k3"]).await;
            state
                .push_session(Session {
                    token: "catalog-admin".into(),
                })
                .await;
            admin_catalog(&state, &provider_id, StatusCode::BAD_GATEWAY).await;

            let response =
                proxy_models_for_selection(&state, Some(AppKind::Codex), Some(&provider_id))
                    .await
                    .unwrap()
                    .0;
            assert!(response.data.is_empty(), "fixture={fixture}");
            assert_eq!(
                response.source.as_deref(),
                Some("kimi_models_unavailable"),
                "fixture={fixture}"
            );
            assert_eq!(response.stale, Some(false), "fixture={fixture}");
            assert!(
                state
                    .kimi_model_catalogs
                    .stale(
                        &scope,
                        crate::infra::time::now_ms().min(i64::MAX as u128) as i64,
                    )
                    .await
                    .is_none(),
                "fixture={fixture}"
            );
            server.abort();
        }
    }

    #[tokio::test]
    async fn kimi_partial_catalog_preserves_only_the_previous_complete_receipt() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/models", listener.local_addr().unwrap());
        let router=Router::new().route("/models",get(||async{Json(json!({"data":[{"id":"kimi-for-coding"}],"has_more":true,"last_id":"kimi-for-coding"}))}));
        let upstream = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let state = catalog_test_state("kimi-partial");
        configure_kimi_catalog_fixture(
            &state,
            "partial",
            url,
            &[("bound", "fixture")],
            "bound",
            None,
            None,
        )
        .await;
        state
            .push_session(Session {
                token: "catalog-admin".into(),
            })
            .await;
        let err = admin_catalog(&state, "partial", StatusCode::BAD_GATEWAY).await;
        assert!(err.to_string().contains("incomplete Kimi model catalog"));
        let cold = proxy_models_for_selection(&state, Some(AppKind::Codex), Some("partial"))
            .await
            .unwrap()
            .0;
        assert_eq!(cold.source.as_deref(), Some("kimi_models_incomplete"));
        assert!(cold.data.is_empty() && cold.fetched_at_ms.is_none());
        seed_kimi_stale_catalog(&state, "partial", "bound", &["k3"]).await;
        let stale = proxy_models_for_selection(&state, Some(AppKind::Codex), Some("partial"))
            .await
            .unwrap()
            .0;
        assert_eq!(stale.source.as_deref(), Some("kimi_models_incomplete"));
        assert_eq!(stale.stale, Some(true));
        assert!(stale.data.iter().any(|row| row.id == "kimi-k3"));
        assert!(!stale.data.iter().any(|row| row.id == "kimi-for-coding"));
        upstream.abort();
    }

    #[tokio::test]
    async fn kimi_catalog_drops_late_receipts_after_account_or_device_changes() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        use tokio::sync::Notify;

        for (change, status) in [
            ("recreate", StatusCode::OK),
            ("rotate", StatusCode::SERVICE_UNAVAILABLE),
            ("device", StatusCode::UNAUTHORIZED),
        ] {
            let entered = Arc::new(Notify::new());
            let release = Arc::new(Notify::new());
            let requests = Arc::new(AtomicUsize::new(0));
            let token_requests = Arc::new(AtomicUsize::new(0));
            let (started, resume, count, refreshes) = (
                entered.clone(),
                release.clone(),
                requests.clone(),
                token_requests.clone(),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let routes = Router::new()
                .route(
                    "/models",
                    get(move || {
                        let (started, resume, count) =
                            (started.clone(), resume.clone(), count.clone());
                        async move {
                            if count.fetch_add(1, Ordering::SeqCst) == 0 {
                                started.notify_one();
                                resume.notified().await;
                                (status, Json(json!({"data": [{"id":"k3"}]})))
                            } else {
                                (
                                    StatusCode::OK,
                                    Json(json!({"data": ["kimi-for-coding-highspeed"]})),
                                )
                            }
                        }
                    }),
                )
                .route(
                    "/token",
                    post(move || {
                        refreshes.fetch_add(1, Ordering::SeqCst);
                        async { StatusCode::UNAUTHORIZED }
                    }),
                );
            let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
            let state = catalog_test_state(&format!("kimi-late-{change}"));
            configure_kimi_catalog_fixture(
                &state,
                "provider",
                format!("http://{address}/models"),
                &[("bound", "old-token")],
                "bound",
                Some("refresh"),
                Some(format!("http://{address}/token")),
            )
            .await;
            seed_kimi_stale_catalog(&state, "provider", "bound", &["k3"]).await;
            state
                .push_session(Session {
                    token: "catalog-admin".into(),
                })
                .await;
            let pending = {
                let state = state.clone();
                tokio::spawn(async move {
                    admin_catalog(&state, "provider", StatusCode::BAD_GATEWAY).await
                })
            };
            tokio::time::timeout(Duration::from_secs(3), entered.notified())
                .await
                .unwrap();
            state
                .mutate_accounts_immediate(|accounts| {
                    let old = accounts
                        .find_for_provider(ProviderType::KimiCode, Some("bound"))
                        .unwrap()
                        .clone();
                    let mut input = serde_json::to_value(&old).unwrap();
                    if change == "recreate" {
                        assert!(accounts.delete("bound"));
                        input["accessToken"] = json!("replacement-token");
                    } else if change == "rotate" {
                        input["accessToken"] = json!("rotated-token");
                    } else {
                        input["profile"]["kimiDevice"]["deviceId"] = json!("replacement-device");
                    }
                    let new = accounts.upsert(serde_json::from_value(input).unwrap());
                    assert_eq!(new.auth_identity_generation, old.auth_identity_generation);
                    if change == "recreate" {
                        assert_eq!(new.token_refresh_generation, old.token_refresh_generation);
                    }
                })
                .await
                .unwrap();
            release.notify_one();
            pending.await.unwrap();
            let account = state
                .find_account_for_provider(ProviderType::KimiCode, "bound")
                .await
                .unwrap();
            assert!(account.capability_observations.is_empty(), "{change}");
            let fresh = proxy_models_for_selection(&state, Some(AppKind::Codex), Some("provider"))
                .await
                .unwrap()
                .0;
            assert_eq!(
                fresh.source.as_deref(),
                Some("coding_v1_models"),
                "{change}"
            );
            assert_eq!(fresh.data.len(), 1);
            assert_eq!(fresh.data[0].id, "kimi-for-coding-highspeed");
            assert_eq!(requests.load(Ordering::SeqCst), 2);
            assert_eq!(token_requests.load(Ordering::SeqCst), 0);
            server.abort();
        }
    }

    #[tokio::test]
    async fn kimi_catalog_second_401_is_terminal_after_one_same_account_refresh() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let token_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let model_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let token_requests_for_route = std::sync::Arc::clone(&token_requests);
        let model_requests_for_route = std::sync::Arc::clone(&model_requests);
        let upstream = Router::new()
            .route(
                "/token",
                post(move || {
                    let requests = std::sync::Arc::clone(&token_requests_for_route);
                    async move {
                        requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Json(json!({
                            "access_token": "e30.eyJ1c2VyX2lkIjoia2ltaS1jYXRhbG9nLXVzZXIifQ.still-rejected",
                            "refresh_token": "rotated-once",
                            "expires_in": 3600,
                            "token_type": "Bearer"
                        }))
                    }
                }),
            )
            .route(
                "/models",
                get(move || {
                    let requests = std::sync::Arc::clone(&model_requests_for_route);
                    async move {
                        requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error": "still unauthorized"})),
                        )
                    }
                }),
            );
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });
        let state = catalog_test_state("kimi-second-401");
        configure_kimi_catalog_fixture(
            &state,
            "kimi-second-401-provider",
            format!("http://{address}/models"),
            &[("kimi-second-401-account", "initial-token")],
            "kimi-second-401-account",
            Some("initial-refresh"),
            Some(format!("http://{address}/token")),
        )
        .await;

        let response = proxy_models_for_selection(
            &state,
            Some(AppKind::Codex),
            Some("kimi-second-401-provider"),
        )
        .await
        .unwrap()
        .0;
        assert!(response.data.is_empty());
        assert_eq!(response.source.as_deref(), Some("kimi_models_unavailable"));
        assert_eq!(token_requests.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(model_requests.load(std::sync::atomic::Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn kimi_initial_refresh_transient_can_only_use_pre_refresh_exact_scope_stale() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let token_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let model_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let token_requests_for_route = std::sync::Arc::clone(&token_requests);
        let model_requests_for_route = std::sync::Arc::clone(&model_requests);
        let upstream = Router::new()
            .route(
                "/token",
                post(move || {
                    let requests = std::sync::Arc::clone(&token_requests_for_route);
                    async move {
                        requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({"error": "temporary"})),
                        )
                    }
                }),
            )
            .route(
                "/models",
                get(move || {
                    let requests = std::sync::Arc::clone(&model_requests_for_route);
                    async move {
                        requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Json(json!({"data": [{"id": "must-not-be-requested"}]}))
                    }
                }),
            );
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });
        let state = catalog_test_state("kimi-initial-refresh-stale");
        configure_kimi_catalog_fixture(
            &state,
            "kimi-initial-refresh-provider",
            format!("http://{address}/models"),
            &[("kimi-initial-refresh-account", "expired-token")],
            "kimi-initial-refresh-account",
            Some("refresh-token"),
            Some(format!("http://{address}/token")),
        )
        .await;
        seed_kimi_stale_catalog(
            &state,
            "kimi-initial-refresh-provider",
            "kimi-initial-refresh-account",
            &["k3"],
        )
        .await;
        let mut accounts = state.accounts_snapshot().await;
        accounts
            .accounts
            .iter_mut()
            .find(|account| account.id == "kimi-initial-refresh-account")
            .unwrap()
            .expires_at = Some(1);
        state.replace_account_store_for_test(accounts).await;

        let response = proxy_models_for_selection(
            &state,
            Some(AppKind::Codex),
            Some("kimi-initial-refresh-provider"),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(response.source.as_deref(), Some("kimi_models_cache"));
        assert_eq!(response.stale, Some(true));
        assert!(response.data.iter().any(|model| model.id == "kimi-k3"));
        assert_eq!(token_requests.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(model_requests.load(std::sync::atomic::Ordering::SeqCst), 0);
        server.abort();
    }

    #[tokio::test]
    async fn qoder_catalog_is_bound_account_authoritative_and_projects_site_capabilities() {
        use crate::domain::qoder::QoderCredentialRail;
        for rail in [
            QoderCredentialRail::GlobalOauth,
            QoderCredentialRail::PatJobToken,
            QoderCredentialRail::CnOauth,
        ] {
            let site = qoder_test_site(rail);
            let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            let address = listener.local_addr().unwrap();
            let observed_users = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
            let observed_users_for_route = std::sync::Arc::clone(&observed_users);
            let exchanges = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let exchange_count = exchanges.clone();
            let upstream = Router::new().route(
                crate::domain::qoder::QODER_MODEL_LIST_PATH,
                get(move |headers: HeaderMap| {
                    let observed_users = std::sync::Arc::clone(&observed_users_for_route);
                    async move {
                        observed_users.lock().unwrap().push(
                            headers
                                .get("cosy-user")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_string(),
                        );
                        let catalog = json!({"chat": [
                            {"key":"gmodel","display_name":"GLM-5.3","enable":true},
                            {"key":"mmodel","display_name":"MiniMax","enable":true},
                            {"key":"future-route","display_name":"Future","enable":true},
                            {"key":"qmodel","display_name":"Hidden","enable":false}
                        ], "app":[
                            {"key":"qmodel","enable":true},
                            {"key":"gmodel","enable":false},
                            {"key":"Future-App-Route","enable":true}
                        ], "quest":[{"key":"must-not-discover","enable":true}]});
                        Json(json!({
                            "statusCodeValue": 200,
                            "body": catalog.to_string()
                        }))
                    }
                }),
            );
            let upstream = upstream.route(
                crate::domain::qoder::QODER_PAT_EXCHANGE_PATH,
                post(move |Json(body): Json<Value>| {
                    let count = exchange_count.clone();
                    async move {
                        assert_eq!(body["personal_token"], "pt-bound-user");
                        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Json(json!({"access_token":"job-credential","expires_in":3600}))
                    }
                }),
            );
            let server = tokio::spawn(async move {
                axum::serve(listener, upstream).await.unwrap();
            });
            let suffix = rail.as_str();
            let state = catalog_test_state(&format!("qoder-{suffix}-catalog"));
            let provider_id = format!("qoder-{suffix}-provider");
            let bound_account_id = format!("qoder-{suffix}-bound");
            let distractor_account_id = format!("qoder-{suffix}-distractor");
            configure_qoder_catalog_fixture(
                &state,
                &provider_id,
                &format!("http://{address}"),
                rail,
                &[
                    (&distractor_account_id, "distractor-user"),
                    (&bound_account_id, "bound-user"),
                ],
                &bound_account_id,
            )
            .await;

            state
                .push_session(Session {
                    token: "catalog-admin".into(),
                })
                .await;
            let admin = admin_catalog(&state, &provider_id, StatusCode::OK).await;
            assert_eq!(admin["ok"], true);
            assert_eq!(admin["source"], QODER_CATALOG_SOURCE);
            assert_eq!(admin["stale"], false);
            let rows = admin["models"].as_array().unwrap();
            let admin_glm = rows.iter().find(|r| r["id"] == "glm-5.3").unwrap();
            assert_eq!(admin_glm["upstreamModel"], "gmodel");
            assert_eq!(
                admin_glm["raw"]["capabilities"]["reasoningEfforts"],
                json!(["none", "low", "high", "max"])
            );
            assert!(rows
                .iter()
                .any(|r| r["id"] == "future-route" && r["upstreamModel"] == "future-route"));
            assert!(!rows
                .iter()
                .any(|r| r["id"] == "Future-App-Route" || r["upstreamModel"] == "qmodel"));
            assert!(!admin.to_string().contains("machine-token"));
            let response =
                proxy_models_for_selection(&state, Some(AppKind::Codex), Some(&provider_id))
                    .await
                    .unwrap()
                    .0;
            assert_eq!(response.source.as_deref(), Some("qoder_live_model_catalog"));
            assert_eq!(response.stale, Some(false));
            assert_eq!(response.fetched_at_ms, admin["fetchedAtMs"].as_i64());
            assert_eq!(
                rows.iter()
                    .map(|row| row["id"].as_str().unwrap())
                    .collect::<Vec<_>>(),
                response
                    .data
                    .iter()
                    .map(|row| row.id.as_str())
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                exchanges.load(std::sync::atomic::Ordering::SeqCst),
                usize::from(rail == QoderCredentialRail::PatJobToken)
            );
            assert!(!response
                .data
                .iter()
                .any(|model| model.id.contains("configured-model") || model.id == "qwen3.7-plus"));
            let glm = response
                .data
                .iter()
                .find(|model| model.id == "glm-5.3")
                .unwrap();
            assert_eq!(
                glm.reasoning_efforts.as_deref(),
                Some(
                    ["none", "low", "high", "max"]
                        .map(str::to_string)
                        .as_slice()
                )
            );
            assert_eq!(glm.context_window, Some(1_000_000));
            assert_eq!(
                glm.input_modalities.as_deref(),
                Some(["text".to_string()].as_slice())
            );
            assert_eq!(glm.supports_tools, Some(true));
            let minimax_id = match site {
                crate::domain::qoder::QoderSite::Global => "minimax-m3",
                crate::domain::qoder::QoderSite::Cn => "minimax-m2.7",
            };
            let minimax = response
                .data
                .iter()
                .find(|model| model.id == minimax_id)
                .unwrap();
            assert_eq!(
                minimax.context_window,
                Some(match site {
                    crate::domain::qoder::QoderSite::Global => 1_000_000,
                    crate::domain::qoder::QoderSite::Cn => 200_000,
                })
            );
            let future = response
                .data
                .iter()
                .find(|model| model.id == "future-route")
                .unwrap();
            assert_eq!(future.reasoning_efforts, None);
            assert_eq!(future.context_window, None);
            assert!(!response
                .data
                .iter()
                .any(|model| model.id == "Future-App-Route"));
            let projected = serde_json::to_value(&response).unwrap();
            configure_test_router(&state).await;
            configure_test_share_binding(
                &state,
                "qoder-bound-share",
                AppKind::Codex,
                provider_id.clone(),
                ProviderType::QoderCosy,
            )
            .await;
            let request = Request::builder()
                .uri("/v1/models?app=codex")
                .body(Body::empty())
                .unwrap();
            let signed =
                router_ingress_request(request, "qoder-models", Some("qoder-bound-share")).await;
            assert_eq!(
                request_json(&state, signed, StatusCode::OK).await,
                projected
            );
            let entries = projected["catalogEntries"]
                .as_array()
                .expect("Qoder discovery must retain scene observations");
            assert_eq!(entries.len(), 7);
            assert!(entries
                .iter()
                .any(|entry| entry["modelKey"] == "Future-App-Route"
                    && entry["scene"] == "app"
                    && entry["enabled"] == true
                    && entry["executable"] == false
                    && entry["selected"] == true));
            assert!(entries
                .iter()
                .filter(|entry| entry["modelKey"] == "qmodel")
                .all(|entry| entry["executable"] == false));
            assert!(entries
                .iter()
                .filter(|entry| entry["scene"] == "app")
                .all(|entry| entry["executable"] == false));
            assert!(!entries
                .iter()
                .any(|entry| entry["modelKey"] == "must-not-discover"));
            assert_eq!(observed_users.lock().unwrap().as_slice(), ["bound-user"]);
            set_catalog_policy(&state, &provider_id, Some("gmodel")).await;
            let menu =
                signed_catalog_get(&state, "qoder-bound-share", SHARE_MENU_PATH, StatusCode::OK)
                    .await;
            assert_eq!(menu_slugs(&menu), ["glm-5.3"]);
            server.abort();
        }
    }

    #[tokio::test]
    async fn qoder_authoritative_empty_catalog_hides_static_models() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let upstream = Router::new().route(
            crate::domain::qoder::QODER_MODEL_LIST_PATH,
            get(|| async {
                Json(json!({
                    "statusCodeValue": 200,
                    "body": json!({"chat": []}).to_string()
                }))
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });
        let state = catalog_test_state("qoder-empty-catalog");
        configure_qoder_catalog_fixture(
            &state,
            "qoder-empty-provider",
            &format!("http://{address}"),
            crate::domain::qoder::QoderCredentialRail::GlobalOauth,
            &[("qoder-empty-account", "empty-user")],
            "qoder-empty-account",
        )
        .await;

        state
            .push_session(Session {
                token: "catalog-admin".into(),
            })
            .await;
        let admin = admin_catalog(&state, "qoder-empty-provider", StatusCode::OK).await;
        assert_eq!(admin["models"], json!([]));
        assert_eq!(admin["source"], QODER_CATALOG_SOURCE);
        let response =
            proxy_models_for_selection(&state, Some(AppKind::Codex), Some("qoder-empty-provider"))
                .await
                .unwrap()
                .0;
        assert!(response.data.is_empty());
        assert_eq!(response.source.as_deref(), Some("qoder_live_model_catalog"));
        assert_eq!(response.stale, Some(false));
        server.abort();
    }

    #[tokio::test]
    async fn qoder_catalog_second_401_is_terminal_after_one_same_account_refresh() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let model_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let refresh_requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed_users = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let model_requests_for_route = std::sync::Arc::clone(&model_requests);
        let refresh_requests_for_route = std::sync::Arc::clone(&refresh_requests);
        let observed_users_for_route = std::sync::Arc::clone(&observed_users);
        let upstream = Router::new()
            .route(
                crate::domain::qoder::QODER_MODEL_LIST_PATH,
                get(move |headers: HeaderMap| {
                    let requests = std::sync::Arc::clone(&model_requests_for_route);
                    let observed_users = std::sync::Arc::clone(&observed_users_for_route);
                    async move {
                        requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        observed_users.lock().unwrap().push(
                            headers
                                .get("cosy-user")
                                .and_then(|value| value.to_str().ok())
                                .unwrap_or_default()
                                .to_string(),
                        );
                        (StatusCode::UNAUTHORIZED, Json(json!({"error": "expired"})))
                    }
                }),
            )
            .route(
                "/api/v1/deviceToken/refresh",
                post(move || {
                    let requests = std::sync::Arc::clone(&refresh_requests_for_route);
                    async move {
                        requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Json(json!({
                            "device_token": "qoder-refreshed-access-bound-user",
                            "refresh_token": "qoder-refreshed-refresh-bound-user",
                            "expires_at": chrono::Utc::now().timestamp() + 3_600
                        }))
                    }
                }),
            )
            .route(
                "/api/v1/userinfo",
                get(|| async {
                    Json(json!({
                        "id": "bound-user",
                        "user_id": "bound-user",
                        "account_id": "aid-bound-user",
                        "name": "Qoder Catalog Fixture",
                        "user_type": "personal_standard"
                    }))
                }),
            );
        let server = tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });
        let state = catalog_test_state("qoder-second-401");
        configure_qoder_catalog_fixture(
            &state,
            "qoder-second-401-provider",
            &format!("http://{address}"),
            crate::domain::qoder::QoderCredentialRail::GlobalOauth,
            &[
                ("qoder-second-401-distractor", "distractor-user"),
                ("qoder-second-401-bound", "bound-user"),
            ],
            "qoder-second-401-bound",
        )
        .await;

        let error = proxy_models_for_selection(
            &state,
            Some(AppKind::Codex),
            Some("qoder-second-401-provider"),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            refresh_requests.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(model_requests.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(
            observed_users.lock().unwrap().as_slice(),
            ["bound-user", "bound-user"]
        );
        let accounts = state.accounts_snapshot().await;
        assert_eq!(
            accounts
                .accounts
                .iter()
                .find(|account| account.id == "qoder-second-401-bound")
                .unwrap()
                .token_refresh_generation,
            2
        );
        assert_eq!(
            accounts
                .accounts
                .iter()
                .find(|account| account.id == "qoder-second-401-distractor")
                .unwrap()
                .token_refresh_generation,
            1
        );
        server.abort();
    }
    include!("devin_tests.rs");
    include!("buddy_catalog_tests.rs");
    include!("gemini_bound_catalog_tests.rs");
    include!("route_failure_tests.rs");
    include!("muse_share_tests.rs");
    include!("codex_share_catalog_tests.rs");
    include!("supplier_models_tests.rs");

    #[tokio::test]
    async fn request_model_filter_older_editor_cannot_clear_a_saved_bundle_rule() {
        let state = catalog_test_state("filter-editor-version");
        crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
        let mut draft = json!({"id":"filtered-editor","familyId":"family.custom_http","name":"Filtered","modelPolicy":"passthrough",
            "requestFilterVersion":1,"requestFilter":{"mode":"denylist","models":["legacy"]},
            "surfaces":[{"app":"claude","enabled":false,"profileId":"claude.custom_http","customBinding":{"upstreamProtocol":"anthropic_messages","authScheme":"bearer"}},
                {"app":"gemini","enabled":false,"profileId":"gemini.custom_http","customBinding":{"upstreamProtocol":"gemini_native","authScheme":"api_key"}},
                {"app":"codex","enabled":true,"profileId":"codex.custom_http","endpoint":"http://127.0.0.1:9/v1","customBinding":{"upstreamProtocol":"open_ai_responses","authScheme":"bearer"},
                 "credentialPatches":{"/settingsConfig/apiKey":{"action":"replace","value":"filter-fixture"}}}]});
        let created = state
            .upsert_provider_bundle_command(serde_json::from_value(draft.clone()).unwrap())
            .await
            .unwrap()
            .unwrap();
        draft["expectedRevision"] = json!(created.revision);
        let fields = draft.as_object_mut().unwrap();
        fields.remove("requestFilterVersion");
        fields.remove("requestFilter");
        let failure = state
            .upsert_provider_bundle_command(serde_json::from_value(draft.clone()).unwrap())
            .await
            .unwrap()
            .unwrap_err();
        assert!(matches!(
            failure,
            crate::domain::providers::credentials::ProviderCommandError::Conflict {
                code: "provider_request_filter_editor_upgrade_required",
                ..
            }
        ));
        draft["requestFilterVersion"] = json!(1);
        let cleared = state
            .upsert_provider_bundle_command(serde_json::from_value(draft).unwrap())
            .await
            .unwrap()
            .unwrap();
        assert!(cleared.revision > created.revision);
    }

    #[tokio::test]
    async fn request_model_filter_signed_gemini_uses_the_resource_id_and_checks_each_embedding() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let counted = hits.clone();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let upstream = Router::new().route("/v1beta/models",get(|| async {
                Json(json!({"models":[{"name":"models/Allowed","supportedGenerationMethods":["embedContent"]},{"name":"models/Other","supportedGenerationMethods":["embedContent"]}]}))
            })).fallback(move || {let counted = counted.clone(); async move {counted.fetch_add(1,Ordering::SeqCst); StatusCode::IM_A_TEAPOT}});
            axum::serve(listener, upstream).await.unwrap();
        });
        let state = catalog_test_state("filtered-gemini");
        crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
        configure_test_router(&state).await;
        let staged = state.upsert_provider_draft_command(crate::domain::providers::credentials::ProviderWriteDraft {
            app:AppKind::Gemini,provider:Provider{id:"filter-gemini".into(),name:"Filtered Gemini".into(),
                settings_config:json!({"env":{"GOOGLE_GEMINI_BASE_URL":origin},"modelMapping":catalog_allowlist(&["Allowed"])}),
                meta:None,category:None,extra:Default::default()},profile_id:Some(ProfileId::parse("gemini.custom_http").unwrap()),
            custom_binding:Some(serde_json::from_value(json!({"upstreamProtocol":"gemini_native","authScheme":"api_key"})).unwrap()),
            expected_revision:None,client_request_id:None,credential_patches:std::collections::BTreeMap::from([
                ("/settingsConfig/apiKey".into(),CredentialPatch::Replace{value:"filter-fixture-key".into()})]),
        }).await.unwrap().unwrap();
        let plan = state
            .provider_runtime_plan(AppKind::Gemini, &staged.provider.id)
            .await
            .unwrap();
        let mut scope = json!({
            "app": "gemini",
            "providerId": staged.provider.id,
            "providerRevision": plan.provider_revision,
            "runtimeFingerprint": plan.runtime_fingerprint,
        });
        let admin_menu = web_fetch_saved_provider_models(&state, &scope)
            .await
            .unwrap();
        let ids: Vec<_> = admin_menu["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["Allowed", "Other"]);
        scope["runtimeFingerprint"] = json!("stale");
        assert_eq!(
            web_fetch_saved_provider_models(&state, &scope)
                .await
                .unwrap_err()
                .status,
            StatusCode::CONFLICT
        );
        configure_test_share_binding(
            &state,
            "gemini-filter",
            AppKind::Gemini,
            staged.provider.id,
            staged.provider_type,
        )
        .await;
        let request=Request::builder().method("POST").uri("/v1beta/models/Allowed:batchEmbedContents").header("content-type","application/json")
            .body(Body::from(json!({"requests":[{"model":"models/Other","content":{"parts":[{"text":"hello"}]}}]}).to_string())).unwrap();
        let signed = router_ingress_request(request, "filtered-batch", Some("gemini-filter")).await;
        let response = request_json(&state, signed, StatusCode::FORBIDDEN).await;
        assert_eq!(
            response["error"]["details"][0]["metadata"]["upstreamSent"],
            "false"
        );
        set_catalog_value_quota(&state, "gemini-filter").await;
        let generic = signed_catalog_get(
            &state,
            "gemini-filter",
            "/v1/models?app=gemini",
            StatusCode::OK,
        )
        .await;
        assert_eq!(generic["data"][0]["id"], "Allowed");
        let menu =
            signed_catalog_get(&state, "gemini-filter", "/v1beta/models", StatusCode::OK).await;
        let models = menu["models"].as_array().unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0]["name"], "models/Allowed");
        // Embeddings produce billable output but have no USD metering on this route.
        let request = Request::builder()
            .method("POST")
            .uri("/v1beta/models/Allowed:embedContent")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"content":{"parts":[{"text":"hello"}]}}).to_string(),
            ))
            .unwrap();
        let signed =
            router_ingress_request(request, "unmetered-embedding", Some("gemini-filter")).await;
        let denied = request_json(&state, signed, StatusCode::SERVICE_UNAVAILABLE).await;
        assert_eq!(
            denied["error"]["details"][0]["metadata"]["code"],
            "quota_unavailable"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        server.abort();
    }

    #[tokio::test]
    async fn request_model_filter_signed_inference_and_token_count_reject_before_usage() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let count = hits.clone();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let upstream = Router::new().fallback(move || {
                let count = count.clone();
                async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    StatusCode::IM_A_TEAPOT
                }
            });
            axum::serve(listener, upstream).await.unwrap();
        });
        let state = custom_catalog_with_policy(&origin, catalog_allowlist(&["text-a"])).await;
        for path in ["/v1/responses", "/v1/responses/input_tokens"] {
            let request = Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"model":"Text-A","input":"hello"}).to_string(),
                ))
                .unwrap();
            let signed =
                router_ingress_request(request, "filter-before-upstream", Some("catalog-share"))
                    .await;
            let response = app_router(state.clone()).oneshot(signed).await.unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
            assert_eq!(response.headers()["x-tokenswitch-upstream-sent"], "0");
            assert_eq!(response.headers()["x-tokenswitch-error-scope"], "provider");
            let value: Value = serde_json::from_slice(
                &axum::body::to_bytes(response.into_body(), 8192)
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(value["error"]["code"], "provider_requested_model_filtered");
            assert_eq!(value["error"]["details"]["upstreamSent"], false);
        }
        let request = Request::builder()
            .method("POST")
            .uri("/v1/responses/input_tokens")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"model":"text-a","input":"hello"}).to_string(),
            ))
            .unwrap();
        set_catalog_value_quota(&state, "catalog-share").await;
        let signed = router_ingress_request(request, "allowed-count", Some("catalog-share")).await;
        assert_eq!(
            request_json(&state, signed, StatusCode::OK).await["estimated"],
            true
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
        let shares = state.shares.read().await;
        let share = shares.get("catalog-share").unwrap();
        assert_eq!((share.requests_count, share.tokens_used), (0, 0));
        server.abort();
    }

    /// These reads only look at the current grant, so skip the owner's
    /// conversion preview and price snapshot that a saved USD limit needs.
    async fn set_catalog_value_quota(state: &ServerState, id: &str) {
        state
            .set_value_quota_for_test(id, "owner@example.com", "1000000")
            .await;
        assert!(
            state
                .share_uses_value_quota(id, Some("owner@example.com"))
                .await
        );
    }

    #[tokio::test]
    async fn catalog_access_preserves_rental_trial_and_grant_checks() {
        let state = catalog_test_state("catalog-grants");
        configure_test_router(&state).await;
        configure_test_share(&state, "access", AppKind::Codex).await;
        let mut headers = HeaderMap::new();
        headers.insert("x-tokenswitch-share-id", "access".parse().unwrap());
        headers.insert(
            "x-tokenswitch-user-email",
            "buyer@example.com".parse().unwrap(),
        );
        for (phase, used, expired, enabled, allowed) in [
            ("paid", 0, false, true, true),
            ("trial", 0, false, true, true),
            ("trial", 10, false, true, false),
            ("paid", 0, true, true, false),
            ("paid", 0, false, false, false),
        ] {
            state
                .mutate_shares_immediate(|shares| {
                    let share = shares.shares.iter_mut().find(|s| s.id == "access").unwrap();
                    share.enabled = enabled;
                    let email = "buyer@example.com";
                    share.user_grants.insert(
                        email.into(),
                        serde_json::from_value(json!({
                            "email": email, "role":"shareto","entitlementId":"rent",
                            "policy":{"expiresAt":expired.then_some(1)}
                        }))
                        .unwrap(),
                    );
                    share.market_entitlements.insert("rent".into(),serde_json::from_value(json!({
                    "email": email, "phase": phase, "active":true, "trialScopeId":"scope",
                    "trialTokenLimit":10,"trialTokensUsed":used,"usageRevision":1,"appliedAtMs":1
                })).unwrap());
                })
                .await
                .unwrap();
            assert_eq!(
                validate_router_share_surface(&state, &headers, AppKind::Codex)
                    .await
                    .is_ok(),
                allowed,
                "{phase} {used} {expired} {enabled}"
            );
        }
    }

    include!("zen_catalog_tests.rs");
    include!("client_recovery_tests.rs");
}

// Only verify_router_ingress installs this extension after verifying the signed request.
type RouterIngress = Option<axum::Extension<crate::clients::router::ingress::IngressContext>>;

async fn web_invoke_http(
    state: State<ServerState>,
    ingress: RouterIngress,
    headers: HeaderMap,
    command: Path<String>,
    body: Bytes,
) -> Response {
    // Image tests return either a single-use ticket or a private image.
    let no_store = matches!(
        command.as_str(),
        "test_codex_image"
            | "get_codex_image_models"
            | "claude_limit_reset_status"
            | "claude_limit_reset_consume"
            | "get_claude_limit_reset_operation"
            | "list_claude_limit_reset_operations"
            | "recheck_claude_limit_reset_operation"
    );
    let mut response =
        invoke::dispatch::web_invoke_with_ingress(state, ingress, headers, command, body)
            .await
            .into_response();
    if no_store {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

async fn web_runtime_context(
    State(state): State<ServerState>,
    ingress: RouterIngress,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let config = state.config.read().await.clone();
    let contract = web_runtime::contract();
    if !config.is_setup_complete() {
        return Ok(Json(json!({
            "mode": "client-login",
            "appMode": "server",
            "platform": "server",
            "status": "setup-required",
            "permissions": ["setup"],
            "apps": ["claude", "codex", "gemini"],
            "providerContract": provider_contract_context(),
            "auth": {
                "authenticated": false,
                "setupRequired": true,
                "ownerEmail": null,
                "methods": []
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
        })));
    }

    let Some(principal) = resolve_web_admin_principal(&state, &headers).await? else {
        let mut payload = web_runtime_auth_required_payload(&config, contract);
        if ingress.is_none() {
            if let Some(masked) = config
                .owner
                .email
                .as_deref()
                .and_then(crate::domain::web_auth::mask_owner_email)
            {
                if state.owner_activation_pending(&config).await {
                    payload["auth"]["maskedOwnerEmail"] = json!(masked);
                }
            }
            if let Some(connection) = local_public_connection(&state, &config).await {
                payload["auth"]["publicConnection"] = connection;
            }
        }
        return Ok(Json(payload));
    };
    let (listed_owner, grant, _) = state.market_workspace.access();
    let tenant = principal.source == session::WebPrincipalSource::LeaseTenant;
    if state.market_workspace.management_locked() && !tenant {
        return Err(ApiError::forbidden("Client is rented"));
    }
    let can_manage_process = !tenant
        && config.has_registered_router_identity()
        && principal.source == session::WebPrincipalSource::Router
        && config
            .owner
            .email
            .as_deref()
            .is_some_and(|e| e.eq_ignore_ascii_case(principal.user_email()));
    // Router owner grants follow the installation email. Local credentials
    // and Router admin bearers remain valid after a transfer.
    let owner_change_requires_login =
        principal.source == session::WebPrincipalSource::Router && principal.role() != "admin";
    let leased_role = tenant.then_some("tenant");
    let language = state.ui_settings.read().await.language().to_owned();
    let commands: Vec<_> = contract
        .commands
        .iter()
        .filter(|cmd| !tenant || market_workspace::workspace_command(&cmd.name))
        .collect();
    Ok(Json(json!({
        "mode": "local-admin","workspaceRole":leased_role,"canManageProcess":can_manage_process,
        "ownerChangeRequiresLogin": owner_change_requires_login,
        "localOwner":principal.source == session::WebPrincipalSource::LocalOwner, "leaseId":grant.as_ref().map(|g|&g.lease_id),
        "marketListed": listed_owner.is_some(), "leaseExpiresAt":grant.as_ref().map(|g|g.expires_at),
        // Only the tenant sees whom the lease signs in; the owner never learns it here.
        "tenantEmail":grant.as_ref().filter(|_|tenant).map(|g|&g.tenant_email),
        "appMode": "server",
        "platform": "server",
        "status": "authenticated",
        "permissions": ["admin", "providers", "shares", "usage", "settings", "accounts"],
        "apps": ["claude", "codex", "gemini"],
        "providerContract": provider_contract_context(),
        "auth": {
            "authenticated": true,
            "setupRequired": false,
            "ownerEmail": config.share_owner_email(),
            "methods": if tenant { vec![] } else { web_runtime_auth_methods(&config) }
        },
        "router": {
            "url": config.router.url,
            "domain": config.router.domain,
            "clientSubdomain": config.share_client_subdomain(),
            "clientTunnelStatus": config.client.tunnel_status
        },
        "runtime": {
            "language": language,
            "configDir": leased_role.is_none().then(||state.config_dir.display().to_string()),
            "webDistDir": state.web_dist_dir.as_ref().filter(|_|leased_role.is_none()).map(|path| path.display().to_string()),
            "embeddedWebAssets": web_assets::asset_count(),
            "enableWebTerminal": leased_role!=Some("tenant") && config.is_web_terminal_enabled()
        },
        "features": {
            "retained": contract.retained_features,
            "hidden": contract.hidden_features,
            "excluded": contract.excluded_features
        },
        "commands": commands,
        "uiAutomation": {
            "allowed": contract.ui_automation_allowed
        }
    })))
}

fn provider_contract_context() -> Value {
    json!({
        "version": web_runtime::PROVIDER_CONTRACT_VERSION,
        "minSupported": web_runtime::PROVIDER_CONTRACT_MIN_SUPPORTED,
        "maxSupported": web_runtime::PROVIDER_CONTRACT_MAX_SUPPORTED,
    })
}

async fn proxy_claude_messages(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    proxy::forward(state, ProxyRoute::ClaudeMessages, None, headers, body)
        .await
        .map_err(|error| InferenceApiError::proxy(InferenceSurface::Anthropic, request_id, error))
}

async fn proxy_claude_count_tokens(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    proxy::forward(state, ProxyRoute::ClaudeCountTokens, None, headers, body)
        .await
        .map_err(|error| InferenceApiError::proxy(InferenceSurface::Anthropic, request_id, error))
}

async fn proxy_codex_chat_completions(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    proxy::forward(state, ProxyRoute::CodexChatCompletions, None, headers, body)
        .await
        .map_err(|error| InferenceApiError::proxy(InferenceSurface::OpenAi, request_id, error))
}

#[derive(Clone, Copy)]
struct IngressBodyLimit(usize);

async fn proxy_codex_responses(
    State(state): State<ServerState>,
    limit: Option<axum::Extension<IngressBodyLimit>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    proxy::forward_codex_responses(state, headers, body, limit.map(|axum::Extension(v)| v.0))
        .await
        .map_err(|error| InferenceApiError::proxy(InferenceSurface::OpenAi, request_id, error))
}

async fn proxy_codex_responses_compact(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    proxy::forward(
        state,
        ProxyRoute::CodexResponsesCompact,
        None,
        headers,
        body,
    )
    .await
    .map_err(|error| InferenceApiError::proxy(InferenceSurface::OpenAi, request_id, error))
}

async fn proxy_codex_responses_compact_ws(
    State(state): State<ServerState>,
    headers: HeaderMap,
    lease: Option<axum::Extension<std::sync::Arc<crate::infra::resources::Permit>>>,
    ws: WebSocketUpgrade,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    proxy::forward_admitted_responses_ws(
        state,
        headers,
        ws,
        ProxyRoute::CodexResponsesCompact,
        lease.map(|v| v.0),
    )
    .await
    .map_err(|error| InferenceApiError::proxy(InferenceSurface::OpenAi, request_id, error))
}

async fn proxy_codex_responses_ws(
    State(state): State<ServerState>,
    headers: HeaderMap,
    lease: Option<axum::Extension<std::sync::Arc<crate::infra::resources::Permit>>>,
    ws: WebSocketUpgrade,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    proxy::forward_admitted_responses_ws(
        state,
        headers,
        ws,
        ProxyRoute::CodexResponses,
        lease.map(|v| v.0),
    )
    .await
    .map_err(|error| InferenceApiError::proxy(InferenceSurface::OpenAi, request_id, error))
}

async fn proxy_images_generations(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    proxy::forward_images_generations(state, headers, body)
        .await
        .map_err(|error| InferenceApiError::proxy(InferenceSurface::OpenAi, request_id, error))
}

async fn ephemeral_image_file(
    State(state): State<ServerState>,
    Path(token): Path<String>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    let (_provider_id, _share_guard) =
        validate_router_asset_surface(&state, &headers, AppKind::Codex, token.starts_with("chat-"))
            .await
            .map_err(|error| {
                InferenceApiError::proxy(InferenceSurface::OpenAi, request_id.clone(), error)
            })?;
    let chat = token
        .strip_prefix("chat-")
        .filter(|_| crate::image_store::chat_storage_enabled())
        .and_then(|request| {
            crate::image_store::chat_scope(
                headers.get("x-tokenswitch-share-id")?.to_str().ok()?,
                headers.get("x-tokenswitch-user-email")?.to_str().ok()?,
                request,
            )
        });
    if chat.is_none() && (token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let mode = if method == Method::HEAD {
        crate::image_store::ImageCapabilityRead::Head
    } else {
        crate::image_store::ImageCapabilityRead::Body
    };
    let result = match chat {
        Some(scope) => state.chat_image(scope, mode).await,
        None => state.image_capability(token, mode).await,
    };
    let image = match result {
        Ok(Some(image)) => image,
        Ok(None) => return Ok(StatusCode::NOT_FOUND.into_response()),
        Err(error) if error.is::<crate::image_store::ImageCapabilityCapacityError>() => {
            return Err(InferenceApiError::proxy(
                InferenceSurface::OpenAi,
                request_id,
                proxy::ProxyError::request_memory_exhausted(),
            ));
        }
        Err(error) => {
            tracing::error!(error = %error, "image capability read failed");
            return Ok(StatusCode::INTERNAL_SERVER_ERROR.into_response());
        }
    };
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from(image.data)
    };
    let mut response = Response::new(body);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        image
            .mime_type
            .parse()
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&image.byte_length.to_string())
            .unwrap_or_else(|_| HeaderValue::from_static("0")),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store, max-age=0"),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("inline"),
    );
    response.headers_mut().insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    response.headers_mut().insert(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("cross-origin"),
    );
    Ok(response)
}

async fn proxy_images_edits(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    proxy::forward_images_edits(state, headers, body)
        .await
        .map_err(|error| InferenceApiError::proxy(InferenceSurface::OpenAi, request_id, error))
}

async fn proxy_grok_videos_generations(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    proxy::forward_grok_media(
        state,
        Method::POST,
        "/videos/generations".to_string(),
        headers,
        body,
    )
    .await
    .map_err(|error| InferenceApiError::proxy(InferenceSurface::OpenAi, request_id, error))
}

async fn proxy_response_resource(
    State(state): State<ServerState>,
    RawQuery(query): RawQuery,
    method: Method,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, InferenceApiError> {
    let request = inference_request_id(&headers);
    proxy::lookup_response(state, headers, id, method, query.as_deref())
        .await
        .map_err(|error| InferenceApiError::proxy(InferenceSurface::OpenAi, request, error))
}

async fn proxy_video_content(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, InferenceApiError> {
    let request = inference_request_id(&headers);
    proxy::forward_grok_media(
        state,
        Method::GET,
        format!("/videos/{id}/content"),
        headers,
        Bytes::new(),
    )
    .await
    .map_err(|error| InferenceApiError::proxy(InferenceSurface::OpenAi, request, error))
}

async fn muse_media_content(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, InferenceApiError> {
    let request = inference_request_id(&headers);
    proxy::muse_media_lookup(state, headers, id, "content")
        .await
        .map_err(|e| InferenceApiError::proxy(InferenceSurface::OpenAi, request, e))
}
async fn muse_media_status(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, InferenceApiError> {
    let request = inference_request_id(&headers);
    proxy::muse_media_lookup(state, headers, id, "status")
        .await
        .map_err(|e| InferenceApiError::proxy(InferenceSurface::OpenAi, request, e))
}
async fn muse_media_cancel(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, InferenceApiError> {
    let request = inference_request_id(&headers);
    proxy::muse_media_lookup(state, headers, id, "cancel")
        .await
        .map_err(|e| InferenceApiError::proxy(InferenceSurface::OpenAi, request, e))
}

async fn proxy_grok_video_status(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(request_id): Path<String>,
) -> Result<Response, InferenceApiError> {
    let ingress_request_id = inference_request_id(&headers);
    proxy::forward_grok_media(
        state,
        Method::GET,
        format!("/videos/{request_id}"),
        headers,
        Bytes::new(),
    )
    .await
    .map_err(|error| InferenceApiError::proxy(InferenceSurface::OpenAi, ingress_request_id, error))
}

async fn proxy_gemini_model_action(
    state: State<ServerState>,
    Path(path): Path<String>,
    query: RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, InferenceApiError> {
    proxy_gemini(
        Method::POST,
        state,
        Path(format!("models/{path}")),
        query,
        headers,
        body,
    )
    .await
}

async fn proxy_gemini(
    method: Method,
    State(state): State<ServerState>,
    Path(mut path): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, InferenceApiError> {
    let request_id = inference_request_id(&headers);
    if method == Method::GET {
        if let Some(response) = gemini_models_response(&state, &headers, &path)
            .await
            .map_err(|error| {
                InferenceApiError::proxy(InferenceSurface::Gemini, request_id.clone(), error)
            })?
        {
            return Ok(response);
        }
    }
    if method != Method::POST {
        return Err(InferenceApiError::proxy(
            InferenceSurface::Gemini,
            request_id,
            proxy::ProxyError {
                status: StatusCode::METHOD_NOT_ALLOWED,
                message: "Gemini inference requires POST".into(),
            },
        ));
    }
    // Axum has decoded the path. Reject embedded delimiters before adding a wire query.
    if path.contains(['?', '#']) {
        return Err(InferenceApiError::proxy(
            InferenceSurface::Gemini,
            request_id,
            proxy::ProxyError {
                status: StatusCode::BAD_REQUEST,
                message: "invalid Gemini action path".into(),
            },
        ));
    }
    if path.ends_with(":streamGenerateContent")
        && query.as_deref().is_some_and(|s| {
            url::form_urlencoded::parse(s.as_bytes()).any(|(k, v)| k == "alt" && v == "sse")
        })
    {
        path.push_str("?alt=sse");
    }
    proxy::forward(state, ProxyRoute::Gemini, Some(path), headers, body)
        .await
        .map_err(|error| InferenceApiError::proxy(InferenceSurface::Gemini, request_id, error))
}

async fn web_dist_missing() -> impl IntoResponse {
    web_dist_missing_response()
}

pub fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

pub(crate) fn parse_app_kind(value: &str) -> Result<AppKind, ApiError> {
    parse_supported_app_kind(value).ok_or_else(|| ApiError::bad_request("invalid appType"))
}

pub(crate) fn parse_supported_app_kind(value: &str) -> Option<AppKind> {
    match value.trim().to_ascii_lowercase().as_str() {
        "claude" | "claude-desktop" => Some(AppKind::Claude),
        "codex" | "omo" | "omo_slim" => Some(AppKind::Codex),
        "gemini" => Some(AppKind::Gemini),
        "opencode" | "openclaw" | "hermes" => None,
        _ => None,
    }
}

fn web_arg_app_for_read(args: &Value) -> Result<Option<AppKind>, ApiError> {
    let app = web_arg_string_any(args, &["appType", "app", "app_type"])?;
    if parse_supported_app_kind(&app).is_none()
        && !matches!(
            app.trim().to_ascii_lowercase().as_str(),
            "opencode" | "openclaw" | "hermes"
        )
    {
        return Err(ApiError::bad_request("invalid appType"));
    }
    Ok(parse_supported_app_kind(&app))
}

fn web_arg_common_config_app_type(args: &Value) -> Result<&'static str, ApiError> {
    let app = web_arg_string_any(args, &["appType", "app", "app_type"])?;
    ui_settings::normalize_common_config_app_type(&app)
        .ok_or_else(|| ApiError::bad_request("invalid appType"))
}

fn default_account_login_redirect_uri(state: &ServerState) -> String {
    format!(
        "http://localhost:{}/api/accounts/login/callback",
        state.bind_addr.port()
    )
}

fn redact_oauth_login_finish(mut finish: OAuthLoginFinish) -> OAuthLoginFinish {
    if let Some(request) = finish.token_request.take() {
        finish.token_request = Some(redact_oauth_request(request));
    }
    finish
}

fn oauth_login_api_error(error: OAuthLoginError) -> ApiError {
    match error {
        OAuthLoginError::Unsupported(message) => ApiError::not_implemented(message),
        OAuthLoginError::ReauthorizationMismatch => accounts::reauthorization_mismatch(),
        OAuthLoginError::PrincipalMismatch => ApiError::forbidden(error.to_string()),
        OAuthLoginError::RequestShape(message) => {
            let code = match message.as_str() {
                "state mismatch" | "Grok callback state does not match the login session" => {
                    "provider_oauth_state_mismatch"
                }
                "oauth callback state is required"
                | "authorization code is empty; paste the full code from platform.claude.com"
                | "authorization code format is invalid: missing code segment"
                | "Grok authorization input is empty; paste the full callback URL, query string, or code"
                | "Grok callback URL/query is missing code" => "provider_oauth_code_invalid",
                _ => return ApiError::bad_request(message),
            };
            ApiError::bad_request_code(code, message)
        }
        OAuthLoginError::MissingCode => {
            ApiError::bad_request_code("provider_oauth_code_invalid", error.to_string())
        }
        OAuthLoginError::StateMismatch | OAuthLoginError::ProviderMismatch => {
            ApiError::bad_request_code("provider_oauth_state_mismatch", error.to_string())
        }
        OAuthLoginError::Expired
        | OAuthLoginError::NotFound
        | OAuthLoginError::AlreadyConsumed
        | OAuthLoginError::Cancelled
        | OAuthLoginError::InvalidTransition => {
            ApiError::conflict_code("provider_oauth_flow_expired", error.to_string())
        }
    }
}

fn fixtures_for_app(
    coverage: &ProviderCoverage,
    app: AppKind,
) -> Vec<crate::api::web::coverage::ProviderFixture> {
    match app {
        AppKind::Claude => coverage.fixtures.claude.clone(),
        AppKind::Codex => coverage.fixtures.codex.clone(),
        AppKind::Gemini => coverage.fixtures.gemini.clone(),
    }
}

async fn debug_api(
    State(state): State<ServerState>,
    headers: HeaderMap,
    method: axum::http::Method,
    axum::extract::Path(path): axum::extract::Path<String>,
    axum::extract::Query(query): axum::extract::Query<crate::debug_capture::Wait>,
    body: bytes::Bytes,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    // Only the installation owner, signed in through the Router, may read
    // captured bodies. Tenants, other Router users and API tokens may not.
    let Some(owner) = state.config.read().await.owner.email.clone() else {
        return axum::http::StatusCode::FORBIDDEN.into_response();
    };
    let owner_window = matches!(
        session::resolve_web_admin_principal(&state, &headers).await,
        Ok(Some(principal))
            if principal.source == session::WebPrincipalSource::Router
                && principal.user_email().eq_ignore_ascii_case(&owner)
    );
    if state.market_workspace.management_locked() || !owner_window {
        return axum::http::StatusCode::FORBIDDEN.into_response();
    }
    crate::debug_capture::api(
        &state.config_dir,
        &owner,
        method,
        path,
        query,
        body,
        crate::proxy::debug_replay,
    )
    .await
    .into_response()
}
