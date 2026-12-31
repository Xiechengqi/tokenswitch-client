use super::*;

pub(in crate::api) async fn list_backups(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<BackupListResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let backups = state
        .list_backups_command()
        .await
        .map_err(ApiError::internal)?;
    let status = state.backup_status(&backups, state.configured_backup_policy().await);
    let origins = state
        .backup_origins(backups.iter().map(|manifest| manifest.id.as_str()))
        .await;
    let backups = backups
        .into_iter()
        .zip(origins)
        .map(|(mut manifest, other_installation)| {
            manifest.display_name = manifest.name().map(str::to_owned);
            BackupListItem {
                other_installation,
                kind: manifest.kind(),
                size_bytes: manifest.size_bytes(),
                manifest,
            }
        })
        .collect();
    Ok(Json(BackupListResponse {
        ok: true,
        backups,
        status,
    }))
}

pub(in crate::api) async fn create_backup(
    State(state): State<ServerState>,
    headers: HeaderMap,
    body: Option<Json<CreateBackupRequest>>,
) -> Result<Json<BackupCreateResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let reason = body.and_then(|Json(input)| input.reason);
    let backup = state
        .create_consistent_backup(reason)
        .await
        .map_err(ApiError::internal)?;
    state.emit_event(
        ServerEvent::new("backup.created", "backup")
            .id(backup.id.clone())
            .message("manual"),
    );
    Ok(Json(BackupCreateResponse { ok: true, backup }))
}

pub(in crate::api) async fn restore_backup(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    body: Option<Json<RestoreBackupRequest>>,
) -> Result<Json<BackupRestoreResponse>, ApiError> {
    require_session(&state, &headers).await?;
    let mut origins = state.backup_origins(std::iter::once(id.as_str())).await;
    if let Some(original) = origins.pop().flatten() {
        let _owner = market_workspace::installation_owner(&state, &headers).await?;
        if !body.is_some_and(|Json(body)| body.original_stopped) {
            return Err(backup_transfer::api_error(
                crate::infra::backup::archive::ArchiveError::OriginalNotStopped.into(),
            ));
        }
        let restored = crate::infra::backup::read_manifest(&state.config_dir, &id)
            .map_err(ApiError::bad_request)?;
        state
            .restart_into_backup(id)
            .await
            .map_err(backup_transfer::api_error)?;
        return Ok(Json(BackupRestoreResponse {
            ok: true,
            result: BackupRestoreOutcome {
                result: crate::infra::backup::BackupRestoreResult {
                    restored,
                    pre_restore: None,
                },
                restarting: Some(original),
            },
        }));
    }
    let result = state
        .restore_backup_command(id)
        .await
        .map_err(ApiError::bad_request)?;
    state.emit_event(
        ServerEvent::new("backup.restored", "backup")
            .id(result.restored.id.clone())
            .message("restored"),
    );
    Ok(Json(BackupRestoreResponse {
        ok: true,
        result: BackupRestoreOutcome {
            result,
            restarting: None,
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[tokio::test]
    async fn backup_list_reports_redacted_failure_retry_and_success() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let state = crate::state::ServerStateInner::load(
            crate::cli::Cli::parse_from(["client", "--config-dir", dir.to_str().unwrap()]),
            std::sync::Arc::new(crate::logging::LogCapture::new(
                crate::logging::RING_BUFFER_CAPACITY,
            )),
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-tokenswitch-web-user-email",
            "owner@example.test".parse().unwrap(),
        );
        let list = || list_backups(State(state.clone()), headers.clone());
        state.record_periodic_backup(Err(anyhow::anyhow!("copy failed password=private-fixture")));
        let failed = json!(list().await.unwrap().0);
        let status = &failed["status"];
        assert!(status["lastFailure"]["reason"]
            .as_str()
            .unwrap()
            .contains("copy failed"));
        assert!(!failed.to_string().contains("private-fixture"));
        assert_eq!(
            status["nextAutomaticAtMs"].as_u64().unwrap(),
            status["lastFailure"]["atMs"].as_u64().unwrap() + 3_600_000
        );
        let backup = state
            .create_consistent_backup(Some("periodic".into()))
            .await
            .unwrap();
        state.record_periodic_backup(Ok(backup.created_at_ms));
        let success = json!(list().await.unwrap().0);
        assert!(success["status"]["lastFailure"].is_null());
        assert_eq!(
            success["status"]["lastAutomaticAtMs"],
            backup.created_at_ms as u64
        );
        assert_eq!(success["backups"][0]["kind"], "automatic");
        assert!(success["backups"][0]["sizeBytes"].is_number());
        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
