use super::*;
use crate::state::tests::{
    active_codex_test_provider, isolate_reset_test_http, test_state, test_state_at,
};
use axum::{
    http::{HeaderMap, StatusCode, Uri},
    routing::{get, post},
    Json, Router,
};
use std::sync::atomic::{AtomicUsize, Ordering};

const ORG: &str = "20000000-aaaa-4aaa-aaaa-000000000001";
const ACCOUNT: &str = "10000000-aaaa-4aaa-aaaa-000000000001";
const STATUS: &str = "claude_limit_reset_status";
const CONSUME: &str = "claude_limit_reset_consume";

async fn fixture(
    response: Value,
) -> (
    ServerState,
    ClaudeResetCommand,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let state = test_state();
    isolate_reset_test_http(&state).await;
    state.mutate_accounts_immediate(|store|{
        store.upsert(serde_json::from_value(json!({
            "id":"acct","providerType":"claude_oauth","accessToken":"test-access","tokenType":"Bearer",
            "expiresAt":now_ms_i64()+86_400_000,"scopes":["user:inference","user:profile"],
            "profile":{"accountUUID":ACCOUNT,"organizationUUID":ORG}
        })).unwrap());
    }).await.unwrap();
    let mut provider = active_codex_test_provider("p1", "acct");
    let meta = provider.meta.as_mut().unwrap();
    meta.provider_type = Some("claude_oauth".into());
    meta.auth_binding.as_mut().unwrap().auth_provider = Some("claude_oauth".into());
    let stored = state
        .upsert_provider_command(
            AppKind::Claude,
            provider,
            Some(ProfileId::parse("claude.official_oauth").unwrap()),
            None,
            None,
            BTreeMap::new(),
        )
        .await
        .unwrap()
        .unwrap();
    let args = ClaudeResetCommand {
        provider_id: "p1".into(),
        expected_revision: stored.resource.revision,
        account_id: "acct".into(),
        auth_identity_generation: 1,
        force: true,
        prepare: true,
        operation_id: None,
        confirmation_token: None,
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    state.claude_resets.upstream.set(origin).unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let posts = calls.clone();
    let routes=Router::new()
        .route("/api/oauth/usage",get(|uri:Uri,h:HeaderMap|async move{
            assert_eq!(uri.query(),Some("cedar_ember=1&skip_spend=1"));
            assert_eq!(h["authorization"],"Bearer test-access");
            assert_eq!(h["anthropic-beta"],"oauth-2025-04-20");
            assert!(h["user-agent"].to_str().unwrap().starts_with("claude-cli/"));
            Json(json!({"cedar_ember":{"eligible":true,"at_limit":true,"next_grant_id":"secret_id",
                "grants":[{"id":"secret_id","label":"Full reset","resets_left":1,"clears":["five_hour","seven_day"],"usable_now":true}]}}))
        }))
        .route("/api/oauth/profile",get(||async {Json(json!({"organization":{"uuid":ORG},"account":{"uuid":ACCOUNT}}))}))
        .route(&format!("/api/organizations/{ORG}/reset_rate_limits"),post(move |Json(body):Json<Value>|{
            let posts=posts.clone();
            let response=response.clone();
            async move{
                posts.fetch_add(1,Ordering::SeqCst);
                if response["delay"]==true {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                }
                assert_eq!(body["program"],"cedar_ember");
                assert_eq!(body["grant_id"],"secret_id");
                assert!(Uuid::parse_str(body["request_id"].as_str().unwrap()).is_ok());
                assert_eq!(body.as_object().unwrap().len(),3);
                (if response.is_null(){StatusCode::BAD_GATEWAY}else{StatusCode::OK},Json(response))
            }
        }));
    let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    (state, args, calls, task)
}

async fn prepare(state: &ServerState, args: &ClaudeResetCommand) -> ClaudeResetCommand {
    let view = state.claude_reset(STATUS, args.clone()).await.unwrap();
    assert_eq!(view["status"]["redeemableCount"], 1);
    for private in ["secret_id", "test-access", ORG, ACCOUNT] {
        assert!(!view.to_string().contains(private));
    }
    let mut request = args.clone();
    request.confirmation_token = Some(view["confirmationToken"].as_str().unwrap().into());
    request.operation_id = Some(Uuid::new_v4().to_string());
    request
}

#[tokio::test]
async fn disconnect_cannot_cancel_receipt_or_trigger_another_redemption() {
    let (state, args, posts, task) =
        fixture(json!({"result":"reset","cleared":["five_hour"],"delay":true})).await;
    let mut read = args.clone();
    read.prepare = false;
    assert!(state.claude_reset(STATUS, read).await.unwrap()["confirmationToken"].is_null());
    let prepared = prepare(&state, &args).await;
    let operation = prepared.operation_id.clone().unwrap();
    let mut get = args;
    get.operation_id = Some(operation);
    let s = state.clone();
    let request = tokio::spawn(async move { s.claude_reset(CONSUME, prepared).await });
    tokio::time::timeout(Duration::from_secs(4), async {
        while posts.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        request.abort();
        loop {
            let stored = state
                .claude_reset("get_claude_limit_reset_operation", get.clone())
                .await
                .unwrap();
            if stored["outcome"] == "reset" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        state.claude_reset(CONSUME, get).await.unwrap()["outcome"],
        "reset"
    );
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    task.abort();
    let path = state.config_dir.clone();
    drop(state);
    let _ = std::fs::remove_dir_all(path);
}

#[tokio::test]
async fn one_post_duplicate_confirmation_and_replay_after_restart() {
    let (state, args, posts, task) =
        fixture(json!({"result":"reset","cleared":["five_hour"],"unused":"secret_id"})).await;
    let path = state.config_dir.clone();
    let first = prepare(&state, &args).await;
    let concurrent = prepare(&state, &args).await;
    let (one, two) = tokio::join!(
        state.claude_reset(CONSUME, first.clone()),
        state.claude_reset(CONSUME, first.clone())
    );
    let one = one.unwrap();
    assert_eq!(one, two.unwrap());
    assert_eq!(one["outcome"], "reset");
    assert_eq!(one["cycleAdvanced"], false);
    assert!(state.claude_reset(CONSUME, concurrent).await.is_err());
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    assert!(!one.to_string().contains("secret_id"));
    let history = state
        .claude_reset("list_claude_limit_reset_operations", args)
        .await
        .unwrap();
    assert_eq!(history["operations"][0], one);
    task.abort();
    drop(state);
    let restarted = test_state_at(path.clone());
    isolate_reset_test_http(&restarted).await;
    restarted
        .claude_resets
        .upstream
        .set("http://127.0.0.1:9".into())
        .unwrap();
    assert_eq!(restarted.claude_reset(CONSUME, first).await.unwrap(), one);
    drop(restarted);
    let _ = std::fs::remove_dir_all(path);
}

#[tokio::test]
async fn ambiguous_response_never_replays_or_promotes_snapshot() {
    let (state, args, posts, task) = fixture(Value::Null).await;
    let first = prepare(&state, &args).await;
    let mut stale = first.clone();
    stale.expected_revision += 1;
    assert_eq!(
        state.claude_reset(CONSUME, stale).await.unwrap_err(),
        CHANGED
    );
    assert_eq!(posts.load(Ordering::SeqCst), 0);
    let result = state.claude_reset(CONSUME, first.clone()).await.unwrap();
    assert_eq!(result["outcome"], "unknown");
    assert_eq!(
        state.claude_reset(CONSUME, first.clone()).await.unwrap(),
        result
    );
    let check = state
        .claude_reset("recheck_claude_limit_reset_operation", first)
        .await
        .unwrap();
    assert!(check["current"]["confirmationToken"].is_null());
    assert_eq!(check["current"]["blocked"], true);
    assert_eq!(check["current"]["status"]["redeemableCount"], 0);
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    task.abort();
    let path = state.config_dir.clone();
    drop(state);
    let _ = std::fs::remove_dir_all(path);
}

#[test]
fn only_confirmed_shared_weekly_clear_advances_once_and_preserves_the_natural_end() {
    use crate::domain::sharing::quota_cycle::{QuotaSourceFence, QuotaWindowObservation};
    let mut shares = ShareStore::default();
    let mut input = crate::state::tests::router_sync_share_input("quota-share", "p1");
    input.app = AppKind::Claude;
    input.provider_type = CLAUDE;
    shares.upsert(input).unwrap();
    let mut usage = UsageStore::default();
    let b = Binding {
        owner: "a".into(),
        generation: 1,
        incarnation: 2,
        source: Some("source".into()),
    };
    let fence = QuotaSourceFence {
        identity_generation: 1,
        account_incarnation: 2,
        ..Default::default()
    };
    let ledger = &mut shares.quota_cycle_ledger;
    let source = ledger
        .register_source(
            "source".into(),
            "claude_oauth".into(),
            "shared_weekly".into(),
            fence.clone(),
        )
        .unwrap();
    ledger
        .observe(
            &source,
            &fence,
            &QuotaWindowObservation {
                bucket_id: "shared_weekly".into(),
                starts_at_ms: Some(1000),
                ends_at_ms: 10000,
                duration_ms: None,
                observed_at_ms: 2000,
                basis: QuotaTimeBasis::UpstreamWindow,
            },
        )
        .unwrap();
    shares
        .quota_cycle_sources
        .insert("quota-share".into(), source.clone());
    usage.quota_ledger.begin_collection(&source, 0);
    shares.claude_reset_operations.insert(
        "op".into(),
        Operation {
            id: "op".into(),
            owner: "a".into(),
            organization: "org".into(),
            grant: "grant".into(),
            request_id: "request".into(),
            created_at_ms: 3000,
            expires_at_ms: None,
            outcome: "dispatched".into(),
            cleared: vec![],
            cooldown_until_ms: None,
            finished_at_ms: None,
            cycle_advanced: false,
        },
    );
    for (window, verified, at, advanced) in [
        ("five_hour", true, 4000, false),
        ("seven_day_overage_included", true, 4000, false),
        ("seven_day", false, 4000, false),
        ("seven_day", true, 10000, false),
        ("seven_day", true, 4000, true),
    ] {
        let mut store = shares.clone();
        let receipt = Receipt {
            outcome: "reset".into(),
            cleared: vec![window.into()],
            cooldown_until_ms: None,
        };
        let op =
            persist_receipt(&mut store, &usage, &b, "op", receipt.clone(), at, verified).unwrap();
        assert_eq!(op["cycleAdvanced"], advanced);
        assert_eq!(
            op,
            persist_receipt(&mut store, &usage, &b, "op", receipt, at + 1, verified).unwrap()
        );
        let cycle = store
            .quota_cycle_ledger
            .source(&source)
            .unwrap()
            .cycle
            .as_ref()
            .unwrap();
        assert_eq!(cycle.starts_at_ms, if advanced { 4000 } else { 1000 });
        assert_eq!(cycle.ends_at_ms, Some(10000));
    }
}

#[tokio::test]
async fn gateway_recovery_requires_matching_receipt_binding_and_post_reset_quota() {
    let (state, args, posts, task) =
        fixture(json!({"result":"reset","cleared":["five_hour"]})).await;
    let mut share = crate::state::tests::share("gateway", true, true, "active");
    share.app = AppKind::Claude;
    share.provider_type = CLAUDE;
    state
        .mutate_shares_immediate(|store| store.shares.push(share.clone()))
        .await
        .unwrap();

    let at = now_ms_i64() - 1000;
    state
        .mark_account_rate_limited_until_if_current(
            "acct",
            CLAUDE,
            1,
            at + 1_800_000,
            AccountRateLimitReason::ClaudeSharedWindow {
                observed: at,
                five_hour: true,
                seven_day: false,
            },
        )
        .await
        .unwrap();
    let rejection = state
        .claude_shared_limit_signal("gateway", Some(("p1", "acct", 1)))
        .await
        .unwrap();
    assert!(rejection.0.starts_with(&format!("5h:{at}:")));
    assert_eq!(
        state
            .claude_shared_limit_signal("gateway", None)
            .await
            .unwrap()
            .0,
        rejection.0
    );
    assert!(state
        .claude_shared_limit_signal("gateway", Some(("p1", "acct", 2)))
        .await
        .is_none());
    assert!(state
        .claude_shared_limit_signal("gateway", Some(("other", "acct", 1)))
        .await
        .is_none());

    let request = prepare(&state, &args).await;
    assert_eq!(
        state.claude_reset(CONSUME, request).await.unwrap()["outcome"],
        "reset"
    );
    let providers = state.providers.read().await.clone();
    let mut accounts = state.accounts.read().await.clone();
    let mut journal = state.shares.read().await.clone();
    let end = journal
        .claude_reset_operations
        .values()
        .next()
        .unwrap()
        .finished_at_ms
        .unwrap();
    tokio::time::sleep(Duration::from_millis(2)).await;
    let now = now_ms_i64();
    let proof = |accounts: &AccountStore, journal: &ShareStore| {
        recovery_for_share(&share, &providers, accounts, journal, now)
    };
    assert!(proof(&accounts, &journal).is_none());
    let acct = &mut accounts.accounts[0];
    acct.rate_limited_until = None;
    acct.last_refresh_error = None;
    acct.quota = Some(
        serde_json::from_value(json!({"success":true,"tiers":[
            {"name":"five_hour","utilization":0.0}, {"name":"seven_day","utilization":0.0}
        ]}))
        .unwrap(),
    );
    acct.quota_refreshed_at = Some(end);
    assert!(proof(&accounts, &journal).is_none());
    // Apply a real quota update. A later reading must clear the matching
    // account hold before any signed recovery can be built.
    let before = state.accounts.read().await.accounts[0].clone();
    let after = state
        .mutate_accounts_immediate(|store| {
            store
                .mark_refresh_success(
                    "acct",
                    AccountRefreshUpdate {
                        quota: accounts.accounts[0].quota.clone(),
                        quota_refreshed_at: Some(now),
                        ..Default::default()
                    },
                )
                .unwrap()
        })
        .await
        .unwrap();
    assert!(after.rate_limited_until.is_none());
    assert!(state.has_new_claude_recovery(&before, &after).await);
    assert!(!state.has_new_claude_recovery(&after, &after).await);
    assert!(state
        .refresh_account_runtime_metadata_if_changed(&before, &after)
        .await
        .unwrap());
    accounts = state.accounts.read().await.clone();
    let evidence = proof(&accounts, &journal).unwrap();
    assert!(evidence.five_hour && !evidence.seven_day);
    assert_eq!(
        evidence.binding,
        rejection.0.split(':').next_back().unwrap()
    );
    crate::state::tests::configure_registered_test_router(
        &state,
        "http://127.0.0.1:9",
        "claude-test",
    )
    .await;
    let ids = BTreeSet::from([share.id.clone()]);
    let legacy = build_router_share_upsert_ops_with_policy(&state, &ids, true)
        .await
        .unwrap();
    assert!(legacy[0].claude_limit_recovery.is_none());
    state
        .record_router_quota_capability(
            &state.config_snapshot().await,
            client::RouterShareCapabilities {
                share_contract_version: 16,
                capabilities: vec!["claudeLimitRecoveryV1".into()],
            },
        )
        .await;
    let ops = build_router_share_upsert_ops_with_policy(&state, &ids, true)
        .await
        .unwrap();
    assert_eq!(ops[0].claude_limit_recovery.as_ref(), Some(&evidence));
    let descriptor = serde_json::to_value(&ops[0].share).unwrap();
    assert!(descriptor.get("claudeLimitRecovery").is_none());
    assert_eq!(descriptor["bindings"]["claude"], "p1");
    let provider = &descriptor["appProviders"]["claude"][0];
    assert_eq!(provider["providerType"], "claude_oauth");
    assert_eq!(provider["enabled"], true);
    assert_eq!(provider["quotaBlocked"], false);
    let quota = &provider["quota"];
    assert_eq!(quota["status"], "ok");
    assert_eq!(quota["availability"], "available");
    assert_eq!(quota["queriedAt"], now);
    assert_eq!(quota["tiers"][0]["label"], "5h");
    assert_eq!(quota["tiers"][0]["scope"], "account");
    assert_eq!(quota["tiers"][1]["label"], "1w");
    let wire = serde_json::to_string(&evidence).unwrap();
    for secret in [
        "acct",
        "secret_id",
        "test-access",
        ORG,
        ACCOUNT,
        "grant",
        "operationId",
    ] {
        assert!(!wire.contains(secret));
    }
    assert!(recovery_for_share(&share, &providers, &accounts, &journal, now + 1_800_000).is_none());
    accounts.accounts[0].quota.as_mut().unwrap().tiers[0].utilization = Some(1.0);
    assert!(proof(&accounts, &journal).is_none());
    accounts.accounts[0].quota.as_mut().unwrap().tiers[0].utilization = Some(0.1);
    accounts.accounts[0].auth_identity_generation += 1;
    assert!(proof(&accounts, &journal).is_none());
    accounts.accounts[0].auth_identity_generation -= 1;
    journal
        .claude_reset_operations
        .values_mut()
        .next()
        .unwrap()
        .outcome = "unknown".into();
    assert!(proof(&accounts, &journal).is_none());
    assert_eq!(posts.load(Ordering::SeqCst), 1);
    task.abort();
    let path = state.config_dir.clone();
    drop(state);
    let _ = std::fs::remove_dir_all(path);
}
