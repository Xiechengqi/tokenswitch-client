use super::tests::log;
use super::*;
use crate::domain::sharing::quota_cycle::QuotaTimeBasis;
use crate::domain::usage::quota_ledger::QuotaHistory;
use crate::domain::usage::store::UsageState;
use std::sync::atomic::Ordering;

fn closed() -> Pins {
    let mut pins = Pins::default();
    pins.starts.insert("opaque".into(), 6000);
    pins
}

fn window() -> AccountQuotaCycle {
    AccountQuotaCycle {
        stream_incarnation: "stream".into(),
        source_ref: "opaque".into(),
        source_epoch: 1,
        bucket_id: "weekly".into(),
        cycle_id: "weekly-1".into(),
        cycle_sequence: 1,
        cycle_revision: 1,
        starts_at_ms: 4000,
        ends_at_ms: Some(6000),
        basis: QuotaTimeBasis::UpstreamWindow,
        observed_at_ms: 5000,
        event_id: "e".into(),
    }
}

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> anyhow::Result<Self> {
        let dir = std::env::temp_dir().join(format!("ts-quota-{}", rand::random::<u64>()));
        fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
    fn database(&self) -> anyhow::Result<Connection> {
        let c = open_unpooled(&database_path(&self.0), false)?;
        initialize_schema(&c)?;
        let mut ledger = QuotaUsageLedger::default();
        ledger.begin_collection("opaque", 0);
        let tx = c.unchecked_transaction()?;
        save_metadata(&tx, &ledger)?;
        tx.commit()?;
        Ok(c)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn save(c: &Connection, record: &UsageLog) -> anyhow::Result<()> {
    let tx = c.unchecked_transaction()?;
    upsert_usage_row(&tx, record)?;
    upsert_log(&tx, record)?;
    tx.commit().map_err(Into::into)
}

#[test]
fn quota_projection_advances_across_observations_without_full_visits() -> anyhow::Result<()> {
    let dir = Fixture::new()?;
    let c = dir.database()?;
    let mut item = log();
    save(&c, &item)?;
    let history = SqliteQuotaHistory::new(&dir.0);
    let visits = || {
        history
            .visit_calls
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    let query = |cycle: &AccountQuotaCycle, mark| {
        history
            .query(cycle, "share", "U@example.com", mark)
            .unwrap()
    };
    let mut cycle = window();
    assert_eq!(query(&cycle, 1), (10, 1));
    assert_eq!(visits(), 1);

    // A downward correction and three new requests in the same delta.
    item.usage_revision += 1;
    item.total_tokens = Some(6);
    save(&c, &item)?;
    for n in 0..3 {
        let mut next = log();
        next.request_id = format!("new-{n}");
        save(&c, &next)?;
    }
    cycle.observed_at_ms += 1;
    let total = query(&cycle, 5);
    assert_eq!(total, (36, 4));
    assert_eq!(visits(), 1);
    assert_eq!(history.projections.lock().unwrap().len(), 2);
    // A fresh reader must visit the entire window at this watermark.
    let cold = load_runtime(&dir.0, &c)?;
    assert_eq!(cold.query(&cycle, "share", "u@example.com", 5), Ok(total));

    cycle.cycle_revision += 1;
    cycle.cycle_sequence += 1;
    cycle.event_id = "refreshed".into();
    cycle.basis = QuotaTimeBasis::DerivedFromWindow;
    assert_eq!(query(&cycle, 5), total);
    assert_eq!(visits(), 1);

    // An explicit manual baseline stays hot as the current total advances.
    assert_eq!(query(&cycle, 1), (10, 1));
    assert_eq!(visits(), 1);
    item.usage_revision += 1;
    item.total_tokens = Some(8);
    save(&c, &item)?;
    cycle.observed_at_ms += 1;
    assert_eq!(query(&cycle, 6), (38, 4));
    assert_eq!(query(&cycle, 1), (10, 1));
    assert_eq!(visits(), 1);
    assert_eq!(history.projections.lock().unwrap().len(), 3);
    Ok(())
}

#[test]
fn quota_projection_keeps_adjacent_watermarks_for_two_callers() -> anyhow::Result<()> {
    let dir = Fixture::new()?;
    let c = dir.database()?;
    let history = SqliteQuotaHistory::new(&dir.0);
    let query = |mark| history.query(&window(), "share", "u@example.com", mark);
    let mut item = log();
    save(&c, &item)?;
    assert_eq!(query(1), Ok((10, 1)));
    item.request_id = "next".into();
    save(&c, &item)?;
    assert_eq!(query(2), Ok((20, 2)));

    // Both callers still have the previous ledger watermark.
    assert_eq!(query(1), Ok((10, 1)));
    std::thread::scope(|scope| {
        scope.spawn(|| assert_eq!(query(1), Ok((10, 1))));
    });
    assert_eq!(history.visit_calls.load(Ordering::Relaxed), 1);
    Ok(())
}

#[test]
fn quota_projection_keeps_a_hot_baseline_within_the_per_key_limit() -> anyhow::Result<()> {
    let dir = Fixture::new()?;
    let c = dir.database()?;
    let history = SqliteQuotaHistory::new(&dir.0);
    let query = |share, mark| history.query(&window(), share, "u@example.com", mark);
    let mut item = log();
    save(&c, &item)?;
    // The oldest entry globally belongs to a different key.
    assert_eq!(query("other", 1), Ok((0, 0)));
    assert_eq!(query("share", 1), Ok((10, 1)));
    assert_eq!(history.visit_calls.load(Ordering::Relaxed), 2);
    for mark in 2..=31 {
        item.request_id = format!("new-{mark}");
        save(&c, &item)?;
        assert_eq!(query("share", mark), Ok((10 * mark, mark)));
        assert_eq!(query("share", 1), Ok((10, 1)));
        assert_eq!(history.visit_calls.load(Ordering::Relaxed), 2);
        let cache = history.projections.lock().unwrap();
        assert_eq!(cache.front().unwrap().share, "other");
        assert_eq!(cache.len(), 1 + (mark as usize).min(8));
    }
    let cache = history.projections.lock().unwrap();
    let marks: Vec<_> = cache
        .iter()
        .filter(|p| p.share == "share")
        .map(|p| p.watermark)
        .collect();
    assert_eq!(marks, [25, 26, 27, 28, 29, 30, 31, 1]);
    Ok(())
}

#[test]
fn quota_projection_revisits_each_changed_window_bound() -> anyhow::Result<()> {
    let dir = Fixture::new()?;
    let c = dir.database()?;
    save(&c, &log())?;
    let mut last = log();
    last.request_id = "last".into();
    last.started_at_ms = 5_999;
    last.quota_attribution.as_mut().unwrap().started_at_ms = 5_999;
    last.created_at_ms = 5_999;
    last.completed_at_ms = 6_000;
    last.total_tokens = Some(20);
    save(&c, &last)?;
    let history = SqliteQuotaHistory::new(&dir.0);
    let visits = || {
        history
            .visit_calls
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    let query =
        |cycle: &AccountQuotaCycle| history.query(cycle, "share", "u@example.com", 2).unwrap();
    let mut cycle = window();
    cycle.starts_at_ms = 4_123;
    assert_eq!(query(&cycle), (30, 2));
    assert_eq!(visits(), 1);
    cycle.starts_at_ms += 1;
    assert_eq!(query(&cycle), (20, 1));
    assert_eq!(visits(), 2);
    cycle.starts_at_ms -= 1;
    cycle.ends_at_ms = Some(5_999);
    assert_eq!(query(&cycle), (10, 1));
    assert_eq!(visits(), 3);
    Ok(())
}

#[test]
fn stable_usage_collapses_but_exact_revisions_and_late_corrections_survive_archival(
) -> anyhow::Result<()> {
    let dir = Fixture::new()?;
    let mut c = dir.database()?;
    let mut item = log();
    item.usage_state = UsageState::Pending;
    item.total_tokens = Some(0);
    for rev in 1..=5 {
        item.usage_revision = rev;
        if rev == 4 {
            item.total_tokens = Some(100);
            item.usage_state = UsageState::Observed;
        }
        save(&c, &item)?;
    }
    let before = load(&c)?;
    assert_eq!(before.watermark, 2);
    let head = latest(&c, &item.request_id, true)?.unwrap();
    assert_eq!((head.usage_revision, head.latest_revision()), (4, 5));
    let current = load_runtime(&dir.0, &c)?;
    assert_eq!(current.storage.requests, 1);
    assert_eq!(current.health(5000, false).unwrap().revisions_last24h, 2);
    let mut cursor = Cursor::default();
    let mut pins = Pins::default();
    assert_eq!(
        maintenance::page(&mut c, &pins, &mut cursor, 10000)?.archived,
        0
    );
    pins.starts.insert("opaque".into(), 4000);
    assert_eq!(
        maintenance::page(&mut c, &pins, &mut cursor, 10000)?.archived,
        0
    );
    pins.starts.insert("opaque".into(), 6000);
    let report = maintenance::page(&mut c, &pins, &mut cursor, 10000)?;
    assert_eq!(report.archived, 2);
    assert!(report.saved_bytes > 0);
    validate_payload_digests(&c)?;
    assert_eq!(
        serde_json::to_value(&before)?,
        serde_json::to_value(load(&c)?)?
    );
    recover_pending(&mut c)?;
    reconcile_usage(&mut c)?;
    let mut history = load_runtime(&dir.0, &c)?;
    assert_eq!(history.online_count(), 0);
    assert_eq!(history.storage.archived, 2);
    assert!(history.recovery_required.is_empty());
    let query = |h: &QuotaUsageLedger, w| h.query(&window(), "share", "u@example.com", w).unwrap();
    assert_eq!(query(&history, 1), (0, 1));
    assert_eq!(query(&history, 2), (100, 1));
    let mut count = 0;
    history
        .visit_window(&window(), &mut |e| {
            assert_eq!(e.latest_revision(), 5);
            count += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(count, 1);
    // A metadata-only observation can advance while the payload is cold.
    item.usage_revision = 6;
    save(&c, &item)?;
    assert_eq!(
        latest(&c, &item.request_id, true)?
            .unwrap()
            .latest_revision(),
        6
    );
    assert_eq!(load(&c)?.watermark, 2);
    item.total_tokens = Some(80);
    assert!(save(&c, &item).is_err());
    item.usage_revision = 7;
    save(&c, &item)?;
    let next = load_runtime(&dir.0, &c)?;
    assert_eq!(next.watermark, 3);
    assert_eq!(next.online_count(), 1);
    assert_eq!(next.storage.requests, 1);
    history.watermark = next.watermark;
    assert_eq!(query(&history, 3), (80, 1)); // incremental advance over an archived predecessor
    assert_eq!(query(&next, 3), (80, 1));
    assert_eq!(query(&next, 2), (100, 1));
    validate_payload_digests(&c)?;
    let exported = load(&c)?;
    let clone = Fixture::new()?;
    let restored = clone.database()?;
    let tx = restored.unchecked_transaction()?;
    merge(&tx, &exported)?;
    tx.commit()?;
    assert_eq!(
        serde_json::to_value(load(&restored)?)?,
        serde_json::to_value(&exported)?
    );
    Ok(())
}

#[test]
fn pending_recovery_and_corrupt_archives_fail_closed() -> anyhow::Result<()> {
    let dir = Fixture::new()?;
    let mut c = dir.database()?;
    let mut item = log();
    item.usage_state = UsageState::Pending;
    save(&c, &item)?;
    let mut cursor = Cursor::default();
    let mut sweep = |c: &mut Connection| maintenance::page(c, &closed(), &mut cursor, 10000);
    assert_eq!(sweep(&mut c)?.archived, 0);
    item.usage_revision += 1;
    item.usage_state = UsageState::Interrupted;
    item.failure_kind = Some("server_restarted".into());
    save(&c, &item)?;
    assert_eq!(sweep(&mut c)?.archived, 0);
    item.usage_revision += 1;
    item.usage_state = UsageState::Observed;
    item.failure_kind = None;
    save(&c, &item)?;
    assert_eq!(sweep(&mut c)?.archived, 3);
    assert_eq!(sweep(&mut c)?.archived, 0);
    validate(&c)?;
    for sql in [
        "UPDATE quota_archive_blocks SET data=x'00'",
        "UPDATE quota_archive_blocks SET members=1",
        "UPDATE quota_usage_entries SET through_revision=12 WHERE watermark=3",
        "UPDATE quota_storage SET archived=0",
        "UPDATE quota_usage_entries SET payload_json='null' WHERE watermark=2",
    ] {
        let tx = c.transaction()?;
        tx.execute(sql, [])?;
        assert!(validate(&tx).is_err(), "undetected {sql}");
    }
    Ok(())
}

#[test]
fn v13_upgrade_counts_existing_records_once_and_retains_original_payloads() -> anyhow::Result<()> {
    let dir = Fixture::new()?;
    let c = dir.database()?;
    save(&c, &log())?;
    let stats = storage(&c)?;
    schema::remove_quota_archive_for_legacy_fixture(&c);
    validate_payload_digests(&c)?;
    let original = load(&c)?;
    schema::migrate_to_current(&c)?;
    schema::migrate_to_current(&c)?;
    assert_eq!(storage(&c)?, stats);
    assert_eq!(
        serde_json::to_value(load(&c)?)?,
        serde_json::to_value(original)?
    );
    c.execute(
        "UPDATE schema_migrations SET checksum='bad' WHERE version=14",
        [],
    )?;
    assert!(schema::migrate_to_current(&c).is_err());
    Ok(())
}

// Opt-in because this creates a multi-GiB synthetic ledger. No live Usage,
// credentials, or production paths are consumed.
#[test]
#[ignore = "capacity exercise with five million exact revisions"]
fn quota_capacity_five_million() -> anyhow::Result<()> {
    const N: u64 = 5_000_000;
    let dir = Fixture::new()?;
    let mut c = dir.database()?;
    schema::remove_quota_archive_for_legacy_fixture(&c);
    let start = Instant::now();
    let mut e = QuotaUsageEntry {
        request_id: String::new(),
        parent_request_id: None,
        share_id: "share".into(),
        user_email: "u@example.com".into(),
        attribution: log().quota_attribution.unwrap(),
        usage_revision: 1,
        through_revision: None,
        watermark: 1,
        tokens: 0,
        count_request: true,
        pending: true,
    };
    for page in (0..N).step_by(10000) {
        let tx = c.transaction()?;
        {
            let mut write=tx.prepare("INSERT INTO quota_usage_entries VALUES(?1,?2,?3,'opaque',1,'weekly','share','u@example.com',?4,?5,?6)")?;
            for n in page..page + 10000 {
                e.request_id = format!("sample-{:012}", n / 2);
                e.usage_revision = n % 2 + 1;
                e.watermark = n + 1;
                e.attribution.started_at_ms = (n / 2) as i64;
                e.pending = n % 2 == 0;
                e.tokens = if e.pending { 0 } else { 100 };
                let raw = serde_json::to_string(&e)?;
                write.execute(params![
                    e.request_id,
                    e.usage_revision,
                    e.watermark,
                    e.attribution.started_at_ms,
                    raw,
                    sha256_hex(raw.as_bytes())
                ])?;
            }
        }
        tx.commit()?;
    }
    let mut ledger = metadata(&c)?;
    ledger.watermark = N;
    let tx = c.transaction()?;
    save_metadata(&tx, &ledger)?;
    tx.commit()?;
    eprintln!("populated in {:?}", start.elapsed());
    let start = Instant::now();
    schema::migrate_to_current(&c)?;
    eprintln!("migrated in {:?}", start.elapsed());
    let start = Instant::now();
    validate(&c)?;
    eprintln!(
        "validated in {:?}, stats {:?}",
        start.elapsed(),
        storage(&c)?
    );
    let h = load_runtime(&dir.0, &c)?;
    assert_eq!(h.online_count(), N);
    assert_eq!(h.storage.requests, N / 2);
    let limits = crate::domain::usage::quota_ledger::capacity::Limits {
        revisions: N,
        bytes: 4096 << 20,
    };
    assert!(h.storage.health(N, 0, false, limits).capacity_limited);
    let start = Instant::now();
    let mut cycle = window();
    cycle.starts_at_ms = (N / 2 - 1000) as i64;
    cycle.ends_at_ms = Some((N / 2) as i64);
    assert_eq!(
        h.query(&cycle, "share", "u@example.com", N),
        Ok((100000, 1000))
    );
    eprintln!("first window in {:?}", start.elapsed());
    let start = Instant::now();
    for _ in 0..1000 {
        assert_eq!(
            h.query(&cycle, "share", "u@example.com", N),
            Ok((100000, 1000))
        );
    }
    eprintln!("1000 cached reads in {:?}", start.elapsed());
    let start = Instant::now();
    let report = maintenance::page(&mut c, &closed(), &mut Cursor::default(), 1000)?;
    assert!(report.archived > 0);
    let current = load_runtime(&dir.0, &c)?;
    assert!(!current.storage.health(N, 0, false, limits).capacity_limited);
    assert_eq!(current.watermark, N);
    eprintln!("archived {} in {:?}", report.archived, start.elapsed());
    let start = Instant::now();
    let mut late = log();
    late.request_id = "sample-000000000000".into();
    late.started_at_ms = 0;
    late.created_at_ms = 0;
    late.quota_attribution.as_mut().unwrap().started_at_ms = 0;
    late.usage_revision = 3;
    late.total_tokens = Some(75);
    save(&c, &late)?;
    assert_eq!(metadata(&c)?.watermark, N + 1);
    eprintln!("late settlement in {:?}", start.elapsed());
    Ok(())
}

#[test]
fn aliases_cannot_rollback_or_cover_missing_revisions() -> anyhow::Result<()> {
    let dir = Fixture::new()?;
    let c = dir.database()?;
    let mut item = log();
    item.usage_revision = 1;
    save(&c, &item)?;
    let earlier = load(&c)?;
    item.usage_revision = 2;
    {
        let tx = c.unchecked_transaction()?;
        upsert_log(&tx, &item)?;
        assert_eq!(
            latest(&tx, &item.request_id, true)?
                .unwrap()
                .latest_revision(),
            2
        );
    }
    assert_eq!(
        latest(&c, &item.request_id, true)?
            .unwrap()
            .latest_revision(),
        1
    );
    save(&c, &item)?;
    {
        let tx = c.unchecked_transaction()?;
        assert!(merge(&tx, &earlier).is_err());
    }
    let mut conflict = item.clone();
    conflict.usage_revision = 1;
    conflict.total_tokens = Some(12);
    assert!(save(&c, &conflict).is_err());
    item.usage_revision = 4;
    save(&c, &item)?;
    let history = load(&c)?;
    assert_eq!(history.watermark, 2);
    assert_eq!(history.storage.hot_bytes, storage(&c)?.hot_bytes);
    Ok(())
}

#[test]
fn quota_archive_waits_for_export_and_rolls_back_an_interrupted_move() -> anyhow::Result<()> {
    let dir = Fixture::new()?;
    let mut c = dir.database()?;
    let mut item = log();
    item.data_source = Some("router_share".into());
    item.router_export_sequence = 1;
    save(&c, &item)?;
    let sweep = |c: &mut Connection| maintenance::page(c, &closed(), &mut Cursor::default(), 10000);
    assert_eq!(sweep(&mut c)?.archived, 0);
    item.acknowledge_router_revision(5_000);
    save(&c, &item)?;
    c.execute_batch(
        "CREATE TRIGGER fail_quota_move BEFORE UPDATE OF archived ON quota_storage
        BEGIN SELECT RAISE(ABORT,'interrupted'); END;",
    )?;
    assert!(sweep(&mut c).is_err());
    assert_eq!(storage(&c)?.archived, 0);
    validate_payload_digests(&c)?;
    c.execute_batch("DROP TRIGGER fail_quota_move;")?;
    assert_eq!(sweep(&mut c)?.archived, 1);
    validate_payload_digests(&c)?;
    Ok(())
}

#[test]
fn committed_backup_preserves_cold_baselines_and_progress() -> anyhow::Result<()> {
    let dir = Fixture::new()?;
    let accounts = AccountStore::default();
    accounts.save(&dir.0)?;
    refresh_shadow(
        &dir.0,
        ShadowImportInput {
            providers: &ProviderStore::default(),
            accounts: &accounts,
            shares: &ShareStore::default(),
            usage: &UsageStore::default(),
        },
    )?;
    activate_authority(&dir.0)?;
    let mut c = open_unpooled(&database_path(&dir.0), false)?;
    let mut ledger = QuotaUsageLedger::default();
    ledger.begin_collection("opaque", 0);
    let tx = c.transaction()?;
    save_metadata(&tx, &ledger)?;
    tx.commit()?;
    let mut item = log();
    for (revision, tokens) in [(1, 5), (2, 10), (3, 10)] {
        item.usage_revision = revision;
        item.total_tokens = Some(tokens);
        save(&c, &item)?;
    }
    assert_eq!(
        maintenance::page(&mut c, &closed(), &mut Cursor::default(), 10000)?.archived,
        2
    );
    drop(c);
    let stage = Fixture::new()?;
    online_backup(&dir.0, &database_path(&stage.0))?;
    fs::copy(marker_path(&dir.0), marker_path(&stage.0))?;
    let key = crate::domain::accounts::store::accounts_key_path(&dir.0);
    if key.exists() {
        fs::copy(
            key,
            crate::domain::accounts::store::accounts_key_path(&stage.0),
        )?;
    }
    validate_backup_pair(&stage.0)?;
    let store = super::super::load_runtime(&stage.0)?;
    let ledger = store.usage.quota_ledger;
    assert_eq!(ledger.storage.archived, 2);
    assert_eq!(
        ledger.query(&window(), "share", "u@example.com", 1),
        Ok((5, 1))
    );
    assert_eq!(
        ledger.query(&window(), "share", "u@example.com", 2),
        Ok((10, 1))
    );
    let reopened = open_unpooled(&database_path(&stage.0), true)?;
    assert_eq!(
        latest(&reopened, &item.request_id, true)?
            .unwrap()
            .latest_revision(),
        3
    );
    Ok(())
}
