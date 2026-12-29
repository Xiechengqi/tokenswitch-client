use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::version::commits_equal;

const SKIP_FILE: &str = "upgrade-skip.json";
const IDLE: Duration = Duration::from_secs(10);
pub(crate) const MAX_WAIT: chrono::TimeDelta = chrono::TimeDelta::hours(6);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum SkipReason {
    Failed,
    RolledBack,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Skipped {
    pub commit_id: String,
    pub reason: SkipReason,
    pub at: DateTime<Utc>,
}

pub(crate) fn valid_commit(id: &str) -> bool {
    (7..=40).contains(&id.len()) && id.bytes().all(|c| c.is_ascii_hexdigit())
}

pub(crate) fn read_skip(root: &Path) -> Option<Skipped> {
    match std::fs::read(root.join(SKIP_FILE)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Ok(bytes) => {
            if let Ok(skip) = serde_json::from_slice::<Skipped>(&bytes) {
                if valid_commit(&skip.commit_id) {
                    return Some(skip);
                }
            }
        }
        Err(_) => {}
    }
    tracing::warn!("ignoring unreadable upgrade skip record");
    None
}

pub(crate) fn should_skip(root: &Path, commit: &str) -> bool {
    read_skip(root).is_some_and(|skip| commits_equal(&skip.commit_id, commit))
}

pub(super) fn remember(root: &Path, commit: &str, reason: SkipReason) {
    if !valid_commit(commit)
        || super::restart::write_json_atomic(
            &root.join(SKIP_FILE),
            &Skipped {
                commit_id: commit.to_owned(),
                reason,
                at: Utc::now(),
            },
        )
        .is_err()
    {
        tracing::warn!("could not save upgrade skip record");
    }
}

pub(super) fn clear_installed(root: &Path, commit: &str) {
    if should_skip(root, commit) && std::fs::remove_file(root.join(SKIP_FILE)).is_err() {
        tracing::warn!("could not clear upgrade skip record");
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Check,
    Hold,
    Wait,
    Restart,
}

pub(crate) fn decide(
    enabled: bool,
    pending: bool,
    auto_staged_at: Option<DateTime<Utc>>,
    (active, idle): (usize, Duration),
    now: DateTime<Utc>,
) -> Action {
    if !enabled {
        return Action::Hold;
    }
    if !pending {
        return Action::Check;
    }
    let Some(staged) = auto_staged_at else {
        return Action::Hold;
    };
    let elapsed = now - staged;
    if elapsed >= MAX_WAIT
        || (active == 0 && idle >= IDLE && elapsed >= chrono::TimeDelta::seconds(10))
    {
        Action::Restart
    } else {
        Action::Wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_continuous_idle_or_deadline_only_for_enabled_automatic_stages() {
        let now = Utc::now();
        let staged = Some(now - chrono::TimeDelta::minutes(1));
        let expired = Some(now - MAX_WAIT);
        assert_eq!(decide(true, true, staged, (1, IDLE), now), Action::Wait);
        assert_eq!(
            decide(
                true,
                true,
                staged,
                (0, IDLE - Duration::from_millis(1)),
                now
            ),
            Action::Wait
        );
        assert_eq!(decide(true, true, staged, (0, IDLE), now), Action::Restart);
        assert_eq!(
            decide(true, true, expired, (2, Duration::ZERO), now),
            Action::Restart
        );
        assert_eq!(decide(false, true, expired, (0, IDLE), now), Action::Hold);
        assert_eq!(decide(true, true, None, (0, IDLE), now), Action::Hold);
        assert_eq!(decide(true, false, None, (0, IDLE), now), Action::Check);
    }

    #[test]
    fn skips_only_matching_releases_and_ignores_corrupt_records() {
        let root = std::env::temp_dir().join(format!("upgrade-skip-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        for reason in [SkipReason::Failed, SkipReason::RolledBack] {
            remember(&root, "abc1234", reason);
            assert_eq!(read_skip(&root).unwrap().reason, reason);
            assert!(should_skip(&root, "abc123456789"));
            assert!(!should_skip(&root, "def1234"));
            clear_installed(&root, "def1234");
            assert!(should_skip(&root, "abc1234"));
            clear_installed(&root, "abc1234");
            assert!(read_skip(&root).is_none());
        }
        std::fs::write(root.join(SKIP_FILE), b"{").unwrap();
        assert!(read_skip(&root).is_none());
        std::fs::remove_dir_all(root).unwrap();
    }
}
