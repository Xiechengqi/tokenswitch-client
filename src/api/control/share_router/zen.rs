use super::*;
use crate::domain::providers::runtime::RuntimeModelPolicy;
use crate::proxy::opencode_zen::{
    base_model_id,
    observations::{Scope, WINDOW_MS},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QueryScope {
    share_id: String,
    provider_id: String,
    app: AppKind,
    model: String,
    scope: String,
    // Derived by the Router from its authenticated session. Never accept a
    // browser-supplied actor, or use the catalog's fallback to the Share owner.
    actor: String,
}

async fn authorize(state: &ServerState, q: &QueryScope) -> Result<Scope, ApiError> {
    if catalog_scope(state, &q.share_id).await? != q.scope {
        return Err(ApiError::conflict("Share binding changed"));
    }
    let config = state.config.read().await;
    let identity = config
        .router
        .identity
        .as_ref()
        .ok_or_else(|| ApiError::forbidden("Share access required"))?;
    let providers = state.providers.read().await;
    let shares = state.shares.read().await;
    shares
        .check_for_invocation(&q.share_id, q.app, Some(&q.actor), now_ms() as i64)
        .map_err(|_| ApiError::forbidden("Share access required"))?;
    let share = shares
        .get(&q.share_id)
        .ok_or_else(|| ApiError::not_found("missing Share"))?;
    let plan = providers
        .runtime_plan(q.app, &q.provider_id)
        .ok_or_else(|| ApiError::conflict("Share provider changed"))?;
    if !share
        .bindings
        .iter()
        .any(|b| b.app == q.app && b.provider_id == q.provider_id)
        || plan.driver_id.as_str() != "special.opencode_zen"
        || providers.surface_is_disabled(q.app, &q.provider_id)
        || match &plan.model_policy {
            RuntimeModelPolicy::Single { upstream_model } => {
                base_model_id(upstream_model) != q.model
            }
            RuntimeModelPolicy::Passthrough { request_filter } => {
                request_filter.as_ref().is_some_and(|f| !f.allows(&q.model))
            }
        }
    {
        return Err(ApiError::conflict("Share model changed"));
    }
    Ok(state.zen_observations.scope(
        share,
        &q.actor,
        &identity.installation_id,
        (q.app, &q.provider_id),
        &plan,
        &q.model,
    ))
}

// Intentionally separate from /v1/models, which can be cached across users.
pub(crate) async fn share_router_zen_observations(
    State(state): State<ServerState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    require_share_router_request(&state, "POST", &uri, &headers, &body).await?;
    let invalid = || ApiError::bad_request("Invalid Zen observation scope");
    if body.len() > 4096 {
        return Err(invalid());
    }
    let q: QueryScope = serde_json::from_slice(&body).map_err(|_| invalid())?;
    if share_id_from_router_header(&headers)? != q.share_id
        || !matches!(q.app, AppKind::Codex | AppKind::Claude)
        || q.actor.is_empty()
        || q.actor.len() > 320
        || q.actor.trim() != q.actor
        || q.model.is_empty()
        || q.model.len() > 256
        || !q
            .model
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._:/-".contains(&c))
    {
        return Err(invalid());
    }
    let scope = authorize(&state, &q).await?;
    let v2 = headers
        .get("accept")
        .is_some_and(|h| h == "application/vnd.tokenswitch.zen-observations.v2+json");
    let mut observations = state.zen_observations.recent(scope);
    if !v2 {
        for item in &mut observations {
            item.legacy();
        }
    }
    if authorize(&state, &q).await? != scope {
        return Err(ApiError::conflict("Share binding changed"));
    }
    Ok((
        [
            (CATALOG_SCOPE, q.scope.as_str()),
            ("cache-control", "private, no-store"),
        ],
        Json(serde_json::json!({
            "version":if v2 {2} else {1},"model":q.model,"app":q.app,"windowMs":WINDOW_MS,
            "observations":observations
        })),
    )
        .into_response())
}
