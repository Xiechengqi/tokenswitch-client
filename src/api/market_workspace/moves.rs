use super::portable::{empty, Portable};
use super::*;
use crate::market_lease::{moves::MAX_BYTES, Grant};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::api) struct Move {
    move_id: String,
    lease_id: String,
    #[serde(default)]
    activate: bool,
}

fn rejected(code: &'static str) -> ApiError {
    workspace_error(StatusCode::CONFLICT, code)
}

fn unavailable<T>(_: T) -> ApiError {
    workspace_error(StatusCode::SERVICE_UNAVAILABLE, "move_unavailable")
}

async fn snapshot(state: &ServerState, lease: &str) -> anyhow::Result<Portable> {
    let providers = state.providers.read().await;
    let accounts = state.accounts.read().await;
    let shares = state.shares.read().await;
    Portable::snapshot(lease, &providers, &accounts, &shares)
}

pub(super) async fn export(state: &ServerState, lease: &str) -> Result<Vec<u8>, ApiError> {
    if state.credential_persistence_degraded() {
        return Err(unavailable(()));
    }
    let data = snapshot(state, lease).await.map_err(unavailable)?;
    serde_json::to_vec(&data).map_err(unavailable)
}

pub(in crate::api) async fn command(
    State(state): State<ServerState>,
    OriginalUri(uri): OriginalUri,
    axum::extract::Query(request): axum::extract::Query<Move>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let grant = tenant(&state, &headers).await?;
    if grant.lease_id != request.lease_id || uuid::Uuid::parse_str(&request.move_id).is_err() {
        return Err(rejected("move_invalid"));
    }
    // A closed tunnel must not drop an in-progress disk commit.
    let mut response = tokio::spawn(async move {
        let _command = state.market_workspace.commands.lock().await;
        if tenant(&state, &headers).await? != grant {
            return Err(rejected("move_ended"));
        }
        run(&state, &grant, uri.path(), request, body).await
    })
    .await
    .map_err(unavailable)??;
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        "no-store".parse().unwrap(),
    );
    Ok(response)
}

async fn drain(state: &ServerState) -> Result<tokio::sync::RwLockWriteGuard<'_, ()>, ApiError> {
    tokio::time::timeout(Duration::from_secs(60), async {
        let guard = state.market_workspace.moves.gate.write().await;
        loop {
            let counts = state.account_in_flight.snapshot();
            if state.market_workspace_drained().await
                && state
                    .accounts
                    .read()
                    .await
                    .accounts
                    .iter()
                    .all(|a| counts.current(a.provider_type, &a.id) == 0)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        state.drain_usage_finalizers().await;
        if !state
            .drain_managed_account_refreshes(Duration::from_secs(60))
            .await
        {
            return Err(rejected("move_busy"));
        }
        Ok(guard)
    })
    .await
    .map_err(|_| rejected("move_busy"))?
}

async fn run(
    state: &ServerState,
    grant: &Grant,
    path: &str,
    request: Move,
    body: Bytes,
) -> Result<Response, ApiError> {
    let id = request.move_id;
    let moves = &state.market_workspace.moves;
    let mut journal = moves.load().map_err(unavailable)?;
    if path.ends_with("/release") {
        if journal.completed.contains_key(&id) {
            return Err(rejected("move_changed"));
        }
        if journal.held.as_ref() == Some(&id) {
            journal.held = None;
        }
        // Every other route is locked until the import is confirmed, so whatever
        // the workspace holds now came from this import.
        if let Some((_, receipt)) = journal.staged.as_ref().filter(|s| s.0 == id) {
            let _gate = drain(state).await?;
            let mut shares = state.shares.read().await.clone();
            for link in &receipt.shares {
                shares.delete(&link.new_id);
            }
            state
                .commit_workspace_move(
                    ProviderStore::default(),
                    Default::default(),
                    shares,
                    |_, _, _| Ok(()),
                )
                .await
                .map_err(unavailable)?;
            journal.staged = None;
        }
        // A delayed import or hold arriving after cancellation cannot undo it.
        journal.released.insert(id);
        moves.save(&journal).map_err(unavailable)?;
        return Ok(Json(json!({"ok":true})).into_response());
    }
    if journal.released.contains(&id) {
        return Err(rejected("move_cancelled"));
    }
    if path.ends_with("/hold") {
        if journal.staged.is_some()
            || journal.held.as_ref().is_some_and(|held| held != &id)
            || journal.completed.contains_key(&id)
        {
            return Err(rejected("move_busy"));
        }
        journal.held = Some(id);
        moves.save(&journal).map_err(unavailable)?;
        let _gate = drain(state).await?;
        let data = export(state, &grant.lease_id).await?;
        if data.len() > MAX_BYTES {
            return Err(rejected("move_too_large"));
        }
        return Ok((
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            data,
        )
            .into_response());
    }
    if let Some(receipt) = journal.completed.get(&id) {
        return Ok(Json(receipt).into_response());
    }
    if journal.held.is_some() || journal.staged.as_ref().is_some_and(|s| s.0 != id) {
        return Err(rejected("move_busy"));
    }
    let _gate = drain(state).await?;
    let is_empty = {
        let providers = state.providers.read().await;
        let accounts = state.accounts.read().await;
        let shares = state.shares.read().await;
        empty(&providers, &accounts, &shares)
    };
    if !is_empty {
        let Some((_, receipt)) = journal.staged.clone() else {
            return Err(rejected("move_not_empty"));
        };
        if request.activate {
            journal.completed.insert(id, receipt.clone());
            journal.staged = None;
            moves.save(&journal).map_err(unavailable)?;
            let state = state.clone();
            tokio::spawn(async move {
                crate::state::restore_tunnels(state).await;
            });
        }
        return Ok(Json(receipt).into_response());
    }
    if request.activate || body.is_empty() {
        return Err(rejected("move_missing"));
    }
    if body.len() > MAX_BYTES {
        return Err(rejected("move_too_large"));
    }
    let invalid = |_| rejected("move_invalid");
    let data: Portable = serde_json::from_slice(&body).map_err(|_| rejected("move_invalid"))?;
    let root = {
        let _references = state.lock_reference_mutations().await;
        crate::infra::credentials::load_or_create_root_key(&state.config_dir)
            .map_err(unavailable)?
    };
    let (graph, receipt) = data
        .build(grant, state.shares.read().await.clone(), &root.key)
        .map_err(invalid)?;
    for s in &graph.shares.shares {
        if s.uses_account_reset() && !state.router_supports_account_reset().await {
            return Err(rejected("move_invalid"));
        }
        graph
            .shares
            .validate_account_reset_configuration(&s.id, &*state.usage.read().await, None)
            .map_err(|_| rejected("move_invalid"))?;
    }
    state
        .reserve_share_filter_bindings(
            &state.config_snapshot().await,
            graph.shares.shares.iter().map(|s| (None, s)),
            &graph.providers,
        )
        .await
        .map_err(|_| rejected("move_invalid"))?;
    journal.staged = Some((id, receipt.clone()));
    state
        .commit_workspace_move(graph.providers, graph.accounts, graph.shares, |p, a, s| {
            anyhow::ensure!(empty(p, a, s));
            // Persist before the atomic graph swap. After a crash an empty
            // workspace can be retried, a nonempty one already has its receipt.
            moves.save(&journal)
        })
        .await
        .map_err(unavailable)?;
    Ok(Json(receipt).into_response())
}

#[cfg(test)]
mod tests;
