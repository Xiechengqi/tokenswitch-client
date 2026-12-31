use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;

use anyhow::Context;
use clap::{Parser, Subcommand};

#[derive(Debug, Clone, Parser)]
#[command(name = "tokenswitch-client")]
#[command(version = crate::build_info::VERSION_LINE, long_version = crate::build_info::LONG_VERSION)]
#[command(about = "Headless code-agent token server for Claude, Codex and Gemini")]
pub struct Cli {
    #[arg(
        long,
        env = "TOKENSWITCH_CLIENT_HOST",
        default_value = "127.0.0.1",
        global = true
    )]
    pub host: IpAddr,

    #[arg(
        long,
        env = "TOKENSWITCH_CLIENT_PORT",
        default_value_t = 15721,
        global = true
    )]
    pub port: u16,

    #[arg(long, env = "TOKENSWITCH_CLIENT_CONFIG_DIR", global = true)]
    pub config_dir: Option<PathBuf>,

    #[arg(long, env = "TOKENSWITCH_CLIENT_WEB_DIST_DIR", global = true)]
    pub web_dist_dir: Option<PathBuf>,

    #[arg(
        long,
        env = "TOKENSWITCH_CLIENT_LOG",
        default_value = "info",
        global = true
    )]
    pub log_level: String,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// Run the HTTP server.
    Serve,
    /// Inspect and validate local configuration without starting the server.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Run deployment and configuration diagnostics without starting tunnels.
    Doctor {
        /// Also check whether the configured host:port can be bound.
        #[arg(long)]
        check_port: bool,
        /// Validate embedded startup contracts and existing state only. This mode is read-only
        /// and is used to preflight a staged replacement before stopping the running server.
        #[arg(long)]
        startup_contracts_only: bool,
    },
    /// Move a downloaded backup into this data directory. Stop the Client first.
    Backup {
        #[command(subcommand)]
        command: BackupCommand,
    },
    /// Print binary version and build metadata.
    Version {
        /// Print build metadata as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Initialize server.json for first-time setup without starting HTTP.
    Init(InitArgs),
    /// Inspect the owner, or correct a typo on an empty Client before activation.
    OwnerEmail {
        /// Stop the Client first. Register a new installation with this email.
        #[arg(long, value_name = "EMAIL")]
        set: Option<String>,
    },
    /// Resume a stopped public connection and restart a shut-down Client.
    Resume {
        /// Queue connection recovery and clear the shutdown latch without starting a process.
        #[arg(long)]
        no_start: bool,
    },
    #[command(hide = true)]
    SelfUpdateHelper {
        #[arg(long)]
        spec: PathBuf,
    },
}

#[derive(Debug, Clone, Parser)]
pub struct InitArgs {
    /// Owner email for this server installation.
    #[arg(long)]
    pub owner_email: String,
    /// Router API base URL, for example https://sgptokenswitch.cc
    #[arg(long)]
    pub router_url: String,
    /// Client tunnel subdomain. Leave unset to auto-generate a memorable subdomain.
    #[arg(long)]
    pub client_subdomain: Option<String>,
    /// Use Router sign-in without a local password (default).
    #[arg(long)]
    pub no_password: bool,
    /// Emit stable key=value lines for the Linux installer, without credentials.
    #[arg(long, conflicts_with_all = ["dry_run","skip_router_claim","allow_offline"])]
    pub install_summary: bool,
    /// Validate input without writing server.json.
    #[arg(long)]
    pub dry_run: bool,
    /// Continue when Router is unreachable (skip client tunnel claim).
    #[arg(long, default_value_t = false)]
    pub allow_offline: bool,
    /// Write server.json but skip Router registration and client tunnel claim.
    #[arg(long)]
    pub skip_router_claim: bool,
    /// Fail when setup is already complete instead of exiting successfully.
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Clone, Subcommand)]
pub enum BackupCommand {
    /// Decrypt a .tsbackup file and restore it. The current data is backed up first.
    Import {
        file: PathBuf,
        /// Read the password from the first line of this file and do not ask anything.
        #[arg(long, value_name = "FILE")]
        password_file: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Subcommand)]
pub enum ConfigCommand {
    /// Print resolved config paths and bind address.
    Path,
    /// Print the installation email acknowledgement without opening stores.
    InstallationStatus,
    /// Print a redacted JSON summary of server configuration and stores.
    Print,
    /// Parse and validate local JSON stores.
    Validate,
    /// Verify a stopped Client's single failed Share stream opening. Preview
    /// rolls back settlement. Pass the resulting fingerprint to commit it.
    RepairShareUsage {
        /// Opaque request_ reference from the Client quota incident log.
        #[arg(long)]
        request_ref: String,
        #[arg(long, value_name = "PREVIEW_FINGERPRINT")]
        apply: Option<String>,
    },
    /// Preview or explicitly apply legacy Provider storage migrations.
    MigrateProviders {
        /// Apply the migration. Without this flag the command is read-only.
        #[arg(long)]
        apply: bool,
    },
    /// Preview, apply, roll back, or clean up the guarded Provider S1 -> S2 migration.
    MigrateProviderStore {
        /// Apply the migration after a successful preflight.
        #[arg(long, conflicts_with_all = ["rollback", "cleanup_snapshot"])]
        apply: bool,
        /// Restore the verified S1 snapshot created before cutover.
        #[arg(long, conflicts_with_all = ["apply", "cleanup_snapshot"])]
        rollback: bool,
        /// Explicitly delete a completed migration snapshot.
        #[arg(long, conflicts_with_all = ["apply", "rollback"])]
        cleanup_snapshot: bool,
    },
    /// Preview, apply, or export a rollback snapshot for the Server SQLite store.
    MigrateServerStore {
        /// Promote the verified SQLite shadow to the sole authority.
        #[arg(long, conflicts_with = "rollback_export")]
        apply: bool,
        /// Export the committed SQLite authority to a new legacy-format directory.
        #[arg(long, value_name = "DIRECTORY", conflicts_with = "apply")]
        rollback_export: Option<PathBuf>,
    },
}

impl Cli {
    pub fn parse_args() -> Self {
        Self::parse()
    }

    pub fn effective_command(&self) -> Command {
        self.command.clone().unwrap_or(Command::Serve)
    }

    pub fn bind_addr(&self) -> SocketAddr {
        SocketAddr::new(self.host, self.port)
    }

    pub fn resolved_config_dir(&self) -> anyhow::Result<PathBuf> {
        if let Some(path) = self.config_dir.clone() {
            return Ok(path);
        }

        if let Ok(value) = std::env::var("TOKENSWITCH_CLIENT_CONFIG_DIR") {
            return Ok(PathBuf::from(value));
        }

        let home = std::env::var_os("HOME").context("HOME is not set; pass --config-dir")?;
        Ok(PathBuf::from(home).join(".tokenswitch-client"))
    }

    pub fn resolved_web_dist_dir(&self) -> Option<PathBuf> {
        self.web_dist_dir.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};
    use std::path::PathBuf;

    use clap::Parser;

    use super::*;

    #[test]
    fn default_host_is_loopback() {
        let cli = Cli::try_parse_from(["tokenswitch-client"]).unwrap();
        assert_eq!(cli.host, IpAddr::V4(Ipv4Addr::LOCALHOST));
    }

    #[test]
    fn parses_legacy_startup_without_subcommand_as_serve() {
        let cli = Cli::try_parse_from([
            "tokenswitch-client",
            "--host",
            "127.0.0.1",
            "--port",
            "15722",
        ])
        .unwrap();

        assert_eq!(cli.host, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(cli.port, 15722);
        assert!(matches!(cli.effective_command(), Command::Serve));
    }

    #[test]
    fn parses_explicit_serve_with_global_options_after_subcommand() {
        let cli = Cli::try_parse_from([
            "tokenswitch-client",
            "serve",
            "--host",
            "127.0.0.1",
            "--config-dir",
            "/tmp/tokenswitch-client-test",
        ])
        .unwrap();

        assert!(matches!(cli.effective_command(), Command::Serve));
        assert_eq!(cli.host, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(
            cli.config_dir,
            Some(PathBuf::from("/tmp/tokenswitch-client-test"))
        );
    }

    #[test]
    fn backup_import_takes_a_file_and_never_a_password_argument() {
        let cli = Cli::try_parse_from([
            "tokenswitch-client",
            "backup",
            "import",
            "saved.tsbackup",
            "--password-file",
            "/run/secret",
        ])
        .unwrap();
        assert!(matches!(
            cli.effective_command(),
            Command::Backup {
                command: BackupCommand::Import { file, password_file },
            } if file == std::path::Path::new("saved.tsbackup")
                && password_file == Some(PathBuf::from("/run/secret"))
        ));
        assert!(Cli::try_parse_from([
            "tokenswitch-client",
            "backup",
            "import",
            "saved.tsbackup",
            "--password",
            "visible in ps",
        ])
        .is_err());
    }

    #[test]
    fn web_dist_dir_is_only_explicit_override() {
        let cli = Cli::try_parse_from(["tokenswitch-client"]).unwrap();
        assert_eq!(cli.resolved_web_dist_dir(), None);

        let cli = Cli::try_parse_from([
            "tokenswitch-client",
            "--web-dist-dir",
            "/tmp/tokenswitch-client-web",
        ])
        .unwrap();
        assert_eq!(
            cli.resolved_web_dist_dir(),
            Some(PathBuf::from("/tmp/tokenswitch-client-web"))
        );
    }

    #[test]
    fn parses_config_validate_subcommand() {
        let cli = Cli::try_parse_from(["tokenswitch-client", "config", "validate"]).unwrap();

        assert!(matches!(
            cli.effective_command(),
            Command::Config {
                command: ConfigCommand::Validate
            }
        ));
    }

    #[test]
    fn parses_provider_migration_preview_and_apply() {
        let preview =
            Cli::try_parse_from(["tokenswitch-client", "config", "migrate-providers"]).unwrap();
        assert!(matches!(
            preview.effective_command(),
            Command::Config {
                command: ConfigCommand::MigrateProviders { apply: false }
            }
        ));

        let apply = Cli::try_parse_from([
            "tokenswitch-client",
            "config",
            "migrate-providers",
            "--apply",
        ])
        .unwrap();
        assert!(matches!(
            apply.effective_command(),
            Command::Config {
                command: ConfigCommand::MigrateProviders { apply: true }
            }
        ));
    }

    #[test]
    fn parses_provider_store_migration_actions() {
        let preview =
            Cli::try_parse_from(["tokenswitch-client", "config", "migrate-provider-store"])
                .unwrap();
        assert!(matches!(
            preview.effective_command(),
            Command::Config {
                command: ConfigCommand::MigrateProviderStore {
                    apply: false,
                    rollback: false,
                    cleanup_snapshot: false,
                }
            }
        ));

        let rollback = Cli::try_parse_from([
            "tokenswitch-client",
            "config",
            "migrate-provider-store",
            "--rollback",
        ])
        .unwrap();
        assert!(matches!(
            rollback.effective_command(),
            Command::Config {
                command: ConfigCommand::MigrateProviderStore { rollback: true, .. }
            }
        ));
    }

    #[test]
    fn parses_server_store_migration_actions() {
        let preview =
            Cli::try_parse_from(["tokenswitch-client", "config", "migrate-server-store"]).unwrap();
        assert!(matches!(
            preview.effective_command(),
            Command::Config {
                command: ConfigCommand::MigrateServerStore {
                    apply: false,
                    rollback_export: None,
                }
            }
        ));

        let apply = Cli::try_parse_from([
            "tokenswitch-client",
            "config",
            "migrate-server-store",
            "--apply",
        ])
        .unwrap();
        assert!(matches!(
            apply.effective_command(),
            Command::Config {
                command: ConfigCommand::MigrateServerStore { apply: true, .. }
            }
        ));

        let export = Cli::try_parse_from([
            "tokenswitch-client",
            "config",
            "migrate-server-store",
            "--rollback-export",
            "/tmp/tokenswitch-client-legacy-export",
        ])
        .unwrap();
        assert!(matches!(
            export.effective_command(),
            Command::Config {
                command: ConfigCommand::MigrateServerStore {
                    rollback_export: Some(path),
                    ..
                }
            } if path == std::path::Path::new("/tmp/tokenswitch-client-legacy-export")
        ));

        assert!(Cli::try_parse_from([
            "tokenswitch-client",
            "config",
            "migrate-server-store",
            "--apply",
            "--rollback-export",
            "/tmp/tokenswitch-client-legacy-export",
        ])
        .is_err());
    }

    #[test]
    fn parses_version_subcommand() {
        let cli = Cli::try_parse_from(["tokenswitch-client", "version"]).unwrap();

        assert!(matches!(
            cli.effective_command(),
            Command::Version { json: false }
        ));
    }

    #[test]
    fn parses_read_only_startup_contract_preflight() {
        let cli = Cli::try_parse_from([
            "tokenswitch-client",
            "--config-dir",
            "/tmp/tokenswitch-client-preflight",
            "doctor",
            "--startup-contracts-only",
        ])
        .unwrap();

        assert!(matches!(
            cli.effective_command(),
            Command::Doctor {
                check_port: false,
                startup_contracts_only: true,
            }
        ));
    }

    #[test]
    fn parses_internal_self_update_helper_subcommand() {
        let cli = Cli::try_parse_from([
            "tokenswitch-client",
            "self-update-helper",
            "--spec",
            "/tmp/upgrade-helper.json",
        ])
        .unwrap();

        assert!(matches!(
            cli.effective_command(),
            Command::SelfUpdateHelper { spec }
                if spec.as_path() == std::path::Path::new("/tmp/upgrade-helper.json")
        ));
    }

    #[test]
    fn rejects_install_and_reset_passwords() {
        for option in ["--password", "--password-stdin"] {
            assert!(Cli::try_parse_from([
                "client",
                "init",
                "--owner-email",
                "test@example.com",
                "--router-url",
                "https://example.com",
                option
            ])
            .is_err());
        }
        assert!(Cli::try_parse_from(["client", "password", "reset", "--stdin"]).is_err());
    }

    #[test]
    fn parses_init_subcommand() {
        let cli = Cli::try_parse_from([
            "tokenswitch-client",
            "--config-dir",
            "/tmp/tokenswitch-client-init",
            "init",
            "--owner-email",
            "owner@example.com",
            "--router-url",
            "https://sgptokenswitch.cc",
            "--no-password",
        ])
        .unwrap();

        assert!(matches!(
            cli.effective_command(),
            Command::Init(args)
                if args.owner_email == "owner@example.com"
                && args.router_url == "https://sgptokenswitch.cc"
                && args.no_password
        ));
    }
}
