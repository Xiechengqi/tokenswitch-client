// Accounting faults must never take the API down. SQLite fixtures only.
use crate::repository::server_sqlite as accounting_sqlite;

const LIMITED_SHARE: &str = "cap-share";
const LIMITED_USER: &str = "owner@example.com";

/// One Share whose owner has a 1 USD lifetime allowance.
async fn usd_limited_state() -> ServerState {
    use crate::domain::usage::value_pricing::{PricingSnapshot, ValueQuota};
    let state = capability_test_state().await;
    let config = state.config_snapshot().await;
    let scope = usd_limited_scope(&config);
    let pricing: PricingSnapshot = serde_json::from_value(json!({"schemaVersion":1,"tariffPolicyId":"api-equivalent-v1","currency":"USD","exactAliases":{},
        "models":{"model":{"contextInputBasis":"rawInput","longContextThreshold":null,"longContextInclusive":false,
        "rates":{"standard/base":{"input":"1000000","output":"1000000","cacheRead":null,"cacheWrite5m":null,"cacheWrite1h":null,"cacheWritePolicy":"unavailable"}}}}})).unwrap();
    let revision = pricing.revision().unwrap();
    let dir = &state.config_dir;
    accounting_sqlite::value_quota::install_snapshot(
        dir,
        &scope,
        &revision,
        &pricing,
        now_ms_i64(),
    )
    .unwrap();
    accounting_sqlite::value_quota::activate_snapshot(dir, &scope, &revision).unwrap();
    // An allowance from before unit conversions: a commit may neither drop the
    // fixture's historical whole-Share policy nor change the unit by itself.
    {
        let mut shares = state.shares.write().await;
        let share = shares
            .shares
            .iter_mut()
            .find(|share| share.id == LIMITED_SHARE)
            .unwrap();
        share.capability_policy = None;
        share.token_limit = None;
        let grant = share.user_grants.get_mut(LIMITED_USER).unwrap();
        grant.policy.token_limit = None;
        grant.policy.token_period =
            crate::domain::sharing::router_contract::ShareTokenPeriod::Lifetime;
        grant.policy.value_quota = Some(ValueQuota {
            unpriced_usage: Default::default(),
            limit_usd_micros: "1000000".into(),
            tariff_policy_id: "api-equivalent-v1".into(),
        });
    }
    // The commit binds the allowance to the ledger.
    state.mutate_shares_immediate(|_| {}).await.unwrap();
    let bound = state
        .shares
        .read()
        .await
        .get(LIMITED_SHARE)
        .unwrap()
        .user_grants[LIMITED_USER]
        .value_metering
        .is_some();
    assert!(bound);
    state
}

fn usd_limited_scope(config: &ServerConfig) -> accounting_sqlite::value_quota::Scope {
    accounting_sqlite::value_quota::Scope {
        router_url: config.router_api_base().unwrap().into(),
        installation_id: "capability-install".into(),
        share_id: LIMITED_SHARE.into(),
        email: LIMITED_USER.into(),
        entitlement_id: None,
    }
}

async fn usd_limited_status(state: &ServerState) -> accounting_sqlite::value_quota::QuotaStatus {
    let grant = state
        .shares
        .read()
        .await
        .get(LIMITED_SHARE)
        .unwrap()
        .user_grants[LIMITED_USER]
        .clone();
    accounting_sqlite::value_quota::status(
        &state.config_dir,
        &usd_limited_scope(&state.config_snapshot().await),
        &accounting_sqlite::value_quota::Window {
            account: None,
            id: "Lifetime:0:0".into(),
            starts_at_ms: 0,
            ends_at_ms: None,
            metered_from_ms: grant.value_metering.as_ref().unwrap().value_metered_from_ms,
        },
    )
    .unwrap()
}

fn usd_context(id: &str) -> UsageLogContext {
    UsageLogContext {
        share_id: Some(LIMITED_SHARE.into()),
        user_email: Some(LIMITED_USER.into()),
        request_id: Some(id.into()),
        started_at_ms: Some(now_ms_i64() as u128 + 1),
        attempt_count: Some(1),
        ..Default::default()
    }
}

fn usd_log(context: &UsageLogContext, tokens: u64) -> UsageLog {
    let mut log = UsageLog::new(
        AppKind::Codex,
        "cap-provider".into(),
        "Capability provider".into(),
        ProviderType::Codex,
        200,
        1,
        UsageModelMetadata {
            model: Some("model".into()),
            actual_model: Some("model".into()),
            ..Default::default()
        },
        TokenUsage {
            input_tokens: Some(tokens),
            output_tokens: Some(0),
            total_tokens: Some(tokens),
            ..Default::default()
        },
    );
    log.apply_context(context.clone());
    log.include_in_share_counters();
    log
}

/// Another process or a long cleanup owning the only write lock.
fn hold_write_lock(state: &ServerState) -> rusqlite::Connection {
    let conn =
        rusqlite::Connection::open(accounting_sqlite::database_path(&state.config_dir)).unwrap();
    conn.execute_batch("PRAGMA busy_timeout=5000; BEGIN IMMEDIATE")
        .unwrap();
    conn
}

const TEN_TOKENS: crate::domain::usage::value_pricing::RiskEstimate =
    crate::domain::usage::value_pricing::RiskEstimate {
        input_tokens: 10,
        output_tokens: 10,
    };

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn accounting_a_held_write_lock_delays_a_request_briefly_and_its_usage_counts_once() {
    let state = usd_limited_state().await;
    let lock = hold_write_lock(&state);
    let begun = std::time::Instant::now();
    let mut context = usd_context("during-lock");
    let (invocation, in_flight) = state
        .validate_and_acquire_share_invocation_with_value_text(
            LIMITED_SHARE,
            AppKind::Codex,
            Some(LIMITED_USER),
            now_ms_i64(),
            true,
        )
        .await
        .unwrap();
    state
        .begin_share_quota_usage(AppKind::Codex, &mut context)
        .await
        .unwrap();
    let admitted = state
        .admit_share_value_text(&context, "model", Some("standard"), TEN_TOKENS, true)
        .await
        .unwrap();
    let waited = begun.elapsed();
    assert!(admitted.is_none(), "the admission could not be stored");
    assert!(waited < Duration::from_secs(5), "waited {waited:?}");
    lock.execute_batch("ROLLBACK").unwrap();
    drop(lock);
    state.push_usage_log(usd_log(&context, 30)).await.unwrap();
    drop((invocation, in_flight));
    // The late admission is stored in the background and settled from the usage
    // that was recorded before it.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let status = usd_limited_status(&state).await;
        if status.observed_picos == "30000000" && status.pending_risk_picos == "0" {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{status:?}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    state.recover_usage(None).await;
    let saved = state
        .usage_snapshot()
        .await
        .find_request("during-lock")
        .unwrap()
        .unwrap();
    assert_eq!(saved.quota_tokens(), 30);
    let shares = state.shares.read().await;
    let usage = &shares.get(LIMITED_SHARE).unwrap().user_grants[LIMITED_USER].usage;
    assert_eq!(
        (usage.lifetime.tokens_used, usage.lifetime.requests_count),
        (30, 1)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn accounting_a_used_up_allowance_still_refuses_while_the_database_is_locked() {
    use crate::domain::usage::value_pricing::{ValueQuotaRejection, ValueQuotaRejectionKind};
    let state = usd_limited_state().await;
    let context = usd_context("uses-everything");
    let guard = state
        .admit_share_value_text(&context, "model", Some("standard"), TEN_TOKENS, true)
        .await
        .unwrap()
        .unwrap();
    guard.mark_sent();
    state
        .push_usage_log(usd_log(&context, 1_500_000))
        .await
        .unwrap();
    drop(guard);
    let lock = hold_write_lock(&state);
    let error = state
        .admit_share_value_text(
            &usd_context("over-the-limit"),
            "model",
            Some("standard"),
            TEN_TOKENS,
            true,
        )
        .await
        .err()
        .expect("a used-up allowance is not an accounting fault");
    assert_eq!(
        error.downcast_ref::<ValueQuotaRejection>().map(|r| r.kind),
        Some(ValueQuotaRejectionKind::Exhausted)
    );
    drop(lock);
}

#[tokio::test]
async fn accounting_usage_the_database_refused_is_kept_and_recorded_later_once() {
    let state = capability_test_state().await;
    let dir = state.config_dir.clone();
    let conn = rusqlite::Connection::open(accounting_sqlite::database_path(&dir)).unwrap();
    conn.execute_batch("CREATE TRIGGER refuse_usage BEFORE INSERT ON usage_records BEGIN SELECT RAISE(ABORT, 'injected failure'); END;").unwrap();
    let mut context = UsageLogContext {
        share_id: Some("cap-share".into()),
        user_email: Some("owner@example.com".into()),
        request_id: Some("kept-in-memory".into()),
        ..Default::default()
    };
    // The opening cannot be stored either, and the request goes on.
    state
        .begin_share_quota_usage(AppKind::Codex, &mut context)
        .await
        .unwrap();
    let log = metered_log("kept-in-memory");
    assert!(state.push_usage_log(log.clone()).await.is_err());
    assert!(state.usage_recovery.has_issues("cap-share"));
    // Other requests of the same user are still allowed.
    assert!(state
        .validate_and_acquire_share_invocation(
            "cap-share",
            AppKind::Codex,
            Some("owner@example.com"),
            now_ms_i64(),
        )
        .await
        .is_ok());
    // A later update of the same request starts from the kept record.
    assert!(state
        .update_usage_log("kept-in-memory", |log| {
            assert_eq!(log.quota_tokens(), 15);
            log.output_tokens = Some(9);
            log.usage_revision += 1;
        })
        .await
        .is_err());
    conn.execute_batch("DROP TRIGGER refuse_usage").unwrap();
    state.recover_usage(Some("cap-share")).await;
    state.recover_usage(Some("cap-share")).await;
    let saved = state
        .usage_snapshot()
        .await
        .find_request("kept-in-memory")
        .unwrap()
        .unwrap();
    assert_eq!(saved.quota_tokens(), 19);
    assert!(
        !state.usage_recovery.has_issues("cap-share"),
        "{} {:?}",
        state.usage_recovery.diagnostics("cap-share"),
        accounting_sqlite::counters::verify_terminal(&dir, "kept-in-memory", false).err()
    );
    let shares = state.shares.read().await;
    let share = shares.get("cap-share").unwrap();
    assert_eq!((share.tokens_used, share.requests_count), (42 + 19, 1));
}

/// The opening waits in memory; the finished record is stored at once and
/// replaces it, so nothing is left to review.
#[tokio::test]
async fn accounting_a_stored_result_clears_the_incident_of_its_failed_opening() {
    let state = capability_test_state().await;
    let dir = state.config_dir.clone();
    let conn = rusqlite::Connection::open(accounting_sqlite::database_path(&dir)).unwrap();
    conn.execute_batch("CREATE TRIGGER refuse_usage BEFORE INSERT ON usage_records BEGIN SELECT RAISE(ABORT, 'injected failure'); END;").unwrap();
    let mut log = metered_log("late-opening");
    let mut opening = log.clone();
    opening.usage_state = UsageState::Pending;
    opening.outcome = UsageOutcome::Pending;
    opening.completed_at_ms = 0;
    opening.input_tokens = None;
    opening.output_tokens = None;
    opening.total_tokens = None;
    opening.share_counter_tokens = None;
    assert!(state.push_usage_log(opening).await.is_err());
    assert!(state.usage_recovery.has_issues("cap-share"));
    conn.execute_batch("DROP TRIGGER refuse_usage").unwrap();
    log.usage_revision += 1;
    state.push_usage_log(log).await.unwrap();
    assert!(!state.usage_recovery.has_issues("cap-share"));
    assert!(accounting_sqlite::counters::stored_issues(&dir)
        .unwrap()
        .is_empty());
    let shares = state.shares.read().await;
    let share = shares.get("cap-share").unwrap();
    assert_eq!((share.tokens_used, share.requests_count), (42 + 15, 1));
}

/// The incident of 2026-12-30: the request was never sent, but its failed
/// first write was reported as unconfirmed usage and paused the owner.
#[tokio::test]
async fn accounting_a_failed_write_without_any_usage_clears_by_itself() {
    let state = capability_test_state().await;
    let mut log = metered_log("never-sent");
    log.usage_state = UsageState::Missing;
    log.outcome = UsageOutcome::InternalError;
    log.status_code = 503;
    log.stream_status = None;
    log.is_streaming = false;
    log.input_tokens = None;
    log.output_tokens = None;
    log.total_tokens = None;
    log.share_counter_tokens = None;
    let mut first = log.clone();
    first.usage_state = UsageState::Pending;
    first.outcome = UsageOutcome::Pending;
    first.completed_at_ms = 0;
    state
        .failed_usage(&first, &anyhow::anyhow!("database is locked"), "commit")
        .await;
    log.usage_revision += 1;
    state.push_usage_log(log.clone()).await.unwrap();
    // As found in production: the refusal was stored as a fresh record of the
    // same revision, started a moment earlier and without the account cycle.
    let mut refused = first.clone();
    refused.request_id = "refused-afresh".into();
    refused.usage_revision = 1;
    refused.quota_attribution = Some(crate::domain::usage::quota_ledger::QuotaAttribution {
        source_ref: "source".into(),
        source_epoch: 1,
        bucket_id: "shared_weekly".into(),
        started_at_ms: refused.started_at_ms as i64,
    });
    state
        .failed_usage(&refused, &anyhow::anyhow!("injected fault"), "commit")
        .await;
    assert!(state.usage_recovery.has_issues("cap-share"));
    let mut result = log.clone();
    result.request_id = refused.request_id.clone();
    result.usage_revision = 1;
    result.started_at_ms = refused.started_at_ms - 1;
    result.quota_attribution = None;
    result.failure_kind = Some("QUOTA_LEDGER_UNAVAILABLE".into());
    state.push_usage_log(result).await.unwrap();
    state.recover_usage(Some("cap-share")).await;
    assert!(!state.usage_recovery.has_issues("cap-share"));
    // A second request was lost entirely and is older than a day.
    let mut lost = first.clone();
    lost.request_id = "lost-long-ago".into();
    lost.started_at_ms -= 25 * 3_600_000;
    state
        .failed_usage(&lost, &anyhow::anyhow!("database is locked"), "commit")
        .await;
    // A third one was lost just now. Its record may still arrive, but only
    // from this process.
    state.recover_usage(Some("cap-share")).await;
    assert!(!state.usage_recovery.has_issues("cap-share"));
    let mut recent = first.clone();
    recent.request_id = "lost-just-now".into();
    state
        .failed_usage(&recent, &anyhow::anyhow!("injected fault"), "commit")
        .await;
    state.recover_usage(Some("cap-share")).await;
    assert!(state.usage_recovery.has_issues("cap-share"));
    let dir = state.config_dir.clone();
    drop(state);
    let state = test_state_at(dir.clone());
    assert!(state.usage_recovery.has_issues("cap-share"));
    let share = state.shares.read().await.get("cap-share").unwrap().clone();
    let details = state
        .usage_recovery
        .share_diagnostics(&share, &state.usage_snapshot().await);
    assert_eq!(details["blockedUserCount"], 0);
    assert!(state
        .validate_and_acquire_share_invocation(
            "cap-share",
            AppKind::Codex,
            Some("owner@example.com"),
            now_ms_i64(),
        )
        .await
        .is_ok());
    state.recover_usage(Some("cap-share")).await;
    assert!(!state.usage_recovery.has_issues("cap-share"));
    assert!(accounting_sqlite::counters::stored_issues(&dir)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn accounting_ledger_reviews_never_refuse_but_a_used_up_allowance_does() {
    use crate::domain::usage::value_pricing::{ValueQuotaRejection, ValueQuotaRejectionKind};
    let state = usd_limited_state().await;
    let admit = |id: &'static str, tokens: u64| {
        let state = state.clone();
        async move {
            let context = usd_context(id);
            let Some(guard) = state
                .admit_share_value_text(&context, "model", Some("standard"), TEN_TOKENS, true)
                .await?
            else {
                let fault = state
                    .admit_share_value_request_now(
                        &context,
                        "model",
                        Some("standard"),
                        TEN_TOKENS,
                        true,
                        None,
                    )
                    .await
                    .err();
                panic!("{id}: the USD ledger did not admit the request: {fault:?}");
            };
            guard.mark_sent();
            state
                .push_usage_log(usd_log(&context, tokens))
                .await
                .unwrap();
            anyhow::Ok(())
        }
    };
    admit("healthy", 100).await.unwrap();
    let conn =
        rusqlite::Connection::open(accounting_sqlite::database_path(&state.config_dir)).unwrap();
    // A restored backup waits for the owner's review.
    accounting_sqlite::value_quota::write_restore_fence(&state.config_dir).unwrap();
    admit("after-restore", 100).await.unwrap();
    // Damaged day totals are rebuilt from the attempts, by an admission and by
    // the settlement of a request that is already running.
    let damage = || {
        let changed = conn.execute(
            "UPDATE value_quota_checkpoints SET payload_sha256='corrupt'",
            [],
        );
        assert!(changed.unwrap() > 0);
    };
    damage();
    admit("after-corruption", 100).await.unwrap();
    let context = usd_context("damaged-while-running");
    let guard = state
        .admit_share_value_text(&context, "model", Some("standard"), TEN_TOKENS, true)
        .await
        .unwrap()
        .unwrap();
    guard.mark_sent();
    damage();
    state.push_usage_log(usd_log(&context, 100)).await.unwrap();
    let status = usd_limited_status(&state).await;
    assert_eq!(status.observed_picos, "400000000", "{status:?}");
    assert_eq!(status.pending_risk_picos, "0", "{status:?}");
    // The history is incomplete.
    conn.execute("DELETE FROM value_quota_coverage", [])
        .unwrap();
    admit("after-gap", 1_500_000).await.unwrap();
    let error = admit("over-the-limit", 1).await.unwrap_err();
    assert_eq!(
        error.downcast_ref::<ValueQuotaRejection>().map(|r| r.kind),
        Some(ValueQuotaRejectionKind::Exhausted),
        "{error:#}"
    );
}

/// The owner's way out while the quota ledger waits for an answer: lifting a
/// limit has nothing to convert and nothing to verify.
#[tokio::test]
async fn accounting_a_limit_can_be_lifted_while_the_ledger_has_an_incident() {
    let state = usd_limited_state().await;
    let mut lost = metered_log("lost-write");
    lost.usage_state = UsageState::Pending;
    lost.outcome = UsageOutcome::Pending;
    lost.completed_at_ms = 0;
    state
        .failed_usage(&lost, &anyhow::anyhow!("database is locked"), "commit")
        .await;
    assert!(state
        .usage_recovery
        .usage_unverified(LIMITED_SHARE, Some(LIMITED_USER)));
    let share = state.shares.read().await.get(LIMITED_SHARE).cloned();
    let share = share.unwrap();
    let limited = share.user_grants[LIMITED_USER].policy.clone();
    let mut unlimited = limited.clone();
    unlimited.value_quota = None;
    let preview = |policy: &crate::domain::sharing::router_contract::ShareUserPolicy| {
        state.preview_share_value_quota(
            LIMITED_SHARE,
            share.config_revision,
            BTreeMap::from([(LIMITED_USER.to_string(), policy.clone())]),
        )
    };
    let offered = preview(&unlimited).await.unwrap();
    assert_eq!(offered["ready"], true, "{offered}");
    assert_eq!(offered["capabilityReady"], true, "{offered}");
    assert!(offered["rows"][0]["conversionRequired"].is_null());
    let mut tokens = unlimited.clone();
    tokens.token_limit = Some(1_000);
    // Changing the unit needs the exact usage; the storage itself is fine.
    let converted = preview(&tokens).await.unwrap();
    assert_eq!(converted["ready"], false, "{converted}");
    assert_eq!(converted["capabilityReady"], true, "{converted}");
    // Another amount in the same unit and period carries nothing over.
    let mut raised = limited.clone();
    raised.value_quota.as_mut().unwrap().limit_usd_micros = "2000000".into();
    let offered = preview(&raised).await.unwrap();
    assert_eq!(offered["ready"], true, "{offered}");
    assert_eq!(offered["capabilityReady"], true, "{offered}");

    let set = |policy: crate::domain::sharing::router_contract::ShareUserPolicy| {
        state.mutate_shares_immediate(move |store| {
            let share = store.shares.iter_mut().find(|s| s.id == LIMITED_SHARE);
            let grant = share.unwrap().user_grants.get_mut(LIMITED_USER).unwrap();
            grant.policy = policy;
        })
    };
    set(tokens).await.unwrap_err();
    set(raised).await.unwrap();
    set(unlimited.clone()).await.unwrap();
    let saved = accounting_sqlite::load_authoritative(&state.config_dir).unwrap();
    let grant = &saved.shares.get(LIMITED_SHARE).unwrap().user_grants[LIMITED_USER];
    assert_eq!(grant.policy, unlimited);
    assert!(grant.pending_value_quota.is_none());
    // Setting an amount again still goes through the signed conversion.
    set(limited).await.unwrap_err();
}

/// The journal kept the incident of an opening whose request finished later
/// (its removal was lost, for example with the database locked). A restart
/// must not bring back a review nobody can finish.
#[tokio::test]
async fn accounting_a_reloaded_incident_of_an_empty_first_record_clears_by_itself() {
    let state = capability_test_state().await;
    let log = metered_log("journal-leftover");
    let mut opening = log.clone();
    opening.usage_state = UsageState::Pending;
    opening.outcome = UsageOutcome::Pending;
    opening.completed_at_ms = 0;
    opening.input_tokens = None;
    opening.output_tokens = None;
    opening.total_tokens = None;
    opening.share_counter_tokens = None;
    opening.usage_revision = 1;
    let mut finished = log;
    finished.usage_revision = 2;
    state.push_usage_log(finished).await.unwrap();
    state
        .failed_usage(&opening, &anyhow::anyhow!("lost"), "commit")
        .await;
    assert!(state.usage_recovery.has_issues("cap-share"));
    state.recover_usage(Some("cap-share")).await;
    assert!(
        !state.usage_recovery.has_issues("cap-share"),
        "{}",
        state.usage_recovery.diagnostics("cap-share")
    );
    assert!(
        accounting_sqlite::counters::stored_issues(&state.config_dir)
            .unwrap()
            .is_empty()
    );
}

/// A locked database also refuses the incident itself. That is no reason to
/// distrust the whole store until a restart.
#[tokio::test]
async fn accounting_an_incident_the_journal_refused_is_written_once_it_can_be() {
    let state = capability_test_state().await;
    let dir = state.config_dir.clone();
    let conn = rusqlite::Connection::open(accounting_sqlite::database_path(&dir)).unwrap();
    conn.execute_batch("CREATE TRIGGER refuse_journal BEFORE INSERT ON meta WHEN NEW.key GLOB 'quota_issue:*' BEGIN SELECT RAISE(ABORT, 'injected failure'); END;").unwrap();
    let mut lost = metered_log("journal-refused");
    lost.usage_state = UsageState::Pending;
    lost.completed_at_ms = 0;
    state
        .failed_usage(&lost, &anyhow::anyhow!("lost"), "commit")
        .await;
    assert!(state.usage_recovery.has_issues("cap-share"));
    assert!(!state.quota_usage_is_degraded());
    let stored = || {
        accounting_sqlite::counters::stored_issues(&dir)
            .unwrap()
            .len()
    };
    state.recover_usage(Some("cap-share")).await;
    assert_eq!(stored(), 0);
    conn.execute_batch("DROP TRIGGER refuse_journal").unwrap();
    state.recover_usage(Some("cap-share")).await;
    assert_eq!(stored(), 1);
    assert!(state.usage_recovery.has_issues("cap-share"));
    assert!(!state.quota_usage_is_degraded());
}

/// A request that went on without its USD admission has no cost evidence. The
/// review ends with the window the cost belonged to.
#[tokio::test]
async fn accounting_missing_cost_evidence_is_reviewed_only_in_its_own_window() {
    let state = usd_limited_state().await;
    let mut finished = metered_log("no-evidence");
    finished.started_at_ms -= 2 * 86_400_000;
    finished.quota_attribution.as_mut().unwrap().started_at_ms = finished.started_at_ms as i64;
    let mut opening = finished.clone();
    opening.usage_state = UsageState::Pending;
    opening.completed_at_ms = 0;
    opening.input_tokens = None;
    opening.output_tokens = None;
    opening.total_tokens = None;
    opening.share_counter_tokens = None;
    opening.usage_revision = 1;
    finished.usage_revision = 2;
    state.push_usage_log(finished).await.unwrap();
    state
        .failed_usage(&opening, &anyhow::anyhow!("lost"), "commit")
        .await;
    // A lifetime allowance still misses this cost.
    state.recover_usage(Some(LIMITED_SHARE)).await;
    assert!(state.usage_recovery.has_issues(LIMITED_SHARE));
    let day = crate::domain::sharing::router_contract::ShareTokenPeriod::Day;
    state
        .shares
        .write()
        .await
        .shares
        .iter_mut()
        .filter_map(|share| share.user_grants.get_mut(LIMITED_USER))
        .for_each(|grant| grant.policy.token_period = day);
    state.recover_usage(Some(LIMITED_SHARE)).await;
    assert!(
        !state.usage_recovery.has_issues(LIMITED_SHARE),
        "{}",
        state.usage_recovery.diagnostics(LIMITED_SHARE)
    );
}

#[tokio::test]
async fn accounting_identifies_token_market_buyers_before_generation() {
    let state = capability_test_state().await;
    for market in [false, true] {
        if market {
            state
                .mutate_shares_immediate(|store| {
                    let share = store
                        .shares
                        .iter_mut()
                        .find(|s| s.id == "cap-share")
                        .unwrap();
                    let grant = share.user_grants.get_mut("owner@example.com").unwrap();
                    grant.role = "token_market".into();
                })
                .await
                .unwrap();
        }
        let mut context = UsageLogContext {
            share_id: Some("cap-share".into()),
            user_email: Some("owner@example.com".into()),
            ..Default::default()
        };
        state
            .begin_share_quota_usage(AppKind::Codex, &mut context)
            .await
            .unwrap();
        assert_eq!(context.market_managed, market);
    }
}
