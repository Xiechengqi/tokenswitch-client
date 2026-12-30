use super::*;
use crate::domain::accounts::store::AccountStore;
use crate::market_lease::{Command, Operation, Workspace};
use uuid::Uuid;
const SECRET: &str = "synthetic-private-workspace-key";

fn load(root: &std::path::Path) -> ServerState {
    crate::state::ServerStateInner::load(
        crate::cli::Cli {
            host: std::net::Ipv4Addr::LOCALHOST.into(),
            port: 0,
            config_dir: Some(root.to_owned()),
            web_dist_dir: None,
            log_level: "warn".into(),
            command: None,
        },
        std::sync::Arc::new(crate::logging::LogCapture::new(16)),
    )
    .unwrap()
}

fn tenant_state() -> (ServerState, Grant) {
    let root = std::env::temp_dir().join(format!("move-test-{}", Uuid::new_v4()));
    let physical = load(&root);
    let now = chrono::Utc::now().timestamp();
    let owner = "seller@example.com";
    let grant = Grant {
        lease_id: Uuid::new_v4().to_string(),
        alias: "rent-123456789abcdef12345".into(),
        tenant_email: "tenant@example.com".into(),
        buyer_id: None,
        expires_at: now + 3600,
    };
    physical
        .market_workspace
        .apply(
            Command {
                sequence: 1,
                action: Operation::List {
                    owner_email: owner.into(),
                },
            },
            owner,
            now,
            true,
        )
        .unwrap();
    physical
        .market_workspace
        .apply(
            Command {
                sequence: 2,
                action: Operation::Begin {
                    grant: grant.clone(),
                },
            },
            owner,
            now,
            true,
        )
        .unwrap();
    drop(physical);
    (load(&root), grant)
}

fn request(grant: &Grant, id: &str) -> Move {
    Move {
        lease_id: grant.lease_id.clone(),
        move_id: id.to_owned(),
        activate: false,
    }
}

fn data() -> Value {
    portable_data(false)
}

fn portable_data(owner_only: bool) -> Value {
    let mut providers = ProviderStore::default();
    for name in ["second", "first"] {
        providers.upsert(AppKind::Claude,Provider{id:name.into(),name:name.into(),settings_config:json!({"env":{"ANTHROPIC_BASE_URL":"https://openrouter.ai/api","ANTHROPIC_AUTH_TOKEN":SECRET}}),category:None,meta:None,extra:Default::default()});
    }
    providers
        .order
        .insert(AppKind::Claude, vec!["first".into(), "second".into()]);
    let mut accounts = AccountStore::default();
    accounts.upsert(serde_json::from_value(json!({"id":"acct-1","providerType":"codex_oauth","accessToken":SECRET,"refreshToken":SECRET,"quotaPercent":93})).unwrap());
    let mut shares = ShareStore::default();
    shares.upsert(serde_json::from_value(json!({"id":"share-1","app":"claude","providerId":"first",
        "providerType":providers.providers[1].provider_type,"ownerEmail":"tenant@example.com","description":"kept","parallelLimit":2,
        "enabledApps":["claude"],"tunnelSubdomain":"prefix--oldhost","freeAccess":true})).unwrap()).unwrap();
    shares.shares[0].owner_only = owner_only;
    serde_json::to_value(
        Portable::snapshot(&Uuid::new_v4().to_string(), &providers, &accounts, &shares).unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn portable_owner_only_round_trip_including_legacy_backup() {
    let (_state, grant) = tenant_state();
    for enabled in [false, true] {
        let data = portable_data(enabled);
        assert_eq!(
            data["shares"][0].get("ownerOnly"),
            enabled.then_some(&Value::Bool(true))
        );
        let backup: Portable = serde_json::from_value(data).unwrap();
        let (graph, _) = backup
            .build(&grant, ShareStore::default(), &[1; 32])
            .unwrap();
        assert_eq!(graph.shares.shares[0].owner_only, enabled);
    }
}

#[tokio::test]
async fn hold_blocks_admission_and_refresh_across_reopen_until_release() {
    let (state, g) = tenant_state();
    let id = Uuid::new_v4().to_string();
    let _ = run(&state, &g, "/hold", request(&g, &id), Bytes::new())
        .await
        .unwrap();
    assert!(state.market_workspace.moves.enter().is_none());
    assert!(Workspace::open(state.market_workspace.root.clone())
        .unwrap()
        .moves
        .enter()
        .is_none());
    assert!(matches!(
        state
            .refresh_managed_account_if_needed_for_generation(ProviderType::CodexOAuth, "acct-1", 1)
            .await,
        Err(crate::state::ManagedAccountRefreshError::Conflict { .. })
    ));
    let _ = run(&state, &g, "/release", request(&g, &id), Bytes::new())
        .await
        .unwrap();
    assert!(state.market_workspace.moves.enter().is_some());
    assert!(run(&state, &g, "/hold", request(&g, &id), Bytes::new())
        .await
        .is_err());
}

#[tokio::test]
async fn atomic_import_replay_and_cancel() {
    let (state, g) = tenant_state();
    let id = Uuid::new_v4().to_string();
    let input = data();
    let mut missing_token = input.clone();
    missing_token["accounts"][0]["accessToken"] = Value::Null;
    missing_token["accounts"][0]["refreshToken"] = Value::Null;
    let mut invalid_app = input.clone();
    invalid_app["shares"][0]["settings"]["enabledApps"] = json!(["gemini"]);
    let mut bad = input.clone();
    bad["shares"][0]["settings"]["bindings"][0]["providerId"] = json!(SECRET);
    for bad in [bad, missing_token, invalid_app] {
        let error = run(
            &state,
            &g,
            "/import",
            request(&g, &id),
            Bytes::from(bad.to_string()),
        )
        .await
        .unwrap_err();
        assert_eq!(error.code, Some("move_invalid"));
        assert!(!format!("{error:?}").contains(SECRET));
        assert!(
            state.accounts.read().await.accounts.is_empty()
                && state.providers.read().await.providers.is_empty()
                && state.shares.read().await.shares.is_empty()
        );
    }
    for _ in 0..2 {
        let _ = run(
            &state,
            &g,
            "/import",
            request(&g, &id),
            Bytes::from(input.to_string()),
        )
        .await
        .unwrap();
    }
    let receipt = state
        .market_workspace
        .moves
        .load()
        .unwrap()
        .staged
        .unwrap()
        .1;
    assert_eq!(receipt.shares.len(), 1);
    assert!(receipt.shares[0].reauthorize);
    assert!(!serde_json::to_string(&receipt).unwrap().contains(SECRET));
    let actual = serde_json::to_value(snapshot(&state, &g.lease_id).await.unwrap()).unwrap();
    assert_eq!(actual["providers"], input["providers"]);
    assert_eq!(actual["accounts"][0]["refreshToken"], SECRET);
    assert!(actual["accounts"][0]["quotaPercent"].is_null());
    {
        let store = state.shares.read().await;
        assert_eq!(store.shares.len(), 1);
        let s = &store.shares[0];
        assert_ne!(s.id, "share-1");
        assert_eq!(s.tunnel_subdomain.as_deref(), Some("prefix"));
        // The workspace page must be able to list what was moved.
        let mut config = state.config_snapshot().await;
        config.client.tunnel_subdomain = Some("newhost".into());
        let shown = crate::api::invoke::handlers::web_share_json(&config, s).unwrap();
        let client = config.share_client_subdomain().unwrap();
        assert_eq!(shown["subdomain"], format!("prefix--{client}"));
        assert_eq!(s.parallel_limit, Some(2));
        assert_eq!(s.description.as_deref(), Some("kept"));
        assert!(!s.free_access);
    }
    let _ = run(&state, &g, "/release", request(&g, &id), Bytes::new())
        .await
        .unwrap();
    assert!(state.accounts.read().await.accounts.is_empty());
    assert!(run(
        &state,
        &g,
        "/import",
        request(&g, &id),
        Bytes::from(input.to_string())
    )
    .await
    .is_err());
}

#[tokio::test]
async fn nonempty_workspace_rejects_an_unrelated_import() {
    let (state, g) = tenant_state();
    let mut accounts = AccountStore::default();
    accounts.upsert(
        serde_json::from_value(
            json!({"id":"existing","providerType":"codex_oauth","accessToken":SECRET}),
        )
        .unwrap(),
    );
    state
        .commit_workspace_move(
            Default::default(),
            accounts,
            Default::default(),
            |_, _, _| Ok(()),
        )
        .await
        .unwrap();
    let error = run(
        &state,
        &g,
        "/import",
        request(&g, &Uuid::new_v4().to_string()),
        Bytes::from(data().to_string()),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, Some("move_not_empty"));
    assert_eq!(state.accounts.read().await.accounts[0].id, "existing");
}

#[tokio::test]
async fn an_open_idle_connection_is_told_to_close() {
    let (state, g) = tenant_state();
    let moves = &state.market_workspace.moves;
    let idle = moves.held();
    tokio::pin!(idle);
    assert!(futures_util::poll!(idle.as_mut()).is_pending());
    let id = Uuid::new_v4().to_string();
    let _ = run(&state, &g, "/hold", request(&g, &id), Bytes::new())
        .await
        .unwrap();
    assert!(futures_util::poll!(idle.as_mut()).is_ready());
    // Opened after the hold, for example while the drain is still waiting.
    assert!(futures_util::poll!(std::pin::pin!(moves.held())).is_ready());
}

#[tokio::test]
async fn an_expired_login_or_a_share_without_an_address_does_not_block_the_rest() {
    let mut input = data();
    let account = &mut input["accounts"][0];
    account["needsRelogin"] = json!(true);
    account["accessToken"] = Value::Null;
    account["refreshToken"] = Value::Null;
    let (state, g) = tenant_state();
    let id = Uuid::new_v4().to_string();
    let _ = run(
        &state,
        &g,
        "/import",
        request(&g, &id),
        Bytes::from(input.to_string()),
    )
    .await
    .unwrap();
    assert!(state.accounts.read().await.accounts[0].needs_relogin);
    let journal = state.market_workspace.moves.load().unwrap();
    assert_eq!(journal.staged.unwrap().1.relogin, [1]);

    let mut shares = state.shares.read().await.clone();
    shares.shares[0].tunnel_subdomain = None;
    let portable = Portable::snapshot(
        &g.lease_id,
        &*state.providers.read().await,
        &*state.accounts.read().await,
        &shares,
    )
    .unwrap();
    let value = serde_json::to_value(portable).unwrap();
    assert_eq!(value["shares"][0]["slug"], "my-share");

    // A backup of that workspace can be imported again.
    let (state, g) = tenant_state();
    let request = request(&g, &Uuid::new_v4().to_string());
    let _ = run(&state, &g, "/import", request, value.to_string().into())
        .await
        .unwrap();
    let store = state.shares.read().await;
    assert_eq!(
        store.shares[0].tunnel_subdomain.as_deref(),
        Some("my-share")
    );
}

/// Confirming the import is what lets the new workspace use the login.
#[tokio::test]
async fn an_import_stays_locked_across_reopen_until_confirmed() {
    let (state, g) = tenant_state();
    let id = Uuid::new_v4().to_string();
    let input = Bytes::from(data().to_string());
    let _ = run(&state, &g, "/import", request(&g, &id), input)
        .await
        .unwrap();
    let locked = |state: &ServerState| state.market_workspace.moves.enter().is_none();
    assert!(locked(&state));
    assert!(Workspace::open(state.market_workspace.root.clone())
        .unwrap()
        .moves
        .enter()
        .is_none());
    let mut confirm = request(&g, &id);
    confirm.activate = true;
    let _ = run(&state, &g, "/import", confirm, Bytes::new())
        .await
        .unwrap();
    assert!(!locked(&state));
    let error = run(&state, &g, "/release", request(&g, &id), Bytes::new())
        .await
        .unwrap_err();
    assert_eq!(error.code, Some("move_changed"));
    assert_eq!(state.accounts.read().await.accounts.len(), 1);
}
