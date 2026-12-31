use super::*;

use serde::{Deserialize, Serialize};

use crate::client_tunnel_provision::{
    check_router_reachable, check_subdomain_for_router_outcome, suggest_client_tunnel_subdomain,
    RouterReachabilityOutcome, SuggestSubdomainOutcome,
};
use crate::domain::settings::config::{
    ServerConfig, SetupInput, SetupOptions, UpgradePolicyConfig,
};
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct SetupSubdomainCheckRequest {
    pub(in crate::api) router_url: String,
    pub(in crate::api) subdomain: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct SetupSubdomainCheckResponse {
    pub(in crate::api) ok: bool,
    pub(in crate::api) available: bool,
    pub(in crate::api) checked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api) reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct SetupRouterCheckRequest {
    pub(in crate::api) router_url: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct SetupSuggestSubdomainRequest {
    pub(in crate::api) router_url: String,
}

pub(in crate::api) async fn setup_check_router(
    State(state): State<ServerState>,
    Json(input): Json<SetupRouterCheckRequest>,
) -> Result<Json<RouterReachabilityOutcome>, ApiError> {
    if state.config.read().await.is_initialized() {
        return Err(ApiError::conflict_code(
            "setup_already_complete",
            "server setup is already complete",
        ));
    }
    let router_url =
        ServerConfig::preview_router_url(&input.router_url).map_err(ApiError::bad_request)?;
    let outcome = check_router_reachable(&state, &router_url).await?;
    Ok(Json(outcome))
}

pub(in crate::api) async fn setup_suggest_subdomain(
    State(state): State<ServerState>,
    Json(input): Json<SetupSuggestSubdomainRequest>,
) -> Result<Json<SuggestSubdomainOutcome>, ApiError> {
    if state.config.read().await.is_initialized() {
        return Err(ApiError::conflict_code(
            "setup_already_complete",
            "server setup is already complete",
        ));
    }
    let router_url =
        ServerConfig::preview_router_url(&input.router_url).map_err(ApiError::bad_request)?;
    let outcome = suggest_client_tunnel_subdomain(&state, &router_url, None).await?;
    Ok(Json(outcome))
}

pub(in crate::api) async fn setup_check_subdomain(
    State(state): State<ServerState>,
    Json(input): Json<SetupSubdomainCheckRequest>,
) -> Result<Json<SetupSubdomainCheckResponse>, ApiError> {
    if state.config.read().await.is_initialized() {
        return Err(ApiError::conflict_code(
            "setup_already_complete",
            "server setup is already complete",
        ));
    }
    let subdomain =
        ServerConfig::preview_client_subdomain(&input.subdomain).map_err(ApiError::bad_request)?;
    let router_url =
        ServerConfig::preview_router_url(&input.router_url).map_err(ApiError::bad_request)?;
    let availability =
        check_subdomain_for_router_outcome(&state, &router_url, &subdomain, None, None).await?;
    Ok(Json(SetupSubdomainCheckResponse {
        ok: true,
        available: availability.available,
        checked: availability.checked,
        reason: availability.reason,
    }))
}

pub(in crate::api) async fn setup_status(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<SetupStatusResponse>, ApiError> {
    let owner = owner_session(&state, &headers).await?;
    let config = state.config.read().await;
    let mut status = SetupStatusResponse::from_config(&config);
    if !owner {
        status.owner_email = None;
    }
    Ok(Json(status))
}

async fn owner_session(state: &ServerState, headers: &HeaderMap) -> Result<bool, ApiError> {
    Ok(resolve_web_admin_principal(state, headers)
        .await?
        .is_some_and(|principal| principal.source != session::WebPrincipalSource::LeaseTenant))
}

async fn run_setup(
    state: &ServerState,
    input: SetupInput,
    exec: crate::setup::SetupExecution,
) -> Result<Json<SetupResponse>, ApiError> {
    let outcome = crate::setup::complete_setup(state, input, exec).await?;
    Ok(Json(SetupResponse::from_outcome(outcome)))
}

pub(in crate::api) async fn setup_validate(
    State(state): State<ServerState>,
    Json(mut input): Json<SetupInput>,
) -> Result<Json<SetupResponse>, ApiError> {
    if state.config.read().await.is_initialized() {
        return Err(ApiError::conflict_code(
            "setup_already_complete",
            "server setup is already complete",
        ));
    }
    input.options = Some(SetupOptions {
        dry_run: true,
        ..input.options.unwrap_or_default()
    });
    run_setup(
        &state,
        input,
        crate::setup::SetupExecution {
            start_client_tunnel: false,
            skip_router_claim: true,
            ..Default::default()
        },
    )
    .await
}

pub(in crate::api) async fn setup_bootstrap(
    State(state): State<ServerState>,
    Json(input): Json<SetupInput>,
) -> Result<Json<SetupResponse>, ApiError> {
    run_setup(&state, input, crate::setup::SetupExecution::default()).await
}

pub(in crate::api) async fn setup(
    State(state): State<ServerState>,
    Json(input): Json<SetupInput>,
) -> Result<Json<SetupResponse>, ApiError> {
    run_setup(&state, input, crate::setup::SetupExecution::default()).await
}

pub(in crate::api) async fn login(
    State(state): State<ServerState>,
    Json(input): Json<LoginRequest>,
) -> Result<Json<LoginResponse>, ApiError> {
    let config = state.config.read().await.credential_snapshot();
    if !config.is_initialized() {
        return Err(ApiError::forbidden("setup is required before login"));
    }
    // Only the local API token signs in here. Owners sign in on the Router.
    if input.method != "api_token" {
        return Err(local_sign_in_removed_error());
    }
    let api_token = input
        .api_token
        .ok_or_else(|| ApiError::bad_request("api token is required"))?;
    let check = config.clone();
    if !edge::hash_work(config.auth.api_token_hash.as_deref(), move || {
        check.verify_api_token(&api_token)
    })
    .await?
    {
        return Err(ApiError::unauthorized("invalid api token"));
    }
    let _current = edge::recheck(&state, &config).await?;
    Ok(Json(issue_login_response(&state).await))
}

fn local_sign_in_removed_error() -> ApiError {
    let mut error = ApiError::new(
        StatusCode::GONE,
        "Clients have no local password or email sign-in. Open the Client URL to sign in on the Router.",
    );
    error.code = Some("client_sign_in_moved");
    error
}

/// Answers the password and email sign-in routes older Web bundles and
/// scripts still call. Every Client sign-in now happens on the Router.
pub(in crate::api) async fn local_sign_in_removed() -> Result<Json<Value>, ApiError> {
    Err(local_sign_in_removed_error())
}

pub(in crate::api) async fn web_auth_methods(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<crate::domain::web_auth::AuthMethods>, ApiError> {
    let owner = owner_session(&state, &headers).await?;
    let config = state.config.read().await;
    let mut methods = crate::domain::web_auth::auth_methods(&config);
    if !owner {
        methods.owner_email = None;
    }
    Ok(Json(methods))
}

pub(in crate::api) async fn ensure_email_router_config(
    state: &ServerState,
) -> Result<ServerConfig, ApiError> {
    let mut config = state.config.read().await.clone();
    if !config.is_initialized() {
        return Err(ApiError::forbidden("setup is required before email login"));
    }
    if config.has_registered_router_identity() {
        return Ok(config);
    }

    match state.register_router_installation().await {
        Ok(_) => {
            config = state.config_snapshot().await;
            state
                .complete_router_registration_control_plane("email_login_registration")
                .await
                .map_err(ApiError::internal)?;
            Ok(config)
        }
        Err(error) => {
            state
                .mutate_shares_immediate(|shares| {
                    shares.router_registered = false;
                    shares.last_router_error = Some(error.to_string());
                })
                .await
                .map_err(ApiError::internal)?;
            Err(ApiError::bad_gateway(format!(
                "router installation register failed: {error}"
            )))
        }
    }
}

pub(in crate::api) fn require_configured_owner_email(
    config: &ServerConfig,
    email: &str,
) -> Result<String, ApiError> {
    let email =
        crate::clients::router::email_auth::normalize_email(email).map_err(map_email_auth_error)?;
    let owner_email = config
        .owner
        .email
        .as_deref()
        .ok_or_else(|| ApiError::forbidden("owner email is not configured"))?
        .trim()
        .to_ascii_lowercase();
    if owner_email != email {
        return Err(ApiError::unauthorized(
            "email does not match configured owner email",
        ));
    }
    Ok(email)
}

pub(crate) async fn issue_login_response(state: &ServerState) -> LoginResponse {
    remember_session(state, generate_session_token()).await
}
async fn remember_session(state: &ServerState, token: String) -> LoginResponse {
    state
        .push_session(Session {
            token: token.clone(),
        })
        .await;
    LoginResponse {
        ok: true,
        token,
        token_type: "bearer",
    }
}

/// The verified installation owner, signed in through the Router. Tenants,
/// other Router users and local API tokens are refused.
pub(super) async fn require_installation_owner(
    state: &ServerState,
    headers: &HeaderMap,
    config: &ServerConfig,
) -> Result<(), ApiError> {
    let actor = require_web_admin_session(state, headers).await?;
    if !matches!(
        actor.source,
        crate::api::session::WebPrincipalSource::Router
    ) || !config
        .owner
        .email
        .as_deref()
        .is_some_and(|owner| owner.eq_ignore_ascii_case(actor.user_email()))
    {
        return Err(ApiError::forbidden(
            "Open the Client URL and sign in on the Router as its owner",
        ));
    }
    Ok(())
}

pub(in crate::api) async fn rotate_api_token(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<ApiTokenResponse>, ApiError> {
    let previous = state.config.read().await.credential_snapshot();
    require_session(&state, &headers).await?;
    let mut next = previous.clone();
    let (next, api_token) = edge::hash_work(None, move || {
        let token = generate_session_token();
        next.set_api_token(&token)?;
        anyhow::Ok((next, token))
    })
    .await?
    .map_err(ApiError::internal)?;
    state
        .publish_credentials(previous, next)
        .await
        .map_err(ApiError::internal)?;
    Ok(Json(ApiTokenResponse {
        ok: true,
        api_token,
    }))
}

pub(in crate::api) async fn auth_me(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<AuthMeResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let config = state.config.read().await;
    Ok(Json(AuthMeResponse {
        ok: true,
        owner_email: config.owner.email.clone(),
    }))
}

pub(in crate::api) async fn config_snapshot(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<ConfigSnapshotResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let config = state.config.read().await;
    Ok(Json(ConfigSnapshotResponse::from_config(&config)))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct UpgradePolicyResponse {
    pub delegate_upgrade_to_router_owner: bool,
    pub auto_upgrade_enabled: bool,
    pub auto_upgrade_check_interval_minutes: u64,
}

impl From<UpgradePolicyConfig> for UpgradePolicyResponse {
    fn from(policy: UpgradePolicyConfig) -> Self {
        Self {
            delegate_upgrade_to_router_owner: policy.delegate_upgrade_to_router_owner,
            auto_upgrade_enabled: policy.auto_upgrade_enabled,
            auto_upgrade_check_interval_minutes: policy.auto_upgrade_check_interval_minutes,
        }
    }
}

pub(in crate::api) async fn upgrade_policy_snapshot(state: &ServerState) -> serde_json::Value {
    let config = state.config.read().await;
    serde_json::to_value(UpgradePolicyResponse::from(
        config.upgrade_policy.clone().normalize(),
    ))
    .unwrap_or_else(|_| serde_json::json!({}))
}

pub(in crate::api) async fn save_upgrade_policy(
    state: &ServerState,
    headers: HeaderMap,
    value: serde_json::Value,
) -> Result<UpgradePolicyResponse, ApiError> {
    // The owner through the Router, or a local API token. Never a tenant.
    let actor = require_web_admin_session(state, &headers).await?;
    let owner = state.config.read().await.owner.email.clone();
    let allowed = match actor.source {
        crate::api::session::WebPrincipalSource::LocalOwner => true,
        crate::api::session::WebPrincipalSource::Router => owner
            .as_deref()
            .is_some_and(|owner| owner.eq_ignore_ascii_case(actor.user_email())),
        crate::api::session::WebPrincipalSource::LeaseTenant => false,
    };
    if !allowed {
        return Err(ApiError::forbidden(
            "only the Client owner can change this setting",
        ));
    }
    let policy: UpgradePolicyConfig = serde_json::from_value(value)
        .map_err(|error| ApiError::bad_request(format!("invalid upgrade policy: {error}")))?;
    state
        .set_upgrade_policy(policy.normalize())
        .await
        .map_err(ApiError::internal)?;
    if let Err(error) = crate::state::report_installation_upgrade_status(state).await {
        tracing::warn!(error = %error, "report installation upgrade status failed");
    }
    let config = state.config.read().await;
    Ok(UpgradePolicyResponse::from(
        config.upgrade_policy.clone().normalize(),
    ))
}
