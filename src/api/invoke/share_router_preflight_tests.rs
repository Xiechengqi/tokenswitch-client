//! Share saves that need the Router's consent, and Share App choices that must
//! never write the Client's Provider.

use super::*;
use crate::domain::providers::bundle::{bundle_test_app, set_surface_enabled, surface_enabled};
use crate::domain::sharing::router_contract::ShareSupport;
use crate::domain::sharing::shares::SharePatchError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tower::ServiceExt;

const BUNDLE: &str = "share-preflight-bundle";

async fn fixture_state(label: &str) -> ServerState {
    let fixture_id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let config_dir = std::env::temp_dir().join(format!("tokenswitch-{label}-{fixture_id}"));
    let state = crate::state::ServerStateInner::load(
        crate::cli::Cli {
            host: std::net::Ipv4Addr::LOCALHOST.into(),
            port: 0,
            config_dir: Some(config_dir),
            web_dist_dir: None,
            log_level: "warn".into(),
            command: None,
        },
        Arc::new(crate::logging::LogCapture::new(
            crate::logging::RING_BUFFER_CAPACITY,
        )),
    )
    .unwrap();
    let mut config = state.config_snapshot().await;
    config.owner.email = Some("owner@example.test".into());
    config.client.tunnel_subdomain = Some("preflight-client".into());
    state.replace_config(config).await.unwrap();
    state
        .upsert_provider_bundle_command(
            serde_json::from_value(json!({
                "id": BUNDLE,
                "familyId": "family.nvidia",
                "name": "Preflight bundle",
                "modelPolicy": "single",
                "upstreamModel": "moonshotai/kimi-k2.5",
                "testApp": "codex",
                "testModel": "moonshotai/kimi-k2.5",
                "surfaces": [
                    {"app": "claude", "enabled": true, "profileId": "claude.nvidia"},
                    {"app": "codex", "enabled": true, "profileId": "codex.nvidia"}
                ],
                "credentialPatches": {
                    "/settingsConfig/apiKey": {"action": "replace", "value": "fixture-only-key"}
                }
            }))
            .unwrap(),
        )
        .await
        .unwrap()
        .unwrap();
    state
}

fn bundle_command(share: Option<&Share>) -> Value {
    let mut command = json!({
        "bundleId": BUNDLE,
        "enabled": true,
        "subdomain": "preflight",
        "tokenLimit": -1,
        "parallelLimit": -1,
        "expiresAt": "2099-01-01T00:00:00Z"
    });
    if let Some(share) = share {
        command["shareId"] = json!(share.id);
        command["expectedConfigRevision"] = json!(share.config_revision);
    }
    command
}

/// Creates the Bundle's Share while no Router is registered, so the save stays
/// local and no tunnel or runtime refresh is awaited.
async fn create_bundle_share(state: &ServerState) -> Share {
    let share = web_save_provider_bundle_share(state, &bundle_command(None), None)
        .await
        .unwrap()
        .unwrap();
    crate::state::stop_share_tunnel(state, &share.id).await;
    assert!(!share.free_access);
    share
}

#[tokio::test]
async fn local_bundle_name_stays_out_of_share_creation_models_and_usage_refresh() {
    let state = fixture_state("share-local-name").await;
    let share = create_bundle_share(&state).await;
    assert_eq!(share.display_name.as_deref(), Some("NVIDIA"));
    let providers = state.providers_snapshot().await;
    for provider in &providers.providers {
        assert_eq!(provider.provider.name, "Preflight bundle");
        assert_eq!(crate::api::models::model_owner(provider), "NVIDIA");
    }
    let items =
        crate::api::control::refresh_share_usage_items(&state, &share, None, &providers).await;
    assert!(!items.is_empty());
    assert!(items
        .iter()
        .all(|item| item.provider_name.as_deref() == Some("NVIDIA")));
    let bundle = state.provider_bundle_view(BUNDLE).await.unwrap().unwrap();
    let renamed = state
        .rename_provider_bundle_command(BUNDLE.into(), bundle.revision, "Office".into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(renamed.name, "Office");
    assert_eq!(renamed.revision, bundle.revision + 1);
    assert!(state
        .rename_provider_bundle_command(BUNDLE.into(), bundle.revision, "Stale".into())
        .await
        .unwrap()
        .is_err());
    let after = state.providers_snapshot().await;
    for provider in &after.providers {
        assert_eq!(provider.provider.name, "Office");
        let plan = after.runtime_plan(provider.app, BUNDLE).unwrap();
        let before = providers.runtime_plan(provider.app, BUNDLE).unwrap();
        assert_eq!(before.runtime_fingerprint, plan.runtime_fingerprint);
        assert_eq!(before.health_fingerprint(), plan.health_fingerprint());
    }
    let saved = stored_share(&state, &share.id).await;
    assert_eq!(share.config_revision, saved.config_revision);
    assert_eq!(share.tunnel_subdomain, saved.tunnel_subdomain);
    assert_eq!(
        web_share_health_status(&state).await["shares"][0]["name"],
        "Office"
    );
}

async fn stored_share(state: &ServerState, share_id: &str) -> Share {
    state.shares.read().await.get(share_id).cloned().unwrap()
}

/// `(app, revision, surface enabled, test App)` for every Bundle Surface.
async fn bundle_surface_snapshot(
    state: &ServerState,
) -> Vec<(AppKind, u64, bool, Option<AppKind>)> {
    let providers = state.providers.read().await;
    let mut surfaces = providers
        .providers
        .iter()
        .filter(|stored| stored.provider.id == BUNDLE)
        .map(|stored| {
            (
                stored.app,
                stored.resource.revision,
                surface_enabled(&stored.provider),
                bundle_test_app(&stored.provider).ok().flatten(),
            )
        })
        .collect::<Vec<_>>();
    surfaces.sort_by_key(|surface| surface.0);
    assert_eq!(surfaces.len(), 2, "both Bundle Surfaces exist");
    surfaces
}

fn claude_only_patch() -> ShareSettingsPatch {
    ShareSettingsPatch {
        support: Some(ShareSupport {
            claude: true,
            codex: false,
            gemini: false,
        }),
        ..ShareSettingsPatch::default()
    }
}

async fn register_router(state: &ServerState, router_url: &str) {
    let mut config = state.config_snapshot().await;
    config.router.url = Some(router_url.to_string());
    config.router.api_base = None;
    let mut identity = crate::clients::router::client::generate_identity_without_installation();
    identity.installation_id = "share-preflight-install".into();
    config.router.identity = Some(identity);
    state.replace_config(config.clone()).await.unwrap();
    state
        .record_router_quota_capability(
            &config,
            crate::clients::router::client::RouterShareCapabilities {
                share_contract_version: 14,
                capabilities: vec![
                    "shareFreeAccessIntentV1".into(),
                    "shareSubdomainIntentV1".into(),
                    "shareConfiguredSupportV1".into(),
                ],
            },
        )
        .await;
}

#[derive(Clone, Default)]
struct MockRouter {
    intent_rejection: Arc<StdMutex<Option<(u16, Value)>>>,
    current_share: Arc<StdMutex<Option<Value>>>,
    sync_rejection: Arc<StdMutex<Option<(u16, Value)>>>,
    intents: Arc<AtomicUsize>,
    cancellations: Arc<StdMutex<Vec<Value>>>,
    /// Deliver a concurrent local edit during a confirmed host reservation.
    bump_after_subdomain_intent: Arc<StdMutex<Option<(ServerState, String)>>>,
    lose_subdomain_intent_response: Arc<AtomicBool>,
    subdomain_intents: Arc<StdMutex<Vec<Value>>>,
    subdomain_cancellations: Arc<StdMutex<Vec<Value>>>,
    claims: Arc<AtomicUsize>,
    /// Every Share descriptor sync, with the `freeAccess` each upsert carried.
    syncs: Arc<StdMutex<Vec<Vec<Option<bool>>>>>,
    observe_commit: Arc<StdMutex<Option<ServerState>>>,
    access_at_publish: Arc<StdMutex<Vec<(bool, bool)>>>,
}

async fn mock_free_access_intent(
    axum::extract::State(router): axum::extract::State<MockRouter>,
    axum::Json(_request): axum::Json<Value>,
) -> (axum::http::StatusCode, axum::Json<Value>) {
    router.intents.fetch_add(1, Ordering::SeqCst);
    if let Some((status, body)) = router.intent_rejection.lock().unwrap().clone() {
        return (
            axum::http::StatusCode::from_u16(status).unwrap(),
            axum::Json(body),
        );
    }
    let mut body = json!({
        "ok": true,
        "intentId": "fixture-free-access",
        "expiresAt": "2099-01-01T00:00:00Z"
    });
    if let Some(share) = router.current_share.lock().unwrap().clone() {
        body["currentShare"] = share;
    }
    (axum::http::StatusCode::OK, axum::Json(body))
}

async fn mock_cancel_intent(
    axum::extract::State(router): axum::extract::State<MockRouter>,
    axum::Json(request): axum::Json<Value>,
) -> axum::Json<Value> {
    router.cancellations.lock().unwrap().push(request);
    axum::Json(json!({"ok": true}))
}

async fn mock_subdomain_intent(
    axum::extract::State(router): axum::extract::State<MockRouter>,
    axum::Json(request): axum::Json<Value>,
) -> (axum::http::StatusCode, axum::Json<Value>) {
    router.subdomain_intents.lock().unwrap().push(request);
    let bump = router.bump_after_subdomain_intent.lock().unwrap().clone();
    if let Some((state, share_id)) = bump {
        state
            .mutate_shares(|shares| {
                let share = shares
                    .shares
                    .iter_mut()
                    .find(|share| share.id == share_id)
                    .unwrap();
                share.config_revision += 1;
            })
            .await;
    }
    if router.lose_subdomain_intent_response.load(Ordering::SeqCst) {
        return (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({"message": "host reservation response interrupted"})),
        );
    }
    (
        axum::http::StatusCode::OK,
        axum::Json(json!({
            "ok": true,
            "intentId": "fixture-subdomain",
            "expiresAt": "2099-01-01T00:00:00Z"
        })),
    )
}

async fn mock_cancel_subdomain_intent(
    axum::extract::State(router): axum::extract::State<MockRouter>,
    axum::Json(request): axum::Json<Value>,
) -> axum::Json<Value> {
    router.subdomain_cancellations.lock().unwrap().push(request);
    axum::Json(json!({"ok": true}))
}

async fn mock_claim(
    axum::extract::State(router): axum::extract::State<MockRouter>,
) -> axum::Json<Value> {
    router.claims.fetch_add(1, Ordering::SeqCst);
    axum::Json(json!({"ok": true}))
}

async fn mock_strict_sync() -> axum::http::StatusCode {
    // An older Router: the Client falls back to the legacy batch sync.
    axum::http::StatusCode::NOT_FOUND
}

async fn mock_legacy_sync(
    axum::extract::State(router): axum::extract::State<MockRouter>,
    axum::Json(request): axum::Json<Value>,
) -> (axum::http::StatusCode, axum::Json<Value>) {
    let observer = router.observe_commit.lock().unwrap().clone();
    if let Some(state) = observer {
        let persisted =
            if crate::repository::server_sqlite::is_committed(&state.config_dir).unwrap() {
                crate::repository::server_sqlite::read_shares(&state.config_dir).unwrap()
            } else {
                ShareStore::load_or_default(&state.config_dir).unwrap()
            };
        if let Some(ops) = request["ops"].as_array() {
            for op in ops {
                let sent = &op["share"];
                if let (Some(id), Some(free)) =
                    (sent["shareId"].as_str(), sent["freeAccess"].as_bool())
                {
                    router
                        .access_at_publish
                        .lock()
                        .unwrap()
                        .push((free, persisted.get(id).unwrap().free_access));
                }
            }
        }
    }
    let free_access = request["ops"]
        .as_array()
        .map(|ops| {
            ops.iter()
                .map(|op| op["share"]["freeAccess"].as_bool())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let publishing_public = free_access.contains(&Some(true));
    router.syncs.lock().unwrap().push(free_access);
    if publishing_public {
        if let Some((status, body)) = router.sync_rejection.lock().unwrap().take() {
            return (
                axum::http::StatusCode::from_u16(status).unwrap(),
                axum::Json(body),
            );
        }
    }
    (axum::http::StatusCode::OK, axum::Json(json!({"ok": true})))
}

async fn spawn_mock_router() -> (String, MockRouter) {
    let router = MockRouter::default();
    let app = axum::Router::new()
        .route(
            "/v1/shares/free-access-intent",
            axum::routing::post(mock_free_access_intent),
        )
        .route(
            "/v1/shares/free-access-intent/cancel",
            axum::routing::post(mock_cancel_intent),
        )
        .route(
            "/v1/shares/subdomain-intent",
            axum::routing::post(mock_subdomain_intent),
        )
        .route(
            "/v1/shares/subdomain-intent/cancel",
            axum::routing::post(mock_cancel_subdomain_intent),
        )
        .route(
            "/v1/shares/claim-subdomain",
            axum::routing::post(mock_claim),
        )
        .route(
            "/v1/shares/descriptor-batch-sync",
            axum::routing::post(mock_strict_sync),
        )
        .route(
            "/v1/shares/batch-sync",
            axum::routing::post(mock_legacy_sync),
        )
        .with_state(router.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}"), router)
}

fn free_access_command(share: &Share) -> Value {
    let mut command = bundle_command(Some(share));
    command["freeAccess"] = json!(true);
    command
}

fn assert_unchanged(before: &Share, after: &Share) {
    assert!(!after.free_access, "free access must not be saved");
    assert_eq!(after.config_revision, before.config_revision);
}

async fn post_share_save(
    state: &ServerState,
    path: &str,
    body: Value,
) -> (axum::http::StatusCode, Value) {
    state
        .push_session(crate::state::Session {
            token: "fixture-admin".into(),
        })
        .await;
    let request = axum::http::Request::post(path)
        .header("content-type", "application/json")
        .header("authorization", "Bearer fixture-admin")
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    let response = crate::api::app_router(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 256 * 1024)
        .await
        .unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

fn upsert_command(share: &Share) -> Value {
    json!({
        "id": share.id,
        "app": share.app,
        "providerId": share.provider_id,
        "providerType": share.provider_type,
        "bindings": share.bindings,
        "enabled": true,
        "status": "active",
        "freeAccess": true,
        "autoStart": true
    })
}

// ---- Item 1: Share App choices never write the Provider ----

#[tokio::test]
async fn unchecking_codex_on_the_router_leaves_the_provider_untouched() {
    let state = fixture_state("share-apps-provider").await;
    let share = create_bundle_share(&state).await;
    let providers_before = bundle_surface_snapshot(&state).await;

    let saved = state
        .apply_router_share_settings_patch_immediate(&share.id, claude_only_patch())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(bundle_surface_snapshot(&state).await, providers_before);
    assert!(providers_before.iter().all(|surface| surface.2));
    assert_eq!(saved.enabled_apps, Some(BTreeSet::from([AppKind::Claude])));
    let providers = state.providers.read().await.clone();
    let descriptor =
        crate::domain::sharing::router_contract::descriptor_for_share(&saved, &providers);
    assert!(descriptor.support.claude && !descriptor.support.codex);
    assert_eq!(
        json!(descriptor.configured_support),
        json!(descriptor.support)
    );
    let mut projected = descriptor.clone();
    state.project_router_provider_identity(&mut projected).await;
    assert!(projected.configured_support.is_none());
    register_router(&state, "http://127.0.0.1:9").await;
    let mut projected = descriptor.clone();
    state.project_router_provider_identity(&mut projected).await;
    assert_eq!(
        json!(projected.configured_support),
        json!(descriptor.configured_support)
    );
}

#[tokio::test]
async fn router_app_change_is_busy_while_a_request_is_in_flight() {
    let state = fixture_state("share-apps-busy").await;
    let share = create_bundle_share(&state).await;
    // A Share that lost a Surface binding must rebind it, which needs the
    // Share to be idle.
    state
        .mutate_shares(|shares| {
            shares
                .shares
                .iter_mut()
                .find(|stored| stored.id == share.id)
                .unwrap()
                .bindings
                .retain(|binding| binding.app != AppKind::Codex);
        })
        .await;
    let share_before = stored_share(&state, &share.id).await;
    let providers_before = bundle_surface_snapshot(&state).await;
    let _in_flight = state.share_in_flight.try_acquire(&share.id, None).unwrap();

    let error = state
        .apply_router_share_settings_patch_immediate(&share.id, claude_only_patch())
        .await
        .unwrap()
        .unwrap_err();

    assert!(
        matches!(&error, SharePatchError::Invalid(message) if message == "share is busy"),
        "{error:?}"
    );
    assert_eq!(bundle_surface_snapshot(&state).await, providers_before);
    let share_after = stored_share(&state, &share.id).await;
    assert_eq!(share_after.config_revision, share_before.config_revision);
    assert_eq!(share_after.enabled_apps, share_before.enabled_apps);
    assert_eq!(share_after.bindings, share_before.bindings);
}

#[tokio::test]
async fn descriptor_support_is_the_share_choice_intersected_with_enabled_surfaces() {
    let state = fixture_state("share-apps-descriptor").await;
    let mut share = create_bundle_share(&state).await;
    share.enabled_apps = Some(BTreeSet::from([AppKind::Claude, AppKind::Codex]));
    let mut providers = state.providers.read().await.clone();
    let codex = providers
        .providers
        .iter_mut()
        .find(|stored| stored.app == AppKind::Codex && stored.provider.id == BUNDLE)
        .unwrap();
    set_surface_enabled(&mut codex.provider, false);

    let descriptor =
        crate::domain::sharing::router_contract::descriptor_for_share(&share, &providers);

    assert!(descriptor.support.claude && !descriptor.support.codex && !descriptor.support.gemini);
    let configured = descriptor
        .configured_support
        .expect("the Share still exposes Codex, which the Client disabled");
    assert!(configured.claude && configured.codex && !configured.gemini);
}

#[tokio::test]
async fn usd_preview_uses_only_callable_surfaces_for_unrestricted_bundle_share() {
    let state = fixture_state("share-usd-effective-apps").await;
    let share = create_bundle_share(&state).await;
    assert!(share.enabled_apps.is_none());
    state
        .mutate_providers_immediate(|store| {
            let claude = store
                .providers
                .iter_mut()
                .find(|provider| provider.app == AppKind::Claude && provider.provider.id == BUNDLE)
                .unwrap();
            set_surface_enabled(&mut claude.provider, false);
        })
        .await
        .unwrap();
    let preview = state
        .preview_share_value_quota(&share.id, share.config_revision, BTreeMap::new())
        .await
        .unwrap();
    let checks = preview["checks"].as_array().unwrap();
    let text_checks: Vec<_> = checks
        .iter()
        .filter(|check| check["code"] == "text_surface")
        .collect();
    assert_eq!(text_checks.len(), 1, "{checks:?}");
    assert_eq!(text_checks[0]["app"], "codex");
}

#[tokio::test]
async fn client_description_edit_keeps_a_router_narrowed_app_choice() {
    let state = fixture_state("share-apps-description").await;
    let share = create_bundle_share(&state).await;
    let narrowed = state
        .apply_router_share_settings_patch_immediate(&share.id, claude_only_patch())
        .await
        .unwrap()
        .unwrap();
    let providers_before = bundle_surface_snapshot(&state).await;

    let mut command = bundle_command(Some(&narrowed));
    command["description"] = json!("Edited on the Client");
    let saved = web_save_provider_bundle_share(&state, &command, None)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(saved.description.as_deref(), Some("Edited on the Client"));
    assert_eq!(saved.enabled_apps, Some(BTreeSet::from([AppKind::Claude])));
    assert_eq!(bundle_surface_snapshot(&state).await, providers_before);
}

// ---- Item 2: public free access needs the Router's consent first ----

#[tokio::test]
async fn router_market_conflict_rejects_free_access_before_anything_is_written() {
    let state = fixture_state("share-free-conflict").await;
    let share = create_bundle_share(&state).await;
    let (url, router) = spawn_mock_router().await;
    register_router(&state, &url).await;
    *router.intent_rejection.lock().unwrap() = Some((
        409,
        json!({
            "code": "SHARE_FREE_ACCESS_MARKET_CONFLICT",
            "message": "public free Share cannot have an active Share Market listing or subscription",
            "details": {"shareId": share.id, "activeListings": 1, "activeRentals": 2},
            "errorId": "fixture"
        }),
    ));
    let before = stored_share(&state, &share.id).await;

    let error = web_save_provider_bundle_share(&state, &free_access_command(&before), None)
        .await
        .unwrap_err();

    assert_eq!(error.status, axum::http::StatusCode::CONFLICT);
    assert_eq!(error.code, Some(SHARE_FREE_ACCESS_MARKET_CONFLICT));
    assert_eq!(error.retryable, Some(false));
    let details = error.details.as_deref().unwrap();
    assert_eq!(details["activeListings"], 1);
    assert_eq!(details["activeRentals"], 2);
    assert_unchanged(&before, &stored_share(&state, &share.id).await);
    assert_eq!(router.intents.load(Ordering::SeqCst), 1);
    assert_eq!(router.claims.load(Ordering::SeqCst), 0);
    assert!(router.syncs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn settings_patch_to_free_access_is_rejected_on_a_market_conflict() {
    let state = fixture_state("share-free-patch-conflict").await;
    let share = create_bundle_share(&state).await;
    let (url, router) = spawn_mock_router().await;
    register_router(&state, &url).await;
    *router.intent_rejection.lock().unwrap() = Some((
        409,
        json!({"code": "SHARE_FREE_ACCESS_MARKET_CONFLICT", "message": "listed", "details": {}}),
    ));
    let before = stored_share(&state, &share.id).await;

    let error = web_patch_share_settings(
        &state,
        &json!({"shareId": share.id}),
        ShareSettingsPatch {
            free_access: Some(true),
            ..ShareSettingsPatch::default()
        },
    )
    .await
    .unwrap_err();

    assert_eq!(error.status, axum::http::StatusCode::CONFLICT);
    assert_eq!(error.code, Some(SHARE_FREE_ACCESS_MARKET_CONFLICT));
    assert_unchanged(&before, &stored_share(&state, &share.id).await);
}

#[tokio::test]
async fn every_share_upsert_entry_point_checks_the_market_before_persisting() {
    let state = fixture_state("share-upsert-market-conflict").await;
    let share = create_bundle_share(&state).await;
    let (url, router) = spawn_mock_router().await;
    register_router(&state, &url).await;
    *router.intent_rejection.lock().unwrap() = Some((
        409,
        json!({
            "code": "SHARE_FREE_ACCESS_MARKET_CONFLICT",
            "message": "listed",
            "details": {"shareId": share.id}
        }),
    ));
    let mut imported = share.clone();
    imported.free_access = true;
    for (path, input) in [
        ("/api/shares", upsert_command(&share)),
        (
            "/web-api/invoke/create_share",
            json!({"params": upsert_command(&share)}),
        ),
        ("/api/shares/import", json!({"shares": [imported]})),
    ] {
        let (status, body) = post_share_save(&state, path, input).await;
        assert_eq!(status, axum::http::StatusCode::CONFLICT, "{path}: {body}");
        assert_eq!(
            body["code"], SHARE_FREE_ACCESS_MARKET_CONFLICT,
            "{path}: {body}"
        );
        assert_unchanged(&share, &stored_share(&state, &share.id).await);
    }
    assert_eq!(router.intents.load(Ordering::SeqCst), 3);
    assert_eq!(router.claims.load(Ordering::SeqCst), 0);
    assert!(router.syncs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn only_web_list_omits_the_runtime_snapshot() {
    let state = fixture_state("web-share-list").await;
    let share = create_bundle_share(&state).await;
    let snapshot = json!({"test": "retained"});
    state
        .mutate_shares_immediate(|store| {
            store.shares[0].runtime_snapshot = Some(snapshot.clone());
        })
        .await
        .unwrap();
    for (command, listed) in [
        ("list_shares", true),
        ("export_all_shares", false),
        ("get_share_detail", false),
    ] {
        let (code, payload) = post_share_save(
            &state,
            &format!("/web-api/invoke/{command}"),
            json!({"shareId":share.id}),
        )
        .await;
        assert!(code.is_success());
        let row = if command == "get_share_detail" {
            &payload
        } else {
            &payload[0]
        };
        assert_eq!(row["id"], share.id);
        assert_eq!(row.get("runtimeSnapshot"), (!listed).then_some(&snapshot));
    }
}

#[tokio::test]
async fn share_read_reports_snapshot_sync_without_changing_export() {
    let state = fixture_state("share-read-sync").await;
    let mut share = create_bundle_share(&state).await;
    let config = state.config_snapshot().await;
    let local = web_share_status_json(&config, &share).unwrap();
    assert_eq!(local["routerSync"]["status"], "local_only");
    assert!(web_share_json(&config, &share)
        .unwrap()
        .get("routerSync")
        .is_none());

    let (url, _router) = spawn_mock_router().await;
    register_router(&state, &url).await;
    let registered = state.config_snapshot().await;
    share.router_synced_revision = share.config_revision;
    share.router_last_sync_error = None;
    let synced = web_share_status_json(&registered, &share).unwrap();
    assert_eq!(synced["routerSync"]["status"], "synced");
    share.config_revision += 1;
    let pending = web_share_status_json(&registered, &share).unwrap();
    assert_eq!(pending["routerSync"]["status"], "pending");
    share.router_synced_revision = share.config_revision;
    share.router_last_sync_error = Some("retrying".into());
    let retry = web_share_status_json(&registered, &share).unwrap();
    assert_eq!(retry["routerSync"]["status"], "pending");
    assert_eq!(retry["routerSync"]["message"], "retrying");
    share.router_last_sync_error = Some("router_has_newer_share".into());
    let rejected = web_share_status_json(&registered, &share).unwrap();
    assert_eq!(
        rejected["routerSync"],
        json!({"status":"rejected","code":"router_has_newer_share"})
    );
}

fn subdomain_conflict(code: &str) -> ApiError {
    let body = json!({"code": code, "message": "Cannot rename", "details": {"tenants": 2}});
    let rejection = crate::clients::router::client::RouterCodedRejection::from_response(
        "Share save intent",
        reqwest::StatusCode::CONFLICT,
        &body.to_string(),
    )
    .unwrap();
    share_subdomain_preflight_error(rejection.into())
}

#[test]
fn subdomain_preflight_preserves_tenant_code_and_details() {
    let error = subdomain_conflict("SHARE_SUBDOMAIN_HAS_TENANTS");
    assert_eq!(error.status, axum::http::StatusCode::CONFLICT);
    assert_eq!(error.code, Some("SHARE_SUBDOMAIN_HAS_TENANTS"));
    assert_eq!(error.details.as_deref(), Some(&json!({"tenants": 2})));
    assert_eq!(error.message, "Cannot rename");
}

#[test]
fn subdomain_preflight_keeps_other_router_conflicts_generic() {
    let error = subdomain_conflict("OTHER_CONFLICT");
    assert_eq!(error.status, axum::http::StatusCode::CONFLICT);
    assert_eq!(error.code, Some("SHARE_SUBDOMAIN_CONFLICT"));
    assert!(error.details.is_none());
}

#[tokio::test]
async fn public_upsert_publishes_only_after_local_durability() {
    let state = fixture_state("share-upsert-persist-first").await;
    let share = create_bundle_share(&state).await;
    let (url, router) = spawn_mock_router().await;
    register_router(&state, &url).await;
    *router.observe_commit.lock().unwrap() = Some(state.clone());

    let mut command = upsert_command(&share);
    command["tunnelSubdomain"] = json!("preflight-renamed");
    let (status, body) = post_share_save(&state, "/api/shares", command).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    assert_eq!(body["share"]["freeAccess"], true);
    assert_eq!(body["routerSync"]["status"], "synced");
    assert_eq!(router.intents.load(Ordering::SeqCst), 1);
    assert_eq!(router.claims.load(Ordering::SeqCst), 0);
    assert_eq!(
        router.subdomain_intents.lock().unwrap()[0]["subdomain"],
        "preflight-renamed--preflight-client"
    );
    assert_eq!(
        *router.access_at_publish.lock().unwrap(),
        vec![(true, true)]
    );
    assert!(router.cancellations.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_definitive_sync_conflict_restores_private_access_and_reports_the_result() {
    let state = fixture_state("share-upsert-market-rollback").await;
    let share = create_bundle_share(&state).await;
    let (url, router) = spawn_mock_router().await;
    register_router(&state, &url).await;
    *router.observe_commit.lock().unwrap() = Some(state.clone());
    *router.sync_rejection.lock().unwrap() = Some((
        409,
        json!({
            "code": "SHARE_FREE_ACCESS_MARKET_CONFLICT",
            "message": "listed after reservation expired",
            "details": {"shareId": share.id}
        }),
    ));
    let (status, body) = post_share_save(&state, "/api/shares", upsert_command(&share)).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    assert_eq!(body["share"]["freeAccess"], false);
    assert_eq!(body["routerSync"]["status"], "rejected");
    assert_eq!(
        body["routerSync"]["code"],
        SHARE_FREE_ACCESS_MARKET_CONFLICT
    );
    assert!(body["routerSync"]["message"]
        .as_str()
        .unwrap()
        .contains("off locally"));
    assert_eq!(
        *router.access_at_publish.lock().unwrap(),
        vec![(true, true), (false, false)]
    );
}

#[tokio::test]
async fn unreachable_router_refuses_free_access() {
    let state = fixture_state("share-free-unreachable").await;
    let share = create_bundle_share(&state).await;
    register_router(&state, "http://127.0.0.1:9").await;
    let before = stored_share(&state, &share.id).await;
    let error = web_save_provider_bundle_share(&state, &free_access_command(&before), None)
        .await
        .unwrap_err();

    assert_eq!(error.status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(error.code, Some(SHARE_FREE_ACCESS_ROUTER_UNAVAILABLE));
    assert_unchanged(&before, &stored_share(&state, &share.id).await);
}

#[tokio::test]
async fn unregistered_router_refuses_free_access() {
    let state = fixture_state("share-free-unregistered").await;
    let share = create_bundle_share(&state).await;
    let before = stored_share(&state, &share.id).await;

    let error = web_save_provider_bundle_share(&state, &free_access_command(&before), None)
        .await
        .unwrap_err();

    assert_eq!(error.status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(error.code, Some(SHARE_FREE_ACCESS_ROUTER_UNAVAILABLE));
    assert_unchanged(&before, &stored_share(&state, &share.id).await);
}

#[tokio::test]
async fn failed_local_commit_releases_both_holds_without_moving_the_host() {
    let state = fixture_state("share-free-reconcile").await;
    let share = create_bundle_share(&state).await;
    let (url, router) = spawn_mock_router().await;
    register_router(&state, &url).await;
    *router.bump_after_subdomain_intent.lock().unwrap() = Some((state.clone(), share.id.clone()));
    let before = stored_share(&state, &share.id).await;
    let mut command = free_access_command(&before);
    command["subdomain"] = json!("preflight-renamed");

    let error = web_save_provider_bundle_share(&state, &command, None)
        .await
        .unwrap_err();

    assert_eq!(error.status, axum::http::StatusCode::CONFLICT);
    assert_eq!(error.code, Some("tokenswitch_share_revision_conflict"));
    let after = stored_share(&state, &share.id).await;
    assert!(!after.free_access);
    assert_eq!(after.tunnel_subdomain, before.tunnel_subdomain);
    assert_eq!(router.intents.load(Ordering::SeqCst), 1);
    assert_eq!(router.claims.load(Ordering::SeqCst), 0);
    assert_eq!(
        router.subdomain_intents.lock().unwrap()[0]["subdomain"],
        "preflight-renamed--preflight-client"
    );
    let cancellations = router.cancellations.lock().unwrap();
    assert_eq!(cancellations.len(), 1);
    assert_eq!(cancellations[0]["shareId"], share.id);
    assert_eq!(cancellations[0]["intentId"], "fixture-free-access");
    let subdomain_cancellations = router.subdomain_cancellations.lock().unwrap();
    assert_eq!(subdomain_cancellations.len(), 1);
    assert_eq!(subdomain_cancellations[0]["shareId"], share.id);
    assert_eq!(subdomain_cancellations[0]["intentId"], "fixture-subdomain");
    assert!(router.syncs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn uncertain_host_reservation_leaves_the_share_unchanged_and_cancels_the_known_hold() {
    let state = fixture_state("share-free-uncertain-claim").await;
    let share = create_bundle_share(&state).await;
    let (url, router) = spawn_mock_router().await;
    register_router(&state, &url).await;
    router
        .lose_subdomain_intent_response
        .store(true, Ordering::SeqCst);
    let mut command = free_access_command(&share);
    command["subdomain"] = json!("preflight-renamed");

    let error = web_save_provider_bundle_share(&state, &command, None)
        .await
        .unwrap_err();
    assert_eq!(error.status, axum::http::StatusCode::BAD_GATEWAY);
    assert_unchanged(&share, &stored_share(&state, &share.id).await);
    assert_eq!(router.claims.load(Ordering::SeqCst), 0);
    assert_eq!(router.subdomain_intents.lock().unwrap().len(), 1);
    assert_eq!(router.cancellations.lock().unwrap().len(), 1);
    assert!(router.subdomain_cancellations.lock().unwrap().is_empty());
    assert!(router.syncs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn restoring_an_old_public_snapshot_cannot_replace_a_newer_private_share() {
    let old_state = fixture_state("share-public-backup").await;
    let mut backup = create_bundle_share(&old_state).await;
    backup.free_access = true;
    backup.config_revision = 5;
    backup.descriptor_generation = 4;
    let state = fixture_state("share-public-backup-stale").await;
    let (url, router) = spawn_mock_router().await;
    register_router(&state, &url).await;
    *router.current_share.lock().unwrap() = Some(json!({
        "configRevision": 6, "descriptorGeneration": 5, "freeAccess": false
    }));

    let (status, body) =
        post_share_save(&state, "/api/shares/import", json!({ "shares": [backup] })).await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "tokenswitch_share_revision_conflict");
    assert!(state.shares.read().await.get(&backup.id).is_none());
    assert_eq!(router.cancellations.lock().unwrap().len(), 1);
    assert!(router.syncs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn restoring_public_access_requires_a_router_while_private_import_stays_local() {
    let old_state = fixture_state("share-offline-backup").await;
    let mut backup = create_bundle_share(&old_state).await;
    let state = fixture_state("share-offline-backup-restore").await;
    backup.free_access = true;

    let (status, body) =
        post_share_save(&state, "/api/shares/import", json!({ "shares": [backup] })).await;
    assert_eq!(
        status,
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        "{body}"
    );
    assert_eq!(body["code"], SHARE_FREE_ACCESS_ROUTER_UNAVAILABLE);
    assert!(state.shares.read().await.get(&backup.id).is_none());

    backup.free_access = false;
    let (status, body) =
        post_share_save(&state, "/api/shares/import", json!({ "shares": [backup] })).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    assert!(!stored_share(&state, &backup.id).await.free_access);
}

#[tokio::test]
async fn a_valid_public_restore_discards_backup_acks_and_publishes_above_the_router_floor() {
    let old_state = fixture_state("share-public-backup-ack").await;
    let mut backup = create_bundle_share(&old_state).await;
    backup.free_access = true;
    backup.config_revision = 5;
    backup.descriptor_generation = 4;
    backup.router_synced_revision = 5;
    backup.router_synced_descriptor_generation = 4;
    backup.router_synced_descriptor_fingerprint = Some("backup-ack".into());
    let id = backup.id.clone();
    let state = fixture_state("share-public-backup-restore").await;
    let (url, router) = spawn_mock_router().await;
    register_router(&state, &url).await;
    *router.observe_commit.lock().unwrap() = Some(state.clone());
    *router.current_share.lock().unwrap() = Some(json!({
        "configRevision": 7, "descriptorGeneration": 8, "freeAccess": true
    }));

    let (status, body) =
        post_share_save(&state, "/api/shares/import", json!({ "shares": [backup] })).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{body}");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let saved = stored_share(&state, &id).await;
            if saved.router_synced_revision == saved.config_revision {
                assert!(saved.config_revision > 7);
                assert!(saved.descriptor_generation > 8);
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("the imported public Share is synchronized");
    assert_eq!(
        *router.access_at_publish.lock().unwrap(),
        vec![(true, true)]
    );
}

#[tokio::test]
async fn bundle_shares_stay_public_and_confirmed_cleanup() {
    let state = fixture_state("bundle-personal-access").await;
    let share = create_bundle_share(&state).await;
    assert_eq!(share.personal_only, Some(false));
    assert!(share.enabled && share.auto_start);
    for command in ["disable_share", "stop_share_tunnel", "delete_share"] {
        let (status, _) = post_share_save(
            &state,
            &format!("/web-api/invoke/{command}"),
            json!({"shareId":share.id}),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::CONFLICT, "{command}");
    }
    assert!(stored_share(&state, &share.id).await.enabled);
    assert!(state
        .delete_share_immediate(&share.id)
        .await
        .unwrap()
        .is_err());
    let mut patch = bundle_command(Some(&share));
    patch["enabled"] = json!(false);
    assert!(web_save_provider_bundle_share(&state, &patch, None)
        .await
        .is_err());
    patch["enabled"] = json!(true);
    // An older page may still ask for a private Share; it is ignored.
    patch["personalOnly"] = json!(true);
    let updated = web_save_provider_bundle_share(&state, &patch, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(updated.personal_only, Some(false));
    assert!(!updated.free_access);
    let revision = state
        .provider_bundle_reference_preview(BUNDLE)
        .await
        .unwrap()
        .revision;
    assert!(state
        .delete_provider_bundle_with_share(
            BUNDLE.into(),
            revision,
            Some((share.id.clone(), share.config_revision))
        )
        .await
        .unwrap()
        .is_err());
    assert!(state
        .delete_provider_bundle_with_share(
            BUNDLE.into(),
            revision,
            Some((share.id.clone(), updated.config_revision))
        )
        .await
        .unwrap()
        .unwrap());
    assert!(state.shares.read().await.get(&share.id).is_none());
}

#[tokio::test]
async fn automatic_access_uses_tenant_identity_and_allocates_one_address() {
    let state = fixture_state("tenant-personal-access").await;
    let mut config = state.config_snapshot().await;
    config.workspace = Some(crate::market_lease::Grant {
        lease_id: "fixture-lease".into(),
        buyer_id: None,
        tenant_email: "buyer@example.test".into(),
        alias: "tenant-host".into(),
        expires_at: 4102444800,
    });
    state.replace_config(config.clone()).await.unwrap();
    let mut command = bundle_command(None);
    command["subdomain"] = json!("");
    let share = web_save_provider_bundle_share(&state, &command, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(share.owner_email.as_deref(), Some("buyer@example.test"));
    assert_eq!(share.user_grants.len(), 1);
    assert!(share.user_grants["buyer@example.test"].active);
    let web = web_share_json(&config, &share).unwrap();
    assert!(web["subdomain"]
        .as_str()
        .unwrap()
        .ends_with("--tenant-host"));
    // Tenant Shares are listed like other managed Shares. Listing is
    // independent of the grants used to invoke the Share or read diagnostics.
    assert_eq!(web["personalOnly"], false);
    assert!(!share.free_access);
    assert!(!share.user_grants.contains_key("owner@example.test"));
    assert!(web_save_provider_bundle_share(&state, &command, None)
        .await
        .is_err());
    assert_eq!(state.shares.read().await.shares.len(), 1);
}

#[tokio::test]
async fn save_commands_resume_only_explicitly_after_both_limits_are_fixed() {
    let state = fixture_state("resume-limits").await;
    let share = create_bundle_share(&state).await;
    for (status, expired, limit, extend, resume, expected) in [
        ("exhausted", false, 10, true, true, "exhausted"),
        ("exhausted", false, 11, true, true, "exhausted"),
        ("exhausted", false, 20, true, false, "paused"),
        ("exhausted", false, 20, true, true, "active"),
        ("expired", true, 20, false, true, "expired"),
        ("expired", true, 20, true, true, "active"),
        ("active", true, 20, true, true, "active"),
        ("exhausted", true, 20, false, true, "expired"),
        ("expired", true, 10, true, true, "exhausted"),
        ("paused", true, 20, true, true, "paused"),
    ] {
        let before = state
            .mutate_shares_immediate(|store| {
                let current = &mut store.shares[0];
                current.enabled = status == "active";
                current.status = status.into();
                current.token_limit = Some(10);
                current.tokens_used = 12;
                current.expires_at = expired.then_some(1_700_000_000_000);
                current.clone()
            })
            .await
            .unwrap();
        let mut command = bundle_command(Some(&before));
        command["description"] = json!("edited");
        command["tokenLimit"] = json!(limit);
        if !extend {
            command["expiresAt"] = json!("2023-11-14T22:13:20Z");
        }
        if resume {
            command["resume"] = json!(true);
        }
        let saved = web_save_provider_bundle_share(&state, &command, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.status, expected);
        assert_eq!(saved.enabled, expected == "active");
        assert_eq!(saved.tokens_used, 12);
    }
    let before = state
        .mutate_shares_immediate(|store| {
            let current = &mut store.shares[0];
            current.status = "exhausted".into();
            current.token_limit = Some(10);
            current.clone()
        })
        .await
        .unwrap();
    let mut command = bundle_command(Some(&before));
    command["shareUsageEdit"] = json!({"action":"clear"});
    command["resume"] = json!(true);
    command["userGrants"] = json!(before.user_grants);
    let (saved, _) = web_save_provider_share(&state, &command, None)
        .await
        .unwrap();
    assert!(saved.enabled && saved.status == "active");
    assert_eq!(saved.tokens_used, 0);
    crate::state::stop_share_tunnel(&state, &share.id).await;
}

#[test]
fn clear_during_resume_preserves_usage_added_after_preflight() {
    let edit = ShareTotalUsageEdit {
        action: ShareUserUsageEditAction::Clear,
        tokens_used: None,
    };
    assert_eq!(with_pending_usage(edit, 12, 25).tokens_used, Some(13));
}

#[tokio::test]
async fn owner_only_save_preserves_grants_revision_and_descriptor_contract() {
    use crate::domain::sharing::router_contract::descriptor_for_share;
    let state = fixture_state("owner-only").await;
    let mut command = bundle_command(None);
    command["userGrants"] = json!({"alice@example.com":{"email":"alice@example.com","role":"shareto","active":true,"policy":{"tokenLimit":100}}});
    command["userUsageEdits"] = json!({"alice@example.com":{"action":"set","targetTokens":5}});
    let share = web_save_provider_bundle_share(&state, &command, None)
        .await
        .unwrap()
        .unwrap();
    assert!(!share.owner_only);
    state.refresh_share_account_quota(&share.id).await.unwrap();
    let before = stored_share(&state, &share.id).await;
    let providers = state.providers.read().await.clone();
    let mut command = bundle_command(Some(&before));
    let typed: SaveProviderBundleShareCommand = serde_json::from_value(command.clone()).unwrap();
    assert!(json!(typed).get("ownerOnly").is_none());
    command["ownerOnly"] = json!(true);
    let opened = web_save_provider_bundle_share(&state, &command, None)
        .await
        .unwrap()
        .unwrap();
    assert!(opened.owner_only);
    assert_eq!(opened.config_revision, before.config_revision + 1);
    let descriptor = json!(descriptor_for_share(&opened, &providers));
    assert_eq!(descriptor["personalOnly"], true);
    assert!(descriptor.get("ownerOnly").is_none());
    let narrowed = state
        .apply_router_share_settings_patch_immediate(&share.id, claude_only_patch())
        .await
        .unwrap()
        .unwrap();
    assert!(narrowed.owner_only);
    let saved = web_save_provider_bundle_share(&state, &bundle_command(Some(&narrowed)), None)
        .await
        .unwrap()
        .unwrap();
    assert!(saved.owner_only);
    let mut command = bundle_command(Some(&saved));
    command["ownerOnly"] = json!(false);
    command["description"] = json!("also edited");
    let restored = web_save_provider_bundle_share(&state, &command, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.config_revision, saved.config_revision + 1);
    assert!(!restored.owner_only);
    assert_eq!(
        descriptor_for_share(&restored, &providers).personal_only,
        Some(false)
    );
    assert_eq!(json!(restored.user_grants), json!(before.user_grants));
    assert_eq!(restored.tokens_used, before.tokens_used);
}

#[tokio::test]
async fn owner_only_market_guard_only_blocks_turning_on() {
    use crate::domain::sharing::router_contract::ShareGrantManager;
    for sale in [
        json!({"daily":{"status":"active"}}),
        json!({"token":{"status":"active"}}),
        json!({"affectedBuyers":1}),
    ] {
        assert!(owner_only_market_conflict(&sale));
    }
    assert!(!owner_only_market_conflict(
        &json!({"daily":{"status":"paused"},"affectedBuyers":0})
    ));
    let state = fixture_state("owner-only-market").await;
    let share = create_bundle_share(&state).await;
    let mut command = bundle_command(Some(&share));
    command["ownerOnly"] = json!(true);
    for daily in [true, false] {
        state
            .mutate_shares_debounced(|s| {
                let mut grant = ShareUserGrant {
                    email: "buyer@example.com".into(),
                    role: "token_market".into(),
                    active: true,
                    ..Default::default()
                };
                if daily {
                    grant.manager = ShareGrantManager::RouterShareMarket;
                    grant.role = "shareto".into();
                    grant.entitlement_id = Some("seat".into());
                }
                s.shares[0].user_grants.insert(grant.email.clone(), grant);
            })
            .await;
        let before = json!(*state.shares.read().await);
        let error = web_save_provider_bundle_share(&state, &command, None)
            .await
            .unwrap_err();
        assert_eq!(error.status, axum::http::StatusCode::CONFLICT);
        assert_eq!(error.code, Some("share_owner_only_in_market"));
        assert_eq!(json!(*state.shares.read().await), before);
    }
    state
        .mutate_shares_debounced(|s| {
            s.shares[0]
                .user_grants
                .get_mut("buyer@example.com")
                .unwrap()
                .active = false
        })
        .await;
    let opened = web_save_provider_bundle_share(&state, &command, None)
        .await
        .unwrap()
        .unwrap();
    assert!(opened.owner_only);
    state
        .mutate_shares_debounced(|s| {
            s.shares[0]
                .user_grants
                .get_mut("buyer@example.com")
                .unwrap()
                .active = true
        })
        .await;
    let mut command = bundle_command(Some(&opened));
    command["ownerOnly"] = json!(true);
    command["description"] = json!("updated");
    let saved = web_save_provider_bundle_share(&state, &command, None)
        .await
        .unwrap()
        .unwrap();
    assert!(saved.owner_only);
    let mut command = bundle_command(Some(&saved));
    command["ownerOnly"] = json!(false);
    assert!(
        !web_save_provider_bundle_share(&state, &command, None)
            .await
            .unwrap()
            .unwrap()
            .owner_only
    );
}

#[tokio::test]
async fn web_share_users_changes_only_the_target_and_keeps_revoked_usage() {
    use crate::domain::usage::store::{TokenUsage, UsageLog, UsageModelMetadata};
    let state = fixture_state("share-users").await;
    let share = create_bundle_share(&state).await;
    let alice = "alice@example.test";
    let bob = "bob@example.test";
    let edit =
        |edits: Value| json!({"shareId":share.id,"edits":edits,"freeAccess":true,"tokenLimit":7});
    let added = web_update_share_users(
        &state,
        &edit(json!({
            (alice): {"expectedRevision":0,"policy":{"tokenLimit":100}},
            (bob): {"expectedRevision":0,"policy":{"tokenLimit":200}}
        })),
    )
    .await
    .unwrap();
    for email in [alice, bob] {
        let mut log = UsageLog::new(
            AppKind::Codex,
            "provider".into(),
            "Test".into(),
            ProviderType::Codex,
            200,
            1,
            UsageModelMetadata::default(),
            TokenUsage {
                input_tokens: Some(9),
                ..Default::default()
            },
        );
        log.share_id = Some(share.id.clone());
        log.user_email = Some(email.into());
        state.push_usage_log(log).await.unwrap();
    }
    let changed = web_update_share_users(&state, &edit(json!({
        (alice): {"expectedRevision":added.user_grants[alice].revision,"policy":{"tokenLimit":120}}
    }))).await.unwrap();
    assert_eq!(changed.user_grants[alice].policy.token_limit, Some(120));
    assert_eq!(
        changed.user_grants[bob].revision,
        added.user_grants[bob].revision
    );
    assert_eq!(
        changed.user_grants[bob].policy,
        added.user_grants[bob].policy
    );
    let now = crate::infra::time::now_ms() as i64;
    assert!(state
        .shares
        .read()
        .await
        .check_for_invocation(&share.id, AppKind::Codex, Some(alice), now)
        .is_ok());
    let removed = web_update_share_users(
        &state,
        &edit(json!({
            (alice): {"expectedRevision":changed.user_grants[alice].revision,"policy":null}
        })),
    )
    .await
    .unwrap();
    assert_eq!(removed.free_access, share.free_access);
    assert_eq!(removed.token_limit, share.token_limit);
    assert_eq!(removed.expires_at, share.expires_at);
    assert_eq!(removed.parallel_limit, share.parallel_limit);
    assert_eq!(removed.user_grants[bob], changed.user_grants[bob]);
    assert!(!removed.user_grants[alice].active);
    assert_eq!(removed.user_grants[alice].usage.lifetime.tokens_used, 9);
    assert_eq!(removed.user_grants[bob].usage.lifetime.tokens_used, 9);
    assert_eq!(
        state
            .usage_snapshot()
            .await
            .share_user_quota_usage(&share.id, alice, 0, now + 1),
        (9, 1)
    );
    let shares = state.shares.read().await;
    assert_eq!(
        shares
            .check_for_invocation(&share.id, AppKind::Codex, Some(alice), now)
            .unwrap_err()
            .reason,
        crate::domain::sharing::shares::ShareRejectReason::Unauthorized
    );
    assert!(shares
        .check_for_invocation(&share.id, AppKind::Codex, Some(bob), now)
        .is_ok());
}

#[tokio::test]
async fn web_share_users_rejects_unsafe_and_stale_edits_atomically() {
    use crate::domain::sharing::router_contract::ShareGrantManager;
    let state = fixture_state("share-users-invalid").await;
    let share = create_bundle_share(&state).await;
    state
        .mutate_shares_debounced(|store| {
            for (email, role, manager) in [
                (
                    "rental@example.test",
                    "shareto",
                    ShareGrantManager::RouterShareMarket,
                ),
                (
                    "market@example.test",
                    "token_market",
                    ShareGrantManager::Manual,
                ),
            ] {
                store.shares[0].user_grants.insert(
                    email.into(),
                    ShareUserGrant {
                        email: email.into(),
                        role: role.into(),
                        active: true,
                        manager,
                        revision: 1,
                        ..Default::default()
                    },
                );
            }
        })
        .await;
    // The shared settings path refreshes accountResetCapability before checking
    // grant revisions. Include that projection in the baseline for all grants.
    state.refresh_share_account_quota(&share.id).await.unwrap();
    let too_many = (0..51)
        .map(|n| {
            (
                format!("user{n}@example.test"),
                json!({"expectedRevision":0,"policy":{}}),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    for (edits, code) in [
        (json!({}), None),
        (json!(too_many), None),
        (
            json!({"owner@example.test":{"expectedRevision":1,"policy":null}}),
            None,
        ),
        (
            json!({"owner@example.test":{"expectedRevision":1,"policy":{}}}),
            None,
        ),
        (
            json!({"market@example.test":{"expectedRevision":1,"policy":null}}),
            None,
        ),
        (
            json!({"rental@example.test":{"expectedRevision":1,"policy":null}}),
            Some("tokenswitch_share_market_grant_read_only"),
        ),
        (
            json!({"a@example.test":{"expectedRevision":0,"policy":{}},"b@example.test":{"expectedRevision":9,"policy":null}}),
            Some("tokenswitch_share_user_grant_revision_conflict"),
        ),
        (
            json!({"a@example.test":{"expectedRevision":0,"policy":{"tokenPeriod":"accountReset","tokenLimit":5}}}),
            Some("ACCOUNT_RESET_ROUTER_UPGRADE_REQUIRED"),
        ),
        (json!({"a@example.test":{"expectedRevision":0}}), None),
    ] {
        let before = json!(*state.shares.read().await);
        let err = web_update_share_users(&state, &json!({"shareId":share.id,"edits":edits}))
            .await
            .unwrap_err();
        if code.is_some() {
            assert_eq!(err.code, code);
        }
        assert_eq!(json!(*state.shares.read().await), before);
    }
}

pub(super) async fn switch_fixture(two: bool) -> (ServerState, Value) {
    let state = fixture_state("switch").await;
    let source = create_bundle_share(&state).await;
    let other = state.upsert_provider_bundle_command(serde_json::from_value(json!({
        "id":"alternate","familyId":"family.nvidia","name":"Alternate",
        "modelPolicy":"single","upstreamModel":"moonshotai/kimi-k2.5",
        "testApp":"claude","testModel":"moonshotai/kimi-k2.5",
        "surfaces":[{"app":"claude","enabled":true,"profileId":"claude.nvidia"},
                    {"app":"codex","enabled":false,"profileId":"codex.nvidia"}],
        "credentialPatches":{"/settingsConfig/apiKey":{"action":"replace","value":"second-fixture-key"}}
    })).unwrap()).await.unwrap().unwrap();
    let mut target = json!({"id":other.id,"revision":other.revision});
    if two {
        let mut command = bundle_command(None);
        command["bundleId"] = json!("alternate");
        command["subdomain"] = json!("alternate");
        let share = web_save_provider_bundle_share(&state, &command, None)
            .await
            .unwrap()
            .unwrap();
        crate::state::stop_share_tunnel(&state, &share.id).await;
        target["shareId"] = json!(share.id);
        target["configRevision"] = json!(share.config_revision);
    }
    let revision = state
        .provider_bundle_view(BUNDLE)
        .await
        .unwrap()
        .unwrap()
        .revision;
    let args = json!({"from":{"id":BUNDLE,"revision":revision,"shareId":source.id,
        "configRevision":source.config_revision},"to":target});
    (state, args)
}

#[tokio::test]
async fn switching_moves_routes_and_descriptors_but_not_users_or_accounting() {
    let (state, args) = switch_fixture(true).await;
    let id = args["from"]["shareId"].as_str().unwrap();
    let other = args["to"]["shareId"].as_str().unwrap();
    let email = "friend@example.test";
    state
        .mutate_shares_immediate(|store| {
            for s in &mut store.shares {
                if s.id == id {
                    s.token_limit = Some(300);
                    s.tokens_used = 17;
                    let mut grant = ShareUserGrant {
                        email: email.into(),
                        role: "shareto".into(),
                        active: true,
                        ..Default::default()
                    };
                    grant.policy.token_limit = Some(90);
                    grant.usage.lifetime.tokens_used = 7;
                    s.user_grants.insert(email.into(), grant);
                    s.allow_personal_credits = true;
                } else {
                    s.enabled = false;
                    s.status = "paused".into();
                }
            }
        })
        .await
        .unwrap();
    let before = stored_share(&state, id).await;
    let second = stored_share(&state, other).await;
    let preview = web_bundle_switch(&state, &args, false).await.unwrap();
    assert_eq!(preview["from"]["lost"][0]["app"], "codex");
    assert_eq!(stored_share(&state, id).await.bindings, before.bindings);
    let result = web_bundle_switch(&state, &args, true).await.unwrap();
    let a = stored_share(&state, id).await;
    let b = stored_share(&state, other).await;
    assert_eq!(a.bindings, second.bindings);
    assert_eq!(b.bindings, before.bindings);
    assert_eq!(a.capacity_pool_id, second.capacity_pool_id);
    assert_eq!(a.tunnel_subdomain, before.tunnel_subdomain);
    assert!(a.enabled && !b.enabled && !a.allow_personal_credits && b.allow_personal_credits);
    assert_eq!((a.token_limit, a.tokens_used), (Some(300), 17));
    assert_eq!(a.user_grants[email].policy.token_limit, Some(90));
    assert!(!b.user_grants.contains_key(email));
    let providers = state.providers_snapshot().await;
    for (s, expected) in [(&a, "alternate"), (&b, BUNDLE)] {
        let d = crate::domain::sharing::router_contract::descriptor_for_share(s, &providers);
        assert_eq!(d.provider_id.as_deref(), Some(expected));
        assert_eq!(d.share_id, s.id);
        assert_eq!(d.support.codex, expected == BUNDLE);
        assert!(s.config_revision > s.router_synced_revision);
        assert_eq!(
            s.binding_history.last().unwrap().change_kind.as_deref(),
            Some("bundle_switch")
        );
    }
    let now = crate::infra::time::now_ms() as i64;
    let mut store = state.shares.read().await.clone();
    assert!(store
        .validate_for_invocation(id, AppKind::Claude, Some("other@example.test"), now)
        .is_err());
    let call = store
        .validate_for_invocation(id, AppKind::Claude, Some(email), now)
        .unwrap();
    assert_eq!(
        crate::domain::sharing::shares::callable_bindings(
            store.get(&call.share_id).unwrap(),
            &providers
        )[&AppKind::Claude],
        "alternate"
    );
    store.record_user_invocation_result(id, Some(email), 5, now);
    assert_eq!(
        store.get(id).unwrap().user_grants[email]
            .usage
            .lifetime
            .tokens_used,
        12
    );
    assert!(web_bundle_switch(&state, &args, true).await.is_err());
    web_bundle_switch(&state, &result["reverse"], true)
        .await
        .unwrap();
    let restored = stored_share(&state, id).await;
    assert_eq!(restored.bindings, before.bindings);
    assert_eq!(json!(restored.policy), json!(before.policy));
    assert_eq!(stored_share(&state, other).await.bindings, second.bindings);
}

#[tokio::test]
async fn switch_rechecks_versions_market_and_in_flight_before_moving_to_empty_service() {
    let (state, args) = switch_fixture(false).await;
    let id = args["from"]["shareId"].as_str().unwrap();
    let before = json!(*state.shares.read().await);
    let mut stale = args.clone();
    stale["to"]["revision"] = json!(99);
    assert!(web_bundle_switch(&state, &stale, true).await.is_err());
    let guard = state.share_in_flight.try_acquire(id, None).unwrap();
    assert_eq!(
        web_bundle_switch(&state, &args, true).await.unwrap()["inFlight"],
        1
    );
    drop(guard);
    assert_eq!(json!(*state.shares.read().await), before);
    let result = web_bundle_switch(&state, &args, true).await.unwrap();
    assert_eq!(stored_share(&state, id).await.provider_id, "alternate");
    assert_eq!(state.shares.read().await.shares.len(), 1);
    web_bundle_switch(&state, &result["reverse"], true)
        .await
        .unwrap();
    assert_eq!(stored_share(&state, id).await.provider_id, BUNDLE);
    let updated = web_bundle_switch(&state, &args, true).await.unwrap_err();
    assert_eq!(updated.code, Some("switch_changed"));
    let mut request = args.clone();
    request["from"]["configRevision"] = json!(stored_share(&state, id).await.config_revision);
    state
        .mutate_shares_immediate(|store| {
            store.shares[0]
                .pending_market_termination_acks
                .insert("seat".into(), "ack".into());
        })
        .await
        .unwrap();
    let before = json!(*state.shares.read().await);
    let err = web_bundle_switch(&state, &request, true).await.unwrap_err();
    assert_eq!(err.code, Some("switch_market"));
    assert_eq!(json!(*state.shares.read().await), before);
}

#[tokio::test]
async fn switch_persistence_failure_cannot_publish_either_route() {
    let (state, args) = switch_fixture(true).await;
    let before = json!(*state.shares.read().await);
    let second = args["to"]["shareId"].as_str().unwrap();
    let path = crate::repository::server_sqlite::database_path(&state.config_dir);
    if crate::repository::server_sqlite::is_committed(&state.config_dir).unwrap() {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(&format!("CREATE TRIGGER fail_switch BEFORE UPDATE ON shares WHEN NEW.share_id='{second}' BEGIN SELECT RAISE(ABORT,'switch rollback test'); END")).unwrap();
        assert!(web_bundle_switch(&state, &args, true).await.is_err());
        let rows: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM shares WHERE share_id=?1 AND provider_id=?2",
                rusqlite::params![args["from"]["shareId"].as_str().unwrap(), BUNDLE],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 1);
    } else {
        let file = state.config_dir.join("shares.json");
        std::fs::rename(&file, state.config_dir.join("original-shares.json")).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(web_bundle_switch(&state, &args, true).await.is_err());
    }
    assert_eq!(json!(*state.shares.read().await), before);
}

#[tokio::test]
async fn switch_rejects_market_grants_and_overlapping_services() {
    let (state, args) = switch_fixture(true).await;
    for role in ["token_market", "token_market_paused", "shareto"] {
        state.mutate_shares_debounced(|store| {
            let mut grant = ShareUserGrant {
                email: "renter@example.test".into(),
                role: role.into(),
                active: true,
                ..Default::default()
            };
            if role == "shareto" {
                grant.manager = crate::domain::sharing::router_contract::ShareGrantManager::RouterShareMarket;
            }
            store.shares[1].user_grants.insert(grant.email.clone(), grant);
        }).await;
        let before = json!(*state.shares.read().await);
        let err = web_bundle_switch(&state, &args, true).await.unwrap_err();
        assert_eq!(err.code, Some("switch_market"));
        assert_eq!(json!(*state.shares.read().await), before);
    }
    state
        .mutate_shares_debounced(|store| {
            store.shares[1].user_grants.remove("renter@example.test");
            store.shares[1].bindings[0].provider_id = BUNDLE.into();
        })
        .await;
    let before = json!(*state.shares.read().await);
    let err = web_bundle_switch(&state, &args, true).await.unwrap_err();
    assert_eq!(err.code, Some("switch_mixed"));
    assert_eq!(json!(*state.shares.read().await), before);
}

#[tokio::test]
async fn forced_switch_only_bypasses_idle_check_and_keeps_old_usage_on_the_address() {
    let (state, mut args) = switch_fixture(true).await;
    let id = args["from"]["shareId"].as_str().unwrap().to_owned();
    let other = args["to"]["shareId"].as_str().unwrap().to_owned();
    let email = "friend@example.test";
    state
        .mutate_shares_immediate(|store| {
            let share = store.shares.iter_mut().find(|s| s.id == id).unwrap();
            share.user_grants.insert(
                email.into(),
                ShareUserGrant {
                    email: email.into(),
                    role: "shareto".into(),
                    active: true,
                    ..Default::default()
                },
            );
        })
        .await
        .unwrap();
    let now = crate::infra::time::now_ms() as i64;
    let (_, running) = state
        .validate_and_acquire_share_invocation(&id, AppKind::Claude, Some(email), now)
        .await
        .unwrap();
    let peer = state.share_in_flight.try_acquire(&other, None).unwrap();
    let before = json!(*state.shares.read().await);
    assert_eq!(
        web_bundle_switch(&state, &args, true).await.unwrap()["inFlight"],
        2
    );
    args["force"] = json!(true);
    let mut stale = args.clone();
    stale["from"]["configRevision"] = json!(0);
    assert_eq!(
        web_bundle_switch(&state, &stale, true)
            .await
            .unwrap_err()
            .code,
        Some("switch_changed")
    );
    assert_eq!(json!(*state.shares.read().await), before);
    web_bundle_switch(&state, &args, true).await.unwrap();
    assert_eq!(stored_share(&state, &id).await.provider_id, "alternate");
    assert_eq!(stored_share(&state, &other).await.provider_id, BUNDLE);
    assert_eq!(state.share_in_flight.count(&id), 1);
    state
        .record_share_invocation_result(&id, Some(email), 13, now)
        .await;
    assert_eq!(
        stored_share(&state, &id).await.user_grants[email]
            .usage
            .lifetime
            .tokens_used,
        13
    );
    assert!(!stored_share(&state, &other)
        .await
        .user_grants
        .contains_key(email));
    drop((running, peer));
    assert_eq!(state.share_in_flight.count(&id), 0);
}
