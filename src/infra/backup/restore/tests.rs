use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};

use super::*;
use crate::infra::storage::write_json_pretty;

thread_local! {
    static INTERRUPT: Cell<usize> = const { Cell::new(0) };
    static RECREATE_TUNNELS: Cell<bool> = const { Cell::new(false) };
    static IO_FAILURE: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn interrupt_at_rename(from: &Path, to: &Path) -> io::Result<()> {
    if to.ends_with("previous/tunnels.json") && RECREATE_TUNNELS.with(Cell::take) {
        fs::write(from, b"racing writer")?;
    }
    INTERRUPT.with(|counter| {
        let remaining = counter.get();
        if remaining != 0 {
            counter.set(remaining - 1);
            if remaining == 1 && IO_FAILURE.with(Cell::take) {
                return Err(io::Error::other("simulated sync failure"));
            }
            assert!(remaining != 1, "simulated loss of process after rename");
        }
        Ok(())
    })
}

fn interrupt(at: usize, action: impl FnOnce()) {
    INTERRUPT.with(|counter| counter.set(at));
    let result = catch_unwind(AssertUnwindSafe(action));
    let remaining = INTERRUPT.with(|counter| counter.replace(0));
    assert!(
        result.is_err() && remaining == 0,
        "interruption {at} not reached"
    );
}

struct Fixture {
    dir: PathBuf,
    id: String,
}

impl Fixture {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(generate_backup_id());
        let usage = dir.join("usage");
        fs::create_dir_all(&usage).unwrap();
        let files = [
            "accounts.key",
            "server-store.sqlite3",
            "server-store-migration.json",
        ];
        let mut targets = vec![usage.clone()];
        for name in files {
            fs::write(dir.join(name), b"restored").unwrap();
            targets.push(dir.join(name));
        }
        fs::write(usage.join("old.json"), b"restored").unwrap();
        let backup = create_backup(&dir, &targets, None, 3).unwrap();
        assert!(backup_dir(&dir, &backup.id)
            .unwrap()
            .join(COMPRESSED_DATABASE)
            .is_file());
        fs::remove_file(dir.join("accounts.key")).unwrap();
        for name in &files[1..] {
            fs::write(dir.join(name), b"original").unwrap();
        }
        fs::remove_file(usage.join("old.json")).unwrap();
        fs::write(usage.join("recent.json"), b"original").unwrap();
        Self { dir, id: backup.id }
    }

    fn restore(&self) -> anyhow::Result<BackupRestoreResult> {
        restore_backup(&self.dir, &self.id)
    }

    fn assert_active(&self, restored: bool) {
        let dir = &self.dir;
        let expected = if restored { b"restored" } else { b"original" };
        for name in ["server-store.sqlite3", "server-store-migration.json"] {
            assert_eq!(fs::read(dir.join(name)).unwrap(), expected);
        }
        assert_eq!(dir.join("accounts.key").is_file(), restored);
        assert_eq!(dir.join("usage/old.json").is_file(), restored);
        assert_eq!(dir.join("usage/recent.json").is_file(), !restored);
        assert!(!restore_pending(dir));
        assert!(read_manifest(dir, &self.id).is_ok());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn interruption_at_every_cutover_rename_restores_a_whole_generation() {
    // Journal activation + new key + three pairs of old/new moves + commit.
    for at in 1..=9 {
        let f = Fixture::new();
        interrupt(at, || {
            f.restore().unwrap();
        });
        assert!(restore_pending(&f.dir));
        recover_interrupted_restore(&f.dir).unwrap();
        recover_interrupted_restore(&f.dir).unwrap();
        f.assert_active(at == 9);
        assert_eq!(list_backups(&f.dir).unwrap().len(), 2);
    }
}

#[test]
fn files_that_the_backup_lacks_leave_with_the_rest_or_come_back() {
    // The nine renames of an ordinary restore and one for the removed file.
    for at in 0..=10 {
        let f = Fixture::new();
        let left_over = f.dir.join("market-lease.json");
        fs::write(&left_over, b"original").unwrap();
        let absent = f.dir.join("tunnels.json");
        let restore = || {
            let replaces = [
                left_over.clone(),
                absent.clone(),
                f.dir.join("accounts.key"),
            ];
            replace_with_backup(&f.dir, &f.id, &replaces, |stage, _| {
                assert!(!stage.join("market-lease.json").exists());
                Ok(())
            })
            .unwrap()
        };
        if at == 0 {
            let safety = restore().pre_restore.unwrap();
            assert!(safety
                .files
                .iter()
                .any(|file| file.file_name == "market-lease.json"));
        } else {
            interrupt(at, || {
                restore();
            });
            assert!(restore_pending(&f.dir));
            recover_interrupted_restore(&f.dir).unwrap();
            recover_interrupted_restore(&f.dir).unwrap();
        }
        let restored = at == 0 || at == 10;
        f.assert_active(restored);
        assert_eq!(left_over.exists(), !restored);
        assert!(!absent.exists());
    }
}

#[test]
fn an_empty_data_directory_needs_no_safety_backup() {
    let f = Fixture::new();
    let empty = std::env::temp_dir().join(generate_backup_id());
    let from = backup_dir(&f.dir, &f.id).unwrap();
    let to = backup_dir(&empty, &f.id).unwrap();
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    fs::rename(from, to).unwrap();
    assert!(restore_backup(&empty, &f.id).unwrap().pre_restore.is_none());
    let moved = Fixture {
        dir: empty,
        id: f.id.clone(),
    };
    moved.assert_active(true);
    assert_eq!(list_backups(&moved.dir).unwrap().len(), 1);
}

#[test]
fn failed_install_immediately_rolls_back_under_the_lock() {
    for at in 2..=8 {
        let f = Fixture::new();
        INTERRUPT.with(|counter| counter.set(at));
        IO_FAILURE.with(|fail| fail.set(true));
        let error = f.restore().unwrap_err();
        assert!(error.to_string().contains("simulated sync failure"));
        assert!(!restore_replacement_not_started(&error));
        f.assert_active(false);
        assert_eq!(list_backups(&f.dir).unwrap().len(), 2);
    }
}

#[test]
fn interrupted_rollback_can_be_resumed() {
    for at in 1..=8 {
        let f = Fixture::new();
        interrupt(8, || {
            f.restore().unwrap();
        });
        interrupt(at, || {
            recover_interrupted_restore(&f.dir).unwrap();
        });
        recover_interrupted_restore(&f.dir).unwrap();
        f.assert_active(false);
    }
}

#[test]
fn recovery_requires_an_intact_journal_and_rollback_set() {
    let f = Fixture::new();
    interrupt(8, || {
        f.restore().unwrap();
    });
    let pending = backups_dir(&f.dir).join(PENDING);
    let path = pending.join(JOURNAL);
    let valid = fs::read(&path).unwrap();
    for content in [
        b"[".as_slice(),
        b"[]",
        br#"[{"name":"../x.json","existed":true}]"#,
    ] {
        fs::write(&path, content).unwrap();
        assert!(recover_interrupted_restore(&f.dir).is_err());
        assert!(restore_pending(&f.dir));
        assert!(f.restore().is_err());
    }
    let mut corrupted: Journal = serde_json::from_slice(&valid).unwrap();
    corrupted.replacements.remove(0); // Omit a previously absent key.
    write_json_pretty(&path, &corrupted).unwrap();
    let error = recover_interrupted_restore(&f.dir).unwrap_err();
    assert!(error.to_string().contains("journal checksum"));
    fs::write(path, valid).unwrap();
    fs::remove_file(pending.join(PREVIOUS).join("server-store.sqlite3")).unwrap();
    assert!(recover_interrupted_restore(&f.dir).is_err());
    assert!(restore_pending(&f.dir));
    assert_eq!(list_backups(&f.dir).unwrap().len(), 2);
}

#[test]
fn preflight_rejects_disk_exhaustion_and_truncated_sources() {
    let f = Fixture::new();
    let backup = backup_dir(&f.dir, &f.id).unwrap();
    let mut manifest = read_manifest(&f.dir, &f.id).unwrap();
    let db = manifest
        .files
        .iter()
        .position(|file| file.file_name == DATABASE_FILE_NAME)
        .unwrap();
    let expected = manifest.files[db].size_bytes;
    // A tiny compressed file must not make the declared restore fit.
    manifest.files[db].size_bytes = u64::MAX;
    write_json_pretty(&backup.join(BACKUP_MANIFEST_FILE_NAME), &manifest).unwrap();
    let error = preflight_restore(&f.dir, &f.id, &[]).unwrap_err();
    assert_eq!(error.downcast_ref(), Some(&archive::ArchiveError::NoSpace));
    let error = f.restore().unwrap_err();
    assert!(restore_replacement_not_started(&error));
    assert!(error.to_string().contains("insufficient space"));
    f.assert_active(false);
    assert_eq!(fs::read_dir(backups_dir(&f.dir)).unwrap().count(), 1);

    manifest.files[db].size_bytes = expected;
    write_json_pretty(&backup.join(BACKUP_MANIFEST_FILE_NAME), &manifest).unwrap();
    fs::write(backup.join(&manifest.files[0].file_name), []).unwrap();
    let error = f.restore().unwrap_err();
    assert!(restore_replacement_not_started(&error));
    assert!(error.to_string().contains("backup file size mismatch"));
    f.assert_active(false);
    assert_eq!(list_backups(&f.dir).unwrap().len(), 1);
}

#[test]
fn live_wal_or_failed_rollback_backup_prevents_cutover() {
    let f = Fixture::new();
    let wal = f.dir.join("server-store.sqlite3-wal");
    fs::write(&wal, b"pending frames").unwrap();
    let error = f.restore().unwrap_err();
    assert!(restore_replacement_not_started(&error));
    assert_eq!(fs::read(&wal).unwrap(), b"pending frames");
    f.assert_active(false);
    fs::remove_file(wal).unwrap();
    let source = backup_dir(&f.dir, &f.id)
        .unwrap()
        .join("server-store.sqlite3-wal");
    fs::write(&source, b"untracked frames").unwrap();
    let error = f.restore().unwrap_err();
    assert!(restore_replacement_not_started(&error));
    f.assert_active(false);
    fs::remove_file(source).unwrap();

    // An unsupported file makes the rollback snapshot incomplete.
    fs::write(f.dir.join("usage/unsupported.txt"), b"preserve").unwrap();
    let error = f.restore().unwrap_err();
    assert!(restore_replacement_not_started(&error));
    assert!(error.to_string().contains("mandatory pre-restore backup"));
    f.assert_active(false);
    assert_eq!(list_backups(&f.dir).unwrap().len(), 1);
}

#[test]
fn recovery_never_removes_unknown_staging_contents() {
    let f = Fixture::new();
    let stage = backups_dir(&f.dir).join(INACTIVE);
    fs::create_dir(&stage).unwrap();
    let unrelated = stage.join("operator-notes");
    fs::write(&unrelated, b"keep").unwrap();
    assert!(recover_interrupted_restore(&f.dir).is_err());
    assert_eq!(fs::read(&unrelated).unwrap(), b"keep");
    fs::remove_file(unrelated).unwrap();
    fs::create_dir(stage.join(INCOMING)).unwrap();
    fs::write(stage.join(JOURNAL), b"partial").unwrap();
    recover_interrupted_restore(&f.dir).unwrap();
    f.assert_active(false);
}

#[cfg(unix)]
#[test]
fn restore_refuses_dangling_markers_and_symlinked_input_files() {
    use std::os::unix::fs::symlink;

    let f = Fixture::new();
    let pending = backups_dir(&f.dir).join(PENDING);
    symlink("missing", &pending).unwrap();
    assert!(restore_pending(&f.dir));
    assert!(recover_interrupted_restore(&f.dir).is_err());
    fs::remove_file(pending).unwrap();
    let source = backup_dir(&f.dir, &f.id).unwrap().join("accounts.key");
    fs::remove_file(&source).unwrap();
    symlink(f.dir.join("server-store.sqlite3"), source).unwrap();
    let error = f.restore().unwrap_err();
    assert!(restore_replacement_not_started(&error));
    f.assert_active(false);
}

#[test]
fn share_sync_fence_commits_and_rolls_back_with_the_database() {
    // As above, plus moving the previous fence away and installing the new one.
    for at in 1..=11 {
        let f = Fixture::new();
        let name = "share-sync-restore-fence.json";
        fs::write(f.dir.join(name), "42").unwrap();
        interrupt(at, || {
            restore_backup_with_validator(&f.dir, &f.id, |incoming, _| {
                write_json_pretty(&incoming.join(name), &73u64)
            })
            .unwrap();
        });
        recover_interrupted_restore(&f.dir).unwrap();
        f.assert_active(at == 11);
        assert_eq!(
            fs::read_to_string(f.dir.join(name)).unwrap().trim(),
            if at == 11 { "73" } else { "42" }
        );
    }
}

#[test]
fn tunnels_recreated_during_cutover_do_not_block_install_or_restart() {
    for crash in [false, true] {
        let f = Fixture::new();
        let live = f.dir.join("tunnels.json");
        fs::write(&live, b"backup").unwrap();
        let backup = create_backup(&f.dir, std::slice::from_ref(&live), None, 3).unwrap();
        fs::write(&live, b"original").unwrap();
        RECREATE_TUNNELS.with(|flag| flag.set(true));
        let restore = || {
            restore_backup(&f.dir, &backup.id).unwrap();
        };
        if crash {
            interrupt(2, restore);
            assert_eq!(fs::read(&live).unwrap(), b"racing writer");
            recover_interrupted_restore(&f.dir).unwrap();
            assert_eq!(fs::read(&live).unwrap(), b"original");
        } else {
            restore();
            assert_eq!(fs::read(&live).unwrap(), b"backup");
        }
        assert!(!restore_pending(&f.dir));
    }
}

fn legacy_tunnel_interruption() -> Fixture {
    let f = Fixture::new();
    let pending = backups_dir(&f.dir).join(PENDING);
    let incoming = pending.join(INCOMING);
    fs::create_dir_all(&incoming).unwrap();
    fs::create_dir(pending.join(PREVIOUS)).unwrap();
    // Frozen pre-upgrade bytes and checksum, independent of today's serializer.
    fs::write(pending.join(JOURNAL), br#"{"replacements":[{"name":"server-store.sqlite3","existed":true},{"name":"tunnels.json","existed":true}],"sha256":"1f884a5ae7c4158c57b2af674dae60aa35a0bdfe034deb1fbf4df87e267d18be"}"#).unwrap();
    for name in ["server-store.sqlite3-shm", "server-store.sqlite3-wal"] {
        fs::write(incoming.join(name), []).unwrap();
    }
    for name in ["tunnels.json", DATABASE_FILE_NAME] {
        fs::write(pending.join(PREVIOUS).join(name), b"original").unwrap();
        fs::write(f.dir.join(name), b"new").unwrap();
    }
    fs::write(incoming.join("tunnels.json"), b"backup").unwrap();
    f
}

#[test]
fn upgrade_recovers_legacy_pending_with_three_tunnel_files_and_sqlite_sidecars() {
    let f = legacy_tunnel_interruption();
    let unknown = backups_dir(&f.dir)
        .join(PENDING)
        .join(INCOMING)
        .join("unknown.json");
    fs::write(&unknown, b"keep").unwrap();
    assert!(recover_interrupted_restore(&f.dir).is_err());
    fs::remove_file(unknown).unwrap();
    recover_interrupted_restore(&f.dir).unwrap();
    assert_eq!(fs::read(f.dir.join("tunnels.json")).unwrap(), b"original");
    f.assert_active(false);
}

#[test]
fn original_alone_suffices_even_across_a_second_crash() {
    let f = legacy_tunnel_interruption();
    fs::remove_file(f.dir.join("tunnels.json")).unwrap();
    fs::remove_file(
        backups_dir(&f.dir)
            .join(PENDING)
            .join(INCOMING)
            .join("tunnels.json"),
    )
    .unwrap();
    interrupt(1, || recover_interrupted_restore(&f.dir).unwrap());
    recover_interrupted_restore(&f.dir).unwrap();
    assert_eq!(fs::read(f.dir.join("tunnels.json")).unwrap(), b"original");
    f.assert_active(false);
}

#[cfg(unix)]
#[test]
fn rollback_never_overwrites_a_live_symlink() {
    let f = legacy_tunnel_interruption();
    let live = f.dir.join("tunnels.json");
    fs::remove_file(&live).unwrap();
    std::os::unix::fs::symlink("missing", &live).unwrap();
    assert!(recover_interrupted_restore(&f.dir).is_err());
    assert!(live.is_symlink());
    assert_eq!(
        fs::read(
            backups_dir(&f.dir)
                .join(PENDING)
                .join(PREVIOUS)
                .join("tunnels.json")
        )
        .unwrap(),
        b"original"
    );
}
