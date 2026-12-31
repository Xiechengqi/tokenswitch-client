mod owner_email;
pub use owner_email::run_owner_email;

use std::net::SocketAddr;

use axum::http::StatusCode;
use rand::RngCore;
use serde::Serialize;

use crate::api::error::ApiError;

use crate::client_tunnel_provision::{
    check_subdomain_for_router, provision_client_tunnel, resolve_setup_subdomain,
    subdomain_conflict_error,
};
use crate::domain::settings::config::{
    ServerConfig, SetupCompletionNotificationState, SetupCompletionNotificationStatus, SetupInput,
    SetupOptions,
};
use crate::state::ServerState;

#[derive(Debug, Clone)]
pub struct SetupExecution {
    pub idempotent: bool,
    pub start_client_tunnel: bool,
    pub skip_router_claim: bool,
}

impl Default for SetupExecution {
    fn default() -> Self {
        Self {
            idempotent: false,
            start_client_tunnel: true,
            skip_router_claim: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupOutcome {
    pub ok: bool,
    pub already_complete: bool,
    pub dry_run: bool,
    pub owner_email: Option<String>,
    pub router_url: Option<String>,
    pub client_tunnel_subdomain: Option<String>,
    pub client_tunnel_claim_status: Option<String>,
    pub setup_completion_notification_status: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_token: Option<String>,
}

impl SetupOutcome {
    pub fn already_complete(config: &ServerConfig) -> Self {
        Self {
            ok: true,
            already_complete: true,
            dry_run: false,
            owner_email: config.owner.email.clone(),
            router_url: config.router.url.clone(),
            client_tunnel_subdomain: config.client.tunnel_subdomain.clone(),
            client_tunnel_claim_status: config.client.tunnel_status.clone(),
            setup_completion_notification_status: setup_completion_notification_status(config),
            warnings: setup_completion_notification_warning(config)
                .into_iter()
                .collect(),
            message: "setup is already complete".to_string(),
            session_token: None,
            api_token: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn from_provision(
        config: &ServerConfig,
        claim_status: &str,
        warnings: Vec<String>,
        dry_run: bool,
        message: impl Into<String>,
        session_token: Option<String>,
        api_token: Option<String>,
    ) -> Self {
        let mut warnings = warnings;
        if let Some(warning) = setup_completion_notification_warning(config) {
            warnings.push(warning);
        }
        Self {
            ok: true,
            already_complete: false,
            dry_run,
            owner_email: config.owner.email.clone(),
            router_url: config.router.url.clone(),
            client_tunnel_subdomain: config.client.tunnel_subdomain.clone(),
            client_tunnel_claim_status: Some(claim_status.to_string()),
            setup_completion_notification_status: setup_completion_notification_status(config),
            warnings,
            message: message.into(),
            session_token,
            api_token,
        }
    }
}

pub async fn complete_setup(
    state: &ServerState,
    input: SetupInput,
    exec: SetupExecution,
) -> Result<SetupOutcome, ApiError> {
    let _setup_flight = state.lock_setup().await;
    let options = input.options.clone().unwrap_or_default();
    let dry_run = options.dry_run;
    let allow_offline = options.allow_offline;
    {
        let config = state.config.read().await;
        if config.is_initialized() {
            if exec.idempotent {
                check_existing_setup(&config, &input)
                    .map_err(|error| ApiError::conflict(error.to_string()))?;
                return Ok(SetupOutcome::already_complete(&config));
            }
            return Err(ApiError::conflict_code(
                "setup_already_complete",
                "server setup is already complete",
            ));
        }
    }

    let router_url =
        ServerConfig::preview_router_url(&input.router_url).map_err(ApiError::bad_request)?;
    let tunnel_subdomain =
        resolve_setup_subdomain(state, &router_url, input.client_tunnel_subdomain.as_deref())
            .await?;
    let mut input = input;
    input.client_tunnel_subdomain = Some(tunnel_subdomain);
    let setup_completion_notification = if !dry_run && !exec.skip_router_claim {
        Some(SetupCompletionNotificationState::new(
            generate_setup_id(),
            now_ms_i64(),
        ))
    } else {
        None
    };

    // Legacy Web clients may still submit password and token options. They
    // never confer authority before Router activation.
    input.password.clear();
    let mut config = ServerConfig::from_router_setup(input).map_err(map_setup_error)?;
    config.setup_completion_notification = setup_completion_notification;

    if dry_run {
        return Ok(SetupOutcome::from_provision(
            &config,
            "dry_run",
            Vec::new(),
            true,
            "setup validation succeeded",
            None,
            None,
        ));
    }

    if let Some(router_url) = config.router_api_base() {
        if let Some(subdomain) = config.client.tunnel_subdomain.clone() {
            match check_subdomain_for_router(
                state,
                router_url,
                &subdomain,
                None,
                config.owner.email.as_deref(),
            )
            .await
            {
                Ok(availability) if !availability.available => {
                    return Err(subdomain_conflict_error(
                        &subdomain,
                        availability.reason.as_deref(),
                    ));
                }
                Ok(_) => {}
                Err(error) if allow_offline && error.status == StatusCode::BAD_GATEWAY => {
                    tracing::warn!(
                        error = %error.message,
                        "router subdomain pre-check skipped during setup"
                    );
                }
                Err(error) => return Err(error),
            }
        }
    }

    state
        .replace_config(config.clone())
        .await
        .map_err(ApiError::internal)?;

    let (final_config, claim_status, warnings) = if exec.skip_router_claim {
        (config, "skipped", Vec::new())
    } else {
        let provision = provision_client_tunnel(state, config, allow_offline).await?;
        (provision.config, provision.claim_status, provision.warnings)
    };
    if let Some(domain) = final_config.router.domain.clone() {
        if let Err(error) = state
            .apply_ui_settings_patch_immediate(serde_json::json!({ "shareRouterDomain": domain }))
            .await
        {
            tracing::warn!(
                error = %error,
                "persist share router domain during setup failed"
            );
        }
    }

    if exec.start_client_tunnel && matches!(claim_status, "claimed" | "skipped") {
        crate::state::start_client_tunnel(state.clone()).await;
    }

    let message = "setup complete; activate at the Client URL with an email code";
    Ok(SetupOutcome::from_provision(
        &final_config,
        claim_status,
        warnings,
        false,
        message,
        None,
        None,
    ))
}

fn map_setup_error(error: anyhow::Error) -> ApiError {
    let message = error.to_string();
    if message.contains("owner email format is invalid") {
        return ApiError::bad_request_code("invalid_owner_email", message);
    }
    if message.contains("secret must be at least") || message.contains("password") {
        return ApiError::bad_request_code("invalid_password", message);
    }
    if message.contains("router url") {
        return ApiError::bad_request_code("invalid_router_url", message);
    }
    if message.contains("subdomain") {
        return ApiError::bad_request_code("invalid_subdomain", message);
    }
    ApiError::bad_request(message)
}

fn generate_setup_id() -> String {
    let mut bytes = [0_u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

pub(crate) fn installation_mail_status(config: &ServerConfig) -> &str {
    config
        .setup_completion_notification
        .as_ref()
        .map(|n| n.router_ack_status.as_deref().unwrap_or(n.status.as_str()))
        .unwrap_or("unknown")
}

fn setup_completion_notification_status(config: &ServerConfig) -> Option<String> {
    config
        .setup_completion_notification
        .as_ref()
        .map(|notification| notification.status.as_str().to_string())
}

fn setup_completion_notification_warning(config: &ServerConfig) -> Option<String> {
    let notification = config.setup_completion_notification.as_ref()?;
    match notification.status {
        SetupCompletionNotificationStatus::WaitingForClaim => Some(
            "setup completion email is waiting for an authoritative Router client claim"
                .to_string(),
        ),
        SetupCompletionNotificationStatus::Pending => {
            Some(match notification.last_error.as_deref() {
                Some(error) => format!("setup completion email is pending retry: {error}"),
                None => "setup completion email is pending Router acknowledgement".to_string(),
            })
        }
        SetupCompletionNotificationStatus::TerminalFailed => {
            Some(match notification.last_error.as_deref() {
                Some(error) => format!("setup completion email permanently failed: {error}"),
                None => "setup completion email permanently failed".to_string(),
            })
        }
        SetupCompletionNotificationStatus::Acknowledged
            if notification.router_ack_status.as_deref() == Some("suppressed_disabled") =>
        {
            Some(
                "Router recorded setup completion, but Client email notifications are disabled; no email was queued"
                    .to_string(),
            )
        }
        SetupCompletionNotificationStatus::Acknowledged => None,
    }
}

fn now_ms_i64() -> i64 {
    crate::infra::time::now_ms().min(i64::MAX as u128) as i64
}

pub fn log_setup_required_hints(state: &ServerState) {
    let bind_addr = state.bind_addr;
    let config_dir = state.config_dir.display();
    let web_url = setup_web_url(bind_addr);
    tracing::warn!("tokenswitch-client setup is required before use");
    tracing::warn!(
        "Open the local web UI at {web_url} or use the CLI with your Router URL and owner email"
    );
    tracing::warn!("  tokenswitch-client --config-dir {config_dir} init --help");
}

pub fn setup_web_url(bind_addr: SocketAddr) -> String {
    let host = if bind_addr.ip().is_unspecified() {
        "127.0.0.1".to_string()
    } else {
        bind_addr.ip().to_string()
    };
    format!("http://{host}:{}", bind_addr.port())
}

fn check_existing_setup(config: &ServerConfig, input: &SetupInput) -> anyhow::Result<()> {
    let owner = config.owner.email.as_deref().unwrap_or_default();
    let router = config.router.url.as_deref().unwrap_or_default();
    let subdomain = config
        .client
        .tunnel_subdomain
        .as_deref()
        .unwrap_or_default();
    let requested = input
        .client_tunnel_subdomain
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();
    anyhow::ensure!(
        owner.eq_ignore_ascii_case(input.owner_email.trim())
            && router.trim_end_matches('/') == input.router_url.trim().trim_end_matches('/')
            && (requested.is_empty() || subdomain.eq_ignore_ascii_case(requested)),
        "Setup already complete. Nothing changed. Current Owner: {owner}, Router: {router}, Client subdomain: {subdomain}. Before activation, run tokenswitch-client owner-email for correction instructions. After activation, change the email in Settings. To use a different Router or subdomain, initialize a separate empty --config-dir."
    );
    Ok(())
}

fn report_existing_setup(
    root: &std::path::Path,
    outcome: &SetupOutcome,
    args: &crate::cli::InitArgs,
) -> anyhow::Result<()> {
    if args.install_summary {
        anyhow::bail!("Client is already initialized; no credentials were changed");
    }
    anyhow::ensure!(!args.force, "server setup is already complete");
    println!("setup already complete in {}", root.display());
    if let Some(status) = outcome.setup_completion_notification_status.as_deref() {
        println!("setup completion email status: {status}");
    }
    for warning in &outcome.warnings {
        println!("warning: {warning}");
    }
    Ok(())
}

pub async fn run_cli_init(cli: &crate::cli::Cli, args: crate::cli::InitArgs) -> anyhow::Result<()> {
    use crate::logging::{LogCapture, RING_BUFFER_CAPACITY};
    use std::sync::Arc;

    let root = cli.resolved_config_dir()?;
    anyhow::ensure!(
        !crate::self_update::uninstall::pending(&root),
        "Client cleanup incomplete"
    );
    let input = SetupInput {
        password: String::new(),
        owner_email: args.owner_email.clone(),
        router_url: args.router_url.clone(),
        client_tunnel_subdomain: args.client_subdomain.clone(),
        options: Some(SetupOptions {
            dry_run: args.dry_run,
            allow_offline: args.allow_offline,
            issue_session_token: false,
            issue_api_token: false,
        }),
    };

    // Repeated init must work against a running Client without opening or migrating stores.
    let existing = ServerConfig::load_or_default(&root)?;
    if existing.is_initialized() {
        check_existing_setup(&existing, &input)?;
        return report_existing_setup(&root, &SetupOutcome::already_complete(&existing), &args);
    }
    let log_capture = Arc::new(LogCapture::new(RING_BUFFER_CAPACITY));
    let state = crate::state::ServerStateInner::load(cli.clone(), log_capture)
        .context("load server state for init")?;

    let outcome = complete_setup(
        &state,
        input,
        SetupExecution {
            idempotent: !args.force,
            start_client_tunnel: true,
            skip_router_claim: args.skip_router_claim,
        },
    )
    .await
    .map_err(|error| anyhow::anyhow!(error.message))?;

    if !outcome.dry_run {
        crate::self_update::uninstall::reinitialize(&root)?;
    }
    if outcome.already_complete {
        return report_existing_setup(&root, &outcome, &args);
    }

    if outcome.dry_run {
        println!(
            "setup dry-run ok: subdomain={} router={}",
            outcome
                .client_tunnel_subdomain
                .as_deref()
                .unwrap_or_default(),
            outcome.router_url.as_deref().unwrap_or_default()
        );
        return Ok(());
    }

    let config = state.config_snapshot().await;
    let subdomain = outcome
        .client_tunnel_subdomain
        .as_deref()
        .unwrap_or_default();
    let mut url = reqwest::Url::parse(
        outcome
            .router_url
            .as_deref()
            .context("missing Router URL")?,
    )?;
    let host = url.host_str().context("missing Router host")?;
    url.set_host(Some(&format!("{subdomain}.{host}")))?;
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_path("/");
    url.set_query(None);
    url.set_fragment(None);
    let notification = installation_mail_status(&config);
    if args.install_summary {
        println!("clientUrl={url}");
        // Installers older than Router-only sign-in still read this line.
        println!("passwordConfigured=false");
        println!(
            "claimStatus={}",
            outcome
                .client_tunnel_claim_status
                .as_deref()
                .unwrap_or("unknown")
        );
        println!("notificationStatus={notification}");
        for warning in &outcome.warnings {
            eprintln!("warning: {warning}");
        }
        return Ok(());
    }
    println!(
        "setup complete in {}; client subdomain={subdomain}",
        state.config_dir.display()
    );
    if outcome.client_tunnel_claim_status.as_deref() == Some("claimed") {
        println!("Client URL: {url}");
        println!(
            "Sign in: open the Client URL and sign in on the Router with your TokenSwitch account"
        );
    }
    println!(
        "Owner: {}",
        outcome.owner_email.as_deref().unwrap_or_default()
    );
    println!("Wrong email? Run tokenswitch-client owner-email for correction steps.");
    println!("setup completion email status: {notification}");
    if !outcome.warnings.is_empty() {
        for warning in &outcome.warnings {
            println!("warning: {warning}");
        }
    }
    Ok(())
}

use anyhow::Context;

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};

    use axum::extract::State as AxumState;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::{json, Value};
    use tokio::sync::Mutex as TokioMutex;

    use crate::cli::Cli;
    use crate::logging::{LogCapture, RING_BUFFER_CAPACITY};
    use crate::state::ServerStateInner;

    use super::*;

    fn test_state() -> ServerState {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let config_dir =
            std::env::temp_dir().join(format!("tokenswitch-client-setup-test-{nanos}"));
        ServerStateInner::load(
            Cli {
                host: IpAddr::V4(Ipv4Addr::LOCALHOST),
                port: 0,
                config_dir: Some(config_dir),
                web_dist_dir: None,
                log_level: "warn".to_string(),
                command: None,
            },
            Arc::new(LogCapture::new(RING_BUFFER_CAPACITY)),
        )
        .unwrap()
    }

    fn test_setup_input() -> SetupInput {
        SetupInput {
            password: String::new(),
            owner_email: "owner@example.com".to_string(),
            router_url: "http://127.0.0.1:9".to_string(),
            client_tunnel_subdomain: Some("ownerabcde".to_string()),
            options: Some(SetupOptions {
                allow_offline: true,
                ..SetupOptions::default()
            }),
        }
    }

    #[test]
    fn setup_web_url_uses_localhost_for_unspecified_bind() {
        let addr: SocketAddr = "0.0.0.0:15721".parse().unwrap();
        assert_eq!(setup_web_url(addr), "http://127.0.0.1:15721");
    }

    #[test]
    fn generated_setup_id_is_lowercase_uuid_v4() {
        for _ in 0..16 {
            let setup_id = generate_setup_id();
            assert_eq!(setup_id.len(), 36);
            assert_eq!(setup_id.as_bytes()[14], b'4');
            assert!(matches!(setup_id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'));
            assert!(setup_id.bytes().enumerate().all(|(index, byte)| matches!(
                index,
                8 | 13 | 18 | 23
            ) && byte == b'-'
                || !matches!(index, 8 | 13 | 18 | 23)
                    && (byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))));
        }
    }

    #[test]
    fn setup_outcome_json_exposes_status_without_hint() {
        let mut config = ServerConfig::empty();
        let mut notification = SetupCompletionNotificationState::new(
            "123e4567-e89b-42d3-a456-426614174000".to_string(),
            100,
        );
        notification.status = SetupCompletionNotificationStatus::Pending;
        config.setup_completion_notification = Some(notification);
        let outcome = SetupOutcome::from_provision(
            &config,
            "claimed",
            Vec::new(),
            false,
            "setup complete",
            None,
            None,
        );

        let json = serde_json::to_value(outcome).unwrap();
        assert_eq!(json["setupCompletionNotificationStatus"], "pending");
        assert_eq!(json["warnings"].as_array().unwrap().len(), 1);
        let encoded = serde_json::to_string(&json).unwrap();
        assert!(!encoded.contains("p******w"));
        assert!(!encoded.contains("passwordHint"));
    }

    #[test]
    fn suppressed_router_ack_warns_for_initial_and_idempotent_outcomes() {
        let mut config = ServerConfig::empty();
        let mut notification = SetupCompletionNotificationState::new(
            "123e4567-e89b-42d3-a456-426614174000".to_string(),
            100,
        );
        notification.status = SetupCompletionNotificationStatus::Acknowledged;
        notification.router_ack_status = Some("suppressed_disabled".to_string());
        config.setup_completion_notification = Some(notification);

        let initial = SetupOutcome::from_provision(
            &config,
            "claimed",
            Vec::new(),
            false,
            "setup complete",
            None,
            None,
        );
        let idempotent = SetupOutcome::already_complete(&config);

        for outcome in [initial, idempotent] {
            assert_eq!(
                outcome.setup_completion_notification_status.as_deref(),
                Some("acknowledged")
            );
            assert!(outcome.warnings.iter().any(|warning| {
                warning.contains("email notifications are disabled")
                    && warning.contains("no email was queued")
            }));
        }
    }

    #[tokio::test]
    async fn skip_router_claim_does_not_create_setup_completion_notification() {
        let state = test_state();
        let outcome = complete_setup(
            &state,
            test_setup_input(),
            SetupExecution {
                start_client_tunnel: false,
                skip_router_claim: true,
                ..SetupExecution::default()
            },
        )
        .await
        .unwrap();

        assert_eq!(
            outcome.client_tunnel_claim_status.as_deref(),
            Some("skipped")
        );
        assert!(outcome.setup_completion_notification_status.is_none());
        assert!(state
            .config_snapshot()
            .await
            .setup_completion_notification
            .is_none());
    }

    #[tokio::test]
    async fn idempotent_already_complete_setup_does_not_create_notification() {
        let state = test_state();
        let mut config = ServerConfig::from_router_setup(test_setup_input()).unwrap();
        config.client.tunnel_status = Some("claim_skipped".to_string());
        state.replace_config(config).await.unwrap();

        let outcome = complete_setup(
            &state,
            test_setup_input(),
            SetupExecution {
                idempotent: true,
                start_client_tunnel: false,
                ..SetupExecution::default()
            },
        )
        .await
        .unwrap();

        assert!(outcome.already_complete);
        assert!(outcome.setup_completion_notification_status.is_none());
        assert!(state
            .config_snapshot()
            .await
            .setup_completion_notification
            .is_none());
    }

    #[test]
    fn repeated_init_compares_only_requested_settings() {
        let config = ServerConfig::from_router_setup(test_setup_input()).unwrap();
        let mut input = test_setup_input();
        input.client_tunnel_subdomain = None;
        input.owner_email = " OWNER@example.com ".into();
        input.router_url.push('/');
        check_existing_setup(&config, &input).unwrap();
        for field in ["email", "router", "subdomain"] {
            let mut input = test_setup_input();
            match field {
                "email" => input.owner_email = "different@example.test".into(),
                "router" => input.router_url = "http://127.0.0.1:10".into(),
                _ => input.client_tunnel_subdomain = Some("different".into()),
            }
            let reason = check_existing_setup(&config, &input)
                .unwrap_err()
                .to_string();
            for expected in [
                "owner@example.com",
                "ownerabcde",
                "http://127.0.0.1:9",
                "owner-email",
                "Nothing changed",
            ] {
                assert!(reason.contains(expected));
            }
        }
    }

    #[tokio::test]
    async fn concurrent_setups_keep_no_password_and_one_hint_free_receipt() {
        async fn available() -> Json<Value> {
            Json(json!({"available": true}))
        }
        async fn register() -> Json<Value> {
            Json(json!({
                "installationId": "installation-concurrent-setup",
                "controlSecret": "control-secret"
            }))
        }
        async fn bind_owner() -> Json<Value> {
            Json(json!({
                "ok": true,
                "ownerEmail": "owner@example.com",
                "ownerVerified": true,
                "alreadyBound": false
            }))
        }
        async fn owner() -> Json<Value> {
            Json(json!({
                "ok": true,
                "ownerEmail": "owner@example.com",
                "ownerVerified": true
            }))
        }
        async fn claimed() -> Json<Value> {
            Json(json!({"ok": true}))
        }
        async fn setup_completed(
            AxumState(receipts): AxumState<Arc<TokioMutex<Vec<String>>>>,
            Json(request): Json<Value>,
        ) -> Json<Value> {
            assert_eq!(request["setup"]["protocolVersion"], 3);
            assert_eq!(request["setup"]["loginMethods"]["email"], true);
            assert!(request["setup"].get("passwordHint").is_none());
            receipts
                .lock()
                .await
                .push(request["setup"]["setupId"].as_str().unwrap().to_string());
            Json(json!({
                "ok": true,
                "status": "suppressed_disabled",
                "setupId": request["setup"]["setupId"]
            }))
        }

        let receipts = Arc::new(TokioMutex::new(Vec::new()));
        let router = Router::new()
            .route("/v1/client-tunnel/subdomain-availability", get(available))
            .route("/v1/installations/register", post(register))
            .route("/v1/installations/bind-owner-email", post(bind_owner))
            .route("/v1/installations/owner-email", get(owner))
            .route("/v1/installations/client-tunnel/claim", post(claimed))
            .route("/v1/installations/setup-completed", post(setup_completed))
            .with_state(receipts.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let router_addr = listener.local_addr().unwrap();
        let router_server =
            tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let state = test_state();
        let input = |password: &str| SetupInput {
            password: password.to_string(),
            owner_email: "owner@example.com".to_string(),
            router_url: format!("http://{router_addr}"),
            client_tunnel_subdomain: Some("ownerabcde".to_string()),
            options: Some(SetupOptions {
                allow_offline: false,
                ..SetupOptions::default()
            }),
        };
        let exec = SetupExecution {
            start_client_tunnel: false,
            ..SetupExecution::default()
        };

        let (first, second) = tokio::join!(
            complete_setup(&state, input("alpha-password-1"), exec.clone()),
            complete_setup(&state, input("beta-password-2"), exec),
        );

        let (outcome, rejected) = match (first, second) {
            (Ok(outcome), Err(rejected)) | (Err(rejected), Ok(outcome)) => (outcome, rejected),
            results => panic!("expected exactly one setup success, got {results:?}"),
        };
        assert_eq!(rejected.status, StatusCode::CONFLICT);
        assert_eq!(
            outcome.setup_completion_notification_status.as_deref(),
            Some("waiting_for_claim")
        );
        assert!(outcome.warnings.iter().any(|warning| {
            warning.contains("waiting for an authoritative Router client claim")
        }));
        assert!(receipts.lock().await.is_empty());
        state.retry_pending_setup_completion_notification().await;
        let config = state.config_snapshot().await;
        assert!(SetupOutcome::already_complete(&config)
            .warnings
            .iter()
            .any(|warning| {
                warning.contains("email notifications are disabled")
                    && warning.contains("no email was queued")
            }));
        assert!(config.auth.password_hash.is_none());
        assert_eq!(
            receipts.lock().await.as_slice(),
            std::slice::from_ref(
                &config
                    .setup_completion_notification
                    .as_ref()
                    .unwrap()
                    .setup_id
            )
        );
        assert_eq!(
            config
                .setup_completion_notification
                .as_ref()
                .and_then(|notification| notification.router_ack_status.as_deref()),
            Some("suppressed_disabled")
        );
        router_server.abort();
    }
}
