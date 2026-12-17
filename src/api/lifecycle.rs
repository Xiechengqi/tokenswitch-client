//! Direct Web access also uses the Router coordinator. Only a local interactive
//! owner session may ask this installation to sign a command for itself.
use super::*;
use crate::clients::router::client;

pub(super) async fn interactive_owner(state: &ServerState, headers: &HeaderMap) -> bool {
    if state.market_workspace.management_locked() || session::is_router_delegated_session(headers) {
        return false;
    }
    let Some(token) = session::bearer_token(headers) else {
        return false;
    };
    if token.starts_with("owner_") && state.sessions.read().await.iter().any(|s| s.token == token) {
        return true;
    }
    matches!(state.web_auth.authenticate_access_token(token), Ok(Some(_)))
}

pub(super) async fn local(
    State(state): State<ServerState>,
    Path(path): Path<String>,
    headers: HeaderMap,
    Json(input): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    if !matches!(path.as_str(), "preview" | "shutdown" | "uninstall")
        || !interactive_owner(&state, &headers).await
    {
        return Err(ApiError::forbidden("interactive owner session required"));
    }
    let config = state.config_snapshot().await;
    let identity = config
        .registered_router_identity()
        .ok_or_else(|| ApiError::conflict("Router registration required"))?;
    let base = config
        .router_api_base()
        .ok_or_else(|| ApiError::conflict("Router unavailable"))?;
    let command =
        serde_json::to_string(&json!({"path":path,"input":input})).map_err(ApiError::internal)?;
    if command.len() > 4096 {
        return Err(ApiError::bad_request("invalid command"));
    }
    let signed =
        client::signed_request(identity, "client_lifecycle_v1", json!({"command":command}))
            .map_err(ApiError::internal)?;
    let response = crate::infra::http::outbound_client_builder()
        .map_err(ApiError::internal)?
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(45))
        .build()
        .map_err(ApiError::internal)?
        .post(format!(
            "{}/v1/client-lifecycle/local",
            base.trim_end_matches('/')
        ))
        .json(&signed)
        .send()
        .await
        .map_err(|_| ApiError::bad_gateway("Router unavailable"))?;
    let status = response.status();
    let value = response
        .json::<Value>()
        .await
        .map_err(|_| ApiError::bad_gateway("Invalid Router response"))?;
    if !status.is_success() {
        return Err(ApiError::new(
            status,
            value["message"]
                .as_str()
                .unwrap_or("Client operation rejected"),
        ));
    }
    Ok(Json(value))
}
