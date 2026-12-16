use super::*;
use crate::state::tests::{
    active_codex_test_account, active_codex_test_provider, isolate_reset_test_http, test_state,
    test_state_at,
};
use axum::{
    http::{HeaderMap, StatusCode},
    routing::get,
    Json, Router,
};
use std::sync::atomic::{AtomicUsize, Ordering};

const ID: &str = "reset-account";
const WORKSPACE: &str = "reset-workspace";

async fn fixture() -> (ServerState, ResetControl) {
    let state = test_state();
    isolate_reset_test_http(&state).await;
    let incarnation = state
        .mutate_accounts_immediate(|store| {
            store.upsert(active_codex_test_account(
                "other-account",
                "other-workspace",
            ));
            store
                .select_active_codex_oauth_account("other-account")
                .unwrap();
            let mut input = active_codex_test_account(ID, WORKSPACE);
            input.expires_at = Some(now_ms_i64() + 86_400_000);
            store.upsert(input);
            store.account_incarnation(ID).unwrap()
        })
        .await
        .unwrap();
    let mut revision = 0;
    for id in ["p1", "p2"] {
        let stored = state
            .upsert_provider_command(
                AppKind::Codex,
                active_codex_test_provider(id, ID),
                Some(ProfileId::parse("codex.openai_oauth").unwrap()),
                None,
                None,
                BTreeMap::new(),
            )
            .await
            .unwrap()
            .unwrap();
        if id == "p1" {
            revision = stored.resource.revision;
        }
    }
    (
        state,
        ResetControl {
            account_id: ID.into(),
            workspace: WORKSPACE.into(),
            incarnation,
            generation: 1,
            provider: Some(("p1".into(), revision)),
        },
    )
}

fn change(policy: &Value, mode: ResetMode) -> ResetPolicyChange {
    let mut change: ResetPolicyChange = serde_json::from_value(policy.clone()).unwrap();
    change.mode = mode;
    change
}

async fn enable(state: &ServerState, control: &ResetControl) -> Automatic {
    let view = state.codex_reset_policy(control).await.unwrap();
    assert_eq!(view["mode"], "before_expiry");
    assert_eq!(view["leadMinutes"], 3);
    assert!(!view.to_string().contains("reset-account-subject"));
    let (due, _) = state.scheduled_resets(&BTreeSet::new(), now_ms_i64()).await;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].1.lead, 3);
    state
        .set_codex_reset_policy(control, change(&view, ResetMode::BeforeExpiry))
        .await
        .unwrap();
    let (mut due, _) = state.scheduled_resets(&BTreeSet::new(), now_ms_i64()).await;
    assert_eq!(due.len(), 1);
    due.pop().unwrap().1
}

fn details(at: i64) -> Value {
    json!({"available_count":2,"credits":[
        {"id":"later","reset_type":"codex_rate_limits","status":"available","expires_at":at+30000},
        {"id":"first","reset_type":"codex_rate_limits","status":"available","consumable_until":at,"expires_at":at+600000}
    ]})
}

struct Mock {
    reads: Arc<AtomicUsize>,
    posts: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Mock {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn mock(state: &ServerState, payload: Value, status: StatusCode, receipt: Value) -> Mock {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    state
        .codex_reset_runtime
        .upstream
        .set(format!("http://{}/credits", listener.local_addr().unwrap()))
        .unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let posts = Arc::new(AtomicUsize::new(0));
    let r = reads.clone();
    let p = posts.clone();
    let routes = Router::new().route(
        "/credits",
        get(move |headers: HeaderMap| async move {
            assert_eq!(headers["chatgpt-account-id"], WORKSPACE);
            r.fetch_add(1, Ordering::SeqCst);
            Json(payload)
        })
        .post(
            move |headers: HeaderMap, Json(body): Json<Value>| async move {
                assert_eq!(headers["chatgpt-account-id"], WORKSPACE);
                assert_eq!(body["credit_id"], "first");
                assert!(!body["redeem_request_id"].as_str().unwrap().is_empty());
                p.fetch_add(1, Ordering::SeqCst);
                (status, Json(receipt))
            },
        ),
    );
    let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    Mock { reads, posts, task }
}

#[tokio::test]
async fn default_timer_runs_without_a_policy_write_and_explicit_opt_out_survives_restart() {
    let (state, control) = fixture().await;
    let path = state.config_dir.clone();
    for record in [
        Some(ResetPolicy::default()),
        Some(ResetPolicy {
            mode: ResetMode::Disabled,
            ..Default::default()
        }),
        None,
    ] {
        state
            .mutate_accounts_immediate(|store| {
                store.codex_reset_policies.remove(ID);
                if let Some(policy) = record {
                    store.codex_reset_policies.insert(ID.into(), policy);
                }
            })
            .await
            .unwrap();
        let view = state.codex_reset_policy(&control).await.unwrap();
        assert_eq!(view["mode"], "before_expiry");
        assert_eq!(view["policyRevision"], 0);
        let (due, _) = state.scheduled_resets(&BTreeSet::new(), now_ms_i64()).await;
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].1.lead, 3);
        assert_eq!(due[0].1.policy.owner, view["identity"]);
    }
    let view = state.codex_reset_policy(&control).await.unwrap();
    let disabled = state
        .set_codex_reset_policy(&control, change(&view, ResetMode::Disabled))
        .await
        .unwrap();
    assert_eq!(disabled["mode"], "disabled");
    drop(state);
    let state = test_state_at(path.clone());
    let control = ResetControl {
        incarnation: state
            .accounts_snapshot()
            .await
            .account_incarnation(ID)
            .unwrap(),
        ..control
    };
    let view = state.codex_reset_policy(&control).await.unwrap();
    assert_eq!(view["mode"], "disabled");
    assert!(state
        .scheduled_resets(&BTreeSet::new(), now_ms_i64())
        .await
        .0
        .is_empty());
    drop(state);
    let _ = std::fs::remove_dir_all(path);
}

#[tokio::test]
async fn authorization_is_bound_durable_and_stale_edits_fail() {
    let (state, control) = fixture().await;
    let auth = enable(&state, &control).await;
    let view = state.codex_reset_policy(&control).await.unwrap();
    assert_eq!(view["policyRevision"], 1);
    let mut wrong = change(&view, ResetMode::Disabled);
    wrong.policy_revision = 0;
    assert!(state.set_codex_reset_policy(&control, wrong).await.is_err());
    let mut wrong = change(&view, ResetMode::Disabled);
    wrong.workspace_id = "other-workspace".into();
    assert!(state.set_codex_reset_policy(&control, wrong).await.is_err());
    let mut wrong = change(&view, ResetMode::Disabled);
    wrong.lead_minutes = 0;
    assert!(state.set_codex_reset_policy(&control, wrong).await.is_err());
    let mut wrong = control.clone();
    wrong.provider.as_mut().unwrap().1 += 1;
    assert!(state.codex_reset_policy(&wrong).await.is_err());
    let mut store = state.accounts_snapshot().await;
    store.mark_refresh_success(
        ID,
        AccountRefreshUpdate {
            access_token: Some("rotated".into()),
            ..Default::default()
        },
    );
    let binding = Binding::new(
        store
            .find_for_provider(ProviderType::CodexOAuth, Some(ID))
            .unwrap(),
        &store,
    )
    .unwrap();
    assert_eq!(binding.policy(&store, false), auth.policy);
    store.delete(ID);
    store.upsert(active_codex_test_account(ID, WORKSPACE));
    let new = Binding::new(
        store
            .find_for_provider(ProviderType::CodexOAuth, Some(ID))
            .unwrap(),
        &store,
    )
    .unwrap();
    assert_ne!(binding.owner, new.owner);
    assert_eq!(new.policy(&store, false).mode, ResetMode::BeforeExpiry);
    assert_eq!(new.policy(&store, false).revision, 0);
    let path = state.config_dir.clone();
    drop(state);
    let restarted = test_state_at(path.clone());
    let (due, _) = restarted
        .scheduled_resets(&BTreeSet::new(), now_ms_i64())
        .await;
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].1.binding.owner, auth.binding.owner);
    assert_ne!(due[0].1.binding.incarnation, auth.binding.incarnation);
    let mut current = control;
    current.incarnation = due[0].1.binding.incarnation;
    restarted
        .set_codex_reset_policy(&current, change(&view, ResetMode::Disabled))
        .await
        .unwrap();
    assert!(restarted.run_reset_check(&due[0].1).await.is_err());
    drop(restarted);
    let _ = std::fs::remove_dir_all(path);
}

#[tokio::test]
async fn preflight_deadline_and_clock_changes_never_spend_from_cache() {
    let (state, control) = fixture().await;
    let auth = enable(&state, &control).await;
    let now = now_ms_i64();
    let cutoff = now + 10 * MINUTE;
    let cache = |at| {
        credits::merge_reset_credit_snapshot(
            None,
            credits::parse_reset_credit_details(&details(cutoff)),
            None,
            Some(WORKSPACE),
            at,
        )
    };
    state
        .codex_reset_runtime
        .remember(&auth.binding, &cache(now));
    let view = state.codex_reset_policy(&control).await.unwrap();
    assert_eq!(view["nextCheckAtMs"], cutoff - 5 * MINUTE);
    assert_eq!(view["nextExecutionAtMs"], cutoff - 3 * MINUTE);
    let (due, wake) = state
        .scheduled_resets(&BTreeSet::new(), now + 5 * MINUTE - 1)
        .await;
    assert!(due.is_empty());
    assert_eq!(wake, now + 5 * MINUTE);
    state
        .codex_reset_runtime
        .remember(&auth.binding, &cache(cutoff - 5 * MINUTE));
    assert!(state
        .scheduled_resets(&BTreeSet::new(), cutoff - 3 * MINUTE - 1)
        .await
        .0
        .is_empty());
    assert_eq!(
        state
            .scheduled_resets(&BTreeSet::new(), cutoff - 3 * MINUTE)
            .await
            .0
            .len(),
        1
    );
    state.codex_reset_runtime.remember(
        &auth.binding,
        &credits::merge_reset_credit_snapshot(
            None,
            credits::parse_reset_credit_details(&details(now + MINUTE)),
            None,
            Some(WORKSPACE),
            now,
        ),
    );
    let upstream = mock(
        &state,
        details(now + 60 * MINUTE),
        StatusCode::OK,
        json!({}),
    )
    .await;
    assert!(!state.run_reset_check(&auth).await.unwrap());
    assert!(!state.run_reset_check(&auth).await.unwrap());
    assert_eq!(upstream.reads.load(Ordering::SeqCst), 1);
    assert_eq!(upstream.posts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn scheduler_redeems_without_traffic_and_protects_second_credit() {
    let (state, control) = fixture().await;
    let auth = enable(&state, &control).await;
    let upstream = mock(
        &state,
        details(now_ms_i64() + MINUTE),
        StatusCode::OK,
        json!({"code":"reset","windows_reset":1}),
    )
    .await;
    spawn_codex_banked_resets(state.clone());
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if state.codex_reset_policy(&control).await.unwrap()["lastStatus"] == "confirmed" {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(!state.run_reset_check(&auth).await.unwrap());
    assert_eq!(upstream.reads.load(Ordering::SeqCst), 1);
    assert_eq!(upstream.posts.load(Ordering::SeqCst), 1);
    let view = state.codex_reset_policy(&control).await.unwrap();
    assert_eq!(view["quotaRefreshPending"], true);
    assert!(view["nextExecutionAtMs"].is_null());
    state.begin_shutdown();
}

#[tokio::test]
async fn manual_race_replays_one_durable_receipt_and_401_failure_is_unknown() {
    for (status, receipt, expected) in [
        (
            StatusCode::OK,
            json!({"code":"reset","windows_reset":1}),
            "confirmed",
        ),
        (
            StatusCode::CONFLICT,
            json!({"code":"alreadyRedeemed"}),
            "rejected",
        ),
        (
            StatusCode::UNAUTHORIZED,
            json!({"detail":"expired"}),
            "unknown",
        ),
        (StatusCode::BAD_GATEWAY, json!({}), "unknown"),
    ] {
        let (state, control) = fixture().await;
        let auth = enable(&state, &control).await;
        let upstream = mock(&state, details(now_ms_i64() + MINUTE), status, receipt).await;
        let (auto, manual) = tokio::join!(biased;state.run_reset_check(&auth),state.consume_manual_credit(control.clone(),"first","manual"));
        assert_eq!(auto.unwrap(), expected == "confirmed");
        let response = manual.unwrap();
        assert_eq!(response["operationStatus"], expected);
        assert_eq!(response["replayed"], true);
        let view = state.codex_reset_policy(&control).await.unwrap();
        assert_eq!(view["lastStatus"], expected);
        assert_eq!(view["needsReconcile"], expected == "unknown");
        assert_eq!(upstream.posts.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn automatic_checks_never_let_upstream_choose_or_use_expired_details() {
    for payload in [
        json!({"available_count":1}),
        json!({"workspace_id":"wrong","data":details(now_ms_i64()+MINUTE)}),
        json!({"detailsStale":true,"data":details(now_ms_i64()+MINUTE)}),
        json!({"credits":[{"id":"first","workspaceId":"wrong","reset_type":"codex_rate_limits","status":"available","expires_at":now_ms_i64()+MINUTE}]}),
        details(now_ms_i64() - MINUTE),
        json!({"credits":[{"reset_type":"codex_rate_limits","status":"available","expires_at":now_ms_i64()+MINUTE}]}),
    ] {
        let (state, control) = fixture().await;
        let auth = enable(&state, &control).await;
        let upstream = mock(&state, payload, StatusCode::OK, json!({})).await;
        assert!(!state.run_reset_check(&auth).await.unwrap_or(false));
        assert_eq!(upstream.reads.load(Ordering::SeqCst), 1);
        assert_eq!(upstream.posts.load(Ordering::SeqCst), 0);
        assert!(state
            .shares
            .read()
            .await
            .quota_cycle_ledger
            .operations
            .is_empty());
    }
}

#[tokio::test]
async fn legacy_share_cannot_override_the_account_and_binding_changes_cancel_timers() {
    let (state, control) = fixture().await;
    let auth = enable(&state, &control).await;
    let mut shares = ShareStore::default();
    let mut share = crate::state::tests::share("legacy", true, true, "active");
    share.auto_consume_banked_reset = true;
    shares.shares.push(share);
    let mut accounts = state.accounts_snapshot().await;
    let mut providers = state.providers_snapshot().await;
    assert!(Automatic::legacy("legacy", &providers, &accounts, &shares).is_none());
    accounts
        .codex_reset_policies
        .insert(ID.into(), ResetPolicy::default());
    assert!(Automatic::legacy("legacy", &providers, &accounts, &shares).is_none());
    accounts.codex_reset_policies.remove(ID);
    assert_eq!(
        Automatic::legacy("legacy", &providers, &accounts, &shares)
            .unwrap()
            .lead,
        60
    );
    assert!(Automatic::scheduled(auth.binding.clone(), &providers, &accounts, &shares).is_none());
    shares.shares[0].enabled = false;
    assert!(Automatic::legacy("legacy", &providers, &accounts, &shares).is_none());
    assert!(Automatic::scheduled(auth.binding.clone(), &providers, &accounts, &shares).is_none());
    accounts.codex_reset_policies.insert(ID.into(), auth.policy);
    providers.providers.clear();
    assert!(Automatic::scheduled(auth.binding, &providers, &accounts, &shares).is_none());
}

#[tokio::test]
async fn quota_only_retry_survives_restart_even_during_protection() {
    let (state, control) = fixture().await;
    let auth = enable(&state, &control).await;
    let upstream = mock(
        &state,
        details(now_ms_i64() + MINUTE),
        StatusCode::OK,
        json!({"code":"reset","windows_reset":1}),
    )
    .await;
    assert!(state.run_reset_check(&auth).await.unwrap());
    let path = state.config_dir.clone();
    drop(state);
    let restarted = test_state_at(path.clone());
    isolate_reset_test_http(&restarted).await;
    let current = ResetControl {
        incarnation: restarted
            .accounts
            .read()
            .await
            .account_incarnation(ID)
            .unwrap(),
        ..control
    };
    assert_eq!(
        restarted.codex_reset_policy(&current).await.unwrap()["quotaRefreshPending"],
        true
    );
    let after = mock(
        &restarted,
        details(now_ms_i64() + MINUTE),
        StatusCode::OK,
        json!({}),
    )
    .await;
    let (due, _) = restarted
        .scheduled_resets(&BTreeSet::new(), now_ms_i64())
        .await;
    assert_eq!(due.len(), 1);
    assert!(!restarted.run_reset_check(&due[0].1).await.unwrap());
    assert!(restarted
        .scheduled_resets(&BTreeSet::new(), now_ms_i64())
        .await
        .0
        .is_empty());
    assert_eq!(after.reads.load(Ordering::SeqCst), 0);
    assert_eq!(after.posts.load(Ordering::SeqCst), 0);
    assert_eq!(upstream.posts.load(Ordering::SeqCst), 1);
    drop(restarted);
    let _ = std::fs::remove_dir_all(path);
}

#[tokio::test]
async fn disabling_while_details_are_in_flight_cancels_the_spend() {
    let (state, control) = fixture().await;
    let auth = enable(&state, &control).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    state
        .codex_reset_runtime
        .upstream
        .set(format!("http://{}/", listener.local_addr().unwrap()))
        .unwrap();
    let cloned = state.clone();
    let routes = Router::new().route(
        "/",
        get(move || async move {
            let view = cloned.codex_reset_policy(&control).await.unwrap();
            cloned
                .set_codex_reset_policy(&control, change(&view, ResetMode::Disabled))
                .await
                .unwrap();
            Json(details(now_ms_i64() + MINUTE))
        }),
    );
    let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    assert!(state.run_reset_check(&auth).await.is_err());
    assert!(state
        .shares
        .read()
        .await
        .quota_cycle_ledger
        .operations
        .is_empty());
    assert!(state
        .scheduled_resets(&BTreeSet::new(), now_ms_i64())
        .await
        .0
        .is_empty());
    task.abort();
}

#[tokio::test]
async fn rotated_token_after_401_rechecks_details_and_reuses_request_id() {
    let (state, control) = fixture().await;
    let auth = enable(&state, &control).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    state
        .codex_reset_runtime
        .upstream
        .set(format!("http://{}/", listener.local_addr().unwrap()))
        .unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let reads = Arc::new(AtomicUsize::new(0));
    let ids = requests.clone();
    let cloned = state.clone();
    let counter = reads.clone();
    let routes = Router::new().route(
        "/",
        get(move || async move {
            counter.fetch_add(1, Ordering::SeqCst);
            Json(details(now_ms_i64() + MINUTE))
        })
        .post(
            move |headers: HeaderMap, Json(body): Json<Value>| async move {
                ids.lock().unwrap().push(body["redeem_request_id"].clone());
                if headers["authorization"] == "Bearer rotated" {
                    return (
                        StatusCode::OK,
                        Json(json!({"code":"reset","windows_reset":1})),
                    );
                }
                cloned
                    .mutate_accounts_immediate(|s| {
                        s.mark_refresh_success(
                            ID,
                            AccountRefreshUpdate {
                                access_token: Some("rotated".into()),
                                ..Default::default()
                            },
                        )
                        .unwrap();
                    })
                    .await
                    .unwrap();
                (StatusCode::UNAUTHORIZED, Json(json!({})))
            },
        ),
    );
    let task = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    assert!(state.run_reset_check(&auth).await.unwrap());
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    let ids = requests.lock().unwrap();
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], ids[1]);
    task.abort();
}
