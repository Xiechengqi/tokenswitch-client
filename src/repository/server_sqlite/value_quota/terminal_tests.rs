// Exercise the same bounded page used by the heartbeat inside existing fixtures.
fn compact_in_tx(tx: &Transaction<'_>, cutoff: i64, now: i64) -> anyhow::Result<usize> {
    let mut count = 0;
    for status in ["observed", "conservative"] {
        count += retention::Work::Revisions { now }
            .page(tx, status, cutoff, usize::MAX)?
            .0;
    }
    Ok(count)
}

fn stored_tariff(conn: &Connection, request: &str) -> rusqlite::Result<String> {
    conn.query_row(
        "SELECT frozen_tariff_json FROM value_quota_attempts WHERE request_id=?1",
        [request],
        |r| r.get(0),
    )
}

fn final_text(
    tx: &Transaction<'_>,
    scope: &Scope,
    request: &str,
    revision: u64,
    input: u64,
) -> anyhow::Result<()> {
    let observation = Observation {
        request_id: request,
        attempt_id: "1",
        scope,
        usage_revision: revision,
        effective_model: "model",
        effective_tier: "standard",
        reported_model: None,
        observed_tier: None,
        tokens: Some(ValueTokens {
            fresh_input: input,
            ..Default::default()
        }),
        resources: None,
        outcome: ObservedOutcome::Final,
        synthetic: false,
    };
    assert!(settle_in_tx(tx, &observation)?);
    assert!(!settle_in_tx(tx, &observation)?);
    Ok(())
}

#[test]
fn shared_tariffs_skip_bad_and_ineligible_rows_and_resume_by_bytes() -> anyhow::Result<()> {
    let (mut conn, scope, w, quota, revision) = setup();
    let tx = conn.transaction()?;
    for id in [
        "bad-hash",
        "bad-json",
        "due",
        "risk",
        "valid",
        "valid-two",
        "recent",
        "pending",
    ] {
        let start = if id == "recent" { 2 } else { 1 };
        admit_in_tx(
            &tx,
            &retention_admission(&scope, &w, &quota, &revision, id, start),
        )?;
        if id != "pending" {
            final_text(&tx, &scope, id, 1, 5)?;
        }
    }
    let original = stored_tariff(&tx, "valid")?;
    assert!(original.len() > 200);
    tx.execute_batch("UPDATE value_quota_attempts SET frozen_tariff_json=frozen_tariff_json||' ' WHERE request_id='bad-hash';
        UPDATE value_quota_attempts SET frozen_tariff_json=json_object('other',hex(zeroblob(150))) WHERE request_id='bad-json';
        UPDATE value_quota_attempts SET evidence_due_ms=0 WHERE request_id='due';
        UPDATE value_quota_attempts SET pending_risk_picos='1' WHERE request_id='risk';")?;
    let before = read_attempt_row(&tx, "valid", "1")?;
    tx.commit()?;
    let mut changed = 0;
    for _ in 0..10 {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let (rewritten, more) = retention::Work::Tariffs.page(&tx, "observed", 2, 1)?;
        assert!(rewritten <= 1);
        changed += rewritten;
        tx.commit()?;
        if !more {
            break;
        }
    }
    assert_eq!(changed, 2);
    assert_eq!(retention::share_tariffs(&mut conn, 2 * DAY_MS + 2)?, 0);
    assert_eq!(before, read_attempt_row(&conn, "valid", "1")?);
    assert_eq!(stored_tariff(&conn, "bad-hash")?, format!("{original} "));
    assert!(stored_tariff(&conn, "bad-json")?.contains("other"));
    for id in ["due", "risk", "recent", "pending"] {
        assert_eq!(stored_tariff(&conn, id)?, original);
    }
    let hash = sha256_hex(original.as_bytes());
    let reference = serde_json::json!({"tariffSha256":hash}).to_string();
    assert_eq!(stored_tariff(&conn, "valid")?, reference);
    assert_eq!(stored_tariff(&conn, "valid-two")?, reference);
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM meta WHERE key GLOB 'value_frozen_tariff:*'",
            [],
            |r| r.get::<_, u32>(0)
        )?,
        1
    );
    Ok(())
}

#[test]
fn missing_or_damaged_shared_price_is_isolated_and_new_usage_still_settles() -> anyhow::Result<()> {
    let (mut conn, scope, w, quota, revision) = setup();
    let tx = conn.transaction()?;
    admit_in_tx(
        &tx,
        &retention_admission(&scope, &w, &quota, &revision, "old", 1),
    )?;
    final_text(&tx, &scope, "old", 1, 8)?;
    tx.commit()?;
    assert_eq!(retention::share_tariffs(&mut conn, 3 * DAY_MS)?, 1);
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE meta SET value=value||' ' WHERE key GLOB 'value_frozen_tariff:*'",
        [],
    )?;
    assert_eq!(
        read_attempt_row(&tx, "old", "1").unwrap_err().to_string(),
        "VALUE_QUOTA_FROZEN_TARIFF_CORRUPT"
    );
    tx.execute(
        "DELETE FROM meta WHERE key GLOB 'value_frozen_tariff:*'",
        [],
    )?;
    assert_eq!(
        read_attempt_row(&tx, "old", "1").unwrap_err().to_string(),
        "VALUE_QUOTA_FROZEN_TARIFF_MISSING"
    );
    let mut late = unpriced_log(&scope, "old", "model", Some((99, 1)));
    late.usage_revision = 3;
    settle_usage_log_isolated(&tx, &late)?;
    assert_eq!(attempt_state(&tx, "old").0, "8000000");
    admit_in_tx(
        &tx,
        &retention_admission(&scope, &w, &quota, &revision, "fresh", 2),
    )?;
    assert!(stored_tariff(&tx, "fresh")?.len() > 200);
    final_text(&tx, &scope, "fresh", 1, 2)?;
    assert_eq!(attempt_state(&tx, "fresh").0, "2000000");
    Ok(())
}

#[test]
fn terminal_cleanup_preserves_late_increases_and_decreases() -> anyhow::Result<()> {
    let run = |compact: bool| -> anyhow::Result<Vec<QuotaStatus>> {
        let (mut conn, scope, w, quota, revision) = setup();
        let tx = conn.transaction()?;
        admit_in_tx(
            &tx,
            &retention_admission(&scope, &w, &quota, &revision, "late", 1),
        )?;
        final_text(&tx, &scope, "late", 1, 2)?;
        final_text(&tx, &scope, "late", 2, 7)?;
        let full = stored_tariff(&tx, "late")?;
        if compact {
            assert_eq!(compact_in_tx(&tx, DAY_MS, 8 * DAY_MS)?, 1);
        }
        tx.commit()?;
        let mut statuses = vec![status_in_tx(&conn, &scope, &w)?];
        for (revision, input) in [(3, 15), (4, 1)] {
            if compact {
                assert_eq!(retention::share_tariffs(&mut conn, 8 * DAY_MS)?, 1);
            }
            let tx = conn.transaction()?;
            final_text(&tx, &scope, "late", revision, input)?;
            assert_eq!(stored_tariff(&tx, "late")?, full);
            assert_eq!(
                tx.query_row("SELECT count(*) FROM value_quota_revisions", [], |r| r
                    .get::<_, u64>(0))?,
                if compact { 1 } else { revision }
            );
            statuses.push(status_in_tx(&tx, &scope, &w)?);
            tx.commit()?;
        }
        Ok(statuses)
    };
    let statuses = run(true)?;
    assert_eq!(statuses, run(false)?);
    assert_eq!(
        statuses
            .iter()
            .map(|s| s.used_picos.as_str())
            .collect::<Vec<_>>(),
        ["7000000", "15000000", "1000000"]
    );
    Ok(())
}

#[test]
fn revision_cleanup_skips_bad_checkpoints_and_keeps_advancing() -> anyhow::Result<()> {
    let (mut conn, scope, _, quota, revision) = setup();
    let w = evidence_window();
    let tx = conn.transaction()?;
    for (day, id) in ["bad", "empty", "good", "later"].into_iter().enumerate() {
        let at = day as i64 * DAY_MS + 1;
        admit_in_tx(
            &tx,
            &retention_admission(&scope, &w, &quota, &revision, id, at),
        )?;
        final_text(&tx, &scope, id, 1, 2)?;
        final_text(&tx, &scope, id, 2, 7)?;
    }
    tx.execute(
        "UPDATE value_quota_checkpoints SET payload_sha256='bad' WHERE day_start_ms=0",
        [],
    )?;
    write_checkpoint(&tx, &scope.key()?, DAY_MS, &Checkpoint::empty())?;
    let now = 11 * DAY_MS;
    let work = retention::Work::Revisions { now };
    for (cutoff, expected) in [(3 * DAY_MS, 1), (4 * DAY_MS, 1), (4 * DAY_MS, 0)] {
        let mut changed = 0;
        for page in 0..4 {
            let (count, more) = work.page(&tx, "observed", cutoff, usize::MAX)?;
            changed += count;
            if !more {
                break;
            }
            assert!(page < 3, "revision cursor stalled");
        }
        assert_eq!(changed, expected);
    }
    let mut revisions = tx.prepare(
        "SELECT usage_revision FROM value_quota_revisions WHERE request_id=?1 ORDER BY usage_revision",
    )?;
    for id in ["bad", "empty", "good", "later"] {
        let kept = matches!(id, "bad" | "empty");
        let rows = revisions
            .query_map([id], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        assert_eq!(rows, if kept { vec![1, 2] } else { vec![2] });
        assert_eq!(
            read_attempt_row(&tx, id, "1")?.unwrap().10,
            (!kept).then_some(now)
        );
    }
    Ok(())
}

#[test]
fn unresolved_evidence_keeps_the_repair_window() -> anyhow::Result<()> {
    let (mut conn, scope, w, quota, revision) = setup();
    let tx = conn.transaction()?;
    admit_in_tx(
        &tx,
        &retention_admission(&scope, &w, &quota, &revision, "waiting", 1),
    )?;
    settle_outcome_in_tx(&tx, "waiting", "1", AttemptOutcome::ReleaseHold, true)?;
    for now in [8 * DAY_MS, 30 * DAY_MS] {
        assert_eq!(compact_in_tx(&tx, now - 7 * DAY_MS, now)?, 0);
        assert!(read_attempt_row(&tx, "waiting", "1")?.unwrap().10.is_none());
    }
    assert_eq!(compact_in_tx(&tx, 24 * DAY_MS, 31 * DAY_MS)?, 1);
    Ok(())
}

#[test]
fn repricing_uses_the_exact_same_original_and_writes_the_new_price_inline() -> anyhow::Result<()> {
    let run = |share: bool| -> anyhow::Result<AttemptStateRow> {
        let (mut conn, scope, _, quota, revision) = setup();
        let w = evidence_window();
        let tx = conn.transaction()?;
        set_active(&tx, &scope, &revision);
        let a = unpriced_admission(&scope, &w, &quota, &revision, "open", "late-model");
        unpriced_attempt(
            &tx,
            &a,
            Some(unpriced_log(&scope, "open", "late-model", Some((100, 50)))),
        );
        let short = stored_tariff(&tx, "open")?;
        tx.commit()?;
        assert_eq!(retention::share_tariffs(&mut conn, 3 * DAY_MS)?, 0);
        // A legacy long marker with non-canonical whitespace must round-trip byte-for-byte.
        let raw = format!("{short}{}", " ".repeat(201));
        conn.execute(
            "UPDATE value_quota_attempts SET frozen_tariff_json=?1",
            [&raw],
        )?;
        conn.execute(
            "UPDATE meta SET value=json_set(value,'$.frozenTariffSha256',?1) WHERE key=?2",
            params![sha256_hex(raw.as_bytes()), attempt_meta_key("open", "1")?],
        )?;
        if share {
            assert_eq!(retention::share_tariffs(&mut conn, 3 * DAY_MS)?, 1);
        }
        assert_eq!(read_attempt_row(&conn, "open", "1")?.unwrap().3, raw);
        let tx = conn.transaction()?;
        let new = activate_covering_tariff(&tx, &scope, &revision);
        let snapshot = cached_snapshot(&tx, &scope.router_url, &scope.installation_id, &new)?;
        assert!(reprice::reprice_row_in_tx(
            &tx, "open", "1", &new, &snapshot
        )?);
        let row = read_attempt_row(&tx, "open", "1")?.unwrap();
        assert_eq!(row.3, stored_tariff(&tx, "open")?);
        assert_eq!(row.5, "150000000");
        Ok(row)
    };
    assert_eq!(run(true)?, run(false)?);
    Ok(())
}

#[test]
#[ignore = "offline measurement with 200,000 attempts and 1,000,000 revisions"]
fn value_quota_terminal_storage_200000() -> anyhow::Result<()> {
    let (fixture, scope, _, _, revision) = setup();
    let snapshot = cached_snapshot(
        &fixture,
        &scope.router_url,
        &scope.installation_id,
        &revision,
    )?;
    let model = serde_json::to_string(snapshot.model("model")?)?;
    let dir = super::super::tests::temp_dir("terminal-capacity");
    let mut conn = open_database(&database_path(&dir), false)?;
    schema::initialize_schema(&conn)?;
    conn.execute_batch("PRAGMA journal_mode=WAL;")?;
    let key = scope.key()?;
    // Exercise both single-cell leaves and overflow pages with repeated
    // prices. Seed in batches so the fixture itself has a bounded WAL.
    const ROWS: i64 = 200_000;
    for start in (0..ROWS).step_by(1000) {
        let price = format!(
            "{model:<width$}",
            width = if start % 2000 == 0 { 3100 } else { 3850 }
        );
        let meta = serde_json::to_string(&AttemptMeta {
            frozen_tariff_sha256: Some(sha256_hex(price.as_bytes())),
            reserved_picos: "0".into(),
            ..Default::default()
        })?;
        let tx = conn.transaction()?;
        tx.execute("WITH RECURSIVE n(i) AS (VALUES(?1+1) UNION ALL SELECT i+1 FROM n WHERE i<?1+1000)
            INSERT INTO value_quota_attempts(request_id,attempt_id,scope,policy_epoch,window_id,started_at_ms,
              pricing_revision,effective_model,effective_tier,frozen_tariff_json,usage_revision,usage_picos,
              pending_risk_picos,metering_status,observation_sha256,watermark)
            SELECT printf('request-%032d',i),'1',?2,'epoch','day:0',i,?3,'model','standard',?4,5,'5',
              '0','observed',printf('%064x',i*5),i*5 FROM n",params![start,key,revision,price])?;
        tx.execute(
            "INSERT INTO meta SELECT 'value_attempt:'||json_array(request_id,attempt_id),?2
            FROM value_quota_attempts WHERE rowid BETWEEN ?1+1 AND ?1+1000",
            params![start, meta],
        )?;
        tx.execute("WITH revisions(v) AS (VALUES(1),(2),(3),(4),(5))
            INSERT INTO value_quota_revisions(request_id,attempt_id,usage_revision,observation_sha256,
              observation_json,usage_picos,metering_status,watermark)
            SELECT a.request_id,'1',v,printf('%064x',a.watermark-5+v),
              json_object('outcome','final','usageRevision',v,'detail',hex(zeroblob(224))),
              CAST(v AS TEXT),'observed',a.watermark-5+v
            FROM value_quota_attempts a CROSS JOIN revisions WHERE a.rowid BETWEEN ?1+1 AND ?1+1000", [start])?;
        tx.commit()?;
    }
    let tx = conn.transaction()?;
    write_checkpoint(
        &tx,
        &key,
        0,
        &Checkpoint {
            amount: (ROWS * 5).to_string(),
            risk: "0".into(),
            states: BTreeMap::from([("observed".into(), ROWS as u64)]),
            revisions: BTreeMap::from([(revision, ROWS as u64)]),
            watermark: (ROWS * 5) as u64,
        },
    )?;
    tx.execute(
        "UPDATE meta SET value=?1 WHERE key='value_quota_watermark_v1'",
        [(ROWS * 5).to_string()],
    )?;
    tx.commit()?;
    let pages = |db: &Connection, phase: &str| -> anyhow::Result<u64> {
        let mut total = 0;
        for table in ["value_quota_attempts", "value_quota_revisions"] {
            let count: u64 =
                db.query_row("SELECT count(*) FROM dbstat WHERE name=?1", [table], |r| {
                    r.get(0)
                })?;
            eprintln!("{phase} {table} {count} pages");
            total += count;
        }
        let free: u64 = db.query_row("PRAGMA freelist_count", [], |r| r.get(0))?;
        eprintln!("{phase} freelist {free} pages");
        Ok(total)
    };
    let before = pages(&conn, "before")?;
    let budget = crate::infra::resources::history_cache_bytes();
    for (name, work) in [
        ("revisions", retention::Work::Revisions { now: 8 * DAY_MS }),
        ("tariffs", retention::Work::Tariffs),
    ] {
        let mut total = 0;
        for page in 1.. {
            let began = Instant::now();
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let (count, more) = work.page(&tx, "observed", DAY_MS, budget)?;
            tx.commit()?;
            eprintln!(
                "{name} page {page} rows {count} elapsed {:?}",
                began.elapsed()
            );
            total += count;
            if !more {
                break;
            }
        }
        assert_eq!(total, ROWS as usize);
    }
    let after = pages(&conn, "after")?;
    assert!(after < before);
    for table in ["value_quota_attempts", "value_quota_revisions"] {
        assert_eq!(
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, i64>(0))?,
            ROWS
        );
    }
    drop(conn);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}
