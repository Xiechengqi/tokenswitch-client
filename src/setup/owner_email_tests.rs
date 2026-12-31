use super::*;
use axum::{
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture(url: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!(
        "client-owner-{}",
        crate::setup::generate_setup_id()
    ));
    let mut config = ServerConfig::from_router_setup(crate::domain::settings::config::SetupInput {
        owner_email: "sellr@example.test".into(),
        router_url: url.into(),
        client_tunnel_subdomain: Some("original-client".into()),
        password: String::new(),
        options: None,
    })
    .unwrap();
    let mut identity = client::generate_identity_without_installation();
    identity.installation_id = "original".into();
    identity.control_secret = Some("test".into());
    config.router.identity = Some(identity);
    config.setup_completion_notification =
        Some(SetupCompletionNotificationState::new("old".into(), 1));
    config.save(&dir).unwrap();
    Fixture(dir)
}

async fn router(status: Value, reject: bool) -> (Fixture, tokio::task::JoinHandle<()>) {
    let app = Router::new()
        .route("/v1/installations/owner-email", get(move |uri: axum::http::Uri| async move {
            let query = uri.query().unwrap();
            assert!(query.contains("signature=") && query.contains("installationId=original"));
            Json(status)
        }))
        .route("/v1/installations/register", post(move || async move {
            if reject { return Json(json!({})); }
            Json(json!({"installationId":"replacement","controlSecret":"test-new"}))
        }))
        .route("/v1/installations/bind-owner-email", post(|Json(body): Json<Value>| async move {
            assert_eq!(body["email"], "seller@example.test");
            assert_eq!(body["installationId"], "replacement");
            Json(json!({"ok":true, "activationPending":true, "ownerEmail":body["email"], "ownerVerified":false, "alreadyBound":false}))
        }))
        .route("/v1/installations/client-tunnel/claim", post(|Json(body): Json<Value>| async move {
            assert_eq!(body["installationId"], "replacement");
            if body["tunnel"]["subdomain"] == "original-client" {
                return axum::http::StatusCode::CONFLICT;
            }
            axum::http::StatusCode::OK
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dir = fixture(&format!("http://{}", listener.local_addr().unwrap()));
    (
        dir,
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() }),
    )
}

#[tokio::test]
async fn pending_owner_correction_retries_taken_name_and_replaces_receipt() {
    let (dir, task) = router(
        json!({"ok":true,"ownerVerified":false,"ownerEmail":null}),
        false,
    )
    .await;
    let read = || fs::read(config_path(&dir.0)).unwrap();
    let original = read();
    run(&dir.0, None).await.unwrap();
    assert_eq!(read(), original);
    let lock = storage::acquire_data_directory_lock(&dir.0).unwrap();
    let error = run(&dir.0, Some("seller@example.test")).await.unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains("in use"));
    assert!(message.contains("owner-email --set"));
    assert_eq!(error.chain().count(), 1);
    assert!(!message.contains("migration") && !message.contains("os error"));
    assert_eq!(read(), original);
    drop(lock);
    run(&dir.0, Some("seller@example.test")).await.unwrap();
    let config = ServerConfig::load_or_default(&dir.0).unwrap();
    assert_eq!(config.owner.email.as_deref(), Some("seller@example.test"));
    assert_ne!(
        config.client.tunnel_subdomain.as_deref(),
        Some("original-client")
    );
    assert_eq!(
        config.registered_router_identity().unwrap().installation_id,
        "replacement"
    );
    assert_ne!(
        config.setup_completion_notification.unwrap().setup_id,
        "old"
    );
    assert!(fs::read_dir(&dir.0)
        .unwrap()
        .flatten()
        .any(|entry| fs::read(entry.path()).ok().as_ref() == Some(&original)));
    task.abort();
}

#[tokio::test]
async fn rejected_corrections_preserve_exact_config() {
    for (status, reject) in [
        (json!({"ok":true,"ownerVerified":true}), false),
        (json!({"ok":true}), false),
        (json!({"ok":false,"ownerVerified":false}), false),
        (json!({"ownerVerified":false}), false),
        (
            json!({"ok":true,"ownerVerified":false,"ownerEmail":"other@example.test"}),
            false,
        ),
        (json!({"ok":true,"ownerVerified":false}), true),
    ] {
        let (dir, task) = router(status, reject).await;
        let before = fs::read(config_path(&dir.0)).unwrap();
        assert!(run(&dir.0, Some("seller@example.test")).await.is_err());
        assert_eq!(fs::read(config_path(&dir.0)).unwrap(), before);
        task.abort();
    }
    let dir = fixture("http://127.0.0.1:9");
    let error = run(&dir.0, None).await.unwrap_err();
    let message = format!("{error:#}");
    assert!(message.contains("Restore network access"));
    assert!(message.contains("network") && message.contains("owner-email"));
    assert!(!message.contains("--set"));
    let before = fs::read(config_path(&dir.0)).unwrap();
    assert!(run(&dir.0, Some("seller@example.test")).await.is_err());
    assert_eq!(fs::read(config_path(&dir.0)).unwrap(), before);
}

#[tokio::test]
async fn rented_and_nonempty_stores_block_correction_before_registration() {
    let (dir, task) = router(json!({"ok":true,"ownerVerified":false}), false).await;
    let before = fs::read(config_path(&dir.0)).unwrap();
    for (file, value) in [
        (
            "market-lease.json",
            json!({"fenced":false,"purging":false,"grant":{"leaseId":"lease","tenantEmail":"tenant@example.test","alias":"test","expiresAt":99}}),
        ),
        (
            "shares.json",
            json!({"shares":[{"id":"share","app":"codex","providerId":"service","providerType":"codex_oauth"}]}),
        ),
        (
            "accounts.json",
            json!({"accounts":[{"id":"account","providerType":"codex_oauth"}]}),
        ),
        (
            "providers.json",
            json!({"providers":[{"app":"codex","provider":{"id":"service","name":"existing"},"providerType":"codex_oauth","providerTypeId":"codex_oauth"}]}),
        ),
    ] {
        storage::write_json_pretty(&dir.0.join(file), &value).unwrap();
        let err = run(&dir.0, Some("seller@example.test")).await.unwrap_err();
        assert!(err.to_string().contains("Settings"));
        assert_eq!(fs::read(config_path(&dir.0)).unwrap(), before);
        fs::remove_file(dir.0.join(file)).unwrap();
    }
    task.abort();
}

#[test]
fn failed_publish_restores_old_bytes_even_after_rename() {
    let dir = fixture("http://127.0.0.1:9");
    let path = config_path(&dir.0);
    let before = fs::read(&path).unwrap();
    let result = publish(&dir.0, &before, || {
        storage::write_bytes_atomic(&path, b"replacement")?;
        anyhow::bail!("directory sync failed")
    });
    assert!(result.is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn correction_steps_only_name_an_unambiguous_installed_service() {
    let root = fixture("http://127.0.0.1:9");
    let dir = Path::new("/data/client's files");
    let steps = || correction_steps(&root.0, dir, "seller@example.test");
    let change = "tokenswitch-client owner-email --set 'seller@example.test' --config-dir '/data/client'\\''s files'";
    let generic = steps();
    assert!(generic.contains(change));
    assert!(!generic.contains("systemctl") && !generic.contains("rc-service"));
    let systemd = root.0.join("etc/systemd/system/tokenswitch-client.service");
    let openrc = root.0.join("etc/init.d/tokenswitch-client");
    for file in [&systemd, &openrc] {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, "").unwrap();
    }
    assert_eq!(steps(), generic);
    fs::remove_file(&openrc).unwrap();
    assert_eq!(steps(), format!("systemctl stop tokenswitch-client.service\n{change}\nsystemctl start tokenswitch-client.service"));
    fs::remove_file(&systemd).unwrap();
    fs::write(openrc, "").unwrap();
    assert_eq!(
        steps(),
        format!(
            "rc-service tokenswitch-client stop\n{change}\nrc-service tokenswitch-client start"
        )
    );
}

#[test]
fn other_lock_errors_retain_their_cause() {
    let error = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        .context("open data directory lock");
    let error = lock_error(error, Path::new("/data/client"), "seller@example.test");
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(error.to_string().contains("open data directory lock"));
}
