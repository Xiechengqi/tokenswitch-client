//! Offline host operation. Never load ServerState here: startup can migrate
//! stores, recover a backup, and retry the previous installation's receipt.
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, ensure, Context};

use crate::clients::router::{client, email_auth};
use crate::domain::settings::config::{
    config_path, normalize_email, ServerConfig, SetupCompletionNotificationState,
};
use crate::domain::subdomain_suggest::{generate_candidate, SUGGEST_MAX_ATTEMPTS};
use crate::infra::storage;

const SETTINGS: &str = "Sign in and change the owner email in Settings.";

// Only inspect installed service files. Both (or neither) can be present on
// a manually managed host, so do not guess which manager owns the process.
fn service_commands(root: &Path) -> (&'static str, &'static str) {
    let systemd = [
        "etc/systemd/system",
        "usr/lib/systemd/system",
        "lib/systemd/system",
    ]
    .iter()
    .any(|dir| root.join(dir).join("tokenswitch-client.service").is_file());
    let openrc = root.join("etc/init.d/tokenswitch-client").is_file();
    match (systemd, openrc) {
        (true, false) => (
            "systemctl stop tokenswitch-client.service",
            "systemctl start tokenswitch-client.service",
        ),
        (false, true) => (
            "rc-service tokenswitch-client stop",
            "rc-service tokenswitch-client start",
        ),
        _ => (
            "Stop the Client process using your usual method.",
            "Start the Client using your original launch command.",
        ),
    }
}

fn correction_steps(root: &Path, dir: &Path, email: &str) -> String {
    let (stop, start) = service_commands(root);
    let quote = |text: &str| format!("'{}'", text.replace('\'', "'\\''"));
    format!(
        "{stop}\ntokenswitch-client owner-email --set {} --config-dir {}\n{start}",
        quote(email),
        quote(&dir.to_string_lossy())
    )
}

fn lock_error(error: anyhow::Error, dir: &Path, email: &str) -> anyhow::Error {
    if error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|cause| cause.kind() == std::io::ErrorKind::WouldBlock)
    {
        anyhow::anyhow!(
            "The data directory is in use, so stop the Client before correcting the email.\n{}",
            correction_steps(Path::new("/"), dir, email)
        )
    } else {
        error
    }
}

pub async fn run_owner_email(cli: &crate::cli::Cli, set: Option<&str>) -> anyhow::Result<()> {
    let mut found = None;
    for dir in crate::self_update::shutdown::candidate_dirs(
        &cli.resolved_config_dir()?,
        cli.config_dir.is_some(),
    ) {
        if config_path(&dir).try_exists()? {
            ensure!(
                found.is_none(),
                "Multiple Clients found. Pass --config-dir <DIR> to select one."
            );
            found = Some(dir);
        }
    }
    let dir = found
        .context("No Client found. Pass --config-dir <DIR> with the Client data directory.")?;
    run(&dir, set).await
}

async fn run(dir: &Path, set: Option<&str>) -> anyhow::Result<()> {
    crate::admin::ensure_data_directory_owner(dir)?;
    let _lock = set
        .map(|email| {
            storage::acquire_data_directory_lock(dir).map_err(|error| lock_error(error, dir, email))
        })
        .transpose()?;
    let old = ServerConfig::load_or_default(dir)?;
    ensure!(old.is_local_setup_complete(), "Client setup is incomplete");
    let owner = old.owner.email.as_deref().context("Missing owner email")?;
    let http = crate::infra::http::outbound_client_builder()?
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?;
    let Some(email) = set else {
        println!("Owner: {owner}");
        println!("Client URL: {}", client_url(&old)?);
        match activation(&http, &old).await {
            Ok(true) => println!("Activated: yes. {SETTINGS}"),
            Ok(false) => {
                println!("Activated: no. To correct a typo, replace YOUR_EMAIL with your email and follow these steps.");
                println!("{}", correction_steps(Path::new("/"), dir, "YOUR_EMAIL"));
            }
            Err(reason) => {
                println!("Activated: unknown");
                return Err(reason.context("Restore network access to the Router and run tokenswitch-client owner-email again."));
            }
        }
        return Ok(());
    };
    let email = normalize_email(email)?;
    ensure!(
        !email.eq_ignore_ascii_case(owner),
        "Already configured for {owner}. Nothing changed."
    );
    ensure!(
        !crate::self_update::uninstall::pending(dir)
            && !crate::infra::backup::restore_pending(dir)
            && !dir.join("backups/startup-restore.json").try_exists()?,
        "Finish the pending restore or uninstall first"
    );
    ensure_empty(dir, &old)
        .with_context(|| format!("Cannot confirm an empty, unrented Client. {SETTINGS}"))?;
    ensure!(
        !activation(&http, &old).await?,
        "Already activated. {SETTINGS}"
    );
    let original = fs::read(config_path(dir))?;
    let next = register(&http, &old, email)
        .await
        .context("Could not register a new Client. Local configuration unchanged")?;
    let url = client_url(&next)?;
    // A code sent earlier may have been redeemed while the new name was claimed.
    ensure!(
        !activation(&http, &old).await?,
        "Already activated. {SETTINGS}"
    );
    let backup = publish(dir, &original, || next.save(dir))?;
    println!("Previous configuration: {}", backup.display());
    println!("Owner: {}", next.owner.email.as_deref().unwrap_or_default());
    if next.client.tunnel_subdomain != old.client.tunnel_subdomain {
        println!("The old address was taken. Use the new address below.");
    }
    println!("Client URL: {url}");
    let (_, start) = service_commands(Path::new("/"));
    println!("{start}\nThen open the Client URL to activate it.");
    if next.client_tunnel_stopped() {
        println!("The public connection is stopped. Run tokenswitch-client resume.");
    }
    Ok(())
}

fn client_url(config: &ServerConfig) -> anyhow::Result<String> {
    let subdomain = config
        .client
        .tunnel_subdomain
        .as_deref()
        .context("Missing Client subdomain")?;
    let router = reqwest::Url::parse(config.router.url.as_deref().context("Missing Router URL")?)?;
    let host = &router[url::Position::BeforeHost..url::Position::AfterPort];
    Ok(format!("{}://{subdomain}.{host}/", router.scheme()))
}

fn ensure_empty(dir: &Path, old: &ServerConfig) -> anyhow::Result<()> {
    use crate::domain::{
        accounts::store::AccountStore, providers::store::ProviderStore,
        sharing::shares::ShareStore, usage::store::UsageStore,
    };
    use crate::repository::server_sqlite as db;
    crate::market_lease::Workspace::ensure_idle(dir, true)?;
    ensure!(
        old.workspace.is_none()
            && old.auth.api_token_hash.is_none()
            && old.auth.debug_token_hash.is_none()
            && old.client.subdomain_adoption.is_none()
            && !old.client.delisted
            && !email_auth::email_auth_path(dir).try_exists()?
            && !dir.join("workspaces/owner").try_exists()?,
        "Local credentials or workspace state found"
    );
    let (providers, accounts, shares, used) = if db::is_committed(dir)? {
        (
            db::read_providers(dir)?,
            db::read_accounts(dir)?,
            db::read_shares(dir)?,
            db::usage_record_count(dir)? != 0,
        )
    } else {
        match db::read_marker(dir)?.map(|marker| marker.authority) {
            Some(db::AuthorityState::ShadowVerified) => {}
            None if !db::database_path(dir).try_exists()? => {}
            _ => bail!("Unresolved SQLite migration"),
        }
        (
            ProviderStore::load_or_default(dir)?,
            AccountStore::load_or_default(dir)?,
            ShareStore::load_or_default(dir)?,
            !UsageStore::load_read_only(dir)?.logs.is_empty(),
        )
    };
    ensure!(
        providers.providers.is_empty()
            && accounts.accounts.is_empty()
            && shares.shares.is_empty()
            && shares.pending_router_deletes.is_empty()
            && !used,
        "Client has service, account, share or usage data"
    );
    Ok(())
}

async fn activation(http: &reqwest::Client, config: &ServerConfig) -> anyhow::Result<bool> {
    ensure!(
        config.has_registered_router_identity(),
        "No registered installation. Cannot verify activation. Nothing changed."
    );
    let status = client::get_installation_owner_email_status(http, config).await
        .map_err(|_| anyhow::anyhow!("Cannot confirm activation with the Router. Check connectivity and registration. Nothing changed."))?;
    status.activation_for(config)
}

async fn register(
    http: &reqwest::Client,
    old: &ServerConfig,
    email: String,
) -> anyhow::Result<ServerConfig> {
    let mut identity = client::generate_identity_without_installation();
    let base = old
        .router_api_base()
        .context("Missing Router address")?
        .trim_end_matches('/');
    let response = client::register_installation(http, base, &identity)
        .await
        .map_err(|_| anyhow::anyhow!("Router registration failed"))?;
    crate::state::ensure_complete_router_registration_response(&response)?;
    ensure!(response.previous_installation_ids.is_empty()
        && old.registered_router_identity().is_some_and(|previous| previous.installation_id != response.installation_id.trim()),
        "Router did not return a new installation");
    identity.installation_id = response.installation_id.trim().into();
    identity.control_secret = Some(response.control_secret);
    let mut next = old.clone();
    next.owner.email = Some(email.clone());
    next.router.identity = Some(identity);
    next.router.last_register_error = None;
    next.router.last_registered_at_ms = Some(super::now_ms_i64());
    next.client.last_heartbeat_ms = None;
    next.client.claim_pending = None;
    next.setup_completion_notification = Some(SetupCompletionNotificationState::new(
        super::generate_setup_id(),
        super::now_ms_i64(),
    ));
    let binding = email_auth::bind_owner_email_at_setup(http, &next, &email)
        .await
        .map_err(|_| anyhow::anyhow!("Router refused the new owner email"))?;
    ensure!(
        binding.ok
            && binding.activation_pending
            && !binding.owner_verified
            && binding.owner_email.eq_ignore_ascii_case(&email),
        "Router did not confirm the pending email"
    );
    // Claim directly so the Router arbitrates races as well as existing names.
    for attempt in 0..=SUGGEST_MAX_ATTEMPTS {
        let subdomain = if attempt == 0 {
            old.client
                .tunnel_subdomain
                .clone()
                .context("Missing Client subdomain")?
        } else {
            generate_candidate(&mut rand::thread_rng(), attempt - 1)
        };
        let claim = client::ClientTunnelConfig {
            owner_email: email.clone(),
            subdomain: subdomain.clone(),
            enabled: true,
        };
        match client::claim_client_tunnel(http, &next, claim).await {
            Ok(()) => {
                next.client.tunnel_subdomain = Some(subdomain);
                if !old.client_tunnel_stopped() {
                    next.client.tunnel_status = Some("claimed_remote".into());
                }
                return Ok(next);
            }
            Err(error)
                if error
                    .downcast_ref::<client::ClientTunnelClaimError>()
                    .is_some_and(|err| err.is_conflict()) =>
            {
                continue
            }
            Err(_) => bail!("Router failed to claim the Client address"),
        }
    }
    bail!("Router could not reserve a free Client address")
}

fn publish(
    dir: &Path,
    original: &[u8],
    save: impl FnOnce() -> anyhow::Result<()>,
) -> anyhow::Result<PathBuf> {
    let path = config_path(dir);
    ensure!(
        fs::read(&path)? == original,
        "Configuration changed during registration. Retry."
    );
    let backup = dir.join(format!(
        "server.before-owner-{}.json",
        super::generate_setup_id()
    ));
    storage::write_bytes_atomic(&backup, original)?;
    if let Err(error) = save() {
        // Directory sync can fail after the atomic rename has already succeeded.
        if fs::read(&path).as_deref().ok() != Some(original) {
            fs::rename(&backup, &path)
                .with_context(|| format!("Restore server.json from {}", backup.display()))?;
            storage::sync_directory(dir)?;
        }
        return Err(error);
    }
    Ok(backup)
}

#[cfg(test)]
#[path = "owner_email_tests.rs"]
mod tests;
