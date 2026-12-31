use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct CreateBackupRequest {
    #[serde(default)]
    pub(in crate::api) reason: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct BackupListResponse {
    pub(in crate::api) ok: bool,
    pub(in crate::api) backups: Vec<BackupListItem>,
    pub(in crate::api) status: crate::state::BackupStatus,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct BackupListItem {
    #[serde(flatten)]
    pub(in crate::api) manifest: crate::infra::backup::BackupManifest,
    pub(in crate::api) kind: crate::infra::backup::BackupKind,
    pub(in crate::api) size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api) other_installation: Option<crate::state::backup_transfer::OtherInstallation>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct BackupCreateResponse {
    pub(in crate::api) ok: bool,
    pub(in crate::api) backup: crate::infra::backup::BackupManifest,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct RestoreBackupRequest {
    /// Required for a backup of another installation.
    #[serde(default)]
    pub(in crate::api) original_stopped: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct BackupRestoreResponse {
    pub(in crate::api) ok: bool,
    pub(in crate::api) result: BackupRestoreOutcome,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct BackupRestoreOutcome {
    #[serde(flatten)]
    pub(in crate::api) result: crate::infra::backup::BackupRestoreResult,
    /// Set when the Client restarts to become this installation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(in crate::api) restarting: Option<crate::state::backup_transfer::OtherInstallation>,
}

/// The password never appears in a `Debug` rendering.
#[derive(Deserialize)]
pub(in crate::api) struct BackupDownloadRequest {
    pub(in crate::api) password: String,
}

#[derive(Deserialize)]
pub(in crate::api) struct BackupImportRequest {
    pub(in crate::api) password: String,
    /// Size of the whole file.
    pub(in crate::api) size: u64,
    /// The first 57 bytes of the file, in base64.
    pub(in crate::api) header: String,
}

#[derive(Debug, Deserialize)]
pub(in crate::api) struct BackupImportPiece {
    pub(in crate::api) offset: u64,
}
