use super::*;
use crate::api::{proxy_models_or_manifest, ModelsDispatchQuery};
use axum::response::Response;

pub(super) const CATALOG_SCOPE: &str = "x-tokenswitch-catalog-scope";

// Only the signed control plane sees this opaque generation. Fence account
// replacement and provider edits even if the Share's binding IDs are unchanged.
pub(super) async fn catalog_scope(state: &ServerState, id: &str) -> Result<String, ApiError> {
    let previews = state.codebuddy_runtime.preview_stamps().await;
    let mut buddy_updates = Vec::new();
    let providers = state.providers.read().await;
    let accounts = state.accounts.read().await;
    let shares = state.shares.read().await;
    let share = shares
        .get(id)
        .ok_or_else(|| ApiError::not_found("missing Share"))?;
    // A credential refresh alone does not change the advertised models.
    let identities = share
        .bindings
        .iter()
        .map(|binding| {
            use crate::domain::providers::runtime::RuntimeAuthRef;
            let plan = providers.runtime_plan(binding.app, &binding.provider_id)?;
            let account = if let RuntimeAuthRef::ManagedAccount { account_id, .. } = &plan.auth_ref
            {
                accounts
                    .accounts
                    .iter()
                    .find(|a| &a.id == account_id)
                    .map(|a| {
                        if let Some(stamp) = accounts
                            .account_incarnation(&a.id)
                            .and_then(|i| crate::state::buddy_account_catalog_tag(a, i))
                            .and_then(|tag| previews.get(&tag))
                        {
                            buddy_updates.push((binding.app, *stamp));
                        }
                        (
                            a.id.clone(),
                            a.auth_identity_generation,
                            accounts.account_incarnation(&a.id),
                            a.needs_relogin,
                            crate::domain::accounts::store::effective_codex_workspace_id(a),
                        )
                    })
            } else {
                None
            };
            Some((plan.provider_revision, account))
        })
        .collect::<Vec<_>>();
    let bytes = serde_json::to_vec(&(
        id,
        &share.bindings,
        share.config_revision,
        &share.descriptor_fingerprint,
        &share.status,
        share.enabled,
        providers.store_generation,
        identities,
        crate::codex_identity::configured_version(),
        crate::proxy::codex_models::openai_api::CATALOG_REVISION,
    ))
    .map_err(ApiError::internal)?;
    let mut digest = Sha256::new().chain_update(bytes);
    // Invalidate synthesized menus missing the fallback context window. Keep
    // unrelated catalogs, including native and Zen menus, on their old scope.
    if share.bindings.iter().any(|b| {
        use crate::domain::providers::model::ProviderType;
        b.app == AppKind::Codex
            && !matches!(
                b.provider_type,
                ProviderType::CodexOAuth | ProviderType::OpenCodeZen
            )
    }) {
        digest.update(b"codex-shell-default-v4");
    }
    if !buddy_updates.is_empty() {
        digest.update(serde_json::to_vec(&buddy_updates).map_err(ApiError::internal)?);
    }
    Ok(format!("{:x}", digest.finalize()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CatalogQuery {
    share_id: String,
    app: crate::domain::providers::model::AppKind,
    provider_id: String,
    version: Option<String>,
    scope: String,
    #[serde(default)]
    zen_test_probes: bool,
    #[serde(default)]
    refresh_buddy: bool,
}

// The catalog is Share-scoped. Never inherit the control caller's request
// headers or credentials. Admission and filtering use the bound Share's
// existing discovery path, without creating a synthetic inference.
pub(crate) async fn share_router_catalog(
    State(state): State<ServerState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Query(q): Query<CatalogQuery>,
) -> Result<Response, ApiError> {
    require_share_router_request(&state, "GET", &uri, &headers, &[]).await?;
    let share = resolve_share_for_internal_request(&state, Some(&q.share_id)).await?;
    if headers
        .get(SHARE_ROUTER_SHARE_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        != Some(q.share_id.as_str())
        || !share
            .bindings
            .iter()
            .any(|b| b.app == q.app && b.provider_id == q.provider_id)
        || catalog_scope(&state, &q.share_id).await? != q.scope
    {
        return Err(ApiError::conflict("catalog binding changed"));
    }
    if q.zen_test_probes {
        return zen_test_probes(&state, &q).await;
    }
    if q.refresh_buddy {
        // Only a signed, Share-bound control request can request a recheck.
        // Keep all advisory flags out of the public models endpoint.
        use crate::domain::providers::runtime::RuntimeAuthRef;
        let tag = {
            let providers = state.providers.read().await;
            let accounts = state.accounts.read().await;
            providers
                .runtime_plan(q.app, &q.provider_id)
                .and_then(|plan| {
                    let RuntimeAuthRef::ManagedAccount { account_id, .. } = &plan.auth_ref else {
                        return None;
                    };
                    let account = accounts.accounts.iter().find(|a| &a.id == account_id)?;
                    crate::state::buddy_account_catalog_tag(
                        account,
                        accounts.account_incarnation(account_id)?,
                    )
                })
        };
        if let Some(tag) = tag {
            state.codebuddy_runtime.request_recheck(tag).await;
        }
    }
    let mut h = HeaderMap::new();
    let owner = share
        .owner_email
        .as_deref()
        .ok_or_else(|| ApiError::conflict("missing Share owner"))?;
    h.insert(
        SHARE_ROUTER_SHARE_ID_HEADER,
        q.share_id
            .parse()
            .map_err(|_| ApiError::bad_request("invalid Share"))?,
    );
    h.insert(
        "x-tokenswitch-user-email",
        owner
            .parse()
            .map_err(|_| ApiError::bad_request("invalid owner"))?,
    );
    let result = proxy_models_or_manifest(
        State(state.clone()),
        h,
        Query(ModelsDispatchQuery {
            view: crate::api::models::codex::CatalogView::Router,
            app: Some(q.app),
            client_version: q.version,
            expected_share_id: Some(q.share_id.clone()),
            expected_provider_id: Some(q.provider_id),
        }),
    )
    .await;
    let mut response = match result {
        Ok(response) => response,
        Err(e) => return Ok(e.into_response()),
    };
    if catalog_scope(&state, &q.share_id).await? != q.scope {
        return Err(ApiError::conflict("catalog changed during discovery"));
    }
    response.headers_mut().insert(
        CATALOG_SCOPE,
        q.scope
            .parse()
            .map_err(|_| ApiError::bad_request("invalid scope"))?,
    );
    Ok(response)
}

// Only the signed catalog supports this view. A manual choice does not
// become a persisted test model, a scheduled probe or a routing default.
async fn zen_test_probes(state: &ServerState, q: &CatalogQuery) -> Result<Response, ApiError> {
    use crate::domain::providers::{
        model::{AppKind, ProviderType},
        runtime::{build_provider_model_probe, RuntimeModelPolicy, PROVIDER_MODEL_PROBE_PROMPT},
    };
    let unavailable = || ApiError::conflict("Zen manual probes unavailable for this binding");
    let plan = {
        let providers = state.providers.read().await;
        let plan = providers
            .runtime_plan(q.app, &q.provider_id)
            .ok_or_else(unavailable)?;
        if q.version.is_some()
            || !matches!(q.app, AppKind::Claude | AppKind::Codex)
            || providers.surface_is_disabled(q.app, &q.provider_id)
            || plan.driver_id.as_str() != "special.opencode_zen"
            || !matches!(plan.model_policy, RuntimeModelPolicy::Passthrough { .. })
            || plan.health_probe_model().is_some()
        {
            return Err(unavailable());
        }
        plan
    };
    let client = state.http_client().await;
    let catalog =
        crate::proxy::opencode_zen::refresh_model_catalog(&client, &state.config_dir, false)
            .await
            .map_err(|_| unavailable())?;
    if catalog.stale || catalog_scope(state, &q.share_id).await? != q.scope {
        return Err(unavailable());
    }
    let fingerprint = plan.health_fingerprint();
    let probes: Vec<_> = catalog
        .models
        .iter()
        .filter(|m| m.share_efforts(q.app, &plan.model_policy, false).is_some())
        .filter(|m| {
            (1..=256).contains(&m.id.len())
                && m.id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b))
        })
        .take(512)
        .map(|m| {
            build_provider_model_probe(
                q.app,
                ProviderType::OpenCodeZen,
                &m.id,
                PROVIDER_MODEL_PROBE_PROMPT,
                true,
                &fingerprint,
            )
        })
        .collect();
    Ok((
        [
            (CATALOG_SCOPE, q.scope.as_str()),
            ("cache-control", "private, no-store"),
        ],
        Json(serde_json::json!({"zenTestProbes":probes})),
    )
        .into_response())
}
