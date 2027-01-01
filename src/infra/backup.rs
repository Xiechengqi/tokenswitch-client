use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::infra::time::now_ms;
use crate::repository::server_sqlite::DATABASE_FILE_NAME;

pub(crate) mod archive;
mod file_copy;
mod restore;
pub use restore::{recover_interrupted_restore, restore_pending, restore_replacement_not_started};

pub(crate) const SHARE_SYNC_FENCE: &str = "share-sync-restore-fence.json";
pub(crate) const COMPRESSED_DATABASE: &str = "server-store.sqlite3.zst";
const BACKUPS_DIR_NAME: &str = "backups";
const BACKUP_MANIFEST_FILE_NAME: &str = "manifest.json";
const IMPORT_REASON: &str = "import";
/// The last download time, and a restore that the next start carries out.
pub(crate) const STATUS_FILES: [&str; 2] = ["last-download.json", "startup-restore.json"];

/// Backups being read by a download, which nothing may remove meanwhile.
static PINNED: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

struct Pin(PathBuf);

impl Pin {
    fn new(config_dir: &Path, backup_id: &str) -> Self {
        let path = backups_dir(config_dir).join(backup_id);
        PINNED.lock().unwrap().push(path.clone());
        Self(path)
    }

    fn holds(path: &Path) -> bool {
        PINNED.lock().unwrap().iter().any(|pinned| pinned == path)
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        let mut pinned = PINNED.lock().unwrap();
        if let Some(at) = pinned.iter().position(|path| *path == self.0) {
            pinned.swap_remove(at);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupManifest {
    pub id: String,
    pub created_at_ms: u128,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub files: Vec<BackupFile>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BackupKind {
    Automatic,
    Manual,
    PreRestore,
    Import,
    Other,
}

impl BackupKind {
    pub(crate) fn from_reason(reason: Option<&str>) -> Self {
        match reason {
            Some("periodic") => BackupKind::Automatic,
            None | Some("manual") => BackupKind::Manual,
            Some(reason) if reason.starts_with("label:") => BackupKind::Manual,
            Some(reason) if reason.starts_with("pre-restore ") => BackupKind::PreRestore,
            Some(IMPORT_REASON) => BackupKind::Import,
            _ => BackupKind::Other,
        }
    }
}

impl BackupManifest {
    pub fn kind(&self) -> BackupKind {
        BackupKind::from_reason(self.reason.as_deref())
    }

    pub fn name(&self) -> Option<&str> {
        self.display_name
            .as_deref()
            .or_else(|| self.reason.as_deref()?.strip_prefix("label:"))
    }

    pub fn size_bytes(&self) -> u64 {
        self.files
            .iter()
            .map(|file| file.compressed_size_bytes.unwrap_or(file.size_bytes))
            .fold(0, u64::saturating_add)
    }

    /// Both download formats carry plain files. Keep the on-disk entries
    /// for reading, leaving only the portable metadata in the exported index.
    pub(crate) fn take_sources(&mut self) -> Vec<BackupFile> {
        let plain = self
            .files
            .iter()
            .map(|file| BackupFile::plain(&file.file_name, file.size_bytes))
            .collect();
        std::mem::replace(&mut self.files, plain)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFile {
    pub file_name: String,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compressed_size_bytes: Option<u64>,
}

impl BackupFile {
    pub(crate) fn plain(file_name: impl Into<String>, size_bytes: u64) -> Self {
        Self {
            file_name: file_name.into(),
            size_bytes,
            compression: None,
            compressed_size_bytes: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRestoreResult {
    pub restored: BackupManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_restore: Option<BackupManifest>,
}

pub fn create_backup(
    config_dir: &Path,
    targets: &[PathBuf],
    reason: Option<String>,
    retain_count: usize,
) -> anyhow::Result<BackupManifest> {
    BackupStage::prepare(config_dir, targets, reason, false)?
        .finish(retain_count, None, &|| Ok(()))
        .map(|(backup, _)| backup)
}

fn create_backup_inner(
    config_dir: &Path,
    targets: &[PathBuf],
    reason: Option<String>,
) -> anyhow::Result<BackupManifest> {
    // Restore already owns all writers and must not prune its rollback set.
    BackupStage::stage_files(config_dir, targets, reason, false)?.commit(None, &|| Ok(()))
}

struct StagingDirectory(PathBuf);

impl Drop for StagingDirectory {
    fn drop(&mut self) {
        cleanup_incomplete_backup_dir(&self.0);
    }
}

/// Only the database may still refer to the live tree after preparation.
/// The caller keeps either the snapshot reader or all writer gates until finish.
pub(crate) struct BackupStage<'a> {
    config_dir: &'a Path,
    stage: StagingDirectory,
    manifest: BackupManifest,
    database_at: Option<usize>,
}

impl<'a> BackupStage<'a> {
    pub(crate) fn prepare(
        config_dir: &'a Path,
        targets: &[PathBuf],
        reason: Option<String>,
        online: bool,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            !restore_pending(config_dir),
            "backup restore requires startup recovery"
        );
        Self::stage_files(config_dir, targets, reason, online)
    }

    fn stage_files(
        config_dir: &'a Path,
        targets: &[PathBuf],
        reason: Option<String>,
        online: bool,
    ) -> anyhow::Result<Self> {
        let root = backups_dir(config_dir);
        fs::create_dir_all(&root)
            .with_context(|| format!("create backups dir {}", root.display()))?;
        set_private_directory_permissions(&root)?;
        let id = generate_backup_id();
        let backup_dir = backup_dir(config_dir, &id)?;
        let staging_dir = root.join(format!(".{id}.creating"));
        anyhow::ensure!(
            !backup_dir.exists() && !staging_dir.exists(),
            "backup destination already exists: {}",
            backup_dir.display()
        );
        fs::create_dir(&staging_dir)
            .with_context(|| format!("create backup staging dir {}", staging_dir.display()))?;
        let stage = StagingDirectory(staging_dir);
        set_private_directory_permissions(&stage.0)?;

        let mut sources = expand_backup_sources(targets)?;
        let database = config_dir.join(DATABASE_FILE_NAME);
        let has_database = sources.contains(&database);
        if online {
            // A pre-existing reader prevented TRUNCATE. Budget for a private
            // standalone image as well as its compressed copy. Never read the
            // raw live file in this mode.
            let size = live_database_size(config_dir)?;
            sources.retain(|path| *path != database);
            check_space(
                &stage.0,
                &sources,
                &[BackupFile::plain(
                    DATABASE_FILE_NAME,
                    size.saturating_add(database_backup_bound(size)),
                )],
            )?;
        } else {
            check_space(&stage.0, &sources, &[])?;
        }
        let mut files = Vec::new();
        for source in sources {
            let relative = source.strip_prefix(config_dir).with_context(|| {
                format!(
                    "backup source {} must be inside {}",
                    source.display(),
                    config_dir.display()
                )
            })?;
            let file_name = relative
                .to_str()
                .context("backup source path must be valid UTF-8")?;
            validate_backup_file_name(file_name)?;
            if is_legacy_token_market_archive_path(relative) {
                continue;
            }
            if file_name == DATABASE_FILE_NAME {
                continue;
            }
            let destination = stage.0.join(relative);
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("create backup directory {}", parent.display()))?;
                set_private_directory_permissions(parent)?;
            }
            files.push(
                file_copy::backup(&source, &destination, file_name, &|| Ok(()))
                    .with_context(|| format!("copy backup file {}", source.display()))?,
            );
        }
        let database_at = has_database
            .then(|| files.partition_point(|file| file.file_name.as_str() < DATABASE_FILE_NAME));
        Ok(Self {
            config_dir,
            stage,
            database_at,
            manifest: BackupManifest {
                id,
                created_at_ms: now_ms(),
                display_name: None,
                reason: reason.filter(|value| !value.trim().is_empty()),
                files,
            },
        })
    }

    /// `reader` copies its own snapshot when the main file alone is not one.
    fn commit(
        mut self,
        reader: Option<&rusqlite::Connection>,
        check: &dyn Fn() -> anyhow::Result<()>,
    ) -> anyhow::Result<BackupManifest> {
        let dir = &self.stage.0;
        if let Some(at) = self.database_at {
            let destination = dir.join(DATABASE_FILE_NAME);
            let source = if let Some(reader) = reader {
                crate::repository::server_sqlite::online_backup_until(reader, &destination, check)?;
                ensure_sqlite_quiescent(dir)?;
                destination.clone()
            } else {
                self.config_dir.join(DATABASE_FILE_NAME)
            };
            let entry = file_copy::backup(&source, &destination, DATABASE_FILE_NAME, check)
                .with_context(|| format!("copy backup file {}", source.display()))?;
            if reader.is_some() {
                fs::remove_file(source)?;
            }
            self.manifest.files.insert(at, entry);
        }
        for entry in &self.manifest.files {
            if entry.file_name == DATABASE_FILE_NAME {
                continue;
            }
            check()?;
            let destination = dir.join(&entry.file_name);
            file_copy::flush(&fs::File::open(&destination)?)?;
            for parent in destination.ancestors().skip(1).take_while(|p| *p != dir) {
                crate::infra::storage::sync_directory(parent)?;
            }
        }
        check()?;
        crate::infra::storage::write_json_pretty(
            &dir.join(BACKUP_MANIFEST_FILE_NAME),
            &self.manifest,
        )
        .with_context(|| format!("write backup manifest {}", self.manifest.id))?;
        crate::infra::storage::sync_directory(dir)?;
        check()?;
        let destination = backup_dir(self.config_dir, &self.manifest.id)?;
        fs::rename(dir, &destination)
            .with_context(|| format!("commit backup directory {}", destination.display()))?;
        crate::infra::storage::sync_directory(&backups_dir(self.config_dir))?;
        Ok(self.manifest)
    }

    pub(crate) fn finish(
        self,
        retain_count: usize,
        reader: Option<&rusqlite::Connection>,
        check: &dyn Fn() -> anyhow::Result<()>,
    ) -> anyhow::Result<(BackupManifest, Option<usize>)> {
        anyhow::ensure!(
            retain_count > 0,
            "backup retention must keep at least one backup"
        );
        let config_dir = self.config_dir;
        let manifest = self.commit(reader, check)?;
        // Only a fully synced new backup may trigger space-based removal.
        let limited_to = if manifest.kind() == BackupKind::Automatic {
            prune_automatic(config_dir, &manifest.id, retain_count, |dir| {
                let stats = fs2::statvfs(dir)?;
                Ok((stats.available_space(), stats.total_space()))
            })?
        } else {
            prune_backups(config_dir, retain_count)?;
            None
        };
        Ok((manifest, limited_to))
    }
}

pub fn list_backups(config_dir: &Path) -> anyhow::Result<Vec<BackupManifest>> {
    let dir = backups_dir(config_dir);
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut backups = Vec::new();
    for entry in
        fs::read_dir(&dir).with_context(|| format!("read backups dir {}", dir.display()))?
    {
        let entry = entry.with_context(|| format!("read backups entry {}", dir.display()))?;
        let manifest_path = entry.path().join(BACKUP_MANIFEST_FILE_NAME);
        if !manifest_path.exists() {
            continue;
        }
        let content = fs::read_to_string(&manifest_path)
            .with_context(|| format!("read backup manifest {}", manifest_path.display()))?;
        if let Ok(manifest) = serde_json::from_str::<BackupManifest>(&content) {
            backups.push(manifest);
        }
    }
    backups.sort_by(|left, right| {
        right
            .created_at_ms
            .cmp(&left.created_at_ms)
            .then(left.id.cmp(&right.id))
    });
    Ok(backups)
}

pub fn restore_backup(config_dir: &Path, backup_id: &str) -> anyhow::Result<BackupRestoreResult> {
    restore_backup_with_validator(config_dir, backup_id, |_, _| Ok(()))
}

pub fn restore_backup_with_validator(
    config_dir: &Path,
    backup_id: &str,
    validate: impl FnOnce(&Path, &BackupManifest) -> anyhow::Result<()>,
) -> anyhow::Result<BackupRestoreResult> {
    restore::run(config_dir, backup_id, &[], validate)
}

/// Also moves each live path in `replaces` away that the backup does not
/// contain, so that nothing of another installation stays behind.
pub(crate) fn replace_with_backup(
    config_dir: &Path,
    backup_id: &str,
    replaces: &[PathBuf],
    validate: impl FnOnce(&Path, &BackupManifest) -> anyhow::Result<()>,
) -> anyhow::Result<BackupRestoreResult> {
    restore::run(config_dir, backup_id, replaces, validate)
}

/// Reject a damaged database before requesting a restart. Restore still
/// checks the whole set again under the data-directory lock.
pub(crate) fn preflight_restore(
    config_dir: &Path,
    backup_id: &str,
    replaces: &[PathBuf],
) -> anyhow::Result<()> {
    let manifest = read_manifest(config_dir, backup_id)?;
    anyhow::ensure!(manifest.id == backup_id, "backup id and manifest disagree");
    let mut targets = manifest_targets(config_dir, &manifest)?;
    targets.extend(replaces.iter().cloned());
    let mut sources = expand_backup_sources(&targets)?;
    // A running database has a WAL. It is only required to be empty later.
    let database = config_dir.join(DATABASE_FILE_NAME);
    let live = sources.iter().position(|path| *path == database);
    let extra = live.map(|at| sources.swap_remove(at));
    let mut incoming = manifest.files;
    let database = incoming
        .iter()
        .find(|file| file.file_name == DATABASE_FILE_NAME)
        .cloned();
    if extra.is_some() {
        let size = live_database_size(config_dir)?;
        incoming.push(BackupFile::plain(
            DATABASE_FILE_NAME,
            database_backup_bound(size),
        ));
    }
    check_space(&backups_dir(config_dir), &sources, &incoming).map_err(|error| {
        tracing::warn!(%error, "backup restore refused");
        archive::ArchiveError::NoSpace
    })?;
    if let Some(file) = database {
        let dir = backup_dir(config_dir, backup_id)?;
        ensure_sqlite_quiescent(&dir)?;
        file.copy_to(&dir, &mut std::io::sink())?;
    }
    Ok(())
}

fn restorable_manifest(mut manifest: BackupManifest) -> BackupManifest {
    manifest
        .files
        .retain(|file| !is_legacy_token_market_archive_path(Path::new(&file.file_name)));
    manifest
}

fn live_database_size(config_dir: &Path) -> anyhow::Result<u64> {
    let mut size = fs::metadata(config_dir.join(DATABASE_FILE_NAME))?.len();
    let wal = config_dir.join("server-store.sqlite3-wal");
    if wal.try_exists()? {
        size = size.saturating_add(fs::metadata(wal)?.len());
    }
    Ok(size)
}

// Incompressible data can take slightly more than its original size.
fn database_backup_bound(size: u64) -> u64 {
    usize::try_from(size)
        .map(|n| size.max(zstd::zstd_safe::compress_bound(n) as u64))
        .unwrap_or(u64::MAX)
}

/// Both the incoming files and the mandatory pre-restore backup must fit.
/// Rollback renames the originals on the same filesystem, without recopying them.
fn check_space(
    destination: &Path,
    sources: &[PathBuf],
    incoming: &[BackupFile],
) -> anyhow::Result<()> {
    let stats = fs2::statvfs(destination).context("check free space for backup")?;
    let block = stats.allocation_granularity().max(4096);
    let mut needed = block.saturating_mul(4);
    let mut sqlite = false;
    let mut account = |path: &Path, size: u64| {
        sqlite |= path.file_name().is_some_and(|n| n == DATABASE_FILE_NAME);
        needed = needed.saturating_add(size).saturating_add(block);
    };
    for source in sources {
        let mut size = fs::metadata(source)?.len();
        if source.file_name().is_some_and(|n| n == DATABASE_FILE_NAME) {
            ensure_sqlite_quiescent(source.parent().context("database directory")?)?;
            size = database_backup_bound(size);
        }
        account(source, size);
    }
    for file in incoming {
        account(Path::new(&file.file_name), file.size_bytes);
    }
    if sqlite {
        // Leave room for the next default 1000-page WAL checkpoint.
        needed = needed.saturating_add(1000 * (4096 + 24) + 32);
    }
    anyhow::ensure!(
        stats.available_space() >= needed,
        "insufficient space for backup and recovery: {needed} bytes required, {} available",
        stats.available_space()
    );
    Ok(())
}

fn ensure_sqlite_quiescent(config_dir: &Path) -> anyhow::Result<()> {
    for sidecar in ["server-store.sqlite3-wal", "server-store.sqlite3-journal"] {
        let path = config_dir.join(sidecar);
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        anyhow::ensure!(
            metadata.is_file() && metadata.len() == 0,
            "cannot copy a database with uncheckpointed {sidecar}"
        );
    }
    Ok(())
}

fn set_private_directory_permissions(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("chmod 0700 {}", path.display()))?;
    }
    Ok(())
}

fn cleanup_incomplete_backup_dir(path: &Path) {
    match fs::remove_dir_all(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            tracing::warn!(
                path = %path.display(),
                error = %error,
                "failed to remove incomplete backup directory"
            );
        }
    }
}

fn prune_incomplete_backup_dirs(config_dir: &Path) -> anyhow::Result<usize> {
    let dir = backups_dir(config_dir);
    if !dir.exists() {
        return Ok(0);
    }
    let mut pruned = 0;
    for entry in
        fs::read_dir(&dir).with_context(|| format!("read backups dir {}", dir.display()))?
    {
        let entry = entry.with_context(|| format!("read backups entry {}", dir.display()))?;
        if !entry
            .file_type()
            .with_context(|| format!("read backup entry type {}", entry.path().display()))?
            .is_dir()
        {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let is_stale_staging = name
            .strip_prefix('.')
            .and_then(|name| name.strip_suffix(".creating"))
            .is_some_and(is_generated_backup_id);
        let is_incomplete_committed = is_generated_backup_id(&name)
            && !entry.path().join(BACKUP_MANIFEST_FILE_NAME).is_file();
        if is_stale_staging || is_incomplete_committed {
            fs::remove_dir_all(entry.path()).with_context(|| {
                format!(
                    "remove incomplete backup directory {}",
                    entry.path().display()
                )
            })?;
            pruned += 1;
        }
    }
    Ok(pruned)
}

fn prune_automatic(
    config_dir: &Path,
    newest: &str,
    keep: usize,
    mut space: impl FnMut(&Path) -> std::io::Result<(u64, u64)>,
) -> anyhow::Result<Option<usize>> {
    prune_incomplete_backup_dirs(config_dir)?;
    let backups = list_backups(config_dir)?;
    let older = backups
        .iter()
        .filter(|b| b.id != newest && b.kind() == BackupKind::Automatic && b.name().is_none())
        .collect::<Vec<_>>();
    let mut remaining = older.len() + 1;
    let mut limited = false;
    let dir = backups_dir(config_dir);
    // Pin the just-created ID even on a clock rollback or tied timestamps.
    for (index, backup) in older.into_iter().enumerate().rev() {
        let path = backup_dir(config_dir, &backup.id)?;
        if Pin::holds(&path) {
            continue;
        }
        if index + 1 < keep {
            let (available, total) = match space(&dir) {
                Ok(stats) => stats,
                Err(error) => {
                    tracing::warn!(%error, "cannot check backup space; keeping remaining backups");
                    break;
                }
            };
            if available >= (2 * 1024 * 1024 * 1024).max(total.div_ceil(10)) {
                break;
            }
            limited = true;
        }
        delete_backup(config_dir, &backup.id)?;
        remaining -= 1;
    }
    if limited {
        tracing::warn!(
            remaining,
            "low disk space reduced automatic backup retention"
        );
    }
    Ok(limited.then_some(remaining))
}

pub fn prune_backups(config_dir: &Path, keep: usize) -> anyhow::Result<usize> {
    let mut pruned = prune_incomplete_backup_dirs(config_dir)?;
    let backups = list_backups(config_dir)?;
    let mut automatic = 0;
    let mut other = 0;
    for backup in backups {
        if backup.name().is_some() {
            continue;
        }
        let count = match backup.kind() {
            BackupKind::Manual | BackupKind::Import => continue,
            BackupKind::Automatic => &mut automatic,
            BackupKind::PreRestore | BackupKind::Other => &mut other,
        };
        *count += 1;
        if *count <= keep {
            continue;
        }
        let dir = backup_dir(config_dir, &backup.id)?;
        if dir.exists() && !Pin::holds(&dir) {
            fs::remove_dir_all(&dir)
                .with_context(|| format!("remove old backup {}", dir.display()))?;
            pruned += 1;
        }
    }
    Ok(pruned)
}

pub fn delete_backup(config_dir: &Path, backup_id: &str) -> anyhow::Result<()> {
    validate_backup_id(backup_id)?;
    let dir = backup_dir(config_dir, backup_id)?;
    anyhow::ensure!(!Pin::holds(&dir), "this backup is being downloaded");
    if dir.exists() {
        fs::remove_dir_all(&dir).with_context(|| format!("remove backup {}", dir.display()))?;
    }
    Ok(())
}

pub fn rename_backup(
    config_dir: &Path,
    backup_id: &str,
    display_name: &str,
) -> anyhow::Result<BackupManifest> {
    validate_backup_id(backup_id)?;
    let trimmed = display_name.trim();
    if trimmed.is_empty() {
        anyhow::bail!("backup display name is required");
    }
    let mut manifest = read_manifest(config_dir, backup_id)?;
    manifest.display_name = Some(trimmed.to_owned());
    let path = backup_dir(config_dir, backup_id)?.join(BACKUP_MANIFEST_FILE_NAME);
    crate::infra::storage::write_json_pretty(&path, &manifest)
        .with_context(|| format!("write backup manifest {}", path.display()))?;
    Ok(manifest)
}

pub fn backup_entry_for_frontend(manifest: &BackupManifest) -> Value {
    let created_at = manifest.created_at_ms.to_string();
    json!({
        "filename": manifest.id,
        "sizeBytes": manifest.size_bytes(),
        "kind": manifest.kind(),
        "displayName": manifest.name(),
        "createdAt": created_at,
    })
}

pub(crate) fn read_manifest(config_dir: &Path, backup_id: &str) -> anyhow::Result<BackupManifest> {
    validate_backup_id(backup_id)?;
    let path = backup_dir(config_dir, backup_id)?.join(BACKUP_MANIFEST_FILE_NAME);
    let input = fs::File::open(&path)
        .with_context(|| format!("read backup manifest {}", path.display()))?;
    serde_json::from_reader(std::io::BufReader::new(input))
        .with_context(|| format!("parse backup manifest {}", path.display()))
}

fn backups_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(BACKUPS_DIR_NAME)
}

pub(crate) fn backup_dir(config_dir: &Path, backup_id: &str) -> anyhow::Result<PathBuf> {
    validate_backup_id(backup_id)?;
    Ok(backups_dir(config_dir).join(backup_id))
}

fn manifest_targets(config_dir: &Path, manifest: &BackupManifest) -> anyhow::Result<Vec<PathBuf>> {
    let mut targets = BTreeSet::new();
    for file in &manifest.files {
        validate_backup_file_name(&file.file_name)?;
        let path = Path::new(&file.file_name);
        if path.components().count() > 1 {
            let top = path
                .components()
                .next()
                .and_then(|component| match component {
                    Component::Normal(value) => Some(value),
                    _ => None,
                })
                .context("backup path has no top-level directory")?;
            targets.insert(config_dir.join(top));
        } else {
            targets.insert(config_dir.join(path));
        }
    }
    Ok(targets.into_iter().collect())
}

fn expand_backup_sources(targets: &[PathBuf]) -> anyhow::Result<Vec<PathBuf>> {
    fn collect(path: &Path, files: &mut Vec<PathBuf>) -> anyhow::Result<()> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error).with_context(|| format!("stat {}", path.display())),
        };
        anyhow::ensure!(
            !metadata.file_type().is_symlink(),
            "backup targets cannot be symlinks"
        );
        if metadata.is_file() {
            files.push(path.to_path_buf());
            return Ok(());
        }
        anyhow::ensure!(
            metadata.is_dir(),
            "backup target is not a file or directory"
        );
        let mut entries = fs::read_dir(path)
            .with_context(|| format!("read backup target directory {}", path.display()))?
            .collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            collect(&entry.path(), files)?;
        }
        Ok(())
    }

    let mut files = Vec::new();
    for target in targets {
        collect(target, &mut files)?;
    }
    files.sort();
    files.dedup();
    Ok(files)
}

fn generate_backup_id() -> String {
    let mut bytes = [0u8; 4];
    rand::thread_rng().fill_bytes(&mut bytes);
    let suffix: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("backup-{}-{suffix}", now_ms())
}

pub(crate) fn is_generated_backup_id(value: &str) -> bool {
    let Some((timestamp, suffix)) = value
        .strip_prefix("backup-")
        .and_then(|value| value.rsplit_once('-'))
    else {
        return false;
    };
    !timestamp.is_empty()
        && timestamp.bytes().all(|byte| byte.is_ascii_digit())
        && suffix.len() == 8
        && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn validate_backup_id(value: &str) -> anyhow::Result<()> {
    let valid = !value.is_empty()
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
    if !valid {
        bail!("invalid backup id");
    }
    Ok(())
}

fn validate_backup_file_name(value: &str) -> anyhow::Result<()> {
    let path = Path::new(value);
    let components = path.components().collect::<Vec<_>>();
    let normal_components = components
        .iter()
        .all(|component| matches!(component, Component::Normal(_)));
    let codex_refresh_claim = matches!(
        components.as_slice(),
        [Component::Normal(dir), Component::Normal(digest)]
            if *dir == crate::infra::credentials::CODEX_REFRESH_CLAIMS_DIR
                && digest.to_str().is_some_and(|digest| digest.len() == 64
                    && digest.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
    );
    let allowed_nested_path = components.len() <= 1
        || matches!(components.first(), Some(Component::Normal(value)) if *value == "usage")
        || is_legacy_token_market_archive_path(path)
        || codex_refresh_claim;
    let valid = !value.is_empty()
        && !value.contains('\\')
        && !path.is_absolute()
        && normal_components
        && allowed_nested_path
        && (value.ends_with(".json")
            || value.ends_with(".jsonl")
            || value == "accounts.key"
            || value == DATABASE_FILE_NAME
            || codex_refresh_claim);
    if !valid {
        bail!("invalid backup file name");
    }
    Ok(())
}

fn is_legacy_token_market_archive_path(path: &Path) -> bool {
    let components = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(value) => value.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>();
    components.len() == 4
        && components[0] == "legacy-token-market-archive"
        && components[1] == "shares"
        && components[2].len() == 64
        && components[2].bytes().all(|byte| byte.is_ascii_hexdigit())
        && matches!(components[3], "shares.json" | "manifest.json")
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use base64::Engine;
    use serde_json::json;

    use super::*;

    #[test]
    fn backup_create_and_restore_round_trip_json_files() {
        let dir = std::env::temp_dir().join(format!(
            "tokenswitch-client-backup-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let config_path = dir.join("custom.json");
        crate::infra::storage::write_json_pretty(
            &config_path,
            &json!({"owner": {"email": "before@example.com"}}),
        )
        .unwrap();
        let backup = create_backup(
            &dir,
            std::slice::from_ref(&config_path),
            Some("test".to_string()),
            3,
        )
        .unwrap();
        crate::infra::storage::write_json_pretty(
            &config_path,
            &json!({"owner": {"email": "after@example.com"}}),
        )
        .unwrap();

        restore_backup(&dir, &backup.id).unwrap();

        let content = fs::read_to_string(config_path).unwrap();
        assert!(content.contains("before@example.com"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn backup_restore_keeps_newer_codex_refresh_claims() {
        let config = std::env::temp_dir().join(generate_backup_id());
        let claims = config.join(crate::infra::credentials::CODEX_REFRESH_CLAIMS_DIR);
        fs::create_dir_all(&claims).unwrap();
        let original = claims.join("a".repeat(64));
        fs::write(&original, b"1\n").unwrap();
        let backup = create_backup(&config, std::slice::from_ref(&claims), None, 3).unwrap();
        assert_eq!(backup.files.len(), 1);

        let newer = claims.join("b".repeat(64));
        fs::write(&newer, b"1\n").unwrap();
        fs::remove_file(&original).unwrap();
        restore_backup(&config, &backup.id).unwrap();
        assert!(original.is_file());
        assert!(newer.is_file());
        fs::remove_dir_all(config).unwrap();
    }

    #[test]
    fn backup_creation_enforces_configured_retention() {
        let dir = std::env::temp_dir().join(format!(
            "tokenswitch-client-backup-retention-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("custom.json");

        for revision in 0..6 {
            fs::write(&source, format!(r#"{{"revision":{revision}}}"#)).unwrap();
            create_backup(
                &dir,
                std::slice::from_ref(&source),
                Some("periodic".into()),
                3,
            )
            .unwrap();
        }

        assert_eq!(list_backups(&dir).unwrap().len(), 3);
        assert!(create_backup(&dir, std::slice::from_ref(&source), None, 0).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn low_space_prunes_oldest_automatic_backups_only_after_success() -> anyhow::Result<()> {
        const GIB: u64 = 1024 * 1024 * 1024;
        let dir = std::env::temp_dir().join(generate_backup_id());
        fs::create_dir_all(&dir)?;
        let source = dir.join("custom.json");
        fs::write(&source, b"{}")?;
        let create =
            |why: &str| create_backup_inner(&dir, std::slice::from_ref(&source), Some(why.into()));
        let manual = create("manual")?;
        let restore = create("pre-restore test")?;
        let named = create("periodic")?;
        rename_backup(&dir, &named.id, "keep")?;
        let download = create("periodic")?;
        let pin = Pin::new(&dir, &download.id);
        for _ in 0..3 {
            create("periodic")?;
        }
        let old = list_backups(&dir)?;
        let invalid = dir.join("unsupported.txt");
        fs::write(&invalid, b"invalid")?;
        assert!(create_backup(&dir, &[invalid], Some("periodic".into()), 1).is_err());
        assert_eq!(list_backups(&dir)?.len(), old.len());

        let new = create("periodic")?;
        let oldest = old
            .iter()
            .rev()
            .find(|b| {
                b.kind() == BackupKind::Automatic && b.name().is_none() && b.id != download.id
            })
            .unwrap();
        assert_eq!(
            prune_automatic(&dir, &new.id, 5, |_| Ok((2 * GIB, 10 * GIB)))?,
            None
        );
        assert_eq!(list_backups(&dir)?.len(), old.len() + 1);
        let mut checks = 0;
        let limit = prune_automatic(&dir, &new.id, 5, |_| {
            assert!(read_manifest(&dir, &new.id).is_ok());
            assert_eq!(read_manifest(&dir, &oldest.id).is_ok(), checks == 0);
            checks += 1;
            Ok((if checks == 1 { 3 * GIB } else { 4 * GIB }, 40 * GIB))
        })?;
        assert_eq!(limit, Some(4));
        assert_eq!(checks, 2);
        assert_eq!(
            prune_automatic(&dir, &new.id, 5, |_| Ok((GIB, 10 * GIB)))?,
            Some(2)
        );
        assert!(read_manifest(&dir, &download.id).is_ok());
        drop(pin);
        assert_eq!(
            prune_automatic(&dir, &new.id, 5, |_| Ok((0, 10 * GIB)))?,
            Some(1)
        );
        for backup in [manual, restore, named, new] {
            assert!(read_manifest(&dir, &backup.id).is_ok());
        }
        assert_eq!(list_backups(&dir)?.len(), 4);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn retention_protects_user_backups_and_limits_each_group() {
        let dir = std::env::temp_dir().join(generate_backup_id());
        let source = dir.join("custom.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&source, b"{}").unwrap();
        let create = |reason: Option<&str>| {
            create_backup(
                &dir,
                std::slice::from_ref(&source),
                reason.map(str::to_owned),
                20,
            )
            .unwrap()
        };
        for _ in 0..3 {
            create(None);
        }
        let named = create(Some("periodic"));
        rename_backup(&dir, &named.id, "keep").unwrap();
        for _ in 0..5 {
            create(Some("periodic"));
        }
        for reason in [
            "pre-restore a",
            "Tenant workspace export",
            "pre-restore b",
            "cloud-sync-upload",
        ] {
            create(Some(reason));
        }
        let before = list_backups(&dir).unwrap();
        let newest = |automatic: bool| {
            before
                .iter()
                .filter(|b| {
                    b.name().is_none()
                        && b.kind() != BackupKind::Manual
                        && (b.kind() == BackupKind::Automatic) == automatic
                })
                .take(3)
                .map(|b| b.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(prune_backups(&dir, 3).unwrap(), 3);
        let after = list_backups(&dir).unwrap();
        assert_eq!(after.len(), 10);
        assert_eq!(
            after
                .iter()
                .filter(|b| b.kind() == BackupKind::Manual)
                .count(),
            3
        );
        for id in newest(true)
            .into_iter()
            .chain(newest(false))
            .chain([named.id])
        {
            assert!(after.iter().any(|b| b.id == id));
        }
        assert!(delete_backup(&dir, "../invalid").is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rename_preserves_reason_restore_and_legacy_labels() {
        let dir = std::env::temp_dir().join(generate_backup_id());
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("custom.json");
        fs::write(&source, b"{}").unwrap();
        let create = |reason: &str| {
            create_backup(&dir, std::slice::from_ref(&source), Some(reason.into()), 3).unwrap()
        };
        let legacy = create("label:old");
        let automatic = create("periodic");
        rename_backup(&dir, &automatic.id, " new ").unwrap();
        prune_backups(&dir, 0).unwrap();
        let old = read_manifest(&dir, &legacy.id).unwrap();
        assert_eq!(old.kind(), BackupKind::Manual);
        assert_eq!(backup_entry_for_frontend(&old)["displayName"], "old");
        let renamed = read_manifest(&dir, &automatic.id).unwrap();
        assert_eq!(renamed.reason.as_deref(), Some("periodic"));
        assert_eq!(renamed.name(), Some("new"));
        fs::write(&source, b"null").unwrap();
        let result = restore_backup(&dir, &automatic.id).unwrap();
        assert_eq!(result.pre_restore.unwrap().kind(), BackupKind::PreRestore);
        assert_eq!(fs::read(&source).unwrap(), b"{}");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_backup_creation_removes_staging_directory() {
        let dir = std::env::temp_dir().join(format!(
            "tokenswitch-client-backup-failure-cleanup-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let unsupported = dir.join("unsupported.txt");
        fs::write(&unsupported, b"not a supported backup file").unwrap();

        assert!(create_backup(&dir, &[unsupported], None, 3).is_err());
        assert_eq!(fs::read_dir(backups_dir(&dir)).unwrap().count(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn retention_prunes_legacy_incomplete_backup_directories() {
        let dir = std::env::temp_dir().join(format!(
            "tokenswitch-client-backup-incomplete-prune-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let backups = backups_dir(&dir);
        let incomplete = backups.join("backup-123-abcdef12");
        let staging = backups.join(".backup-124-abcdef12.creating");
        let unrelated = backups.join("operator-notes");
        fs::create_dir_all(&incomplete).unwrap();
        fs::write(incomplete.join("accounts.key"), b"partial").unwrap();
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(&unrelated).unwrap();

        assert_eq!(prune_backups(&dir, 3).unwrap(), 2);
        assert!(!incomplete.exists());
        assert!(!staging.exists());
        assert!(unrelated.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn backup_round_trips_usage_directory_without_leaving_stale_events() {
        let dir = std::env::temp_dir().join(format!(
            "tokenswitch-client-backup-usage-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let usage = dir.join("usage");
        let events = usage.join("events");
        fs::create_dir_all(&events).unwrap();
        fs::write(usage.join("manifest.json"), br#"{"schemaVersion":1}"#).unwrap();
        fs::write(usage.join("requests.json"), br#"{"logs":["before"]}"#).unwrap();
        fs::write(events.join("2026-08-10.jsonl"), b"before\n").unwrap();

        let backup = create_backup(&dir, std::slice::from_ref(&usage), None, 3).unwrap();
        assert!(backup
            .files
            .iter()
            .any(|file| file.file_name == "usage/events/2026-08-10.jsonl"));
        fs::write(usage.join("requests.json"), br#"{"logs":["after"]}"#).unwrap();
        fs::write(events.join("2026-08-11.jsonl"), b"stale\n").unwrap();

        restore_backup(&dir, &backup.id).unwrap();

        assert!(fs::read_to_string(usage.join("requests.json"))
            .unwrap()
            .contains("before"));
        assert!(events.join("2026-08-10.jsonl").exists());
        assert!(!events.join("2026-08-11.jsonl").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn backup_and_restore_exclude_retired_legacy_share_archive_payloads() {
        let dir = std::env::temp_dir().join(format!(
            "tokenswitch-client-backup-legacy-share-archive-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let digest = "a".repeat(64);
        let archive_root = dir.join("legacy-token-market-archive");
        let entry = archive_root.join("shares").join(&digest);
        fs::create_dir_all(&entry).unwrap();
        fs::write(entry.join("shares.json"), br#"{"shares":[]}"#).unwrap();
        fs::write(
            entry.join("manifest.json"),
            format!(r#"{{"sourceSha256":"{digest}"}}"#),
        )
        .unwrap();
        let shares = dir.join("shares.json");
        fs::write(&shares, br#"{"shares":[]}"#).unwrap();

        let backup = create_backup(&dir, &[shares.clone(), archive_root.clone()], None, 3).unwrap();
        assert_eq!(
            backup
                .files
                .iter()
                .map(|file| file.file_name.as_str())
                .collect::<Vec<_>>(),
            vec!["shares.json"]
        );

        let mut historical_manifest = backup.clone();
        historical_manifest.files.push(BackupFile::plain(
            format!("legacy-token-market-archive/shares/{digest}/shares.json"),
            br#"{"shares":[]}"#.len() as u64,
        ));
        assert_eq!(restorable_manifest(historical_manifest).files.len(), 1);

        fs::remove_dir_all(&archive_root).unwrap();
        fs::write(&shares, br#"{"shares":[{"id":"new"}]}"#).unwrap();

        restore_backup(&dir, &backup.id).unwrap();

        assert_eq!(fs::read(&shares).unwrap(), br#"{"shares":[]}"#);
        assert!(!archive_root.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn restore_validator_failure_prevents_live_file_replacement() {
        let dir = std::env::temp_dir().join(format!(
            "tokenswitch-client-backup-provider-stage-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("providers.json");
        let live = br#"{"providers":[]}"#;
        fs::write(&path, live).unwrap();
        let backup = create_backup(&dir, std::slice::from_ref(&path), None, 3).unwrap();
        let backup_file = backup_dir(&dir, &backup.id).unwrap().join("providers.json");
        let malformed = br#"{"providers":"bad"}"#;
        fs::write(&backup_file, malformed).unwrap();
        let mut manifest = read_manifest(&dir, &backup.id).unwrap();
        manifest.files[0].size_bytes = malformed.len() as u64;
        crate::infra::storage::write_json_pretty(
            &backup_dir(&dir, &backup.id)
                .unwrap()
                .join(BACKUP_MANIFEST_FILE_NAME),
            &manifest,
        )
        .unwrap();

        let error = restore_backup_with_validator(&dir, &backup.id, |stage_dir, _| {
            let value: Value =
                serde_json::from_slice(&fs::read(stage_dir.join("providers.json"))?)?;
            if !value.get("providers").is_some_and(Value::is_array) {
                anyhow::bail!("validate staged providers.json");
            }
            Ok(())
        })
        .unwrap_err();

        assert!(error.to_string().contains("validate staged providers.json"));
        assert_eq!(fs::read(&path).unwrap(), live);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn restore_validator_can_reject_multiple_store_schemas() {
        assert_malformed_store_is_rejected(
            "email-auth.json",
            br#"{"email":"owner@example.com","verifiedAt":1}"#,
            br#"{"invalid":"shape"}"#,
            "validate staged email-auth.json",
        );
        assert_malformed_store_is_rejected(
            "tunnels.json",
            br#"{"statuses":{}}"#,
            br#"{"statuses":"bad"}"#,
            "validate staged tunnels.json",
        );
    }

    fn assert_malformed_store_is_rejected(
        file_name: &str,
        live: &[u8],
        malformed: &[u8],
        expected_error: &str,
    ) {
        let dir = std::env::temp_dir().join(format!(
            "tokenswitch-client-backup-schema-stage-test-{}-{}",
            file_name,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(file_name);
        fs::write(&path, live).unwrap();
        let backup = create_backup(&dir, std::slice::from_ref(&path), None, 3).unwrap();
        let backup_file = backup_dir(&dir, &backup.id).unwrap().join(file_name);
        fs::write(&backup_file, malformed).unwrap();
        let mut manifest = read_manifest(&dir, &backup.id).unwrap();
        manifest.files[0].size_bytes = malformed.len() as u64;
        crate::infra::storage::write_json_pretty(
            &backup_dir(&dir, &backup.id)
                .unwrap()
                .join(BACKUP_MANIFEST_FILE_NAME),
            &manifest,
        )
        .unwrap();

        let error = restore_backup_with_validator(&dir, &backup.id, |stage_dir, _| {
            let value: Value = serde_json::from_slice(&fs::read(stage_dir.join(file_name))?)?;
            let valid = match file_name {
                "email-auth.json" => value.get("email").is_some_and(Value::is_string),
                "tunnels.json" => value.get("statuses").is_some_and(Value::is_object),
                _ => false,
            };
            if !valid {
                anyhow::bail!(expected_error.to_string());
            }
            Ok(())
        })
        .unwrap_err();

        assert!(error.to_string().contains(expected_error), "{error:#}");
        assert_eq!(fs::read(&path).unwrap(), live);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn account_key_is_restored() {
        let dir = std::env::temp_dir().join(format!(
            "tokenswitch-client-backup-account-key-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("accounts.key");
        let before = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([7_u8; 32]);
        fs::write(&path, format!("{before}\n")).unwrap();
        let backup = create_backup(&dir, std::slice::from_ref(&path), None, 3).unwrap();
        let after = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([8_u8; 32]);
        fs::write(&path, format!("{after}\n")).unwrap();

        restore_backup(&dir, &backup.id).unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap().trim(), before);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn backup_files_and_directories_are_private() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "tokenswitch-client-backup-permissions-test-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("custom.json");
        fs::write(&source, b"{}").unwrap();

        let backup = create_backup(&dir, std::slice::from_ref(&source), None, 3).unwrap();
        let root = backups_dir(&dir);
        let backup_path = backup_dir(&dir, &backup.id).unwrap();

        assert_eq!(
            fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&backup_path).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(backup_path.join("custom.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
