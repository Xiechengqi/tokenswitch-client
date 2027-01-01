// Included in state::tests. The pause runs on the actual copy thread, after
// opening the zstd output. Dropping the test sender also releases the thread.
pub(super) type BackupCopyPause = (
    tokio::sync::oneshot::Sender<()>,
    std::sync::mpsc::Receiver<std::io::Result<()>>,
);

impl ServerStateInner {
    pub(super) fn pause_backup_copy_for_test(
        &self,
        stopping: &dyn Fn() -> bool,
    ) -> anyhow::Result<()> {
        let Some((arrived, release)) = self.backup_copy_pause.lock().unwrap().take() else {
            return Ok(());
        };
        let _ = arrived.send(());
        while !stopping() {
            match release.recv_timeout(Duration::from_millis(5)) {
                Ok(result) => return Ok(result?),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

mod backup_snapshot {
    use super::*;
    use crate::infra::backup::BackupManifest;
    use crate::repository::server_sqlite as sqlite;
    use rusqlite::Connection;
    use tokio::time::timeout;

    async fn live() -> ServerState {
        let state = capability_test_state().await;
        state.runtime_wal.retain(&state.config_dir);
        state
    }

    fn pause(
        state: &ServerState,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        std::sync::mpsc::Sender<std::io::Result<()>>,
    ) {
        let (arrived, wait) = tokio::sync::oneshot::channel();
        let (release, receive) = std::sync::mpsc::channel();
        *state.backup_copy_pause.lock().unwrap() = Some((arrived, receive));
        (wait, release)
    }

    async fn copying(
        state: &ServerState,
    ) -> (
        tokio::task::JoinHandle<anyhow::Result<BackupManifest>>,
        std::sync::mpsc::Sender<std::io::Result<()>>,
    ) {
        let (wait, release) = pause(state);
        let worker = state.clone();
        let task = tokio::spawn(async move { worker.create_consistent_backup(None).await });
        timeout(Duration::from_secs(5), wait)
            .await
            .unwrap()
            .unwrap();
        assert!(state.backup_operations.try_lock().is_err());
        assert!(state.store_check_gate.try_write().is_ok());
        (task, release)
    }

    fn integrity(dir: &Path) {
        let db = Connection::open(sqlite::database_path(dir)).unwrap();
        let result: String = db
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
        assert_eq!(result, "ok");
    }

    fn no_partial_copy(dir: &Path) {
        assert!(fs::read_dir(dir.join("backups")).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".creating")
        }));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn writes_finish_before_copy_and_restore_stops_at_the_snapshot() {
        let state = live().await;
        let dir = &state.config_dir;
        state.push_usage_log(metered_log("before")).await.unwrap();
        let mut config = state.config_snapshot().await;
        let before = config.upgrade_policy.auto_upgrade_enabled;
        let provider = state.providers_snapshot().await.providers[0].clone();
        let (task, release) = copying(&state).await;
        timeout(Duration::from_secs(2), async {
            state.push_usage_log(metered_log("during")).await.unwrap();
            state.flush_share_counters().await;
            state
                .upsert_provider_command(
                    AppKind::Codex,
                    test_provider("cap-provider", "Renamed"),
                    None,
                    Some(provider.resource.revision),
                    None,
                    BTreeMap::new(),
                )
                .await
                .unwrap()
                .unwrap();
            config.upgrade_policy.auto_upgrade_enabled = !before;
            state.replace_config(config).await.unwrap();
        })
        .await
        .expect("foreground commits waited for backup");
        let verify = |during: bool| {
            assert!(sqlite::counters::saved_request(dir, "before")
                .unwrap()
                .is_some());
            assert_eq!(
                sqlite::counters::saved_request(dir, "during")
                    .unwrap()
                    .is_some(),
                during
            );
            assert!(sqlite::counters::pending(dir).unwrap().is_empty());
            let saved = sqlite::read_shares(dir).unwrap();
            let share = saved.get("cap-share").unwrap();
            assert_eq!(
                (share.tokens_used, share.requests_count),
                if during { (72, 2) } else { (57, 1) }
            );
            assert_eq!(
                sqlite::read_providers(dir).unwrap().providers[0]
                    .provider
                    .name,
                if during {
                    "Renamed"
                } else {
                    "Capability provider"
                }
            );
            assert_eq!(
                ServerConfig::load_or_default(dir)
                    .unwrap()
                    .upgrade_policy
                    .auto_upgrade_enabled,
                before ^ during
            );
        };
        verify(true);
        release.send(Ok(())).unwrap();
        let backup = task.await.unwrap().unwrap();
        let safety = state
            .restore_backup_command(backup.id)
            .await
            .unwrap()
            .pre_restore
            .unwrap();
        verify(false);
        integrity(dir);
        state.restore_backup_command(safety.id).await.unwrap();
        verify(true);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn automatic_and_explicit_checkpoints_cannot_backfill_until_copy_finishes() {
        let state = live().await;
        let path = sqlite::database_path(&state.config_dir);
        let wal = path.with_extension("sqlite3-wal");
        let db = Connection::open(&path).unwrap();
        db.busy_timeout(Duration::ZERO).unwrap();
        db.execute_batch("PRAGMA synchronous=FULL; PRAGMA wal_autocheckpoint=1;")
            .unwrap();
        let (task, release) = copying(&state).await;
        let before = fs::read(&path).unwrap();
        for value in ["first", "second"] {
            db.execute(
                "INSERT OR REPLACE INTO meta(key,value) VALUES ('test:checkpoint',?1)",
                [value],
            )
            .unwrap();
            assert_eq!(fs::read(&path).unwrap(), before);
            let (busy, frames, written): (i64, i64, i64) = db
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .unwrap();
            assert_eq!((busy, written), (1, 0));
            assert!(frames > 0);
            assert_eq!(fs::read(&path).unwrap(), before);
        }
        release.send(Ok(())).unwrap();
        let backup = task.await.unwrap().unwrap();
        assert_eq!(fs::metadata(wal).unwrap().len(), 0);
        assert_ne!(fs::read(&path).unwrap(), before);
        drop(db);
        state.restore_backup_command(backup.id).await.unwrap();
        integrity(&state.config_dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn existing_reader_copies_the_snapshot_from_the_wal_without_blocking_writers() {
        let state = live().await;
        let dir = &state.config_dir;
        sqlite::checkpoint_authority(dir).unwrap();
        let reader = Connection::open(sqlite::database_path(dir)).unwrap();
        reader
            .execute_batch("BEGIN; SELECT * FROM meta LIMIT 1;")
            .unwrap();
        state.push_usage_log(metered_log("in-wal")).await.unwrap();
        let (task, release) = copying(&state).await;
        timeout(
            Duration::from_secs(2),
            state.push_usage_log(metered_log("during")),
        )
        .await
        .expect("foreground commit waited for backup")
        .unwrap();
        release.send(Ok(())).unwrap();
        let backup = task.await.unwrap().unwrap();
        let old: i64 = reader
            .query_row("SELECT COUNT(*) FROM usage_records", [], |r| r.get(0))
            .unwrap();
        assert_eq!(old, 0);
        drop(reader);
        state.restore_backup_command(backup.id).await.unwrap();
        for (id, kept) in [("in-wal", true), ("during", false)] {
            assert_eq!(
                sqlite::counters::saved_request(dir, id).unwrap().is_some(),
                kept
            );
        }
        assert_eq!(
            sqlite::read_shares(dir)
                .unwrap()
                .get("cap-share")
                .unwrap()
                .requests_count,
            1
        );
        integrity(dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn copy_errors_record_periodic_failure_and_clean_up() {
        let state = live().await;
        for code in [libc::ENOSPC, libc::EIO] {
            let (wait, release) = pause(&state);
            let worker = state.clone();
            let task = tokio::spawn(async move {
                background::run_periodic_backup(&worker, worker.configured_backup_policy().await)
                    .await
            });
            timeout(Duration::from_secs(5), wait)
                .await
                .unwrap()
                .unwrap();
            assert!(state.usage_persistence.gate.try_lock().is_ok());
            assert!(state.provider_commits.try_lock().is_ok());
            assert!(state.shares_persistence.gate.try_lock().is_ok());
            release
                .send(Err(std::io::Error::from_raw_os_error(code)))
                .unwrap();
            task.await.unwrap();
            let backups = state.list_backups_command().await.unwrap();
            assert!(backups.is_empty());
            no_partial_copy(&state.config_dir);
            let status = state.backup_status(&backups, state.configured_backup_policy().await);
            assert!(status
                .last_failure
                .unwrap()
                .reason
                .contains("copy backup file"));
            assert!(status.last_automatic_at_ms.is_none());
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn restore_queues_behind_copy_and_keeps_the_later_state_in_safety_backup() {
        let state = live().await;
        let first = state.create_consistent_backup(None).await.unwrap();
        state.push_usage_log(metered_log("next")).await.unwrap();
        let (task, release) = copying(&state).await;
        let mut restore = Box::pin(state.restore_backup_owned(first.id));
        assert!(futures_util::poll!(&mut restore).is_pending());
        assert!(state.store_check_gate.try_write().is_ok());
        release.send(Ok(())).unwrap();
        let second = task.await.unwrap().unwrap();
        let safety = restore.await.unwrap().pre_restore.unwrap();
        assert!(sqlite::counters::saved_request(&state.config_dir, "next")
            .unwrap()
            .is_none());
        for id in [second.id, safety.id] {
            state.restore_backup_command(id).await.unwrap();
            assert!(sqlite::counters::saved_request(&state.config_dir, "next")
                .unwrap()
                .is_some());
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn shutdown_cancels_copy_without_waiting_for_release_and_restart_is_clean() {
        for control in [false, true] {
            let state = live().await;
            let (task, _release) = copying(&state).await;
            state
                .push_usage_log(metered_log("survive-stop"))
                .await
                .unwrap();
            if control {
                let _guard = state.check_shutdown_lifecycle().await.unwrap();
                state.accept_lifecycle_operation();
            }
            state.begin_shutdown();
            timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert!(state.list_backups_command().await.unwrap().is_empty());
            no_partial_copy(&state.config_dir);
            state.flush_share_counters().await;
            let state = start_again(state).await;
            assert!(
                sqlite::counters::saved_request(&state.config_dir, "survive-stop")
                    .unwrap()
                    .is_some()
            );
            integrity(&state.config_dir);
        }
    }
}
