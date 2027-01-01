// Backups that leave this machine. Synthetic accounts and temporary
// directories only.
use crate::infra::backup::archive::{ArchiveError, Export, Header, HEADER_BYTES};
use backup_transfer::{ImportPhase, ImportStatus};

const TRANSFER_PASSWORD: &str = "synthetic transfer password";

fn collect_transfer(
    prepared: crate::infra::backup::archive::PreparedExport,
    password: &str,
) -> Vec<u8> {
    let key = prepared.header.derive_key(password).unwrap();
    let mut export = prepared.start(&key);
    let mut file = Vec::new();
    while let Some(chunk) = export.next_chunk() {
        file.extend_from_slice(&chunk.unwrap());
    }
    file
}

async fn download_backup(state: &ServerState, id: &str) -> Vec<u8> {
    let (prepared, _permit) = state.prepare_backup_download(id.into()).await.unwrap();
    collect_transfer(prepared, TRANSFER_PASSWORD)
}

async fn begin_upload(
    state: &ServerState,
    file: &[u8],
    password: &str,
) -> anyhow::Result<ImportStatus> {
    let header = Header::parse(&file[..HEADER_BYTES]).unwrap();
    let key = header.derive_key(password).unwrap();
    state
        .start_backup_import(header, key, file.len() as u64)
        .await
}

async fn upload_piece(
    state: &ServerState,
    file: &[u8],
    status: &ImportStatus,
) -> anyhow::Result<ImportStatus> {
    let from = status.offset as usize;
    let to = file.len().min(from + status.chunk_bytes);
    state
        .append_backup_import(
            status.import_id.clone(),
            status.offset,
            bytes::Bytes::copy_from_slice(&file[from..to]),
        )
        .await
}

/// Uploads and checks a file the way the web page does.
async fn upload_backup(state: &ServerState, file: &[u8]) -> String {
    let work = async {
        let mut status = begin_upload(state, file, TRANSFER_PASSWORD).await.unwrap();
        while status.phase == ImportPhase::Receiving {
            status = upload_piece(state, file, &status).await.unwrap();
        }
        while status.phase == ImportPhase::Checking {
            tokio::time::sleep(Duration::from_millis(20)).await;
            status = state.backup_import_status(&status.import_id).await.unwrap();
        }
        status.phase
    };
    match tokio::time::timeout(Duration::from_secs(120), work)
        .await
        .unwrap()
    {
        ImportPhase::Ready { backup_id } => backup_id,
        phase => panic!("the import failed: {phase:?}"),
    }
}

/// Waits until the old process would be gone and starts the next one.
async fn start_again(state: ServerState) -> ServerState {
    let dir = state.config_dir.clone();
    let running = Arc::downgrade(&state);
    drop(state);
    tokio::time::timeout(Duration::from_secs(30), async {
        while running.strong_count() > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the old state must stop");
    test_state_at(dir)
}

/// Every file except the lock, by path below `dir`.
fn transfer_snapshot(dir: &Path, backups: bool) -> BTreeMap<PathBuf, Vec<u8>> {
    fn collect(dir: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files.insert(path.clone(), Vec::new());
                collect(&path, files);
            } else {
                files.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }
    let mut files = BTreeMap::new();
    collect(dir, &mut files);
    files
        .into_iter()
        .map(|(path, bytes)| (path.strip_prefix(dir).unwrap().to_owned(), bytes))
        .filter(|(path, _)| backups || !path.starts_with("backups"))
        .filter(|(path, _)| path != Path::new(".tokenswitch-client.lock"))
        .collect()
}

fn no_transfer_leftovers(dir: &Path) -> bool {
    fs::read_dir(dir.join("backups"))
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .all(|name| !name.starts_with('.'))
        })
        .unwrap_or(true)
}

async fn configure_transfer_identity(state: &ServerState, installation: &str, subdomain: &str) {
    configure_registered_test_router(state, "http://127.0.0.1:9", installation).await;
    let mut config = state.config_snapshot().await;
    config.owner.email = Some("owner@example.com".into());
    config.client.tunnel_subdomain = Some(subdomain.into());
    state.replace_config(config).await.unwrap();
}

/// A legacy JSON installation, stopped, with one backup.
async fn stopped_installation(label: &str, subdomain: &str) -> (PathBuf, String) {
    let state = test_state();
    configure_transfer_identity(&state, label, subdomain).await;
    state
        .mutate_accounts_immediate(|accounts| {
            accounts.upsert(
                serde_json::from_value(json!({
                    "id": format!("{label}-account"),
                    "providerType": "claude_oauth",
                    "accessToken": format!("{label}-token")
                }))
                .unwrap(),
            );
        })
        .await
        .unwrap();
    let backup = state.create_consistent_backup(None).await.unwrap();
    let dir = state.config_dir.clone();
    drop(start_again(state).await);
    (dir, backup.id)
}

fn export_stopped(dir: &Path, id: &str) -> Vec<u8> {
    let names: Vec<String> = backup_targets(Path::new(""))
        .iter()
        .map(|path| path.file_name().unwrap().to_str().unwrap().to_owned())
        .collect();
    let prepared = Export::open(dir, id, &names, None, None).unwrap();
    collect_transfer(prepared, TRANSFER_PASSWORD)
}

fn import_stopped(
    dir: &Path,
    file: &[u8],
    password: &str,
) -> anyhow::Result<crate::infra::backup::BackupManifest> {
    let mut input = file;
    backup_transfer::import_file(dir, &mut input, file.len() as u64, password, None)
}

fn transfer_code(error: &anyhow::Error) -> &'static str {
    error
        .downcast_ref::<ArchiveError>()
        .unwrap_or_else(|| panic!("unexpected error: {error:#}"))
        .code()
}

async fn assert_restored_stop(state: &ServerState, stopped: bool) {
    let config = state.config_snapshot().await;
    let runtime = state.tunnels.status(&tunnel::client_tunnel_key()).await;
    assert_eq!(config.client_tunnel_stopped(), stopped);
    assert_eq!(
        ServerConfig::is_client_tunnel_stop(runtime.as_ref().map(|s| s.status.as_str())),
        stopped
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn local_restore_keeps_the_current_public_connection_choice() {
    let state = test_state();
    configure_transfer_identity(&state, "same-install", "samehome").await;
    state
        .tunnels
        .stop(&tunnel::client_tunnel_key(), "offline")
        .await;
    let running = state.create_consistent_backup(None).await.unwrap();
    state.set_client_tunnel_stopped(true).await.unwrap();
    stop_client_tunnel(&state).await;
    let stopped = state.create_consistent_backup(None).await.unwrap();

    state.restore_backup_command(running.id).await.unwrap();
    assert_restored_stop(&state, true).await;
    let state = start_again(state).await;
    assert_restored_stop(&state, true).await;

    state.set_client_tunnel_stopped(false).await.unwrap();
    state
        .tunnels
        .stop(&tunnel::client_tunnel_key(), "offline")
        .await;
    state
        .restore_backup_command(stopped.id.clone())
        .await
        .unwrap();
    assert_restored_stop(&state, false).await;
    let state = start_again(state).await;
    assert_restored_stop(&state, false).await;
    let original = state.config_dir.join("backups").join(stopped.id);
    assert!(ServerConfig::load_or_default(&original)
        .unwrap()
        .client_tunnel_stopped());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moving_a_backup_keeps_the_destination_public_connection_choice() {
    for (stopped, legacy) in [(false, false), (true, false), (true, true)] {
        let source = test_state();
        configure_transfer_identity(&source, "original-install", "originalhome").await;
        if !stopped {
            source.set_client_tunnel_stopped(true).await.unwrap();
            stop_client_tunnel(&source).await;
        } else {
            source
                .tunnels
                .stop(&tunnel::client_tunnel_key(), "offline")
                .await;
        }
        let backup = source.create_consistent_backup(None).await.unwrap();
        let file = download_backup(&source, &backup.id).await;
        let target = test_state();
        configure_transfer_identity(&target, "temporary-install", "temporary").await;
        if stopped {
            // Legacy installations may have saved the stop only in tunnels.json.
            if !legacy {
                target.set_client_tunnel_stopped(true).await.unwrap();
            }
            stop_client_tunnel(&target).await;
        } else {
            target
                .tunnels
                .stop(&tunnel::client_tunnel_key(), "offline")
                .await;
        }
        let id = upload_backup(&target, &file).await;
        target.restart_into_backup(id).await.unwrap();
        let target = start_again(target).await;
        assert_eq!(
            target
                .config_snapshot()
                .await
                .client
                .tunnel_subdomain
                .as_deref(),
            Some("originalhome")
        );
        assert_restored_stop(&target, stopped).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_transfer_makes_a_new_machine_the_original_installation() {
    let source = usd_limited_state().await;
    let mut config = source.config_snapshot().await;
    config.client.tunnel_subdomain = Some("movedhome".into());
    source.replace_config(config).await.unwrap();
    source
        .mutate_accounts_immediate(|accounts| {
            accounts.upsert(
                serde_json::from_value(json!({
                    "id": "moved-account",
                    "providerType": "claude_oauth",
                    "accessToken": "moved-account-token"
                }))
                .unwrap(),
            );
        })
        .await
        .unwrap();
    source
        .apply_ui_settings_patch_immediate(json!({ "backupRetainCount": 5 }))
        .await
        .unwrap();
    let channel = crate::domain::settings::service_alerts::AlertChannel::Webhook {
        url: "http://127.0.0.1:9/moved-alert-key".into(),
    };
    source
        .configure_service_alerts(Some(channel.clone()), true)
        .await
        .unwrap()
        .unwrap();
    let context = usd_context("before-moving");
    let guard = source
        .admit_share_value_text(&context, "model", Some("standard"), TEN_TOKENS, true)
        .await
        .unwrap()
        .unwrap();
    guard.mark_sent();
    source.push_usage_log(usd_log(&context, 100)).await.unwrap();
    let value = usd_limited_status(&source).await;
    assert_eq!(value.observed_picos, "100000000");
    let config = source.config_snapshot().await;
    // Every start names the permissions of older Shares, also on the original.
    let providers = source.providers.read().await.clone();
    let mut shares = source.shares.read().await.clone();
    share_capability::migrate_grant_capabilities(&mut shares, &providers);
    let share = shares.get(LIMITED_SHARE).unwrap().clone();
    let backup = source.create_consistent_backup(None).await.unwrap();
    let file = download_backup(&source, &backup.id).await;

    // The new machine has a temporary identity, data in the old JSON format
    // and one more file that the backup lacks.
    let target = test_state();
    configure_transfer_identity(&target, "temporary-install", "temporary").await;
    target
        .mutate_shares_immediate(|store| {
            store
                .upsert(router_sync_share_input("temporary-share", "none"))
                .unwrap();
        })
        .await
        .unwrap();
    let dir = target.config_dir.clone();
    assert!(dir.join("shares.json").exists());
    let before = transfer_snapshot(&dir, false);

    let id = upload_backup(&target, &file).await;
    assert_eq!(transfer_snapshot(&dir, false), before);
    let origins = target.backup_origins(std::iter::once(id.as_str())).await;
    let original = origins[0].clone().unwrap();
    assert!(original.url.unwrap().starts_with("https://movedhome."));
    assert_eq!(original.owner_email.as_deref(), Some("owner@example.com"));
    let listed = target.list_backups_command().await.unwrap();
    assert_eq!(listed[0].kind(), crate::infra::backup::BackupKind::Import);

    assert!(!target.restart_in_place_required());
    let restored_at = now_ms_i64() as u64;
    target.restart_into_backup(id).await.unwrap();
    assert!(target.restart_in_place_required());
    let target = start_again(target).await;

    let moved = target.config_snapshot().await;
    assert_eq!(moved.router.identity, config.router.identity);
    assert_eq!(moved.owner.email, config.owner.email);
    assert_eq!(
        moved.client.tunnel_subdomain,
        config.client.tunnel_subdomain
    );
    let shares = target.shares.read().await.clone();
    assert_eq!(shares.shares.len(), 1);
    let moved = shares.get(LIMITED_SHARE).unwrap();
    assert!(moved.descriptor_generation >= restored_at);
    assert!(moved.config_revision >= restored_at);
    assert_eq!(moved.router_synced_revision, 0);
    assert_eq!(moved.tunnel_subdomain, share.tunnel_subdomain);
    assert_eq!(moved.owner_email, share.owner_email);
    assert_eq!(moved.enabled, share.enabled);
    assert_eq!(moved.tokens_used, share.tokens_used);
    assert_eq!(json!(moved.policy), json!(share.policy));
    assert_eq!(
        json!(moved.user_grants[LIMITED_USER].policy),
        json!(share.user_grants[LIMITED_USER].policy)
    );
    // The recorded amount arrives, and waits for the owner like after any
    // other restore, because the original may have served requests since.
    let moved = usd_limited_status(&target).await;
    assert_eq!(moved.observed_picos, value.observed_picos);
    assert_eq!(moved.metering_status, "blocked");
    assert!(dir.join("account-reset-restore-fence.json").exists());
    let usage = target.usage_snapshot().await;
    let log = usage.find_request("before-moving").unwrap().unwrap();
    assert_eq!(log.quota_tokens(), 100);
    let accounts = target.accounts.read().await.clone();
    assert_eq!(
        accounts.accounts[0].access_token.as_deref(),
        Some("moved-account-token")
    );
    let providers = target.providers.read().await.materialized_clone().unwrap();
    let provider = &providers.providers[0].provider;
    assert_eq!(provider.id, "cap-provider");
    assert!(provider
        .settings_config
        .to_string()
        .contains("test-api-key"));
    assert_eq!(target.configured_backup_policy().await.retain_count, 5);
    assert_eq!(target.service_alerts.read().await.channel(), Some(&channel));

    // Nothing of the temporary installation is live, but all of it is kept.
    assert!(!dir.join("shares.json").exists());
    let backups = target.list_backups_command().await.unwrap();
    let status = target.backup_status(&backups, target.configured_backup_policy().await);
    assert!(status.last_restore_failure.is_none());
    let safety = backups
        .iter()
        .find(|backup| backup.kind() == crate::infra::backup::BackupKind::PreRestore)
        .unwrap();
    let safety = dir.join("backups").join(&safety.id);
    let kept = ServerConfig::load_or_default(&safety).unwrap();
    assert_eq!(
        kept.router.identity.unwrap().installation_id,
        "temporary-install"
    );
    let kept = ShareStore::load_or_default(&safety).unwrap();
    assert!(kept.get("temporary-share").is_some());
    assert!(no_transfer_leftovers(&dir));

    // A later start does not restore again.
    target
        .apply_ui_settings_patch_immediate(json!({ "backupRetainCount": 10 }))
        .await
        .unwrap();
    let target = start_again(target).await;
    assert_eq!(target.configured_backup_policy().await.retain_count, 10);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_transfer_back_to_the_same_installation_restores_while_running() {
    let state = test_state();
    configure_transfer_identity(&state, "same-install", "samehome").await;
    state
        .apply_ui_settings_patch_immediate(json!({ "backupRetainCount": 5 }))
        .await
        .unwrap();
    let backup = state.create_consistent_backup(None).await.unwrap();
    let file = download_backup(&state, &backup.id).await;
    crate::infra::backup::delete_backup(&state.config_dir, &backup.id).unwrap();
    state
        .apply_ui_settings_patch_immediate(json!({ "backupRetainCount": 10 }))
        .await
        .unwrap();

    let id = upload_backup(&state, &file).await;
    let origins = state.backup_origins(std::iter::once(id.as_str())).await;
    assert_eq!(origins, [None]);
    state.restore_backup_command(id).await.unwrap();
    assert_eq!(state.configured_backup_policy().await.retain_count, 5);
    assert!(!state.restart_in_place_required());
    assert!(!state.is_shutting_down());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_transfer_uploads_one_file_at_a_time_and_cleans_up() {
    let state = test_state();
    configure_transfer_identity(&state, "upload-install", "uploadhome").await;
    let backup = state.create_consistent_backup(None).await.unwrap();
    let file = download_backup(&state, &backup.id).await;
    let dir = state.config_dir.clone();
    let before = transfer_snapshot(&dir, true);

    let first = begin_upload(&state, &file, TRANSFER_PASSWORD)
        .await
        .unwrap();
    assert!(!no_transfer_leftovers(&dir));
    let error = begin_upload(&state, &file, TRANSFER_PASSWORD)
        .await
        .unwrap_err();
    assert_eq!(transfer_code(&error), "BACKUP_IMPORT_BUSY");
    // A repeated or early piece changes nothing and tells where to go on.
    for offset in [0, first.offset + 1] {
        let status = state
            .append_backup_import(
                first.import_id.clone(),
                offset,
                bytes::Bytes::from_static(b"again"),
            )
            .await
            .unwrap();
        assert_eq!(status.offset, first.offset);
        assert_eq!(status.phase, ImportPhase::Receiving);
    }
    state.cancel_backup_import("another import").await;
    assert!(state.backup_import_status(&first.import_id).await.is_ok());
    state.cancel_backup_import(&first.import_id).await;
    let error = upload_piece(&state, &file, &first).await.unwrap_err();
    assert_eq!(transfer_code(&error), "BACKUP_IMPORT_GONE");
    assert_eq!(transfer_snapshot(&dir, true), before);

    let wrong = begin_upload(&state, &file, "another password")
        .await
        .unwrap();
    let error = upload_piece(&state, &file, &wrong).await.unwrap_err();
    assert_eq!(transfer_code(&error), "BACKUP_PASSWORD_OR_DAMAGED");
    assert!(state.backup_import_status(&wrong.import_id).await.is_err());
    assert_eq!(transfer_snapshot(&dir, true), before);
    assert!(ServerStateInner::check_import_size(2 << 30).is_ok());
    assert_eq!(
        ServerStateInner::check_import_size((2 << 30) + 1),
        Err(ArchiveError::TooLargeForWeb)
    );

    // One download at a time, too.
    let (_export, _permit) = state
        .prepare_backup_download(backup.id.clone())
        .await
        .unwrap();
    let error = state
        .prepare_backup_download(backup.id)
        .await
        .err()
        .unwrap();
    assert_eq!(transfer_code(&error), "BACKUP_DOWNLOAD_BUSY");
}

#[tokio::test]
async fn backup_transfer_without_a_running_client_keeps_secrets_out_of_the_logs() {
    #[derive(Clone, Default)]
    struct Logs(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Logs {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let (source, backup) = stopped_installation("stopped-source", "stoppedhome").await;
    let file = export_stopped(&source, &backup);
    let root_key = fs::read_to_string(source.join("accounts.key")).unwrap();
    let logs = Logs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);

    let empty = create_test_config_dir("transfer-empty");
    let error = import_stopped(&empty, &file, "a password of someone else").unwrap_err();
    assert_eq!(transfer_code(&error), "BACKUP_PASSWORD_OR_DAMAGED");
    assert!(no_transfer_leftovers(&empty));
    let imported = import_stopped(&empty, &file, TRANSFER_PASSWORD).unwrap();
    let result = backup_transfer::restore_offline(&empty, &imported.id).unwrap();
    assert!(result.pre_restore.is_none());

    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    let shown = format!("{logs}{error:?}{result:?}{}", json!(result));
    for secret in [
        TRANSFER_PASSWORD,
        "a password of someone else",
        root_key.trim(),
        "stopped-source-token",
    ] {
        assert!(!shown.contains(secret));
    }

    let state = test_state_at(empty);
    let config = state.config_snapshot().await;
    assert_eq!(
        config.router.identity.unwrap().installation_id,
        "stopped-source"
    );
    let accounts = state.accounts.read().await;
    assert_eq!(
        accounts.accounts[0].access_token.as_deref(),
        Some("stopped-source-token")
    );
}

#[tokio::test]
async fn backup_transfer_failures_leave_every_existing_byte_in_place() {
    let (source, backup) = stopped_installation("failing-source", "failinghome").await;
    let file = export_stopped(&source, &backup);
    let (target, _) = stopped_installation("failing-target", "targethome").await;
    let before = transfer_snapshot(&target, true);

    assert!(import_stopped(&target, &file[..file.len() - 1], TRANSFER_PASSWORD).is_err());
    // Sealed correctly, but with a key that does not open its accounts.
    let package = source.join("backups").join(&backup);
    let own_key = fs::read(package.join("accounts.key")).unwrap();
    let other_key = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([91_u8; 32]);
    fs::write(package.join("accounts.key"), other_key + "\n").unwrap();
    let foreign = export_stopped(&source, &backup);
    fs::write(package.join("accounts.key"), own_key).unwrap();
    assert!(import_stopped(&target, &foreign, TRANSFER_PASSWORD).is_err());
    assert_eq!(transfer_snapshot(&target, true), before);

    // The restore itself fails after its checks and quota fences.
    let imported = import_stopped(&target, &file, TRANSFER_PASSWORD).unwrap();
    fs::create_dir_all(target.join("usage")).unwrap();
    fs::write(target.join("usage/unsupported.txt"), b"keep").unwrap();
    let before = transfer_snapshot(&target, false);
    let error = backup_transfer::restore_offline(&target, &imported.id).unwrap_err();
    assert!(
        error.to_string().contains("mandatory pre-restore backup"),
        "{error:#}"
    );
    assert_eq!(transfer_snapshot(&target, false), before);
    assert!(no_transfer_leftovers(&target));

    // A rented or listed machine never becomes another installation.
    fs::remove_file(target.join("usage/unsupported.txt")).unwrap();
    let workspace = crate::market_lease::Workspace::open(target.clone()).unwrap();
    let list = crate::market_lease::Command {
        sequence: 1,
        action: crate::market_lease::Operation::List {
            owner_email: "owner@example.com".into(),
        },
    };
    workspace.apply(list, "owner@example.com", 5, true).unwrap();
    let before = transfer_snapshot(&target, false);
    let error = backup_transfer::restore_offline(&target, &imported.id).unwrap_err();
    assert_eq!(transfer_code(&error), "BACKUP_CLIENT_LISTED");
    // A listing that began after the request is explained in the page's words.
    let failure = serde_json::to_value(BackupFailure::new(&error)).unwrap();
    assert_eq!(failure["code"], "BACKUP_CLIENT_LISTED");
    assert_eq!(transfer_snapshot(&target, false), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_transfer_rejects_a_bad_database_before_scheduling_restart() {
    use crate::infra::backup::{backup_dir, COMPRESSED_DATABASE};

    let source = capability_test_state().await;
    let backup = source.create_consistent_backup(None).await.unwrap();
    let target = test_state();
    configure_transfer_identity(&target, "other-install", "otherhome").await;
    let dir = &target.config_dir;
    let copy = backup_dir(dir, &backup.id).unwrap();
    fs::create_dir_all(copy.parent().unwrap()).unwrap();
    fs::rename(backup_dir(&source.config_dir, &backup.id).unwrap(), &copy).unwrap();
    let path = copy.join(COMPRESSED_DATABASE);
    let mut bytes = fs::read(&path).unwrap();
    *bytes.last_mut().unwrap() ^= 1; // Checksum only, with both lengths intact.
    fs::write(path, bytes).unwrap();

    let before = transfer_snapshot(dir, true);
    let error = target.restart_into_backup(backup.id).await.unwrap_err();
    assert!(error.is::<std::io::Error>(), "{error:#}");
    assert!(!target.restart_in_place_required());
    assert_eq!(transfer_snapshot(dir, true), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_transfer_that_fails_at_startup_keeps_the_data_and_says_why_once() {
    let (source, backup) = stopped_installation("startup-source", "startuphome").await;
    let file = export_stopped(&source, &backup);
    let state = test_state();
    configure_transfer_identity(&state, "startup-target", "startuptarget").await;
    let dir = state.config_dir.clone();
    let id = upload_backup(&state, &file).await;
    state.restart_into_backup(id.clone()).await.unwrap();
    // The disk loses part of the backup before the next start.
    fs::write(dir.join("backups").join(&id).join("server.json"), b"{}").unwrap();

    let mut state = start_again(state).await;
    for _ in 0..2 {
        let config = state.config_snapshot().await;
        assert_eq!(
            config.router.identity.unwrap().installation_id,
            "startup-target"
        );
        assert!(!state.restart_in_place_required());
        let failure = backup_transfer::last_restore_failure(&dir).unwrap();
        assert!(!failure.reason.is_empty());
        assert!(no_transfer_leftovers(&dir));
        state = start_again(state).await;
    }
    // Importing again starts from a clean slate.
    let id = upload_backup(&state, &file).await;
    assert!(backup_transfer::last_restore_failure(&dir).is_none());
    state.restart_into_backup(id).await.unwrap();
    let state = start_again(state).await;
    let config = state.config_snapshot().await;
    assert_eq!(
        config.router.identity.unwrap().installation_id,
        "startup-source"
    );
}

#[test]
fn backup_transfer_reminds_after_a_finished_download_only() {
    let dir = create_test_config_dir("transfer-reminder");
    assert!(backup_transfer::last_download_at_ms(&dir).is_none());
    fs::create_dir_all(dir.join("backups")).unwrap();
    let before = crate::infra::time::now_ms();
    backup_transfer::record_download(&dir);
    assert!(backup_transfer::last_download_at_ms(&dir).unwrap() >= before);
    let saved = fs::read_to_string(dir.join("backups/last-download.json")).unwrap();
    let saved: Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(saved.as_object().unwrap().len(), 1);
    fs::remove_dir_all(dir).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_restore_advances_shares_but_replaying_the_fence_does_not() {
    // Complete the fixture's legacy permission migration before measuring revisions.
    let state = start_again(capability_test_state().await).await;
    state.runtime_wal.retain(&state.config_dir);
    state
        .mutate_shares_immediate(|store| {
            let share = &mut store.shares[0];
            share.descriptor_generation = 5;
            share.descriptor_fingerprint = Some("old".into());
            share.router_synced_descriptor_generation = 5;
            share.router_synced_revision = share.config_revision;
            share.router_last_synced_at_ms = Some(123);
        })
        .await
        .unwrap();
    let backup = state.create_consistent_backup(None).await.unwrap();
    let mut floor = now_ms_i64() as u64;
    for _ in 0..2 {
        state
            .restore_backup_command(backup.id.clone())
            .await
            .unwrap();
        let share = state.shares.read().await.shares[0].clone();
        assert!(share.descriptor_generation >= floor && share.config_revision >= floor);
        assert_eq!(share.router_synced_revision, 0);
        assert_eq!(share.router_synced_descriptor_generation, 0);
        assert!(share.descriptor_fingerprint.is_none() && share.router_last_synced_at_ms.is_none());
        floor = share.descriptor_generation.max(share.config_revision) + 1;
    }
    let next = state.create_consistent_backup(None).await.unwrap();
    state.restore_backup_command(next.id).await.unwrap();
    let share = state.shares.read().await.shares[0].clone();
    assert!(share.descriptor_generation >= floor && share.config_revision >= floor);
    let state = start_again(state).await;
    let restarted = &state.shares.read().await.shares[0];
    assert_eq!(share.config_revision, restarted.config_revision);
    assert_eq!(share.descriptor_generation, restarted.descriptor_generation);
}

#[test]
fn legacy_share_fence_is_idempotent_after_a_crash_before_unlink() {
    let dir = create_test_config_dir("share-sync-replay");
    let mut store = ShareStore::default();
    store
        .upsert(router_sync_share_input("legacy", "legacy-provider"))
        .unwrap();
    let path = dir.join("share-sync-restore-fence.json");
    for _ in 0..2 {
        fs::write(&path, "1800000000123").unwrap();
        backup_transfer::apply_share_sync_fence(&dir, &mut store).unwrap();
        store = ShareStore::load_or_default(&dir).unwrap();
        assert_eq!(store.shares[0].config_revision, 1800000000123);
        assert_eq!(store.shares[0].descriptor_generation, 1800000000123);
        assert!(!path.exists());
    }
}
