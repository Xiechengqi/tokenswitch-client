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
    assert_eq!(
        state
            .shares
            .read()
            .await
            .get("cap-share")
            .unwrap()
            .tokens_used,
        42
    );
    assert!(!state.quota_usage_is_degraded());
    assert!(state.usage_recovery.blocks("cap-share", None, None, false));
    assert!(!state.usage_recovery.blocks("other", None, None, false));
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
        .blocks("cap-share", Some("owner@example.com"), None, false));
    assert!(!state
        .usage_recovery
        .blocks("cap-share", Some("other@example.com"), None, false));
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
    owner.policy.token_limit = Some(400);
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
