use super::*;
use axum::{
    body::Bytes, extract::State, http::Uri, response::IntoResponse, routing::any, Json, Router,
};
use serde_json::json;
use std::collections::VecDeque;

const STATUS: &str = "/v2/billing/meter/checkin-activity-status";
const OLD_STATUS: &str = "/v2/billing/meter/checkin-status";
const SUBMIT: &str = "/v2/billing/meter/daily-checkin";
const FIRST_BUDDY: &str = "/activity/growth/buddy/first";
const BUDDY_INFO: &str = "/activity/growth/buddy/info";
const BUDDY_LIST: &str = "/activity/growth/buddy/list";
const AGREEMENT: &str = "/activity/growth/buddy/agreement";
const GROWTH_TASKS: &str = "/v2/activity/growth/tasks";
const ACCEPT_FIRST: &str = "/v2/activity/growth/tasks/accept";

#[tokio::test]
async fn checkin_native_auth_recovery_refreshes_once_and_queries_again() {
    use crate::domain::codebuddy::{
        CODEBUDDY_ACCOUNTS_PATH, CODEBUDDY_CONFIG_PATH, CODEBUDDY_REFRESH_PATH,
    };
    for rejected_again in [false, true] {
        let second = if rejected_again {
            (401, json!({"code":401}))
        } else {
            (200, json!({"code":0,"data":{"today_checked_in":false}}))
        };
        let (url, observed, task) = mock(vec![
            (STATUS, 401, json!({"code":401})), (STATUS, second.0, second.1),
            (CODEBUDDY_REFRESH_PATH, 200, json!({"accessToken":"fixture-rotated","refreshToken":"fixture-refresh-rotated","expiresIn":3600,"domain":"www.codebuddy.cn"})),
            (CODEBUDDY_ACCOUNTS_PATH, 200, json!({"code":0,"data":{"uid":"uid-cn","nickname":"new display label"}})),
            (CODEBUDDY_CONFIG_PATH, 200, json!({"code":0,"data":{"enterpriseId":"","models":[]}})),
            (SUBMIT, 200, json!({"code":0})),
        ], false).await;
        let mut a = account(&url);
        a.refresh_token = Some("fixture-refresh".into());
        a.raw.as_mut().unwrap()["testCodeBuddyBaseUrl"] = json!(url);
        // A fresh session heartbeat avoids the independent legacy-session
        // refresh, so this fixture exercises only the recovery from HTTP 401.
        a.raw.as_mut().unwrap()["observedAtMs"] = json!(now_ms_i64());
        let state = state_with(&a).await;
        let view = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
        assert_eq!(
            view.last_result.unwrap().status,
            if rejected_again {
                CheckinStatus::AuthenticationRequired
            } else {
                CheckinStatus::Success
            },
            "observed paths: {:?}",
            observed.paths.lock().unwrap()
        );
        let paths = observed.paths.lock().unwrap();
        assert_eq!(
            paths
                .iter()
                .filter(|p| p.as_str() == CODEBUDDY_REFRESH_PATH)
                .count(),
            1
        );
        assert_eq!(paths.iter().filter(|p| p.as_str() == STATUS).count(), 2);
        assert_eq!(
            paths.iter().filter(|p| p.as_str() == SUBMIT).count(),
            usize::from(!rejected_again)
        );
        task.abort();
    }
}

#[tokio::test]
async fn checkin_rate_limit_persists_retry_after_without_fallback_or_post() {
    let (url, observed, task) = mock(vec![(STATUS, 429, json!({"code":429}))], false).await;
    let a = account(&url);
    let state = state_with(&a).await;
    let before = now_ms_i64();
    let view = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
    assert_eq!(
        view.last_result.unwrap().status,
        CheckinStatus::RetryableError
    );
    assert!(view.next_retry_at.unwrap() >= before + 7_200_000);
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS]);
    task.abort();
}

type MockReplyQueues = BTreeMap<String, VecDeque<(u16, Value)>>;

#[derive(Clone)]
struct Mock {
    replies: Arc<Mutex<MockReplyQueues>>,
    paths: Arc<Mutex<Vec<String>>>,
    writes: Arc<Mutex<Vec<String>>>,
    pause: Option<Arc<(Notify, Notify)>>,
}

async fn mock_handler(
    State(mock): State<Mock>,
    uri: Uri,
    method: axum::http::Method,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> axum::response::Response {
    assert!(matches!(
        headers.get("authorization").unwrap().to_str().unwrap(),
        "Bearer fixture-checkin" | "Bearer fixture-rotated"
    ));
    let path = uri.path().to_string();
    if method == axum::http::Method::POST {
        mock.writes.lock().unwrap().push(path.clone());
        if path == ACCEPT_FIRST {
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({"task_codes":["first_buddy"]})
            );
        }
        if path == AGREEMENT {
            assert_eq!(
                serde_json::from_slice::<Value>(&body).unwrap(),
                json!({"agree":true})
            );
        }
    }
    if [STATUS, OLD_STATUS, SUBMIT, FIRST_BUDDY, ACCEPT_FIRST].contains(&path.as_str()) {
        if path != ACCEPT_FIRST {
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({}));
        }
        let origin = match headers["x-domain"].to_str().unwrap() {
            "www.workbuddy.ai" => "https://www.workbuddy.ai",
            "www.codebuddy.ai" => "https://www.codebuddy.ai",
            "www.codebuddy.cn" => "https://www.codebuddy.cn",
            other => panic!("unexpected domain {other}"),
        };
        assert_eq!(headers.get("origin").unwrap(), origin);
        assert_eq!(headers["referer"], format!("{origin}/"));
        assert_eq!(headers["x-no-enterprise-id"], "true");
    }
    mock.paths.lock().unwrap().push(path.clone());
    if path == STATUS || path == BUDDY_INFO {
        if let Some(pause) = &mock.pause {
            pause.0.notify_one();
            pause.1.notified().await;
        }
    }
    let (status, body) = mock
        .replies
        .lock()
        .unwrap()
        .get_mut(&path)
        .and_then(VecDeque::pop_front)
        .unwrap_or((500, json!({"code":500})));
    let mut response = (
        axum::http::StatusCode::from_u16(status).unwrap(),
        Json(body),
    )
        .into_response();
    if status == 429 {
        response
            .headers_mut()
            .insert("retry-after", "7200".parse().unwrap());
    }
    response
}

async fn mock(
    replies: Vec<(&str, u16, Value)>,
    paused: bool,
) -> (String, Mock, tokio::task::JoinHandle<()>) {
    let mut queues: BTreeMap<String, VecDeque<(u16, Value)>> = BTreeMap::new();
    for (path, code, body) in replies {
        queues
            .entry(path.into())
            .or_default()
            .push_back((code, body));
    }
    let mock = Mock {
        replies: Arc::new(Mutex::new(queues)),
        paths: Default::default(),
        writes: Default::default(),
        pause: paused.then(|| Arc::new((Notify::new(), Notify::new()))),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .fallback(any(mock_handler))
        .with_state(mock.clone());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (origin, mock, task)
}

fn account(origin: &str) -> Account {
    serde_json::from_value(json!({"id":"checkin-cn", "providerType":"workbuddy_oauth", "accessToken":"fixture-checkin", "scopes":[],
        "expiresAt": now_ms_i64() + 86_400_000,
        "profile":{"site":"cn","uid":"uid-cn","enterpriseId":"","domain":"www.codebuddy.cn","productPlatform":"workbuddy"},
        "raw":{"testWorkBuddyCheckinBaseUrl":origin,"testCodeBuddyBillingBaseUrl":"http://127.0.0.1:9"}})).unwrap()
}

fn input(a: &Account) -> UpsertAccountInput {
    serde_json::from_value(serde_json::to_value(a).unwrap()).unwrap()
}

async fn state_with(account: &Account) -> ServerState {
    let directory = std::env::temp_dir().join(format!(
        "tokenswitch-checkin-test-{}",
        rand::random::<u64>()
    ));
    let state = ServerStateInner::load(
        Cli {
            host: "127.0.0.1".parse().unwrap(),
            port: 0,
            config_dir: Some(directory),
            web_dist_dir: None,
            log_level: "warn".into(),
            command: None,
        },
        Arc::new(crate::logging::LogCapture::new(128)),
    )
    .unwrap();
    state
        .mutate_accounts_immediate(|s| s.upsert(input(account)))
        .await
        .unwrap();
    state
}

async fn bind(state: &ServerState, app: AppKind) {
    bind_product(state, app, "workbuddy_oauth").await
}

async fn bind_product(state: &ServerState, app: AppKind, product: &'static str) {
    state
        .mutate_providers_immediate(move |providers| {
            providers.upsert_with_resource(
                app,
                Provider {
                    id: format!("fixture-{}", app.as_str()),
                    name: "WorkBuddy".into(),
                    settings_config: json!({"modelMapping":{"mode":"passthrough"}}),
                    category: None,
                    meta: Some(ProviderMeta {
                        provider_type: Some(product.into()),
                        auth_binding: Some(AuthBinding {
                            source: Some("account_store".into()),
                            auth_provider: Some(product.into()),
                            account_id: Some("checkin-cn".into()),
                            auth_identity_generation: Some(1),
                        }),
                        ..Default::default()
                    }),
                    extra: Default::default(),
                },
                ProviderResourceMetadata {
                    profile_id: Some(
                        ProfileId::parse(format!("{}.{product}", app.as_str())).unwrap(),
                    ),
                    profile_schema_revision: Some(1),
                    ..Default::default()
                },
            )
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn checkin_defaults_follow_saved_bindings_and_preserve_explicit_policy() {
    let (url, observed, task) = mock(
        vec![(
            STATUS,
            200,
            json!({"code":0,"data":{"todayCheckedIn":true}}),
        )],
        false,
    )
    .await;
    let a = account(&url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    let default = state.account_checkin_view(&a.id, 1).await.unwrap();
    assert!(default.enabled && default.effective_enabled);
    assert_eq!(default.time, "09:00");
    assert_eq!(default.revision, 0);
    assert!(default.next_scheduled_at.is_some());
    assert!(
        AccountStore::load_or_default(&state.config_dir)
            .unwrap()
            .buddy_checkins[&a.id]
            .enabled
    );
    // A manual-only legacy receipt is migrated without losing today's confirmation.
    let done = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
    assert!(done.today_checked_in);
    state
        .mutate_accounts_immediate(|s| s.buddy_checkins.get_mut(&a.id).unwrap().enabled = false)
        .await
        .unwrap();
    bind(&state, AppKind::Codex).await;
    let store = state.accounts_snapshot().await;
    assert_eq!(store.buddy_checkins.len(), 1);
    assert!(store.buddy_checkins[&a.id].enabled);
    let same = state.execute_account_checkin(&a.id, 1, true).await.unwrap();
    assert!(same.today_checked_in);
    assert_eq!(same.attempts_today, 1);
    assert_eq!(same.last_confirmed_at, done.last_confirmed_at);
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS]);
    state
        .mutate_providers_immediate(|p| p.providers.pop())
        .await
        .unwrap();
    assert!(
        state
            .account_checkin_view(&a.id, 1)
            .await
            .unwrap()
            .effective_enabled
    );
    state
        .mutate_providers_immediate(|p| p.providers.clear())
        .await
        .unwrap();
    let paused = state.account_checkin_view(&a.id, 1).await.unwrap();
    assert!(paused.enabled && !paused.effective_enabled);
    assert_eq!(paused.pause_reason, Some("unbound"));
    assert!(paused.next_scheduled_at.is_none());
    state
        .set_account_checkin_policy(&a.id, 1, 0, false, "11:20")
        .await
        .unwrap();
    bind(&state, AppKind::Claude).await;
    let disabled = state.account_checkin_view(&a.id, 1).await.unwrap();
    assert!(!disabled.enabled && !disabled.effective_enabled);
    assert_eq!(disabled.time, "11:20");
    assert_eq!(disabled.revision, 1);
    assert!(disabled.today_checked_in);
    task.abort();
}

#[tokio::test]
async fn checkin_worker_migrates_legacy_bindings_without_browser_or_network_when_revoked() {
    let (url, observed, task) = mock(vec![], false).await;
    let a = account(&url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    bind(&state, AppKind::Codex).await;
    state
        .mutate_accounts_immediate(|s| {
            s.buddy_checkins.clear();
            s.workbuddy_activities.clear();
            s.mark_native_refresh_failure_with_relogin_hint(
                &a.id,
                "revoked".into(),
                crate::domain::accounts::oauth::OAuthErrorKind::InvalidGrant,
                true,
            );
        })
        .await
        .unwrap();
    spawn_account_checkin(state.clone());
    tokio::time::timeout(Duration::from_secs(5), async {
        while !state
            .accounts_snapshot()
            .await
            .buddy_checkins
            .contains_key(&a.id)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    state.begin_shutdown();
    let snapshot = AccountStore::load_or_default(&state.config_dir).unwrap();
    assert_eq!(snapshot.buddy_checkins.len(), 1);
    assert!(snapshot.buddy_checkins[&a.id].enabled);
    assert_eq!(snapshot.buddy_checkins[&a.id].attempts, 0);
    let policy = &snapshot.workbuddy_activities[&a.id].policy;
    assert!(policy.daily && policy.makeup);
    assert_eq!(policy.tiers, ["7d", "14d", "28d"]);
    assert!(observed.paths.lock().unwrap().is_empty());
    task.abort();
}

async fn release_retry(state: &ServerState, id: &str) {
    state
        .mutate_accounts_immediate(|s| {
            s.buddy_checkins.get_mut(id).unwrap().next_retry_at = Some(0)
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn checkin_status_is_strict_and_fallback_is_404_only() {
    for data in [
        json!({}),
        json!({"today_checked_in":"false"}),
        json!({"today_checked_in":false,"todayCheckedIn":true}),
    ] {
        let (url, observed, task) =
            mock(vec![(STATUS, 200, json!({"code":0,"data":data}))], false).await;
        assert!(query_checkin_status(
            &crate::infra::http::direct_client().unwrap(),
            &account(&url)
        )
        .await
        .is_err());
        assert_eq!(*observed.paths.lock().unwrap(), [STATUS]);
        task.abort();
    }
    for status in [401, 403, 429, 500] {
        let (url, observed, task) =
            mock(vec![(STATUS, status, json!({"code":status}))], false).await;
        assert!(query_checkin_status(
            &crate::infra::http::direct_client().unwrap(),
            &account(&url)
        )
        .await
        .is_err());
        assert_eq!(*observed.paths.lock().unwrap(), [STATUS]);
        task.abort();
    }
    let (url, observed, task) = mock(
        vec![
            (STATUS, 404, json!({})),
            (
                OLD_STATUS,
                200,
                json!({"code":0,"data":{"todayCheckedIn":true}}),
            ),
        ],
        false,
    )
    .await;
    assert!(
        query_checkin_status(
            &crate::infra::http::direct_client().unwrap(),
            &account(&url)
        )
        .await
        .unwrap()
        .0
    );
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS, OLD_STATUS]);
    task.abort();
}

#[tokio::test]
async fn checkin_success_is_account_scoped_and_does_not_clear_inference_cooldown() {
    let (url, observed, task) = mock(
        vec![
            (
                STATUS,
                200,
                json!({"code":0,"data":{"today_checked_in":false}}),
            ),
            (SUBMIT, 200, json!({"code":0,"data":{}})),
        ],
        false,
    )
    .await;
    let mut a = account(&url);
    a.rate_limited_until = Some(now_ms_i64() + 9_000_000);
    a.last_refresh_error = Some("unrelated inference diagnostic".into());
    let state = state_with(&a).await;
    let view = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
    assert!(view.today_checked_in);
    assert!(!view.enabled);
    assert!(view.quota_pending);
    assert_eq!(view.last_result.unwrap().status, CheckinStatus::Success);
    // Repeated callers (including Providers/Apps) share the confirmed receipt.
    state.run_account_checkin(a.id.clone(), 1).await.unwrap();
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS, SUBMIT]);
    let stored = state.accounts_snapshot().await;
    assert_eq!(stored.accounts[0].rate_limited_until, a.rate_limited_until);
    assert_eq!(stored.accounts[0].last_refresh_error, a.last_refresh_error);
    assert_eq!(stored.buddy_checkins[&a.id].attempts, 1);
    task.abort();
}

#[tokio::test]
async fn checkin_unknown_recovers_via_status_without_duplicate_post() {
    let (url, observed, task) = mock(
        vec![
            (
                STATUS,
                200,
                json!({"code":0,"data":{"today_checked_in":false}}),
            ),
            (SUBMIT, 502, json!({"code":0})),
            (
                STATUS,
                200,
                json!({"code":0,"data":{"today_checked_in":true}}),
            ),
        ],
        false,
    )
    .await;
    let a = account(&url);
    let state = state_with(&a).await;
    let view = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
    assert_eq!(view.last_result.unwrap().status, CheckinStatus::Unknown);
    assert!(!view.today_checked_in);
    assert!(state.run_account_checkin(a.id.clone(), 1).await.is_err());
    release_retry(&state, &a.id).await;
    // Automatic maintenance reconciles a manual uncertain intent even though
    // the account has no binding; it must not issue another daily-checkin POST.
    let recovered = state.execute_account_checkin(&a.id, 1, true).await.unwrap();
    assert!(recovered.today_checked_in);
    assert_eq!(
        recovered.last_result.unwrap().status,
        CheckinStatus::Already
    );
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS, SUBMIT, STATUS]);
    task.abort();
}

#[tokio::test]
async fn checkin_concurrent_clicks_and_disconnected_callers_keep_one_owned_task() {
    let (url, observed, task) = mock(
        vec![
            (
                STATUS,
                200,
                json!({"code":0,"data":{"todayCheckedIn":false}}),
            ),
            (SUBMIT, 200, json!({"code":0})),
        ],
        true,
    )
    .await;
    let a = account(&url);
    let state = state_with(&a).await;
    let running = tokio::spawn({
        let state = state.clone();
        let id = a.id.clone();
        async move { state.run_account_checkin(id, 1).await }
    });
    observed.pause.as_ref().unwrap().0.notified().await;
    assert!(state
        .run_account_checkin(a.id.clone(), 1)
        .await
        .unwrap_err()
        .is::<CheckinControlError>());
    running.abort();
    observed.pause.as_ref().unwrap().1.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if state
                .account_checkin_view(&a.id, 1)
                .await
                .unwrap()
                .today_checked_in
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS, SUBMIT]);
    task.abort();
}

#[tokio::test]
async fn checkin_recreation_or_disabled_policy_prevents_stale_post() {
    for change in ["recreate", "disable", "unbind"] {
        let (url, observed, task) = mock(
            vec![(
                STATUS,
                200,
                json!({"code":0,"data":{"todayCheckedIn":false}}),
            )],
            true,
        )
        .await;
        let a = account(&url);
        let state = state_with(&a).await;
        bind(&state, AppKind::Claude).await;
        state
            .set_account_checkin_policy(&a.id, 1, 0, true, "00:00")
            .await
            .unwrap();
        // Force an elapsed lease even during the first ten minutes after midnight.
        state
            .mutate_accounts_immediate(|s| {
                let r = s.buddy_checkins.get_mut(&a.id).unwrap();
                r.begin(now_ms_i64());
                r.next_retry_at = Some(1);
            })
            .await
            .unwrap();
        let run = tokio::spawn({
            let state = state.clone();
            let id = a.id.clone();
            async move { state.execute_account_checkin(&id, 1, true).await }
        });
        tokio::time::timeout(
            Duration::from_secs(5),
            observed.pause.as_ref().unwrap().0.notified(),
        )
        .await
        .unwrap();
        if change == "recreate" {
            state
                .mutate_accounts_immediate(|s| {
                    s.delete(&a.id);
                    s.upsert(input(&a));
                })
                .await
                .unwrap();
        } else if change == "unbind" {
            state
                .mutate_providers_immediate(|s| s.providers.clear())
                .await
                .unwrap();
        } else {
            state
                .set_account_checkin_policy(&a.id, 1, 1, false, "00:00")
                .await
                .unwrap();
        }
        observed.pause.as_ref().unwrap().1.notify_one();
        let result = run.await.unwrap();
        if change == "recreate" {
            assert!(result.is_err());
        } else {
            assert!(!result.unwrap().effective_enabled);
        }
        assert_eq!(*observed.paths.lock().unwrap(), [STATUS]);
        task.abort();
    }
}

#[tokio::test]
async fn checkin_policies_validate_generation_revision_and_scope() {
    let a = account("http://127.0.0.1:9");
    let state = state_with(&a).await;
    assert!(!state.account_checkin_view(&a.id, 1).await.unwrap().enabled);
    assert!(state
        .set_account_checkin_policy(&a.id, 2, 0, true, "09:00")
        .await
        .is_err());
    assert!(state
        .set_account_checkin_policy(&a.id, 1, 0, true, "24:00")
        .await
        .is_err());
    let saved = state
        .set_account_checkin_policy(&a.id, 1, 0, true, "10:30")
        .await
        .unwrap();
    assert!(saved.enabled);
    assert_eq!(saved.revision, 1);
    assert!(state
        .set_account_checkin_policy(&a.id, 1, 0, false, "09:00")
        .await
        .is_err());
    state
        .mutate_accounts_immediate(|s| {
            let mut a = a.clone();
            a.access_token = Some("rotated-fixture".into());
            s.upsert(input(&a));
        })
        .await
        .unwrap();
    assert!(state.account_checkin_view(&a.id, 1).await.unwrap().enabled);
    for product in [ProviderType::WorkBuddyOAuth, ProviderType::CodeBuddyOAuth] {
        let mut unsupported = a.clone();
        unsupported.id = format!("unsupported-{product:?}");
        unsupported.provider_type = product;
        let p = unsupported.profile.as_mut().unwrap();
        p["site"] = json!("intl");
        p["domain"] = json!("www.workbuddy.ai");
        p["productPlatform"] = json!("workbuddy-ai");
        state
            .mutate_accounts_immediate(|s| s.upsert(input(&unsupported)))
            .await
            .unwrap();
        assert!(state
            .set_account_checkin_policy(&unsupported.id, 1, 0, true, "09:00")
            .await
            .is_err());
        assert!(state
            .run_account_checkin(unsupported.id.clone(), 1)
            .await
            .is_err());
    }
}

#[tokio::test]
async fn checkin_http_400_already_and_inactive_are_distinct() {
    for (message, expected) in [
        ("今天已签到，请明天再来", CheckinStatus::Already),
        ("签到活动已过期", CheckinStatus::Inactive),
    ] {
        let (url, _, task) = mock(
            vec![
                (
                    STATUS,
                    200,
                    json!({"code":0,"data":{"todayCheckedIn":false}}),
                ),
                (SUBMIT, 400, json!({"code":400,"message":message})),
            ],
            false,
        )
        .await;
        let a = account(&url);
        let state = state_with(&a).await;
        let view = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
        assert_eq!(view.last_result.unwrap().status, expected);
        assert_eq!(view.today_checked_in, expected.confirmed());
        assert_eq!(view.next_retry_at, None);
        task.abort();
    }
}

#[tokio::test]
async fn checkin_records_survive_json_and_sqlite_with_pending_recovery() {
    let a = account("http://127.0.0.1:9");
    let state = state_with(&a).await;
    state
        .set_account_checkin_policy(&a.id, 1, 0, true, "09:15")
        .await
        .unwrap();
    state
        .mutate_accounts_immediate(|s| s.buddy_checkins.get_mut(&a.id).unwrap().begin(now_ms_i64()))
        .await
        .unwrap();
    let dir = &state.config_dir;
    let json_store = AccountStore::load_or_default(dir).unwrap();
    assert!(json_store.buddy_checkins[&a.id].enabled);
    assert!(json_store.buddy_checkins[&a.id].pending);
    assert_eq!(json_store.buddy_checkins[&a.id].time, "09:15");
    let providers = ProviderStore::default();
    let shares = ShareStore::default();
    let usage = UsageStore::default();
    crate::repository::server_sqlite::refresh_shadow(
        dir,
        crate::repository::server_sqlite::ShadowImportInput {
            providers: &providers,
            accounts: &json_store,
            shares: &shares,
            usage: &usage,
        },
    )
    .unwrap();
    crate::repository::server_sqlite::activate_authority(dir).unwrap();
    let mut sqlite = crate::repository::server_sqlite::load_authoritative(dir)
        .unwrap()
        .accounts;
    assert!(sqlite.buddy_checkins[&a.id].pending);
    sqlite.buddy_checkins.get_mut(&a.id).unwrap().enabled = false;
    crate::repository::server_sqlite::persist_accounts(dir, &sqlite).unwrap();
    let sqlite = crate::repository::server_sqlite::load_authoritative(dir)
        .unwrap()
        .accounts;
    assert!(!sqlite.buddy_checkins[&a.id].enabled);
    assert!(sqlite.buddy_checkins[&a.id].pending);
}

#[tokio::test]
async fn checkin_resource_refresh_preserves_official_usage_and_cooldown() {
    use crate::domain::codebuddy::{
        CODEBUDDY_RESOURCE_FREE_PACKAGES_PATH, CODEBUDDY_RESOURCE_PAID_PACKAGES_PATH,
        CODEBUDDY_RESOURCE_PATH, CODEBUDDY_RESOURCE_SUMMARY_PATH,
    };
    let (url, observed, task) = mock(vec![
        (STATUS, 200, json!({"code":0,"data":{"today_checked_in":true}})),
        (CODEBUDDY_RESOURCE_SUMMARY_PATH, 404, json!({})),
        (CODEBUDDY_RESOURCE_PAID_PACKAGES_PATH, 404, json!({})),
        (CODEBUDDY_RESOURCE_FREE_PACKAGES_PATH, 404, json!({})),
        (CODEBUDDY_RESOURCE_PATH, 200, json!({"code":0,"data":{"Response":{"Data":{"TotalCount":1,"TotalDosage":3,
            "Accounts":[{"PackageName":"Actual reward","CapacitySize":100,"CapacityRemain":97,"CapacityUnit":"credits"}]}}}})),
    ], false).await;
    let mut a = account(&url);
    a.raw.as_mut().unwrap()["testCodeBuddyBillingBaseUrl"] = json!(url);
    a.rate_limited_until = Some(now_ms_i64() + 1_000_000);
    a.last_refresh_error = Some("inference failure".into());
    a.quota_next_refresh_at = Some(now_ms_i64() + 3_600_000);
    let usage = json!({"status":"complete","collectedAt":17,"today":4});
    a.quota = Some(crate::domain::accounts::store::AccountQuota {
        extra_usage: Some(json!({"codeBuddyOfficialUsage":usage})),
        ..Default::default()
    });
    let state = state_with(&a).await;
    let view = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
    assert!(view.today_checked_in);
    assert!(!view.quota_pending);
    let current = &state.accounts_snapshot().await.accounts[0];
    assert_eq!(
        current
            .quota
            .as_ref()
            .unwrap()
            .extra_usage
            .as_ref()
            .unwrap()["codeBuddyOfficialUsage"],
        usage
    );
    assert_eq!(current.quota.as_ref().unwrap().tiers[0].limit, Some(100.0));
    assert_eq!(current.rate_limited_until, a.rate_limited_until);
    assert_eq!(current.last_refresh_error, a.last_refresh_error);
    assert_eq!(current.quota_next_refresh_at, a.quota_next_refresh_at);
    assert_eq!(observed.paths.lock().unwrap().len(), 5);
    task.abort();
}

#[tokio::test]
async fn checkin_never_dispatches_when_intent_cannot_be_persisted() {
    let (url, observed, task) = mock(vec![], false).await;
    let a = account(&url);
    let state = state_with(&a).await;
    let accounts_path = crate::domain::accounts::store::accounts_path(&state.config_dir);
    std::fs::remove_file(&accounts_path).unwrap();
    std::fs::create_dir(&accounts_path).unwrap();
    assert!(state.run_account_checkin(a.id, 1).await.is_err());
    assert!(observed.paths.lock().unwrap().is_empty());
    task.abort();
}

#[tokio::test]
async fn checkin_regular_quota_refresh_resolves_pending_resource_marker() {
    let a = account("http://127.0.0.1:9");
    let state = state_with(&a).await;
    state
        .mutate_accounts_immediate(|store| {
            let mut record = AccountCheckin {
                principal: checkin::principal(&a).unwrap(),
                ..Default::default()
            };
            record.begin(now_ms_i64());
            record.finish(
                CheckinOutcome {
                    receipt: None,
                    status: CheckinStatus::Already,
                    at_ms: now_ms_i64(),
                    message: "already_checked_in".into(),
                },
                None,
            );
            store.buddy_checkins.insert(a.id.clone(), record);
        })
        .await
        .unwrap();
    let current = state.accounts_snapshot().await.accounts[0].clone();
    state
        .commit_account_quota_refresh_update(
            &current,
            AccountRefreshUpdate {
                quota: Some(Default::default()),
                quota_refreshed_at: Some(now_ms_i64()),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert!(
        !state
            .account_checkin_view(&a.id, 1)
            .await
            .unwrap()
            .quota_pending
    );
}

#[tokio::test]
async fn checkin_relogin_resumes_schedule_without_resetting_daily_budget() {
    let a = account("http://127.0.0.1:9");
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    state
        .set_account_checkin_policy(&a.id, 1, 0, true, "00:00")
        .await
        .unwrap();
    state
        .mutate_accounts_immediate(|store| {
            let record = store.buddy_checkins.get_mut(&a.id).unwrap();
            record.begin(now_ms_i64());
            record.finish(
                CheckinOutcome {
                    receipt: None,
                    status: CheckinStatus::AuthenticationRequired,
                    at_ms: now_ms_i64(),
                    message: "authentication_required".into(),
                },
                None,
            );
            assert!(!record.due(&a, now_ms_i64()));
            store.mark_native_refresh_failure_with_relogin_hint(
                &a.id,
                "invalid grant".into(),
                crate::domain::accounts::oauth::OAuthErrorKind::InvalidGrant,
                true,
            );
        })
        .await
        .unwrap();
    let paused = state.account_checkin_view(&a.id, 1).await.unwrap();
    assert_eq!(paused.pause_reason, Some("needs_relogin"));
    assert!(paused.enabled && !paused.effective_enabled);
    assert!(paused.next_scheduled_at.is_none());
    state
        .mutate_accounts_immediate(|store| {
            let mut rotated = a.clone();
            rotated.access_token = Some("fixture-reauthorized".into());
            store.upsert(input(&rotated));
        })
        .await
        .unwrap();
    let store = state.accounts_snapshot().await;
    let record = &store.buddy_checkins[&a.id];
    let resumed = state.account_checkin_view(&a.id, 1).await.unwrap();
    assert!(resumed.effective_enabled);
    assert!(record.due(&store.accounts[0], resumed.next_scheduled_at.unwrap()));
    assert_eq!(record.attempts, 1);
}

#[tokio::test]
async fn buddy_inference_refresh_uses_only_bound_current_package_credentials() {
    use crate::domain::codebuddy::{
        CODEBUDDY_RESOURCE_FREE_PACKAGES_PATH, CODEBUDDY_RESOURCE_PAID_PACKAGES_PATH,
        CODEBUDDY_RESOURCE_PATH, CODEBUDDY_RESOURCE_SUMMARY_PATH,
    };
    use crate::state::buddy_activity::Target;
    let (url, observed, task) = mock(vec![
        (CODEBUDDY_RESOURCE_SUMMARY_PATH, 404, json!({})),
        (CODEBUDDY_RESOURCE_PAID_PACKAGES_PATH, 404, json!({})),
        (CODEBUDDY_RESOURCE_FREE_PACKAGES_PATH, 404, json!({})),
        (CODEBUDDY_RESOURCE_PATH, 200, json!({"code":0,"data":{"Response":{"Data":{"TotalCount":1,"TotalDosage":3,
            "Accounts":[{"PackageName":"Account credits","CapacitySize":100,"CapacityRemain":97,"CapacityUnit":"credits"}]}}}})),
    ], false).await;
    let mut a = account(&url);
    a.raw.as_mut().unwrap()["testCodeBuddyBillingBaseUrl"] = json!(url);
    let usage = json!({"status":"complete","collectedAt":17,"today":4});
    a.quota = Some(crate::domain::accounts::store::AccountQuota {
        extra_usage: Some(json!({"codeBuddyOfficialUsage":usage})),
        ..Default::default()
    });
    let state = state_with(&a).await;
    let incarnation = state
        .accounts_snapshot()
        .await
        .account_incarnation(&a.id)
        .unwrap();
    let target = Target::from_account(&a, incarnation).unwrap();
    state
        .refresh_buddy_after_generation(target.clone())
        .await
        .unwrap();
    bind(&state, AppKind::Codex).await;
    // Saving a bound provider installs the default check-in policy. Only
    // subsequent changes could be side effects of billing.
    let policy = json!(state.accounts_snapshot().await.buddy_checkins);
    state
        .refresh_buddy_after_generation(Target::from_account(&a, incarnation + 1).unwrap())
        .await
        .unwrap();
    assert!(observed.paths.lock().unwrap().is_empty());
    state
        .refresh_buddy_after_generation(target.clone())
        .await
        .unwrap();
    let accounts = state.accounts_snapshot().await;
    let quota = accounts.accounts[0].quota.as_ref().unwrap();
    assert_eq!(quota.tiers[0].limit, Some(100.0));
    assert_eq!(
        quota.extra_usage.as_ref().unwrap()["codeBuddyOfficialUsage"],
        usage
    );
    state.refresh_buddy_after_generation(target).await.unwrap();
    assert_eq!(observed.paths.lock().unwrap().len(), 4);
    assert_eq!(
        json!(state.accounts_snapshot().await.buddy_checkins),
        policy
    );
    task.abort();
}

fn international_account(url: &str) -> Account {
    let mut a = account(url);
    let profile = a.profile.as_mut().unwrap();
    profile["site"] = json!("intl");
    profile["domain"] = json!("www.workbuddy.ai");
    profile["productPlatform"] = json!("workbuddy-ai");
    a
}

fn codebuddy_account(url: &str) -> Account {
    let mut a = international_account(url);
    a.provider_type = ProviderType::CodeBuddyOAuth;
    let profile = a.profile.as_mut().unwrap();
    profile["domain"] = json!("www.codebuddy.ai");
    profile["productPlatform"] = json!("CLI");
    a
}

#[tokio::test]
async fn checkin_codebuddy_international_requires_own_saved_binding() {
    let (url, observed, task) = mock(vec![], false).await;
    let a = codebuddy_account(&url);
    let state = state_with(&a).await;
    assert!(!state.account_checkin_view(&a.id, 1).await.unwrap().bound);
    bind(&state, AppKind::Claude).await;
    let view = state.account_checkin_view(&a.id, 1).await.unwrap();
    assert!(view.supported && !view.bound && !view.enabled);
    assert!(state
        .check_account_checkin_status(a.id.clone(), 1)
        .await
        .is_err());
    assert!(state.run_account_checkin(a.id.clone(), 1).await.is_err());
    assert!(state
        .set_account_checkin_policy(&a.id, 1, 0, true, "09:00")
        .await
        .is_err());
    assert!(state.accounts_snapshot().await.buddy_checkins.is_empty());
    assert!(observed.paths.lock().unwrap().is_empty());
    task.abort();
}

#[tokio::test]
async fn codebuddy_default_preserves_receipts_explicit_off_and_restored_accounts() {
    let (url, observed, task) = mock(
        vec![(
            STATUS,
            200,
            json!({"code":0,"data":{"todayCheckedIn":true}}),
        )],
        false,
    )
    .await;
    let a = codebuddy_account(&url);
    let state = state_with(&a).await;
    bind_product(&state, AppKind::Claude, "codebuddy_oauth").await;
    let mut backup = state.accounts_snapshot().await;
    backup.buddy_checkins.clear();
    assert!(crate::state::workbuddy_rewards::pause_restored(
        &mut backup,
        now_ms_i64()
    ));
    assert!(!backup.buddy_checkins[&a.id].policy_enabled(&a, true));

    let checked = state.execute_account_checkin(&a.id, 1, true).await.unwrap();
    assert!(checked.enabled && checked.today_checked_in);
    // A legacy read-only record has revision zero. Binding another surface
    // should enable the default without resetting attempts or today's receipt.
    state
        .mutate_accounts_immediate(|s| s.buddy_checkins.get_mut(&a.id).unwrap().enabled = false)
        .await
        .unwrap();
    bind_product(&state, AppKind::Codex, "codebuddy_oauth").await;
    let migrated = state.execute_account_checkin(&a.id, 1, true).await.unwrap();
    assert!(migrated.today_checked_in && migrated.enabled);
    assert_eq!(migrated.last_confirmed_at, checked.last_confirmed_at);
    assert_eq!(migrated.attempts_today, 1);
    state
        .set_account_checkin_policy(&a.id, 1, 0, false, "14:10")
        .await
        .unwrap();
    state
        .mutate_providers_immediate(|providers| providers.providers.clear())
        .await
        .unwrap();
    bind_product(&state, AppKind::Claude, "codebuddy_oauth").await;
    let saved = AccountStore::load_or_default(&state.config_dir).unwrap();
    let record = &saved.buddy_checkins[&a.id];
    assert!(!record.policy_enabled(&a, true));
    assert_eq!(record.time, "14:10");
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS]);
    task.abort();
}

#[tokio::test]
async fn codebuddy_first_manual_checkin_rechecks_status_while_automatic_is_off() {
    let (url, observed, task) = mock(
        vec![
            (
                STATUS,
                200,
                json!({"code":0,"data":{"todayCheckedIn":false}}),
            ),
            (SUBMIT, 200, json!({"code":0,"data":{"credit":25}})),
        ],
        false,
    )
    .await;
    let a = codebuddy_account(&url);
    let state = state_with(&a).await;
    bind_product(&state, AppKind::Claude, "codebuddy_oauth").await;
    state
        .set_account_checkin_policy(&a.id, 1, 0, false, "12:34")
        .await
        .unwrap();
    assert!(
        !state
            .execute_account_checkin(&a.id, 1, true)
            .await
            .unwrap()
            .enabled
    );
    assert!(observed.paths.lock().unwrap().is_empty());
    let checked = state.run_account_checkin(a.id, 1).await.unwrap();
    assert!(!checked.enabled && checked.today_checked_in);
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS, SUBMIT]);
    task.abort();
}

#[tokio::test]
async fn codebuddy_default_discovery_cannot_undo_a_concurrent_disable() {
    let (url, observed, task) = mock(
        vec![(
            STATUS,
            200,
            json!({"code":0,"data":{"todayCheckedIn":false,"timeZone":"UTC"}}),
        )],
        true,
    )
    .await;
    let a = codebuddy_account(&url);
    let state = state_with(&a).await;
    bind_product(&state, AppKind::Claude, "codebuddy_oauth").await;
    state
        .set_account_checkin_policy(&a.id, 1, 0, true, "00:00")
        .await
        .unwrap();
    let running = tokio::spawn({
        let state = state.clone();
        let id = a.id.clone();
        async move { state.execute_account_checkin(&id, 1, true).await }
    });
    let pause = observed.pause.as_ref().unwrap();
    tokio::time::timeout(Duration::from_secs(5), pause.0.notified())
        .await
        .unwrap();
    let saved = state
        .set_account_checkin_policy(&a.id, 1, 1, false, "12:34")
        .await
        .unwrap();
    assert!(!saved.pending);
    pause.1.notify_one();
    let done = running.await.unwrap().unwrap();
    assert!(!done.enabled && done.revision == 2);
    assert_eq!(done.time, "12:34");
    assert_eq!(done.timezone, "UTC");
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS]);
    task.abort();
}

#[tokio::test]
async fn checkin_worker_wakes_at_a_subminute_deadline_without_waiting_for_the_next_scan() {
    let (url, observed, task) = mock(vec![(STATUS, 429, json!({"code":429}))], false).await;
    let a = codebuddy_account(&url);
    let state = state_with(&a).await;
    bind_product(&state, AppKind::Claude, "codebuddy_oauth").await;
    // A delayed clock discovery gives the real worker a short, exact deadline
    // regardless of the current time of day or today's per-account offset.
    let deadline = now_ms_i64() + 1_000;
    state
        .mutate_accounts_immediate(|s| {
            s.buddy_checkins.get_mut(&a.id).unwrap().next_retry_at = Some(deadline);
        })
        .await
        .unwrap();
    let view = state.account_checkin_view(&a.id, 1).await.unwrap();
    assert_eq!(view.next_scheduled_at, Some(deadline));
    spawn_account_checkin(state.clone());
    let attempt = tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let view = state.account_checkin_view(&a.id, 1).await.unwrap();
            if view.last_result.is_some() {
                break view.last_attempt_at.unwrap();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    state.begin_shutdown();
    assert!(attempt >= deadline);
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS]);
    task.abort();
}

#[tokio::test]
async fn checkin_codebuddy_international_default_discovers_clock_submits_once_and_refreshes_real_quota(
) {
    use crate::domain::codebuddy::{
        CODEBUDDY_RESOURCE_FREE_PACKAGES_PATH, CODEBUDDY_RESOURCE_PAID_PACKAGES_PATH,
        CODEBUDDY_RESOURCE_PATH, CODEBUDDY_RESOURCE_SUMMARY_PATH,
    };
    // Keep the fixture away from midnight and the ten-minute scheduling window.
    let now = now_ms_i64();
    let zone = if checkin::local_day(now + 3_600_000) == checkin::local_day(now - 3_600_000) {
        "Asia/Shanghai"
    } else {
        "UTC"
    };
    let status = json!({"code":0,"data":{"todayCheckedIn":false,"timeZone":zone}});
    let (url, observed, task) = mock(vec![
        (STATUS, 200, status.clone()), (STATUS, 200, status),
        (SUBMIT, 200, json!({"code":0,"data":{"credit":25}})),
        (CODEBUDDY_RESOURCE_SUMMARY_PATH, 404, json!({})),
        (CODEBUDDY_RESOURCE_PAID_PACKAGES_PATH, 404, json!({})),
        (CODEBUDDY_RESOURCE_FREE_PACKAGES_PATH, 404, json!({})),
        (CODEBUDDY_RESOURCE_PATH, 200, json!({"code":0,"data":{"Response":{"Data":{"TotalCount":1,"TotalDosage":3,
            "Accounts":[{"PackageName":"Account credits","CapacitySize":100,"CapacityRemain":97,"CapacityUnit":"credits"}]}}}})),
    ], false).await;
    let mut a = codebuddy_account(&url);
    a.raw.as_mut().unwrap()["testCodeBuddyBillingBaseUrl"] = json!(url);
    let state = state_with(&a).await;
    bind_product(&state, AppKind::Claude, "codebuddy_oauth").await;
    bind_product(&state, AppKind::Codex, "codebuddy_oauth").await;
    let before = state.account_checkin_view(&a.id, 1).await.unwrap();
    assert!(before.bound && before.international && before.enabled && before.automatic_supported);
    assert_eq!(before.time, "09:00");
    assert!(before.effective_enabled && before.schedule_timezone.is_none());
    assert!(before.next_scheduled_at.unwrap() <= now_ms_i64());
    assert!(
        AccountStore::load_or_default(&state.config_dir)
            .unwrap()
            .buddy_checkins[&a.id]
            .enabled
    );
    assert!(state
        .workbuddy_activity(
            a.id.clone(),
            1,
            crate::state::ActivityCommand::Refresh(false)
        )
        .await
        .is_err());
    assert!(observed.paths.lock().unwrap().is_empty());
    let verified = state.execute_account_checkin(&a.id, 1, true).await.unwrap();
    assert!(verified.automatic_supported && verified.enabled);
    assert_eq!(verified.revision, 0);
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS]);
    assert_eq!(verified.timezone, zone);
    let enabled = state
        .set_account_checkin_policy(&a.id, 1, 0, true, "00:00")
        .await
        .unwrap();
    assert!(enabled.effective_enabled && enabled.next_scheduled_at.unwrap() <= now_ms_i64());
    spawn_account_checkin(state.clone());
    let done = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let view = state.account_checkin_view(&a.id, 1).await.unwrap();
            if view.today_checked_in && !view.quota_pending {
                break view;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(done.today_checked_in && !done.quota_pending);
    assert_eq!(
        done.last_result.unwrap().receipt.unwrap().credit,
        Some(25.0)
    );
    let store = state.accounts_snapshot().await;
    assert_eq!(
        store.accounts[0].quota.as_ref().unwrap().tiers[0].limit,
        Some(100.0)
    );
    assert_eq!(store.buddy_checkins.len(), 1);
    state.begin_shutdown();
    let saved = AccountStore::load_or_default(&state.config_dir).unwrap();
    assert!(saved.buddy_checkins[&a.id].confirmed_today(now_ms_i64()));
    assert!(!saved.buddy_checkins[&a.id].due(&a, now_ms_i64()));
    let paths = observed.paths.lock().unwrap();
    assert_eq!(&paths[..3], [STATUS, STATUS, SUBMIT]);
    // The three resource queries run concurrently before the legacy fallback.
    assert_eq!(paths.len(), 7);
    for path in [
        CODEBUDDY_RESOURCE_SUMMARY_PATH,
        CODEBUDDY_RESOURCE_FREE_PACKAGES_PATH,
        CODEBUDDY_RESOURCE_PAID_PACKAGES_PATH,
    ] {
        assert!(paths[3..6].iter().any(|p| p == path));
    }
    assert_eq!(paths[6], CODEBUDDY_RESOURCE_PATH);
    task.abort();
}

#[tokio::test]
async fn checkin_codebuddy_missing_clock_is_schedule_only_and_rechecks_before_submit() {
    let status = json!({"code":0,"data":{"today_checked_in":false}});
    let (url, observed, task) = mock(
        vec![
            (STATUS, 200, status.clone()),
            (STATUS, 200, status),
            (SUBMIT, 200, json!({"code":0,"data":{"credit":25}})),
        ],
        false,
    )
    .await;
    let a = codebuddy_account(&url);
    let state = state_with(&a).await;
    bind_product(&state, AppKind::Claude, "codebuddy_oauth").await;
    let view = state.execute_account_checkin(&a.id, 1, true).await.unwrap();
    assert!(view.automatic_supported && view.enabled && !view.today_checked_in);
    assert_eq!(view.timezone, "");
    assert_eq!(view.schedule_timezone.as_deref(), Some("Asia/Shanghai"));
    assert_eq!(view.last_result.unwrap().message, "not_checked_in");
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS]);
    let saved = state
        .set_account_checkin_policy(&a.id, 1, 0, true, "00:00")
        .await
        .unwrap();
    assert!(saved.effective_enabled && saved.next_scheduled_at.is_some());
    let mut store = AccountStore::load_or_default(&state.config_dir).unwrap();
    assert!(store.buddy_checkins[&a.id].beijing_schedule);
    crate::state::workbuddy_rewards::pause_restored(&mut store, now_ms_i64());
    assert!(store.buddy_checkins[&a.id].schedule_zone().is_none());
    // Avoid depending on the current minute or the account's scheduled jitter.
    state
        .mutate_accounts_immediate(|s| {
            s.buddy_checkins.get_mut(&a.id).unwrap().next_retry_at = Some(1)
        })
        .await
        .unwrap();
    let done = state.execute_account_checkin(&a.id, 1, true).await.unwrap();
    assert!(done.enabled && done.today_checked_in);
    let saved = AccountStore::load_or_default(&state.config_dir).unwrap();
    let r = &saved.buddy_checkins[&a.id];
    assert!(r.observed_zone.is_none() && r.confirmed_day.is_none());
    assert!(r.confirmed_today(now_ms_i64()) && !r.confirmed_today(now_ms_i64() + 86_400_000));
    assert!(
        state
            .run_account_checkin(a.id, 1)
            .await
            .unwrap()
            .today_checked_in
    );
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS, STATUS, SUBMIT]);
    task.abort();
}

#[tokio::test]
async fn checkin_codebuddy_clock_source_change_or_denial_stops_before_submission() {
    let official = json!({"code":0,"data":{"todayCheckedIn":false,"timeZone":"Asia/Shanghai"}});
    let local = json!({"code":0,"data":{"todayCheckedIn":false,"timeZone":null}});
    for (before, after, supported) in [
        (official.clone(), local.clone(), true),
        (local.clone(), official, true),
        (
            local.clone(),
            json!({"code":0,"data":{"todayCheckedIn":false,"eligible":false}}),
            false,
        ),
        (
            local.clone(),
            json!({"code":0,"data":{"todayCheckedIn":false,"timeZone":"invalid"}}),
            false,
        ),
        (
            local,
            json!({"code":0,"data":{"todayCheckedIn":false,"requiresCaptcha":true}}),
            false,
        ),
    ] {
        let (url, observed, task) =
            mock(vec![(STATUS, 200, before), (STATUS, 200, after)], false).await;
        let a = codebuddy_account(&url);
        let state = state_with(&a).await;
        bind_product(&state, AppKind::Claude, "codebuddy_oauth").await;
        let initial = state.execute_account_checkin(&a.id, 1, true).await.unwrap();
        assert!(initial.automatic_supported && initial.enabled);
        state
            .set_account_checkin_policy(&a.id, 1, 0, true, "09:00")
            .await
            .unwrap();
        let changed = state.run_account_checkin(a.id, 1).await.unwrap();
        assert!(!changed.enabled && changed.revision == 2);
        assert_eq!(changed.automatic_supported, supported);
        assert_eq!(*observed.paths.lock().unwrap(), [STATUS, STATUS]);
        task.abort();
    }
}

#[tokio::test]
async fn checkin_codebuddy_submission_restrictions_also_revoke_local_scheduling() {
    let status = json!({"code":0,"data":{"today_checked_in":false}});
    let (url, observed, task) = mock(
        vec![
            (STATUS, 200, status.clone()),
            (STATUS, 200, status),
            (SUBMIT, 200, json!({"code":400,"msg":"captcha required"})),
        ],
        false,
    )
    .await;
    let a = codebuddy_account(&url);
    let state = state_with(&a).await;
    bind_product(&state, AppKind::Claude, "codebuddy_oauth").await;
    state
        .check_account_checkin_status(a.id.clone(), 1)
        .await
        .unwrap();
    state
        .set_account_checkin_policy(&a.id, 1, 0, true, "09:00")
        .await
        .unwrap();
    let denied = state.run_account_checkin(a.id, 1).await.unwrap();
    assert_eq!(
        denied.last_error_code.as_deref(),
        Some("verification_required")
    );
    assert!(!denied.automatic_supported && !denied.enabled && !denied.pending);
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS, STATUS, SUBMIT]);
    task.abort();
}

#[tokio::test]
async fn checkin_codebuddy_local_midnight_does_not_replay_pending_submission() {
    let status = json!({"code":0,"data":{"today_checked_in":false,"timezone":""}});
    let (url, observed, task) = mock(
        vec![
            (STATUS, 200, status.clone()),
            (STATUS, 200, status.clone()),
            (SUBMIT, 200, json!({"code":0})),
            (STATUS, 200, status),
        ],
        false,
    )
    .await;
    let a = codebuddy_account(&url);
    let state = state_with(&a).await;
    bind_product(&state, AppKind::Claude, "codebuddy_oauth").await;
    state
        .check_account_checkin_status(a.id.clone(), 1)
        .await
        .unwrap();
    assert!(
        state
            .run_account_checkin(a.id.clone(), 1)
            .await
            .unwrap()
            .pending
    );
    state
        .mutate_accounts_immediate(|s| {
            let r = s.buddy_checkins.get_mut(&a.id).unwrap();
            r.attempt_day = r.day(now_ms_i64() - 86_400_000);
            r.next_retry_at = Some(1);
        })
        .await
        .unwrap();
    assert!(state.run_account_checkin(a.id, 1).await.unwrap().pending);
    assert_eq!(
        *observed.paths.lock().unwrap(),
        [STATUS, STATUS, SUBMIT, STATUS]
    );
    task.abort();
}

#[tokio::test]
async fn checkin_codebuddy_rejects_unverified_status_and_never_falls_back() {
    for (http, status) in [
        (404, json!({})),
        (
            200,
            json!({"code":0,"msg":"not eligible","data":{"today_checked_in":false,"timezone":"UTC"}}),
        ),
        (
            200,
            json!({"code":0,"data":{"today_checked_in":false,"timezone":"UTC","canCheckIn":false}}),
        ),
        (
            200,
            json!({"code":0,"data":{"today_checked_in":false,"timezone":0}}),
        ),
        (
            200,
            json!({"code":0,"data":{"today_checked_in":false,"timeZone":"","timezone":"UTC"}}),
        ),
        (200, json!({"code":0,"data":{}})),
        (
            200,
            json!({"code":0,"data":{"today_checked_in":false,"timezone":"invalid"}}),
        ),
        (
            200,
            json!({"code":0,"data":{"todayCheckedIn":false,"timezone":"UTC","requiresCaptcha":true}}),
        ),
        (
            200,
            json!({"code":0,"data":{"todayCheckedIn":true,"today_checked_in":false,"timezone":"UTC"}}),
        ),
    ] {
        let (url, observed, task) = mock(vec![(STATUS, http, status)], false).await;
        let a = codebuddy_account(&url);
        let state = state_with(&a).await;
        bind_product(&state, AppKind::Claude, "codebuddy_oauth").await;
        let view = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
        assert!(!view.today_checked_in && !view.automatic_supported && !view.enabled);
        assert!(state
            .set_account_checkin_policy(&a.id, 1, 0, true, "09:00")
            .await
            .is_err());
        assert_eq!(*observed.paths.lock().unwrap(), [STATUS]);
        task.abort();
    }
}

#[tokio::test]
async fn checkin_codebuddy_stops_before_post_when_the_binding_is_removed() {
    let (url, observed, task) = mock(
        vec![(
            STATUS,
            200,
            json!({"code":0,"data":{"today_checked_in":false,"timezone":"UTC"}}),
        )],
        true,
    )
    .await;
    let a = codebuddy_account(&url);
    let state = state_with(&a).await;
    bind_product(&state, AppKind::Codex, "codebuddy_oauth").await;
    state
        .mutate_accounts_immediate(|store| {
            store.buddy_checkins.insert(
                a.id.clone(),
                AccountCheckin {
                    principal: checkin::principal(&a).unwrap(),
                    international: true,
                    observed_zone: Some("UTC".into()),
                    enabled: true,
                    revision: 1,
                    attempt_day: chrono::Utc::now().format("%Y-%m-%d").to_string(),
                    next_retry_at: Some(1),
                    ..Default::default()
                },
            );
        })
        .await
        .unwrap();
    let running = tokio::spawn({
        let state = state.clone();
        let id = a.id.clone();
        async move { state.execute_account_checkin(&id, 1, true).await }
    });
    let pause = observed.pause.as_ref().unwrap();
    tokio::time::timeout(Duration::from_secs(5), pause.0.notified())
        .await
        .unwrap();
    state
        .mutate_providers_immediate(|providers| providers.providers.clear())
        .await
        .unwrap();
    pause.1.notify_one();
    let cancelled = running.await.unwrap().unwrap();
    assert_eq!(cancelled.pause_reason, Some("unbound"));
    assert!(!cancelled.today_checked_in && !cancelled.effective_enabled);
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS]);
    task.abort();
}

#[tokio::test]
async fn checkin_codebuddy_changed_timezone_turns_off_policy_and_rechecks_uncertain_submit() {
    let status = json!({"code":0,"data":{"todayCheckedIn":false,"timeZone":"UTC"}});
    let other = json!({"code":0,"data":{"todayCheckedIn":false,"timeZone":"Asia/Tokyo"}});
    let (url, observed, task) = mock(
        vec![
            (STATUS, 200, status),
            (STATUS, 200, other.clone()),
            (STATUS, 200, other.clone()),
            (SUBMIT, 200, json!({"code":0})),
            (STATUS, 200, other),
        ],
        false,
    )
    .await;
    let a = codebuddy_account(&url);
    let state = state_with(&a).await;
    bind_product(&state, AppKind::Codex, "codebuddy_oauth").await;
    state
        .check_account_checkin_status(a.id.clone(), 1)
        .await
        .unwrap();
    state
        .set_account_checkin_policy(&a.id, 1, 0, true, "09:00")
        .await
        .unwrap();
    let changed = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
    assert!(!changed.enabled && changed.revision == 2);
    assert_eq!(changed.timezone, "Asia/Tokyo");
    let pending = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
    assert!(pending.pending && !pending.today_checked_in);
    release_retry(&state, &a.id).await;
    assert!(state.run_account_checkin(a.id, 1).await.unwrap().pending);
    assert_eq!(
        *observed.paths.lock().unwrap(),
        [STATUS, STATUS, STATUS, SUBMIT, STATUS]
    );
    task.abort();
}

#[tokio::test]
async fn checkin_international_processing_reconciles_without_another_submission() {
    let unchecked = json!({"code":0,"data":{"today_checked_in":false,"timezone":"UTC"}});
    let (url, observed, task) = mock(
        vec![
            (STATUS, 200, unchecked.clone()),
            (
                SUBMIT,
                200,
                json!({"code":10001,"msg":"请求处理中，请勿重复操作"}),
            ),
            (STATUS, 200, unchecked),
            (
                STATUS,
                200,
                json!({"code":0,"data":{"today_checked_in":true,"timezone":"UTC"}}),
            ),
        ],
        false,
    )
    .await;
    let a = international_account(&url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    let view = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
    assert!(view.pending && !view.today_checked_in && view.next_retry_at.is_some());
    release_retry(&state, &a.id).await;
    let view = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
    assert!(view.pending && !view.today_checked_in);
    release_retry(&state, &a.id).await;
    let view = state.execute_account_checkin(&a.id, 1, true).await.unwrap();
    assert!(!view.pending && view.today_checked_in);
    assert_eq!(
        *observed.paths.lock().unwrap(),
        [STATUS, SUBMIT, STATUS, STATUS]
    );
    task.abort();
}

#[tokio::test]
async fn checkin_international_unknown_zone_does_not_confirm_a_later_business_day() {
    let (url, observed, task) = mock(
        vec![
            (
                STATUS,
                200,
                json!({"code":0,"data":{"today_checked_in":true}}),
            ),
            (
                STATUS,
                200,
                json!({"code":0,"data":{"today_checked_in":false,"timezone":"UTC"}}),
            ),
            (
                STATUS,
                200,
                json!({"code":0,"data":{"today_checked_in":false,"timezone":"UTC"}}),
            ),
            (
                SUBMIT,
                200,
                json!({"code":0,"msg":"签到失败，已签到天数不足 7 天"}),
            ),
        ],
        false,
    )
    .await;
    let a = international_account(&url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    let view = state
        .check_account_checkin_status(a.id.clone(), 1)
        .await
        .unwrap();
    assert_eq!(view.last_result.unwrap().status, CheckinStatus::Already);
    assert!(!view.automatic_supported && !view.today_checked_in);
    assert!(state.accounts_snapshot().await.buddy_checkins[&a.id]
        .confirmed_day
        .is_none());
    // Simulate an older UI still offering a submit after the undated result.
    let view = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
    assert!(view.automatic_supported && !view.today_checked_in);
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS, STATUS]);
    let view = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
    assert_eq!(view.last_result.unwrap().status, CheckinStatus::Error);
    assert!(!view.today_checked_in && !view.pending);
    assert_eq!(
        *observed.paths.lock().unwrap(),
        [STATUS, STATUS, STATUS, SUBMIT]
    );
    task.abort();
}

#[tokio::test]
async fn checkin_international_duplicate_cannot_reuse_a_missing_zone() {
    let (url, observed, task) = mock(
        vec![
            (
                STATUS,
                200,
                json!({"code":0,"data":{"todayCheckedIn":false,"timeZone":"UTC"}}),
            ),
            (STATUS, 503, json!({"code":503})),
            (
                STATUS,
                200,
                json!({"code":0,"data":{"todayCheckedIn":false}}),
            ),
            (
                SUBMIT,
                400,
                json!({"code":400,"message":"今天已签到，请明天再来"}),
            ),
        ],
        false,
    )
    .await;
    let a = international_account(&url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    let view = state
        .check_account_checkin_status(a.id.clone(), 1)
        .await
        .unwrap();
    assert!(view.automatic_supported);
    state
        .set_account_checkin_policy(&a.id, 1, 0, true, "09:00")
        .await
        .unwrap();
    let view = state
        .check_account_checkin_status(a.id.clone(), 1)
        .await
        .unwrap();
    assert!(view.enabled && view.automatic_supported);
    release_retry(&state, &a.id).await;
    let view = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
    assert_eq!(view.last_result.unwrap().status, CheckinStatus::Already);
    assert!(!view.today_checked_in && !view.automatic_supported && !view.enabled);
    assert_eq!(view.timezone, "");
    assert_eq!(
        *observed.paths.lock().unwrap(),
        [STATUS, STATUS, STATUS, SUBMIT]
    );
    task.abort();
}

#[tokio::test]
async fn checkin_international_requires_status_and_never_inherits_cn_defaults() {
    let (url, observed, task) = mock(
        vec![
            (
                STATUS,
                200,
                json!({"code":0,"data":{"today_checked_in":false,"timezone":"UTC"}}),
            ),
            (
                STATUS,
                200,
                json!({"code":0,"data":{"today_checked_in":false,"timezone":"UTC"}}),
            ),
            (
                SUBMIT,
                200,
                json!({"code":0,"data":{"credit":3,"streak_days":2}}),
            ),
        ],
        false,
    )
    .await;
    let a = international_account(&url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    let before = state.account_checkin_view(&a.id, 1).await.unwrap();
    assert!(!before.enabled && !before.automatic_supported);
    assert!(state
        .set_account_checkin_policy(&a.id, 1, 0, true, "09:00")
        .await
        .is_err());
    let view = state
        .check_account_checkin_status(a.id.clone(), 1)
        .await
        .unwrap();
    assert!(!view.enabled && view.automatic_supported && !view.today_checked_in);
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS]);
    let v = state.run_account_checkin(a.id.clone(), 1).await.unwrap();
    assert!(!v.enabled && v.today_checked_in && v.automatic_supported);
    let receipt = v.last_result.unwrap().receipt.unwrap();
    assert_eq!(receipt.credit, Some(3.));
    assert_eq!(receipt.streak_days, Some(2));
    assert!(
        state
            .set_account_checkin_policy(&a.id, 1, 0, true, "10:30")
            .await
            .unwrap()
            .enabled
    );
    state.run_account_checkin(a.id, 1).await.unwrap();
    assert_eq!(*observed.paths.lock().unwrap(), [STATUS, STATUS, SUBMIT]);
    task.abort();
}

#[tokio::test]
async fn workbuddy_streak_defaults_run_without_an_editor_and_recheck_after_makeup() {
    use crate::state::ActivityCommand;
    let streak = "/activity/growth/streak";
    let calendar = "/activity/growth/heatmap";
    let makeup = "/activity/growth/makeup-cards/use";
    let redeem = "/activity/growth/redeem";
    let yesterday = checkin::local_day(now_ms_i64() - 86_400_000);
    let progress = |cards| {
        json!({"code":0,"data":{
            "streak":{"days":7,"cycle_id":"current"}, "makeup_cards":{"balance":cards},
            "redemption_status":{"independent":true,"tier_7d_status":"unlocked"}
        }})
    };
    let days = |score| {
        json!({"code":0,"data":{"cells":[
            {"date":yesterday,"score":score,"can_makeup":true}
        ]}})
    };
    let (url, observed, task) = mock(
        vec![
            (streak, 200, progress(1)),
            (calendar, 200, days(0)),
            (
                makeup,
                200,
                json!({"code":0,"data":{"target_date":yesterday,"success":true}}),
            ),
            (streak, 200, progress(0)),
            (calendar, 200, days(1)),
            (
                redeem,
                200,
                json!({"code":0,"data":{"tier":"7d","credit":5}}),
            ),
        ],
        false,
    )
    .await;
    let mut a = account(&url);
    a.raw.as_mut().unwrap()["testActivityOrigin"] = json!(url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    bind(&state, AppKind::Codex).await;
    let store = AccountStore::load_or_default(&state.config_dir).unwrap();
    assert_eq!(store.workbuddy_activities.len(), 1);
    let record = &store.workbuddy_activities[&a.id];
    assert!(record.policy.daily && record.policy.makeup && record.policy.valid());
    assert_eq!(record.policy.tiers, ["7d", "14d", "28d"]);
    assert_eq!(record.revision, 0);
    assert!(observed.paths.lock().unwrap().is_empty());
    let tick = || state.workbuddy_activity(a.id.clone(), 1, ActivityCommand::Tick);
    let first = tick().await.unwrap();
    assert_eq!(first["operation"]["action"], "makeup");
    assert_eq!(first["operation"]["automatic"], true);
    assert_eq!(first["operation"]["target"], yesterday);
    activity_due(&state, &a.id).await;
    let second = tick().await.unwrap();
    assert_eq!(second["operation"]["action"], "redeem");
    assert_eq!(second["operation"]["target"], "7d");
    assert_eq!(
        *observed.paths.lock().unwrap(),
        [streak, calendar, makeup, streak, calendar, redeem]
    );
    task.abort();
}

#[tokio::test]
async fn workbuddy_streak_defaults_preserve_opt_out_history_and_restore_pause() {
    use crate::domain::accounts::workbuddy_rewards::Policy;
    use crate::state::ActivityCommand;
    let (url, observed, task) = mock(vec![], false).await;
    let a = account(&url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    state
        .set_account_checkin_policy(&a.id, 1, 0, false, "10:20")
        .await
        .unwrap();
    // Pre-upgrade manual sync with no explicitly saved activity policy.
    state
        .mutate_accounts_immediate(|store| {
            let r = store.workbuddy_activities.get_mut(&a.id).unwrap();
            r.policy = Policy::default();
            r.snapshot.cards = Some(3);
            r.version = 4;
            r.retry_at = 123;
        })
        .await
        .unwrap();
    bind(&state, AppKind::Codex).await;
    let run = |cmd| state.workbuddy_activity(a.id.clone(), 1, cmd);
    let migrated = run(ActivityCommand::Read(None)).await.unwrap();
    assert_eq!(migrated["policy"]["tiers"], json!(["7d", "14d", "28d"]));
    assert_eq!(migrated["snapshot"]["cards"], 3);
    assert_eq!(migrated["version"], 4);
    assert_eq!(migrated["retryAt"], 123);
    assert!(!state.account_checkin_view(&a.id, 1).await.unwrap().enabled);
    let off = Policy {
        keep_cards: 2,
        ..Default::default()
    };
    run(ActivityCommand::Policy(0, off)).await.unwrap();
    state
        .mutate_providers_immediate(|p| p.providers.clear())
        .await
        .unwrap();
    bind(&state, AppKind::Claude).await;
    assert!(run(ActivityCommand::Tick).await.unwrap().is_null());
    let mut store = AccountStore::load_or_default(&state.config_dir).unwrap();
    let r = &store.workbuddy_activities[&a.id];
    assert_eq!(r.revision, 1);
    assert!(!r.policy.active());
    assert_eq!(r.policy.keep_cards, 2);
    store.workbuddy_activities.clear();
    assert!(crate::state::workbuddy_rewards::pause_restored(
        &mut store,
        now_ms_i64()
    ));
    let restored = &store.workbuddy_activities[&a.id];
    assert!(!restored.policy.active() && !restored.needs_streak_defaults());
    assert!(observed.paths.lock().unwrap().is_empty());
    task.abort();
}

#[tokio::test]
async fn workbuddy_activity_rechecks_and_deduplicates() {
    use crate::domain::accounts::workbuddy_rewards::*;
    use crate::state::ActivityCommand;
    let mut pages = vec![];
    for _ in 0..2 {
        pages.push((
            "/v2/activity/growth/tasks",
            200,
            json!({"code":0,"data":{"tasks":[{"task_code":"chat_5","accept_status":"completed"}]}}),
        ));
    }
    pages.push((
        "/activity/growth/tasks/chat_5/claim",
        200,
        json!({"code":0,"data":{"credit":5}}),
    ));
    let (url, observed, task) = mock(pages, false).await;
    let mut a = account(&url);
    a.raw.as_mut().unwrap()["testActivityOrigin"] = json!(url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    let refresh = state
        .workbuddy_activity(a.id.clone(), 1, ActivityCommand::Refresh(false))
        .await
        .unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    for _ in 0..2 {
        let view = state
            .workbuddy_activity(
                a.id.clone(),
                1,
                ActivityCommand::Perform {
                    id: id.clone(),
                    version: refresh["version"].as_u64().unwrap(),
                    revision: 0,
                    agreement_confirmation: None,
                    choice: Choice {
                        requires_agreement: false,
                        action: Action::Claim,
                        target: "chat_5".into(),
                    },
                },
            )
            .await
            .unwrap();
        assert_eq!(view["history"][0]["award"]["credit"], json!(5.0));
        assert_eq!(view["quotaPending"], true);
    }
    let paths = observed.paths.lock().unwrap();
    assert_eq!(paths.iter().filter(|s| s.ends_with("/claim")).count(), 1);
    assert!(!paths.iter().any(|s| s.ends_with("/depart")));
    task.abort();
}

#[tokio::test]
async fn activity_tick_does_not_turn_uncertain_draws_into_new_draws_or_read_travel() {
    use crate::domain::accounts::workbuddy_rewards::*;
    use crate::state::ActivityCommand;
    let summary = "/activity/growth/lottery/summary";
    let draw = "/activity/growth/lottery/draw";
    let (url, observed, task) = mock(
        vec![
            (summary, 200, json!({"code":0,"data":{"chances":3}})),
            (draw, 502, json!({"code":0})),
            (summary, 200, json!({"code":0,"data":{"chances":2}})),
        ],
        false,
    )
    .await;
    let mut a = account(&url);
    a.raw.as_mut().unwrap()["testActivityOrigin"] = json!(url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    let run = |command| state.workbuddy_activity(a.id.clone(), 1, command);
    run(ActivityCommand::Policy(
        0,
        Policy {
            draws: 3,
            ..Default::default()
        },
    ))
    .await
    .unwrap();
    let view = run(ActivityCommand::Tick).await.unwrap();
    assert_eq!(view["history"][0]["outcome"], "pending");
    state
        .mutate_accounts_immediate(|store| {
            let r = store.workbuddy_activities.get_mut(&a.id).unwrap();
            r.next_at = 0;
            r.retry_at = 0;
        })
        .await
        .unwrap();
    let after = run(ActivityCommand::Tick).await.unwrap();
    assert_eq!(after["history"], view["history"]);
    assert_eq!(*observed.paths.lock().unwrap(), [summary, draw, summary]);
    let mut restored = state.accounts_snapshot().await;
    assert!(crate::state::workbuddy_rewards::pause_restored(
        &mut restored,
        now_ms_i64()
    ));
    let paused = &restored.workbuddy_activities[&a.id];
    assert_eq!(paused.history[0].outcome, Outcome::Pending);
    assert!(!paused.policy.active());
    assert!(paused.choices(now_ms_i64()).is_empty());
    assert_eq!(paused.regular_budget.as_ref().unwrap().1, 0);
    task.abort();
}

async fn activity_due(state: &ServerState, id: &str) {
    state
        .mutate_accounts_immediate(|store| {
            let r = store.workbuddy_activities.get_mut(id).unwrap();
            r.next_at = 0;
            r.retry_at = 0;
        })
        .await
        .unwrap();
}

fn first_task(status: &str) -> Value {
    json!({"code":0,"data":{"tasks":[{"task_code":"first_buddy","accept_status":status}]}})
}

fn no_buddy(agreed: bool, eligible: bool) -> Value {
    json!({"code":0,"data":{"buddy":null,"agreement_accepted":agreed,"can_adopt":eligible}})
}

fn empty_gallery() -> (&'static str, u16, Value) {
    (BUDDY_LIST, 200, json!({"code":0,"data":{"buddies":[]}}))
}

fn agreement(agreed: bool) -> (&'static str, u16, Value) {
    (AGREEMENT, 200, json!({"code":0,"data":{"agreed":agreed}}))
}

fn single_first_task(status: &str) -> (&'static str, u16, Value) {
    let mut task = json!({
        "task_code":"first_buddy", "task_type":"single", "accept_status":status,
        "title":"领取一只 Buddy", "task_desc":"新建 1 个任务并发起对话。",
        "locked":false, "reward_credit":300, "reward_energy":8, "reward_buddy":true
    });
    if status != "not_accepted" {
        task["instance_id"] = json!(42);
    }
    (GROWTH_TASKS, 200, json!({"code":0,"data":{"tasks":[task]}}))
}

#[tokio::test]
async fn auto_adopt_accepts_single_once_then_waits_for_completion_consent_and_ownership() {
    use crate::domain::accounts::workbuddy_rewards::Policy;
    use crate::state::ActivityCommand::{Policy as SetPolicy, Refresh, Tick};
    let absent = (BUDDY_INFO, 200, json!({"code":0,"data":{"buddy":null}}));
    let open = single_first_task("not_accepted");
    let (url, observed, task) = mock(
        vec![
            // Full manual sync plus the website comparison, then scheduled recheck.
            open.clone(), absent.clone(), empty_gallery(), open.clone(),
            open.clone(), absent.clone(), empty_gallery(),
            (ACCEPT_FIRST, 200, json!({"code":0,"data":{"results":[{"task_code":"first_buddy","status":"accepted"}]}})),
            open, absent.clone(), empty_gallery(),
            single_first_task("in_progress"), absent.clone(), empty_gallery(),
            single_first_task("completed"), absent.clone(), empty_gallery(), agreement(false),
            single_first_task("completed"), absent, empty_gallery(), agreement(true),
            (FIRST_BUDDY, 200, json!({"code":0,"data":{"buddy":{"id":1},"credit":17}})),
            single_first_task("claimed"), (BUDDY_INFO, 200, json!({"code":0,"data":{"buddy":{"id":1}}})),
        ], false,
    ).await;
    let mut a = account(&url);
    a.raw.as_mut().unwrap()["testActivityOrigin"] = json!(url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    let run = |command| state.workbuddy_activity(a.id.clone(), 1, command);
    run(SetPolicy(
        0,
        Policy {
            auto_adopt: true,
            ..Default::default()
        },
    ))
    .await
    .unwrap();
    let synced = run(Refresh(false)).await.unwrap();
    assert_eq!(synced["adoptionStatus"], "acceptanceRequired");
    assert_eq!(
        synced["choices"],
        json!([{"action":"accept","target":"first_buddy"}])
    );
    assert!(observed.writes.lock().unwrap().is_empty());
    let accepted = run(Tick).await.unwrap();
    assert_eq!(accepted["adoptionStatus"], "acceptancePending");
    assert_eq!(accepted["operation"]["automatic"], true);
    assert_eq!(accepted["operation"]["action"], "accept");
    assert!(accepted["operation"]["award"].is_null());
    assert_eq!(accepted["quotaPending"], false);
    for expected in [
        "acceptancePending",
        "taskRequired",
        "agreementRequired",
        "pending",
        "adopted",
    ] {
        activity_due(&state, &a.id).await;
        let view = run(Tick).await.unwrap();
        assert_eq!(view["adoptionStatus"], expected, "{view}");
        if !matches!(expected, "pending" | "adopted") {
            assert_eq!(*observed.writes.lock().unwrap(), [ACCEPT_FIRST]);
        }
        if expected == "taskRequired" {
            assert_eq!(view["history"][0]["outcome"], "reconciled");
        }
        if expected == "adopted" {
            assert_eq!(view["policy"]["autoAdopt"], false);
            assert_eq!(view["quotaPending"], true);
            assert_eq!(view["history"][0]["award"]["credit"], json!(17.0));
        }
    }
    assert_eq!(
        *observed.writes.lock().unwrap(),
        [ACCEPT_FIRST, FIRST_BUDDY]
    );
    task.abort();
}

#[tokio::test]
async fn first_buddy_manual_acceptance_rechecks_the_task_and_recovers_without_replay() {
    use crate::domain::accounts::workbuddy_rewards::Choice;
    use crate::state::ActivityCommand::{Perform, Refresh, Tick};
    for changed in [true, false] {
        let absent = (BUDDY_INFO, 200, json!({"code":0,"data":{"buddy":null}}));
        let open = single_first_task("not_accepted");
        let mut recheck = open.clone();
        if changed {
            recheck.2["data"]["tasks"][0]["task_type"] = json!("auto");
        }
        let (url, observed, task) = mock(
            vec![
                open.clone(),
                absent.clone(),
                empty_gallery(),
                open.clone(),
                recheck,
                absent.clone(),
                empty_gallery(),
                (ACCEPT_FIRST, 500, json!({"code":500})),
                open,
                absent.clone(),
                empty_gallery(),
                single_first_task("accepted"),
                absent,
                empty_gallery(),
            ],
            false,
        )
        .await;
        let mut a = account(&url);
        a.raw.as_mut().unwrap()["testActivityOrigin"] = json!(url);
        let state = state_with(&a).await;
        bind(&state, AppKind::Claude).await;
        let run = |cmd| state.workbuddy_activity(a.id.clone(), 1, cmd);
        let view = run(Refresh(false)).await.unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let choice: Choice = serde_json::from_value(view["choices"][0].clone()).unwrap();
        let perform = || Perform {
            id: id.clone(),
            revision: view["revision"].as_u64().unwrap(),
            version: view["version"].as_u64().unwrap(),
            choice: choice.clone(),
            agreement_confirmation: None,
        };
        if changed {
            assert!(run(perform()).await.is_err());
            assert!(observed.writes.lock().unwrap().is_empty());
        } else {
            for _ in 0..2 {
                let result = run(perform()).await.unwrap();
                assert_eq!(result["operation"]["outcome"], "pending");
                assert_eq!(result["operation"]["automatic"], false);
            }
            activity_due(&state, &a.id).await;
            let waiting = run(Tick).await.unwrap();
            assert_eq!(waiting["adoptionStatus"], "acceptancePending");
            assert_eq!(waiting["choices"], json!([]));
            activity_due(&state, &a.id).await;
            let after = run(Tick).await.unwrap();
            assert_eq!(after["history"][0]["outcome"], "reconciled");
            assert_eq!(after["adoptionStatus"], "taskRequired");
            assert_eq!(*observed.writes.lock().unwrap(), [ACCEPT_FIRST]);
        }
        task.abort();
    }
}

#[tokio::test]
async fn auto_adopt_new_account_needs_real_completion_and_official_consent() {
    use crate::domain::accounts::workbuddy_rewards::Policy;
    use crate::state::ActivityCommand::{Policy as SetPolicy, Tick};
    let absent = (
        BUDDY_INFO,
        200,
        json!({"code":0,"data":{"buddy":null,"buddy_visible":false}}),
    );
    let first = json!({"code":0,"data":{"tasks":[{"task_code":"first_buddy","accept_status":"not_accepted","task_type":"auto","task_desc":"New task","progress":{"current":0,"target":1},"reward_buddy":true,"reward_credit":300,"reward_energy":8}]}});
    let (url, observed, task) = mock(
        vec![
            (GROWTH_TASKS, 200, first),
            absent.clone(),
            empty_gallery(),
            (GROWTH_TASKS, 200, first_task("in_progress")),
            absent.clone(),
            empty_gallery(),
            (GROWTH_TASKS, 200, first_task("completed")),
            absent.clone(),
            empty_gallery(),
            (AGREEMENT, 500, json!({})),
            (GROWTH_TASKS, 200, first_task("completed")),
            absent.clone(),
            empty_gallery(),
            agreement(false),
            (GROWTH_TASKS, 200, first_task("completed")),
            absent.clone(),
            empty_gallery(),
            agreement(true),
            (
                FIRST_BUDDY,
                200,
                json!({"code":0,"data":{"buddy":{"id":1}}}),
            ),
            (GROWTH_TASKS, 200, first_task("claimed")),
            absent,
            (
                BUDDY_LIST,
                200,
                json!({"code":0,"data":{"buddies":[{"instance_id":1}]}}),
            ),
        ],
        false,
    )
    .await;
    let mut a = account(&url);
    a.raw.as_mut().unwrap()["testActivityOrigin"] = json!(url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    let run = |command| state.workbuddy_activity(a.id.clone(), 1, command);
    let policy = Policy {
        auto_adopt: true,
        ..Default::default()
    };
    run(SetPolicy(0, policy.clone())).await.unwrap();
    assert!(run(SetPolicy(
        1,
        Policy {
            adoption_agreement_confirmed: true,
            ..policy
        }
    ))
    .await
    .is_err());
    for (step, expected) in [
        "taskRequired",
        "taskRequired",
        "agreementUnknown",
        "agreementRequired",
        "pending",
        "adopted",
    ]
    .iter()
    .enumerate()
    {
        activity_due(&state, &a.id).await;
        let view = run(Tick).await.unwrap();
        assert_eq!(view["adoptionStatus"], *expected, "{view}");
        if step == 0 {
            let task = &view["snapshot"]["tasks"][0];
            assert_eq!(task["taskType"], "auto");
            assert_eq!(task["description"], "New task");
            assert_eq!(task["current"], 0);
            assert_eq!(task["rewardEnergy"], 8);
            assert_eq!(task["rewardBuddy"], true);
        }
        if step == 1 {
            assert_eq!(view["snapshot"]["tasks"][0]["state"], "in_progress");
        }
        if step < 4 {
            assert!(observed.writes.lock().unwrap().is_empty());
        }
        if step == 3 {
            assert_eq!(view["choices"][0]["requiresAgreement"], true);
        }
        if step == 5 {
            assert_eq!(view["policy"]["autoAdopt"], false);
            assert_eq!(view["history"][0]["outcome"], "reconciled");
            assert_eq!(view["history"][0]["award"]["credit"], Value::Null);
        }
    }
    assert_eq!(*observed.writes.lock().unwrap(), [FIRST_BUDDY]);
    task.abort();
}

#[tokio::test]
async fn adoption_web_comparison_is_read_only_and_cannot_override_incomplete_tasks() {
    use crate::state::ActivityCommand::Refresh;
    let (url, observed, task) = mock(
        vec![
            (GROWTH_TASKS, 200, first_task("not_accepted")),
            (BUDDY_INFO, 200, json!({"code":0,"data":{"buddy":null}})),
            (BUDDY_LIST, 404, json!({"code":404})),
            ("/activity/growth/buddy/visible", 404, json!({"code":404})),
            (
                "/v2/activity/growth/buddy/visible",
                200,
                json!({"code":0,"data":{"has_buddy":false,"buddy_visible":false}}),
            ),
            (GROWTH_TASKS, 200, first_task("completed")),
        ],
        false,
    )
    .await;
    let mut a = account(&url);
    a.raw.as_mut().unwrap()["testActivityOrigin"] = json!(url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    let view = state
        .workbuddy_activity(a.id.clone(), 1, Refresh(false))
        .await
        .unwrap();
    assert_eq!(view["snapshot"]["webTaskState"], "completed");
    assert_eq!(view["adoptionStatus"], "taskRequired");
    assert_eq!(view["snapshot"]["tasks"][0]["state"], "not_accepted");
    assert_eq!(view["snapshot"]["buddy"], false);
    assert!(observed.writes.lock().unwrap().is_empty());
    assert_eq!(view["choices"], json!([]));
    task.abort();
}

#[tokio::test]
async fn manual_adoption_confirms_only_once_and_rechecks_before_claim() {
    use crate::domain::accounts::workbuddy_rewards::{Choice, Policy, FIRST_BUDDY_TERMS};
    use crate::state::ActivityCommand::{Perform, Policy as SetPolicy, Tick};
    for after in ["agreed", "unsigned", "owned", "lost", "task_changed"] {
        let absent = (BUDDY_INFO, 200, json!({"code":0,"data":{"buddy":null}}));
        let completed = (GROWTH_TASKS, 200, first_task("completed"));
        let mut replies = vec![
            completed.clone(),
            absent.clone(),
            empty_gallery(),
            agreement(false),
            completed.clone(),
            absent.clone(),
            empty_gallery(),
            agreement(false),
            if after == "lost" {
                (AGREEMENT, 502, json!({}))
            } else {
                (AGREEMENT, 200, json!({"code":0,"data":{}}))
            },
            if after == "task_changed" {
                (GROWTH_TASKS, 200, first_task("not_accepted"))
            } else {
                completed
            },
            absent.clone(),
            if after == "owned" {
                (
                    BUDDY_LIST,
                    200,
                    json!({"code":0,"data":{"buddies":[{"instance_id":1}]}}),
                )
            } else {
                empty_gallery()
            },
            agreement(after != "unsigned"),
        ];
        if after == "agreed" {
            replies.extend([
                (
                    FIRST_BUDDY,
                    200,
                    json!({"code":0,"data":{"buddy":{"id":1},"credit":300}}),
                ),
                (GROWTH_TASKS, 200, first_task("claimed")),
                (BUDDY_INFO, 200, json!({"code":0,"data":{"buddy":{"id":1}}})),
            ]);
        }
        let (url, observed, task) = mock(replies, false).await;
        let mut a = account(&url);
        a.raw.as_mut().unwrap()["testActivityOrigin"] = json!(url);
        let state = state_with(&a).await;
        bind(&state, AppKind::Claude).await;
        let run = |command| state.workbuddy_activity(a.id.clone(), 1, command);
        run(SetPolicy(
            0,
            Policy {
                auto_adopt: true,
                ..Default::default()
            },
        ))
        .await
        .unwrap();
        let view = run(Tick).await.unwrap();
        assert!(observed.writes.lock().unwrap().is_empty());
        let choice: Choice = serde_json::from_value(view["choices"][0].clone()).unwrap();
        assert!(choice.requires_agreement);
        let id = uuid::Uuid::new_v4().to_string();
        let send = |ver: Option<&str>| Perform {
            id: id.clone(),
            revision: 1,
            version: view["version"].as_u64().unwrap(),
            choice: choice.clone(),
            agreement_confirmation: ver.map(str::to_string),
        };
        for invalid in [None, Some("old")] {
            assert!(run(send(invalid)).await.is_err());
        }
        assert!(observed.writes.lock().unwrap().is_empty());
        for _ in 0..2 {
            let result = run(send(Some(FIRST_BUDDY_TERMS))).await.unwrap();
            assert_eq!(result["operation"]["automatic"], false);
            assert_eq!(result["operation"]["agreementVersion"], FIRST_BUDDY_TERMS);
            if after == "agreed" {
                assert_eq!(result["operation"]["outcome"], "pending");
            } else {
                assert_eq!(result["operation"]["reason"], "agreement_unverified");
            }
        }
        if after == "agreed" {
            activity_due(&state, &a.id).await;
            assert_eq!(run(Tick).await.unwrap()["adoptionStatus"], "adopted");
            assert_eq!(*observed.writes.lock().unwrap(), [AGREEMENT, FIRST_BUDDY]);
        } else {
            assert_eq!(*observed.writes.lock().unwrap(), [AGREEMENT]);
        }
        task.abort();
    }
}

#[tokio::test]
async fn auto_adopt_waits_for_qualification_and_observation_before_departure() {
    use crate::domain::accounts::workbuddy_rewards::Policy;
    use crate::state::ActivityCommand::{Policy as SetPolicy, Read, Tick};
    let travel = "/activity/growth/buddy/travel/status";
    let config = "/activity/growth/buddy/travel/config";
    let depart = "/activity/growth/buddy/travel/depart";
    let collect = "/activity/growth/buddy/travel/claim";
    let buddy = json!({"code":0,"data":{"buddy":{"id":1}}});
    let locations = json!({"code":0,"data":{"locations":[{"id":8,"name":"Park"}]}});
    let idle = json!({"code":0,"data":{"state":"idle","daily_limit_reached":false}});
    let (url, observed, task) = mock(
        vec![
            (GROWTH_TASKS, 200, first_task("accepted")),
            (BUDDY_INFO, 200, no_buddy(false, false)),
            empty_gallery(),
            (GROWTH_TASKS, 200, first_task("completed")),
            (BUDDY_INFO, 200, no_buddy(false, true)),
            empty_gallery(),
            agreement(false),
            (GROWTH_TASKS, 200, first_task("completed")),
            (BUDDY_INFO, 200, no_buddy(true, false)),
            empty_gallery(),
            (GROWTH_TASKS, 200, first_task("completed")),
            (BUDDY_INFO, 200, no_buddy(true, true)),
            empty_gallery(),
            agreement(true),
            (
                FIRST_BUDDY,
                200,
                json!({"code":0,"data":{"buddy":{"id":1},"credit":2}}),
            ),
            (GROWTH_TASKS, 200, first_task("completed")),
            (BUDDY_INFO, 200, no_buddy(true, true)),
            empty_gallery(),
            agreement(true),
            (GROWTH_TASKS, 200, first_task("claimed")),
            (BUDDY_INFO, 200, buddy.clone()),
            (travel, 200, idle.clone()),
            (config, 200, locations.clone()),
            (depart, 200, json!({"code":0,"data":{"record_id":123}})),
            (BUDDY_INFO, 200, buddy.clone()),
            (
                travel,
                200,
                json!({"code":0,"data":{"state":"arrived","record_id":123}}),
            ),
            (config, 200, locations.clone()),
            (
                collect,
                200,
                json!({"code":0,"data":{"record_id":123,"reward_credit":3}}),
            ),
            (BUDDY_INFO, 200, buddy),
            (travel, 200, idle),
            (config, 200, locations),
            (depart, 200, json!({"code":0,"data":{"record_id":124}})),
        ],
        false,
    )
    .await;
    let mut a = account(&url);
    a.raw.as_mut().unwrap()["testActivityOrigin"] = json!(url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    let run = |command| state.workbuddy_activity(a.id.clone(), 1, command);
    let policy = Policy {
        auto_adopt: true,
        destination: Some(8),
        repeat: true,
        collect: true,
        ..Default::default()
    };
    run(SetPolicy(0, policy.clone())).await.unwrap();
    assert_eq!(run(Read(None)).await.unwrap()["policy"]["autoAdopt"], true);
    assert!(observed.paths.lock().unwrap().is_empty());
    for expected in [
        "taskRequired",
        "agreementRequired",
        "eligibilityRequired",
        "pending",
        "pending",
    ] {
        activity_due(&state, &a.id).await;
        let view = run(Tick).await.unwrap();
        assert_eq!(view["adoptionStatus"], expected, "{view}");
        assert_eq!(view["policy"]["autoAdopt"], true);
        assert_eq!(view["quotaPending"], false);
        if expected == "pending" {
            assert_eq!(view["history"][0]["automatic"], true);
            assert_eq!(view["history"][0]["outcome"], "pending");
            assert_eq!(view["history"][0]["award"]["credit"], json!(2.0));
        } else {
            assert_eq!(view["history"], json!([]));
        }
        assert!(!observed.paths.lock().unwrap().contains(&travel.to_string()));
    }
    activity_due(&state, &a.id).await;
    let view = run(Tick).await.unwrap();
    assert_eq!(view["adoptionStatus"], "adopted");
    assert_eq!(view["policy"]["autoAdopt"], false);
    assert_eq!(view["policy"]["collect"], true);
    assert_eq!(view["policy"]["repeat"], true);
    assert_eq!(view["quotaPending"], true);
    assert_eq!(view["history"][1]["outcome"], "reconciled");
    assert_eq!(view["history"][0]["action"], "depart");
    assert_eq!(view["history"][0]["target"], "8");
    assert_eq!(view["revision"], 2);
    assert!(run(SetPolicy(2, policy)).await.is_err());
    for (action, target) in [("collect", "123"), ("depart", "8")] {
        // Advance past departure deduplication without contacting quota services.
        state
            .mutate_accounts_immediate(|store| {
                let r = store.workbuddy_activities.get_mut(&a.id).unwrap();
                r.next_at = 0;
                r.quota_at = i64::MAX;
                r.history.last_mut().unwrap().at -= 600_000;
            })
            .await
            .unwrap();
        let next = run(Tick).await.unwrap();
        assert_eq!(next["history"][0]["action"], action);
        assert_eq!(next["history"][0]["target"], target);
        assert_eq!(next["history"][0]["outcome"], "confirmed");
        assert_eq!(next["policy"]["autoAdopt"], false);
    }
    let paths = observed.paths.lock().unwrap();
    assert_eq!(
        paths.iter().filter(|s| s.as_str() == FIRST_BUDDY).count(),
        1
    );
    assert_eq!(paths.iter().filter(|s| s.as_str() == collect).count(), 1);
    assert_eq!(paths.iter().filter(|s| s.as_str() == depart).count(), 2);
    assert!(paths.ends_with(&[travel.into(), config.into(), depart.into()]));
    task.abort();
}

#[tokio::test]
async fn auto_adopt_alone_recovers_unknown_result_read_only_after_disabling() {
    use crate::domain::accounts::workbuddy_rewards::Policy;
    use crate::state::ActivityCommand;
    let (url, observed, task) = mock(
        vec![
            (GROWTH_TASKS, 200, first_task("completed")),
            (BUDDY_INFO, 200, no_buddy(true, true)),
            empty_gallery(),
            agreement(true),
            (FIRST_BUDDY, 502, json!({"code":502})),
            (GROWTH_TASKS, 200, first_task("completed")),
            (BUDDY_INFO, 200, no_buddy(true, true)),
            empty_gallery(),
            agreement(true),
            (GROWTH_TASKS, 200, first_task("claimed")),
            (BUDDY_INFO, 200, json!({"code":0,"data":{"buddy":{"id":1}}})),
        ],
        false,
    )
    .await;
    let mut a = account(&url);
    a.raw.as_mut().unwrap()["testActivityOrigin"] = json!(url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    let run = |command| state.workbuddy_activity(a.id.clone(), 1, command);
    run(ActivityCommand::Policy(
        0,
        Policy {
            auto_adopt: true,
            ..Default::default()
        },
    ))
    .await
    .unwrap();
    let view = run(ActivityCommand::Tick).await.unwrap();
    assert_eq!(view["adoptionStatus"], "pending");
    let mut restored = state.accounts_snapshot().await;
    crate::state::workbuddy_rewards::pause_restored(&mut restored, now_ms_i64());
    let paused = &restored.workbuddy_activities[&a.id];
    assert!(!paused.policy.active());
    assert_eq!(json!(paused.adoption_status(now_ms_i64())), "pending");
    activity_due(&state, &a.id).await;
    assert_eq!(
        run(ActivityCommand::Tick).await.unwrap()["adoptionStatus"],
        "pending"
    );
    run(ActivityCommand::Policy(1, Policy::default()))
        .await
        .unwrap();
    let view = run(ActivityCommand::Tick).await.unwrap();
    assert_eq!(view["adoptionStatus"], "adopted");
    assert_eq!(view["nextAt"], 0);
    assert_eq!(view["history"][0]["outcome"], "reconciled");
    assert_eq!(
        *observed.paths.lock().unwrap(),
        [
            GROWTH_TASKS,
            BUDDY_INFO,
            BUDDY_LIST,
            AGREEMENT,
            FIRST_BUDDY,
            GROWTH_TASKS,
            BUDDY_INFO,
            BUDDY_LIST,
            AGREEMENT,
            GROWTH_TASKS,
            BUDDY_INFO
        ]
    );
    task.abort();
}

#[tokio::test]
async fn auto_adopt_revoked_during_read_prevents_dispatch() {
    use crate::domain::accounts::workbuddy_rewards::Policy;
    use crate::state::ActivityCommand;
    let (url, observed, task) = mock(
        vec![
            (GROWTH_TASKS, 200, first_task("completed")),
            (BUDDY_INFO, 200, no_buddy(true, true)),
            empty_gallery(),
            agreement(true),
        ],
        true,
    )
    .await;
    let mut a = account(&url);
    a.raw.as_mut().unwrap()["testActivityOrigin"] = json!(url);
    let state = state_with(&a).await;
    bind(&state, AppKind::Claude).await;
    let run = |command| state.workbuddy_activity(a.id.clone(), 1, command);
    run(ActivityCommand::Policy(
        0,
        Policy {
            auto_adopt: true,
            ..Default::default()
        },
    ))
    .await
    .unwrap();
    let pause = observed.pause.as_ref().unwrap();
    let (read, _) = tokio::join!(run(ActivityCommand::Tick), async {
        tokio::time::timeout(Duration::from_secs(5), pause.0.notified())
            .await
            .unwrap();
        run(ActivityCommand::Policy(1, Policy::default()))
            .await
            .unwrap();
        pause.1.notify_one();
    });
    assert!(read.is_err());
    assert_eq!(
        *observed.paths.lock().unwrap(),
        [GROWTH_TASKS, BUDDY_INFO, BUDDY_LIST, AGREEMENT]
    );
    assert_eq!(
        run(ActivityCommand::Read(None)).await.unwrap()["history"],
        json!([])
    );
    task.abort();
}
