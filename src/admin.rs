use std::collections::BTreeMap;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::api::web::assets as web_assets;
use crate::api::web::coverage::ProviderCoverage;
use crate::cli::{BackupCommand, Cli, ConfigCommand};
use crate::clients::router::tunnel::{tunnels_path, TunnelRuntimeStatus};
use crate::domain::accounts::store::{accounts_path, AccountStore};
use crate::domain::providers::store::{providers_path, ProviderStore};
use crate::domain::settings::config::{config_path, RouterIdentity, ServerConfig};
use crate::domain::sharing::shares::{shares_path, ShareStore};
use crate::domain::usage::store::{usage_path, UsageStore};

pub fn run_config_command(cli: &Cli, command: ConfigCommand) -> anyhow::Result<()> {
    match command {
        ConfigCommand::Path => print_config_paths(cli),
        ConfigCommand::InstallationStatus => {
            let config = ServerConfig::load_or_default(&cli.resolved_config_dir()?)?;
            println!("{}", crate::setup::installation_mail_status(&config));
            Ok(())
        }
        ConfigCommand::Print => {
            println!("{}", config_print_json(cli)?);
            Ok(())
        }
        ConfigCommand::Validate => {
            let snapshot = validate_config_stores(cli)?;
            println!("{}", validation_report(&snapshot));
            Ok(())
        }
        ConfigCommand::RepairShareUsage { request_ref, apply } => {
            let dir = cli.resolved_config_dir()?;
            let _lock = crate::infra::storage::acquire_data_directory_lock(&dir)?;
            let result = crate::state::repair_share_usage(&dir, &request_ref, apply.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            Ok(())
        }
        ConfigCommand::MigrateProviders { apply } => migrate_providers(cli, apply),
        ConfigCommand::MigrateProviderStore {
            apply,
            rollback,
            cleanup_snapshot,
        } => migrate_provider_store(cli, apply, rollback, cleanup_snapshot),
        ConfigCommand::MigrateServerStore {
            apply,
            rollback_export,
        } => migrate_server_store(cli, apply, rollback_export),
    }
}

pub fn run_backup_command(cli: &Cli, command: BackupCommand) -> anyhow::Result<()> {
    let BackupCommand::Import {
        file,
        password_file,
    } = command;
    let config_dir = cli.resolved_config_dir()?;
    ensure_data_directory_owner(&config_dir)?;
    let _lock = crate::infra::storage::acquire_data_directory_lock(&config_dir)?;
    let asks = password_file.is_none();
    let password = match &password_file {
        Some(path) => {
            let content = zeroize::Zeroizing::new(
                fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?,
            );
            zeroize::Zeroizing::new(content.lines().next().unwrap_or_default().to_owned())
        }
        None => ask_password()?,
    };
    let confirm = |original: &crate::state::backup_transfer::OtherInstallation| {
        println!("This backup belongs to another installation.");
        println!(
            "This machine becomes {}, including its web address and Shares.",
            original.url.as_deref().unwrap_or("the original Client")
        );
        println!("Stop the original Client first. Two running copies disconnect each other.");
        Ok(!asks || ask("Is the original Client stopped? Type yes to continue: ")? == "yes")
    };
    println!("Checking the backup...");
    let result = import_backup(&config_dir, &file, &password, confirm)?;
    println!("Restored the backup of {}.", local_time(&result.restored));
    if let Some(before) = &result.pre_restore {
        println!(
            "The data that was here is kept in {}.",
            config_dir.join("backups").join(&before.id).display()
        );
    }
    println!("Start the Client the way you normally do.");
    let config = ServerConfig::load_or_default(&config_dir)?;
    if let Some(owner) = &config.owner.email {
        println!("Then open the original web address and sign in as {owner}.");
    }
    Ok(())
}

fn local_time(manifest: &crate::infra::backup::BackupManifest) -> String {
    chrono::DateTime::from_timestamp_millis(manifest.created_at_ms as i64)
        .unwrap_or_default()
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

/// The caller holds the data-directory lock. Unless this succeeds, neither the
/// data nor the list of backups has changed.
fn import_backup(
    config_dir: &Path,
    file: &Path,
    password: &str,
    confirm: impl FnOnce(&crate::state::backup_transfer::OtherInstallation) -> anyhow::Result<bool>,
) -> anyhow::Result<crate::infra::backup::BackupRestoreResult> {
    use crate::state::backup_transfer::{
        discard_restore_request, environment_key, import_file, other_installation, restore_offline,
    };
    anyhow::ensure!(
        !crate::self_update::uninstall::pending(config_dir),
        "this Client is being uninstalled"
    );
    crate::infra::backup::recover_interrupted_restore(config_dir)?;
    crate::infra::backup::archive::remove_abandoned_imports(config_dir)?;
    let mut input =
        fs::File::open(file).with_context(|| format!("open backup {}", file.display()))?;
    let total = input.metadata()?.len();
    let imported = import_file(
        config_dir,
        &mut input,
        total,
        password,
        environment_key()?.as_ref(),
    )?;
    let restored = (|| {
        let current = ServerConfig::load_or_default(config_dir)?;
        if let Some(original) = other_installation(&current, config_dir, &imported.id) {
            anyhow::ensure!(confirm(&original)?, "Cancelled. Nothing was changed.");
        }
        restore_offline(config_dir, &imported.id)
    })();
    match &restored {
        Ok(_) => discard_restore_request(config_dir),
        Err(_) => {
            let _ = crate::infra::backup::delete_backup(config_dir, &imported.id);
        }
    }
    restored
}

/// Files written by root would be unreadable for a Client that runs as
/// another user.
pub(crate) fn ensure_data_directory_owner(config_dir: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    if let Ok(metadata) = fs::metadata(config_dir) {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions and cannot fail.
        let current = unsafe { libc::geteuid() };
        anyhow::ensure!(
            metadata.uid() == current,
            "{} belongs to user id {}; run this command as that user, for example with `sudo -u '#{}'`",
            config_dir.display(),
            metadata.uid(),
            metadata.uid()
        );
    }
    Ok(())
}

fn terminal() -> anyhow::Result<fs::File> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .context("no terminal to ask for the password; use --password-file")
}

fn ask(prompt: &str) -> anyhow::Result<String> {
    use std::io::{BufRead, Write};
    let mut terminal = terminal()?;
    write!(terminal, "{prompt}")?;
    terminal.flush()?;
    let mut line = String::new();
    std::io::BufReader::new(terminal).read_line(&mut line)?;
    line.truncate(line.trim_end_matches(['\r', '\n']).len());
    Ok(line)
}

/// Ask without showing what is typed.
#[cfg(unix)]
fn ask_password() -> anyhow::Result<zeroize::Zeroizing<String>> {
    use std::os::fd::AsRawFd;
    let terminal = terminal()?;
    let fd = terminal.as_raw_fd();
    // SAFETY: `terminal` keeps the descriptor open for every call, and termios
    // is a plain C struct that tcgetattr fills in before it is read.
    let before = unsafe {
        let mut settings: libc::termios = std::mem::zeroed();
        anyhow::ensure!(
            libc::tcgetattr(fd, &mut settings) == 0,
            "cannot read the password from this terminal; use --password-file"
        );
        settings
    };
    let mut hidden = before;
    hidden.c_lflag &= !libc::ECHO;
    // SAFETY: as above.
    anyhow::ensure!(
        unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, &hidden) } == 0,
        "cannot hide the password on this terminal; use --password-file"
    );
    let password = ask("Password for this backup: ").map(zeroize::Zeroizing::new);
    // SAFETY: as above.
    unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, &before) };
    println!();
    password
}

#[cfg(not(unix))]
fn ask_password() -> anyhow::Result<zeroize::Zeroizing<String>> {
    anyhow::bail!("use --password-file")
}

fn migrate_server_store(
    cli: &Cli,
    apply: bool,
    rollback_export: Option<PathBuf>,
) -> anyhow::Result<()> {
    let result = migrate_server_store_result(cli, apply, rollback_export)?;
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

fn migrate_server_store_result(
    cli: &Cli,
    apply: bool,
    rollback_export: Option<PathBuf>,
) -> anyhow::Result<serde_json::Value> {
    let config_dir = cli.resolved_config_dir()?;
    let _data_directory_lock = crate::infra::storage::acquire_data_directory_lock(&config_dir)?;
    let marker_before = crate::repository::server_sqlite::read_marker(&config_dir)?;

    if let Some(destination) = rollback_export {
        let marker = marker_before
            .as_ref()
            .context("rollback export requires a committed Server SQLite authority")?;
        anyhow::ensure!(
            marker.authority == crate::repository::server_sqlite::AuthorityState::Committed,
            "rollback export requires a committed Server SQLite authority"
        );
        crate::repository::server_sqlite::validate_backup_pair(&config_dir)
            .context("validate committed Server SQLite authority before rollback export")?;
        let exported_files =
            crate::repository::server_sqlite::export_legacy(&config_dir, &destination)?;
        return Ok(serde_json::json!({
            "ok": true,
            "action": "rollback_export",
            "authority": "committed",
            "destination": destination,
            "exportedFiles": exported_files,
            "requiresServerStopped": true,
        }));
    }

    if !apply {
        let authority = marker_before
            .as_ref()
            .map(|marker| server_store_authority_label(marker.authority))
            .unwrap_or("legacy");
        if let Some(marker) = marker_before.as_ref() {
            if marker.authority == crate::repository::server_sqlite::AuthorityState::Committed {
                crate::repository::server_sqlite::validate_backup_pair(&config_dir)
                    .context("validate committed Server SQLite authority")?;
            } else {
                let stores = load_legacy_server_stores(&config_dir)?;
                crate::repository::server_sqlite::verify_shadow(
                    &config_dir,
                    crate::repository::server_sqlite::ShadowImportInput {
                        providers: &stores.providers,
                        accounts: &stores.accounts,
                        shares: &stores.shares,
                        usage: &stores.usage,
                    },
                )
                .context("validate Server SQLite shadow")?;
            }
        } else {
            let _ = load_legacy_server_stores(&config_dir)?;
        }
        return Ok(serde_json::json!({
            "ok": true,
            "action": "preflight",
            "authority": authority,
            "shadowPresent": marker_before.is_some(),
            "readyToApply": true,
            "changed": false,
            "requiresServerStopped": true,
        }));
    }

    let shadow_report = match marker_before.as_ref().map(|marker| marker.authority) {
        Some(crate::repository::server_sqlite::AuthorityState::Prepared)
        | Some(crate::repository::server_sqlite::AuthorityState::Committed) => None,
        _ => {
            let stores = load_legacy_server_stores(&config_dir)?;
            Some(crate::repository::server_sqlite::ensure_shadow(
                &config_dir,
                crate::repository::server_sqlite::ShadowImportInput {
                    providers: &stores.providers,
                    accounts: &stores.accounts,
                    shares: &stores.shares,
                    usage: &stores.usage,
                },
            )?)
        }
    };
    let marker = crate::repository::server_sqlite::activate_authority(&config_dir)?;
    Ok(serde_json::json!({
        "ok": true,
        "action": "apply",
        "authorityBefore": marker_before
            .as_ref()
            .map(|value| server_store_authority_label(value.authority))
            .unwrap_or("legacy"),
        "authorityAfter": server_store_authority_label(marker.authority),
        "changed": marker_before.as_ref().is_none_or(|value| {
            value.authority != crate::repository::server_sqlite::AuthorityState::Committed
        }),
        "sourceDigest": marker.source_digest,
        "legacyBackupDir": marker.legacy_backup_dir,
        "shadow": shadow_report.map(|report| serde_json::json!({
            "providers": report.provider_count,
            "accounts": report.account_count,
            "shares": report.share_count,
            "usage": report.usage_count,
            "sourceFiles": report.source_file_count,
            "credentialsVerified": report.credentials_verified,
        })),
    }))
}

struct LegacyServerStores {
    providers: ProviderStore,
    accounts: AccountStore,
    shares: ShareStore,
    usage: UsageStore,
}

fn load_legacy_server_stores(config_dir: &Path) -> anyhow::Result<LegacyServerStores> {
    let providers = ProviderStore::load_runtime_or_default(config_dir)?;
    let accounts = AccountStore::load_or_default(config_dir)?;
    let shares = ShareStore::load_or_default(config_dir)?;
    let usage = UsageStore::load_read_only(config_dir)?;
    if let Some(error) =
        crate::domain::sharing::subscription_identity::subscription_reference_graph_errors(
            &providers, &accounts, &shares,
        )
        .into_iter()
        .next()
    {
        anyhow::bail!("invalid subscription reference graph: {error}");
    }
    Ok(LegacyServerStores {
        providers,
        accounts,
        shares,
        usage,
    })
}

fn server_store_authority_label(
    authority: crate::repository::server_sqlite::AuthorityState,
) -> &'static str {
    match authority {
        crate::repository::server_sqlite::AuthorityState::ShadowVerified => "shadow_verified",
        crate::repository::server_sqlite::AuthorityState::Prepared => "prepared",
        crate::repository::server_sqlite::AuthorityState::Committed => "committed",
    }
}

fn migrate_provider_store(
    cli: &Cli,
    apply: bool,
    rollback: bool,
    cleanup_snapshot: bool,
) -> anyhow::Result<()> {
    let config_dir = cli.resolved_config_dir()?;
    if cleanup_snapshot {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "ok": true,
                "action": "cleanup_snapshot",
                "changed": crate::domain::providers::storage_migration::cleanup_snapshot(&config_dir)?,
            }))?
        );
        return Ok(());
    }
    let result = if rollback {
        serde_json::to_value(crate::domain::providers::storage_migration::rollback(
            &config_dir,
        )?)?
    } else if apply {
        serde_json::to_value(crate::domain::providers::storage_migration::apply(
            &config_dir,
        )?)?
    } else {
        serde_json::to_value(crate::domain::providers::storage_migration::preflight(
            &config_dir,
        )?)?
    };
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

fn migrate_providers(cli: &Cli, apply: bool) -> anyhow::Result<()> {
    let config_dir = cli.resolved_config_dir()?;
    let preview = crate::domain::providers::migrate::inspect_remove_universal_layer(&config_dir)?;
    if !apply {
        println!("{}", serde_json::to_string_pretty(&preview)?);
        return Ok(());
    }
    let _data_directory_lock = crate::infra::storage::acquire_data_directory_lock(&config_dir)?;
    let changed = crate::domain::providers::migrate::migrate_remove_universal_layer(&config_dir)?;
    println!(
        "{}",
        serde_json::json!({
            "ok": true,
            "applied": changed,
            "preview": preview,
        })
    );
    Ok(())
}

pub fn run_doctor(cli: &Cli, check_port: bool, startup_contracts_only: bool) -> anyhow::Result<()> {
    let report = doctor_report(cli, check_port, startup_contracts_only);
    println!("{}", report.format());
    report.into_result()
}

fn print_config_paths(cli: &Cli) -> anyhow::Result<()> {
    let config_dir = cli.resolved_config_dir()?;
    let web_dist_dir = cli.resolved_web_dist_dir();

    println!("configDir={}", config_dir.display());
    println!(
        "webDistDir={}",
        web_dist_dir
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "<embedded>".to_string())
    );
    println!("bindAddr={}", cli.bind_addr());
    Ok(())
}

pub(crate) fn config_print_json(cli: &Cli) -> anyhow::Result<String> {
    let snapshot = validate_config_stores(cli)?;
    let summary = ConfigPrintSummary::from(snapshot);
    serde_json::to_string_pretty(&summary).context("serialize redacted config summary")
}

pub(crate) fn validate_config_stores(cli: &Cli) -> anyhow::Result<ConfigSnapshot> {
    validate_config_stores_with_mode(cli, false)
}

fn validate_config_stores_with_mode(cli: &Cli, read_only: bool) -> anyhow::Result<ConfigSnapshot> {
    let config_dir = cli.resolved_config_dir()?;
    let web_dist_dir = cli.resolved_web_dist_dir();
    let config = ServerConfig::load_or_default(&config_dir)?;
    let committed = crate::repository::server_sqlite::is_committed(&config_dir)?;
    let mut providers = if committed {
        crate::repository::server_sqlite::read_providers(&config_dir)?
    } else {
        ProviderStore::load_or_default(&config_dir)?
    };
    if providers.storage_status().format == crate::domain::providers::store::ProviderStoreFormat::S1
    {
        providers.prepare_legacy_runtime_view();
    }
    let accounts = if committed {
        crate::repository::server_sqlite::read_accounts(&config_dir)?
    } else {
        AccountStore::load_or_default(&config_dir)?
    };
    providers.set_runtime_defaults(config.provider_runtime_defaults());
    providers.rebuild_runtime_index(&accounts)?;
    let shares = if committed {
        crate::repository::server_sqlite::read_shares(&config_dir)?
    } else {
        ShareStore::load_or_default(&config_dir)?
    };
    let usage_count = if read_only && committed {
        // The staged binary runs alongside the old process. The three core
        // readers above already checked authority and schema compatibility.
        None
    } else if committed {
        Some(crate::repository::server_sqlite::usage_record_count(
            &config_dir,
        )?)
    } else if read_only {
        if crate::domain::usage::store::usage_directory(&config_dir).exists() {
            UsageStore::validate_manifest(&config_dir)?;
        }
        None
    } else {
        Some(UsageStore::load_or_default(&config_dir)?.logs.len())
    };
    let data_path = |legacy| {
        if committed {
            crate::repository::server_sqlite::database_path(&config_dir)
        } else {
            legacy
        }
    };
    let tunnels = TunnelRuntimeStoreForCli::load_or_default(&config_dir)?;

    let stores = vec![
        store_summary("server", config_path(&config_dir), None)?,
        store_summary(
            "providers",
            data_path(providers_path(&config_dir)),
            Some(providers.providers.len()),
        )?,
        store_summary(
            "accounts",
            data_path(accounts_path(&config_dir)),
            Some(accounts.accounts.len()),
        )?,
        store_summary(
            "shares",
            data_path(shares_path(&config_dir)),
            Some(shares.shares.len()),
        )?,
        store_summary("usage", data_path(usage_path(&config_dir)), usage_count)?,
        store_summary(
            "tunnels",
            tunnels_path(&config_dir),
            Some(tunnels.statuses.len()),
        )?,
    ];

    Ok(ConfigSnapshot {
        config_dir,
        web_dist_dir,
        bind_addr: cli.bind_addr().to_string(),
        config,
        providers,
        shares,
        stores,
    })
}

fn validation_report(snapshot: &ConfigSnapshot) -> String {
    let mut lines = vec![
        format!("configDir={}", snapshot.config_dir.display()),
        format!(
            "webDistDir={}",
            snapshot
                .web_dist_dir
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "<embedded>".to_string())
        ),
        format!("bindAddr={}", snapshot.bind_addr),
    ];

    for store in &snapshot.stores {
        let state = if store.exists {
            "present"
        } else {
            "missing/default"
        };
        let items = store
            .items
            .map(|count| format!(", items={count}"))
            .unwrap_or_default();
        let bytes = store
            .bytes
            .map(|count| format!(", bytes={count}"))
            .unwrap_or_default();
        lines.push(format!(
            "[ok] {}: {}{}{} ({})",
            store.name, state, items, bytes, store.path
        ));
    }

    lines.push("configuration is valid".to_string());
    lines.join("\n")
}

fn doctor_report(cli: &Cli, check_port: bool, startup_contracts_only: bool) -> DoctorReport {
    let mut report = DoctorReport::default();

    check_embedded_startup_contracts(&mut report);

    let config_dir = match cli.resolved_config_dir() {
        Ok(path) => path,
        Err(error) => {
            report.fail("config-dir", error.to_string());
            return report;
        }
    };

    if !startup_contracts_only {
        check_config_dir(&mut report, &config_dir);
        check_web_dist_dir(&mut report, cli.resolved_web_dist_dir().as_deref());
    }

    match validate_config_stores_with_mode(cli, startup_contracts_only) {
        Ok(snapshot) => {
            report.ok(
                "stores",
                format!(
                    "startup store contracts checked under {}",
                    config_dir.display()
                ),
            );
            if !startup_contracts_only {
                check_setup(&mut report, &snapshot.config);
                check_share_provider_links(&mut report, &snapshot);
            }
        }
        Err(error) => {
            report.fail("stores", error.to_string());
        }
    }

    if check_port && !startup_contracts_only {
        check_bind_addr(&mut report, cli);
    }

    report
}

fn check_embedded_startup_contracts(report: &mut DoctorReport) {
    match crate::domain::providers::registry::validate_embedded_registry() {
        Ok(()) => report.ok("provider-registry", "embedded Provider registry is valid"),
        Err(error) => report.fail("provider-registry", error.to_string()),
    }
    match crate::domain::providers::web_session::validate_embedded_registry() {
        Ok(()) => report.ok(
            "web-session-registry",
            "embedded Web Session registry is valid",
        ),
        Err(error) => report.fail("web-session-registry", error.to_string()),
    }
    check_provider_coverage(report);
}

fn check_config_dir(report: &mut DoctorReport, config_dir: &Path) {
    match fs::metadata(config_dir) {
        Ok(metadata) if metadata.is_dir() => {
            if metadata.permissions().readonly() {
                report.fail(
                    "config-dir",
                    format!("{} exists but is read-only", config_dir.display()),
                );
            } else {
                report.ok("config-dir", format!("{} exists", config_dir.display()));
            }
        }
        Ok(_) => report.fail(
            "config-dir",
            format!("{} exists but is not a directory", config_dir.display()),
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => report.warn(
            "config-dir",
            format!(
                "{} does not exist yet; serve/setup will create it",
                config_dir.display()
            ),
        ),
        Err(error) => report.fail(
            "config-dir",
            format!("cannot inspect {}: {error}", config_dir.display()),
        ),
    }
}

fn check_web_dist_dir(report: &mut DoctorReport, web_dist_dir: Option<&Path>) {
    let Some(web_dist_dir) = web_dist_dir else {
        if web_assets::asset_count() == 0 {
            report.fail(
                "web-dist",
                "no embedded web assets were compiled into this binary".to_string(),
            );
            return;
        }
        report.ok(
            "web-dist",
            format!("using {} embedded web asset(s)", web_assets::asset_count()),
        );
        return;
    };

    match fs::metadata(web_dist_dir) {
        Ok(metadata) if metadata.is_dir() => {
            report.ok("web-dist", format!("{} exists", web_dist_dir.display()));
        }
        Ok(_) => report.fail(
            "web-dist",
            format!("{} exists but is not a directory", web_dist_dir.display()),
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => report.warn(
            "web-dist",
            format!("{} is missing; API still works", web_dist_dir.display()),
        ),
        Err(error) => report.fail(
            "web-dist",
            format!("cannot inspect {}: {error}", web_dist_dir.display()),
        ),
    }
}

fn check_provider_coverage(report: &mut DoctorReport) {
    match ProviderCoverage::load_embedded() {
        Ok(coverage) => report.ok(
            "provider-coverage",
            format!(
                "{} provider type coverage entries loaded",
                coverage.provider_types.len()
            ),
        ),
        Err(error) => report.fail("provider-coverage", error.to_string()),
    }
}

fn check_setup(report: &mut DoctorReport, config: &ServerConfig) {
    if config.is_setup_complete() {
        report.ok("setup", "setup is complete".to_string());
    } else {
        report.warn(
            "setup",
            "setup is incomplete; open the web UI, run POST /api/setup/bootstrap, or use `tokenswitch-client init`".to_string(),
        );
    }

    if config.router_api_base().is_some() {
        report.ok("router", "router API base is configured".to_string());
    } else {
        report.warn(
            "router",
            "router URL/API base is not configured".to_string(),
        );
    }

    if config
        .client
        .tunnel_subdomain
        .as_deref()
        .is_some_and(|value| !value.is_empty())
    {
        report.ok(
            "client-tunnel",
            "client tunnel subdomain is configured".to_string(),
        );
    } else {
        report.warn(
            "client-tunnel",
            "client tunnel subdomain is not configured".to_string(),
        );
    }
}

fn check_share_provider_links(report: &mut DoctorReport, snapshot: &ConfigSnapshot) {
    let missing = snapshot
        .shares
        .shares
        .iter()
        .flat_map(|share| {
            share
                .bindings
                .iter()
                .filter(|binding| {
                    !snapshot.providers.providers.iter().any(|provider| {
                        provider.app == binding.app && provider.provider.id == binding.provider_id
                    })
                })
                .map(|binding| {
                    format!(
                        "{}:{}:{}",
                        share.id,
                        app_label(binding.app),
                        binding.provider_id
                    )
                })
        })
        .collect::<Vec<_>>();

    if missing.is_empty() {
        report.ok(
            "share-provider-links",
            format!(
                "{} share(s) reference existing providers",
                snapshot.shares.shares.len()
            ),
        );
    } else {
        report.fail(
            "share-provider-links",
            format!("missing provider references: {}", missing.join(", ")),
        );
    }
}

fn app_label(app: crate::domain::providers::model::AppKind) -> &'static str {
    match app {
        crate::domain::providers::model::AppKind::Claude => "claude",
        crate::domain::providers::model::AppKind::Codex => "codex",
        crate::domain::providers::model::AppKind::Gemini => "gemini",
    }
}

fn check_bind_addr(report: &mut DoctorReport, cli: &Cli) {
    match TcpListener::bind(cli.bind_addr()) {
        Ok(listener) => {
            drop(listener);
            report.ok("bind-addr", format!("{} is available", cli.bind_addr()));
        }
        Err(error) => report.fail(
            "bind-addr",
            format!("{} is not bindable: {error}", cli.bind_addr()),
        ),
    }
}

fn store_summary(
    name: &'static str,
    path: PathBuf,
    items: Option<usize>,
) -> anyhow::Result<StoreSummary> {
    let metadata = match fs::metadata(&path) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            anyhow::bail!("inspect {} store {}: {error}", name, path.display());
        }
    };

    Ok(StoreSummary {
        name,
        path: path.display().to_string(),
        exists: metadata.is_some(),
        bytes: metadata.as_ref().map(|metadata| metadata.len()),
        items,
    })
}

#[derive(Debug)]
pub(crate) struct ConfigSnapshot {
    config_dir: PathBuf,
    web_dist_dir: Option<PathBuf>,
    bind_addr: String,
    config: ServerConfig,
    providers: ProviderStore,
    shares: ShareStore,
    stores: Vec<StoreSummary>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ConfigPrintSummary {
    config_dir: String,
    web_dist_dir: Option<String>,
    bind_addr: String,
    setup_complete: bool,
    server: RedactedServerConfigSummary,
    provider_store: crate::domain::providers::store::ProviderStoreStatus,
    stores: Vec<StoreSummary>,
}

impl From<ConfigSnapshot> for ConfigPrintSummary {
    fn from(snapshot: ConfigSnapshot) -> Self {
        let provider_store = snapshot.providers.storage_status();
        Self {
            config_dir: snapshot.config_dir.display().to_string(),
            web_dist_dir: snapshot.web_dist_dir.map(|path| path.display().to_string()),
            bind_addr: snapshot.bind_addr,
            setup_complete: snapshot.config.is_setup_complete(),
            server: RedactedServerConfigSummary::from(snapshot.config),
            provider_store,
            stores: snapshot.stores,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RedactedServerConfigSummary {
    auth: RedactedAuthSummary,
    owner: RedactedOwnerSummary,
    router: RedactedRouterSummary,
    client: RedactedClientSummary,
}

impl From<ServerConfig> for RedactedServerConfigSummary {
    fn from(config: ServerConfig) -> Self {
        Self {
            auth: RedactedAuthSummary {
                api_token_configured: config.auth.api_token_hash.is_some(),
            },
            owner: RedactedOwnerSummary {
                email: config.owner.email,
            },
            router: RedactedRouterSummary {
                url: config.router.url,
                api_base: config.router.api_base,
                domain: config.router.domain,
                region: config.router.region,
                ssh_host: config.router.ssh_host,
                ssh_user: config.router.ssh_user,
                custom: config.router.custom,
                identity: config
                    .router
                    .identity
                    .as_ref()
                    .map(RedactedRouterIdentitySummary::from),
                last_register_error: config.router.last_register_error,
                last_registered_at_ms: config.router.last_registered_at_ms,
            },
            client: RedactedClientSummary {
                tunnel_subdomain: config.client.tunnel_subdomain,
                tunnel_status: config.client.tunnel_status,
                last_heartbeat_ms: config.client.last_heartbeat_ms,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RedactedAuthSummary {
    api_token_configured: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RedactedOwnerSummary {
    email: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RedactedRouterSummary {
    url: Option<String>,
    api_base: Option<String>,
    domain: Option<String>,
    region: Option<String>,
    ssh_host: Option<String>,
    ssh_user: Option<String>,
    custom: bool,
    identity: Option<RedactedRouterIdentitySummary>,
    last_register_error: Option<String>,
    last_registered_at_ms: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RedactedRouterIdentitySummary {
    installation_id: String,
    public_key_configured: bool,
    private_key_configured: bool,
    control_secret_configured: bool,
}

impl From<&RouterIdentity> for RedactedRouterIdentitySummary {
    fn from(identity: &RouterIdentity) -> Self {
        Self {
            installation_id: identity.installation_id.clone(),
            public_key_configured: !identity.public_key.is_empty(),
            private_key_configured: !identity.private_key.is_empty(),
            control_secret_configured: identity
                .control_secret
                .as_deref()
                .is_some_and(|value| !value.is_empty()),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RedactedClientSummary {
    tunnel_subdomain: Option<String>,
    tunnel_status: Option<String>,
    last_heartbeat_ms: Option<u128>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct StoreSummary {
    name: &'static str,
    path: String,
    exists: bool,
    bytes: Option<u64>,
    items: Option<usize>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TunnelRuntimeStoreForCli {
    #[serde(default)]
    statuses: BTreeMap<String, TunnelRuntimeStatus>,
}

impl TunnelRuntimeStoreForCli {
    fn load_or_default(config_dir: &Path) -> anyhow::Result<Self> {
        let path = tunnels_path(config_dir);
        if !path.exists() {
            return Ok(Self::default());
        }

        let content = fs::read_to_string(&path)
            .with_context(|| format!("read tunnels {}", path.display()))?;
        serde_json::from_str(&content).with_context(|| format!("parse tunnels {}", path.display()))
    }
}

#[derive(Debug, Clone, Default)]
struct DoctorReport {
    checks: Vec<DoctorCheck>,
}

impl DoctorReport {
    fn ok(&mut self, name: impl Into<String>, message: impl Into<String>) {
        self.checks.push(DoctorCheck {
            level: DoctorLevel::Ok,
            name: name.into(),
            message: message.into(),
        });
    }

    fn warn(&mut self, name: impl Into<String>, message: impl Into<String>) {
        self.checks.push(DoctorCheck {
            level: DoctorLevel::Warn,
            name: name.into(),
            message: message.into(),
        });
    }

    fn fail(&mut self, name: impl Into<String>, message: impl Into<String>) {
        self.checks.push(DoctorCheck {
            level: DoctorLevel::Fail,
            name: name.into(),
            message: message.into(),
        });
    }

    fn format(&self) -> String {
        let mut lines = self
            .checks
            .iter()
            .map(|check| {
                format!(
                    "[{}] {}: {}",
                    check.level.as_str(),
                    check.name,
                    check.message
                )
            })
            .collect::<Vec<_>>();

        let failures = self
            .checks
            .iter()
            .filter(|check| check.level == DoctorLevel::Fail)
            .count();
        let warnings = self
            .checks
            .iter()
            .filter(|check| check.level == DoctorLevel::Warn)
            .count();

        lines.push(format!(
            "doctor summary: {} ok, {} warning(s), {} failure(s)",
            self.checks.len() - warnings - failures,
            warnings,
            failures
        ));
        lines.join("\n")
    }

    fn into_result(self) -> anyhow::Result<()> {
        // The self-updater records stderr only, so the reason must be in the error.
        let failures = self
            .checks
            .iter()
            .filter(|check| check.level == DoctorLevel::Fail)
            .map(|check| format!("{}: {}", check.name, check.message))
            .collect::<Vec<_>>();

        if !failures.is_empty() {
            anyhow::bail!(
                "doctor found {} failing check(s): {}",
                failures.len(),
                failures.join("; ")
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct DoctorCheck {
    level: DoctorLevel,
    name: String,
    message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DoctorLevel {
    Ok,
    Warn,
    Fail,
}

impl DoctorLevel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::net::{IpAddr, Ipv4Addr};
    use std::time::{SystemTime, UNIX_EPOCH};

    use serde_json::json;

    use super::*;

    #[test]
    fn config_print_redacts_secret_fields() {
        let config_dir = temp_config_dir("config-print-redacts");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_path(&config_dir),
            serde_json::to_vec_pretty(&json!({
                "auth": {
                    "passwordHash": crate::test_support::fixture_password_hash(),
                    "apiTokenHash": "secret-api-token-hash"
                },
                "owner": {
                    "email": "owner@example.com"
                },
                "router": {
                    "url": "https://router.example.com",
                    "identity": {
                        "installationId": "installation-1",
                        "publicKey": "public-key-value",
                        "privateKey": "secret-private-key",
                        "controlSecret": "secret-control"
                    }
                },
                "client": {
                    "tunnelSubdomain": "ownerabcde"
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let cli = test_cli(config_dir.clone());
        let output = config_print_json(&cli).unwrap();
        fs::remove_dir_all(config_dir).unwrap();

        assert!(!output.contains("$argon2"));
        assert!(!output.contains("secret-api-token-hash"));
        assert!(!output.contains("secret-private-key"));
        assert!(!output.contains("secret-control"));
        assert!(!output.contains("public-key-value"));
        assert!(!output.contains("passwordConfigured"));
        assert!(output.contains("\"privateKeyConfigured\": true"));
        assert!(output.contains("\"controlSecretConfigured\": true"));
    }

    fn backup_import_fixture(stopped: bool) -> (PathBuf, PathBuf) {
        use crate::infra::backup::archive::Export;
        use crate::infra::backup::create_backup;

        let source = temp_config_dir("backup-import-source");
        fs::create_dir_all(&source).unwrap();
        crate::infra::credentials::load_or_create_root_key(&source).unwrap();
        let mut config = ServerConfig::empty();
        config.owner.email = Some("owner@example.com".into());
        config.router.url = Some("https://router.example.com".into());
        config.router.identity = Some(RouterIdentity {
            installation_id: "installation-1".into(),
            public_key: "public-key-value".into(),
            private_key: "synthetic-private-key".into(),
            control_secret: None,
        });
        config.client.tunnel_subdomain = Some("ownerabcde".into());
        if stopped {
            config.client.tunnel_status = Some("stopped".into());
        }
        config.save(&source).unwrap();
        let names = ["accounts.key", "server.json"].map(str::to_owned);
        let targets = names.clone().map(|name| source.join(name));
        let backup = create_backup(&source, &targets, None, 3).unwrap();
        let prepared = Export::open(&source, &backup.id, &names, None, None).unwrap();
        let key = prepared.header.derive_key("synthetic password").unwrap();
        let mut export = prepared.start(&key);
        let mut bytes = Vec::new();
        while let Some(chunk) = export.next_chunk() {
            bytes.extend_from_slice(&chunk.unwrap());
        }
        let file = source.join("moved.tsbackup");
        fs::write(&file, bytes).unwrap();
        (source, file)
    }

    #[test]
    fn backup_import_preserves_local_stop_and_defaults_to_running_on_a_new_machine() {
        for stopped in [false, true] {
            let (source, file) = backup_import_fixture(!stopped);
            let target = temp_config_dir("backup-import-connection");
            let lock = crate::infra::storage::acquire_data_directory_lock(&target).unwrap();
            if stopped {
                let mut config = ServerConfig::empty();
                config.client.tunnel_status = Some("stopped".into());
                config.save(&target).unwrap();
            }
            import_backup(&target, &file, "synthetic password", |_| Ok(true)).unwrap();
            let restored = ServerConfig::load_or_default(&target).unwrap();
            assert_eq!(restored.client_tunnel_stopped(), stopped);
            assert_eq!(
                restored.client.tunnel_subdomain.as_deref(),
                Some("ownerabcde")
            );
            drop(lock);
            fs::remove_dir_all(source).unwrap();
            fs::remove_dir_all(target).unwrap();
        }
    }

    #[test]
    fn backup_import_waits_until_the_client_stops_and_then_moves_in() {
        use crate::infra::backup::{list_backups, BackupKind};

        let (source, file) = backup_import_fixture(false);
        let names = ["accounts.key", "server.json"];
        let target = temp_config_dir("backup-import-target");
        let import = |password: &str| {
            let password_file = source.join("password.txt");
            fs::write(&password_file, password).unwrap();
            run_backup_command(
                &test_cli(target.clone()),
                BackupCommand::Import {
                    file: file.clone(),
                    password_file: Some(password_file),
                },
            )
        };
        let running = crate::infra::storage::acquire_data_directory_lock(&target).unwrap();
        assert!(import("synthetic password\n").is_err());
        assert!(!target.join("backups").exists());
        drop(running);
        let error = import("another password\n").unwrap_err();
        assert!(!format!("{error:?}").contains("another password"));
        assert!(!target.join("server.json").exists());
        assert!(list_backups(&target).unwrap().is_empty());

        import("synthetic password\n").unwrap();
        for name in names {
            assert_eq!(
                fs::read(target.join(name)).unwrap(),
                fs::read(source.join(name)).unwrap(),
                "{name}"
            );
        }
        let backups = list_backups(&target).unwrap();
        assert_eq!(backups.len(), 1);
        assert_eq!(backups[0].kind(), BackupKind::Import);
        fs::remove_dir_all(source).unwrap();
        fs::remove_dir_all(target).unwrap();
    }

    #[test]
    fn validate_config_stores_rejects_malformed_json() {
        let config_dir = temp_config_dir("config-validate-malformed");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(providers_path(&config_dir), "{not json").unwrap();

        let cli = test_cli(config_dir.clone());
        let error = validate_config_stores(&cli).unwrap_err().to_string();
        fs::remove_dir_all(config_dir).unwrap();

        assert!(error.contains("parse providers"));
    }

    #[test]
    fn server_store_cli_preflights_applies_idempotently_and_exports_legacy() {
        let config_dir = temp_config_dir("server-store-migration");
        let export_dir = config_dir.with_extension("legacy-export");
        let cli = test_cli(config_dir.clone());

        let preview = migrate_server_store_result(&cli, false, None).unwrap();
        assert_eq!(preview["authority"], "legacy");
        assert_eq!(preview["changed"], false);
        assert!(!crate::repository::server_sqlite::database_path(&config_dir).exists());
        assert!(!crate::repository::server_sqlite::marker_path(&config_dir).exists());

        let applied = migrate_server_store_result(&cli, true, None).unwrap();
        assert_eq!(applied["authorityAfter"], "committed");
        assert_eq!(applied["changed"], true);
        assert!(crate::repository::server_sqlite::is_committed(&config_dir).unwrap());

        let repeated = migrate_server_store_result(&cli, true, None).unwrap();
        assert_eq!(repeated["authorityAfter"], "committed");
        assert_eq!(repeated["changed"], false);

        let exported = migrate_server_store_result(&cli, false, Some(export_dir.clone())).unwrap();
        assert_eq!(exported["action"], "rollback_export");
        assert_eq!(exported["authority"], "committed");
        assert!(export_dir.is_dir());
        UsageStore::load_read_only(&export_dir).unwrap();

        crate::repository::server_sqlite::remove_migrated_test_dir(&config_dir).unwrap();
        fs::remove_dir_all(export_dir).unwrap();
    }

    #[test]
    fn doctor_warns_for_fresh_config_without_failing() {
        let config_dir = temp_config_dir("doctor-fresh");
        let cli = test_cli(config_dir.clone());

        let report = doctor_report(&cli, false, false);

        assert!(report
            .checks
            .iter()
            .any(|check| check.level == DoctorLevel::Warn && check.name == "config-dir"));
        assert!(report
            .checks
            .iter()
            .all(|check| check.level != DoctorLevel::Fail));
        let _ = fs::remove_dir_all(config_dir);
    }

    #[test]
    fn startup_contract_doctor_does_not_create_a_fresh_config_directory() {
        let config_dir = temp_config_dir("doctor-startup-contract-read-only");
        let cli = test_cli(config_dir.clone());

        let report = doctor_report(&cli, true, true);

        assert!(report
            .checks
            .iter()
            .all(|check| check.level != DoctorLevel::Fail));
        assert!(report
            .checks
            .iter()
            .any(|check| check.name == "provider-registry"));
        assert!(report
            .checks
            .iter()
            .any(|check| check.name == "web-session-registry"));
        assert!(report.checks.iter().any(|check| check.name == "stores"));
        assert!(
            !config_dir.exists(),
            "startup contract preflight must not create config or Usage state"
        );
    }

    #[test]
    fn startup_contract_doctor_accepts_a_store_the_staged_binary_will_migrate() {
        use crate::repository::server_sqlite;

        for version in [12_i64, 13] {
            let config_dir = temp_config_dir(&format!("doctor-schema-{version}"));
            let cli = test_cli(config_dir.clone());
            migrate_server_store_result(&cli, true, None).unwrap();
            server_sqlite::downgrade_committed_for_test(&config_dir, version);
            let runtime = server_sqlite::RuntimeWal::default();
            runtime.retain(&config_dir);
            assert!(server_sqlite::counters::pending(&config_dir)
                .unwrap()
                .is_empty());
            let marker = fs::read(server_sqlite::marker_path(&config_dir)).unwrap();
            let database = fs::read(server_sqlite::database_path(&config_dir)).unwrap();

            doctor_report(&cli, false, true).into_result().unwrap();

            // Preflight runs beside the old Server and must leave its store alone.
            assert_eq!(
                fs::read(server_sqlite::marker_path(&config_dir)).unwrap(),
                marker
            );
            assert_eq!(
                fs::read(server_sqlite::database_path(&config_dir)).unwrap(),
                database
            );

            assert!(runtime.release());
            server_sqlite::upgrade_schema(&config_dir).unwrap();
            doctor_report(&cli, false, true).into_result().unwrap();
            server_sqlite::remove_migrated_test_dir(&config_dir).unwrap();
        }
    }

    #[test]
    fn startup_contract_doctor_names_an_unsupported_newer_store() {
        use crate::repository::server_sqlite;

        let config_dir = temp_config_dir("doctor-schema-newer");
        let cli = test_cli(config_dir.clone());
        migrate_server_store_result(&cli, true, None).unwrap();
        let connection =
            rusqlite::Connection::open(server_sqlite::database_path(&config_dir)).unwrap();
        connection
            .pragma_update(None, "user_version", 9_999)
            .unwrap();
        drop(connection);

        let error = doctor_report(&cli, false, true)
            .into_result()
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("stores: SQLite reader schema version 9999 is unsupported"),
            "{error}"
        );
        server_sqlite::remove_migrated_test_dir(&config_dir).unwrap();
    }

    fn test_cli(config_dir: PathBuf) -> Cli {
        Cli {
            host: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 0,
            config_dir: Some(config_dir),
            web_dist_dir: None,
            log_level: "warn".to_string(),
            command: None,
        }
    }

    fn temp_config_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("tokenswitch-client-{name}-{nanos}"))
    }
}
