use super::*;
use crate::market_lease::{Command, Grant, Operation};
use crate::state::tests::{test_state, test_state_at};
use axum::http::{header::AUTHORIZATION, HeaderMap, StatusCode};
use axum::{routing::post, Json, Router};
use serde_json::json;
use std::fs;
use std::net::{IpAddr, Ipv4Addr};

const SECRET: &str = "synthetic-alert-secret-7d2e";
const SESSION: &str = "service-alert-test-session";

type Received = Arc<Mutex<Vec<Value>>>;

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl tracing_subscriber::fmt::MakeWriter<'_> for Logs {
    type Writer = Self;

    fn make_writer(&self) -> Self {
        self.clone()
    }
}

/// A custom webhook on this machine that keeps what it is sent.
async fn webhook() -> (AlertChannel, Received) {
    let received = Received::default();
    let seen = received.clone();
    let app = Router::new().route(
        "/:key",
        post(move |Json(body): Json<Value>| {
            seen.lock().unwrap().push(body);
            async { StatusCode::NO_CONTENT }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/{SECRET}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (AlertChannel::Webhook { url }, received)
}

async fn state_with_service() -> (ServerState, String) {
    let state = test_state();
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    let bundle = state
        .upsert_provider_bundle_command(
            serde_json::from_value(json!({
                "id": "svc", "familyId": "family.custom_http", "name": "Main service",
                "modelPolicy": "passthrough",
                "surfaces": [
                    {"app": "claude", "enabled": false, "profileId": "claude.custom_http",
                     "customBinding": {"upstreamProtocol": "anthropic_messages", "authScheme": "bearer"}},
                    {"app": "gemini", "enabled": false, "profileId": "gemini.custom_http",
                     "customBinding": {"upstreamProtocol": "gemini_native", "authScheme": "api_key"}},
                    {"app": "codex", "enabled": true, "profileId": "codex.custom_http",
                     "endpoint": "http://127.0.0.1:9/v1",
                     "customBinding": {"upstreamProtocol": "open_ai_responses", "authScheme": "bearer"},
                     "credentialPatches": {"/settingsConfig/apiKey": {"action": "replace", "value": "fixture"}}}
                ]
            }))
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap();
    let id = bundle.surfaces[&AppKind::Codex].provider.id.clone();
    (state, id)
}

async fn request(state: &ServerState, provider_id: &str, status: u16, at_ms: u128) {
    let mut log = UsageLog::new(
        AppKind::Codex,
        provider_id.into(),
        "Main service".into(),
        ProviderType::Codex,
        status,
        1,
        UsageModelMetadata::default(),
        TokenUsage::default(),
    );
    log.bundle_id = "svc".into();
    log.created_at_ms = at_ms;
    log.started_at_ms = at_ms;
    log.completed_at_ms = at_ms;
    state.push_usage_log(log).await.unwrap();
}

async fn owner_headers(state: &ServerState) -> HeaderMap {
    state
        .push_session(Session {
            token: SESSION.into(),
        })
        .await;
    HeaderMap::from_iter([(AUTHORIZATION, format!("Bearer {SESSION}").parse().unwrap())])
}

fn alerts_file(state: &ServerState) -> PathBuf {
    crate::domain::settings::service_alerts::service_alerts_path(&state.config_dir)
}

#[tokio::test]
async fn nothing_is_checked_or_written_until_a_channel_is_set() {
    let (state, id) = state_with_service().await;
    let now = crate::infra::time::now_ms();
    for ago in 1..=3 {
        request(&state, &id, 502, now - ago * 1_000).await;
    }
    check_service_alerts(&state).await.unwrap();
    assert!(state
        .send_service_alert(AlertEvent::Test, Vec::new())
        .await
        .unwrap()
        .is_none());
    assert!(!alerts_file(&state).exists());
    assert!(state.service_alerts_view().await.channel.is_none());
}

#[tokio::test]
async fn an_outage_and_its_recovery_are_sent_once_across_restarts() {
    let (state, id) = state_with_service().await;
    let (channel, received) = webhook().await;
    state
        .configure_service_alerts(Some(channel), false)
        .await
        .unwrap()
        .unwrap();
    let now = crate::infra::time::now_ms();
    for ago in [60_000, 50_000] {
        request(&state, &id, 502, now - ago).await;
    }
    check_service_alerts(&state).await.unwrap();
    assert!(received.lock().unwrap().is_empty());
    request(&state, &id, 502, now - 40_000).await;
    check_service_alerts(&state).await.unwrap();
    check_service_alerts(&state).await.unwrap();
    {
        let received = received.lock().unwrap();
        assert_eq!(received.len(), 1);
        assert_eq!(received[0]["event"], "service.down");
        assert_eq!(received[0]["services"][0]["id"], "svc");
        assert_eq!(received[0]["services"][0]["reason"], "upstream");
        assert_eq!(
            received[0]["services"][0]["sinceMs"],
            json!((now - 60_000) as u64)
        );
    }

    let config_dir = state.config_dir.clone();
    drop(state);
    let state = test_state_at(config_dir);
    check_service_alerts(&state).await.unwrap();
    assert_eq!(received.lock().unwrap().len(), 1);
    request(&state, &id, 200, now - 30_000).await;
    check_service_alerts(&state).await.unwrap();
    check_service_alerts(&state).await.unwrap();
    let received = received.lock().unwrap();
    assert_eq!(received.len(), 2);
    assert_eq!(received[1]["event"], "service.recovered");
}

#[tokio::test]
async fn the_address_never_leaves_the_settings_file() {
    let logs = Logs::default();
    let _capture = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_writer(logs.clone())
            .finish(),
    );
    let (state, _) = state_with_service().await;
    let headers = owner_headers(&state).await;
    let (channel, received) = webhook().await;
    let AlertChannel::Webhook { url } = &channel else {
        unreachable!()
    };
    let saved = crate::api::service_alerts::save_service_alerts(
        &state,
        &headers,
        json!({"channel": {"type": "webhook", "url": url}, "notifyQuota": true}),
    )
    .await
    .unwrap();
    let tested = crate::api::service_alerts::test_service_alerts(&state, &headers)
        .await
        .unwrap();
    assert_eq!(tested["error"], Value::Null);
    assert!(tested["settings"]["lastSentAtMs"].is_u64());
    assert_eq!(received.lock().unwrap()[0]["event"], "test");
    let read = crate::api::service_alerts::read_service_alerts(&state, &headers)
        .await
        .unwrap();
    assert!(read.notify_quota);
    assert_eq!(read.channel.as_ref().unwrap().tail, "7d2e");
    // A refused address is not quoted back.
    let refused = crate::api::service_alerts::save_service_alerts(
        &state,
        &headers,
        json!({"channel": {"type": SECRET}, "notifyQuota": true}),
    )
    .await
    .unwrap_err();
    // An unreachable address is reported without naming it.
    let failed = {
        let closed = tokio::net::TcpSocket::new_v4().unwrap();
        closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let url = format!("http://{}/{SECRET}", closed.local_addr().unwrap());
        state
            .configure_service_alerts(Some(AlertChannel::Webhook { url }), true)
            .await
            .unwrap()
            .unwrap();
        crate::api::service_alerts::test_service_alerts(&state, &headers)
            .await
            .unwrap()
    };
    assert_eq!(failed["error"], json!({"code": "unreachable"}));
    let printed = crate::admin::config_print_json(&Cli {
        host: IpAddr::V4(Ipv4Addr::LOCALHOST),
        port: 0,
        config_dir: Some(state.config_dir.clone()),
        web_dist_dir: None,
        log_level: "warn".into(),
        command: None,
    })
    .unwrap();
    let logged = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(logged.contains("service alert was not delivered"));
    for shown in [
        serde_json::to_string(&saved).unwrap(),
        tested.to_string(),
        serde_json::to_string(&read).unwrap(),
        format!("{refused:?}"),
        failed.to_string(),
        printed,
        logged,
    ] {
        assert!(!shown.contains(SECRET), "{shown}");
    }
    assert!(!crate::market_lease::portable_name("service-alerts.json"));
    assert!(fs::read_to_string(alerts_file(&state))
        .unwrap()
        .contains(SECRET));

    crate::api::service_alerts::disable_service_alerts(&state, &headers)
        .await
        .unwrap();
    assert!(!alerts_file(&state).exists());
}

#[tokio::test]
async fn a_rented_client_neither_checks_nor_changes_alerts() {
    let (state, id) = state_with_service().await;
    let headers = owner_headers(&state).await;
    let (channel, received) = webhook().await;
    state
        .configure_service_alerts(Some(channel), false)
        .await
        .unwrap()
        .unwrap();
    let now = crate::infra::time::now_ms();
    for ago in 1..=3 {
        request(&state, &id, 502, now - ago * 1_000).await;
    }
    let seconds = chrono::Utc::now().timestamp();
    let owner = "seller@example.com";
    let lease = |sequence, action| {
        state
            .market_workspace
            .apply(Command { sequence, action }, owner, seconds, true)
            .unwrap()
    };
    lease(
        1,
        Operation::List {
            owner_email: owner.into(),
        },
    );
    lease(
        2,
        Operation::Begin {
            grant: Grant {
                lease_id: "ee983484-2e81-499a-b3d4-10708cde2747".into(),
                alias: "rent-123456789abcdef12345".into(),
                tenant_email: "tenant@example.com".into(),
                buyer_id: None,
                expires_at: seconds + 3600,
            },
        },
    );
    check_service_alerts(&state).await.unwrap();
    assert!(received.lock().unwrap().is_empty());
    use crate::api::service_alerts as api;
    assert!(api::read_service_alerts(&state, &headers).await.is_err());
    let change = json!({"notifyQuota": true});
    assert!(api::save_service_alerts(&state, &headers, change)
        .await
        .is_err());
    assert!(api::test_service_alerts(&state, &headers).await.is_err());
    assert!(api::disable_service_alerts(&state, &headers).await.is_err());
    assert!(received.lock().unwrap().is_empty());

    // The rental ends with a restart into the owner's own workspace.
    let config_dir = state.config_dir.clone();
    drop(state);
    fs::remove_file(config_dir.join("market-lease.json")).unwrap();
    let state = test_state_at(config_dir);
    assert!(!state.market_workspace.management_locked());
    check_service_alerts(&state).await.unwrap();
    assert_eq!(received.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn backups_carry_the_settings_and_older_ones_leave_them_alone() {
    let state = test_state();
    let older = state.create_consistent_backup(None).await.unwrap();
    let (channel, _) = webhook().await;
    state
        .configure_service_alerts(Some(channel.clone()), true)
        .await
        .unwrap()
        .unwrap();
    let backup = state.create_consistent_backup(None).await.unwrap();
    let included = |manifest: &crate::infra::backup::BackupManifest| {
        manifest
            .files
            .iter()
            .any(|file| file.file_name == "service-alerts.json")
    };
    assert!(!included(&older));
    assert!(included(&backup));

    state.restore_backup_command(older.id).await.unwrap();
    assert!(state.service_alerts_view().await.notify_quota);
    state.disable_service_alerts().await.unwrap();
    state.restore_backup_command(backup.id).await.unwrap();
    assert_eq!(state.service_alerts.read().await.channel(), Some(&channel));
}
