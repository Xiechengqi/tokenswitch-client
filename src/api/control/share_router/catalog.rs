use super::*;
use crate::api::{proxy_models_or_manifest, ModelsDispatchQuery};
use axum::response::Response;

pub(super) const CATALOG_SCOPE: &str = "x-tokenswitch-catalog-scope";

// Only the signed control plane sees this opaque generation. Fence account
// replacement and provider edits even if the Share's binding IDs are unchanged.
pub(super) async fn catalog_scope(state: &ServerState, id: &str) -> Result<String, ApiError> {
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
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CatalogQuery {
    share_id: String,
    app: crate::domain::providers::model::AppKind,
    provider_id: String,
    version: Option<String>,
    scope: String,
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
