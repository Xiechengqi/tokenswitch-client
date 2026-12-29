//! A move is fenced independently of the lease. Never copy this file into a backup.
//! Writers serialize under Workspace::commands. Readers include scheduled work.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{Notify, RwLock as Gate, RwLockReadGuard};

pub(crate) const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Mapping {
    pub old_id: String,
    pub new_id: String,
    pub old_slug: String,
    pub new_slug: String,
    pub reauthorize: bool,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Receipt {
    pub shares: Vec<Mapping>,
    // Ordinals instead of email addresses, account names or arbitrary upload text.
    pub relogin: Vec<usize>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Journal {
    pub held: Option<String>,
    pub staged: Option<(String, Receipt)>,
    pub completed: BTreeMap<String, Receipt>,
    pub released: BTreeSet<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Moves {
    path: PathBuf,
    paused: AtomicBool,
    wake: Notify,
    pub gate: Gate<()>,
}

impl Moves {
    pub(super) fn open(root: &Path, grant: Option<&Grant>) -> anyhow::Result<Self> {
        let Some(grant) = grant else {
            return Ok(Self::default());
        };
        let value = Self {
            path: directory(root, &grant.lease_id)?.join("workspace-moves.json"),
            ..Self::default()
        };
        value.update_gate(&value.load()?);
        Ok(value)
    }

    pub fn load(&self) -> anyhow::Result<Journal> {
        match std::fs::read(&self.path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Journal::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, value: &Journal) -> anyhow::Result<()> {
        // An ambiguous fsync must fail closed.
        self.paused.store(true, Ordering::Release);
        self.wake.notify_waiters();
        write_json_pretty(&self.path, value)?;
        self.update_gate(value);
        Ok(())
    }

    fn update_gate(&self, value: &Journal) {
        self.paused.store(
            value.held.is_some() || value.staged.is_some(),
            Ordering::Release,
        );
    }

    /// Returns once a move stops the workspace. A connection that stays open
    /// between turns has to close, or the drain would never see it idle.
    pub async fn held(&self) {
        loop {
            let wake = self.wake.notified();
            tokio::pin!(wake);
            wake.as_mut().enable();
            if self.paused.load(Ordering::Acquire) {
                return;
            }
            wake.await;
        }
    }

    pub fn enter(&self) -> Option<RwLockReadGuard<'_, ()>> {
        let guard = self.gate.try_read().ok()?;
        (!self.paused.load(Ordering::Acquire)).then_some(guard)
    }
}
