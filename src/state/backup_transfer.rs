//! Moves backups between this Client, a password-protected file and another
//! machine. Files never leave `backups/` before they are fully checked.
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use zeroize::Zeroizing;

use super::*;
use crate::infra::backup::archive::{
    ArchiveError, Export, Header, Import, Key, PreparedExport, Staged, HEADER_BYTES,
};
use crate::infra::backup::{BackupManifest, BackupRestoreResult, SHARE_SYNC_FENCE};
use crate::infra::storage::write_json_pretty;
use crate::repository::server_sqlite;

/// Every request is buffered before it reaches the Client, and 128 MiB hosts
/// accept at most 1 MiB. Larger files take too long over the tunnel.
pub(crate) const UPLOAD_CHUNK_BYTES: usize = 512 * 1024;
const MAX_UPLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const ABANDONED_AFTER: Duration = Duration::from_secs(3 * 60);

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LastDownload {
    at_ms: u128,
}

/// A restore that the next process start carries out, and why the last one
/// left the existing data in place.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartupRestore {
    backup_id: String,
    started: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure: Option<BackupFailure>,
}

/// The installation a backup belongs to when that is not this one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OtherInstallation {
    pub url: Option<String>,
    pub owner_email: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "phase")]
pub(crate) enum ImportPhase {
    Receiving,
    Checking,
    #[serde(rename_all = "camelCase")]
    Ready {
        backup_id: String,
    },
    Failed {
        code: &'static str,
        message: String,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ImportStatus {
    pub import_id: String,
    /// The next byte of the file that the Client expects.
    pub offset: u64,
    pub chunk_bytes: usize,
    #[serde(flatten)]
    pub phase: ImportPhase,
}

struct WebImport {
    status: ImportStatus,
    total: u64,
    touched: Instant,
    receiving: Option<Import>,
}

pub(super) struct BackupTransfers {
    downloads: Arc<Semaphore>,
    import: AsyncMutex<Option<WebImport>>,
    restart: AtomicBool,
}

/// An import holds a decryption key. Nothing here belongs in a log.
impl std::fmt::Debug for BackupTransfers {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("BackupTransfers")
    }
}

impl Default for BackupTransfers {
    fn default() -> Self {
        Self {
            downloads: Arc::new(Semaphore::new(1)),
            import: Default::default(),
            restart: Default::default(),
        }
    }
}

pub(crate) fn environment_key() -> anyhow::Result<Option<Key>> {
    Ok(crate::infra::credentials::environment_root_key()?.map(Zeroizing::new))
}

fn ensure_idle(config_dir: &Path, transfer: bool) -> anyhow::Result<()> {
    use crate::market_lease::{InUse, Workspace};
    Workspace::ensure_idle(config_dir, transfer).map_err(|error| match error.downcast_ref() {
        Some(InUse::Rented) => ArchiveError::ClientRented.into(),
        Some(InUse::Listed) => ArchiveError::ClientListed.into(),
        None => error,
    })
}

/// Rentals of single Shares, which the installation journal does not know.
fn ensure_no_share_rentals(shares: &ShareStore) -> anyhow::Result<()> {
    if shares.shares.iter().any(share_market_deletion_blocked) {
        return Err(ArchiveError::SharesRented.into());
    }
    Ok(())
}

fn target_names() -> Vec<String> {
    backup_targets(Path::new(""))
        .iter()
        .filter_map(|path| Some(path.file_name()?.to_str()?.to_owned()))
        .collect()
}

fn last_download_path(config_dir: &Path) -> PathBuf {
    config_dir
        .join("backups")
        .join(crate::infra::backup::STATUS_FILES[0])
}

fn startup_restore_path(config_dir: &Path) -> PathBuf {
    config_dir
        .join("backups")
        .join(crate::infra::backup::STATUS_FILES[1])
}

fn read_status<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub(super) fn last_download_at_ms(config_dir: &Path) -> Option<u128> {
    read_status::<LastDownload>(&last_download_path(config_dir)).map(|last| last.at_ms)
}

pub(super) fn last_restore_failure(config_dir: &Path) -> Option<BackupFailure> {
    read_status::<StartupRestore>(&startup_restore_path(config_dir))?.failure
}

pub(crate) fn record_download(config_dir: &Path) {
    let last = LastDownload {
        at_ms: crate::infra::time::now_ms(),
    };
    if let Err(error) = write_json_pretty(&last_download_path(config_dir), &last) {
        tracing::warn!(%error, "could not record the backup download time");
    }
}

pub(crate) fn other_installation(
    current: &ServerConfig,
    config_dir: &Path,
    backup_id: &str,
) -> Option<OtherInstallation> {
    let dir = crate::infra::backup::backup_dir(config_dir, backup_id).ok()?;
    let original = ServerConfig::load_or_default(&dir).ok()?;
    let identity = original.router.identity.as_ref()?;
    if current
        .router
        .identity
        .as_ref()
        .is_some_and(|current| current.installation_id == identity.installation_id)
    {
        return None;
    }
    let domain = crate::domain::sharing::share_router_domain::resolve_share_router_domain(
        None,
        original.router.domain.as_deref(),
        original.router.url.as_deref(),
    );
    Some(OtherInstallation {
        url: original
            .client
            .tunnel_subdomain
            .as_deref()
            .map(|subdomain| format!("https://{subdomain}.{domain}")),
        owner_email: original.owner.email,
    })
}

fn open_export(
    config_dir: &Path,
    backup_id: &str,
    environment: Option<&Key>,
) -> anyhow::Result<PreparedExport> {
    let dir = crate::infra::backup::backup_dir(config_dir, backup_id)?;
    let schema = server_sqlite::read_marker(&dir)?.map(|marker| marker.schema_version);
    Export::open(config_dir, backup_id, &target_names(), schema, environment)
}

/// Every check a restore makes on the files themselves. They are complete on
/// their own, so nothing of the current installation takes part.
fn check_whole_backup(dir: &Path, manifest: &BackupManifest) -> anyhow::Result<()> {
    validate_restore_stage_with_model_policy(dir, dir, manifest, |_, _, _| Ok(()))
}

fn store_import(mut staged: Staged, environment: Option<&Key>) -> anyhow::Result<BackupManifest> {
    staged.match_environment_key(environment)?;
    staged.check(check_whole_backup)?;
    staged.commit()
}

/// Import a file while the Client is stopped. Returns an ordinary backup.
pub(crate) fn import_file(
    config_dir: &Path,
    input: &mut impl Read,
    total: u64,
    password: &str,
    environment: Option<&Key>,
) -> anyhow::Result<BackupManifest> {
    // A tenant's workspace has its own `backups/` in place of this one.
    ensure_idle(config_dir, false)?;
    let mut header = Vec::with_capacity(HEADER_BYTES);
    input
        .by_ref()
        .take(HEADER_BYTES as u64)
        .read_to_end(&mut header)?;
    let header = Header::parse(&header)?;
    let key = header.derive_key(password)?;
    let mut import = Import::new(config_dir, header, &key, total, target_names())?;
    let mut buffer = vec![0u8; UPLOAD_CHUNK_BYTES];
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        import.push(&buffer[..read])?;
    }
    store_import(import.finish()?, environment)
}

/// A new import replaces an earlier restore request and its failure notice.
pub(crate) fn discard_restore_request(config_dir: &Path) {
    let _ = std::fs::remove_file(startup_restore_path(config_dir));
}

/// Files that belong to one installation. Those missing from the backup of
/// another one must not stay behind.
fn installation_files(config_dir: &Path) -> Vec<PathBuf> {
    let mut files = backup_targets(config_dir);
    files.push(config_dir.join("market-lease.json"));
    files
}

/// Manual stop belongs to the destination. Patch only the verified incoming
/// copies, leaving the archive and the pre-restore rollback files untouched.
pub(super) fn stage_client_tunnel_choice(
    stage: &Path,
    stop_id: Option<&str>,
) -> anyhow::Result<()> {
    let stopped = stop_id.is_some();
    let config = crate::domain::settings::config::config_path(stage);
    if config.try_exists()? {
        let mut value: serde_json::Value = serde_json::from_slice(&std::fs::read(&config)?)?;
        let stop_changed =
            ServerConfig::is_client_tunnel_stop(value["client"]["tunnelStatus"].as_str())
                != stopped;
        let local_id = stop_id.filter(|id| *id != "legacy");
        let id_changed = value["client"]["tunnelStopId"].as_str() != local_id;
        if stop_changed {
            // "claimed" makes the next lease re-enable the restored address.
            value["client"]["tunnelStatus"] = if stopped { "stopped" } else { "claimed" }.into();
        }
        if id_changed {
            if let Some(id) = local_id {
                value["client"]["tunnelStopId"] = id.into();
            } else if let Some(client) = value["client"].as_object_mut() {
                client.remove("tunnelStopId");
            }
        }
        if stop_changed || id_changed {
            write_json_pretty(&config, &value)?;
        }
    }
    // A legacy runtime-only stop would be migrated back into server.json at
    // startup. Keep the generation counters for the next lease.
    let runtime = tunnel::tunnels_path(stage);
    if runtime.try_exists()? {
        let mut value: serde_json::Value = serde_json::from_slice(&std::fs::read(&runtime)?)?;
        let key = tunnel::client_tunnel_key();
        if let Some(client) = value["statuses"].get_mut(&key) {
            if ServerConfig::is_client_tunnel_stop(client["status"].as_str()) != stopped {
                client["status"] = if stopped { "stopped" } else { "offline" }.into();
                write_json_pretty(&runtime, &value)?;
            }
        }
    }
    Ok(())
}

/// Freeze a single floor before cutover, including both sides of a repeated
/// restore even if the local clock has moved backwards. The incoming Share
/// data remains a byte-for-byte copy of the backup.
pub(super) fn stage_share_sync_fence(
    stage: &Path,
    manifest: &BackupManifest,
    current: &ShareStore,
    restored: &ShareStore,
) -> anyhow::Result<()> {
    if !manifest.files.iter().any(|f| {
        matches!(
            f.file_name.as_str(),
            "shares.json" | server_sqlite::DATABASE_FILE_NAME
        )
    }) {
        return Ok(());
    }
    let floor = current
        .shares
        .iter()
        .chain(&restored.shares)
        .map(|s| {
            s.config_revision
                .max(s.descriptor_generation)
                .max(s.router_synced_revision)
                .max(s.router_synced_descriptor_generation)
                .saturating_add(1)
        })
        .fold(now_ms_i64() as u64, u64::max);
    anyhow::ensure!(
        floor < (1 << 53) - 1,
        "Share restore revision exceeds the Web integer range"
    );
    write_json_pretty(&stage.join(SHARE_SYNC_FENCE), &floor)
}

/// A crash between the durable Share commit and unlink replays the same floor.
pub(super) fn apply_share_sync_fence(dir: &Path, store: &mut ShareStore) -> anyhow::Result<()> {
    let path = dir.join(SHARE_SYNC_FENCE);
    if !path.try_exists()? {
        return Ok(());
    }
    let floor: u64 = serde_json::from_slice(&std::fs::read(&path)?)?;
    anyhow::ensure!(
        (1..(1 << 53) - 1).contains(&floor),
        "invalid Share restore floor"
    );
    for share in &mut store.shares {
        if share.config_revision < floor || share.descriptor_generation < floor {
            share.reset_router_sync_for_restore(floor - 1, floor);
        }
    }
    store.save_snapshot(dir)?;
    std::fs::remove_file(path)?;
    crate::infra::storage::sync_directory(dir)
}

/// Restore while nothing else uses the data directory. The caller holds its
/// lock and has recovered any interrupted restore.
pub(crate) fn restore_offline(
    config_dir: &Path,
    backup_id: &str,
) -> anyhow::Result<BackupRestoreResult> {
    let current = ServerConfig::load_or_default(config_dir)?;
    let other = other_installation(&current, config_dir, backup_id).is_some();
    ensure_idle(config_dir, other)?;
    apply_codex_workspace_rebind_transaction(config_dir)?;
    let committed = server_sqlite::is_committed(config_dir)?;
    if committed {
        server_sqlite::checkpoint_authority(config_dir)?;
    }
    let current_shares = ShareStore::load_snapshot(config_dir)?;
    if other {
        ensure_no_share_rentals(&current_shares)?;
    }
    let replaces = if other {
        installation_files(config_dir)
    } else {
        Vec::new()
    };
    let fences = [
        "account-reset-restore-fence.json",
        "share-value-quota-restore-fence.json",
    ]
    .map(|name| {
        let path = config_dir.join(name);
        let before = std::fs::read(&path).ok();
        (path, before)
    });
    let result = crate::infra::backup::replace_with_backup(
        config_dir,
        backup_id,
        &replaces,
        |stage, manifest| {
            validate_restore_stage_with_model_policy(
                if other { stage } else { config_dir },
                stage,
                manifest,
                |_, _, shares| stage_share_sync_fence(stage, manifest, &current_shares, shares),
            )?;
            let runtime = tunnel::stored_client_tunnel_status(config_dir)?;
            stage_client_tunnel_choice(stage, current.client_stop_id(runtime.as_deref()))?;
            server_sqlite::value_quota::write_restore_fence(config_dir)?;
            server_sqlite::value_quota::write_restore_fence_for(config_dir, stage)?;
            account_reset::write_restore_quota_fence(config_dir)
        },
    );
    if result.is_err() && !crate::infra::backup::restore_pending(config_dir) {
        // The old data is back and nothing ran on it, so its quotas are exact.
        for (path, before) in fences {
            let undone = match before {
                Some(bytes) => crate::infra::storage::write_bytes_atomic(&path, &bytes),
                None if path.exists() => std::fs::remove_file(&path).map_err(Into::into),
                None => Ok(()),
            };
            if let Err(error) = undone {
                tracing::warn!(%error, "kept a restore fence after a failed restore");
            }
        }
    }
    result
}

/// Carry out a restore requested before this start. A failure keeps the
/// existing data, is shown on the backup page and does not stop the start.
pub(super) fn run_startup_restore(config_dir: &Path) -> anyhow::Result<()> {
    let path = startup_restore_path(config_dir);
    if !path.exists() {
        return Ok(());
    }
    let Some(mut request) = read_status::<StartupRestore>(&path) else {
        tracing::warn!("removed an unreadable restore request");
        return std::fs::remove_file(&path).map_err(Into::into);
    };
    if request.failure.is_some() {
        return Ok(());
    }
    let result = if request.started {
        let current = ServerConfig::load_or_default(config_dir)?;
        if other_installation(&current, config_dir, &request.backup_id).is_none() {
            Ok(())
        } else {
            Err(anyhow::anyhow!("the Client stopped during the restore"))
        }
    } else {
        request.started = true;
        write_json_pretty(&path, &request)
            .and_then(|()| restore_offline(config_dir, &request.backup_id).map(|_| ()))
    };
    if crate::infra::backup::restore_pending(config_dir) {
        return result.context("interrupted restore requires recovery on startup");
    }
    let Err(error) = result else {
        tracing::warn!(backup_id = %request.backup_id, "restored the backup of another installation");
        return std::fs::remove_file(&path).map_err(Into::into);
    };
    let failure = BackupFailure::new(&error);
    tracing::error!(reason = %failure.reason, "backup restore failed; the existing data is unchanged");
    request.failure = Some(failure);
    if write_json_pretty(&path, &request).is_err() {
        // Never try again at some later start that nobody asked for.
        let _ = std::fs::remove_file(&path);
    }
    Ok(())
}

impl ServerStateInner {
    /// The process must start again in place, after a rental or a restore.
    pub fn restart_in_place_required(&self) -> bool {
        self.market_workspace.switch_required()
            || self.backup_transfers.restart.load(Ordering::Acquire)
    }

    /// For each backup, the installation it belongs to unless that is this one.
    pub(crate) async fn backup_origins<'a>(
        &self,
        backup_ids: impl Iterator<Item = &'a str>,
    ) -> Vec<Option<OtherInstallation>> {
        let config = self.config_snapshot().await;
        blocking_store_operation(|| {
            backup_ids
                .map(|id| other_installation(&config, &self.config_dir, id))
                .collect()
        })
    }

    pub(crate) async fn prepare_backup_download(
        &self,
        backup_id: String,
    ) -> anyhow::Result<(PreparedExport, OwnedSemaphorePermit)> {
        let permit = self
            .backup_transfers
            .downloads
            .clone()
            .try_acquire_owned()
            .map_err(|_| ArchiveError::DownloadBusy)?;
        let _backup_operation = self.backup_operations.lock().await;
        let config_dir = self.config_dir.clone();
        let export = tokio::task::spawn_blocking(move || {
            open_export(&config_dir, &backup_id, environment_key()?.as_ref())
        })
        .await
        .context("backup download task panicked")??;
        Ok((export, permit))
    }

    pub(crate) fn check_import_size(total: u64) -> Result<(), ArchiveError> {
        if total > MAX_UPLOAD_BYTES {
            return Err(ArchiveError::TooLargeForWeb);
        }
        Ok(())
    }

    /// One import at a time. A silent one gives way to the next.
    pub(crate) async fn start_backup_import(
        self: &Arc<Self>,
        header: Header,
        key: Key,
        total: u64,
    ) -> anyhow::Result<ImportStatus> {
        let mut slot = self.backup_transfers.import.lock().await;
        if slot.as_ref().is_some_and(WebImport::busy) {
            return Err(ArchiveError::ImportBusy.into());
        }
        slot.take();
        let config_dir = self.config_dir.clone();
        let import = tokio::task::spawn_blocking(move || {
            discard_restore_request(&config_dir);
            Import::new(&config_dir, header, &key, total, target_names())
        })
        .await
        .context("backup import task panicked")??;
        let status = ImportStatus {
            import_id: uuid::Uuid::new_v4().to_string(),
            offset: HEADER_BYTES as u64,
            chunk_bytes: UPLOAD_CHUNK_BYTES,
            phase: ImportPhase::Receiving,
        };
        *slot = Some(WebImport {
            status: status.clone(),
            total,
            touched: Instant::now(),
            receiving: Some(import),
        });
        self.expire_backup_import(status.import_id.clone());
        Ok(status)
    }

    fn expire_backup_import(self: &Arc<Self>, id: String) {
        let state = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(ABANDONED_AFTER / 3).await;
                let Some(state) = state.upgrade() else { return };
                let mut slot = state.backup_transfers.import.lock().await;
                match slot.as_ref().filter(|import| import.status.import_id == id) {
                    Some(import) if import.receiving.is_none() => return,
                    Some(import) if import.busy() => {}
                    Some(_) => {
                        slot.take();
                        return;
                    }
                    None => return,
                }
            }
        });
    }

    pub(crate) async fn backup_import_status(&self, id: &str) -> anyhow::Result<ImportStatus> {
        let slot = self.backup_transfers.import.lock().await;
        slot.as_ref()
            .filter(|import| import.status.import_id == id)
            .map(|import| import.status.clone())
            .ok_or_else(|| ArchiveError::ImportGone.into())
    }

    pub(crate) async fn cancel_backup_import(&self, id: &str) {
        let mut slot = self.backup_transfers.import.lock().await;
        if slot
            .as_ref()
            .is_some_and(|import| import.status.import_id == id)
        {
            slot.take();
        }
    }

    /// Repeated pieces are ignored, so a lost answer never spoils an upload.
    /// The work continues when the connection that brought the piece closes.
    pub(crate) async fn append_backup_import(
        self: &Arc<Self>,
        id: String,
        offset: u64,
        bytes: bytes::Bytes,
    ) -> anyhow::Result<ImportStatus> {
        let state = self.clone();
        tokio::spawn(async move { state.append_backup_import_owned(id, offset, bytes).await })
            .await
            .context("backup import task panicked")?
    }

    async fn append_backup_import_owned(
        self: Arc<Self>,
        id: String,
        offset: u64,
        bytes: bytes::Bytes,
    ) -> anyhow::Result<ImportStatus> {
        let mut slot = self.backup_transfers.import.lock().await;
        let Some(mut web) = slot.take_if(|import| import.status.import_id == id) else {
            return Err(ArchiveError::ImportGone.into());
        };
        web.touched = Instant::now();
        let (Some(mut import), true) = (web.receiving.take(), offset == web.status.offset) else {
            let status = web.status.clone();
            *slot = Some(web);
            return Ok(status);
        };
        web.status.offset += bytes.len() as u64;
        let complete = web.status.offset >= web.total;
        // An error drops the import here, together with its private stage.
        let (import, staged) = tokio::task::spawn_blocking(move || {
            import.push(&bytes)?;
            anyhow::Ok(if complete {
                (None, Some(import.finish()?))
            } else {
                (Some(import), None)
            })
        })
        .await
        .context("backup import task panicked")??;
        web.receiving = import;
        if let Some(staged) = staged {
            web.status.phase = ImportPhase::Checking;
            let state = self.clone();
            let id = id.clone();
            tokio::spawn(async move { state.check_backup_import(id, staged).await });
        }
        let status = web.status.clone();
        *slot = Some(web);
        Ok(status)
    }

    async fn check_backup_import(self: Arc<Self>, id: String, staged: Staged) {
        // The same single slot as a restore. An upload is worth a short wait.
        let mut permit = None;
        for _ in 0..120 {
            permit =
                crate::infra::resources::start(crate::infra::resources::Work::Maintenance).ok();
            if permit.is_some() || self.lifecycle_stopping() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let result = match permit {
            None => Err(ArchiveError::Busy.into()),
            Some(permit) => tokio::task::spawn_blocking(move || {
                let _permit = permit;
                store_import(staged, environment_key()?.as_ref())
            })
            .await
            .context("backup import task panicked")
            .and_then(|result| result),
        };
        let mut slot = self.backup_transfers.import.lock().await;
        let current = slot.as_mut().filter(|import| import.status.import_id == id);
        match (result, current) {
            (Ok(manifest), Some(import)) => {
                import.status.phase = ImportPhase::Ready {
                    backup_id: manifest.id,
                };
            }
            (Ok(manifest), None) => {
                // Cancelled while it was being checked.
                let config_dir = self.config_dir.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    crate::infra::backup::delete_backup(&config_dir, &manifest.id)
                })
                .await;
            }
            (Err(error), Some(import)) => {
                let code = error
                    .downcast_ref::<ArchiveError>()
                    .map_or("BACKUP_CONTENT_INVALID", |error| error.code());
                import.status.phase = ImportPhase::Failed {
                    code,
                    message: BackupFailure::new(&error).reason,
                };
            }
            (Err(_), None) => {}
        }
    }

    /// Hand a backup of another installation to the next process start. A
    /// running process never swaps its own identity. The caller holds
    /// `market_workspace.commands` and has checked the owner.
    pub(crate) async fn restart_into_backup(
        self: &Arc<Self>,
        backup_id: String,
    ) -> anyhow::Result<()> {
        if self.client_update_in_progress().await {
            return Err(ArchiveError::Busy.into());
        }
        // Before the general check, whose refusals carry no code.
        ensure_no_share_rentals(&*self.shares.read().await)?;
        let _backup_operation = self.check_lifecycle().await.map_err(|error| {
            tracing::warn!(%error, "backup restore refused");
            ArchiveError::Busy
        })?;
        let config_dir = self.config_dir.clone();
        tokio::task::spawn_blocking(move || {
            ensure_idle(&config_dir, true)?;
            let dir = crate::infra::backup::backup_dir(&config_dir, &backup_id)?;
            let packaged = crate::infra::credentials::root_key_path(&dir);
            match environment_key()? {
                Some(key) if packaged.exists() => {
                    let packaged = Zeroizing::new(std::fs::read_to_string(&packaged)?);
                    if crate::infra::credentials::decode_root_key(packaged.trim())? != *key {
                        return Err(ArchiveError::OtherEnvironmentKey.into());
                    }
                }
                None if !packaged.exists() => return Err(ArchiveError::KeyMissing.into()),
                _ => {}
            }
            crate::infra::backup::check_restore_space(
                &config_dir,
                &backup_id,
                &installation_files(&config_dir),
            )
            .map_err(|error| {
                tracing::warn!(%error, "backup restore refused");
                ArchiveError::NoSpace
            })?;
            write_json_pretty(
                &startup_restore_path(&config_dir),
                &StartupRestore {
                    backup_id,
                    started: false,
                    failure: None,
                },
            )
        })
        .await
        .context("backup restore task panicked")??;
        self.backup_transfers.restart.store(true, Ordering::Release);
        self.accept_lifecycle_operation();
        let stopping = self.clone();
        tokio::spawn(async move {
            // The answer still has to reach the browser through the tunnel.
            tokio::time::sleep(Duration::from_millis(600)).await;
            stopping.terminal.end_session().await;
            stopping.begin_shutdown();
        });
        Ok(())
    }
}

impl WebImport {
    /// A finished import only waits for its owner to read the result.
    fn busy(&self) -> bool {
        match self.status.phase {
            ImportPhase::Receiving => self.touched.elapsed() < ABANDONED_AFTER,
            ImportPhase::Checking => true,
            ImportPhase::Ready { .. } | ImportPhase::Failed { .. } => false,
        }
    }
}
