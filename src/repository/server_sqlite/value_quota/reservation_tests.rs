// End times are independent of the admission clock (including long streams).
fn reservation_window(mut w: Window, account: bool) -> Window {
    use crate::domain::sharing::quota_cycle::{AccountQuotaCycle, QuotaTimeBasis};
    w.account = account.then(|| AccountQuotaCycle {
        stream_incarnation: "stream".into(),
        source_ref: "source".into(),
        source_epoch: 1,
        bucket_id: "bucket".into(),
        cycle_id: "cycle".into(),
        cycle_sequence: 1,
        cycle_revision: 1,
        starts_at_ms: 0,
        ends_at_ms: w.ends_at_ms,
        basis: QuotaTimeBasis::UpstreamWindow,
        observed_at_ms: 0,
        event_id: "event".into(),
    });
    w
}

fn reserve<'a>(
    tx: &Transaction<'_>,
    base: &Admission<'a>,
    id: &'a str,
) -> anyhow::Result<Admitted> {
    let a = Admission {
        request_id: id,
        ..base.clone()
    };
    evidence::record_admission(tx, &a, true)?;
    admit_in_tx(tx, &a)
}

#[test]
fn finished_attempts_only_hold_money_and_unfinished_media_keeps_its_slot() {
    for account in [false, true] {
        let (mut db, scope, w, quota, rev) = setup();
        let w = reservation_window(w, account);
        let tx = db.transaction().unwrap();
        let a = Admission {
            attribution: conversion_admission(&scope, &w, &quota, &rev, "x").attribution,
            ..retention_admission(&scope, &w, &quota, &rev, "x", 1)
        };
        for i in 0..15 {
            let id = format!("empty-{i}");
            reserve(&tx, &a, &id).unwrap();
            assert!(settle_outcome_in_tx(&tx, &id, "1", AttemptOutcome::Unknown, true).unwrap());
        }
        assert_eq!(
            status_in_tx(&tx, &scope, &w).unwrap().pending_risk_picos,
            "300000000"
        );
        for id in ["video", "a", "b", "c"] {
            reserve(&tx, &a, id).unwrap();
        }
        resource_tasks::attach_task_in_tx(&tx, "video", "1", "job", now_ms() + 60_000).unwrap();
        assert!(!settle_outcome_in_tx(&tx, "video", "1", AttemptOutcome::Unknown, true).unwrap());
        let busy = reserve(&tx, &a, "fifth").unwrap_err();
        assert_eq!(
            busy.downcast_ref::<ValueQuotaRejection>().unwrap().kind,
            ValueQuotaRejectionKind::Busy
        );
        settle_outcome_in_tx(&tx, "a", "1", AttemptOutcome::Unknown, true).unwrap();
        reserve(&tx, &a, "fifth").unwrap();
    }
}

#[test]
fn output_without_receipts_is_limited_by_end_time_until_expiry_or_correction() {
    for account in [false, true] {
        let (mut db, scope, w, quota, rev) = setup();
        let w = reservation_window(w, account);
        let tx = db.transaction().unwrap();
        let a = Admission {
            attribution: conversion_admission(&scope, &w, &quota, &rev, "x").attribution,
            ..retention_admission(&scope, &w, &quota, &rev, "x", 1)
        };
        let key = scope.key().unwrap();
        let cancel = |i| {
            let id = format!("cut-{i}");
            reserve(&tx, &a, &id).unwrap();
            let mut log = log_for(&scope, &id);
            log.is_streaming = true;
            log.stream_status = Some("client_cancelled".into());
            log.value_streamed_text_bytes = Some(300);
            settle_usage_log(&tx, &log).unwrap();
        };
        // The adapter saw bytes but rejected the response before downstream commit.
        reserve(&tx, &a, "prelude").unwrap();
        let mut prelude = log_for(&scope, "prelude");
        prelude.is_streaming = true;
        prelude.stream_status = Some("upstream_error".into());
        prelude.value_streamed_text_bytes = Some(200);
        settle_usage_log(&tx, &prelude).unwrap();
        for i in 0..12 {
            cancel(i);
        }
        let busy = reserve(&tx, &a, "blocked").unwrap_err();
        assert_eq!(
            busy.downcast_ref::<ValueQuotaRejection>().unwrap().kind,
            ValueQuotaRejectionKind::Busy
        );
        assert!(matches!(
            busy.downcast_ref::<ValueQuotaRejection>().unwrap().busy,
            Some(crate::domain::usage::value_pricing::ValueQuotaBusy::Unmetered(2..=60))
        ));
        let until = reservation::unmetered_until(&tx, &key, 4, now_ms())
            .unwrap()
            .unwrap();
        assert_eq!(
            reservation::unmetered_until(&tx, &key, 4, until).unwrap(),
            None
        );
        let other = Scope {
            email: "other@example.com".into(),
            ..scope.clone()
        };
        tx.execute(
            "INSERT INTO value_quota_coverage VALUES(?1,0)",
            [other.key().unwrap()],
        )
        .unwrap();
        reserve(
            &tx,
            &Admission {
                scope: &other,
                ..a.clone()
            },
            "other",
        )
        .unwrap();
        let mut receipt = log_for(&scope, "cut-0");
        receipt.input_tokens = Some(1);
        receipt.output_tokens = Some(1);
        settle_usage_log(&tx, &receipt).unwrap();
        cancel(12);
        // After sweep, expiry of the money hold must not reset the 10-minute count.
        for i in 13..41 {
            if i % 10 == 3 {
                tx.execute("UPDATE value_quota_attempts SET evidence_due_ms=evidence_due_ms-70000 WHERE evidence_due_ms IS NOT NULL",[]).unwrap();
            }
            cancel(i);
        }
        let busy = reserve(&tx, &a, "blocked").unwrap_err();
        assert_eq!(
            busy.downcast_ref::<ValueQuotaRejection>().unwrap().kind,
            ValueQuotaRejectionKind::Busy
        );
        let until = reservation::unmetered_until(&tx, &key, 4, now_ms())
            .unwrap()
            .unwrap();
        assert!(until > now_ms() + 60_000);
        assert_eq!(
            reservation::unmetered_until(&tx, &key, 4, until).unwrap(),
            None
        );
        tx.execute(
            "UPDATE value_quota_attempts SET evidence_due_ms=?1 WHERE request_id='cut-1'",
            [now_ms() - 540_000],
        )
        .unwrap();
        reserve(&tx, &a, "blocked").unwrap();
    }
}

#[test]
fn invalid_generation_releases_empty_hold_and_preserves_receipts() {
    use crate::domain::usage::store::{UsageOutcome, UsageState};
    for code in [
        "upstream_response_invalid",
        "upstream_response_rate_limit",
        "upstream_response_auth",
        "upstream_response_quota",
        "upstream_response_error",
    ] {
        for stream in [false, true] {
            for receipt in [false, true] {
                let (mut db, scope, w, quota, rev) = setup();
                let tx = db.transaction().unwrap();
                let a = retention_admission(&scope, &w, &quota, &rev, "invalid", 1);
                admit_in_tx(&tx, &a).unwrap();
                let mut log = log_for(&scope, "invalid");
                if stream {
                    log.is_streaming = true;
                    log.stream_status = Some("pending".into());
                    log.usage_state = UsageState::Pending;
                    settle_usage_log(&tx, &log).unwrap();
                    log.stream_status = Some("transform_error".into());
                }
                if !stream {
                    // The guard can finish before the HTTP fallback is persisted.
                    settle_attempt_outcome_in_tx(&tx, "invalid", "1", AttemptOutcome::Unknown)
                        .unwrap();
                }
                assert_ne!(
                    status_in_tx(&tx, &scope, &w).unwrap().pending_risk_picos,
                    "0"
                );
                log.usage_revision += 1;
                log.outcome = UsageOutcome::UpstreamError;
                log.failure_kind = Some(code.into());
                log.usage_state = if stream {
                    UsageState::ParseError
                } else {
                    UsageState::Missing
                };
                if receipt {
                    log.input_tokens = Some(7);
                    log.output_tokens = Some(2);
                    log.usage_state = UsageState::Observed;
                }
                settle_usage_log(&tx, &log).unwrap();
                settle_attempt_outcome_in_tx(&tx, "invalid", "1", AttemptOutcome::Unknown).unwrap();
                let view = status_in_tx(&tx, &scope, &w).unwrap();
                if receipt {
                    assert_eq!(view.used_picos, "9000000");
                } else {
                    assert_eq!(
                        (view.used_picos.as_str(), view.pending_risk_picos.as_str()),
                        ("0", "0")
                    );
                    // Releasing risk is not proof of non-execution. A later actual receipt wins.
                    log.usage_revision += 1;
                    log.usage_state = UsageState::Observed;
                    log.input_tokens = Some(7);
                    log.output_tokens = Some(2);
                    settle_usage_log(&tx, &log).unwrap();
                    assert_eq!(status_in_tx(&tx, &scope, &w).unwrap().used_picos, "9000000");
                }
            }
        }
    }
}
#[test]
fn complete_relay_error_releases_risk_but_does_not_prove_free_execution() {
    use crate::domain::usage::value_pricing::{classify_upstream_error, empty_http_error};
    for status in [400, 404, 429, 529, 500] {
        let (mut db, scope, w, quota, rev) = setup();
        let tx = db.transaction().unwrap();
        let mut a = retention_admission(&scope, &w, &quota, &rev, "relay", 1);
        a.parallel_limit = Some(1);
        admit_in_tx(&tx, &a).unwrap();
        let body = br#"{"error":{"type":"server","message":"busy"}}"#;
        assert!(classify_upstream_error(
            "codex.openai_api_key",
            "https://relay.example/v1/responses",
            status,
            body
        )
        .is_none());
        let outcome = if empty_http_error(status, body) {
            AttemptOutcome::ReleaseHold
        } else {
            AttemptOutcome::Unknown
        };
        assert!(settle_outcome_in_tx(&tx, "relay", "1", outcome, true).unwrap());
        let mut log = log_for(&scope, "relay");
        log.status_code = status;
        settle_usage_log(&tx, &log).unwrap();
        let view = status_in_tx(&tx, &scope, &w).unwrap();
        assert_eq!(view.used_picos, "0");
        if status == 500 {
            assert_eq!(view.pending_risk_picos, "20000000");
            tx.execute("UPDATE value_quota_attempts SET evidence_due_ms=0", [])
                .unwrap();
            sweep_one_in_tx(&tx, "relay", "1", &mut SweepReport::default()).unwrap();
        } else {
            assert_eq!(view.metering_status, "conservative");
            assert_eq!(view.pending_risk_picos, "0");
        }
        assert_eq!(
            status_in_tx(&tx, &scope, &w).unwrap().pending_risk_picos,
            "0"
        );
        log.status_code = 200;
        log.input_tokens = Some(100);
        log.output_tokens = Some(10);
        assert!(settle_log_in_tx(&tx, &log, false).unwrap());
        assert!(!settle_log_in_tx(&tx, &log, false).unwrap());
        assert_eq!(
            status_in_tx(&tx, &scope, &w).unwrap().used_picos,
            "110000000"
        );
        reserve(&tx, &a, "again").unwrap();
    }
}

#[test]
fn a_later_proof_of_rejection_replaces_a_released_hold() {
    let (mut db, scope, w, quota, rev) = setup();
    let tx = db.transaction().unwrap();
    let a = retention_admission(&scope, &w, &quota, &rev, "sealed", 1);
    admit_in_tx(&tx, &a).unwrap();
    for (outcome, changed) in [
        (AttemptOutcome::ReleaseHold, true),
        // A dropped guard without proof keeps the unknown record.
        (AttemptOutcome::Unknown, false),
        (AttemptOutcome::UpstreamError, true),
        (AttemptOutcome::UpstreamError, false),
        (AttemptOutcome::ReleaseHold, false),
    ] {
        assert_eq!(
            settle_attempt_outcome_in_tx(&tx, "sealed", "1", outcome).unwrap(),
            changed,
            "{outcome:?}"
        );
    }
    let view = status_in_tx(&tx, &scope, &w).unwrap();
    assert_eq!(
        (view.used_picos.as_str(), view.pending_risk_picos.as_str()),
        ("0", "0")
    );
    assert_eq!(view.metering_status, "observed");

    // Usage already reported by a log always wins over a late rejection.
    let b = retention_admission(&scope, &w, &quota, &rev, "logged", 1);
    admit_in_tx(&tx, &b).unwrap();
    settle_attempt_outcome_in_tx(&tx, "logged", "1", AttemptOutcome::ReleaseHold).unwrap();
    let mut log = log_for(&scope, "logged");
    log.input_tokens = Some(100);
    log.output_tokens = Some(10);
    assert!(settle_log_in_tx(&tx, &log, false).unwrap());
    assert!(
        !settle_attempt_outcome_in_tx(&tx, "logged", "1", AttemptOutcome::UpstreamError).unwrap()
    );
    assert_eq!(
        status_in_tx(&tx, &scope, &w).unwrap().used_picos,
        "110000000"
    );
}

#[test]
fn a_release_signal_cannot_discard_an_earlier_partial_receipt() {
    let (mut db, scope, w, quota, rev) = setup();
    let tx = db.transaction().unwrap();
    let a = retention_admission(&scope, &w, &quota, &rev, "partial", 1);
    admit_in_tx(&tx, &a).unwrap();
    let mut log = log_for(&scope, "partial");
    log.is_streaming = true;
    log.stream_status = Some("interrupted".into());
    log.input_tokens = Some(4);
    settle_usage_log(&tx, &log).unwrap();
    settle_outcome_in_tx(&tx, "partial", "1", AttemptOutcome::ReleaseHold, true).unwrap();
    let view = status_in_tx(&tx, &scope, &w).unwrap();
    assert_eq!(
        (view.used_picos.as_str(), view.pending_risk_picos.as_str()),
        ("4000000", "16000000")
    );
}

#[test]
fn short_astra_trial_allows_four_and_retains_the_real_ceiling_for_settlement() {
    let (mut db, owner, w, quota, rev) = setup();
    let scope = market_scope(&owner);
    let tx = db.transaction().unwrap();
    let raw: String = tx
        .query_row(
            "SELECT payload_json FROM value_pricing_snapshots WHERE revision=?1",
            [rev],
            |r| r.get(0),
        )
        .unwrap();
    let mut snapshot: PricingSnapshot = serde_json::from_str(&raw).unwrap();
    let mut model = snapshot.models.remove("model").unwrap();
    let rates = model.rates.get_mut("standard/base").unwrap();
    rates.input = Some("8000000".into());
    rates.output = Some("40000000".into());
    rates.cache_read = Some("400000".into());
    let name = "gpt-6.3-astra";
    snapshot.models.insert(name.into(), model);
    let rev = snapshot.revision().unwrap();
    install_in_tx(&tx, &scope, &rev, &snapshot, 0).unwrap();
    tx.execute(
        "INSERT INTO value_quota_coverage VALUES(?1,0)",
        [scope.key().unwrap()],
    )
    .unwrap();
    let trial = MarketTrialBudget {
        scope_id: "trial".into(),
        entitlement_id: "contract".into(),
        allowance_micros: "1000000".into(),
        limit_micros: "1000000".into(),
        used_picos: "0".into(),
        scope_used_picos: "0".into(),
    };
    let a = Admission {
        effective_model: name,
        estimate: RiskEstimate::from_request(30, None),
        ..retention_admission(&scope, &w, &quota, &rev, "short", 1)
    };
    for request_id in ["short", "two", "three", "four"] {
        assert_eq!(
            admit_with_trial_in_tx(
                &tx,
                &Admission {
                    request_id,
                    ..a.clone()
                },
                Some(&trial)
            )
            .unwrap()
            .reserved_picos,
            160_080_000_000
        );
    }
    let meta = read_attempt_meta(&tx, "short", "1").unwrap().unwrap();
    assert_eq!((meta.input_tokens, meta.output_tokens), (10, 32_000));
    let mut log = log_for(&scope, "short");
    log.model = Some(name.into());
    log.is_streaming = true;
    log.stream_status = Some("interrupted".into());
    log.output_tokens = Some(5000);
    settle_usage_log(&tx, &log).unwrap();
    let view = status_in_tx(&tx, &scope, &w).unwrap();
    assert_eq!(view.used_picos, "200000000000");
    assert_eq!(
        view.pending_risk_picos,
        (3_i128 * 160_080_000_000).to_string()
    );
    log.stream_status = Some("completed".into());
    log.input_tokens = Some(0);
    log.output_tokens = Some(25_000);
    settle_usage_log(&tx, &log).unwrap();
    let rejected = admit_with_trial_in_tx(
        &tx,
        &Admission {
            request_id: "over",
            ..a
        },
        Some(&trial),
    )
    .unwrap_err();
    assert_eq!(
        rejected.downcast_ref::<ValueQuotaRejection>().unwrap().kind,
        ValueQuotaRejectionKind::Exhausted
    );
}

#[test]
fn history_uses_only_last_ten_positive_observed_charges_for_this_scope_and_model() {
    let (mut db, owner, w, quota, rev) = setup();
    let scope = market_scope(&owner);
    let tx = db.transaction().unwrap();
    let now = now_ms();
    let a = Admission {
        estimate: RiskEstimate {
            input_tokens: 10_000,
            output_tokens: 32_000,
        },
        ..retention_admission(&scope, &w, &quota, &rev, "current", 1)
    };
    let mut model = cached_snapshot(&tx, &scope.router_url, &scope.installation_id, &rev)
        .unwrap()
        .model("model")
        .unwrap()
        .clone();
    model.rates.get_mut("standard/base").unwrap().cache_read = Some("100000".into());
    let estimate = |a: &Admission<'_>| {
        reservation::text(&tx, a, &scope.key().unwrap(), &model, i128::MAX).unwrap()
    };
    let add = |id: &str, scope: &Scope, model: &str, status: &str, offset: i64, amount: i64| {
        tx.execute("INSERT INTO value_quota_attempts(request_id,attempt_id,scope,policy_epoch,window_id,started_at_ms,
        pricing_revision,effective_model,effective_tier,frozen_tariff_json,usage_revision,usage_picos,pending_risk_picos,metering_status,watermark,quota_enforced)
        VALUES(?1,'1',?2,'epoch','prior',?3,?4,?5,'standard','{}',1,?6,'0',?7,1,1)",
        params![id,scope.key().unwrap(),now-offset,rev,model,amount.to_string(),status]).unwrap();
    };
    let high = 90_000_000_000;
    add(
        "other",
        &Scope {
            email: "b@example.com".into(),
            ..scope.clone()
        },
        "model",
        "observed",
        1,
        high,
    );
    add(
        "other-grant",
        &Scope {
            entitlement_id: Some("different".into()),
            ..scope.clone()
        },
        "model",
        "observed",
        1,
        high,
    );
    add("other-model", &scope, "b", "observed", 1, high);
    add("stale", &scope, "model", "observed", DAY_MS + 1000, high);
    add("estimated", &scope, "model", "conservative", 1, high);
    add("zero", &scope, "model", "observed", 1, 0);
    for i in 1..=3 {
        add(
            &format!("small-{i}"),
            &scope,
            "model",
            "observed",
            200 - i,
            100,
        );
        // Three samples switch the floor from fresh input to cached input.
        assert_eq!(
            estimate(&a),
            if i < 3 { 14_000_000_000 } else { 5_000_000_000 }
        );
    }
    add("outlier", &scope, "model", "observed", 150, high);
    assert_eq!(estimate(&a), 42_000_000_000);
    for i in 1..=10 {
        add(
            &format!("normal-{i}"),
            &scope,
            "model",
            "observed",
            100 - i,
            6_000_000_000 + i,
        );
    }
    assert_eq!(estimate(&a), 6_000_000_010);
    assert_eq!(
        estimate(&Admission {
            estimate: RiskEstimate {
                input_tokens: 10,
                output_tokens: 50
            },
            ..a
        }),
        60_000_000
    );
}

#[test]
fn reservation_keeps_per_call_resources_and_caps_the_combined_amount_at_available() {
    let (mut db, scope, w, mut quota, rev) = resource_fixture();
    let tx = db.transaction().unwrap();
    quota.limit_usd_micros = "8000".into();
    let mut a = resource_admission(&scope, &w, &quota, &rev, "image", ("image.output", 2), true);
    a.estimate.output_tokens = 32_000;
    assert_eq!(admit_in_tx(&tx, &a).unwrap().reserved_picos, 6_100_000_000);
    assert_eq!(
        admit_in_tx(
            &tx,
            &Admission {
                request_id: "rest",
                ..a
            }
        )
        .unwrap()
        .reserved_picos,
        1_900_000_000
    );
}

#[test]
fn retry_waits_for_enough_released_money_and_rounds_up_to_whole_seconds() {
    use crate::domain::usage::value_pricing::ValueQuotaBusy;
    for (pending, seconds) in [(10, 2), (12, 9), (15, 10)] {
        let mut budget = reservation::Budget::default();
        budget
            .include(10, pending, vec![(18_001, 3), (10_001, 2)])
            .unwrap();
        // At equality a request still cannot start. With 15 held, money
        // stays fully occupied even after both known deadlines.
        let busy = budget.available(10_000).unwrap_err();
        assert_eq!(
            busy.downcast_ref::<ValueQuotaRejection>().unwrap().busy,
            Some(ValueQuotaBusy::Reserved(10, seconds))
        );
    }
    assert_eq!(reservation::retry_seconds(100_000, 0), 60);
}

#[test]
fn waiting_amount_is_scoped_to_the_actual_trial_balance() {
    use crate::domain::usage::value_pricing::ValueQuotaBusy;
    let (mut db, owner, w, quota, rev) = setup();
    let scope = market_scope(&owner);
    let tx = db.transaction().unwrap();
    tx.execute(
        "INSERT INTO value_quota_coverage VALUES(?1,0)",
        [scope.key().unwrap()],
    )
    .unwrap();
    let trial = MarketTrialBudget {
        scope_id: "trial".into(),
        entitlement_id: "contract".into(),
        allowance_micros: "150000".into(),
        limit_micros: "500000".into(),
        used_picos: "0".into(),
        scope_used_picos: "20000000000".into(),
    };
    let mut a = retention_admission(&scope, &w, &quota, &rev, "first", 1);
    a.estimate.input_tokens = 200_000;
    assert_eq!(
        admit_with_trial_in_tx(&tx, &a, Some(&trial))
            .unwrap()
            .reserved_picos,
        130_000_000_000
    );
    let next = Admission {
        request_id: "next",
        ..a
    };
    let busy = admit_with_trial_in_tx(&tx, &next, Some(&trial)).unwrap_err();
    assert_eq!(
        busy.downcast_ref::<ValueQuotaRejection>().unwrap().busy,
        Some(ValueQuotaBusy::Reserved(130_000_000_000, 10))
    );
    settle_outcome_in_tx(&tx, "first", "1", AttemptOutcome::Unknown, true).unwrap();
    tx.execute(
        "UPDATE value_quota_attempts SET evidence_due_ms=?1 WHERE request_id='first'",
        [now_ms() + 12_900],
    )
    .unwrap();
    let busy = admit_with_trial_in_tx(&tx, &next, Some(&trial)).unwrap_err();
    assert_eq!(
        busy.downcast_ref::<ValueQuotaRejection>().unwrap().busy,
        Some(ValueQuotaBusy::Reserved(130_000_000_000, 13))
    );
}
