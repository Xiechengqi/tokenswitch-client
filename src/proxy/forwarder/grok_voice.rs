//! Explicit management probes only. A successful handshake or voice listing
//! cannot authorize generation, Share traffic or realtime usage settlement.
use super::*;

pub(crate) async fn probe(
    state: &ServerState,
    execution: &ProviderExecution,
    realtime: bool,
) -> Result<u16, ProxyError> {
    let Some((ProviderType::GrokOAuth, id, generation)) =
        execution.managed_account_identity_target()
    else {
        return Err(ProxyError::bad_request(
            "Voice checks require a bound Grok OAuth account",
        ));
    };
    ensure_managed_credential_persistence_available(state, execution)?;
    refresh_execution_managed_account_if_needed(state, execution).await?;
    let accounts = accounts_snapshot_for_execution_auth(state, execution).await?;
    let _lease = acquire_account_in_flight(
        state,
        &execution.stored,
        &accounts,
        &state.account_in_flight.snapshot(),
    )?;
    let account = accounts
        .find_for_provider(ProviderType::GrokOAuth, Some(id))
        .ok_or_else(ProxyError::response_context_unavailable)?;
    let token = account
        .access_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(ProxyError::response_context_unavailable)?;
    let wire = crate::state::GrokWireCredential::capture(&accounts, id, generation, Some(token))
        .ok_or_else(ProxyError::response_context_unavailable)?;
    let timeout = Duration::from_secs(12);
    let failure = || ProxyError::bad_gateway("Grok voice endpoint probe failed");
    let status = if realtime {
        let mut request = "wss://api.x.ai/v1/realtime?model=grok-voice-latest"
            .into_client_request()
            .map_err(|_| failure())?;
        let mut bearer =
            HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| failure())?;
        bearer.set_sensitive(true);
        request.headers_mut().insert("authorization", bearer);
        match tokio::time::timeout(timeout, crate::infra::http::connect_websocket(request))
            .await
            .map_err(|_| failure())?
        {
            Ok((socket, response)) => {
                drop(socket);
                response.status()
            }
            Err(TungsteniteError::Http(response)) => response.status(),
            Err(_) => return Err(failure()),
        }
    } else {
        // Do not read or return the account's custom voices.
        state
            .http_client()
            .await
            .get("https://api.x.ai/v1/custom-voices")
            .timeout(timeout)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| failure())?
            .status()
    };
    let current = accounts_snapshot_for_execution_auth(state, execution).await?;
    if crate::state::GrokWireCredential::capture(&current, id, generation, Some(token))
        != Some(wire)
    {
        return Err(ProxyError::conflict(
            "Grok credential changed during the probe",
        ));
    }
    Ok(status.as_u16())
}
