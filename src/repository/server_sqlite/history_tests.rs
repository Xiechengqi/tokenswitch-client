use super::*;
use crate::domain::providers::model::{AppKind, ProviderType};
use crate::domain::usage::store::{TokenUsage, UsageModelMetadata};

fn record(id: &str, sequence: u64, created: u128) -> UsageLog {
    let mut log = UsageLog::new(
        AppKind::Codex,
        "provider".into(),
        "Provider".into(),
        ProviderType::Codex,
        200,
        17,
        UsageModelMetadata::default(),
        TokenUsage::default(),
    );
    log.request_id = id.into();
    log.created_at_ms = created;
    log.share_id = Some("share".into());
    log.data_source = Some("router_share".into());
    log.router_export_sequence = sequence;
    log
}

fn reader(connection: Arc<Mutex<pool::Database>>) -> SqliteUsageHistory {
    SqliteUsageHistory {
        config_dir: PathBuf::new(),
        connection: Some(connection),
        retention_cutoff_ms: 0,
        statistics: Mutex::new(BTreeMap::new()),
    }
}

#[test]
fn failed_delivery_only_changes_retry_metadata_and_cannot_reopen_an_ack() {
    let mut c = Connection::open_in_memory().unwrap();
    schema::initialize_schema(&c).unwrap();
    let mut log = record("req_retry", 11, 10);
    let tx = c.transaction().unwrap();
    upsert_usage_row(&tx, &log).unwrap();
    tx.commit().unwrap();
    let ids = [(log.request_id.clone(), log.usage_revision)];
    assert_eq!(
        delivery_in_connection(&mut c, &ids, 41, Some("401")).unwrap(),
        ids
    );
    log.record_router_delivery(41, Some("401"));
    assert_eq!(
        serde_json::to_value(&load_usage_logs(&c).unwrap()[0]).unwrap(),
        serde_json::to_value(log).unwrap()
    );
    assert_eq!(acknowledge_in_connection(&mut c, &ids, 42).unwrap(), ids);
    assert!(delivery_in_connection(&mut c, &ids, 43, Some("401"))
        .unwrap()
        .is_empty());
    assert_eq!(next_export_sequence(&c).unwrap(), 12);
}

#[test]
fn ack_page_is_atomic_revision_scoped_and_does_not_reexport() {
    let mut c = Connection::open_in_memory().unwrap();
    schema::initialize_schema(&c).unwrap();
    let first = record("req_one", 11, 10);
    let second = record("req_two", 12, 12);
    let tx = c.transaction().unwrap();
    upsert_usage_row(&tx, &first).unwrap();
    upsert_usage_row(&tx, &second).unwrap();
    tx.commit().unwrap();
    let ids = [
        (first.request_id.clone(), first.usage_revision),
        (second.request_id.clone(), second.usage_revision),
    ];
    let stale = [(first.request_id.clone(), first.usage_revision + 1)];
    assert!(acknowledge_in_connection(&mut c, &stale, 40)
        .unwrap()
        .is_empty());
    c.execute(
        "UPDATE usage_records SET payload_sha256='corrupt' WHERE request_id='req_two'",
        [],
    )
    .unwrap();
    assert!(acknowledge_in_connection(&mut c, &ids, 41).is_err());
    assert_eq!(
        c.query_row(
            "SELECT count(*) FROM usage_records WHERE router_last_synced_at_ms IS NULL",
            [],
            |r| r.get::<_, usize>(0)
        )
        .unwrap(),
        2
    );
    let tx = c.transaction().unwrap();
    upsert_usage_row(&tx, &second).unwrap();
    tx.commit().unwrap();
    assert_eq!(acknowledge_in_connection(&mut c, &ids, 42).unwrap(), ids);
    assert!(acknowledge_in_connection(&mut c, &ids, 43)
        .unwrap()
        .is_empty());
    for mut expected in [first, second] {
        let (json, digest): (String, String) = c
            .query_row(
                "SELECT payload_json,payload_sha256 FROM usage_records WHERE request_id=?1",
                [&expected.request_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let got = decode(&json, &digest).unwrap();
        expected.acknowledge_router_revision(42);
        assert_eq!(
            serde_json::to_vec(&got).unwrap(),
            serde_json::to_vec(&expected).unwrap()
        );
    }
    assert_eq!(next_export_sequence(&c).unwrap(), 13);
}

#[test]
fn terminal_single_ack_preserves_usage_and_rejects_replayed_revisions() {
    let mut c = Connection::open_in_memory().unwrap();
    schema::initialize_schema(&c).unwrap();
    let mut log = record("req_sole", 41, 100);
    log.input_tokens = Some(7);
    log.output_tokens = Some(5);
    log.total_tokens = Some(12);
    let tx = c.transaction().unwrap();
    upsert_usage_row(&tx, &log).unwrap();
    tx.commit().unwrap();
    let ids = [(log.request_id.clone(), log.usage_revision)];
    assert_eq!(acknowledge_in_connection(&mut c, &ids, 150).unwrap(), ids);
    assert!(acknowledge_in_connection(&mut c, &ids, 250)
        .unwrap()
        .is_empty());
    log.acknowledge_router_revision(150);
    let stored = load_usage_logs(&c).unwrap();
    assert_eq!(
        serde_json::to_value(&stored[0]).unwrap(),
        serde_json::to_value(log).unwrap()
    );
    assert_eq!(next_export_sequence(&c).unwrap(), 42);
}

#[test]
fn provider_statistics_use_covering_projection_and_revision_replacement() {
    let mut connection = Connection::open_in_memory().unwrap();
    schema::initialize_schema(&connection).unwrap();
    let mut log = record("req_statistics", 1, 10);
    // The projection must preserve the integer text, including u128 latency.
    log.duration_ms = u128::from(u64::MAX) + 19;
    let transaction = connection.transaction().unwrap();
    upsert_usage_row(&transaction, &log).unwrap();
    transaction.commit().unwrap();
    let plan = connection
        .prepare(
            "EXPLAIN QUERY PLAN SELECT created_at_ms,status_code,duration_ms_text
        FROM usage_records INDEXED BY usage_provider_statistics_idx
        WHERE provider_id='provider' AND app='codex' AND is_health_check=0 AND created_at_ms>=0",
        )
        .unwrap()
        .query_map([], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
        .join(" ");
    assert!(plan.contains("usage_provider_statistics_idx"));
    let shared = Arc::new(Mutex::new(connection.into()));
    let view = reader(shared.clone());
    let stats = view
        .provider_statistics(AppKind::Codex, "provider")
        .unwrap();
    assert_eq!(stats.requests, 1);
    assert_eq!(stats.latency_total_ms, log.duration_ms);
    log.usage_revision += 1;
    log.status_code = 503;
    log.duration_ms = 23;
    {
        let mut connection = shared.lock().unwrap();
        let transaction = connection.transaction().unwrap();
        upsert_usage_row(&transaction, &log).unwrap();
        transaction.commit().unwrap();
    }
    // A repeated projection in one view reuses its statistics; a fresh view
    // counts the revised request once, not as a second request.
    assert_eq!(
        view.provider_statistics(AppKind::Codex, "provider")
            .unwrap()
            .successes,
        1
    );
    let stats = reader(shared)
        .provider_statistics(AppKind::Codex, "provider")
        .unwrap();
    assert_eq!((stats.requests, stats.successes, stats.failures), (1, 0, 1));
    assert_eq!(stats.latency_total_ms, 23);
}

#[test]
fn export_cursor_is_applied_before_limit_and_includes_old_revisions() {
    let mut connection = Connection::open_in_memory().unwrap();
    schema::initialize_schema(&connection).unwrap();
    let transaction = connection.transaction().unwrap();
    for log in [
        record("req_before", 1, 1000),
        record("req_first", 2, 3000),
        record("req_revised", 3, 1),
        record("req_after", 4, 2000),
    ] {
        upsert_usage_row(&transaction, &log).unwrap();
    }
    transaction.commit().unwrap();
    let history = reader(Arc::new(Mutex::new(connection.into())));
    let mut ids = Vec::new();
    history
        .visit(
            &UsageSelection {
                share_id: Some("share".into()),
                data_source: Some("router_share".into()),
                is_health_check: Some(false),
                include_expired: true,
                after_export_sequence: Some(1),
                limit: Some(2),
                ..Default::default()
            },
            &mut |log| {
                ids.push(log.request_id.clone());
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(ids, ["req_first", "req_revised"]);
}

#[test]
fn compatible_extension_tracks_legacy_v10_payload_writes() {
    let connection = Connection::open_in_memory().unwrap();
    schema::initialize_schema(&connection).unwrap();
    let mut log = record("req_legacy", 1, 10);
    let payload = serde_json::to_string(&log).unwrap();
    connection.execute("INSERT INTO usage_records(request_id,created_at_ms,share_id,provider_id,usage_revision,payload_json,payload_sha256)
        VALUES(?1,10,'share','provider',0,?2,?3)", params![log.request_id,payload,sha256_hex(payload.as_bytes())]).unwrap();
    log.status_code = 503;
    log.usage_revision = 1;
    let payload = serde_json::to_string(&log).unwrap();
    connection.execute("UPDATE usage_records SET usage_revision=1,payload_json=?1,payload_sha256=?2 WHERE request_id=?3",
        params![payload,sha256_hex(payload.as_bytes()),log.request_id]).unwrap();
    schema::migrate_to_current(&connection).unwrap();
    schema::migrate_to_current(&connection).unwrap();
    assert_eq!(
        connection
            .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        super::super::SCHEMA_VERSION
    );
    let stats = reader(Arc::new(Mutex::new(connection.into())))
        .provider_statistics(AppKind::Codex, "provider")
        .unwrap();
    assert_eq!((stats.requests, stats.successes, stats.failures), (1, 0, 1));
}

#[test]
fn control_read_snapshot_preserves_health_and_quota_without_recent_details() {
    use crate::domain::health::{ProviderHealthObservation, ProviderHealthStatus};
    let connection = Connection::open_in_memory().unwrap();
    schema::initialize_schema(&connection).unwrap();
    let mut usage = UsageStore {
        history: Some(Arc::new(reader(Arc::new(Mutex::new(connection.into()))))),
        ..Default::default()
    };
    usage.logs.push(record("req_recent", 1, 10));
    usage.quota_ledger.watermark = 7;
    let health = usage.provider_health.record(ProviderHealthObservation {
        app: AppKind::Codex,
        provider_id: "provider".into(),
        provider_revision: 3,
        runtime_fingerprint: "fingerprint".into(),
        status: ProviderHealthStatus::Healthy,
        checked_at_ms: 10,
        source: "scheduled".into(),
        status_code: Some(200),
        latency_ms: Some(17),
        model: None,
        error_category: None,
        error_message: None,
        transient_failure: false,
    });
    let snapshot = usage.read_snapshot();
    assert!(snapshot.logs.is_empty());
    assert!(snapshot.history.is_some());
    assert_eq!(snapshot.quota_ledger.watermark, 7);
    assert_eq!(
        snapshot.provider_health.get(AppKind::Codex, "provider"),
        Some(&health)
    );
}

#[test]
fn limited_warmup_keeps_cold_history_authoritative_and_checks_digests() {
    use crate::domain::usage::{query::UsageQuery, store::UsageCacheLimits};
    let mut connection = Connection::open_in_memory().unwrap();
    schema::initialize_schema(&connection).unwrap();
    let transaction = connection.transaction().unwrap();
    let base = crate::infra::time::now_ms() - 100;
    for i in (1..=160).rev() {
        let mut log = record(&format!("req_{i:04}"), i, base + u128::from(i / 2));
        log.started_at_ms = 1000 - u128::from(i / 2);
        upsert_usage_row(&transaction, &log).unwrap();
    }
    transaction.commit().unwrap();
    let shared = Arc::new(Mutex::new(connection.into()));
    let view = Arc::new(reader(shared.clone()));
    let mut usage = UsageStore::default();
    usage
        .warm_recent(view.as_ref(), UsageCacheLimits::EDGE)
        .unwrap();
    usage.history = Some(view);
    assert_eq!(usage.logs.len(), 128);
    assert_eq!(usage.logs[0].request_id, "req_0033");
    assert_eq!(usage.logs[127].request_id, "req_0160");
    assert!(usage.cache_bytes <= 512 * 1024);
    let older = usage.find_request("req_0001").unwrap().unwrap();
    assert_eq!(older.router_export_sequence, 1);
    let query = UsageQuery::default();
    assert_eq!(
        usage.query_overview(&query).unwrap().metrics.request_count,
        160
    );
    let (items, next, total) = usage.query_requests(&query, None, 2).unwrap();
    assert_eq!(total, 160);
    assert_eq!(items[0].request_id, "req_0001");
    assert_eq!(items[1].request_id, "req_0003");
    let (items, _, total) = usage.query_requests(&query, next.as_deref(), 2).unwrap();
    assert_eq!(total, 160);
    assert_eq!(items[0].request_id, "req_0002");
    assert_eq!(items[1].request_id, "req_0005");
    shared
        .lock()
        .unwrap()
        .execute(
            "UPDATE usage_records SET payload_sha256=?1 WHERE request_id='req_0001'",
            ["0".repeat(64)],
        )
        .unwrap();
    assert!(usage.find_request("req_0001").is_err());
    assert!(usage.query_overview(&query).is_err());
}

#[test]
fn provider_statistics_never_fetch_the_payload_for_indexed_rows() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("PRAGMA trusted_schema=OFF").unwrap();
    schema::initialize_schema(&conn).unwrap();
    let mut log = record("req_extreme", 1, 100);
    log.duration_ms = u128::MAX;
    let save = |log: &UsageLog| {
        let tx = conn.unchecked_transaction().unwrap();
        upsert_usage_row(&tx, log).unwrap();
        tx.commit().unwrap();
    };
    save(&log);
    let mut probe = record("req_probe", 2, 101);
    probe.is_health_check = true;
    save(&probe);
    save(&record("req_expired", 3, 99));
    let mut other = record("req_other", 4, 103);
    other.provider_id = "other".into();
    save(&other);
    let version = || {
        conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    schema::install_statistics_index(&conn).unwrap();
    schema::install_statistics_index(&conn).unwrap();
    assert_eq!(version(), before);
    let read = || archive::provider_statistics(&conn, "provider", "codex", 100).unwrap();
    assert_eq!(read().latency_total_ms, u128::MAX);
    assert_eq!(read().requests, 1);
    assert_eq!(read().successes, 1);
    log.usage_revision += 1;
    log.status_code = 503;
    log.duration_ms = 23;
    save(&log);
    assert_eq!(read().failures, 1);
    assert_eq!(read().latency_total_ms, 23);
    let plan = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {PROVIDER_STATISTICS_SQL}"))
        .unwrap()
        .query_map(params!["provider", "codex", 100, 3_600_000], |r| {
            r.get::<_, String>(3)
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .join(" ");
    for index in [
        "usage_hot_stats",
        "usage_provider_statistics_idx_v2",
        "usage_archive_provider",
    ] {
        assert!(plan.contains(index), "{plan}");
    }
    // Only the partial cold hour may consult the table for archive_id.
    let hot = PROVIDER_STATISTICS_SQL.split_once("UNION ALL").unwrap().0;

    // EXPLAIN QUERY PLAN alone reports the index even when SQLite reads
    // payload_json from the table for every row. Inspect the actual program.
    let table_page: i64 = conn
        .query_row(
            "SELECT rootpage FROM sqlite_schema WHERE name='usage_records'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let mut explain = conn.prepare(&format!("EXPLAIN {hot}")).unwrap();
    let mut rows = explain.query(params!["provider", "codex", 100]).unwrap();
    let mut table = None;
    let mut columns = 0;
    while let Some(row) = rows.next().unwrap() {
        let op: String = row.get(1).unwrap();
        let cursor: i64 = row.get(2).unwrap();
        let page: i64 = row.get(3).unwrap();
        if op == "OpenRead" && page == table_page {
            table = Some(cursor);
        }
        if op == "Column" {
            assert_ne!(
                Some(cursor),
                table,
                "Provider statistics must stay on the index"
            );
            columns += 1;
        }
        assert!(
            !matches!(op.as_str(), "PureFunc" | "Function"),
            "unexpected JSON evaluation in {op}"
        );
    }
    assert!(columns >= 3);
}

#[test]
fn statistics_index_is_atomic_and_rejects_a_conflicting_definition() {
    let conn = Connection::open_in_memory().unwrap();
    schema::initialize_schema(&conn).unwrap();
    conn.execute_batch("DROP INDEX IF EXISTS usage_provider_statistics_idx_v2")
        .unwrap();
    {
        let tx = conn.unchecked_transaction().unwrap();
        schema::install_statistics_index(&tx).unwrap();
        tx.rollback().unwrap();
    }
    conn.execute_batch(
        "CREATE INDEX usage_provider_statistics_idx_v2 ON usage_records(created_at_ms)",
    )
    .unwrap();
    let error = schema::install_statistics_index(&conn).unwrap_err();
    assert!(error.to_string().contains("index definition mismatch"));
    assert!(conn
        .prepare("SELECT created_at_ms FROM usage_records INDEXED BY usage_provider_statistics_idx")
        .is_ok());
}

#[test]
fn provider_statistics_and_visits_advance_together_outside_a_snapshot() {
    let dir = std::env::temp_dir().join(format!("tokenswitch-retention-{}", rand::random::<u64>()));
    std::fs::create_dir(&dir).unwrap();
    let mut db = open_database(&database_path(&dir), false).unwrap();
    schema::initialize_schema(&db).unwrap();
    let now = crate::infra::time::now_ms();
    let expired = now - crate::domain::usage::store::USAGE_DETAIL_RETENTION_MS - 1;
    let tx = db.transaction().unwrap();
    upsert_usage_row(&tx, &record("req_expired", 1, expired)).unwrap();
    upsert_usage_row(&tx, &record("req_current", 2, now)).unwrap();
    tx.commit().unwrap();
    // Both readers started while the older request was still visible.
    let live = SqliteUsageHistory {
        config_dir: dir.clone(),
        connection: None,
        retention_cutoff_ms: expired,
        statistics: Mutex::new(BTreeMap::new()),
    };
    let mut pinned = reader(Arc::new(Mutex::new(db)));
    pinned.retention_cutoff_ms = expired;
    let counts = |view: &dyn UsageHistory| {
        let mut visits = 0;
        view.visit(&UsageSelection::default(), &mut |_| {
            visits += 1;
            Ok(())
        })
        .unwrap();
        let stats = view
            .provider_statistics(AppKind::Codex, "provider")
            .unwrap();
        (visits, stats.requests)
    };
    assert_eq!(counts(&pinned), (2, 2));
    assert_eq!(counts(&live), (1, 1));
    assert_eq!(counts(live.snapshot().unwrap().as_ref()), (1, 1));
    drop(pinned);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reports_narrow_the_verified_scan_without_losing_skewed_starts() {
    use crate::domain::usage::query::UsageQuery;
    let mut db = Connection::open_in_memory().unwrap();
    schema::initialize_schema(&db).unwrap();
    let tx = db.transaction().unwrap();
    for (n, created, start) in [
        (1, 20, 20),
        (2, 85, 100),
        (3, 110, 110),
        (4, 125, 99),
        (5, 225, 199),
        (6, 300, 200),
    ] {
        let mut log = record(&format!("req_skew_{n}"), n, created);
        log.started_at_ms = start;
        upsert_usage_row(&tx, &log).unwrap();
    }
    tx.commit().unwrap();
    let count: usize = db
        .query_row(
            "SELECT count(*) FROM usage_records INDEXED BY usage_start_exceptions_idx
        WHERE created_at_ms IS NOT json_extract(payload_json,'$.startedAtMs')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 4);
    let db = Arc::new(Mutex::new(db.into()));
    let history = Arc::new(reader(db.clone()));
    let store = UsageStore {
        history: Some(history.clone()),
        ..Default::default()
    };
    let window = |from, to| UsageQuery {
        from_ms: Some(from),
        to_ms: Some(to),
        ..Default::default()
    };
    let left = window(100, 120);
    let right = window(180, 200);
    let range = store.report_selection([&left, &right]).unwrap();
    assert_eq!((range.from_ms, range.to_ms), (Some(85), Some(226)));
    let mut visited = Vec::new();
    history
        .visit(&range, &mut |log| {
            visited.push(log.created_at_ms);
            Ok(())
        })
        .unwrap();
    assert_eq!(visited, [85, 110, 125, 225]);
    assert_eq!(
        store.query_overview(&left).unwrap().metrics.request_count,
        2
    );
    assert_eq!(
        store.query_overview(&right).unwrap().metrics.request_count,
        1
    );
    let exact = history.report_selection(110, 120).unwrap();
    assert_eq!((exact.from_ms, exact.to_ms), (Some(110), Some(120)));
    assert!(store
        .report_selection([&left, &UsageQuery::default()])
        .unwrap()
        .from_ms
        .is_none());
    assert!(history
        .report_selection(100, u128::MAX)
        .unwrap()
        .to_ms
        .is_none());
    db.lock()
        .unwrap()
        .execute_batch("DROP INDEX usage_start_exceptions_idx")
        .unwrap();
    assert!(history
        .report_selection(100, 200)
        .unwrap()
        .from_ms
        .is_none());
    {
        let conn = db.lock().unwrap();
        conn.execute_batch(
            "CREATE INDEX usage_start_exceptions_idx ON usage_records(created_at_ms)",
        )
        .unwrap();
        assert!(!schema::has_start_exceptions_index(&conn).unwrap());
        let err = schema::migrate_to_current(&conn).unwrap_err();
        assert!(
            err.to_string()
                .contains("start exception index definition mismatch"),
            "{err:#}"
        );
    }
    assert_eq!(
        store.query_overview(&left).unwrap().metrics.request_count,
        2
    );
}

#[test]
fn verified_watermark_avoids_rescanning_only_the_same_generation() -> anyhow::Result<()> {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    let mut c = Connection::open_in_memory()?;
    schema::initialize_schema(&c)?;
    let mut cold = record("req_cold", 91, 1);
    cold.router_last_synced_at_ms = Some(30);
    cold.share_id = None;
    cold.data_source = None;
    let tx = c.transaction()?;
    upsert_usage_row(&tx, &cold)?;
    upsert_usage_row(&tx, &record("req_new", 7, 50))?;
    bump_repository_generation(&tx)?;
    tx.commit()?;
    let verified = validate_payload_digests(&c)?;
    assert_eq!(verified.max_export_sequence, 91);
    assert_eq!(next_export_sequence(&c)?, 92);
    // Verify that the fast path really performs no second history scan.
    c.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Read {
            table_name: "usage_records",
            ..
        } => Authorization::Deny,
        _ => Authorization::Allow,
    }));
    assert!(next_export_sequence(&c).is_err());
    assert_eq!(verified.export_watermark(&c)?, 91);
    c.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
    let tx = c.transaction()?;
    upsert_usage_row(&tx, &record("req_recovered", 101, 90))?;
    bump_repository_generation(&tx)?;
    tx.commit()?;
    assert_eq!(verified.export_watermark(&c)?, 101);
    c.execute("DELETE FROM meta WHERE key='repository_generation'", [])?;
    let unversioned = validate_payload_digests(&c)?;
    let tx = c.transaction()?;
    upsert_usage_row(&tx, &record("req_without_version", 103, 91))?;
    tx.commit()?;
    assert_eq!(unversioned.export_watermark(&c)?, 103);
    Ok(())
}

#[test]
fn verified_watermark_keeps_sqlite_overflow_and_integrity_checks() -> anyhow::Result<()> {
    let mut c = Connection::open_in_memory()?;
    schema::initialize_schema(&c)?;
    let tx = c.transaction()?;
    bump_repository_generation(&tx)?;
    tx.commit()?;
    assert_eq!(validate_payload_digests(&c)?.export_watermark(&c)?, 0);
    for sequence in [i64::MAX as u64 - 1, i64::MAX as u64, u64::MAX] {
        let tx = c.transaction()?;
        upsert_usage_row(&tx, &record("req_max", sequence, 10))?;
        bump_repository_generation(&tx)?;
        tx.commit()?;
        let verified = validate_payload_digests(&c)?;
        assert_eq!(verified.max_export_sequence, sequence);
        if sequence < i64::MAX as u64 {
            assert_eq!(verified.export_watermark(&c)?, sequence);
        } else {
            assert!(next_export_sequence(&c).is_err());
            assert!(verified.export_watermark(&c).is_err());
        }
    }
    c.execute("UPDATE usage_records SET payload_sha256='corrupt'", [])?;
    assert!(validate_payload_digests(&c).is_err());
    Ok(())
}

#[test]
fn codex_image_history_selects_local_and_signed_rows_before_paging() {
    use crate::domain::usage::{
        image::ImageSummary, store::InferenceOperation, value_pricing::ResourceUsageObserver,
    };
    let mut c = Connection::open_in_memory().unwrap();
    schema::initialize_schema(&c).unwrap();
    let mut real = record("req_shared", 1, 100);
    real.provider_type = ProviderType::CodexOAuth;
    real.operation = InferenceOperation::Responses;
    let mut observer = ResourceUsageObserver::default();
    observer.observe(&serde_json::json!({"type":"response.image_generation_call.in_progress"}));
    real.value_resources = observer.usage();
    let mut local = record("req_local", 0, 105);
    local.share_id = None;
    local.data_source = None;
    local.image_summary = Some(Box::new(ImageSummary {
        is_test: true,
        ..Default::default()
    }));
    let tx = c.transaction().unwrap();
    for log in [real, local, record("req_text_only", 2, 110)] {
        upsert_usage_row(&tx, &log).unwrap();
    }
    tx.commit().unwrap();
    let history = reader(Arc::new(Mutex::new(c.into())));
    for (selection, expected) in [
        (
            UsageSelection {
                share_id: Some("share".into()),
                is_health_check: Some(false),
                data_source: Some("router_share".into()),
                after_export_sequence: Some(0),
                limit: Some(1),
                image_history: true,
                ..Default::default()
            },
            "req_shared",
        ),
        (
            UsageSelection {
                local_image_tests: true,
                limit: Some(1),
                ..Default::default()
            },
            "req_local",
        ),
    ] {
        let mut ids = Vec::new();
        history
            .visit(&selection, &mut |log| {
                ids.push(log.request_id.clone());
                Ok(())
            })
            .unwrap();
        assert_eq!(ids, [expected]);
    }
}

#[test]
fn failed_filter_and_surface_streak_match_memory_across_pages() {
    use crate::domain::usage::{
        query::{OutcomeFilter, UsageCursorError, UsageQuery},
        store::UsageOutcome,
    };
    let mut connection = Connection::open_in_memory().unwrap();
    schema::initialize_schema(&connection).unwrap();
    let tx = connection.transaction().unwrap();
    let mut memory = UsageStore::default();
    let base = crate::infra::time::now_ms() - 1000;
    for (i, code) in [
        (6, 500),
        (1, 200),
        (3, 400),
        (4, 401),
        (2, 502),
        (5, 0),
        (7, 499),
    ] {
        let at = base + u128::from(i);
        let mut log = record(&format!("req_{i}"), i, at);
        log.started_at_ms = at;
        log.include_in_share_counters();
        log.status_code = code;
        log.completed_at_ms = if code == 0 { 0 } else { at + 1 };
        log.outcome = match code {
            0 => UsageOutcome::Pending,
            499 => UsageOutcome::Interrupted,
            _ => UsageOutcome::from_status(code),
        };
        upsert_usage_row(&tx, &log).unwrap();
        memory.logs.push(log);
    }
    tx.commit().unwrap();
    let sqlite = UsageStore {
        history: Some(Arc::new(reader(Arc::new(Mutex::new(connection.into()))))),
        ..Default::default()
    };
    let query = UsageQuery {
        outcome: Some(OutcomeFilter::Failed),
        ..Default::default()
    };
    let report = |store: &UsageStore| {
        store
            .query_provider_bundles(&UsageQuery::default(), &Default::default())
            .unwrap()
    };
    assert_eq!(
        serde_json::to_value(report(&memory)).unwrap(),
        serde_json::to_value(report(&sqlite)).unwrap()
    );
    for store in [&memory, &sqlite] {
        assert_eq!(
            report(store)[0].surfaces[0].failing.as_ref().unwrap().count,
            3
        );
        assert!(store
            .query_provider_bundles(&query, &Default::default())
            .unwrap()[0]
            .surfaces[0]
            .failing
            .is_none());
        let mut cursor = None;
        for (ids, next) in [
            (vec!["req_7", "req_6"], Some("req_6")),
            (vec!["req_4", "req_3"], Some("req_3")),
            (vec!["req_2"], None),
        ] {
            let (items, after, total) = store.query_requests(&query, cursor.as_deref(), 2).unwrap();
            assert_eq!(total, 5);
            assert_eq!(
                items
                    .iter()
                    .map(|l| l.request_id.as_str())
                    .collect::<Vec<_>>(),
                ids
            );
            assert_eq!(after.as_deref(), next);
            cursor = after;
        }
        assert!(matches!(
            store.query_requests(&query, Some("req_1"), 2),
            Err(UsageCursorError::NotFound)
        ));
    }
}
