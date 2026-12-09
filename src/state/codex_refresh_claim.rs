use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::Context;
use sha2::{Digest, Sha256};

use crate::clients::oauth::refresh::AccountRefreshFailure;
use crate::domain::accounts::store::Account;

pub(super) fn directory(config_dir: &Path) -> PathBuf {
    config_dir.join(crate::infra::credentials::CODEX_REFRESH_CLAIMS_DIR)
}

/// The grant is the uniqueness boundary, including across account imports.
/// Account scope and generation are retained in the existing recovery receipts.
pub(super) fn claim(
    config_dir: &Path,
    account: &Account,
) -> Result<PathBuf, AccountRefreshFailure> {
    let grant = account
        .refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| AccountRefreshFailure::bad_request("Codex refresh token is missing"))?;
    let mut hash = Sha256::new();
    hash.update(b"tokenswitch-codex-refresh-claim-v1\0");
    hash.update(grant.as_bytes());
    let dir = directory(config_dir);
    let path = dir.join(hex::encode(hash.finalize()));
    let persistence_error = |error: anyhow::Error| {
        AccountRefreshFailure::bad_gateway(format!("persist Codex refresh claim: {error}"))
    };
    fs::create_dir_all(&dir)
        .context("create Codex refresh claims directory")
        .map_err(persistence_error)?;
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = match options.open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            return Err(AccountRefreshFailure::outcome_unknown(
                "Codex refresh grant was already used or its previous exchange is unresolved; sign in again",
            ));
        }
        Err(error) => return Err(persistence_error(error.into())),
    };
    // Even a zero-length or torn claim is a fence. Never delete it on a
    // failed fsync, failed response, cancellation or process restart.
    file.write_all(b"1\n")
        .context("write claim")
        .map_err(persistence_error)?;
    file.sync_all()
        .context("sync claim")
        .map_err(persistence_error)?;
    sync_directory(&dir).map_err(persistence_error)?;
    sync_directory(config_dir).map_err(persistence_error)?;
    Ok(path)
}

pub(super) fn release_unsent(path: &Path) -> anyhow::Result<()> {
    fs::remove_file(path).context("remove unsent Codex refresh claim")?;
    sync_directory(path.parent().expect("refresh claim has a directory"))
}

fn sync_directory(path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    crate::infra::storage::sync_directory(path)?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}
