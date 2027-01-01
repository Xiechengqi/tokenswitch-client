use axum::http::{HeaderMap, StatusCode};
use serde_json::{json, Value};

use crate::clients::oauth::devin::{self as oauth, DevinAuthClient, DevinAuthError, DevinSession};
use crate::domain::accounts::managers::{manager_for, AccountManager};
use crate::domain::devin;
use crate::domain::providers::model::ProviderType;
use crate::infra::time::now_ms;
use crate::state::{DevinAccountVersion, ServerState};

use super::{error::ApiError, session::require_web_admin_session};

pub(super) async fn start_login(
    state: &ServerState,
    headers: &HeaderMap,
    request: super::ReauthorizationRequest,
) -> Result<Value, ApiError> {
    let principal = require_web_admin_session(state, headers)
        .await?
        .login_owner(request.account_id.is_some());
    let _guard = state.lock_managed_auth_operations().await;
    let expected = target_account(state, request.account_id.as_deref()).await?;
    if request
        .auth_identity_generation
        .is_some_and(|g| expected.as_ref().is_none_or(|v| v.auth_generation != g))
    {
        return Err(super::accounts::reauthorization_mismatch());
    }
    let authorization = oauth::DevinAuthorization::new_manual();
    let flow_id = authorization.state().to_owned();
    let url = authorization.url().as_str().to_owned();
    state
        .start_devin_login(principal, authorization, expected, now_ms() as i64)
        .await;
    Ok(json!({
        "flow": "web_paste",
        "provider": "devin_oauth",
        "device_code": flow_id,
        "user_code": "",
        "verification_uri": url,
        "expires_in": 300,
        "interval": 0,
        "requires_code": true
    }))
}

pub(super) async fn cancel_login(
    state: &ServerState,
    headers: &HeaderMap,
    flow_id: &str,
) -> Result<Value, ApiError> {
    let principal = require_web_admin_session(state, headers)
        .await?
        .oauth_binding_id();
    let _guard = state.lock_managed_auth_operations().await;
    let cancelled = state
        .close_devin_login(&principal, flow_id, now_ms() as i64)
        .await
        .is_some();
    Ok(json!({"ok": true, "cancelled": cancelled}))
}

pub(super) async fn complete_login(
    state: &ServerState,
    headers: &HeaderMap,
    flow_id: &str,
    code: &str,
) -> Result<String, ApiError> {
    let principal = require_web_admin_session(state, headers)
        .await?
        .oauth_binding_id();
    let authorization = state
        .take_devin_authorization(&principal, flow_id, now_ms() as i64)
        .await
        .ok_or_else(|| {
            ApiError::conflict(
                "Devin authorization expired, was replaced, or was already submitted",
            )
        })?;
    let result = async {
        let client = DevinAuthClient::new().map_err(auth_error)?;
        let session = client
            .exchange(authorization, code)
            .await
            .map_err(|error| match error {
                DevinAuthError::Status(
                    StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN,
                ) => ApiError::bad_request_code(
                    "provider_oauth_code_rejected",
                    auth_error(error).message,
                ),
                _ => auth_error(error),
            })?;
        let identity = client.identity(&session).await.map_err(|error| {
            if matches!(error, DevinAuthError::MissingIdentity) {
                return ApiError::bad_request_code(
                    "provider_oauth_account_missing",
                    error.to_string(),
                );
            }
            auth_error(error)
        })?;
        let id = devin::account_id(&identity.user_id, &identity.org_id);
        let (observed, fingerprint) = account_snapshot(state, &id).await;
        let status = verify_user_status(&client, &session, &identity.user_id, &fingerprint).await?;
        let record = oauth::account_input(session, identity, fingerprint, status, now_ms() as i64);
        revalidate_principal(state, headers, &principal).await?;
        let _guard = state.lock_managed_auth_operations().await;
        let expected = state
            .close_devin_login(&principal, flow_id, now_ms() as i64)
            .await
            .ok_or_else(|| ApiError::conflict("Devin authorization expired or was replaced"))?;
        save_account(state, expected.or(observed), record).await
    }
    .await;
    if result.is_err() {
        let _guard = state.lock_managed_auth_operations().await;
        state
            .close_devin_login(&principal, flow_id, now_ms() as i64)
            .await;
    }
    result
}

pub(super) async fn import_session(
    state: &ServerState,
    headers: &HeaderMap,
    value: &str,
    account_id: Option<&str>,
) -> Result<String, ApiError> {
    let principal = require_web_admin_session(state, headers)
        .await?
        .oauth_binding_id();
    let expected = target_account(state, account_id).await?;
    let session =
        DevinSession::parse(value).ok_or_else(|| auth_error(DevinAuthError::InvalidToken))?;
    let client = DevinAuthClient::new().map_err(auth_error)?;
    let identity = client.identity(&session).await.map_err(auth_error)?;
    let id = devin::account_id(&identity.user_id, &identity.org_id);
    let (observed, fingerprint) = account_snapshot(state, &id).await;
    let status = verify_user_status(&client, &session, &identity.user_id, &fingerprint).await?;
    let record = oauth::account_input(session, identity, fingerprint, status, now_ms() as i64);
    revalidate_principal(state, headers, &principal).await?;
    let _guard = state.lock_managed_auth_operations().await;
    save_account(state, expected.or(observed), record).await
}

async fn revalidate_principal(
    state: &ServerState,
    headers: &HeaderMap,
    expected: &str,
) -> Result<(), ApiError> {
    let principal = require_web_admin_session(state, headers).await?;
    if principal.oauth_binding_id() != expected {
        return Err(ApiError::conflict("Devin authorization owner changed"));
    }
    Ok(())
}

async fn target_account(
    state: &ServerState,
    account_id: Option<&str>,
) -> Result<Option<DevinAccountVersion>, ApiError> {
    let Some(id) = account_id else {
        return Ok(None);
    };
    state
        .find_account_for_provider_with_incarnation(ProviderType::DevinOAuth, id)
        .await
        .map(|(account, incarnation)| Some(DevinAccountVersion::new(&account, incarnation)))
        .ok_or_else(|| ApiError::not_found("Devin Account was not found"))
}

async fn account_snapshot(state: &ServerState, id: &str) -> (Option<DevinAccountVersion>, String) {
    let account = state
        .find_account_for_provider_with_incarnation(ProviderType::DevinOAuth, id)
        .await;
    let fingerprint = account
        .as_ref()
        .and_then(|(account, _)| devin::account_fingerprint(account))
        .map_or_else(oauth::new_device_fingerprint, str::to_owned);
    let version =
        account.map(|(account, incarnation)| DevinAccountVersion::new(&account, incarnation));
    (version, fingerprint)
}

async fn verify_user_status(
    client: &DevinAuthClient,
    session: &DevinSession,
    user_id: &str,
    fingerprint: &str,
) -> Result<Option<oauth::DevinUserStatus>, ApiError> {
    match client.user_status(session, fingerprint).await {
        Ok(status) => {
            if status
                .user_id
                .as_deref()
                .filter(|id| !id.is_empty())
                .is_some_and(|id| id != user_id)
            {
                return Err(ApiError::bad_gateway(
                    "Devin account identity differs between profile and status",
                ));
            }
            Ok(Some(status))
        }
        Err(error @ DevinAuthError::Status(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)) => {
            Err(auth_error(error))
        }
        Err(_) => Ok(None),
    }
}

async fn save_account(
    state: &ServerState,
    expected: Option<DevinAccountVersion>,
    record: crate::domain::accounts::store::UpsertAccountInput,
) -> Result<String, ApiError> {
    state
        .try_mutate_accounts_immediate(|store| {
            let id = record
                .id
                .as_deref()
                .ok_or_else(|| ApiError::bad_request("missing Devin account identity"))?;
            let version = store
                .find_for_provider(ProviderType::DevinOAuth, Some(id))
                .zip(store.account_incarnation(id))
                .map(|(account, incarnation)| DevinAccountVersion::new(account, incarnation));
            if version != expected {
                return Err(super::accounts::reauthorization_mismatch());
            }
            let account = manager_for(ProviderType::DevinOAuth)
                .finish_login(store, record)
                .map_err(ApiError::bad_request)?;
            if expected.is_some_and(|v| {
                v.id != account.id
                    || v.auth_generation != account.auth_identity_generation
                    || store.account_incarnation(&account.id) != Some(v.incarnation)
            }) {
                return Err(super::accounts::reauthorization_mismatch());
            }
            Ok(account.id)
        })
        .await
        .map_err(super::map_account_write_error)?
}

fn auth_error(error: DevinAuthError) -> ApiError {
    match error {
        DevinAuthError::InvalidCode => {
            ApiError::bad_request_code("provider_oauth_code_invalid", error.to_string())
        }
        DevinAuthError::InvalidToken => ApiError::bad_request(error),
        DevinAuthError::Status(
            StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN,
        ) => ApiError::bad_request(
            "Devin rejected the authorization. Start a new login or use a valid session.",
        ),
        DevinAuthError::Status(StatusCode::TOO_MANY_REQUESTS) => {
            ApiError::new(StatusCode::TOO_MANY_REQUESTS, error.to_string())
        }
        _ => ApiError::bad_gateway(error),
    }
}
