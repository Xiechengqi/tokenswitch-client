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
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct BackupCreateResponse {
    pub(in crate::api) ok: bool,
    pub(in crate::api) backup: crate::infra::backup::BackupManifest,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::api) struct BackupRestoreResponse {
    pub(in crate::api) ok: bool,
    pub(in crate::api) result: crate::infra::backup::BackupRestoreResult,
}
