// SQLite authority fixtures, with no provider or Router network access.
fn metered_log(id: &str) -> UsageLog {
    let mut log = router_share_usage_log(id, "cap-share");
    log.provider_id = "cap-provider".into();
    log.is_streaming = true;
    log.stream_status = Some("completed".into());
    log.user_email = Some("owner@example.com".into());
    log.quota_attribution = Some(crate::domain::usage::quota_ledger::QuotaAttribution {
        source_ref: "test-account".into(),
        source_epoch: 1,
        bucket_id: "shared_weekly".into(),
        started_at_ms: log.started_at_ms as i64,
    });
    log.include_in_share_counters();
    log
}

#[tokio::test]
async fn usage_recovery_counters_only_apply_new_contributions_once() {
    let state = capability_test_state().await;
    let log = metered_log("counter-replay");
    state.push_usage_log(log.clone()).await.unwrap();
    state.push_usage_log(log.clone()).await.unwrap();
    state
        .update_usage_log(&log.request_id, |r| {
            r.output_tokens = Some(7);
            r.usage_revision += 1;
        })
        .await
        .unwrap();
    state
        .update_usage_log(&log.request_id, |r| {
            r.output_tokens = Some(6);
            r.usage_revision += 1;
        })
        .await
        .unwrap();
    let shares = state.shares.read().await;
    let share = shares.get("cap-share").unwrap();
    assert_eq!((share.tokens_used, share.requests_count), (42 + 16, 1));
    let u = &share.user_grants["owner@example.com"].usage.lifetime;
    assert_eq!((u.tokens_used, u.requests_count), (16, 1));
    drop(shares);
    state.flush_share_counters().await;
    assert!(
        crate::repository::server_sqlite::counters::pending(&state.config_dir)
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn usage_recovery_counter_commit_failure_replays_latest_delta_after_restart() {
    use crate::repository::server_sqlite as sqlite;
    let state = capability_test_state().await;
    let dir = state.config_dir.clone();
    let conn = rusqlite::Connection::open(sqlite::database_path(&dir)).unwrap();
    conn.execute_batch("CREATE TRIGGER interrupt_counter BEFORE DELETE ON meta WHEN OLD.key GLOB 'share_counter:pending:*' BEGIN SELECT RAISE(ABORT, 'injected counter failure'); END;").unwrap();
    let log = metered_log("counter-crash");
    state.push_usage_log(log.clone()).await.unwrap();
    state
        .update_usage_log(&log.request_id, |r| {
            r.output_tokens = Some(8);
            r.usage_revision += 1;
        })
        .await
        .unwrap();
    state.flush_share_counters().await;
    assert_eq!(
        sqlite::read_shares(&dir)
            .unwrap()
            .get("cap-share")
            .unwrap()
            .tokens_used,
        42
    );
    assert_eq!(
        state
            .shares
            .read()
            .await
            .get("cap-share")
            .unwrap()
            .tokens_used,
        60
    );
    assert!(!state.quota_usage_is_degraded());
    assert!(state.usage_recovery.affects("cap-share", None, None, false));
    assert!(!state.usage_recovery.affects("other", None, None, false));
    let pending = sqlite::counters::pending(&dir).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(
        (pending[0].change.before, pending[0].change.after),
        (None, 18)
    );
    conn.execute_batch("DROP TRIGGER interrupt_counter")
        .unwrap();
    drop(conn);
    drop(state);
    let state = test_state_at(dir.clone());
    assert_eq!(
        state.usage_recovery.diagnostics("cap-share")["status"],
        "recovering"
    );
    state.recover_usage(None).await;
    state.recover_usage(Some("cap-share")).await;
    assert!(sqlite::counters::pending(&dir).unwrap().is_empty());
    let shares = state.shares.read().await;
    let share = shares.get("cap-share").unwrap();
    assert_eq!((share.tokens_used, share.requests_count), (60, 1));
    assert_eq!(
        state.usage_recovery.diagnostics("cap-share")["status"],
        "healthy"
    );
}

#[tokio::test]
async fn counter_batch_crash_replays_unflushed_receipts_once() {
    use crate::repository::server_sqlite as sqlite;
    let state = capability_test_state().await;
    let dir = state.config_dir.clone();
    for id in ["batch-crash-a", "batch-crash-b"] {
        state.push_usage_log(metered_log(id)).await.unwrap();
    }
    assert_eq!(sqlite::counters::pending(&dir).unwrap().len(), 2);
    assert_eq!(
        state
            .shares
            .read()
            .await
            .get("cap-share")
            .unwrap()
            .tokens_used,
        72
    );
    drop(state);
    for _ in 0..2 {
        let state = test_state_at(dir.clone());
        state.recover_usage(None).await;
        assert!(sqlite::counters::pending(&dir).unwrap().is_empty());
        let saved = sqlite::read_shares(&dir).unwrap();
        let s = saved.get("cap-share").unwrap();
        assert_eq!((s.tokens_used, s.requests_count), (72, 2));
    }
}

#[tokio::test]
async fn counter_batch_settings_and_shutdown_commit_the_latest_snapshot() {
    use crate::repository::server_sqlite as sqlite;
    let state = capability_test_state().await;
    state
        .push_usage_log(metered_log("before-edit"))
        .await
        .unwrap();
    state
        .mutate_shares_immediate(|store| {
            let s = &mut store.shares[0];
            s.description = Some("new settings".into());
            s.config_revision += 1;
        })
        .await
        .unwrap();
    assert!(sqlite::counters::pending(&state.config_dir)
        .unwrap()
        .is_empty());
    state
        .push_usage_log(metered_log("after-edit"))
        .await
        .unwrap();
    state.begin_shutdown();
    state.flush_share_counters().await;
    assert!(sqlite::counters::pending(&state.config_dir)
        .unwrap()
        .is_empty());
    let saved = sqlite::read_shares(&state.config_dir).unwrap();
    let s = saved.get("cap-share").unwrap();
    assert_eq!(s.description.as_deref(), Some("new settings"));
    assert_eq!((s.tokens_used, s.requests_count), (72, 2));
}

#[tokio::test]
async fn counter_batch_flushes_at_32_and_on_timeout() {
    use crate::repository::server_sqlite as sqlite;
    let state = capability_test_state().await;
    for i in 0..32 {
        state
            .push_usage_log(metered_log(&format!("threshold-{i}")))
            .await
            .unwrap();
    }
    assert!(sqlite::counters::pending(&state.config_dir)
        .unwrap()
        .is_empty());
    state.push_usage_log(metered_log("timer")).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while state.shares.read().await.counters.len() > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let saved = sqlite::read_shares(&state.config_dir).unwrap();
    let s = saved.get("cap-share").unwrap();
    assert_eq!((s.tokens_used, s.requests_count), (42 + 15 * 33, 33));
}

#[tokio::test]
async fn usage_recovery_conflicting_tokens_remain_scoped_and_are_never_auto_accepted() {
    let state = capability_test_state().await;
    let log = metered_log("conflict");
    state.push_usage_log(log.clone()).await.unwrap();
    let mut conflicting = log.clone();
    conflicting.output_tokens = Some(999);
    let err = state.push_usage_log(conflicting).await.unwrap_err();
    assert!(err.to_string().contains("quota_revision_conflict"));
    state.push_usage_log(metered_log("other")).await.unwrap();
    state.recover_usage(Some("cap-share")).await;
    assert!(state
        .usage_recovery
        .affects("cap-share", Some("owner@example.com"), None, false));
    assert!(!state
        .usage_recovery
        .affects("cap-share", Some("other@example.com"), None, false));
    assert!(!state.quota_usage_is_degraded());
    let persisted = state
        .usage_snapshot()
        .await
        .find_request("conflict")
        .unwrap()
        .unwrap();
    assert_eq!(persisted.quota_tokens(), 15);
    assert_eq!(
        crate::repository::server_sqlite::counters::stored_issues(&state.config_dir)
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn usage_recovery_historical_review_preserves_account_ledger_and_operator_baseline() {
    let state = capability_test_state().await;
    let id = "cap-share";
    state
        .mutate_shares(|shares| {
            let share = shares.shares.iter_mut().find(|s| s.id == id).unwrap();
            share.tokens_used = 0;
            let grant = share.user_grants.get_mut("owner@example.com").unwrap();
            grant.policy.token_period =
                crate::domain::sharing::router_contract::ShareTokenPeriod::AccountReset;
            grant.policy.token_limit = None;
        })
        .await;
    let mut log = metered_log("legacy-interrupted");
    log.started_at_ms = crate::infra::time::now_ms();
    log.created_at_ms = log.started_at_ms;
    log.completed_at_ms = log.started_at_ms + 1;
    log.quota_attribution.as_mut().unwrap().started_at_ms = log.started_at_ms as i64;
    log.provider_type = ProviderType::CodexOAuth;
    log.share_counter_tokens = None;
    log.usage_state = UsageState::Interrupted;
    log.failure_kind = Some("downstream_cancelled".into());
    log.outcome = UsageOutcome::Interrupted;
    log.acknowledge_router_revision(log.completed_at_ms);
    state.push_usage_log(log.clone()).await.unwrap();
    let watermark = state.usage_snapshot().await.quota_ledger.watermark;
    let revision = state.shares.read().await.get(id).unwrap().config_revision;
    let actor = "owner@example.com";
    let preview = state
        .review_share_counters(id.into(), revision, None, actor)
        .await
        .unwrap();
    assert_eq!(preview["status"], "ready", "{preview}");
    assert_eq!(preview["deltaTokens"], 15);
    assert_eq!(state.shares.read().await.get(id).unwrap().tokens_used, 0);
    assert!(state
        .review_share_counters(id.into(), revision, Some("stale".into()), actor)
        .await
        .is_err());
    let ticket = preview["fingerprint"].as_str().unwrap().to_owned();
    for _ in 0..2 {
        let receipt = state
            .review_share_counters(id.into(), revision, Some(ticket.clone()), actor)
            .await
            .unwrap();
        assert_eq!(receipt["status"], "applied");
    }
    let after = state
        .review_share_counters(id.into(), revision, None, actor)
        .await
        .unwrap();
    assert_eq!(after["deltaTokens"], 0);
    let share = state.shares.read().await.get(id).cloned().unwrap();
    assert_eq!((share.tokens_used, share.requests_count), (15, 0));
    assert_eq!(share.user_grants[actor].usage.lifetime.tokens_used, 15);
    assert_eq!(
        state.usage_snapshot().await.quota_ledger.watermark,
        watermark
    );
    state
        .mutate_shares_immediate(|s| s.reset_usage(id))
        .await
        .unwrap();
    let revision = state.shares.read().await.get(id).unwrap().config_revision;
    let after = state
        .review_share_counters(id.into(), revision, None, actor)
        .await
        .unwrap();
    assert_eq!(after["reason"], "baseline");
    assert_eq!(state.shares.read().await.get(id).unwrap().tokens_used, 0);
}

#[tokio::test]
async fn usage_recovery_observed_replay_and_empty_cancel_preserve_ack_and_watermark() {
    let state = capability_test_state().await;
    let log = metered_log("replay-acked");
    let mut saved = log.clone();
    saved.usage_revision += 1;
    saved.acknowledge_router_revision(saved.completed_at_ms);
    state.push_usage_log(saved.clone()).await.unwrap();
    let mark = state.usage_snapshot().await.quota_ledger.watermark;
    state.push_usage_log(log.clone()).await.unwrap();
    let mut cancelled = log;
    cancelled.usage_state = UsageState::Interrupted;
    cancelled.outcome = UsageOutcome::Interrupted;
    cancelled.stream_status = Some("client_cancelled".into());
    cancelled.status_code = 499;
    cancelled.input_tokens = None;
    cancelled.output_tokens = None;
    cancelled.total_tokens = None;
    cancelled.include_in_share_counters();
    state.push_usage_log(cancelled).await.unwrap();
    let usage = state.usage_snapshot().await;
    let final_log = usage.find_request(&saved.request_id).unwrap().unwrap();
    assert_eq!(
        final_log.router_synced_usage_revision,
        Some(saved.usage_revision)
    );
    assert_eq!(final_log.usage_state, UsageState::Observed);
    assert_eq!(final_log.quota_tokens(), 15);
    assert_eq!(usage.quota_ledger.watermark, mark);
    assert!(!state.usage_recovery.has_issues("cap-share"));
}

#[tokio::test]
async fn usage_recovery_verifies_exact_evidence_after_restart_without_writing_usage() {
    use crate::repository::server_sqlite as sqlite;
    let state = capability_test_state().await;
    let dir = state.config_dir.clone();
    let log = metered_log("lost-commit-response");
    state.push_usage_log(log.clone()).await.unwrap();
    let mark = state.usage_snapshot().await.quota_ledger.watermark;
    state
        .failed_usage(&log, &anyhow::anyhow!("injected storage outage"), "commit")
        .await;
    assert!(state.usage_recovery.has_issues("cap-share"));
    assert_eq!(sqlite::counters::stored_issues(&dir).unwrap().len(), 1);
    drop(state);
    let state = test_state_at(dir.clone());
    assert!(state.usage_recovery.has_issues("cap-share"));
    state.recover_usage(Some("cap-share")).await;
    assert!(!state.usage_recovery.has_issues("cap-share"));
    assert!(sqlite::counters::stored_issues(&dir).unwrap().is_empty());
    assert_eq!(state.usage_snapshot().await.quota_ledger.watermark, mark);
    let shares = state.shares.read().await;
    let share = shares.get("cap-share").unwrap();
    assert_eq!((share.tokens_used, share.requests_count), (42 + 15, 1));
}

#[tokio::test]
async fn usage_recovery_equal_token_sum_different_cache_cost_is_not_a_replay() {
    let state = capability_test_state().await;
    let mut log = metered_log("conflicting-cache");
    state.push_usage_log(log.clone()).await.unwrap();
    log.input_tokens = Some(7);
    log.cache_read_tokens = Some(3);
    assert_eq!(log.quota_tokens(), 15);
    assert!(state.push_usage_log(log).await.is_err());
    state.recover_usage(Some("cap-share")).await;
    assert!(state.usage_recovery.has_issues("cap-share"));
    let details = state.usage_recovery.diagnostics("cap-share");
    assert_eq!(details["attempts"], 1);
    let mut next = state.shares.read().await.clone();
    let original = next.clone();
    let owner = next.shares[0]
        .user_grants
        .get_mut("owner@example.com")
        .unwrap();
    // Another amount keeps the recorded usage; another unit converts it.
    owner.policy.token_limit = Some(400);
    state
        .usage_recovery
        .validate_changes(&original, &next)
        .unwrap();
    let owner = next.shares[0]
        .user_grants
        .get_mut("owner@example.com")
        .unwrap();
    owner.policy.token_limit = None;
    owner.policy.value_quota = Some(crate::domain::usage::value_pricing::ValueQuota {
        unpriced_usage: Default::default(),
        limit_usd_micros: "1000000".into(),
        tariff_policy_id: "api-equivalent-v1".into(),
    });
    assert!(state
        .usage_recovery
        .validate_changes(&original, &next)
        .is_err());
    next.shares[0]
        .user_grants
        .get_mut("owner@example.com")
        .unwrap()
        .active = false;
    state
        .usage_recovery
        .validate_changes(&original, &next)
        .unwrap();
}

#[tokio::test]
async fn usage_recovery_previous_week_does_not_replace_a_newer_week() {
    let state = capability_test_state().await;
    let recent = metered_log("this-week");
    let mut earlier = metered_log("last-week");
    earlier.started_at_ms = recent.started_at_ms - 7 * 86_400_000;
    earlier.quota_attribution.as_mut().unwrap().started_at_ms = earlier.started_at_ms as i64;
    state.push_usage_log(recent).await.unwrap();
    state.push_usage_log(earlier.clone()).await.unwrap();
    state
        .update_usage_log(&earlier.request_id, |r| {
            r.output_tokens = Some(2);
            r.usage_revision += 1;
        })
        .await
        .unwrap();
    let shares = state.shares.read().await;
    let usage = &shares.get("cap-share").unwrap().user_grants["owner@example.com"].usage;
    assert_eq!((usage.week.tokens_used, usage.week.requests_count), (15, 1));
    assert_eq!(
        (usage.lifetime.tokens_used, usage.lifetime.requests_count),
        (27, 2)
    );
}

fn admission_and_opening(id: &str) -> (UsageLog, UsageLog) {
    let mut route = metered_log(id);
    route.provider_type = ProviderType::CodexOAuth;
    route.profile_id = Some("codex.openai_oauth".into());
    route.operation = crate::domain::usage::store::InferenceOperation::Responses;
    route.actual_model.clone_from(&route.model);
    route.auth_identity_generation = Some(7);
    route.usage_state = UsageState::Pending;
    route.outcome = UsageOutcome::Pending;
    route.completed_at_ms = 0;
    route.stream_status = Some("pending".into());
    route.share_counter_tokens = None;
    route.input_tokens = None;
    route.output_tokens = None;
    route.total_tokens = None;
    let mut admission = route.clone();
    admission.provider_id = "pending-route".into();
    admission.provider_type = ProviderType::Codex;
    admission.profile_id = None;
    admission.auth_identity_generation = None;
    admission.failure_kind = Some("quota_admission".into());
    admission.status_code = 0;
    admission.is_streaming = false;
    admission.stream_status = None;
    admission.model = None;
    admission.actual_model = None;
    admission.requested_model = None;
    route.usage_revision = 2;
    (admission, route)
}

fn complete_opening(log: &mut UsageLog) {
    log.usage_revision += 1;
    log.stream_status = Some("completed".into());
    log.outcome = UsageOutcome::Success;
    log.usage_state = UsageState::Observed;
    log.completed_at_ms = log.started_at_ms + 35;
    log.input_tokens = Some(10);
    log.output_tokens = Some(5);
    log.total_tokens = Some(15);
    log.reported_model.clone_from(&log.model);
    log.reported_model_mismatch = Some(false);
    log.include_in_share_counters();
}

#[tokio::test]
async fn usage_recovery_failed_stream_opening_preserves_route_and_verifies_final_once() {
    use crate::repository::server_sqlite as sqlite;
    let state = capability_test_state().await;
    let dir = state.config_dir.clone();
    let id = "lost-route";
    let (admission, route) = admission_and_opening(id);
    state.push_usage_log(admission).await.unwrap();
    let conn = rusqlite::Connection::open(sqlite::database_path(&dir)).unwrap();
    conn.execute_batch("CREATE TRIGGER fail_open BEFORE INSERT ON usage_records WHEN NEW.usage_revision=2 BEGIN SELECT RAISE(ABORT, 'injected failure'); END;").unwrap();
    assert!(state.push_usage_log(route.clone()).await.is_err());
    conn.execute_batch("DROP TRIGGER fail_open").unwrap();
    drop(conn);
    let issues = sqlite::counters::stored_issues(&dir).unwrap();
    assert_eq!(issues.len(), 1);
    assert!(issues[0].1.contains("\"openingPolicyDigest\""));
    assert!(!issues[0].1.contains("cap-provider"));
    state.recover_usage(Some("cap-share")).await;
    let share = state.shares.read().await.get("cap-share").unwrap().clone();
    let details = state
        .usage_recovery
        .share_diagnostics(&share, &state.usage_snapshot().await);
    assert_eq!(details["checkReason"], "terminalPending");
    assert_eq!(details["blockedUserCount"], 0);
    assert_eq!(details["ownerBlocked"], false);
    assert_eq!(
        details["requestRef"],
        crate::logging::opaque_ref("request", id)
    );
    assert!(!details.to_string().contains("owner@example.com"));
    assert!(!state
        .update_usage_log_if(id, |log| {
            assert_eq!(log.provider_id, route.provider_id);
            false
        })
        .await
        .unwrap());
    assert!(!state
        .update_stream_usage_log_if(id, "other", |log| {
            assert_eq!(log.provider_id, route.provider_id);
            false
        })
        .await
        .unwrap());
    assert!(state
        .update_stream_usage_log_if(id, &route.provider_id, |log| {
            assert_eq!(log.provider_type, ProviderType::CodexOAuth);
            assert_eq!(log.auth_identity_generation, Some(7));
            assert_eq!(log.actual_model, route.actual_model);
            assert_eq!(log.usage_revision, 2);
            complete_opening(log);
            true
        })
        .await
        .unwrap());
    let log = state
        .usage_snapshot()
        .await
        .find_request(id)
        .unwrap()
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(1),
        state.usage_recovery.wakeup.notified(),
    )
    .await
    .unwrap();
    let next = state.usage_recovery.diagnostics("cap-share")["nextRetryAtMs"]
        .as_i64()
        .unwrap();
    assert!(next <= now_ms_i64());
    assert!(state.usage_recovery.has_issues("cap-share"));
    assert_eq!(log.usage_revision, 3);
    assert_eq!(log.quota_tokens(), 15);
    let mark = state.usage_snapshot().await.quota_ledger.watermark;
    drop(state);
    let state = test_state_at(dir.clone());
    for _ in 0..2 {
        state.recover_usage(Some("cap-share")).await;
    }
    assert!(!state.usage_recovery.has_issues("cap-share"));
    assert!(sqlite::counters::stored_issues(&dir).unwrap().is_empty());
    assert_eq!(state.usage_snapshot().await.quota_ledger.watermark, mark);
    let shares = state.shares.read().await;
    let share = shares.get("cap-share").unwrap();
    assert_eq!((share.tokens_used, share.requests_count), (57, 1));
}

#[tokio::test]
async fn usage_recovery_completed_stream_wakes_verification_after_retry_exhaustion() {
    let state = capability_test_state().await;
    let (admission, mut route) = admission_and_opening("slow-stream");
    state.push_usage_log(admission).await.unwrap();
    state
        .failed_usage(&route, &anyhow::anyhow!("IO"), "commit")
        .await;
    for _ in 0..7 {
        state.recover_usage(Some("cap-share")).await;
    }
    assert_eq!(
        state.usage_recovery.diagnostics("cap-share")["status"],
        "needsReview"
    );
    state
        .push_usage_log(metered_log("another-stream"))
        .await
        .unwrap();
    state.recover_usage(None).await;
    assert_eq!(state.usage_recovery.diagnostics("cap-share")["attempts"], 7);
    complete_opening(&mut route);
    state.push_usage_log(route).await.unwrap();
    assert!(state.usage_recovery.has_issues("cap-share"));
    state.recover_usage(None).await;
    assert!(!state.usage_recovery.has_issues("cap-share"));
}

#[tokio::test]
async fn usage_recovery_changed_route_and_unproved_openings_stay_blocked() {
    for scenario in [
        "identity",
        "policy",
        "tier",
        "conflict",
        "legacy",
        "uncommitted",
    ] {
        let state = capability_test_state().await;
        let (admission, mut route) = admission_and_opening(scenario);
        state.push_usage_log(admission).await.unwrap();
        let error = if scenario == "conflict" {
            anyhow::anyhow!("quota_revision_conflict")
        } else {
            anyhow::anyhow!("IO")
        };
        state
            .failed_usage(
                &route,
                &error,
                if scenario == "legacy" {
                    "submission"
                } else {
                    "commit"
                },
            )
            .await;
        complete_opening(&mut route);
        match scenario {
            "identity" => route.auth_identity_generation = Some(8),
            "policy" => route.service_tier_decision = Some("client_passthrough".into()),
            "tier" => route.reported_service_tier_conflict = Some(true),
            "uncommitted" => route.delivery_failure = Some("cancelled".into()),
            _ => {}
        }
        state.push_usage_log(route).await.unwrap();
        state.recover_usage(Some("cap-share")).await;
        assert!(state.usage_recovery.has_issues("cap-share"), "{scenario}");
        assert_eq!(
            state.usage_recovery.diagnostics("cap-share")["checkReason"],
            "usageConflict"
        );
    }
}

#[tokio::test]
async fn usage_recovery_legacy_repair_proves_route_rolls_back_and_charges_once() {
    use crate::domain::sharing::quota_cycle::{AccountQuotaCycle, QuotaTimeBasis};
    use crate::domain::sharing::router_contract::ShareTokenPeriod;
    use crate::domain::usage::value_pricing::{
        codex_tools::HostedToolReceipt, PricingSnapshot, ResourceUsage, RiskEstimate,
        ValueMeteringBinding, ValueQuota, ValueTokens, RESOURCE_ESTIMATE_VERSION, TARIFF_POLICY,
    };
    use crate::repository::server_sqlite::{self as sqlite, value_quota as ledger};
    let state = capability_test_state().await;
    let dir = &state.config_dir;
    let id = "legacy-stream";
    let reference = crate::logging::opaque_ref("request", id);
    let (mut saved, mut opening) = admission_and_opening(id);
    let at = saved.started_at_ms as i64;
    let scope = ledger::Scope {
        router_url: "https://router.test".into(),
        installation_id: "capability-install".into(),
        email: saved.user_email.clone().unwrap(),
        share_id: "cap-share".into(),
        entitlement_id: None,
    };
    let fixture: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/share-value-pricing-v1.json"
    ))
    .unwrap();
    let prices: PricingSnapshot = serde_json::from_value(fixture["snapshot"].clone()).unwrap();
    let revision = prices.revision().unwrap();
    ledger::install_snapshot(dir, &scope, &revision, &prices, at).unwrap();
    ledger::activate_snapshot(dir, &scope, &revision).unwrap();
    ledger::begin_coverage(dir, &scope, at - 1000).unwrap();
    let cycle = AccountQuotaCycle {
        stream_incarnation: "client".into(),
        source_ref: "test-account".into(),
        source_epoch: 1,
        cycle_id: "c1".into(),
        bucket_id: "shared_weekly".into(),
        cycle_sequence: 1,
        cycle_revision: 1,
        starts_at_ms: at - 1000,
        ends_at_ms: Some(at + 86400000),
        observed_at_ms: at,
        event_id: "event".into(),
        basis: QuotaTimeBasis::UpstreamWindow,
    };
    assert_eq!(
        cycle.value_window_id(),
        "account:test-account:1:shared_weekly:c1"
    );
    let window = ledger::Window {
        account: Some(cycle.clone()),
        id: cycle.value_window_id(),
        starts_at_ms: at - 1000,
        ends_at_ms: cycle.ends_at_ms,
        metered_from_ms: at - 1000,
    };
    let quota = ValueQuota {
        limit_usd_micros: "1000000".into(),
        tariff_policy_id: TARIFF_POLICY.into(),
        unpriced_usage: Default::default(),
    };
    ledger::admit(
        dir,
        &ledger::Admission {
            enforce: true,
            scope: &scope,
            window: &window,
            policy_epoch: "epoch",
            quota: &quota,
            pricing_revision: &revision,
            request_id: id,
            attempt_id: "1",
            effective_model: "text-model",
            effective_tier: "standard",
            started_at_ms: at,
            estimate: RiskEstimate {
                input_tokens: 100,
                output_tokens: 20,
            },
            resource_plan: None,
            attribution: saved.quota_attribution.clone(),
            parallel_limit: Some(4),
        },
    )
    .unwrap();

    opening.session_id = Some("test-session".into());
    opening.account_ref = Some("test-auth".into());
    opening.model = Some("text-model".into());
    opening.actual_model.clone_from(&opening.model);
    opening.service_tier_decision = Some("server_disabled".into());
    let mut witness = opening.clone();
    witness.request_id = "other-stream".into();
    witness.started_at_ms -= 100;
    witness.created_at_ms = witness.started_at_ms;
    witness.quota_attribution.as_mut().unwrap().started_at_ms -= 100;
    complete_opening(&mut witness);
    state.push_usage_log(witness).await.unwrap();
    // The old Client had no in-memory route when it received the final SSE.
    state
        .failed_usage(&opening, &anyhow::anyhow!("lost opening"), "commit")
        .await;
    saved.session_id.clone_from(&opening.session_id);
    saved.status_code = 200;
    saved.failure_kind = None;
    saved.usage_revision = 3;
    complete_opening(&mut saved);
    saved.reported_model.clone_from(&opening.model);
    saved.reported_model_source = Some("sse.response.model".into());
    saved.reported_service_tier = Some("auto".into());
    saved.reported_service_tier_conflict = Some(true);
    saved.raw_input_tokens = Some(10);
    saved.cache_read_tokens = Some(0);
    saved.value_resources = Some(ResourceUsage {
        source: "upstream.protocol".into(),
        version: RESOURCE_ESTIMATE_VERSION.into(),
        estimated: false,
        quantities: BTreeMap::new(),
        response_id: None,
        codex_receipt: Some(HostedToolReceipt {
            driver: Some(ValueTokens {
                fresh_input: 10,
                output: 5,
                ..Default::default()
            }),
            inventory_complete: true,
            ..Default::default()
        }),
    });
    let mut mismatch = saved.clone();
    mismatch.cache_read_tokens = Some(1);
    mismatch.input_tokens = Some(9);
    assert!(sqlite::usage_repair::legacy_receipt(&mismatch).is_err());
    state.push_usage_log(saved).await.unwrap();
    let conn = rusqlite::Connection::open(sqlite::database_path(dir)).unwrap();
    conn.execute(
        "UPDATE value_quota_attempts SET evidence_due_ms=1 WHERE request_id=?1",
        [id],
    )
    .unwrap();
    ledger::sweep_stale_attempts(dir, at + 1000).unwrap();
    state.recover_usage(Some("cap-share")).await;
    let mut shares = state.shares.read().await.clone();
    let share = &mut shares.shares[0];
    share.router_url = Some(scope.router_url.clone());
    share.bindings = vec![crate::domain::sharing::shares::ShareBinding {
        app: AppKind::Codex,
        provider_id: opening.provider_id.clone(),
        provider_type: ProviderType::CodexOAuth,
    }];
    let grant = share.user_grants.get_mut(&scope.email).unwrap();
    grant.policy.token_period = ShareTokenPeriod::AccountReset;
    grant.policy.value_quota = Some(quota);
    grant.value_metering = Some(ValueMeteringBinding {
        quota_policy_epoch: "epoch".into(),
        value_metered_from_ms: at - 1000,
        effective_from_ms: at - 1000,
        pricing_revision: revision,
    });
    grant.account_quota_cycle = Some(cycle);
    let details = state
        .usage_recovery
        .share_diagnostics(share, &state.usage_snapshot().await);
    assert_eq!(details["checkReason"], "valueEvidence", "{details}");
    assert_eq!(details["offlinePreview"], true);
    let dir = dir.clone();
    drop(state);
    sqlite::persist_shares(&dir, &shares).unwrap();
    let repair = |apply| repair_share_usage(&dir, &reference, apply);
    assert!(repair_share_usage(&dir, "invalid", None).is_err());
    let preview = repair(None).unwrap();
    assert_eq!(preview["status"], "preview");
    assert_eq!(preview["afterPicos"], "105000000");
    assert_eq!(preview["quotaTokens"], 15);
    assert!(repair(Some("stale")).is_err());
    assert_eq!(sqlite::counters::stored_issues(&dir).unwrap().len(), 1);
    assert_eq!(
        sqlite::read_runtime_usage(&dir)
            .unwrap()
            .find_request(id)
            .unwrap()
            .unwrap()
            .usage_revision,
        4
    );
    let ticket = preview["fingerprint"].as_str();
    let mut changed = shares.clone();
    changed.shares[0]
        .user_grants
        .get_mut(&scope.email)
        .unwrap()
        .account_quota_cycle
        .as_mut()
        .unwrap()
        .source_epoch += 1;
    sqlite::persist_shares(&dir, &changed).unwrap();
    assert!(repair(ticket).is_err());
    // An earlier reset can be discovered after admission. Source, bucket and
    // request time still match, but the frozen admission belongs to c1.
    let mut changed = shares.clone();
    changed.shares[0]
        .user_grants
        .get_mut(&scope.email)
        .unwrap()
        .account_quota_cycle
        .as_mut()
        .unwrap()
        .cycle_id = "c2".into();
    sqlite::persist_shares(&dir, &changed).unwrap();
    assert!(repair(None).is_err());
    assert!(repair(ticket).is_err());
    sqlite::persist_shares(&dir, &shares).unwrap();
    // A failure after settlement and receipt creation must roll back both.
    conn.execute_batch("CREATE TRIGGER fail_release BEFORE DELETE ON meta WHEN OLD.key GLOB 'quota_issue:*' BEGIN SELECT RAISE(ABORT, 'cannot release'); END;").unwrap();
    assert!(repair(ticket).is_err());
    conn.execute_batch("DROP TRIGGER fail_release").unwrap();
    assert_eq!(repair(None).unwrap(), preview);
    assert_eq!(repair(ticket).unwrap()["status"], "applied");
    assert_eq!(repair(ticket).unwrap()["status"], "alreadyApplied");
    assert!(repair(Some("different")).is_err());
    assert!(sqlite::counters::stored_issues(&dir).unwrap().is_empty());
    let after = sqlite::counters::verify_terminal(&dir, id, true).unwrap();
    assert_eq!((after.usage_revision, after.quota_tokens()), (5, 15));
    assert_eq!(after.provider_type, ProviderType::CodexOAuth);
    assert_eq!(
        conn.query_row(
            "SELECT usage_picos FROM value_quota_attempts WHERE request_id=?1",
            [id],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "105000000"
    );
}

#[tokio::test]
async fn traffic_report_respects_binding_and_probe_without_changing_health_or_router() {
    use crate::domain::providers::runtime::{ProviderRuntimeIndex, RuntimeAuthRef};
    use crate::domain::usage::query::UsageQuery;
    let state = capability_test_state().await;
    let providers = state.providers_snapshot().await;
    let provider = providers
        .providers
        .iter()
        .find(|p| p.provider.id == "cap-provider")
        .unwrap();
    let plan = providers
        .runtime_plan(provider.app, &provider.provider.id)
        .unwrap();
    let mut usage = UsageStore::default();
    let at = crate::infra::time::now_ms();
    let mut observation =
        healthy_provider_observation(provider, &plan.health_fingerprint(), at - 1000);
    observation.source = "tokenswitch-scheduled".into();
    usage.provider_health.record(observation.clone());
    let health = |usage: &UsageStore| {
        usage
            .provider_health
            .snapshot_for_plan(provider, Some(&plan))
    };
    let before = health(&usage);
    let mut failure = metered_log("failure");
    failure.status_code = 401;
    failure.outcome = UsageOutcome::ClientError;
    failure.failure_kind = Some("tokenswitch_auth_error".into());
    failure.completed_at_ms = at;
    failure.account_ref = Some(crate::logging::opaque_ref("account", "first"));
    failure.auth_identity_generation = Some(1);
    let router = share_request_log_entry(&state, &failure).await.unwrap();
    usage.logs.push(failure.clone());
    for i in 1..3 {
        let mut log = failure.clone();
        log.request_id = format!("failure-{i}");
        usage.logs.push(log);
    }
    let failing = |usage: &UsageStore, runtime: &ProviderRuntimeIndex| {
        usage
            .query_provider_bundles(&UsageQuery::default(), runtime)
            .unwrap()[0]
            .surfaces[0]
            .failing
            .is_some()
    };
    assert!(failing(&usage, &providers.runtime_index));
    let after = health(&usage);
    assert_eq!(
        (before.status, before.available, before.checked_at_ms),
        (after.status, after.available, after.checked_at_ms)
    );
    assert_eq!(
        serde_json::to_value(router).unwrap(),
        serde_json::to_value(
            share_request_log_entry(&state, &usage.logs[0])
                .await
                .unwrap()
        )
        .unwrap()
    );
    for (id, generation, expected) in [
        ("first", 1, true),
        ("changed", 1, false),
        ("first", 2, false),
    ] {
        let mut current = (*plan).clone();
        current.auth_ref = RuntimeAuthRef::ManagedAccount {
            account_id: id.into(),
            expected_provider_type: ProviderType::CodexOAuth,
            auth_identity_generation: generation,
        };
        let mut runtime = ProviderRuntimeIndex::default();
        runtime.insert_plan_for_test(current);
        assert_eq!(failing(&usage, &runtime), expected);
    }
    for (source, fingerprint, expected) in [
        ("network", plan.health_fingerprint(), true),
        ("tokenswitch-manual", "old".into(), true),
        ("tokenswitch-manual", plan.health_fingerprint(), false),
    ] {
        observation.checked_at_ms += 2000;
        observation.source = source.into();
        observation.runtime_fingerprint = fingerprint;
        usage.provider_health.record(observation.clone());
        assert_eq!(failing(&usage, &providers.runtime_index), expected);
    }
}

fn failed_usage_route() -> crate::domain::usage::store::UsageRoute {
    crate::domain::usage::store::UsageRoute {
        provider_id: "cap-provider".into(),
        provider_name: "G".into(),
        provider_type: ProviderType::CodexOAuth,
        bundle_id: "test-bundle".into(),
        family_id: None,
        supported_apps: vec![AppKind::Codex],
        profile_id: Some("codex.openai_oauth".into()),
        account_ref: Some(opaque_ref("account", "first")),
        auth_identity_generation: Some(1),
        model: UsageModelMetadata {
            model: Some("text-a".into()),
            ..Default::default()
        },
        session_id: Some("s".into()),
        client: None,
        streaming: true,
        failure_kind: Some("upstream_connect_error"),
    }
}

#[tokio::test]
async fn context_length_rejection_survives_http_finalization() {
    for streaming in [false, true] {
        let state = test_state();
        let mut initial = router_share_usage_log("req_context_overflow", "context-share");
        initial.is_streaming = streaming;
        initial.stream_status = streaming.then(|| "client_error".into());
        initial.status_code = 400;
        initial.outcome = UsageOutcome::ClientError;
        initial.failure_kind = Some("context_length_exceeded".into());
        state.push_usage_log(initial.clone()).await.unwrap();
        state
            .finalize_usage_request_lifecycle(
                initial.app,
                initial.request_id.clone(),
                initial.share_id.clone(),
                initial.user_email.clone(),
                400,
                initial.started_at_ms,
                initial.completed_at_ms + 50,
                1,
                false,
                Some("tokenswitch_invalid_request".into()),
                None,
                None,
            )
            .await;
        let log = state
            .usage_snapshot()
            .await
            .find_request(&initial.request_id)
            .unwrap()
            .unwrap();
        assert_eq!(log.failure_kind, initial.failure_kind);
        assert_eq!(log.outcome, UsageOutcome::ClientError);
        assert_eq!(log.stream_status, initial.stream_status);
    }
}

#[tokio::test]
async fn completed_usage_finalizes_identically_with_or_without_failed_route() {
    let mut initial = router_share_usage_log("req_completed_502", "completed-share");
    initial.acknowledge_router_revision(initial.completed_at_ms);
    let completed = initial.completed_at_ms + 50;
    let mut results = Vec::new();
    for route in [None, Some(Box::new(failed_usage_route()))] {
        let state = test_state();
        state.push_usage_log(initial.clone()).await.unwrap();
        state
            .finalize_usage_request_lifecycle(
                initial.app,
                initial.request_id.clone(),
                initial.share_id.clone(),
                initial.user_email.clone(),
                502,
                initial.started_at_ms,
                completed,
                2,
                false,
                Some("tokenswitch_forward_failed".into()),
                route,
                None,
            )
            .await;
        let log = state
            .usage_snapshot()
            .await
            .find_request(&initial.request_id)
            .unwrap()
            .unwrap();
        assert_eq!(log.provider_id, initial.provider_id);
        assert_eq!(log.status_code, 502);
        assert_eq!(log.outcome, UsageOutcome::UpstreamError);
        assert_eq!(
            log.failure_kind.as_deref(),
            Some("tokenswitch_forward_failed")
        );
        assert_eq!(log.completed_at_ms, completed);
        assert_eq!(
            log.end_to_end_duration_ms,
            completed - initial.started_at_ms
        );
        assert_eq!(log.attempt_count, 2);
        assert_eq!(log.usage_revision, initial.usage_revision + 1);
        assert!(log.router_synced_usage_revision.is_none());
        assert!(log.router_last_synced_at_ms.is_none());
        assert!(log.fallback_receipt.is_none());
        results.push(serde_json::to_value(log).unwrap());
    }
    assert_eq!(results[0], results[1]);
}

#[tokio::test]
async fn routed_failure_keeps_admission_receipt_and_cannot_replace_retry_success() {
    let state = capability_test_state().await;
    let first = failed_usage_route();
    for (id, retry) in [
        ("req_failed_admission", false),
        ("req_second_account", true),
    ] {
        let (mut admission, mut winner) = admission_and_opening(id);
        admission.provider_name = "Pending route".into();
        admission.bundle_id = "pending-route".into();
        let started = admission.started_at_ms;
        state.push_usage_log(admission.clone()).await.unwrap();
        if retry {
            winner.account_ref = Some(opaque_ref("account", "second"));
            winner.attempt_count = 2;
            complete_opening(&mut winner);
            state.push_usage_log(winner.clone()).await.unwrap();
        }
        // HTTP completion reflects the final attempt, not the failed first account.
        state
            .finalize_usage_request_lifecycle(
                AppKind::Codex,
                id.into(),
                admission.share_id.clone(),
                admission.user_email.clone(),
                if retry { 200 } else { 502 },
                started,
                started + 50,
                if retry { 2 } else { 1 },
                false,
                (!retry).then(|| "tokenswitch_forward_failed".into()),
                (!retry).then(|| Box::new(first.clone())),
                None,
            )
            .await;
        let log = state
            .usage_snapshot()
            .await
            .find_request(id)
            .unwrap()
            .unwrap();
        if retry {
            assert_eq!(log.account_ref, winner.account_ref);
            assert_eq!(log.usage_revision, winner.usage_revision + 1);
            assert_eq!(log.outcome, UsageOutcome::Success);
            assert_eq!(log.attempt_count, 2);
            assert!(log.failure_kind.is_none());
        } else {
            assert_eq!(log.account_ref, first.account_ref);
            assert_eq!(log.auth_identity_generation, Some(1));
            assert_eq!(log.usage_state, UsageState::Missing);
            assert_eq!(log.quota_attribution, admission.quota_attribution);
            assert_eq!(log.share_counter_tokens, None);
            assert!(log.stream_opening_digest().is_err());
            admission.usage_revision += 1;
            admission.status_code = 502;
            admission.usage_state = UsageState::Missing;
            admission.outcome = UsageOutcome::from_status(502);
            admission.completed_at_ms = started + 50;
            admission.end_to_end_duration_ms = 50;
            admission.failure_kind = Some("tokenswitch_forward_failed".into());
            admission.router_export_sequence = log.router_export_sequence;
            assert_eq!(
                log.metering_digest().unwrap(),
                admission.metering_digest().unwrap()
            );
            let before = share_request_log_entry(&state, &admission).await.unwrap();
            let after = share_request_log_entry(&state, &log).await.unwrap();
            assert!(serde_json::to_vec(&before).unwrap() == serde_json::to_vec(&after).unwrap());
        }
        let shares = state.shares.read().await;
        let share = shares.get("cap-share").unwrap();
        assert_eq!(
            (share.tokens_used, share.requests_count),
            if retry { (57, 1) } else { (42, 0) }
        );
        assert!(!state.usage_recovery.has_issues("cap-share"));
    }
}

#[tokio::test]
async fn cancelled_estimates_reach_the_personal_limit_once_and_replay_after_restart() {
    use crate::domain::sharing::router_contract::ShareTokenPeriod;
    let state = capability_test_state().await;
    let dir = state.config_dir.clone();
    let email = "owner@example.com";
    state
        .mutate_shares_immediate(move |store| {
            let share = store
                .shares
                .iter_mut()
                .find(|s| s.id == "cap-share")
                .unwrap();
            share.tokens_used = 0;
            let grant = share.user_grants.get_mut(email).unwrap();
            grant.policy.token_period = ShareTokenPeriod::Day;
            grant.policy.token_limit = Some(100_000);
        })
        .await
        .unwrap();
    for id in ["cancel-a", "cancel-b"] {
        let (_, guard) = state
            .validate_and_acquire_share_invocation(
                "cap-share",
                AppKind::Codex,
                Some(email),
                now_ms_i64(),
            )
            .await
            .unwrap();
        let mut log = metered_log(id);
        log.started_at_ms = crate::infra::time::now_ms();
        log.created_at_ms = log.started_at_ms;
        log.completed_at_ms = log.started_at_ms + 1;
        log.quota_attribution.as_mut().unwrap().started_at_ms = log.started_at_ms as i64;
        log.usage_estimated = true;
        log.input_tokens = Some(50_000);
        log.raw_input_tokens = log.input_tokens;
        log.output_tokens = Some(0);
        log.total_tokens = log.input_tokens;
        log.stream_status = Some("client_cancelled".into());
        log.usage_state = UsageState::Interrupted;
        log.outcome = UsageOutcome::Interrupted;
        log.include_in_share_counters();
        let wire = share_request_log_entry(&state, &log).await.unwrap();
        assert!(wire.usage_estimated);
        assert_eq!(wire.usage_state, "interrupted");
        state.push_usage_log(log.clone()).await.unwrap();
        let watermark = state.usage_snapshot().await.quota_ledger.watermark;
        state.push_usage_log(log.clone()).await.unwrap();
        assert_eq!(
            state.usage_snapshot().await.quota_ledger.watermark,
            watermark
        );
        drop(guard);
    }
    let mark = state.usage_snapshot().await.quota_ledger.watermark;
    let check = async |state: &ServerState| {
        let denial = state
            .validate_and_acquire_share_invocation(
                "cap-share",
                AppKind::Codex,
                Some(email),
                now_ms_i64(),
            )
            .await
            .err()
            .unwrap();
        assert_eq!(denial.reason, ShareRejectReason::UserExhausted);
        let shares = state.shares.read().await;
        let share = shares.get("cap-share").unwrap();
        assert_eq!((share.tokens_used, share.requests_count), (100_000, 2));
        let usage = &share.user_grants[email].usage;
        for bucket in [
            &usage.day,
            &usage.week,
            &usage.calendar_month,
            &usage.lifetime,
        ] {
            assert_eq!((bucket.tokens_used, bucket.requests_count), (100_000, 2));
        }
    };
    check(&state).await;
    drop(state);
    let state = test_state_at(dir.clone());
    for _ in 0..2 {
        state.recover_usage(Some("cap-share")).await;
    }
    check(&state).await;
    state.flush_share_counters().await;
    assert!(!state.usage_recovery.has_issues("cap-share"));
    assert_eq!(state.usage_snapshot().await.quota_ledger.watermark, mark);
    let revision = state
        .shares
        .read()
        .await
        .get("cap-share")
        .unwrap()
        .config_revision;
    let review = state
        .review_share_counters("cap-share".into(), revision, None, email)
        .await
        .unwrap();
    assert_eq!(review["status"], "matched", "{review}");
    assert_eq!(review["deltaTokens"], 0);
    for id in ["cancel-a", "cancel-b"] {
        let saved =
            crate::repository::server_sqlite::counters::verify_terminal(&dir, id, false).unwrap();
        assert_eq!(saved.quota_tokens(), 50_000);
    }
}
