use super::*;
use crate::domain::providers::model::{AppKind, ProviderType};
use crate::domain::usage::store::{TokenUsage, UsageModelMetadata};

const NOW: i64 = 42 * DAY;
fn policy() -> Policy {
    Policy {
        days: 7,
        rows: 6144,
        bytes: 16 * MIB,
    }
}

fn log(i: u64) -> UsageLog {
    let mut l = UsageLog::new(
        AppKind::Codex,
        "provider".to_string(),
        "Provider".to_string(),
        ProviderType::Codex,
        200,
        17,
        UsageModelMetadata::default(),
        TokenUsage {
            input_tokens: Some(5),
            output_tokens: Some(2),
            total_tokens: Some(7),
            ..Default::default()
        },
    );
    l.request_id = format!("req_arch_{i:06}");
    l.created_at_ms = (NOW - 10 * DAY) as u128 + i as u128;
    l.started_at_ms = l.created_at_ms;
    l.completed_at_ms = l.created_at_ms + 17;
    l.usage_revision = 2;
    l.share_id = Some("share".into());
    l.data_source = Some("router_share".into());
    l.user_email = Some("fixture@example.invalid".into());
    l.router_export_sequence = i + 1;
    l.acknowledge_router_revision(l.completed_at_ms + 1);
    l
}

fn database() -> Connection {
    let c = Connection::open_in_memory().unwrap();
    c.execute_batch(
        "PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF; PRAGMA auto_vacuum=INCREMENTAL;",
    )
    .unwrap();
    schema::initialize_schema(&c).unwrap();
    c
}

fn seed(c: &mut Connection, logs: impl IntoIterator<Item = UsageLog>) {
    let tx = c.transaction().unwrap();
    for log in logs {
        upsert_usage_row(&tx, &log).unwrap();
    }
    tx.commit().unwrap();
}

fn sweep(c: &mut Connection, p: &Policy) -> usize {
    let mut cursor = Cursor::default();
    let mut archived = 0;
    for _ in 0..10000 {
        let result = page(c, &mut cursor, NOW, p).unwrap();
        assert!(result.archived <= MAX_ROWS && result.original_bytes <= MAX_BYTES);
        archived += result.archived;
        if !result.more {
            return archived;
        }
    }
    panic!("sweep did not terminate")
}

#[test]
fn local_share_block_survives_archive_and_legacy_payload_reads() {
    use crate::domain::usage::traffic::{BlockReason, ShareBlock};
    let mut c = database();
    c.execute_batch("ALTER TABLE usage_records DROP COLUMN share_block")
        .unwrap();
    assert!(load_usage_logs(&c).unwrap().is_empty());
    schema::migrate_to_current(&c).unwrap();
    let mut row = log(1);
    row.status_code = 409;
    row.outcome = crate::domain::usage::store::UsageOutcome::ClientError;
    row.share_block = Some(ShareBlock {
        operations: vec![],
        reason: BlockReason::ShareParallelLimit,
        limit: Some(8),
    });
    seed(&mut c, [row.clone(), log(2)]);
    let json: String = c
        .query_row(
            "SELECT payload_json FROM usage_records WHERE request_id=?",
            [&row.request_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(!json.contains("shareBlock"));
    assert!(serde_json::from_str::<UsageLog>(&json)
        .unwrap()
        .share_block
        .is_none());
    assert_eq!(sweep(&mut c, &policy()), 2);
    assert_eq!(
        request(&c, &row.request_id).unwrap().unwrap().share_block,
        row.share_block
    );
    assert_eq!(load_usage_logs(&c).unwrap()[0].share_block, row.share_block);
}

#[test]
fn unknown_share_block_is_ignored_in_hot_and_archived_usage() {
    let mut c = database();
    seed(&mut c, [log(1), log(2)]);
    for (i, raw) in [(1, r#"{"reason":"future_limit"}"#), (2, "invalid")] {
        c.execute(
            "UPDATE usage_records SET share_block=? WHERE request_id=?",
            params![raw, log(i).request_id],
        )
        .unwrap();
    }
    for archived in [false, true] {
        if archived {
            assert_eq!(sweep(&mut c, &policy()), 2);
        }
        let logs = load_usage_logs(&c).unwrap();
        assert_eq!(logs.len(), 2);
        for row in logs {
            assert!(row.share_block.is_none());
            assert!(request(&c, &row.request_id)
                .unwrap()
                .unwrap()
                .share_block
                .is_none());
        }
    }
}

#[test]
fn cold_read_export_aggregates_and_late_revisions_share_a_transaction() {
    let mut c = database();
    let mut a = log(0);
    a.duration_ms = u128::MAX;
    let mut b = log(1);
    b.status_code = 503;
    let mut health = log(2);
    health.is_health_check = true;
    let mut other = log(3);
    other.provider_id = "other".into();
    let mut hot = log(4);
    hot.reset_router_sync_state();
    seed(&mut c, [a.clone(), b.clone(), health, other, hot]);
    let original = load_usage_logs(&c).unwrap();
    let stats = |c: &Connection, cut| provider_statistics(c, "provider", "codex", cut).unwrap();
    assert_eq!(sweep(&mut c, &policy()), 4);
    assert_eq!(sweep(&mut c, &policy()), 0);
    assert_eq!(
        serde_json::to_vec(&load_usage_logs(&c).unwrap()).unwrap(),
        serde_json::to_vec(&original).unwrap()
    );
    let all = stats(&c, 0);
    assert_eq!(
        (
            all.requests,
            all.successes,
            all.failures,
            all.latency_total_ms
        ),
        (3, 2, 1, u128::MAX)
    );
    let partial = stats(&c, b.created_at_ms as i64);
    assert_eq!(
        (partial.requests, partial.failures, partial.latency_total_ms),
        (2, 1, 34)
    );
    assert_eq!(history::next_export_sequence(&c).unwrap(), 6);
    assert_eq!(validate_payload_digests(&c).unwrap().max_export_sequence, 5);
    let mut late = b.clone();
    late.usage_revision = 1;
    {
        let tx = c.transaction().unwrap();
        assert!(upsert_usage_row(&tx, &late).is_err());
    }
    late.usage_revision = 3;
    late.status_code = 200;
    late.router_export_sequence = 6;
    late.reset_router_sync_state();
    {
        let tx = c.transaction().unwrap();
        upsert_usage_row(&tx, &late).unwrap();
        assert_eq!(stats(&tx, 0).successes, 3);
        assert_eq!(history::next_export_sequence(&tx).unwrap(), 7);
        tx.rollback().unwrap();
    }
    assert_eq!(stats(&c, 0).successes, 2);
    assert_eq!(
        request(&c, &b.request_id).unwrap().unwrap().usage_revision,
        2
    );
    seed(&mut c, [late]);
    assert_eq!(stats(&c, 0).successes, 3);
    assert_eq!(
        c.query_row("SELECT count(*) FROM usage_archive_blocks", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(sweep(&mut c, &policy()), 3);
    assert_eq!(validate_payload_digests(&c).unwrap().max_export_sequence, 6);
}

#[test]
fn pending_and_oversize_rows_cannot_starve_later_pages() {
    let mut c = database();
    let mut logs = (0..144).map(log).collect::<Vec<_>>();
    for l in &mut logs[..70] {
        l.reset_router_sync_state();
    }
    logs[70].router_synced_usage_revision = Some(1);
    logs[71].outcome = UsageOutcome::Pending;
    logs[72].stream_status = Some("streaming".into());
    logs[73].media_task_id = Some("pending".into());
    logs[74].error_message = Some("x".repeat(MAX_BYTES));
    logs[75].usage_state = UsageState::Pending;
    logs[76].router_next_sync_attempt_at_ms = Some(NOW as u128);
    logs[77].router_last_synced_at_ms = Some(NOW as u128);
    logs[80].stream_status = Some("in_progress".into());
    logs[81].stream_status = Some("unknown".into());
    logs[79].data_source = None;
    logs[79].reset_router_sync_state();
    seed(&mut c, logs);
    c.execute_batch("INSERT INTO market_settlement_requests(request_id,share_id,entitlement_id,email,phase,started_at_ms,revision,tokens,value_picos,payload_json)
        VALUES('req_arch_000078','s','e','owner','pending',1,2,'0','0','{}')").unwrap();
    assert_eq!(sweep(&mut c, &policy()), 63);
    assert_eq!(sweep(&mut c, &policy()), 0);
    assert_eq!(load_usage_logs(&c).unwrap().len(), 144);
    assert!(validate_payload_digests(&c).unwrap().pending);
}

#[test]
fn row_and_byte_ceilings_keep_recent_requests_and_handle_ties() {
    for by_bytes in [true, false] {
        let mut c = database();
        let mut item = log(0);
        item.created_at_ms = (NOW - DAY) as u128;
        seed(
            &mut c,
            (0..10).map(|i| UsageLog {
                request_id: format!("row{i}"),
                ..item.clone()
            }),
        );
        let n = c
            .query_row(
                "SELECT length(CAST(payload_json AS BLOB)) FROM usage_records LIMIT 1",
                [],
                |r| r.get::<_, u64>(0),
            )
            .unwrap();
        let p = if by_bytes {
            Policy {
                bytes: 3 * n,
                ..policy()
            }
        } else {
            Policy {
                rows: 3,
                ..policy()
            }
        };
        assert_eq!(sweep(&mut c, &p), 7);
        assert_eq!(
            c.query_row(
                "SELECT min(request_id) FROM usage_records WHERE archive_id IS NULL",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "row7"
        );
        assert_eq!(sweep(&mut c, &p), 0);
    }
}

#[test]
fn bad_projection_block_or_rollup_cannot_pass_verification() {
    let mut c = database();
    seed(&mut c, (0..16).map(log));
    c.execute_batch(
        "CREATE TRIGGER reject_archive BEFORE INSERT ON usage_records
        WHEN NEW.request_id='req_arch_000004' BEGIN SELECT RAISE(ABORT,'simulation'); END;",
    )
    .unwrap();
    assert!(page(&mut c, &mut Cursor::default(), NOW, &policy()).is_err());
    assert_eq!(
        c.query_row("SELECT count(*) FROM usage_archive_blocks", [], |r| r
            .get::<_, u64>(0))
            .unwrap(),
        0
    );
    c.execute_batch("DROP TRIGGER reject_archive").unwrap();
    assert_eq!(sweep(&mut c, &policy()), 16);
    for change in [
        "UPDATE usage_archive_blocks SET data=x'00'",
        "UPDATE usage_records SET payload_json='{}' WHERE rowid=1",
        "UPDATE usage_records SET payload_sha256='bad' WHERE rowid=1",
        "DELETE FROM usage_archive_hourly",
        "DELETE FROM usage_records WHERE rowid=1",
    ] {
        let tx = c.transaction().unwrap();
        tx.execute_batch(change).unwrap();
        assert!(validate_payload_digests(&tx).is_err(), "{change}");
        tx.rollback().unwrap();
    }
    validate_payload_digests(&c).unwrap();
}

#[test]
fn v12_migration_preserves_raw_records_and_checksum_is_enforced() {
    let mut c = database();
    seed(&mut c, (0..8).map(log));
    schema::remove_archive_for_legacy_fixture(&c);
    validate_payload_digests(&c).unwrap();
    schema::migrate_to_current(&c).unwrap();
    assert_eq!(sweep(&mut c, &policy()), 8);
    schema::migrate_to_current(&c).unwrap();
    validate_payload_digests(&c).unwrap();
    c.execute_batch("UPDATE schema_migrations SET checksum='changed' WHERE version=13")
        .unwrap();
    assert!(schema::migrate_to_current(&c).is_err());
}

#[test]
fn archival_releases_pages_in_bounded_steps_without_rewriting_legacy_files() {
    let mut c = database();
    seed(&mut c, (0..1024).map(log));
    let n = |c: &Connection| {
        c.query_row("PRAGMA page_count", [], |r| r.get::<_, u64>(0))
            .unwrap()
    };
    let before = n(&c);
    assert_eq!(sweep(&mut c, &policy()), 1024);
    let saved = reclaim(&c).unwrap();
    assert!(saved > 0 && saved <= 32, "freed {saved}");
    for _ in 0..64 {
        if reclaim(&c).unwrap() == 0 {
            break;
        }
    }
    assert!(n(&c) < before, "{before} -> {}", n(&c));
    assert_eq!(
        validate_payload_digests(&c).unwrap().max_export_sequence,
        1024
    );
    let legacy = Connection::open_in_memory().unwrap();
    legacy
        .execute_batch(
            "PRAGMA auto_vacuum=NONE; CREATE TABLE original(id INTEGER PRIMARY KEY,p BLOB);
        INSERT INTO original VALUES(1,zeroblob(512000)); DELETE FROM original;",
        )
        .unwrap();
    let pages = n(&legacy);
    assert_eq!(reclaim(&legacy).unwrap(), 0);
    assert_eq!(n(&legacy), pages);
}

#[test]
fn backup_and_reopen_preserve_cold_exports_and_pending_receipts() -> anyhow::Result<()> {
    use crate::domain::usage::history::UsageSelection;
    let dir = std::env::temp_dir().join(format!("ts-archive-test-{}", rand::random::<u64>()));
    fs::create_dir(&dir)?;
    let accounts = AccountStore::default();
    accounts.save(&dir)?;
    refresh_shadow(
        &dir,
        ShadowImportInput {
            providers: &ProviderStore::default(),
            accounts: &accounts,
            shares: &ShareStore::default(),
            usage: &UsageStore::default(),
        },
    )?;
    activate_authority(&dir)?;
    let mut c = open_database(&database_path(&dir), false)?;
    let mut old = log(0);
    old.created_at_ms = 1;
    let mut unsettled = log(2);
    unsettled.reset_router_sync_state();
    let mut recent = log(3);
    recent.created_at_ms = crate::infra::time::now_ms() - 8 * DAY as u128;
    seed(&mut c, [old, log(1), unsettled, recent]);
    assert_eq!(sweep_at(&mut c, now_ms()), 3);
    drop(c);
    let stage = dir.join("backup");
    fs::create_dir(&stage)?;
    online_backup(&dir, &database_path(&stage))?;
    fs::copy(marker_path(&dir), marker_path(&stage))?;
    let key = crate::domain::accounts::store::accounts_key_path(&dir);
    if key.exists() {
        fs::copy(
            &key,
            crate::domain::accounts::store::accounts_key_path(&stage),
        )?;
    }
    validate_backup_pair(&stage)?;
    let state = read_runtime_usage(&stage)?;
    let selected = state.select_logs(&UsageSelection {
        share_id: Some("share".into()),
        data_source: Some("router_share".into()),
        is_health_check: Some(false),
        include_expired: true,
        after_export_sequence: Some(0),
        limit: Some(3),
        ..Default::default()
    })?;
    assert_eq!(
        selected
            .iter()
            .map(|v| v.router_export_sequence)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert_eq!(
        state
            .find_request("req_arch_000000")?
            .unwrap()
            .quota_tokens(),
        7
    );
    assert_eq!(
        state.try_share_user_quota_usage("share", "fixture@example.invalid", 0, i64::MAX)?,
        (28, 4)
    );
    assert_eq!(state.select_logs(&UsageSelection::default())?.len(), 1);
    assert_eq!(
        state
            .select_logs(&UsageSelection {
                pending_router_sync: true,
                ..Default::default()
            })?
            .len(),
        1
    );
    assert_eq!(
        history::acknowledge_router_logs(
            &stage,
            &[("req_arch_000002".into(), 2)],
            now_ms() as u128
        )?
        .len(),
        1
    );
    let mut c = open_database(&database_path(&stage), false)?;
    let mut supplemental = log(20);
    supplemental.record_kind = crate::domain::usage::store::UsageRecordKind::InternalSupplemental;
    let mut health = log(21);
    health.is_health_check = true;
    let mut other = log(22);
    other.user_email = Some("different@example.invalid".into());
    let from = supplemental.created_at_ms as i64;
    seed(&mut c, [supplemental, health, other, log(23)]);
    let totals =
        |to| state.try_share_user_quota_usage("share", "  FIXTURE@example.invalid ", from, to);
    assert_eq!(totals(from + 3)?, (7, 0));
    assert_eq!(sweep_at(&mut c, now_ms()), 4);
    assert_eq!(totals(from + 3)?, (7, 0));
    assert_eq!(totals(from + 4)?, (14, 1));
    c.execute("UPDATE usage_archive_blocks SET raw_sha256='corrupt'", [])?;
    assert!(totals(from + 4).is_err());
    drop(c);
    assert!(validate_backup_pair(&stage).is_err());
    remove_migrated_test_dir(&dir)
}

fn sweep_at(c: &mut Connection, now: i64) -> usize {
    let mut cursor = Cursor::default();
    let mut count = 0;
    loop {
        let report = page(c, &mut cursor, now, &policy()).unwrap();
        count += report.archived;
        if !report.more {
            return count;
        }
    }
}

#[test]
#[ignore = "manual synthetic capacity measurement, 32,057 histories"]
fn large_history_storage_measurement() -> anyhow::Result<()> {
    let dir = std::env::temp_dir().join(format!("ts-archive-capacity-{}", rand::random::<u64>()));
    fs::create_dir(&dir)?;
    let mut c = open_database(&database_path(&dir), false)?;
    schema::initialize_schema(&c)?;
    let tx = c.transaction()?;
    let scope = value_quota::Scope {
        router_url: "https://router.example.invalid".into(),
        installation_id: "test".into(),
        share_id: "share".into(),
        email: "fixture@example.invalid".into(),
        entitlement_id: None,
    };
    // Model an imported history whose ownership was pinned at migration.
    let origin = serde_json::json!({"routerUrl":scope.router_url,"installationId":scope.installation_id,"throughMs":NOW,"excluded":[]});
    tx.execute(
        "INSERT INTO meta VALUES('quota_evidence_legacy_origin_v6',?)",
        [origin.to_string()],
    )?;
    for i in 0..32057 {
        let mut item = log(i);
        item.request_id = format!("req_{:032x}", i);
        item.model = Some("test-model".to_owned());
        item.requested_model = item.model.clone();
        upsert_usage_row(&tx, &item)?;
        value_quota::evidence::capture_log(&tx, &item, Some(&scope))?;
    }
    tx.commit()?;
    let measure = |c: &Connection, label: &str| -> anyhow::Result<()> {
        checkpoint_database(c)?;
        let size = fs::metadata(database_path(&dir))?.len();
        let free: u64 = c.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
        let facts: u64 = c.query_row("SELECT count(*) FROM quota_metering_facts", [], |r| {
            r.get(0)
        })?;
        assert_eq!(facts, 32057);
        let start = Instant::now();
        let ok: String = c.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        assert_eq!(ok, "ok");
        let integrity = start.elapsed();
        assert_eq!(validate_payload_digests(c)?.max_export_sequence, 32057);
        let total = start.elapsed();
        let now = Instant::now();
        let stats = provider_statistics(c, "provider", "codex", 0)?;
        assert_eq!(stats.requests, 32057);
        let stats_time = now.elapsed();
        let now = Instant::now();
        let mut history = UsageStore::default();
        history::attach(&dir, &mut history)?;
        assert_eq!(
            history.try_share_user_quota_usage("share", "fixture@example.invalid", 0, i64::MAX)?,
            (32057 * 7, 32057)
        );
        println!("archive measurement {label} bytes={size} free_pages={free} facts={facts} integrity_ms={} verified_ms={} stats_us={} quota_ms={}",
            integrity.as_millis(),total.as_millis(),stats_time.as_micros(), now.elapsed().as_millis());
        Ok(())
    };
    measure(&c, "before")?;
    let start = Instant::now();
    assert_eq!(sweep(&mut c, &policy()), 32057);
    for _ in 0..5000 {
        if reclaim(&c)? == 0 {
            break;
        }
    }
    println!(
        "archive measurement processing_ms={}",
        start.elapsed().as_millis()
    );
    measure(&c, "after")?;
    drop(c);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn restart_index_matches_full_walk_across_archive_pending_and_rollback() -> anyhow::Result<()> {
    use crate::domain::usage::{
        quota_ledger::QuotaAttribution,
        store::{UsageOutcome, UsageState},
    };
    let mut c = database();
    let mut cold = log(1);
    cold.router_export_sequence = 101;
    let mut open = log(3);
    open.reset_router_sync_state();
    open.usage_state = UsageState::Pending;
    open.outcome = UsageOutcome::Pending;
    open.quota_attribution = Some(QuotaAttribution {
        source_ref: "source".into(),
        source_epoch: 1,
        bucket_id: "cycle".into(),
        started_at_ms: i64::try_from(open.started_at_ms)?,
    });
    seed(&mut c, [cold, log(2), open.clone()]);
    assert_eq!(sweep(&mut c, &policy()), 2);
    let index = recovery::prepare(&mut c)?;
    assert!(index.attributed && index.pending);
    assert_eq!(index.max_export_sequence, 101);
    assert_eq!(index, validate_payload_digests(&c)?);
    quota::reconcile_usage(&mut c)?;
    let mut full = quota::load(&c)?;
    assert!(full.recover_pending());
    quota::recover_pending(&mut c)?;
    assert_eq!(quota::load(&c)?.recovery_required, full.recovery_required);
    assert_eq!(recovery::prepare(&mut c)?, validate_payload_digests(&c)?);

    let mut next = log(4);
    next.share_id = None;
    next.router_export_sequence = 234;
    let tx = c.transaction()?;
    upsert_usage_row(&tx, &next)?;
    bump_repository_generation(&tx)?;
    tx.commit()?;
    assert_eq!(
        recovery::current(&c)?.unwrap(),
        validate_payload_digests(&c)?
    );
    // A v14 rollback writer knows only the original generation.
    c.execute(
        "UPDATE meta SET value='999' WHERE key='repository_generation'",
        [],
    )?;
    assert!(recovery::current(&c)?.is_none());
    assert_eq!(recovery::prepare(&mut c)?, validate_payload_digests(&c)?);
    assert_eq!(SCHEMA_VERSION, 14);
    assert_eq!(
        c.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
        14
    );
    c.execute(
        "UPDATE usage_records SET payload_sha256='bad' WHERE request_id=?",
        [&next.request_id],
    )?;
    assert!(request(&c, &next.request_id).is_err());
    Ok(())
}
