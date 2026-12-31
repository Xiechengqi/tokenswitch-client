//! Remote shutdown requested from the Router.
//!
//! A shutdown is meant to keep the Client down until someone on the machine
//! runs `tokenswitch-client resume`. The service manager is told to stop and
//! not start the unit at boot, but supervisors differ (Docker restart
//! policies, OpenRC respawn, ad-hoc scripts). The latch file is the guarantee:
//! a process that finds it exits before opening the listener or the tunnel.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::self_update::restart::{
    detect_restart_target, process_is_active, signal_process, write_json_atomic, RestartStrategy,
};
use crate::self_update::version::{is_containerized, run_command_with_timeout, SelfUpdateError};

pub const SHUTDOWN_LATCH_FILENAME: &str = "shutdown-latch.json";
/// Environment that shapes how the server binds and where it keeps data. It is
/// recorded so `resume` can start a standalone process the same way.
const SERVER_ENV_KEYS: [&str; 13] = [
    "TOKENSWITCH_MEMORY_LIMIT_MB",
    "TOKENSWITCH_MAX_WORKERS",
    "TOKENSWITCH_MAX_INFLIGHT",
    "TOKENSWITCH_PROCESS_MEMORY_BUDGET_MB",
    "TOKENSWITCH_REQUEST_MEMORY_BUDGET_MB",
    "TOKENSWITCH_REQUEST_BODY_LIMIT_MB",
    "TOKENSWITCH_MEDIA_REQUEST_BODY_LIMIT_MB",
    "TOKENSWITCH_IMAGE_REQUEST_BODY_LIMIT_MB",
    "TOKENSWITCH_CLIENT_HOST",
    "TOKENSWITCH_CLIENT_PORT",
    "TOKENSWITCH_CLIENT_CONFIG_DIR",
    "TOKENSWITCH_CLIENT_WEB_DIST_DIR",
    "TOKENSWITCH_CLIENT_LOG",
];
/// Data directories used by the shipped systemd unit and Docker image. `resume`
/// also looks there, because an operator shell rarely has the service's env.
const WELL_KNOWN_CONFIG_DIRS: [&str; 2] =
    ["/var/lib/tokenswitch-client", "/data/tokenswitch-client"];
const SERVICE_COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
const PARKED_EXIT_TIMEOUT: Duration = Duration::from_secs(15);
pub const MAX_REASON_CHARS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownStrategy {
    Systemd,
    OpenRc,
    Standalone,
    Container,
}

impl ShutdownStrategy {
    pub fn label(self) -> &'static str {
        match self {
            Self::Systemd => "systemd",
            Self::OpenRc => "openrc",
            Self::Standalone => "standalone",
            Self::Container => "container",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownActorRole {
    ClientOwner,
    RouterOwner,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShutdownLatch {
    pub request_id: String,
    pub actor_role: ShutdownActorRole,
    pub actor_email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub requested_at: String,
    pub strategy: ShutdownStrategy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_unit: Option<String>,
    #[serde(default)]
    pub server_args: Vec<String>,
    #[serde(default)]
    pub server_env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parked_pid: Option<u32>,
}

/// What a start finds in the config directory.
#[derive(Debug)]
pub enum LatchState {
    Absent,
    Present(ShutdownLatch),
    /// The file exists but cannot be read. It still holds the Client down:
    /// a shutdown that was asked for must not turn into a running service.
    Unreadable(String),
}

pub fn latch_path(config_dir: &Path) -> PathBuf {
    config_dir.join(SHUTDOWN_LATCH_FILENAME)
}

pub fn read_latch(config_dir: &Path) -> LatchState {
    let path = latch_path(config_dir);
    match std::fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(latch) => LatchState::Present(latch),
            Err(error) => LatchState::Unreadable(format!("parse {}: {error}", path.display())),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => LatchState::Absent,
        Err(error) => LatchState::Unreadable(format!("read {}: {error}", path.display())),
    }
}

pub fn detect_shutdown_target() -> (ShutdownStrategy, Option<String>) {
    if is_containerized() {
        return (ShutdownStrategy::Container, None);
    }
    match detect_restart_target() {
        (RestartStrategy::Systemd, Some(unit))
            if super::restart::service_main_pid(&unit) == Some(std::process::id()) =>
        {
            (ShutdownStrategy::Systemd, Some(unit))
        }
        (RestartStrategy::OpenRc, unit)
            if std::fs::read_to_string("/run/tokenswitch-client.pid")
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
                == Some(std::process::id()) =>
        {
            (ShutdownStrategy::OpenRc, unit)
        }
        _ => (ShutdownStrategy::Standalone, None),
    }
}

/// A Router request ID: short, printable and safe to log.
pub fn valid_request_id(value: &str) -> bool {
    (8..=64).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

pub struct ShutdownRequest {
    pub request_id: String,
    pub actor_role: ShutdownActorRole,
    pub actor_email: String,
    pub reason: Option<String>,
}

/// Write the latch. It must be on disk before anything is stopped, so a
/// supervisor that restarts the process right away already finds it.
pub fn write_latch(
    config_dir: &Path,
    request: ShutdownRequest,
) -> Result<ShutdownLatch, SelfUpdateError> {
    let (strategy, service_unit) = detect_shutdown_target();
    let latch = ShutdownLatch {
        request_id: request.request_id,
        actor_role: request.actor_role,
        actor_email: request.actor_email,
        reason: request.reason,
        requested_at: chrono::Utc::now().to_rfc3339(),
        strategy,
        service_unit,
        server_args: std::env::args().skip(1).collect(),
        server_env: SERVER_ENV_KEYS
            .iter()
            .filter_map(|key| {
                std::env::var(key)
                    .ok()
                    .map(|value| ((*key).to_owned(), value))
            })
            .collect(),
        parked_pid: None,
    };
    write_json_atomic(&latch_path(config_dir), &latch)?;
    Ok(latch)
}

/// Ask the service manager to stop the unit and leave it out of boot.
/// Returns true when the manager accepted the stop and will deliver SIGTERM;
/// otherwise the caller stops the process itself.
pub fn stop_service(latch: &ShutdownLatch) -> bool {
    match (latch.strategy, latch.service_unit.as_deref()) {
        (ShutdownStrategy::Systemd, Some(unit)) => {
            if let Err(error) = service_command("systemctl", &["disable", unit]) {
                tracing::warn!(%error, unit, "could not disable the service; the shutdown latch still keeps it down");
            }
            match service_command("systemctl", &["--no-block", "stop", unit]) {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!(%error, unit, "systemd refused the stop; exiting directly");
                    false
                }
            }
        }
        (ShutdownStrategy::OpenRc, Some(service)) => {
            // `rc-service stop` would run inside this service's own process
            // group and can be torn down with it, so OpenRC only loses the
            // boot entry and the process exits by itself.
            if let Err(error) = service_command("rc-update", &["del", service, "default"]) {
                tracing::warn!(%error, service, "could not remove the service from the default runlevel");
            }
            false
        }
        _ => false,
    }
}

/// Keep the old parked PID field readable for resumes across upgrades. New
/// processes exit even when an external supervisor repeatedly starts them.
pub fn stay_stopped(state: LatchState) {
    match state {
        LatchState::Present(_) => {
            tracing::warn!("Client is stopped. Run tokenswitch-client resume on this host")
        }
        LatchState::Unreadable(error) => {
            tracing::error!(%error,"Unreadable stop marker. Check the installation before resuming")
        }
        LatchState::Absent => {}
    }
}

/// Disable automatic startup without signalling the process during deletion.
pub fn disable_startup() {
    let result = match detect_shutdown_target() {
        (ShutdownStrategy::Systemd, Some(unit)) => {
            service_command("systemctl", &["disable", &unit])
        }
        (ShutdownStrategy::OpenRc, Some(unit)) => {
            service_command("rc-update", &["del", &unit, "default"])
        }
        _ => return,
    };
    if let Err(error) = result {
        tracing::warn!(%error,"Could not disable service. Uninstall marker will prevent startup");
    }
}

/// Uninstall: delete the service definition this process runs under. The
/// process is already exiting, so nothing is stopped. `Ok(false)` means the
/// host must keep the stop marker (a container restarts the same image).
pub fn remove_service() -> anyhow::Result<bool> {
    match detect_shutdown_target() {
        (ShutdownStrategy::Systemd, Some(unit)) => remove_systemd_unit(&unit).map(|()| true),
        (ShutdownStrategy::OpenRc, Some(service)) => remove_openrc_service(&service).map(|()| true),
        (ShutdownStrategy::Container, _) => Ok(false),
        _ => Ok(true),
    }
}

fn remove_systemd_unit(unit: &str) -> anyhow::Result<()> {
    if let Err(error) = service_command("systemctl", &["disable", unit]) {
        tracing::warn!(%error, unit, "could not disable the service before removing it");
    }
    let mut command = Command::new("systemctl");
    command
        .args(["show", "--property=FragmentPath", "--value", unit])
        .stdin(Stdio::null());
    let output = run_command_with_timeout(command, SERVICE_COMMAND_TIMEOUT)?;
    let fragment = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    // Only a unit file named after this unit in a standard unit directory.
    anyhow::ensure!(
        fragment.file_name().and_then(|name| name.to_str()) == Some(unit)
            && [
                "/etc/systemd/system",
                "/lib/systemd/system",
                "/usr/lib/systemd/system"
            ]
            .iter()
            .any(|dir| fragment.parent() == Some(Path::new(dir))),
        "unexpected unit file {}",
        fragment.display()
    );
    remove_path(&fragment)?;
    remove_path(&Path::new("/etc/systemd/system").join(format!("{unit}.d")))?;
    service_command("systemctl", &["daemon-reload"])
}

fn remove_openrc_service(service: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !service.is_empty() && !service.contains('/') && !service.starts_with('.'),
        "unexpected OpenRC service name"
    );
    if let Ok(levels) = std::fs::read_dir("/etc/runlevels") {
        for level in levels.flatten() {
            remove_path(&level.path().join(service))?;
        }
    }
    remove_path(&Path::new("/etc/init.d").join(service))?;
    remove_path(&Path::new("/etc/conf.d").join(service))?;
    remove_path(Path::new("/run/tokenswitch-client.pid"))
}

/// Remove a file, link or directory; a missing path is already removed.
pub(crate) fn remove_path(path: &Path) -> anyhow::Result<()> {
    let result = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => Err(error),
    };
    result.with_context(|| format!("remove {}", path.display()))
}

pub(crate) const RESUME_FILE: &str = "public-connection-resume.json";

pub(crate) fn resume_path(dir: &Path) -> PathBuf {
    dir.join(RESUME_FILE)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConnectionResume {
    pub stop_id: String,
}

/// Never write the server's configuration from the CLI. The live process (or
/// the next start) checks this request against its own current stop.
pub fn run_resume(config_dir: &Path, explicit_dir: bool, no_start: bool) -> anyhow::Result<()> {
    resume_from_dirs(&candidate_dirs(config_dir, explicit_dir), no_start)
}

pub(crate) fn candidate_dirs(config_dir: &Path, explicit_dir: bool) -> Vec<PathBuf> {
    let mut searched = vec![config_dir.to_path_buf()];
    if !explicit_dir {
        for dir in WELL_KNOWN_CONFIG_DIRS {
            let dir = PathBuf::from(dir);
            if !searched.contains(&dir) {
                searched.push(dir);
            }
        }
    }
    searched
}

struct ResumeCandidate {
    latch: Option<ShutdownLatch>,
    connection: Option<ConnectionResume>,
}

fn read_resume_candidate(dir: &Path) -> anyhow::Result<Option<ResumeCandidate>> {
    use crate::domain::settings::config::{config_path, ServerConfig};

    let latch = match read_latch(dir) {
        LatchState::Absent => None,
        LatchState::Present(latch) => Some(latch),
        LatchState::Unreadable(error) => anyhow::bail!(error),
    };
    let path = config_path(dir);
    if !path
        .try_exists()
        .with_context(|| format!("check {}", path.display()))?
        && latch.is_none()
    {
        return Ok(None);
    }
    let config = ServerConfig::load_or_default(dir)?;
    let runtime = crate::clients::router::tunnel::stored_client_tunnel_status(dir)?;
    let connection = config
        .client_stop_id(runtime.as_deref())
        .map(|stop_id| ConnectionResume {
            stop_id: stop_id.to_owned(),
        });
    Ok(Some(ResumeCandidate { latch, connection }))
}

fn resume_from_dirs(searched: &[PathBuf], no_start: bool) -> anyhow::Result<()> {
    let mut running = Vec::new();
    let mut errors = Vec::new();
    for dir in searched {
        let candidate = match read_resume_candidate(dir) {
            Ok(Some(candidate)) => candidate,
            Ok(None) => continue,
            Err(error) => {
                errors.push(format!("Could not inspect {}: {error:#}", dir.display()));
                continue;
            }
        };
        if candidate.connection.is_none() && candidate.latch.is_none() {
            running.push(dir.display().to_string());
            continue;
        }
        if let Some(request) = candidate.connection {
            crate::admin::ensure_data_directory_owner(dir)?;
            crate::infra::storage::write_json_pretty(&resume_path(dir), &request).with_context(
                || format!("queue public connection recovery in {}", dir.display()),
            )?;
            println!("Requested public connection recovery in {}. A running Client will pick it up within seconds, otherwise on its next start.", dir.display());
            println!("Check the Client address and connection status on the local sign-in page.");
        }
        if let Some(latch) = candidate.latch {
            return resume_shutdown(dir, latch, no_start);
        }
        return Ok(());
    }

    if !running.is_empty() {
        for error in errors {
            eprintln!("Warning: {error}");
        }
        println!(
            "Nothing to resume in {}. No shutdown latch or stopped public connection found.",
            running.join(", ")
        );
        return Ok(());
    }
    if !errors.is_empty() {
        anyhow::bail!("{}", errors.join("\n"));
    }
    let places = searched
        .iter()
        .map(|dir| dir.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    anyhow::bail!(
        "No Client data found in {places}. Pass --config-dir <DIR> with the Client data directory."
    )
}

fn resume_shutdown(dir: &Path, latch: ShutdownLatch, no_start: bool) -> anyhow::Result<()> {
    let path = latch_path(dir);
    std::fs::remove_file(&path)
        .map_err(|error| anyhow::anyhow!("remove {}: {error}", path.display()))?;
    println!("Cleared shutdown latch {}", path.display());
    if no_start {
        println!("--no-start given: start the Client yourself when ready.");
        return Ok(());
    }
    let parked = latch
        .parked_pid
        .filter(|pid| process_is_active(&PathBuf::from(format!("/proc/{pid}"))));
    match (latch.strategy, latch.service_unit.as_deref()) {
        (ShutdownStrategy::Systemd, Some(unit)) => {
            if let Err(error) = service_command("systemctl", &["enable", unit]) {
                println!("warning: could not re-enable {unit} at boot: {error}");
            }
            // restart, not start: a parked process may still hold the unit.
            service_command("systemctl", &["restart", unit])?;
            println!("Started {unit}.");
        }
        (ShutdownStrategy::OpenRc, Some(service)) => {
            if let Err(error) = service_command("rc-update", &["add", service, "default"]) {
                println!("warning: could not add {service} back to the default runlevel: {error}");
            }
            service_command("rc-service", &[service, "restart"])?;
            println!("Started {service}.");
        }
        (ShutdownStrategy::Container, _) => match parked {
            Some(pid) => {
                stop_parked(pid)?;
                println!("Stopped the parked process. The container restarts it under its restart policy; otherwise run `docker start` on the container.");
            }
            None => println!("Start the container again, for example with `docker start`."),
        },
        _ => match parked {
            // Something relaunched the process after the shutdown, so the same
            // supervisor starts it again once the parked copy exits.
            Some(pid) => {
                stop_parked(pid)?;
                println!("Stopped the parked process {pid}; whatever relaunched it starts the Client again. If nothing does, start it the way you normally do.");
            }
            None => {
                let pid = spawn_standalone(dir, &latch)?;
                println!(
                    "Started tokenswitch-client (pid {pid}). Logs: {}",
                    crate::logging::process_log_path(dir).display()
                );
            }
        },
    }
    Ok(())
}

fn stop_parked(pid: u32) -> anyhow::Result<()> {
    signal_process(pid, libc::SIGTERM)?;
    let proc_dir = PathBuf::from(format!("/proc/{pid}"));
    let deadline = std::time::Instant::now() + PARKED_EXIT_TIMEOUT;
    while process_is_active(&proc_dir) {
        if std::time::Instant::now() >= deadline {
            anyhow::bail!(
                "parked process {pid} did not exit within {}s",
                PARKED_EXIT_TIMEOUT.as_secs()
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn spawn_standalone(config_dir: &Path, latch: &ShutdownLatch) -> anyhow::Result<u32> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe()?;
    crate::logging::ensure_log_dir(config_dir)?;
    let log = crate::logging::open_log_append(&crate::logging::process_log_path(config_dir))?;
    let err_log = log.try_clone()?;
    let mut command = Command::new(exe);
    command
        .args(&latch.server_args)
        .envs(&latch.server_env)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(err_log))
        // Its own process group: the server outlives this shell.
        .process_group(0);
    if !latch
        .server_env
        .contains_key("TOKENSWITCH_CLIENT_CONFIG_DIR")
        && !latch
            .server_args
            .iter()
            .any(|arg| arg.starts_with("--config-dir"))
    {
        command.env("TOKENSWITCH_CLIENT_CONFIG_DIR", config_dir);
    }
    Ok(command.spawn()?.id())
}

fn service_command(program: &str, args: &[&str]) -> anyhow::Result<()> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null());
    let output = run_command_with_timeout(command, SERVICE_COMMAND_TIMEOUT)?;
    if output.status.success() {
        return Ok(());
    }
    anyhow::bail!(
        "{program} {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr).trim()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "tokenswitch-client-shutdown-{}",
                rand::random::<u64>()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn request() -> ShutdownRequest {
        ShutdownRequest {
            request_id: "req_0123456789".into(),
            actor_role: ShutdownActorRole::RouterOwner,
            actor_email: "ops@example.com".into(),
            reason: Some("abuse report".into()),
        }
    }

    #[test]
    fn latch_round_trips_and_holds_the_client_down() {
        let dir = TempDir::new();
        assert!(matches!(read_latch(dir.path()), LatchState::Absent));
        let written = write_latch(dir.path(), request()).unwrap();
        match read_latch(dir.path()) {
            LatchState::Present(latch) => {
                assert_eq!(latch.request_id, written.request_id);
                assert_eq!(latch.actor_role, ShutdownActorRole::RouterOwner);
                assert_eq!(latch.reason.as_deref(), Some("abuse report"));
            }
            other => panic!("expected a latch, got {other:?}"),
        }
    }

    #[test]
    fn unreadable_latch_still_parks() {
        let dir = TempDir::new();
        std::fs::write(latch_path(dir.path()), b"{not json").unwrap();
        assert!(matches!(read_latch(dir.path()), LatchState::Unreadable(_)));
    }

    #[test]
    fn resume_without_start_clears_the_latch() {
        let dir = TempDir::new();
        write_latch(dir.path(), request()).unwrap();
        run_resume(dir.path(), true, true).unwrap();
        assert!(matches!(read_latch(dir.path()), LatchState::Absent));
    }

    #[test]
    fn resume_searches_past_running_and_unreadable_installations() {
        use crate::domain::settings::config::{config_path, ServerConfig};
        let first = TempDir::new();
        let service = TempDir::new();
        let dirs = [first.path().to_owned(), service.path().to_owned()];
        let mut config = ServerConfig::empty();
        config.save(first.path()).unwrap();

        write_latch(service.path(), request()).unwrap();
        resume_from_dirs(&dirs, true).unwrap();
        assert!(matches!(read_latch(service.path()), LatchState::Absent));

        config.client.tunnel_status = Some("stopped".into());
        config.save(service.path()).unwrap();
        resume_from_dirs(&dirs, true).unwrap();
        assert!(resume_path(service.path()).is_file());
        assert!(!resume_path(first.path()).exists());

        std::fs::remove_file(resume_path(service.path())).unwrap();
        std::fs::write(config_path(first.path()), b"not json").unwrap();
        resume_from_dirs(&dirs, true).unwrap();
        assert!(resume_path(service.path()).is_file());
        let error = resume_from_dirs(&dirs[..1], true).unwrap_err();
        assert!(error.to_string().contains("server.json"));

        ServerConfig::empty().save(service.path()).unwrap();
        resume_from_dirs(&dirs, true).unwrap();
    }

    #[test]
    fn resume_queues_only_a_stopped_connection_and_can_clear_both_markers() {
        use crate::domain::settings::config::ServerConfig;
        let dir = TempDir::new();
        let dir = dir.path();
        assert!(run_resume(dir, true, true).is_err());
        let mut config = ServerConfig::empty();
        config.save(dir).unwrap();
        run_resume(dir, true, false).unwrap();
        assert!(!resume_path(dir).exists());
        config.client.tunnel_status = Some("stopped".into());
        config.save(dir).unwrap();
        write_latch(dir, request()).unwrap();
        run_resume(dir, true, true).unwrap();
        assert!(matches!(read_latch(dir), LatchState::Absent));
        assert!(resume_path(dir).is_file());
        assert!(ServerConfig::load_or_default(dir)
            .unwrap()
            .client_tunnel_stopped());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(resume_path(dir))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn request_ids_are_bounded_and_printable() {
        assert!(valid_request_id("req_0123456789"));
        assert!(!valid_request_id("short"));
        assert!(!valid_request_id("has space 0123"));
        assert!(!valid_request_id(&"a".repeat(65)));
    }
}
