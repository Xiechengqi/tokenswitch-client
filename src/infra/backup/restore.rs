//! The existence of the pending directory is the commit boundary. The caller
//! holds the data-directory lock and serializes backup and store mutations.
use std::fs::File;
use std::io;

use anyhow::ensure;
use sha2::{Digest, Sha256};

use super::*;
use crate::infra::credentials::CODEX_REFRESH_CLAIMS_DIR;
use crate::infra::storage::sync_directory;

const INACTIVE: &str = ".restore-staging";
const PENDING: &str = ".restore-pending";
const JOURNAL: &str = "replacements.json";
const INCOMING: &str = "incoming";
const PREVIOUS: &str = "previous";

#[derive(Debug, thiserror::Error)]
#[error(transparent)]
struct BeforeReplacement(anyhow::Error);

pub fn restore_replacement_not_started(error: &anyhow::Error) -> bool {
    error.is::<BeforeReplacement>()
}

pub fn restore_pending(config_dir: &Path) -> bool {
    let dir = backups_dir(config_dir);
    [PENDING, INACTIVE]
        .iter()
        .any(|name| present(&dir.join(name)).unwrap_or(true))
}

fn present(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_symlink() => Err(io::Error::other("symlink in restore path")),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Replacement {
    name: String,
    existed: bool,
    /// Moved away without a replacement. Omitted from ordinary journals, so
    /// their checksum stays the same as in earlier releases.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    removed: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    replacements: Vec<Replacement>,
    sha256: String,
}

fn checksum(entries: &[Replacement]) -> anyhow::Result<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(entries)?)))
}

pub(super) fn run(
    config_dir: &Path,
    backup_id: &str,
    replaces: &[PathBuf],
    validate: impl FnOnce(&Path, &BackupManifest) -> anyhow::Result<()>,
) -> anyhow::Result<BackupRestoreResult> {
    let root = backups_dir(config_dir);
    let stage = root.join(INACTIVE);
    let pending = root.join(PENDING);
    let (result, replacements) = (|| {
        ensure!(
            !restore_pending(config_dir),
            "backup restore requires startup recovery"
        );
        let metadata = fs::symlink_metadata(&root)?;
        ensure!(metadata.is_dir(), "invalid backups directory");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                metadata.dev() == fs::metadata(config_dir)?.dev(),
                "restore staging requires the same filesystem as the working data"
            );
        }
        let source = backup_dir(config_dir, backup_id)?;
        ensure!(
            fs::symlink_metadata(&source)?.is_dir()
                && fs::symlink_metadata(source.join(BACKUP_MANIFEST_FILE_NAME))?.is_file(),
            "invalid backup directory or manifest"
        );
        let manifest = restorable_manifest(read_manifest(config_dir, backup_id)?);
        ensure!(manifest.id == backup_id, "backup id and manifest disagree");
        let mut targets = manifest_targets(config_dir, &manifest)?;
        let restored = targets.len();
        for path in replaces {
            if !targets.contains(path) && present(path)? {
                targets.push(path.clone());
            }
        }
        check_space(&root, &expand_backup_sources(&targets)?, &manifest.files)?;
        fs::create_dir(&stage).context("create private restore stage")?;
        let prepared = prepare(config_dir, &stage, manifest, targets, restored, validate);
        if prepared.is_err() {
            cleanup_incomplete_backup_dir(&stage);
        }
        prepared
    })()
    .map_err(BeforeReplacement)?;

    // Only start moving live files once the rollback instructions are durable.
    rename_synced(&stage, &pending)?;
    if let Err(error) = install(config_dir, &pending, &replacements) {
        recover_interrupted_restore(config_dir)
            .with_context(|| format!("restore failed ({error:#}) and rollback needs recovery"))?;
        return Err(error);
    }
    finish(&root)?;
    Ok(result)
}

fn prepare(
    config_dir: &Path,
    stage: &Path,
    manifest: BackupManifest,
    targets: Vec<PathBuf>,
    restored: usize,
    validate: impl FnOnce(&Path, &BackupManifest) -> anyhow::Result<()>,
) -> anyhow::Result<(BackupRestoreResult, Vec<Replacement>)> {
    set_private_directory_permissions(stage)?;
    let incoming = stage.join(INCOMING);
    let previous = stage.join(PREVIOUS);
    for dir in [&incoming, &previous] {
        fs::create_dir(dir)?;
        set_private_directory_permissions(dir)?;
    }
    let source = backup_dir(config_dir, &manifest.id)?;
    for file in &manifest.files {
        if file.file_name == DATABASE_FILE_NAME {
            ensure_sqlite_quiescent(&source)?;
            ensure_sqlite_quiescent(config_dir)?;
        }
        ensure!(
            file.file_name != SHARE_SYNC_FENCE,
            "backup cannot supply a Share sync fence"
        );
        stage_file(&source, &incoming, file)
            .map_err(|error| anyhow::anyhow!("stage backup file {}: {error:#}", file.file_name))?;
    }
    let mut replacements = Vec::with_capacity(targets.len());
    for (at, target) in targets.iter().enumerate() {
        let name = target
            .file_name()
            .and_then(|s| s.to_str())
            .context("invalid restore target")?;
        // Claims are immutable, additive fences. A concurrent or newer claim
        // must never disappear, even on rollback.
        if name == CODEX_REFRESH_CLAIMS_DIR {
            continue;
        }
        replacements.push(Replacement {
            name: name.to_owned(),
            existed: present(target)?,
            removed: at >= restored,
        });
    }

    validate(&incoming, &manifest)?;
    // The validator may stage a local fence alongside the verified files.
    // Journal it for rollback, but never put it in either backup manifest.
    if present(&incoming.join(SHARE_SYNC_FENCE))? {
        replacements.push(Replacement {
            name: SHARE_SYNC_FENCE.into(),
            existed: present(&config_dir.join(SHARE_SYNC_FENCE))?,
            removed: false,
        });
    }
    // Only an empty data directory has nothing to go back to.
    let before = if expand_backup_sources(&targets)?.is_empty() {
        None
    } else {
        Some(
            create_backup_inner(
                config_dir,
                &targets,
                Some(format!("pre-restore {}", manifest.id)),
            )
            .context("create mandatory pre-restore backup")?,
        )
    };
    // An interrupted write is still inactive. Only a synced journal can
    // become pending, and its checksum covers even previously absent files.
    let journal = Journal {
        sha256: checksum(&replacements)?,
        replacements,
    };
    let file = File::create_new(stage.join(JOURNAL))?;
    serde_json::to_writer(&file, &journal)?;
    file.sync_all()?;
    sync_directory(&incoming)?;
    sync_directory(stage)?;
    Ok((
        BackupRestoreResult {
            restored: manifest,
            pre_restore: before,
        },
        journal.replacements,
    ))
}

fn stage_file(source: &Path, incoming: &Path, file: &BackupFile) -> anyhow::Result<()> {
    let relative = Path::new(&file.file_name);
    let mut path = source.to_owned();
    let mut dest = incoming.to_owned();
    for dir in relative
        .parent()
        .context("invalid backup path")?
        .components()
    {
        path.push(dir);
        dest.push(dir);
        ensure!(
            fs::symlink_metadata(&path)?.is_dir(),
            "invalid backup subdirectory"
        );
        if !dest.try_exists()? {
            fs::create_dir(&dest)?;
            set_private_directory_permissions(&dest)?;
            sync_directory(dest.parent().unwrap())?;
        }
    }
    file.stage(source, &incoming.join(relative))?;
    sync_directory(&dest)
}

fn install(config_dir: &Path, pending: &Path, replacements: &[Replacement]) -> anyhow::Result<()> {
    let incoming = pending.join(INCOMING);
    let claims = incoming.join(CODEX_REFRESH_CLAIMS_DIR);
    if claims.try_exists()? {
        let live = config_dir.join(CODEX_REFRESH_CLAIMS_DIR);
        fs::create_dir_all(&live)?;
        set_private_directory_permissions(&live)?;
        for entry in fs::read_dir(&claims)? {
            let entry = entry?;
            match fs::hard_link(entry.path(), live.join(entry.file_name())) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                result => result?,
            }
        }
        sync_directory(&live)?;
        sync_directory(config_dir)?;
    }
    for entry in replacements {
        let live = config_dir.join(&entry.name);
        if entry.existed {
            rename_synced(&live, &pending.join(PREVIOUS).join(&entry.name))?;
        }
        if !entry.removed {
            let staged = incoming.join(&entry.name);
            if entry.existed {
                replace_live(&staged, &live)?;
            } else {
                rename_synced(&staged, &live)?;
            }
        }
    }
    Ok(())
}

fn rename_synced(from: &Path, to: &Path) -> anyhow::Result<()> {
    ensure!(
        !present(to)?,
        "restore destination unexpectedly exists: {}",
        to.display()
    );
    move_synced(from, to)
}

// Only the live name may be reused, and only after we have the original
// in previous/. One atomic rename leaves no extra journal state to recover.
fn replace_live(from: &Path, live: &Path) -> anyhow::Result<()> {
    if present(live)? {
        ensure!(
            fs::symlink_metadata(live)?.is_file() && fs::symlink_metadata(from)?.is_file(),
            "unexpected non-file at restore destination: {}",
            live.display()
        );
    }
    move_synced(from, live)
}

fn move_synced(from: &Path, to: &Path) -> anyhow::Result<()> {
    ensure!(present(from)?, "missing restore source: {}", from.display());
    fs::rename(from, to).with_context(|| format!("move {} to {}", from.display(), to.display()))?;
    #[cfg(test)]
    tests::interrupt_at_rename(from, to)?;
    let destination = to.parent().unwrap();
    sync_directory(destination)?;
    if let Some(source) = from.parent().filter(|path| *path != destination) {
        sync_directory(source)?;
    }
    Ok(())
}

fn finish(root: &Path) -> anyhow::Result<()> {
    let inactive = root.join(INACTIVE);
    let pending = root.join(PENDING);
    if present(&pending)? {
        rename_synced(&pending, &inactive)?;
    }
    fs::remove_dir_all(&inactive).context("remove inactive restore stage")?;
    sync_directory(root)
}

/// Run under the data-directory lock before reading any live stores.
/// A completed rollback has the exact same layout as an untouched entry.
pub fn recover_interrupted_restore(config_dir: &Path) -> anyhow::Result<()> {
    let root = backups_dir(config_dir);
    let pending = root.join(PENDING);
    if !restore_pending(config_dir) {
        return Ok(());
    }
    ensure!(
        fs::symlink_metadata(&root)?.is_dir(),
        "invalid backups directory"
    );
    let inactive = root.join(INACTIVE);
    let active = present(&pending)?;
    let stage = if active { &pending } else { &inactive };
    ensure!(
        fs::symlink_metadata(stage)?.is_dir() && (!active || !present(&inactive)?),
        "invalid restore directory"
    );
    for entry in fs::read_dir(stage)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        ensure!(
            match entry.file_name().to_str() {
                Some(INCOMING | PREVIOUS) => kind.is_dir(),
                Some(JOURNAL) => kind.is_file(),
                _ => false,
            },
            "unexpected file in restore directory"
        );
    }
    if active {
        let journal: Journal = serde_json::from_reader(io::BufReader::new(
            File::open(pending.join(JOURNAL)).context("read pending restore journal")?,
        ))
        .context("decode pending restore journal")?;
        ensure!(
            checksum(&journal.replacements)? == journal.sha256,
            "restore journal checksum mismatch"
        );
        let journal = journal.replacements;
        for subdir in [PREVIOUS, INCOMING] {
            ensure!(
                fs::symlink_metadata(pending.join(subdir))?.is_dir(),
                "invalid pending restore layout"
            );
        }
        let mut names = BTreeSet::new();
        for entry in &journal {
            if entry.name != "usage" {
                validate_backup_file_name(&entry.name)?;
                ensure!(!entry.name.contains('/'), "invalid restore journal target");
            }
            ensure!(
                names.insert(entry.name.as_str()),
                "duplicate restore journal target"
            );
        }
        for old in fs::read_dir(pending.join(PREVIOUS))? {
            ensure!(
                old?.file_name()
                    .to_str()
                    .is_some_and(|name| names.contains(name)),
                "untracked rollback file"
            );
        }
        // Validation can stage current dependencies and SQLite sidecars
        // without adding them to the replacement list.
        for item in fs::read_dir(pending.join(INCOMING))? {
            let item = item?;
            let name = item.file_name();
            let name = name.to_str().context("invalid incoming file name")?;
            let kind = item.file_type()?;
            let valid = match name {
                CODEX_REFRESH_CLAIMS_DIR => kind.is_dir(),
                "usage" => kind.is_dir() && names.contains(name),
                "server-store.sqlite3-shm" | "server-store.sqlite3-wal" => {
                    kind.is_file() && names.contains(DATABASE_FILE_NAME)
                }
                "providers.json"
                | "accounts.json"
                | "accounts.key"
                | "shares.json"
                | "data-retirement-audit.json" => kind.is_file(),
                _ => kind.is_file() && names.contains(name),
            };
            ensure!(valid, "untracked incoming file: {name}");
        }
        for entry in journal.iter().rev() {
            let live = config_dir.join(&entry.name);
            let old = pending.join(PREVIOUS).join(&entry.name);
            let staged = pending.join(INCOMING).join(&entry.name);
            let has_old = present(&old)?;
            ensure!(
                !has_old || entry.existed,
                "unexpected rollback file for {}",
                entry.name
            );
            if !entry.removed && !present(&staged)? {
                ensure!(
                    has_old == entry.existed,
                    "missing rollback evidence for {}",
                    entry.name
                );
                if has_old && !present(&live)? {
                    // Only the original survived. Preserve evidence for a
                    // second crash immediately after moving it back.
                    ensure!(
                        fs::symlink_metadata(&old)?.is_file(),
                        "missing restore directory"
                    );
                    fs::hard_link(&old, &staged)?;
                    sync_directory(staged.parent().unwrap())?;
                } else {
                    rename_synced(&live, &staged)?;
                }
            }
            if has_old {
                replace_live(&old, &live)?;
            }
            ensure!(
                present(&live)? == entry.existed,
                "incomplete restore rollback for {}",
                entry.name
            );
        }
        sync_directory(config_dir)?;
    }
    finish(&root)
}

#[cfg(test)]
mod tests;
