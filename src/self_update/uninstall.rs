//! Uninstall runs after the Tokio runtime (and its database writers) has dropped.
//! Never accept paths from the control request. Keep a non-resumable stop marker.
use crate::infra::storage::{acquire_data_directory_lock, write_bytes_atomic, write_json_pretty};
use anyhow::{ensure, Context};
use std::fs;
use std::path::Path;

const PENDING: &str = ".tokenswitch-uninstall.json";
const STOPPED: &str = ".tokenswitch-uninstalled";
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Job {
    pub request_id: String,
    pub api_base: String,
    pub receipt: String,
}

pub fn pending(root: &Path) -> bool {
    root.join(PENDING).symlink_metadata().is_ok()
}
pub fn stopped(root: &Path) -> bool {
    root.join(STOPPED).symlink_metadata().is_ok()
}
pub fn reinitialize(root: &Path) -> anyhow::Result<()> {
    ensure!(!pending(root), "Client cleanup is incomplete");
    if stopped(root) {
        fs::remove_file(root.join(STOPPED))?;
    }
    Ok(())
}

fn owned_file(name: &str) -> bool {
    matches!(
        name,
        "server.json"
            | "accounts.key"
            | "providers.json"
            | "accounts.json"
            | "shares.json"
            | "workspace-chat.json"
            | "market-lease.json"
            | "model-pricing.json"
            | "lease-upgrade-policy.json"
            | "email-auth.json"
            | "web-auth-sessions.json"
            | "ui-settings.json"
            | "service-alerts.json"
            | "tunnels.json"
            | "provider-health.json"
            | "upgrade-helper.json"
            | "upgrade-state.json"
            | "upgrade-skip.json"
            | "restart-operation.json"
            | "startup-state.json"
            | "server-store-check.json"
            | "server-store-migration.json"
            | "server-store-activation-request.json"
            | "universal-providers.json"
            | "data-retirement-audit.json"
            | "grok-media-tasks.json"
            | "codex-cli-version-cache.json"
            | "opencode-zen-catalog.json"
            | "account-reset-restore-fence.json"
            | "share-value-quota-restore-fence.json"
            | "share-value-quota-degraded.json"
            | ".codex-workspace-rebind-transaction.json"
            | "shutdown-latch.json"
            | super::shutdown::RESUME_FILE
    ) || name
        .strip_prefix("server.before-owner-")
        .and_then(|s| s.strip_suffix(".json"))
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
        || [
            "server-store.sqlite3",
            "router-control.sqlite",
            "muse-media.sqlite",
            "claude-thread-profiles.sqlite3",
        ]
        .iter()
        .any(|db| {
            name.strip_prefix(db)
                .is_some_and(|s| matches!(s, "" | "-shm" | "-wal" | "-journal"))
        })
}
fn owned_dir(name: &str) -> bool {
    matches!(
        name,
        "log"
            | "backups"
            | "migration-backups"
            | "runtime"
            | "usage"
            | "workspaces"
            | "debug-capture"
            | "image-capabilities"
            | "provider-migrations"
            | "legacy-token-market-archive"
            | "codex-refresh-claims"
            | "oauth-refresh-pending"
            | "oauth-refresh-recovery"
            | "oauth-refresh-quarantine"
            | ".codex-workspace-rebind-stage"
            | ".codex-banked-reset-locks"
            | ".workbuddy-checkin-locks"
    )
}

// Even a directory named "backups" or "log" may be shared with unrelated
// tools when --config-dir was overridden. Validate each descendant first.
fn owned_entry(parent: &str, name: &str, dir: bool) -> bool {
    let hex64 = |s: &str| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit());
    let uuid = |s: &str| uuid::Uuid::parse_str(s).is_ok();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let json_hash = || name.strip_suffix(".json").is_some_and(hex64);
    let mut parts = parent.split('/');
    let namespace = parts.next().unwrap_or_default();
    let child = parts.next();
    match (namespace, child) {
        ("", _) => {
            if dir {
                owned_dir(name)
            } else {
                owned_file(name)
            }
        }
        ("log", None) => {
            !dir && [
                "tokenswitch-client.log",
                "server.log",
                "restart-helper.log",
                "audit-events.jsonl",
                "audit-upload-cursor.json",
            ]
            .iter()
            .any(|base| {
                name == *base
                    || name
                        .strip_prefix(&format!("{base}."))
                        .is_some_and(|suffix| {
                            digits(suffix) || matches!(suffix, "rotate-tmp" | "tmp")
                        })
            })
        }
        ("backups", None) => {
            if !dir {
                return crate::infra::backup::STATUS_FILES.contains(&name);
            }
            crate::infra::backup::archive::is_import_stage(name)
                || crate::infra::backup::is_generated_backup_id(
                    name.strip_prefix('.')
                        .and_then(|s| s.strip_suffix(".creating"))
                        .unwrap_or(name),
                )
        }
        ("migration-backups", None) => dir && name.starts_with("server-store-"),
        ("workspaces", None) => {
            dir && (name == "owner" || name.strip_prefix("lease-").is_some_and(uuid))
        }
        ("backups" | "migration-backups" | "workspaces", Some(_)) => {
            let rest = parts.collect::<Vec<_>>().join("/");
            if rest.is_empty()
                && !dir
                && namespace == "backups"
                && name == crate::infra::backup::COMPRESSED_DATABASE
            {
                return true;
            }
            if rest.is_empty()
                && !dir
                && matches!(name, "manifest.json" | ".server-store-backup-complete")
            {
                return true;
            }
            if rest.is_empty()
                && !dir
                && namespace == "workspaces"
                && name.starts_with("upgrade-")
                && name.ends_with(".json")
            {
                return true;
            }
            owned_entry(&rest, name, dir)
        }
        ("usage", None) => {
            if dir {
                name == "events"
            } else {
                matches!(name, "manifest.json" | "requests.json" | "rollups.json")
            }
        }
        ("usage", Some("events")) => {
            !dir && name
                .strip_suffix(".jsonl")
                .is_some_and(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok())
        }
        ("debug-capture", None) => dir && uuid(name),
        ("debug-capture", Some(_)) => !dir && hex64(name),
        ("image-capabilities", None) => {
            if dir {
                name == "entries"
            } else {
                name == ".lock"
            }
        }
        ("image-capabilities", Some("entries")) => {
            !dir && (json_hash() || name.strip_suffix(".bin").is_some_and(hex64))
        }
        ("provider-migrations", None) => dir && name == "s1-to-s2",
        ("provider-migrations", Some("s1-to-s2")) => {
            !dir && matches!(name, "manifest.json" | "providers.s1.snapshot.json")
        }
        ("runtime", None) => dir && name == "opencode-zen",
        ("runtime", Some("opencode-zen")) => match parts.count() {
            0 => dir && name.starts_with("bun-"),
            1 => dir && name.starts_with("bun-linux-"),
            2 => !dir && (name == "bun" || name.starts_with("download-") && name.ends_with(".zip")),
            _ => false,
        },
        ("legacy-token-market-archive", None) => dir && name == "shares",
        ("legacy-token-market-archive", Some("shares")) => {
            if dir {
                hex64(name)
            } else {
                matches!(name, "manifest.json" | "shares.json")
            }
        }
        ("codex-refresh-claims", None) => !dir && hex64(name),
        ("oauth-refresh-pending" | "oauth-refresh-recovery", None) => !dir && json_hash(),
        ("oauth-refresh-quarantine", None) => {
            !dir && name.ends_with(".json") && name.split('-').next().is_some_and(hex64)
        }
        (".codex-workspace-rebind-stage", None) => !dir && owned_file(name),
        (".codex-banked-reset-locks" | ".workbuddy-checkin-locks", None) => {
            !dir && name.strip_suffix(".lock").is_some_and(hex64)
        }
        _ => false,
    }
}

// Walk via pinned directory descriptors. Reject symlinks, foreign mounts and
// special files during both preview and execution. Never remove the root.
#[cfg(target_os = "linux")]
fn walk(root: &Path, parent: &str, delete: bool, parent_mount: Option<&str>) -> anyhow::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let handle = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root)?;
    let fd = handle.as_raw_fd();
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{fd}"))?;
    let mount = info
        .lines()
        .find(|s| s.starts_with("mnt_id:"))
        .context("missing mount id")?;
    ensure!(
        parent_mount.is_none_or(|m| m == mount),
        "nested mount in Client data"
    );
    ensure!(
        parent.matches('/').count() < 16,
        "unexpected Client data depth"
    );
    if delete
        && parent.split('/').any(|p| p == "migration-backups")
        && handle.metadata()?.permissions().readonly()
    {
        use std::os::unix::fs::PermissionsExt;
        handle.set_permissions(fs::Permissions::from_mode(0o700))?;
    }
    let base = std::path::PathBuf::from(format!("/proc/self/fd/{fd}"));
    for entry in fs::read_dir(&base)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_str().context("unsupported Client data name")?;
        if parent.is_empty() && matches!(name, PENDING | STOPPED | ".tokenswitch-client.lock") {
            ensure!(entry.file_type()?.is_file(), "invalid Client marker");
            continue;
        }
        let kind = entry.file_type()?;
        ensure!(
            owned_entry(parent, name, kind.is_dir()),
            "unrecognized entry in Client directory: {parent}/{name}"
        );
        ensure!(
            kind.is_file() || kind.is_dir(),
            "unsafe entry in Client directory"
        );
        let path = entry.path();
        if kind.is_dir() {
            let relative = if parent.is_empty() {
                name.to_string()
            } else {
                format!("{parent}/{name}")
            };
            walk(&path, &relative, delete, Some(mount))?;
            if delete {
                fs::remove_dir(path)?;
            }
        } else if delete {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}
#[cfg(not(target_os = "linux"))]
fn walk(_: &Path, _: &str, _: bool, _: Option<&str>) -> anyhow::Result<()> {
    anyhow::bail!("remote cleanup requires Linux")
}

pub fn preview(root: &Path) -> anyhow::Result<()> {
    let path = fs::canonicalize(root)?;
    if let Some(custom) = std::env::var_os("TOKENSWITCH_IMAGE_STORE_DIR").filter(|s| !s.is_empty())
    {
        ensure!(
            root.join(custom) == root.join("image-capabilities"),
            "custom image store must be handled on the host"
        );
    }
    ensure!(
        path.parent().and_then(Path::parent).is_some() && !root.symlink_metadata()?.is_symlink(),
        "unsafe Client root"
    );
    ensure!(
        root.join(".tokenswitch-client.lock")
            .symlink_metadata()?
            .is_file(),
        "missing Client directory lock"
    );
    ensure!(
        !crate::infra::backup::restore_pending(root),
        "backup recovery pending"
    );
    walk(root, "", false, None)
}
pub(crate) fn same_job(root: &Path, id: &str, receipt: &str) -> bool {
    fs::read(root.join(PENDING))
        .ok()
        .and_then(|b| serde_json::from_slice::<Job>(&b).ok())
        .is_some_and(|j| j.request_id == id && j.receipt == receipt)
}
pub fn prepare(root: &Path, job: &Job) -> anyhow::Result<()> {
    if pending(root) {
        ensure!(
            same_job(root, &job.request_id, &job.receipt),
            "uninstall in progress"
        );
        return Ok(());
    }
    preview(root)?;
    write_json_pretty(&root.join(PENDING), job)
}

pub fn finish(root: &Path) -> anyhow::Result<()> {
    ensure!(
        root.join(PENDING).symlink_metadata()?.is_file(),
        "invalid cleanup marker"
    );
    let job: Job = serde_json::from_slice(&fs::read(root.join(PENDING))?)?;
    let result = (|| -> anyhow::Result<()> {
        preview(root)?;
        let _guard = acquire_data_directory_lock(root)?;
        write_bytes_atomic(&root.join(STOPPED), b"uninstalled\n")?;
        walk(root, "", true, None)?;
        ensure!(
            fs::read_dir(root)?.count() == 3,
            "Client files remain after cleanup"
        );
        fs::remove_file(root.join(PENDING))?;
        crate::infra::storage::sync_directory(root)?;
        Ok(())
    })();
    // A one-use receipt is independent of the installation being retired.
    let cleaned = result.is_ok();
    if super::shutdown::valid_request_id(&job.request_id) && !job.api_base.is_empty() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(async {
            if let Ok(builder) = crate::infra::http::outbound_client_builder() {
                if let Ok(client) = builder
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(std::time::Duration::from_secs(5))
                    .build()
                {
                    for _ in 0..3 {
                        if client
                            .post(format!(
                                "{}/v1/client-lifecycle/operations/{}/receipt",
                                job.api_base.trim_end_matches('/'),
                                job.request_id
                            ))
                            .json(&serde_json::json!({"receipt":job.receipt,"ok":result.is_ok()}))
                            .send()
                            .await
                            .is_ok_and(|r| r.status().is_success())
                        {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                    }
                }
            }
        });
    }
    // Unit tests must not touch the host's service manager or binaries.
    if cleaned && cfg!(not(test)) {
        remove_installation(root);
    }
    result
}

/// After the data is gone, return the host to a never-installed state:
/// remove the program, the service and the data directory itself. Only a
/// service that could not be removed, or a container that restarts the same
/// image, keeps the stop marker so the Client cannot come back on its own.
fn remove_installation(root: &Path) {
    if let Err(error) = remove_binaries() {
        tracing::warn!(%error, "could not remove the Client program");
    }
    remove_data_directory(root, super::shutdown::remove_service());
}

/// Remove the stop marker, the lock and the empty data directory once no
/// service can start the Client again.
fn remove_data_directory(root: &Path, service_removed: anyhow::Result<bool>) {
    match service_removed {
        Ok(true) => {}
        Ok(false) => return,
        Err(error) => {
            tracing::warn!(%error, "could not remove the Client service; keeping the stop marker");
            return;
        }
    }
    let removed = [STOPPED, ".tokenswitch-client.lock"]
        .iter()
        .try_for_each(|name| super::shutdown::remove_path(&root.join(name)))
        .and_then(|()| fs::remove_dir(root).context("remove the Client data directory"));
    if let Err(error) = removed {
        tracing::warn!(%error, "could not remove the Client data directory");
    }
}

/// Delete the installed binary with its rollback and staging copies. A Client
/// started from elsewhere (a build tree, a custom path) keeps its binary.
fn remove_binaries() -> anyhow::Result<()> {
    use super::version::{BINARY_INSTALL_PATH, BINARY_ROLLBACK_PATH, BINARY_STAGING_PATH};
    let exe = std::env::current_exe()?;
    let exe = exe.to_string_lossy();
    if exe.strip_suffix(" (deleted)").unwrap_or(&exe) != BINARY_INSTALL_PATH {
        return Ok(());
    }
    for path in [
        BINARY_INSTALL_PATH,
        BINARY_ROLLBACK_PATH,
        BINARY_STAGING_PATH,
    ] {
        super::shutdown::remove_path(Path::new(path))?;
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[test]
    fn uninstall_stays_stopped_and_rejects_foreign_files() {
        let dir = std::env::temp_dir().join(format!("uninstall-{}", rand::random::<u64>()));
        let root = dir.as_path();
        drop(acquire_data_directory_lock(root).unwrap());
        fs::write(root.join("accounts.key"), b"secret").unwrap();
        fs::write(root.join("other.txt"), b"keep").unwrap();
        assert!(preview(root).is_err());
        fs::remove_file(root.join("other.txt")).unwrap();
        fs::create_dir(root.join("backups")).unwrap();
        std::os::unix::fs::symlink("/tmp", root.join("backups/link")).unwrap();
        assert!(preview(root).is_err());
        fs::remove_file(root.join("backups/link")).unwrap();
        fs::write(root.join("backups/tax-return.pdf"), b"private").unwrap();
        assert!(preview(root).is_err());
        fs::remove_file(root.join("backups/tax-return.pdf")).unwrap();
        let snapshot = root.join("backups/backup-123456-12345678");
        fs::create_dir(&snapshot).unwrap();
        fs::write(snapshot.join("accounts.key"), b"data").unwrap();
        fs::write(
            snapshot.join(crate::infra::backup::COMPRESSED_DATABASE),
            b"data",
        )
        .unwrap();
        assert!(!owned_entry(
            "",
            crate::infra::backup::COMPRESSED_DATABASE,
            false
        ));
        for name in crate::infra::backup::STATUS_FILES {
            fs::write(root.join("backups").join(name), b"{}").unwrap();
        }
        let import = root.join("backups/.backup-123456-12345678.importing");
        fs::create_dir(&import).unwrap();
        fs::write(import.join("accounts.key"), b"data").unwrap();
        fs::write(root.join("share-value-quota-restore-fence.json"), b"{}").unwrap();
        let job = Job {
            request_id: "test-uninstall".into(),
            receipt: String::new(),
            api_base: String::new(),
        };
        prepare(root, &job).unwrap();
        assert!(reinitialize(root).is_err());
        prepare(root, &job).unwrap();
        fs::write(root.join("extra.txt"), b"keep").unwrap();
        assert!(finish(root).is_err());
        assert_eq!(fs::read(root.join("extra.txt")).unwrap(), b"keep");
        assert!(pending(root));
        fs::remove_file(root.join("extra.txt")).unwrap();
        finish(root).unwrap();
        assert!(!root.join("accounts.key").exists());
        assert!(!root.join("backups").exists());
        assert!(stopped(root));
        reinitialize(root).unwrap();
        assert!(!stopped(root));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn uninstall_removes_the_data_directory_once_no_service_remains() {
        let dir = std::env::temp_dir().join(format!("uninstall-{}", rand::random::<u64>()));
        let root = dir.as_path();
        drop(acquire_data_directory_lock(root).unwrap());
        fs::write(root.join("server.json"), b"{}").unwrap();
        let job = Job {
            request_id: "test-uninstall".into(),
            receipt: String::new(),
            api_base: String::new(),
        };
        prepare(root, &job).unwrap();
        finish(root).unwrap();
        assert!(stopped(root));
        // A service that could not be removed, or a container, keeps the marker.
        remove_data_directory(root, Err(anyhow::anyhow!("systemctl failed")));
        assert!(stopped(root));
        remove_data_directory(root, Ok(false));
        assert!(stopped(root));
        remove_data_directory(root, Ok(true));
        assert!(!root.exists());
    }
}
