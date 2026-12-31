#[test]
fn interrupted_attempt_keeps_only_received_tokens_through_expiry_and_late_revision() {
    let (mut conn, scope, w, quota, revision) = setup();
    let tx = conn.transaction().unwrap();
    let mut admission = retention_admission(&scope, &w, &quota, &revision, "interrupted", 1);
    admission.parallel_limit = Some(1);
    admit_in_tx(&tx, &admission).unwrap();
    let mut log = log_for(&scope, "interrupted");
    let interrupted_revision = 3;
    log.usage_revision = interrupted_revision;
    log.is_streaming = true;
    log.stream_status = Some("client_cancelled".into());
    log.input_tokens = Some(4);
    log.value_streamed_text_bytes = Some(100_000);
    settle_usage_log(&tx, &log).unwrap();
    let partial = status_in_tx(&tx, &scope, &w).unwrap();
    assert_eq!(
        (&*partial.used_picos, &*partial.pending_risk_picos),
        ("4000000", "16000000")
    );
    assert!(admit_in_tx(
        &tx,
        &Admission {
            request_id: "next",
            ..admission.clone()
        }
    )
    .is_ok());
    assert!(settle_outcome_in_tx(&tx, "next", "1", AttemptOutcome::NotSent, true).unwrap());
    // Cross the durable deadline without depending on wall-clock sleeps.
    tx.execute(
        "UPDATE value_quota_attempts SET evidence_due_ms=0 WHERE request_id='interrupted'",
        [],
    )
    .unwrap();
    sweep_one_in_tx(&tx, "interrupted", "1", &mut SweepReport::default()).unwrap();
    assert_eq!(
        status_in_tx(&tx, &scope, &w).unwrap().pending_risk_picos,
        "0"
    );
    log.stream_status = Some("pending".into());
    log.usage_revision = interrupted_revision + 1;
    assert!(!settle_log_in_tx(&tx, &log, false).unwrap());
    log.stream_status = Some("completed".into());
    log.input_tokens = Some(1);
    log.output_tokens = Some(1);
    log.usage_revision = interrupted_revision - 1;
    assert!(!settle_log_in_tx(&tx, &log, false).unwrap());
    // At the same revision, a complete receipt can replace unresolved evidence.
    log.usage_revision = interrupted_revision;
    assert!(settle_log_in_tx(&tx, &log, false).unwrap());
    assert!(!settle_log_in_tx(&tx, &log, false).unwrap());
    let done = status_in_tx(&tx, &scope, &w).unwrap();
    assert_eq!(
        (&*done.used_picos, &*done.metering_status),
        ("2000000", "observed")
    );
    assert_eq!(
        tx.query_row(
            "SELECT count(*) FROM value_quota_receipt_corrections",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert!(admit_in_tx(
        &tx,
        &Admission {
            request_id: "after-receipt",
            ..admission
        }
    )
    .is_ok());
}

fn legacy_credit_fixture() -> (PathBuf, Scope, Window, ValueQuota, String) {
    let (fixture, scope, mut w, quota, revision) = setup();
    let raw: String = fixture
        .query_row(
            "SELECT payload_json FROM value_pricing_snapshots WHERE revision=?1",
            [&revision],
            |r| r.get(0),
        )
        .unwrap();
    let dir = std::env::temp_dir().join(format!("cc-quota-credit-{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    refresh_shadow(
        &dir,
        ShadowImportInput {
            providers: &Default::default(),
            accounts: &Default::default(),
            shares: &Default::default(),
            usage: &Default::default(),
        },
    )
    .unwrap();
    activate_authority(&dir).unwrap();
    install_snapshot(
        &dir,
        &scope,
        &revision,
        &serde_json::from_str(&raw).unwrap(),
        0,
    )
    .unwrap();
    activate_snapshot(&dir, &scope, &revision).unwrap();
    cover_from(&dir, &scope, 0).unwrap();
    w.ends_at_ms = None;
    (dir, scope, w, quota, revision)
}

fn record_legacy_interruption(tx: &Transaction<'_>, a: &Admission<'_>) -> UsageLog {
    let mut log = log_for(a.scope, a.request_id);
    log.is_streaming = true;
    log.stream_status = Some("client_cancelled".into());
    log.value_streamed_text_bytes = Some(9);
    admit_versioned_in_tx(tx, a, None, false).unwrap();
    evidence::record_admission(tx, a, true).unwrap();
    evidence::capture_log(tx, &log, Some(a.scope)).unwrap();
    super::super::upsert_usage_row(tx, &log).unwrap();
    settle_log_in_tx(tx, &log, false).unwrap();
    log
}

#[test]
fn legacy_credit_skips_bad_hash_and_missing_reference() -> anyhow::Result<()> {
    let (dir, scope, w, quota, revision) = legacy_credit_fixture();
    let mut conn = open_database(&database_path(&dir), false)?;
    let tx = conn.transaction()?;
    for id in ["bad-hash", "bad-ref", "valid"] {
        let a = retention_admission(&scope, &w, &quota, &revision, id, 1);
        record_legacy_interruption(&tx, &a);
    }
    tx.execute_batch(
        "UPDATE value_quota_attempts SET frozen_tariff_json=frozen_tariff_json||' ' WHERE request_id='bad-hash';
         UPDATE value_quota_attempts SET frozen_tariff_json=json_object('tariffSha256',hex(zeroblob(32))) WHERE request_id='bad-ref';",
    )?;
    tx.commit()?;
    let preview = legacy_credit::review(&dir, &scope, &w, "epoch", "owner", None)?;
    assert_eq!(preview["rows"].as_array().unwrap().len(), 1);
    assert_eq!(preview["rows"][0]["requestId"], "valid");
    assert_eq!(preview["creditPicos"], "13000000");
    let apply = Some((
        preview["previewDigest"].as_str().unwrap(),
        "reviewed cancellation",
    ));
    let receipt = legacy_credit::review(&dir, &scope, &w, "epoch", "owner", apply)?;
    assert_eq!(receipt["afterUsedPicos"], "26000000");
    drop(conn);
    remove_migrated_test_dir(&dir)
}

#[test]
fn audited_credit_reconciles_historical_rows_and_late_receipt_without_double_credit() {
    let (dir, scope, w, quota, revision) = legacy_credit_fixture();
    let mut conn = open_database(&database_path(&dir), false).unwrap();
    let a = retention_admission(&scope, &w, &quota, &revision, "legacy", 1);
    let tx = conn.transaction().unwrap();
    let mut log = record_legacy_interruption(&tx, &a);
    tx.commit().unwrap();
    let preview = legacy_credit::review(&dir, &scope, &w, "epoch", "owner", None).unwrap();
    let details = || {
        capability_context::request_metering(
            &dir,
            &scope.router_url,
            &scope.installation_id,
            &scope.share_id,
            "legacy",
        )
        .unwrap()
    };
    let row = read_attempt_row(&conn, "legacy", "1").unwrap();
    let before_details = details();
    assert_eq!(before_details.len(), 1);
    let barrier = std::sync::Barrier::new(2);
    let maintain = || {
        barrier.wait();
        retention::maintain(&dir, 3 * DAY_MS)
            .unwrap()
            .shared_tariffs
    };
    std::thread::scope(|s| {
        let other = s.spawn(maintain);
        assert_eq!(maintain() + other.join().unwrap(), 1);
    });
    assert_eq!(read_attempt_row(&conn, "legacy", "1").unwrap(), row);
    assert_eq!(details(), before_details);
    assert_eq!(
        legacy_credit::review(&dir, &scope, &w, "epoch", "owner", None).unwrap(),
        preview
    );
    assert_eq!(preview["rows"][0]["beforePicos"], "13000000");
    assert_eq!(preview["rows"][0]["afterPicos"], "0");
    let before = breakdown::read(&dir, &scope, &w).unwrap();
    assert_eq!(
        serde_json::to_value(before.rows).unwrap()[0]["legacyEstimatePicos"],
        "13000000"
    );
    let digest = preview["previewDigest"].as_str().unwrap();
    let apply = Some((digest, "reviewed cancellation"));
    assert!(legacy_credit::review(&dir, &scope, &w, "epoch", "other", apply).is_err());
    let first = legacy_credit::review(&dir, &scope, &w, "epoch", "owner", apply).unwrap();
    assert_eq!(first["afterUsedPicos"], "0");
    assert_eq!(
        evidence::read_fact(&conn, "legacy", "1")
            .unwrap()
            .unwrap()
            .tokens,
        Some(ValueTokens::default())
    );
    assert_eq!(
        legacy_credit::review(&dir, &scope, &w, "epoch", "owner", apply).unwrap(),
        first
    );
    log.stream_status = Some("completed".into());
    log.input_tokens = Some(3);
    log.output_tokens = Some(2);
    let tx = conn.transaction().unwrap();
    settle_log_in_tx(&tx, &log, false).unwrap();
    tx.commit().unwrap();
    let after = breakdown::read(&dir, &scope, &w).unwrap();
    assert_eq!(after.status.used_picos, "5000000");
    assert_eq!(
        serde_json::to_value(after.rows).unwrap()[0]["confirmedPicos"],
        "5000000"
    );
    let tokens = ValueTokens {
        fresh_input: 7,
        output: 9,
        ..Default::default()
    };
    assert!(observe_attempt_tokens(&dir, "legacy", "1", tokens, false).unwrap());
    assert!(!observe_attempt_tokens(&dir, "legacy", "1", tokens, false).unwrap());
    drop(conn);
    remove_migrated_test_dir(&dir).unwrap();
}

#[test]
fn restart_recovery_closes_unfinished_text_facts_once() -> anyhow::Result<()> {
    use crate::domain::usage::store::{UsageOutcome, UsageState};
    let (_, scope, mut window, quota, revision) = setup();
    window.ends_at_ms = None;
    let dir = std::env::temp_dir().join(format!("cc-quota-restart-{}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir)?;
    refresh_shadow(
        &dir,
        ShadowImportInput {
            providers: &Default::default(),
            accounts: &Default::default(),
            shares: &Default::default(),
            usage: &Default::default(),
        },
    )?;
    activate_authority(&dir)?;
    let mut conn = open_database(&database_path(&dir), false)?;
    let tx = conn.transaction()?;
    for (i, status) in ["pending", "streaming", "old"].into_iter().enumerate() {
        let mut log = log_for(&scope, status);
        log.usage_revision = 3;
        log.router_export_sequence = i as u64 + 1;
        log.is_streaming = true;
        log.stream_status = Some(if status == "old" { "streaming" } else { status }.into());
        log.usage_state = UsageState::Pending;
        log.outcome = UsageOutcome::Pending;
        log.completed_at_ms = 0;
        log.input_tokens = Some(4);
        if status == "old" {
            log.usage_state = UsageState::Interrupted;
            log.outcome = UsageOutcome::Interrupted;
            log.failure_kind = Some("server_restarted".into());
            log.completed_at_ms = 42;
            log.end_to_end_duration_ms = 31;
            log.acknowledge_router_revision(52);
        }
        let a = retention_admission(&scope, &window, &quota, &revision, status, 1);
        evidence::record_admission(&tx, &a, true)?;
        evidence::capture_log(&tx, &log, Some(&scope))?;
        super::super::upsert_usage_row(&tx, &log)?;
        assert_eq!(
            evidence::read_fact(&tx, status, "1")?.unwrap().outcome,
            ObservedOutcome::InProgress
        );
    }
    assert_eq!(
        evidence::pending_tokens_in(&tx, &scope, &window, None)?,
        (48, true)
    );
    tx.commit()?;
    drop(conn);
    for _ in 0..2 {
        let usage = super::super::load_runtime(&dir)?.usage;
        let conn = open_database(&database_path(&dir), true)?;
        assert_eq!(
            evidence::pending_tokens_in(&conn, &scope, &window, None)?,
            (0, true)
        );
        for name in ["pending", "streaming", "old"] {
            let log = usage.find_request(name)?.unwrap();
            assert_eq!(log.stream_status.as_deref(), Some("interrupted"));
            assert_eq!(log.usage_state, UsageState::Interrupted);
            assert_eq!(log.outcome, UsageOutcome::Interrupted);
            assert_eq!(log.usage_revision, 4);
            assert!(log.router_export_sequence > 3);
            assert_eq!(log.router_synced_usage_revision, None);
            if name == "old" {
                assert_eq!((log.completed_at_ms, log.end_to_end_duration_ms), (42, 31));
            }
            let fact = evidence::read_fact(&conn, name, "1")?.unwrap();
            assert_eq!(fact.outcome, ObservedOutcome::Interrupted);
            assert_eq!(fact.tokens.unwrap().fresh_input, 4);
            let counts: (u64,u64,u64) = conn.query_row(
                "SELECT usage_revision,quota_tokens,request_count FROM quota_metering_facts WHERE request_id=?1",
                [name], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
            )?;
            assert_eq!(counts, (4, 4, 1));
        }
    }
    // A late complete receipt still supersedes this interrupted revision.
    let mut late = super::super::load_runtime(&dir)?
        .usage
        .find_request("streaming")?
        .unwrap();
    late.usage_revision += 1;
    late.stream_status = Some("completed".into());
    late.usage_state = UsageState::Observed;
    late.outcome = UsageOutcome::Success;
    late.failure_kind = None;
    late.output_tokens = Some(5);
    late.total_tokens = Some(9);
    super::super::upsert_test_usage_log(&dir, &late)?;
    let conn = open_database(&database_path(&dir), true)?;
    let fact = evidence::read_fact(&conn, "streaming", "1")?.unwrap();
    assert_eq!(fact.outcome, ObservedOutcome::Final);
    assert_eq!(fact.tokens.unwrap().output, 5);
    drop(conn);
    remove_migrated_test_dir(&dir)
}

#[test]
fn restart_recovery_respects_media_non_streams_and_finished_statuses() {
    use crate::domain::usage::store::{RequestKind, UsageOutcome, UsageState, UsageStore};
    let (_, scope, _, _, _) = setup();
    for (kind, streaming, status, expected) in [
        (RequestKind::Text, true, "streaming", "interrupted"),
        (RequestKind::Text, true, "pending", "interrupted"),
        (RequestKind::Text, false, "pending", "pending"),
        (RequestKind::Text, true, "completed", "completed"),
        (
            RequestKind::Text,
            true,
            "client_cancelled",
            "client_cancelled",
        ),
        (RequestKind::Video, true, "streaming", "streaming"),
    ] {
        let mut log = log_for(&scope, "stream");
        log.request_kind = kind;
        log.is_streaming = streaming;
        log.stream_status = Some(status.into());
        log.usage_state = UsageState::Pending;
        log.outcome = UsageOutcome::Pending;
        let (usage, recovered) = UsageStore::from_authoritative_logs(vec![log]);
        assert!(recovered);
        let item = usage.find_request("stream").unwrap().unwrap();
        assert_eq!(item.stream_status.as_deref(), Some(expected));
        assert_eq!(item.usage_state, UsageState::Interrupted);
        assert!(!UsageStore::from_authoritative_logs(vec![item]).1);
    }
}

#[test]
fn websocket_generation_facts_sum_to_the_request_once() {
    let (mut conn, scope, window, quota, revision) = setup();
    let tx = conn.transaction().unwrap();
    let mut admission = retention_admission(&scope, &window, &quota, &revision, "retry-turn", 1);
    let mut log = log_for(&scope, admission.request_id);
    log.is_streaming = true;
    log.input_tokens = Some(4);
    log.output_tokens = Some(1);
    log.started_at_ms = 1;
    log.created_at_ms = 1;
    log.attempt_count = 1;
    log.stream_status = Some("interrupted".into());
    evidence::record_admission(&tx, &admission, true).unwrap();
    evidence::capture_log(&tx, &log, None).unwrap();
    admission.attempt_id = "2";
    evidence::record_admission(&tx, &admission, true).unwrap();
    log.prior_generation_tokens = Some(log.quota_tokens());
    log.attempt_count = 2;
    log.usage_revision += 1;
    log.input_tokens = Some(7);
    log.output_tokens = Some(2);
    log.stream_status = Some("completed".into());
    evidence::capture_log(&tx, &log, None).unwrap();
    evidence::capture_log(&tx, &log, None).unwrap();
    assert_eq!(log.quota_tokens(), 14);
    let totals:(i64,i64) = tx.query_row(
        "SELECT sum(quota_tokens),sum(request_count) FROM quota_metering_facts WHERE request_id=?1",
        [&log.request_id],|r| Ok((r.get(0)?,r.get(1)?))
    ).unwrap();
    assert_eq!(totals, (14, 1));
}

#[test]
fn quota_recovery_requires_matching_observed_value_facts_and_scope() {
    use super::super::counters::verify_metering;
    use crate::domain::usage::store::UsageState;
    let (mut conn, scope, window, quota, revision) = setup();
    let tx = conn.transaction().unwrap();
    let a = retention_admission(&scope, &window, &quota, &revision, "confirmed", 1);
    let mut log = log_for(&scope, a.request_id);
    log.is_streaming = true;
    log.usage_state = UsageState::Observed;
    log.stream_status = Some("completed".into());
    log.input_tokens = Some(4);
    log.output_tokens = Some(1);
    log.attempt_count = 1;
    log.usage_revision = 6;
    log.started_at_ms = 1;
    log.created_at_ms = 1;
    evidence::record_admission(&tx, &a, true).unwrap();
    admit_in_tx(&tx, &a).unwrap();
    evidence::capture_log(&tx, &log, None).unwrap();
    assert!(verify_metering(&tx, &log, true, true).is_err());
    settle_usage_log(&tx, &log).unwrap();
    let before = status_in_tx(&tx, &scope, &window).unwrap();
    verify_metering(&tx, &log, true, true).unwrap();
    let mut foreign = log.clone();
    foreign.user_email = Some("someone-else@example.com".into());
    assert!(verify_metering(&tx, &foreign, true, true).is_err());
    assert_eq!(status_in_tx(&tx, &scope, &window).unwrap(), before);
    tx.execute(
        "UPDATE quota_metering_facts SET fact_sha256=?1 WHERE request_id=?2",
        params!["0".repeat(64), log.request_id],
    )
    .unwrap();
    assert!(verify_metering(&tx, &log, true, true).is_err());
}
