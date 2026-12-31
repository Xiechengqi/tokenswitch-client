//! Download a backup as one encrypted file, and import such a file. Only the
//! owner of the installation may do either, and never during a rental.
use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::Engine;
use zeroize::Zeroizing;

use super::error::ApiError;
use super::market_workspace::installation_owner;
use super::types::{BackupDownloadRequest, BackupImportPiece, BackupImportRequest};
use crate::infra::backup::archive::{ArchiveError, Header};
use crate::state::backup_transfer::ImportStatus;
use crate::state::{ServerState, ServerStateInner};

const MIN_PASSWORD_CHARS: usize = 10;
const MAX_PASSWORD_BYTES: usize = 1024;
/// A reader that takes nothing for this long is gone.
const STALLED: std::time::Duration = std::time::Duration::from_secs(120);

pub(super) fn api_error(error: anyhow::Error) -> ApiError {
    match error.downcast_ref::<ArchiveError>() {
        Some(
            known @ (ArchiveError::DownloadBusy
            | ArchiveError::ImportBusy
            | ArchiveError::ImportGone
            | ArchiveError::OriginalNotStopped
            | ArchiveError::Busy
            | ArchiveError::ClientRented
            | ArchiveError::ClientListed
            | ArchiveError::SharesRented),
        ) => ApiError::conflict_code(known.code(), known.to_string()),
        Some(known) => ApiError::bad_request_code(known.code(), known.to_string()),
        None => ApiError::bad_request(error),
    }
}

pub(super) async fn download(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<BackupDownloadRequest>,
) -> Result<Response, ApiError> {
    drop(installation_owner(&state, &headers).await?);
    let password = Zeroizing::new(input.password);
    if password.chars().count() < MIN_PASSWORD_CHARS || password.len() > MAX_PASSWORD_BYTES {
        return Err(ApiError::bad_request_code(
            "BACKUP_PASSWORD_LENGTH",
            "Use a password of at least 10 characters.",
        ));
    }
    let (export, permit) = state.prepare_backup_download(id).await.map_err(api_error)?;
    let archive_header = export.header;
    let key = super::edge::hash_work(None, move || archive_header.derive_key(&password))
        .await?
        .map_err(|error| api_error(error.into()))?;
    let mut export = export.start(&key);
    let total = export.total;
    let date = chrono::DateTime::from_timestamp_millis(export.created_at_ms as i64)
        .unwrap_or_default()
        .format("%Y-%m-%d");
    let (chunks, mut receiver) = tokio::sync::mpsc::channel::<std::io::Result<Bytes>>(4);
    let runtime = tokio::runtime::Handle::current();
    let config_dir = state.config_dir.clone();
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        while let Some(chunk) = export.next_chunk() {
            let chunk = chunk.map_err(|error| {
                tracing::warn!(%error, "backup download stopped");
                std::io::Error::other("backup download stopped")
            });
            let failed = chunk.is_err();
            let sent = runtime.block_on(tokio::time::timeout(STALLED, chunks.send(chunk)));
            if failed || !matches!(sent, Ok(Ok(()))) {
                return;
            }
        }
        crate::state::backup_transfer::record_download(&config_dir);
    });
    let body = Body::from_stream(async_stream::stream! {
        while let Some(chunk) = receiver.recv().await {
            yield chunk;
        }
    });
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (header::CONTENT_LENGTH, total.to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=tokenswitch-backup-{date}.tsbackup"),
            ),
            (header::CACHE_CONTROL, "no-store".into()),
        ],
        body,
    )
        .into_response())
}

pub(super) async fn start_import(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(input): Json<BackupImportRequest>,
) -> Result<Json<ImportStatus>, ApiError> {
    drop(installation_owner(&state, &headers).await?);
    let password = Zeroizing::new(input.password);
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(&input.header)
        .map_err(|_| api_error(ArchiveError::NotABackup.into()))?;
    let header = Header::parse(&bytes).map_err(|error| api_error(error.into()))?;
    ServerStateInner::check_import_size(input.size).map_err(|error| api_error(error.into()))?;
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(api_error(ArchiveError::PasswordOrDamaged.into()));
    }
    let key = super::edge::hash_work(None, move || header.derive_key(&password))
        .await?
        .map_err(|error| api_error(error.into()))?;
    state
        .start_backup_import(header, key, input.size)
        .await
        .map(Json)
        .map_err(api_error)
}

pub(super) async fn append_import(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(piece): Query<BackupImportPiece>,
    body: Bytes,
) -> Result<Json<ImportStatus>, ApiError> {
    drop(installation_owner(&state, &headers).await?);
    state
        .append_backup_import(id, piece.offset, body)
        .await
        .map(Json)
        .map_err(api_error)
}

pub(super) async fn import_status(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<ImportStatus>, ApiError> {
    drop(installation_owner(&state, &headers).await?);
    state
        .backup_import_status(&id)
        .await
        .map(Json)
        .map_err(api_error)
}

pub(super) async fn cancel_import(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    drop(installation_owner(&state, &headers).await?);
    state.cancel_backup_import(&id).await;
    Ok(StatusCode::NO_CONTENT)
}
