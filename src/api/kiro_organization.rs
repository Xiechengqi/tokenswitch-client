use super::*;
use crate::clients::oauth::kiro::enterprise::{self, Step, Target};
use crate::domain::accounts::store::{AccountStore, UpsertAccountInput};

const PRODUCT: ProviderType = ProviderType::KiroOAuth;

fn mismatch() -> ApiError {
    ApiError::conflict_code(
        "provider_reauthorization_mismatch",
        "Kiro reauthorization requires the same verified organization and user",
    )
}
fn inactive() -> ApiError {
    ApiError::unauthorized("Kiro login expired, cancelled or already submitted")
}

pub(super) async fn start(
    state: &ServerState,
    headers: &HeaderMap,
    request: ReauthorizationRequest,
) -> Result<Value, ApiError> {
    let principal = require_web_admin_session(state, headers)
        .await?
        .login_owner(request.account_id.is_some());
    let now = now_ms() as i64;
    let guard = state.lock_managed_auth_operations().await;
    let target = if let Some(id) = request.account_id {
        let accounts = state.accounts_snapshot().await;
        let account = accounts
            .find_for_provider(PRODUCT, Some(&id))
            .filter(|a| {
                request
                    .auth_identity_generation
                    .is_none_or(|g| g == a.auth_identity_generation)
            })
            .ok_or_else(mismatch)?;
        if !crate::domain::providers::kiro::is_enterprise_auth_method(
            crate::clients::oauth::kiro::account_auth_kind(account),
        ) {
            return Err(mismatch());
        }
        Some(Target {
            incarnation: accounts.account_incarnation(&id).ok_or_else(mismatch)?,
            identity: account.auth_identity_generation,
            generation: account.token_refresh_generation,
            id,
        })
    } else {
        None
    };
    let (code, url, flow) = enterprise::start(now, target);
    if !state
        .try_bind_device_flow_principal_bounded(
            PRODUCT,
            code.clone(),
            principal,
            flow.expires,
            now,
            crate::state::DeviceFlowPrincipalLimits::new(4, 256),
        )
        .await
    {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too many pending Kiro logins",
        ));
    }
    state
        .save_kiro_organization_flow(&guard, &code, flow, now)
        .await;
    Ok(
        json!({"device_code":code,"verification_uri":url,"expires_in":enterprise::TTL_MS/1000,"stage":"portal"}),
    )
}

fn bind_target(
    store: &AccountStore,
    target: &Target,
    input: &mut UpsertAccountInput,
) -> Result<(), ApiError> {
    use crate::clients::oauth::kiro_device::string_at;
    let old = store
        .find_for_provider(PRODUCT, Some(&target.id))
        .filter(|a| {
            a.auth_identity_generation == target.identity
                && a.token_refresh_generation == target.generation
                && store.account_incarnation(&target.id) == Some(target.incarnation)
        })
        .ok_or_else(mismatch)?;
    let get = |profile: Option<&Value>, raw: Option<&Value>, paths: &[&str]| {
        paths.iter().find_map(|p| {
            [profile, raw]
                .into_iter()
                .flatten()
                .find_map(|v| string_at(v, &[p]))
        })
    };
    let previous = |paths: &[&str]| get(old.profile.as_ref(), old.raw.as_ref(), paths);
    let current = |paths: &[&str]| get(input.profile.as_ref(), input.raw.as_ref(), paths);
    for path in ["/profileArn", "/authMethod", "/issuerUrl"] {
        let left = previous(&[path]).ok_or_else(mismatch)?;
        let right = current(&[path]).ok_or_else(mismatch)?;
        if left.trim_end_matches('/') != right.trim_end_matches('/') {
            return Err(mismatch());
        }
    }
    // Email, the local record ID and the organization profile are not user IDs.
    let mut matched = false;
    for paths in [
        &["/sub", "/tokenResponse/sub"][..],
        &[
            "/userId",
            "/user_id",
            "/tokenResponse/userId",
            "/tokenResponse/user_id",
            "/kiroUsageLimits/userInfo/userId",
            "/kiroUsageLimits/userId",
        ][..],
    ] {
        if let Some(expected) = previous(paths) {
            if current(paths).as_ref() != Some(&expected) {
                return Err(mismatch());
            }
            matched = true;
        }
    }
    if !matched {
        return Err(mismatch());
    }
    input.id = Some(target.id.clone());
    if let Some(profile) = input.profile.as_mut() {
        profile["accountId"] = json!(target.id);
    }
    Ok(())
}

pub(super) async fn advance(
    state: &ServerState,
    headers: &HeaderMap,
    code: &str,
    callback: &str,
) -> Result<Value, ApiError> {
    let principal = require_web_admin_session(state, headers)
        .await?
        .oauth_binding_id();
    let now = now_ms() as i64;
    let flow = {
        let guard = state.lock_managed_auth_operations().await;
        if !state
            .device_flow_is_owned_by(PRODUCT, code, &principal, now)
            .await
        {
            return Err(inactive());
        }
        state
            .take_kiro_organization_flow(&guard, code, now)
            .await
            .ok_or_else(inactive)?
    };
    let target = flow.target.clone();
    let step = enterprise::advance(flow, callback, now).await;
    let guard = state.lock_managed_auth_operations().await;
    let now = now_ms() as i64;
    if !state
        .device_flow_is_owned_by(PRODUCT, code, &principal, now)
        .await
    {
        return Err(inactive());
    }
    let result = match step {
        Ok(Step::Authorize(url, next)) => {
            let ttl = next.expires.saturating_sub(now) / 1000;
            state
                .save_kiro_organization_flow(&guard, code, *next, now)
                .await;
            return Ok(
                json!({"device_code":code,"verification_uri":url,"expires_in":ttl,"stage":"organization"}),
            );
        }
        Ok(Step::Complete(mut input)) => state
            .try_mutate_accounts_immediate(|store| {
                if let Some(target) = &target {
                    bind_target(store, target, &mut input)?;
                }
                let account = manager_for(PRODUCT)
                    .finish_login(store, *input)
                    .map_err(ApiError::bad_request)?;
                if target.is_some_and(|t| {
                    t.id != account.id
                        || t.identity != account.auth_identity_generation
                        || store.account_incarnation(&account.id) != Some(t.incarnation)
                }) {
                    return Err(mismatch());
                }
                Ok(account)
            })
            .await
            .map_err(map_account_write_error)
            .and_then(|r| r),
        Err(error) => Err(account_refresh_api_error(error)),
    };
    state
        .remove_device_flow_for_principal_under_managed_auth_guard(
            &guard, PRODUCT, code, &principal, now,
        )
        .await;
    let account = result?;
    Ok(json!({"stage":"complete","accountId":account.id}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kiro_reauthorization_requires_user_issuer_profile_and_live_incarnation() {
        let mut store = AccountStore::default();
        let login:UpsertAccountInput=serde_json::from_value(json!({
            "providerType":"kiro_oauth","id":"original","accessToken":"token","refreshToken":"original-refresh",
            "email":"example@example.org",
            "profile":{"profileArn":"arn:aws:codewhisperer:us-east-1:123456789012:profile/org","authMethod":"external_idp","issuerUrl":"https://example.okta.com"},
            "raw":{"userId":"stable-user"}
        })).unwrap();
        let old = store.upsert(login.clone());
        let target = Target {
            incarnation: store.account_incarnation(&old.id).unwrap(),
            identity: old.auth_identity_generation,
            generation: old.token_refresh_generation,
            id: old.id.clone(),
        };
        let mut returned = login.clone();
        returned.id = Some("new-id".into());
        returned.refresh_token = Some("rotated".into());
        assert!(bind_target(&store, &target, &mut returned).is_ok());
        assert_eq!(returned.id.as_deref(), Some("original"));
        for key in ["issuerUrl", "profileArn", "authMethod"] {
            let mut wrong = returned.clone();
            wrong.profile.as_mut().unwrap()[key] = json!("other");
            assert!(bind_target(&store, &target, &mut wrong).is_err());
        }
        for other in [json!({}), json!({"userId":"different"})] {
            let mut wrong = returned.clone();
            wrong.raw = Some(other);
            assert!(bind_target(&store, &target, &mut wrong).is_err());
        }
        store.delete(&old.id);
        store.upsert(login);
        assert!(bind_target(&store, &target, &mut returned).is_err());
    }
}
