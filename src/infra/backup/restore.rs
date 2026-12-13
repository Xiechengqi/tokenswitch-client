//! The existence of the pending directory is the commit boundary. The caller
//! holds the data-directory lock and serializes backup and store mutations.
use std::fs::{File, OpenOptions};
use std::io::{self, Read};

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
        let targets = manifest_targets(config_dir, &manifest)?;
        check_space(&root, &expand_backup_sources(&targets)?, &manifest.files)?;
        fs::create_dir(&stage).context("create private restore stage")?;
        let prepared = prepare(config_dir, &stage, manifest, targets, validate);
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
        if file.file_name == "server-store.sqlite3" {
            ensure_sqlite_quiescent(&source)?;
            ensure_sqlite_quiescent(config_dir)?;
        }
        stage_file(&source, &incoming, file)
            .map_err(|error| anyhow::anyhow!("stage backup file {}: {error:#}", file.file_name))?;
    }
    let mut replacements = Vec::with_capacity(targets.len());
    for target in &targets {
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
        });
    }

    validate(&incoming, &manifest)?;
    let before = create_backup_inner(
        config_dir,
        &targets,
        Some(format!("pre-restore {}", manifest.id)),
        None,
    )
    .context("create mandatory pre-restore backup")?;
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
            pre_restore: Some(before),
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
    let path = source.join(relative);
    ensure!(
        fs::symlink_metadata(&path)?.is_file(),
        "invalid backup source"
    );
    let input = File::open(&path)?;
    let actual = input.metadata()?.len();
    ensure!(
        actual == file.size_bytes,
        "backup file size mismatch: manifest={}, actual={actual}",
        file.size_bytes
    );
    let destination = incoming.join(relative);
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = options.open(&destination)?;
    let copied = io::copy(
        &mut input.take(file.size_bytes.saturating_add(1)),
        &mut output,
    )?;
    ensure!(
        copied == file.size_bytes,
        "backup file changed during staging"
    );
    output.sync_all()?;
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
        rename_synced(&incoming.join(&entry.name), &live)?;
    }
    Ok(())
}

fn rename_synced(from: &Path, to: &Path) -> anyhow::Result<()> {
    ensure!(
        !present(to)?,
        "restore destination unexpectedly exists: {}",
        to.display()
    );
    fs::rename(from, to).with_context(|| format!("move {} to {}", from.display(), to.display()))?;
    #[cfg(test)]
    tests::interrupt_at_rename()?;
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
        for entry in journal.iter().rev() {
            let live = config_dir.join(&entry.name);
            let old = pending.join(PREVIOUS).join(&entry.name);
            let staged = pending.join(INCOMING).join(&entry.name);
            if !present(&staged)? {
                ensure!(
                    present(&old)? == entry.existed,
                    "missing rollback evidence for {}",
                    entry.name
                );
                rename_synced(&live, &staged)?;
            }
            if present(&old)? {
                ensure!(entry.existed, "unexpected rollback file for {}", entry.name);
                rename_synced(&old, &live)?;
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
