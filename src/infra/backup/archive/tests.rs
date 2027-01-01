use std::collections::BTreeMap;

use super::*;

const PASSWORD: &str = "correct horse battery";
const ROOT: [u8; 32] = [0x5a; 32];

fn archive_key() -> Key {
    Key::new([7; 32])
}

fn encoded(key: &[u8; 32]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key)
}

struct Fixture {
    dir: PathBuf,
    id: String,
    allowed: Vec<String>,
}

impl Fixture {
    /// About four chunks, with an empty file and a nested one.
    fn new() -> Self {
        let dir = std::env::temp_dir().join(generate_backup_id());
        fs::create_dir_all(dir.join("usage/events")).unwrap();
        fs::write(dir.join("accounts.key"), encoded(&ROOT) + "\n").unwrap();
        fs::write(dir.join("providers.json"), b"{\"providers\":[]}").unwrap();
        fs::write(dir.join("tunnels.json"), b"").unwrap();
        let events: Vec<u8> = (0..200_000_u32).map(|at| (at % 251) as u8).collect();
        fs::write(dir.join("usage/events/2026-12-31.jsonl"), events).unwrap();
        let allowed = ["accounts.key", "providers.json", "tunnels.json", "usage"];
        let targets = allowed.map(|name| dir.join(name));
        let backup = create_backup(&dir, &targets, Some("label:before moving".into()), 3).unwrap();
        Self {
            dir,
            id: backup.id,
            allowed: allowed.map(str::to_owned).to_vec(),
        }
    }

    fn open(&self, environment: Option<&Key>) -> anyhow::Result<PreparedExport> {
        Export::open(&self.dir, &self.id, &self.allowed, None, environment)
    }

    fn database() -> Self {
        let dir = std::env::temp_dir().join(generate_backup_id());
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(ROOT_KEY_FILE_NAME), encoded(&ROOT) + "\n").unwrap();
        rusqlite::Connection::open(dir.join(DATABASE_FILE_NAME))
            .unwrap()
            .execute_batch("CREATE TABLE sample AS SELECT zeroblob(200000) AS data;")
            .unwrap();
        let names = [ROOT_KEY_FILE_NAME, DATABASE_FILE_NAME];
        let targets = names.map(|name| dir.join(name));
        let backup = create_backup(&dir, &targets, Some("periodic".into()), 3).unwrap();
        Self {
            dir,
            id: backup.id,
            allowed: names.map(str::to_owned).to_vec(),
        }
    }

    fn export(&self) -> Vec<u8> {
        collect(self.open(None).unwrap())
    }

    /// Feeds the file in pieces, as a browser or the command line does.
    fn import(&self, file: &[u8], key: &Key, piece: usize) -> anyhow::Result<Staged> {
        let header = Header::parse(&file[..file.len().min(HEADER_BYTES)])?;
        let mut import = Import::new(
            &self.dir,
            header,
            key,
            file.len() as u64,
            self.allowed.clone(),
        )?;
        for piece in file[HEADER_BYTES..].chunks(piece) {
            import.push(piece)?;
        }
        import.finish()
    }

    fn refused(&self, file: &[u8], key: &Key) -> &'static str {
        code(self.import(file, key, 50_000))
    }

    /// An archive with a valid seal around whatever index and files it claims.
    fn forged(&self, index: &[u8], files: &[u8]) -> Vec<u8> {
        let mut head = (index.len() as u32).to_be_bytes().to_vec();
        head.extend_from_slice(index);
        self.sealed(head, files)
    }

    fn sealed(&self, head: Vec<u8>, files: &[u8]) -> Vec<u8> {
        let plaintext = (head.len() + files.len()) as u64;
        collect(PreparedExport {
            header: Header::new(),
            sources: [head, files.to_vec()]
                .map(|bytes| Source::Memory(Zeroizing::new(bytes)))
                .into(),
            plaintext,
            created_at_ms: 0,
            pin: Pin::new(&self.dir, &self.id),
        })
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn collect(prepared: PreparedExport) -> Vec<u8> {
    let mut export = prepared.start(&archive_key());
    let total = export.total;
    let mut file = Vec::new();
    while let Some(chunk) = export.next_chunk() {
        file.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(file.len() as u64, total);
    file
}

fn code<T>(result: anyhow::Result<T>) -> &'static str {
    let error = result.err().expect("the archive must be refused");
    error
        .downcast_ref::<ArchiveError>()
        .unwrap_or_else(|| panic!("unexpected error: {error:#}"))
        .code()
}

/// Every file below the data directory, including `backups/`.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.insert(path.clone(), Vec::new());
            files.extend(snapshot(&path));
        } else {
            files.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
    files
}

fn index(files: &[(&str, u64)]) -> Value {
    json!({
        "clientBuiltAt": crate::build_info::build_info().commit_time,
        "storeSchema": null,
        "manifest": {
            "id": "backup-1-00000000",
            "createdAtMs": 1,
            "reason": null,
            "files": files
                .iter()
                .map(|(name, size)| json!({"fileName": name, "sizeBytes": size}))
                .collect::<Vec<_>>(),
        },
    })
}

#[test]
fn compressed_databases_restore_and_travel_as_plain_version_one_files() {
    let mut f = Fixture::database();
    let live = f.dir.join(DATABASE_FILE_NAME);
    let original = fs::read(&live).unwrap();
    let dir = backup_dir(&f.dir, &f.id).unwrap();
    let compressed = dir.join(COMPRESSED_DATABASE);
    let bytes = fs::read(&compressed).unwrap();
    assert!(!dir.join(DATABASE_FILE_NAME).exists());
    assert!(bytes.len() < original.len());
    assert_eq!(
        zstd::zstd_safe::get_frame_content_size(&bytes).unwrap(),
        Some(original.len() as u64)
    );
    assert_ne!(bytes[4] & 4, 0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            compressed.metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let manifest = list_backups(&f.dir).unwrap().pop().unwrap();
    let db = &manifest.files[1];
    assert_eq!(db.file_name, DATABASE_FILE_NAME);
    assert_eq!(db.size_bytes, original.len() as u64);
    assert_eq!(db.compression.as_deref(), Some("zstd"));
    assert_eq!(db.compressed_size_bytes, Some(bytes.len() as u64));
    let stored = bytes.len() as u64 + fs::metadata(dir.join(ROOT_KEY_FILE_NAME)).unwrap().len();
    assert_eq!(backup_entry_for_frontend(&manifest)["sizeBytes"], stored);

    // Re-use the imported directory as a legacy backup. Both the logical
    // names and the serialized index must be usable without a zstd reader.
    for pass in 0..2 {
        fs::write(&live, b"local database").unwrap();
        preflight_restore(&f.dir, &f.id, &[]).unwrap();
        let safety = restore_backup(&f.dir, &f.id).unwrap().pre_restore.unwrap();
        assert_eq!(fs::read(&live).unwrap(), original);
        assert!(backup_dir(&f.dir, &safety.id)
            .unwrap()
            .join(COMPRESSED_DATABASE)
            .is_file());
        let download = f.export();
        assert_eq!(&download[..10], b"TSBACKUP\x00\x01");
        assert!(download.len() > original.len());
        let staged = f.import(&download, &archive_key(), CHUNK - 1).unwrap();
        let entry = &staged.index.manifest.files[1];
        assert_eq!(
            json!(entry),
            json!({"fileName": DATABASE_FILE_NAME, "sizeBytes": original.len()})
        );
        let imported = staged.commit().unwrap();
        let path = backup_dir(&f.dir, &imported.id).unwrap();
        assert_eq!(
            fs::read(path.join(DATABASE_FILE_NAME)).unwrap(),
            original,
            "pass {pass}"
        );
        assert!(!path.join(COMPRESSED_DATABASE).exists());
        f.id = imported.id;
    }
}

#[test]
fn damaged_database_never_reaches_cutover_or_the_last_download_chunk() {
    let f = Fixture::database();
    let dir = backup_dir(&f.dir, &f.id).unwrap();
    let path = dir.join(COMPRESSED_DATABASE);
    let frame = fs::read(&path).unwrap();
    let good = read_manifest(&f.dir, &f.id).unwrap();
    fs::write(f.dir.join(DATABASE_FILE_NAME), b"keep me").unwrap();
    for damage in [
        "truncated",
        "checksum",
        "junk",
        "second frame",
        "short",
        "long",
        "stored size",
        "unknown",
        "missing fields",
    ] {
        let mut bytes = frame.clone();
        let mut manifest = good.clone();
        let db = &mut manifest.files[1];
        match damage {
            "truncated" => {
                bytes.pop();
            }
            "checksum" => *bytes.last_mut().unwrap() ^= 1,
            "junk" => bytes.push(0),
            "second frame" => bytes.extend(zstd::stream::encode_all(&b""[..], 1).unwrap()),
            "short" => db.size_bytes -= 1,
            "long" => db.size_bytes += 1,
            "unknown" => db.compression = Some("unknown".into()),
            _ => {}
        }
        // Keep the stored length plausible so truncation and trailing frames
        // exercise the decoder, not just the filesystem metadata check.
        db.compressed_size_bytes = Some(bytes.len() as u64 + u64::from(damage == "stored size"));
        if damage == "missing fields" {
            manifest.take_sources();
        }
        fs::write(&path, bytes).unwrap();
        crate::infra::storage::write_json_pretty(&dir.join(BACKUP_MANIFEST_FILE_NAME), &manifest)
            .unwrap();
        let before = snapshot(&f.dir);
        assert!(preflight_restore(&f.dir, &f.id, &[]).is_err(), "{damage}");
        let error = restore_backup(&f.dir, &f.id).unwrap_err();
        assert!(restore_replacement_not_started(&error), "{damage}");
        assert!(error.to_string().contains(DATABASE_FILE_NAME), "{error}");
        let download = f.open(None).and_then(|prepared| {
            let mut export = prepared.start(&archive_key());
            while let Some(chunk) = export.next_chunk() {
                chunk?;
            }
            Ok(())
        });
        assert!(download.is_err(), "{damage}");
        assert_eq!(snapshot(&f.dir), before, "{damage}");
    }
}

#[test]
fn a_downloaded_backup_comes_back_as_an_ordinary_backup_that_is_never_pruned() {
    let f = Fixture::new();
    let original = read_manifest(&f.dir, &f.id).unwrap();
    let file = f.export();
    for piece in [1_000, SEALED, file.len()] {
        let mut staged = f.import(&file, &archive_key(), piece).unwrap();
        staged.match_environment_key(None).unwrap();
        staged.check(|_, _| Ok(())).unwrap();
        let imported = staged.commit().unwrap();
        assert_ne!(imported.id, f.id);
        assert!(is_generated_backup_id(&imported.id));
        assert_eq!(imported.kind(), BackupKind::Import);
        assert_eq!(imported.name(), Some("before moving"));
        assert_eq!(imported.created_at_ms, original.created_at_ms);
        assert_eq!(imported.files.len(), original.files.len());
        let [from, to] = [&f.id, &imported.id].map(|id| backup_dir(&f.dir, id).unwrap());
        for file in &original.files {
            assert_eq!(
                fs::read(from.join(&file.file_name)).unwrap(),
                fs::read(to.join(&file.file_name)).unwrap(),
                "{}",
                file.file_name
            );
        }
        assert_eq!(backup_entry_for_frontend(&imported)["kind"], "import");
    }
    assert_eq!(prune_backups(&f.dir, 0).unwrap(), 0);
    assert_eq!(list_backups(&f.dir).unwrap().len(), 4);
    delete_backup(&f.dir, &f.id).unwrap();
}

#[test]
fn damaged_archives_are_refused_and_leave_nothing_behind() {
    let f = Fixture::new();
    let file = f.export();
    let key = archive_key();
    let before = snapshot(&f.dir);
    let body = file.len() - HEADER_BYTES;
    assert!(body > 3 * SEALED && body < 4 * SEALED);

    assert_eq!(
        f.refused(&file, &Key::new([8; 32])),
        "BACKUP_PASSWORD_OR_DAMAGED"
    );
    // One changed byte in the magic, version, salt, nonce and every chunk.
    for (at, expected) in [
        (0, "BACKUP_NOT_A_BACKUP"),
        (9, "BACKUP_VERSION_NEWER"),
        (30, "BACKUP_PASSWORD_OR_DAMAGED"),
        (45, "BACKUP_PASSWORD_OR_DAMAGED"),
        (HEADER_BYTES, "BACKUP_PASSWORD_OR_DAMAGED"),
        (HEADER_BYTES + SEALED + 9, "BACKUP_PASSWORD_OR_DAMAGED"),
        (HEADER_BYTES + 3 * SEALED - 1, "BACKUP_PASSWORD_OR_DAMAGED"),
        (file.len() - 1, "BACKUP_PASSWORD_OR_DAMAGED"),
    ] {
        let mut changed = file.clone();
        changed[at] ^= 0x80;
        assert_eq!(f.refused(&changed, &key), expected, "byte {at}");
    }
    for (length, expected) in [
        (3, "BACKUP_NOT_A_BACKUP"),
        (20, "BACKUP_INCOMPLETE"),
        (HEADER_BYTES, "BACKUP_INCOMPLETE"),
        (HEADER_BYTES + SEALED, "BACKUP_PASSWORD_OR_DAMAGED"),
        (HEADER_BYTES + SEALED + TAG, "BACKUP_INCOMPLETE"),
        (HEADER_BYTES + 2 * SEALED, "BACKUP_INCOMPLETE"),
        (file.len() - 1, "BACKUP_INCOMPLETE"),
    ] {
        assert_eq!(
            f.refused(&file[..length], &key),
            expected,
            "cut to {length}"
        );
    }
    for extra in [1, 100, SEALED] {
        let mut longer = file.clone();
        longer.resize(file.len() + extra, 0);
        assert_eq!(
            f.refused(&longer, &key),
            "BACKUP_PASSWORD_OR_DAMAGED",
            "{extra} more bytes"
        );
    }

    let chunk = |at: usize| &file[HEADER_BYTES + at * SEALED..HEADER_BYTES + (at + 1) * SEALED];
    let tail = &file[HEADER_BYTES + 3 * SEALED..];
    let header = &file[..HEADER_BYTES];
    let other = f.export();
    for (name, moved) in [
        (
            "swapped",
            [header, chunk(0), chunk(2), chunk(1), tail].concat(),
        ),
        (
            "repeated",
            [header, chunk(0), chunk(1), chunk(1), tail].concat(),
        ),
        ("dropped", [header, chunk(1), chunk(2), tail].concat()),
        (
            "from another archive",
            [header, chunk(0), &other[HEADER_BYTES + SEALED..]].concat(),
        ),
    ] {
        assert_eq!(
            f.refused(&moved, &key),
            "BACKUP_PASSWORD_OR_DAMAGED",
            "{name}"
        );
    }

    // The upload stops before the promised size.
    let header = Header::parse(&file[..HEADER_BYTES]).unwrap();
    let total = file.len() as u64;
    let mut import = Import::new(&f.dir, header, &key, total, f.allowed.clone()).unwrap();
    import.push(&file[HEADER_BYTES..file.len() - 1]).unwrap();
    assert_eq!(code(import.finish()), "BACKUP_INCOMPLETE");

    assert_eq!(snapshot(&f.dir), before);
}

#[test]
fn forged_indexes_are_refused_before_any_file_is_created() {
    let f = Fixture::new();
    let key = archive_key();
    let before = snapshot(&f.dir);
    let refused = |index: &Value, files: &[u8]| {
        f.refused(&f.forged(&serde_json::to_vec(index).unwrap(), files), &key)
    };
    for name in [
        "../providers.json",
        "/etc/providers.json",
        "usage/../../providers.json",
        "usage\\..\\providers.json",
        "backups/startup-restore.json",
        "manifest.json",
        "market-lease.json",
        "server-store.sqlite3",
        "usage/events/run.sh",
        "",
    ] {
        assert_eq!(
            refused(&index(&[(name, 4)]), b"null"),
            "BACKUP_REJECTED",
            "{name}"
        );
    }
    assert_eq!(
        refused(
            &index(&[("providers.json", 4), ("providers.json", 4)]),
            b"nullnull"
        ),
        "BACKUP_REJECTED"
    );
    // Declared lengths decide nothing unless they match what was sealed.
    for (files, expected) in [
        (vec![("providers.json", u64::MAX)], "BACKUP_REJECTED"),
        (vec![("providers.json", 1 << 40)], "BACKUP_INCOMPLETE"),
        (vec![("providers.json", 5)], "BACKUP_INCOMPLETE"),
        (vec![("providers.json", 3)], "BACKUP_PASSWORD_OR_DAMAGED"),
        (vec![], "BACKUP_PASSWORD_OR_DAMAGED"),
    ] {
        assert_eq!(refused(&index(&files), b"null"), expected, "{files:?}");
    }
    assert_eq!(f.refused(&f.forged(b"[]", b""), &key), "BACKUP_REJECTED");
    let huge = (MAX_INDEX as u32 + 1).to_be_bytes().to_vec();
    assert_eq!(f.refused(&f.sealed(huge, b"{}"), &key), "BACKUP_REJECTED");
    let short = 100_u32.to_be_bytes().to_vec();
    assert_eq!(
        f.refused(&f.sealed(short, b"{}"), &key),
        "BACKUP_INCOMPLETE"
    );

    let mut newer = index(&[("providers.json", 4)]);
    newer["storeSchema"] = json!(crate::repository::server_sqlite::SCHEMA_VERSION + 1);
    assert_eq!(refused(&newer, b"null"), "BACKUP_VERSION_NEWER");
    let mut newer = index(&[("a-later-store.json", 4)]);
    newer["clientBuiltAt"] = json!("2999-01-01T00:00:00Z");
    // A build outside a Git checkout does not know its own age.
    let ours = crate::build_info::build_info().commit_time;
    let expected = match chrono::DateTime::parse_from_rfc3339(ours) {
        Ok(_) => "BACKUP_VERSION_NEWER",
        Err(_) => "BACKUP_REJECTED",
    };
    assert_eq!(refused(&newer, b"null"), expected);

    assert_eq!(snapshot(&f.dir), before);
}

#[test]
fn an_archive_larger_than_the_disk_is_refused_before_anything_is_written() {
    let f = Fixture::new();
    let before = snapshot(&f.dir);
    let header = Header::parse(&f.export()[..HEADER_BYTES]).unwrap();
    let total = HEADER_BYTES as u64 + (SEALED as u64) * (1 << 44);
    assert_eq!(
        code(Import::new(
            &f.dir,
            header,
            &archive_key(),
            total,
            f.allowed.clone()
        )),
        "BACKUP_NO_SPACE"
    );
    assert_eq!(snapshot(&f.dir), before);
}

#[test]
fn a_root_key_from_the_environment_travels_inside_and_must_match_on_arrival() {
    let f = Fixture::new();
    // With the variable set, no key file exists next to the data.
    let backup = backup_dir(&f.dir, &f.id).unwrap();
    fs::remove_file(backup.join(ROOT_KEY_FILE_NAME)).unwrap();
    let mut manifest = read_manifest(&f.dir, &f.id).unwrap();
    manifest
        .files
        .retain(|file| file.file_name != ROOT_KEY_FILE_NAME);
    crate::infra::storage::write_json_pretty(&backup.join(BACKUP_MANIFEST_FILE_NAME), &manifest)
        .unwrap();
    assert_eq!(code(f.open(None)), "BACKUP_KEY_MISSING");

    let environment = Key::new(ROOT);
    let file = collect(f.open(Some(&environment)).unwrap());
    let staged = || f.import(&file, &archive_key(), SEALED).unwrap();
    let contents = |manifest: &BackupManifest| {
        fs::read_to_string(
            backup_dir(&f.dir, &manifest.id)
                .unwrap()
                .join(ROOT_KEY_FILE_NAME),
        )
        .ok()
    };

    let mut without = staged();
    without.match_environment_key(None).unwrap();
    let without = without.commit().unwrap();
    assert_eq!(contents(&without).unwrap().trim(), encoded(&ROOT));
    let mut same = staged();
    same.match_environment_key(Some(&environment)).unwrap();
    let same = same.commit().unwrap();
    assert!(contents(&same).is_none());
    assert_eq!(same.files.len() + 1, without.files.len());
    let before = snapshot(&f.dir);
    let mut different = staged();
    let error = different
        .match_environment_key(Some(&Key::new([1; 32])))
        .unwrap_err();
    drop(different);
    assert!(!format!("{error:?}").contains(&encoded(&ROOT)));
    assert_eq!(code(Err::<(), _>(error)), "BACKUP_OTHER_KEY");
    assert_eq!(snapshot(&f.dir), before);
    for manifest in [&without, &same] {
        let manifest = serde_json::to_string(manifest).unwrap();
        assert!(!manifest.contains(&encoded(&ROOT)));
    }
}

#[test]
fn only_the_password_opens_the_file_and_neither_it_nor_the_root_key_shows() {
    let f = Fixture::new();
    let prepared = f.open(None).unwrap();
    let key = prepared.header.derive_key(PASSWORD).unwrap();
    let mut export = prepared.start(&key);
    let mut file = Vec::new();
    while let Some(chunk) = export.next_chunk() {
        file.extend_from_slice(&chunk.unwrap());
    }
    drop(export);
    let contains = |needle: &str| {
        file.windows(needle.len())
            .any(|part| part == needle.as_bytes())
    };
    for secret in [PASSWORD, &encoded(&ROOT), "providers.json", &f.id] {
        assert!(!contains(secret));
    }

    let header = Header::parse(&file[..HEADER_BYTES]).unwrap();
    let right = header.derive_key(PASSWORD).unwrap();
    f.import(&file, &right, SEALED).unwrap();
    let wrong = header.derive_key("correct horse batterz").unwrap();
    assert_eq!(f.refused(&file, &wrong), "BACKUP_PASSWORD_OR_DAMAGED");

    // A file may not make this Client spend more memory than its own do.
    let mut expensive = header.0;
    expensive[10..14].copy_from_slice(&(argon2::Params::DEFAULT_M_COST + 1).to_be_bytes());
    assert_eq!(Header::parse(&expensive).err(), Some(ArchiveError::Newer));
}

#[test]
fn a_large_backup_streams_through_one_chunk_in_each_direction() {
    let f = Fixture::new();
    let size = 40 * 1024 * 1024 + 12_345_u64;
    let database = f.dir.join(DATABASE_FILE_NAME);
    File::create(&database).unwrap().set_len(size).unwrap();
    let backup = create_backup(&f.dir, &[database, f.dir.join("accounts.key")], None, 3).unwrap();
    let allowed = vec![DATABASE_FILE_NAME.to_owned(), "accounts.key".to_owned()];
    let prepared = Export::open(&f.dir, &backup.id, &allowed, None, None).unwrap();
    let header = Header::parse(&prepared.header.0).unwrap();
    let mut export = prepared.start(&archive_key());
    let total = export.total;
    let mut import = Import::new(&f.dir, header, &archive_key(), total, allowed).unwrap();
    assert_eq!(export.next_chunk().unwrap().unwrap().len(), HEADER_BYTES);
    let mut received = HEADER_BYTES as u64;
    while let Some(chunk) = export.next_chunk() {
        let chunk = chunk.unwrap();
        assert!(chunk.len() <= SEALED);
        received += chunk.len() as u64;
        import.push(&chunk).unwrap();
        // The only state that could grow with the size of the backup.
        assert!(import.buffer.capacity() <= SEALED);
        assert!(import.head.capacity() <= SEALED);
        assert!(export.sources.len() <= 3);
    }
    assert_eq!(received, total);
    let imported = import.finish().unwrap().commit().unwrap();
    let copy = backup_dir(&f.dir, &imported.id).unwrap();
    assert_eq!(
        fs::metadata(copy.join(DATABASE_FILE_NAME)).unwrap().len(),
        size
    );
}

#[test]
fn a_backup_stays_while_it_is_downloaded() {
    let f = Fixture::new();
    let mut manifest = read_manifest(&f.dir, &f.id).unwrap();
    manifest.reason = Some("periodic".into());
    crate::infra::storage::write_json_pretty(
        &backup_dir(&f.dir, &f.id)
            .unwrap()
            .join(BACKUP_MANIFEST_FILE_NAME),
        &manifest,
    )
    .unwrap();
    let export = f.open(None).unwrap().start(&archive_key());
    assert!(delete_backup(&f.dir, &f.id).is_err());
    assert_eq!(prune_backups(&f.dir, 0).unwrap(), 0);
    assert!(read_manifest(&f.dir, &f.id).is_ok());
    drop(export);
    assert_eq!(prune_backups(&f.dir, 0).unwrap(), 1);
}

#[test]
fn checks_see_a_copy_and_failures_or_restarts_leave_no_decrypted_files() {
    let f = Fixture::new();
    let file = f.export();
    let before = snapshot(&f.dir);
    let staged = f.import(&file, &archive_key(), SEALED).unwrap();
    // Retention runs whenever a backup is made, also during an import.
    assert_eq!(prune_backups(&f.dir, 3).unwrap(), 0);
    let error = staged
        .check(|dir, _| {
            fs::write(dir.join("extra.json"), b"{}")?;
            anyhow::bail!("validate staged providers.json")
        })
        .unwrap_err();
    assert!(error.to_string().contains("providers.json"));
    assert!(!staged.dir().join("extra.json").exists());
    drop(staged);
    assert_eq!(snapshot(&f.dir), before);

    // The process died during an import.
    let stage = Stage::new(&f.dir).unwrap();
    fs::write(stage.path().join("accounts.key"), encoded(&ROOT)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(stage.path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    std::mem::forget(stage);
    assert_ne!(snapshot(&f.dir), before);
    remove_abandoned_imports(&f.dir).unwrap();
    assert_eq!(snapshot(&f.dir), before);
}
