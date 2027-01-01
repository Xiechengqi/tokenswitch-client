// Use a real file so the verifier sees the same identity across connections.
const TEST_HOUR: i64 = 3_600_000;

fn hour_ledger(run: impl FnOnce(&mut Connection, &Scope, &Window, &ValueQuota, &str)) {
    let (source, scope, w, mut quota, revision) = setup();
    let dir = super::super::tests::temp_dir("account-hours");
    let path = database_path(&dir);
    source
        .backup(rusqlite::DatabaseName::Main, &path, None)
        .unwrap();
    let mut db = Connection::open(path).unwrap();
    quota.limit_usd_micros = "100000000".into();
    run(
        &mut db,
        &scope,
        &reservation_window(w, true),
        &quota,
        &revision,
    );
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}

fn hour_attempt<'a>(
    scope: &'a Scope,
    window: &'a Window,
    quota: &'a ValueQuota,
    rev: &'a str,
    id: &'a str,
    at: i64,
) -> Admission<'a> {
    let mut a = retention_admission(scope, window, quota, rev, id, at);
    a.attribution = conversion_admission(scope, window, quota, rev, id).attribution;
    a.attribution.as_mut().unwrap().started_at_ms = at;
    a
}

fn hour_observe(
    tx: &Transaction<'_>,
    a: &Admission<'_>,
    rev: u64,
    tokens: u64,
    outcome: ObservedOutcome,
) {
    assert!(settle_in_tx(
        tx,
        &Observation {
            scope: a.scope,
            request_id: a.request_id,
            attempt_id: a.attempt_id,
            usage_revision: rev,
            effective_model: a.effective_model,
            effective_tier: "standard",
            reported_model: None,
            observed_tier: None,
            resources: None,
            synthetic: false,
            tokens: Some(ValueTokens {
                fresh_input: tokens,
                ..Default::default()
            }),
            outcome,
        }
    )
    .unwrap());
}

fn hour_projection(db: &Connection, scope: &Scope, w: &Window) -> UnpricedSummary {
    let mut missing = UnpricedSummary::default();
    fenced_status(db, scope, w, false, Some(&mut missing)).unwrap();
    missing
}

fn check_hour_status(db: &Connection, scope: &Scope, w: &Window) {
    let raw = evidence::account_aggregate(db, scope, w).unwrap();
    assert_eq!(account_hours::aggregate(db, scope, w, None).unwrap(), raw);
    let expected = QuotaStatus {
        observed_picos: raw.amount.clone(),
        manual_offset_picos: "0".into(),
        used_picos: raw.amount.clone(),
        pending_risk_picos: raw.risk.clone(),
        metering_status: if raw.states.contains_key("gap") {
            "blocked"
        } else {
            raw.metering()
        }
        .into(),
        usage_watermark: raw.watermark,
        usage_pricing_revisions_digest: sha256_hex(
            &serde_json::to_vec(&raw.revisions.keys().collect::<Vec<_>>()).unwrap(),
        ),
    };
    assert_eq!(status_in_tx(db, scope, w).unwrap(), expected);
}

#[test]
fn account_hours_seeded_actions_match_scan_after_each_change() {
    use rand::{Rng, SeedableRng};
    for seed in [34, 123, 20270101] {
        hour_ledger(|db, scope, w, quota, rev| {
            let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
            let mut other = w.clone();
            other.id = "other-account".into();
            other.account.as_mut().unwrap().source_epoch += 1;
            let next = Window {
                id: "next".into(),
                starts_at_ms: DAY_MS,
                ends_at_ms: None,
                ..w.clone()
            };
            let windows = [w, &other, &next];
            let tx = db.transaction().unwrap();
            tx.execute(
                "INSERT INTO value_quota_gaps VALUES(?1,'gap',?2,'legacy',99999)",
                params![scope.key().unwrap(), TEST_HOUR],
            )
            .unwrap();
            rebuild_checkpoints_in_tx(&tx, &scope.key().unwrap()).unwrap();
            let check = || {
                for window in windows {
                    check_hour_status(&tx, scope, window);
                }
            };
            check();
            for step in 0..32 {
                let window = windows[rng.gen_range(0..3)];
                let at = window.starts_at_ms + rng.gen_range(0..DAY_MS);
                let id = if step == 0 {
                    "gap".to_owned()
                } else {
                    format!("attempt-{step}")
                };
                let a = hour_attempt(scope, window, quota, rev, &id, at);
                if step % 5 == 1 {
                    // Pre-fact monetary row. The late admission moves it out of unknown.
                    admit_in_tx(&tx, &a).unwrap();
                    check();
                }
                evidence::record_admission(&tx, &a, true).unwrap();
                check();
                admit_in_tx(&tx, &a).unwrap();
                check();
                if rng.gen_bool(0.75) {
                    hour_observe(&tx, &a, 1, rng.gen_range(1..9), ObservedOutcome::InProgress);
                    check();
                }
                let terminal = if rng.gen_bool(0.5) {
                    ObservedOutcome::Final
                } else {
                    ObservedOutcome::FinalConservative
                };
                hour_observe(&tx, &a, 2, rng.gen_range(10..50), terminal);
                check();
                hour_observe(&tx, &a, 3, rng.gen_range(1..50), ObservedOutcome::Final);
                check();
            }
        });
    }
}

#[test]
fn account_hours_conversion_reprice_materialization_and_late_attribution() {
    hour_ledger(|db, scope, w, quota, rev| {
        let tx = db.transaction().unwrap();
        let check = || {
            assert_eq!(
                account_hours::aggregate(&tx, scope, w, None).unwrap(),
                evidence::account_aggregate(&tx, scope, w).unwrap()
            )
        };
        let a = conversion_admission(scope, w, quota, rev, "convert");
        evidence::record_admission(&tx, &a, true).unwrap();
        admit_in_tx(&tx, &a).unwrap();
        check();
        conversion::apply_in_tx(
            &tx,
            &[conversion_change(scope, w, "switch", 0, 0, "usdEquivalent")],
        )
        .unwrap();
        check();
        let calendar = Window {
            account: None,
            ..w.clone()
        };
        let old = conversion_admission(scope, &calendar, quota, rev, "late");
        evidence::record_admission(&tx, &old, true).unwrap();
        admit_in_tx(&tx, &old).unwrap();
        check();
        let mut log = unpriced_log(scope, "late", "model", Some((5, 2)));
        log.quota_attribution = a.attribution.clone();
        log.quota_attribution.as_mut().unwrap().started_at_ms = 2 * TEST_HOUR;
        evidence::capture_log(&tx, &log, None).unwrap();
        check();
        settle_log_in_tx(&tx, &log, false).unwrap();
        check();
        let part = Window {
            starts_at_ms: 2 * TEST_HOUR,
            ends_at_ms: Some(3 * TEST_HOUR),
            ..w.clone()
        };
        assert_eq!(
            account_hours::aggregate(&tx, scope, &part, None)
                .unwrap()
                .amount,
            "7000000"
        );
        let history = Admission {
            request_id: "history",
            ..a.clone()
        };
        evidence::record_admission(&tx, &history, true).unwrap();
        evidence::observe_tokens(
            &tx,
            "history",
            "1",
            ValueTokens {
                fresh_input: 3,
                ..Default::default()
            },
            false,
        )
        .unwrap();
        assert!(evidence::materialize(&tx, scope, "history", "1", rev).unwrap());
        check();
        set_active(&tx, scope, rev);
        let missing = Admission {
            request_id: "missing",
            effective_model: "late-model",
            ..a.clone()
        };
        unpriced_attempt(
            &tx,
            &missing,
            Some(unpriced_log(scope, "missing", "late-model", Some((3, 1)))),
        );
        check();
        let prices_before = hour_projection(&tx, scope, w);
        assert_eq!(prices_before, unpriced_summary_in(&tx, scope, w).unwrap());
        assert_eq!((prices_before.requests, prices_before.tokens), (1, 4));
        assert_eq!(prices_before.models, ["late-model"]);
        let mut revised = unpriced_log(scope, "missing", "late-model", Some((6, 2)));
        revised.usage_revision = 2;
        evidence::capture_log(&tx, &revised, None).unwrap();
        assert_eq!(hour_projection(&tx, scope, w).tokens, 8);
        let new = activate_covering_tariff(&tx, scope, rev);
        let prices = cached_snapshot(&tx, &scope.router_url, &scope.installation_id, &new).unwrap();
        assert!(reprice::reprice_row_in_tx(&tx, "missing", "1", &new, &prices).unwrap());
        assert_eq!(hour_projection(&tx, scope, w), UnpricedSummary::default());
        check();
    });
}

#[test]
fn account_hours_edges_are_half_open_and_never_double_counted() {
    hour_ledger(|db, scope, w, quota, rev| {
        let tx = db.transaction().unwrap();
        let h = TEST_HOUR;
        for at in [0, 1, h - 1, h, h + 1, 2 * h - 1, 2 * h, 3 * h, 4 * h] {
            let id = format!("edge-{at}");
            let a = hour_attempt(scope, w, quota, rev, &id, at);
            reserve(&tx, &a, &id).unwrap();
            hour_observe(&tx, &a, 1, 1, ObservedOutcome::Final);
        }
        for (start, end, floor) in [
            (0, Some(4 * h), 0),
            (1, Some(3 * h + 1), 0),
            (h + 1, Some(2 * h - 1), 0),
            (0, Some(h), h + 1),
            (h - 1, Some(h + 1), 0),
            (0, None, h + 1),
            (h, Some(3 * h), 0),
        ] {
            check_hour_status(
                &tx,
                scope,
                &Window {
                    starts_at_ms: start,
                    ends_at_ms: end,
                    metered_from_ms: floor,
                    ..w.clone()
                },
            );
        }
    });
}

fn hour_rows(db: &Connection) -> Vec<(String, String)> {
    db.prepare("SELECT key,value FROM meta WHERE key GLOB 'value_hour:v1:*' ORDER BY key")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn warm_paid_hour(db: &mut Connection, a: &Admission<'_>) -> Checkpoint {
    let tx = db.transaction().unwrap();
    reserve(&tx, a, a.request_id).unwrap();
    hour_observe(&tx, a, 1, 5, ObservedOutcome::Final);
    tx.commit().unwrap();
    let paid = account_hours::aggregate(db, a.scope, a.window, None).unwrap();
    assert_eq!(paid.amount, "5000000");
    account_hours::take_full_scans(db);
    paid
}

fn assert_warm_hour(db: &Connection, scope: &Scope, w: &Window, expected: &Checkpoint) {
    assert_eq!(
        &account_hours::aggregate(db, scope, w, None).unwrap(),
        expected
    );
    assert_eq!(account_hours::take_full_scans(db), 0);
}

#[test]
fn account_hours_unrelated_rollback_on_same_connection_keeps_trust() {
    hour_ledger(|db, scope, w, quota, rev| {
        let a = hour_attempt(scope, w, quota, rev, "paid", 1);
        let paid = warm_paid_hour(db, &a);
        let tx = db.transaction().unwrap();
        tx.execute("INSERT INTO meta VALUES('unrelated','1')", [])
            .unwrap();
        tx.rollback().unwrap();
        assert_warm_hour(db, scope, w, &paid);
    });
}

#[test]
fn account_hours_refused_admission_rolls_back_expiry_without_rescan() {
    hour_ledger(|db, scope, w, quota, rev| {
        let a = hour_attempt(scope, w, quota, rev, "paid", 1);
        warm_paid_hour(db, &a);
        let tx = db.transaction().unwrap();
        reserve(&tx, &a, "timeout").unwrap();
        assert!(settle_outcome_in_tx(&tx, "timeout", "1", AttemptOutcome::Unknown, true).unwrap());
        tx.execute(
            "UPDATE value_quota_attempts SET evidence_due_ms=1 WHERE request_id='timeout'",
            [],
        )
        .unwrap();
        tx.commit().unwrap();
        let old = evidence::account_aggregate(db, scope, w).unwrap();
        assert_eq!(old.amount, "5000000");
        assert_ne!(old.risk, "0");
        assert_warm_hour(db, scope, w, &old);
        let rows = hour_rows(db);

        // Admission releases the expired hold before checking the reduced limit.
        let mut low = quota.clone();
        low.limit_usd_micros = "1".into();
        let tx = db.transaction().unwrap();
        let err = reserve(&tx, &Admission { quota: &low, ..a }, "refused").unwrap_err();
        assert_eq!(
            err.downcast_ref::<ValueQuotaRejection>().unwrap().kind,
            ValueQuotaRejectionKind::Exhausted
        );
        assert_ne!(hour_rows(&tx), rows);
        tx.rollback().unwrap();
        assert_warm_hour(db, scope, w, &old);
    });
}

#[test]
fn account_hours_unpriced_shadow_savepoint_keeps_other_user_warm() {
    let (dir, scope, w, quota, rev) = legacy_credit_fixture();
    let w = reservation_window(w, true);
    let mut db = open_database(&database_path(&dir), false).unwrap();
    let paid = warm_paid_hour(&mut db, &hour_attempt(&scope, &w, &quota, &rev, "paid", 1));
    let other = Scope {
        email: "token@example.com".into(),
        ..scope.clone()
    };
    let strict = ValueQuota {
        unpriced_usage: UnpricedUsage::Reject,
        ..quota
    };
    let shadow = Admission {
        effective_model: "no-such-model",
        ..conversion_admission(&other, &w, &strict, &rev, "shadow")
    };
    evidence::admit_shadow(&dir, &shadow, true).unwrap();
    assert!(evidence::read_fact(&db, "shadow", "1").unwrap().is_some());
    assert!(read_attempt_row(&db, "shadow", "1").unwrap().is_none());
    assert_warm_hour(&db, &scope, &w, &paid);
    drop(db);
    remove_migrated_test_dir(&dir).unwrap();
}

fn hour_reader(db: &Connection) -> Connection {
    Connection::open_with_flags(db.path().unwrap(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
}

#[test]
fn account_hours_readers_keep_old_and_new_snapshots_warm() {
    hour_ledger(|db, scope, w, quota, rev| {
        db.execute_batch("PRAGMA journal_mode=WAL").unwrap();
        let a = hour_attempt(scope, w, quota, rev, "paid", 1);
        let paid = warm_paid_hour(db, &a);
        let mut reader = hour_reader(db);
        let old = reader.transaction().unwrap();
        assert_warm_hour(&old, scope, w, &paid);
        let tx = db.transaction().unwrap();
        hour_observe(&tx, &a, 2, 13, ObservedOutcome::Final);
        // This second hour was absent in the pinned snapshot.
        let b = hour_attempt(scope, w, quota, rev, "new", TEST_HOUR);
        reserve(&tx, &b, "new").unwrap();
        hour_observe(&tx, &b, 1, 7, ObservedOutcome::Final);
        assert_warm_hour(&old, scope, w, &paid);
        tx.commit().unwrap();
        assert_warm_hour(&old, scope, w, &paid);
        let latest = hour_reader(db);
        let new = evidence::account_aggregate(&latest, scope, w).unwrap();
        assert_eq!(new.amount, "20000000");
        assert_warm_hour(&latest, scope, w, &new);
    });
}

#[test]
fn account_hours_first_admission_verifies_before_settlement() {
    hour_ledger(|db, scope, w, quota, rev| {
        let a = hour_attempt(scope, w, quota, rev, "first", 1);
        let tx = db.transaction().unwrap();
        reserve(&tx, &a, "first").unwrap();
        tx.commit().unwrap();
        // Both the account and the unknown group were checked on admission.
        assert_eq!(account_hours::take_full_scans(db), 2);
        let tx = db.transaction().unwrap();
        hour_observe(&tx, &a, 1, 7, ObservedOutcome::Final);
        let settled = evidence::account_aggregate(&tx, scope, w).unwrap();
        assert_eq!(settled.amount, "7000000");
        assert_warm_hour(&tx, scope, w, &settled);
        tx.commit().unwrap();
        assert_warm_hour(db, scope, w, &settled);
    });
}

#[test]
fn account_hours_old_snapshot_falls_back_after_ninth_change() {
    hour_ledger(|db, scope, w, quota, rev| {
        db.execute_batch("PRAGMA journal_mode=WAL").unwrap();
        let a = hour_attempt(scope, w, quota, rev, "paid", 1);
        let paid = warm_paid_hour(db, &a);
        let mut reader = hour_reader(db);
        let old = reader.transaction().unwrap();
        assert_warm_hour(&old, scope, w, &paid);
        for revision in 2..=10 {
            let tx = db.transaction().unwrap();
            hour_observe(&tx, &a, revision, revision + 5, ObservedOutcome::Final);
            tx.commit().unwrap();
            if revision == 9 {
                assert_warm_hour(&old, scope, w, &paid);
            }
        }
        assert_eq!(
            account_hours::aggregate(&old, scope, w, None).unwrap(),
            paid
        );
        assert_eq!(account_hours::take_full_scans(&old), 1);
        let new = evidence::account_aggregate(db, scope, w).unwrap();
        assert_eq!(new.amount, "15000000");
        assert_warm_hour(db, scope, w, &new);
    });
}

#[test]
fn account_hours_deleted_first_hour_is_not_an_empty_snapshot() {
    hour_ledger(|db, scope, w, quota, rev| {
        let a = hour_attempt(scope, w, quota, rev, "paid", 1);
        let paid = warm_paid_hour(db, &a);
        // Absence was valid before the first admission. Losing the row alone
        // does not roll back the corresponding attempt and fact.
        assert_eq!(
            db.execute("DELETE FROM meta WHERE key GLOB 'value_hour:v1:*'", [])
                .unwrap(),
            1
        );
        assert_eq!(account_hours::aggregate(db, scope, w, None).unwrap(), paid);
        assert_eq!(account_hours::take_full_scans(db), 1);
        assert!(hour_rows(db).is_empty());
        // A shadow write can add a row without an intervening admission check.
        let tx = db.transaction().unwrap();
        let shadow = Admission {
            enforce: false,
            ..a
        };
        reserve(&tx, &shadow, "shadow").unwrap();
        let combined = evidence::account_aggregate(&tx, scope, w).unwrap();
        assert_eq!(combined.amount, paid.amount);
        assert_eq!(
            account_hours::aggregate(&tx, scope, w, None).unwrap(),
            combined
        );
    });
}

#[test]
fn account_hours_changed_transaction_cannot_certify_cold_ranges() {
    hour_ledger(|db, scope, w, quota, rev| {
        let a = hour_attempt(scope, w, quota, rev, "shadow", 1);
        for commit in [false, true] {
            account_hours::forget(db);
            let tx = db.transaction().unwrap();
            reserve(
                &tx,
                &Admission {
                    enforce: false,
                    ..a.clone()
                },
                "shadow",
            )
            .unwrap();
            for _ in 0..2 {
                account_hours::aggregate(&tx, scope, w, None).unwrap();
                assert_eq!(account_hours::take_full_scans(&tx), 2);
            }
            if commit {
                tx.commit().unwrap();
            } else {
                tx.rollback().unwrap();
            }
            let tx = db
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            let exact = evidence::account_aggregate(&tx, scope, w).unwrap();
            assert_eq!(
                account_hours::aggregate(&tx, scope, w, None).unwrap(),
                exact
            );
            assert_eq!(account_hours::take_full_scans(&tx), 2);
            assert_warm_hour(&tx, scope, w, &exact);
            tx.commit().unwrap();
        }
    });
}

#[test]
fn account_hours_damage_uses_evidence_and_repairs_only_in_writer() {
    hour_ledger(|db, scope, w, quota, rev| {
        let a = hour_attempt(scope, w, quota, rev, "paid", 1);
        let tx = db.transaction().unwrap();
        reserve(&tx, &a, "paid").unwrap();
        hour_observe(&tx, &a, 1, 15, ObservedOutcome::Final);
        tx.commit().unwrap();
        let good = hour_rows(db);
        assert_eq!(good.len(), 1);
        let (key, value) = &good[0];
        let extra = format!("{}{:019}", &key[..key.len() - 19], 3 * TEST_HOUR);
        for fault in 0..4 {
            match fault {
                0 => db.execute("UPDATE meta SET value='broken' WHERE key=?1",[key]),
                1 => db.execute("DELETE FROM meta WHERE key=?1",[key]),
                2 => db.execute("INSERT INTO meta VALUES(?1,?2)",params![extra,value]),
                _ => db.execute("UPDATE meta SET value=replace(value,'15000000','999999999999999999') WHERE key=?1",[key]),
            }.unwrap();
            let bad = hour_rows(db);
            assert_ne!(bad, good);
            let mut reader = Connection::open_with_flags(
                db.path().unwrap(),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            check_hour_status(&reader.transaction().unwrap(), scope, w);
            assert_eq!(hour_rows(db), bad);
            let tx = db
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            check_hour_status(&tx, scope, w);
            assert_eq!(hour_rows(&tx), good);
            tx.commit().unwrap();
            let tx = db.transaction().unwrap();
            reserve(&tx, &a, "probe").unwrap();
            tx.rollback().unwrap();
        }
        db.execute_batch(
            "DELETE FROM meta WHERE key GLOB 'value_hour:v1:*';
            CREATE TRIGGER broken_hours BEFORE INSERT ON meta WHEN NEW.key GLOB 'value_hour:v1:*'
            BEGIN SELECT RAISE(ABORT,'derived data unavailable'); END;",
        )
        .unwrap();
        let tx = db.transaction().unwrap();
        reserve(&tx, &a, "unblocked").unwrap();
        check_hour_status(&tx, scope, w);
        tx.commit().unwrap();
        db.execute_batch("DROP TRIGGER broken_hours").unwrap();
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        check_hour_status(&tx, scope, w);
        assert!(!hour_rows(&tx).is_empty());
    });
}

#[test]
fn account_hours_rollback_restart_and_replaced_database_do_not_reuse_trust() {
    hour_ledger(|db, scope, w, quota, rev| {
        let a = hour_attempt(scope, w, quota, rev, "paid", 1);
        let tx = db.transaction().unwrap();
        reserve(&tx, &a, "paid").unwrap();
        hour_observe(&tx, &a, 1, 14, ObservedOutcome::Final);
        tx.commit().unwrap();
        let before = hour_rows(db);
        let tx = db.transaction().unwrap();
        hour_observe(&tx, &a, 2, 35, ObservedOutcome::Final);
        assert_ne!(hour_rows(&tx), before);
        tx.rollback().unwrap();
        assert_eq!(hour_rows(db), before);
        account_hours::forget(db);
        check_hour_status(db, scope, w);
        // A previous binary changed the evidence, but not the valid hourly payload.
        db.execute(
            "UPDATE value_quota_attempts SET usage_picos='13',watermark=77",
            [],
        )
        .unwrap();
        account_hours::forget(db);
        check_hour_status(db, scope, w);
        assert_eq!(hour_rows(db), before);
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        check_hour_status(&tx, scope, w);
        tx.commit().unwrap();
        assert_ne!(hour_rows(db), before);
        let path = std::path::PathBuf::from(db.path().unwrap());
        let restored = path.with_extension("backup");
        db.backup(rusqlite::DatabaseName::Main, &restored, None)
            .unwrap();
        Connection::open(&restored)
            .unwrap()
            .execute(
                "UPDATE value_quota_attempts SET usage_picos='99',pricing_revision='older'",
                [],
            )
            .unwrap();
        *db = Connection::open_in_memory().unwrap();
        std::fs::rename(&restored, &path).unwrap();
        *db = Connection::open(&path).unwrap();
        check_hour_status(db, scope, w);
    });
}

#[test]
fn account_hours_pending_count_matches_fact_first_query() {
    hour_ledger(|db, scope, w, quota, rev| {
        let tx = db.transaction().unwrap();
        let key = scope.key().unwrap();
        let mut other = w.clone();
        other.account.as_mut().unwrap().bucket_id = "another".into();
        let compare = || {
            let old: i64 = tx.query_row("SELECT count(*) FROM quota_metering_facts f JOIN value_quota_attempts a USING(request_id,attempt_id)
                WHERE f.scope=?1 AND f.account_key=?4 AND f.account_started_at_ms>=?2
                AND (?3 IS NULL OR f.account_started_at_ms<?3) AND a.metering_status='pending' AND a.evidence_due_ms IS NULL",
                params![key,w.metered_start_ms(),w.ends_at_ms,w.account_key().unwrap()], |r|r.get(0)).unwrap();
            assert_eq!(reservation::in_flight(&tx, &key, w).unwrap(), old);
        };
        compare();
        for (window, id) in [(&other, "elsewhere"), (w, "one"), (w, "two")] {
            let a = hour_attempt(scope, window, quota, rev, id, 1);
            reserve(&tx, &a, id).unwrap();
            compare();
        }
        tx.execute(
            "UPDATE value_quota_attempts SET evidence_due_ms=100 WHERE request_id='one'",
            [],
        )
        .unwrap();
        compare();
        hour_observe(
            &tx,
            &hour_attempt(scope, w, quota, rev, "two", 1),
            1,
            2,
            ObservedOutcome::Final,
        );
        compare();
    });
}

// Count every VM instruction across the real admission, settlement and projection,
// including prepared statements which are dropped before the next operation.
fn hour_vm_steps(db: &Connection, run: impl FnOnce()) -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let count = Arc::new(AtomicUsize::new(0));
    let counter = count.clone();
    db.progress_handler(
        1,
        Some(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            false
        }),
    );
    run();
    db.progress_handler(0, None::<fn() -> bool>);
    count.load(Ordering::Relaxed)
}

#[test]
fn account_hours_warm_admission_settlement_and_projection_bound_vm_steps() {
    let measure = |n: i64| {
        let mut steps = [0usize; 4];
        hour_ledger(|db, scope, w, quota, rev| {
            let tx = db.transaction().unwrap();
            let key = scope.key().unwrap();
            let account = w.account_key().unwrap();
            // Keep the history in this cycle but outside the unchanged 24h reservation query.
            let at = (now_ms() / TEST_HOUR - 26) * TEST_HOUR;
            tx.execute("WITH RECURSIVE ids(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM ids WHERE i<?1)
                INSERT INTO value_quota_attempts(request_id,attempt_id,scope,policy_epoch,window_id,started_at_ms,pricing_revision,effective_model,effective_tier,frozen_tariff_json,usage_revision,usage_picos,pending_risk_picos,metering_status,watermark,quota_enforced,unpriced_reason)
                SELECT 'old-'||i,'1',?2,'epoch','day:0',?3+i,'old','other-model','standard','{}',1,'0','0','observed',i,1,'model_unpriced' FROM ids",
                params![n,key,at]).unwrap();
            tx.execute("INSERT INTO quota_metering_facts(scope,request_id,attempt_id,started_at_ms,usage_revision,quota_tokens,request_count,fact_json,fact_sha256,account_key)
                SELECT scope,request_id,attempt_id,started_at_ms,1,1,1,'{}','',?1 FROM value_quota_attempts",[&account]).unwrap();
            tx.execute(
                "UPDATE meta SET value=?1 WHERE key='value_quota_watermark_v1'",
                [n.to_string()],
            )
            .unwrap();
            rebuild_checkpoints_in_tx(&tx, &key).unwrap();
            let part = Window {
                starts_at_ms: at - TEST_HOUR + 1,
                ends_at_ms: Some(at + 3 * TEST_HOUR + 1),
                ..w.clone()
            };
            let a = hour_attempt(scope, &part, quota, rev, "new", at + 6000);
            // Commit the repair of these directly inserted legacy rows before warming the range.
            account_hours::aggregate(&tx, scope, &part, None).unwrap();
            tx.commit().unwrap();
            let tx = db.transaction().unwrap();
            check_hour_status(&tx, scope, &part);
            steps[0] = hour_vm_steps(&tx, || {
                reserve(&tx, &a, "new").unwrap();
            });
            steps[1] = hour_vm_steps(&tx, || hour_observe(&tx, &a, 1, 8, ObservedOutcome::Final));
            steps[2] = hour_vm_steps(&tx, || {
                let missing = hour_projection(&tx, scope, &part);
                assert_eq!((missing.requests, missing.tokens), (n as u64, n as u64));
            });
            let mut pending = tx.prepare(reservation::ACCOUNT_IN_FLIGHT).unwrap();
            assert_eq!(
                pending
                    .query_row(
                        params![key, part.starts_at_ms, part.ends_at_ms, account],
                        |r| r.get::<_, u64>(0)
                    )
                    .unwrap(),
                0
            );
            steps[3] = pending.get_status(rusqlite::StatementStatus::VmStep) as usize;
            let mut plan = tx
                .prepare(&format!(
                    "EXPLAIN QUERY PLAN {}",
                    reservation::ACCOUNT_IN_FLIGHT
                ))
                .unwrap();
            let details = plan
                .query_map(
                    params![key, part.starts_at_ms, part.ends_at_ms, account],
                    |r| r.get::<_, String>(3),
                )
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join(" ");
            assert!(
                details.contains("value_quota_status_time_idx") && !details.contains("SCAN "),
                "{details}"
            );
            let calendar = Window {
                account: None,
                ends_at_ms: None,
                ..w.clone()
            };
            let all = hour_vm_steps(&tx, || {
                status_in_tx(&tx, scope, &calendar).unwrap();
            });
            let mut count = tx.prepare("SELECT count(*) FROM value_quota_attempts WHERE scope=?1 AND started_at_ms>=0 AND started_at_ms<?2").unwrap();
            count
                .query_row(params![key, i64::MAX], |r| r.get::<_, u64>(0))
                .unwrap();
            eprintln!(
                "{n} attempts, calendar count {} of {all} VM steps",
                count.get_status(rusqlite::StatementStatus::VmStep)
            );
        });
        steps
    };
    let small = measure(500);
    let large = measure(5000);
    for (a, b) in small.into_iter().zip(large) {
        assert!(
            a > 0 && b <= 2 * a,
            "500 rows {small:?}, 5000 rows {large:?}"
        );
    }
}

// The empty derived set looks identical before the transaction and after
// removing the last gap. Its meaning must not survive a rollback.
#[test]
fn account_hours_rollback_cannot_verify_an_empty_legacy_group() {
    hour_ledger(|db, scope, w, quota, rev| {
        db.execute(
            "INSERT INTO value_quota_gaps VALUES(?1,'legacy',1,'legacy',1)",
            [scope.key().unwrap()],
        )
        .unwrap();
        let tx = db.transaction().unwrap();
        rebuild_checkpoints_in_tx(&tx, &scope.key().unwrap()).unwrap();
        let a = hour_attempt(scope, w, quota, rev, "legacy", 1);
        reserve(&tx, &a, "legacy").unwrap();
        check_hour_status(&tx, scope, w);
        tx.rollback().unwrap();
        assert!(hour_rows(db).is_empty());
        check_hour_status(db, scope, w);
    });
}

#[test]
fn account_hours_old_reader_cannot_restore_trust_after_failed_update() {
    hour_ledger(|db, scope, w, quota, rev| {
        let a = hour_attempt(scope, w, quota, rev, "stale", 1);
        let tx = db.transaction().unwrap();
        reserve(&tx, &a, "stale").unwrap();
        hour_observe(&tx, &a, 1, 5, ObservedOutcome::Final);
        tx.commit().unwrap();
        db.execute_batch(
            "CREATE TRIGGER stop_hours BEFORE INSERT ON meta WHEN NEW.key GLOB 'value_hour:v1:*'
            BEGIN SELECT RAISE(ABORT,'unavailable'); END;",
        )
        .unwrap();
        let reader = Connection::open_with_flags(
            db.path().unwrap(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        hour_observe(&tx, &a, 2, 40, ObservedOutcome::Final);
        // This snapshot can still see matching old hours and old attempts.
        check_hour_status(&reader, scope, w);
        tx.commit().unwrap();
        check_hour_status(&reader, scope, w);
        db.execute_batch("DROP TRIGGER stop_hours").unwrap();
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        check_hour_status(&tx, scope, w);
        tx.commit().unwrap();
        check_hour_status(&reader, scope, w);
    });
}
