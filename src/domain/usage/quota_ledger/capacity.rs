//! Capacity applies to the online portion of exact history. A watermark is a
//! permanent address for a manual baseline, never a storage budget.
use super::QuotaUsageLedger;
use serde::Serialize;

pub const DEFAULT_REVISIONS: u64 = 5_000_000;
const MIB: u64 = 1 << 20;
const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Storage {
    pub requests: u64,
    pub archived: u64,
    pub hot_bytes: u64,
    pub archived_bytes: u64,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub revisions: u64,
    pub bytes: u64,
}

fn setting(name: &str, default: u64, max: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|n| (1..=max).contains(n))
        .unwrap_or(default)
}

impl Limits {
    pub fn current() -> Self {
        Self {
            revisions: setting(
                "TOKENSWITCH_QUOTA_LEDGER_MAX_HOT_REVISIONS",
                DEFAULT_REVISIONS,
                1_000_000_000,
            ),
            bytes: setting("TOKENSWITCH_QUOTA_LEDGER_MAX_HOT_MB", 4096, 1_048_576) * MIB,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LedgerHealth {
    // Older readers compare revisionCount with admissionLimit.
    pub revision_count: u64,
    pub admission_limit: u64,
    pub capacity_warning: bool,
    pub capacity_limited: bool,
    pub retention_policy: &'static str,
    pub level: &'static str,
    pub total_revisions: u64,
    pub archived_revisions: u64,
    pub request_count: u64,
    pub hot_bytes: u64,
    pub archived_bytes: u64,
    pub hot_byte_limit: u64,
    pub revisions_last24h: u64,
    pub estimated_days_remaining: Option<f64>,
    pub low_disk_space: bool,
}

impl super::QuotaUsageEntry {
    // Like SQLite, account for the immutable JSON, excluding the revision alias.
    pub(super) fn payload_size(&self) -> Result<u64, &'static str> {
        if self.through_revision.is_some() {
            let mut original = self.clone();
            original.through_revision = None;
            return original.payload_size();
        }
        serde_json::to_vec(self)
            .map(|bytes| bytes.len() as u64)
            .map_err(|_| "quota_usage_integrity_error")
    }
}

impl QuotaUsageLedger {
    // The legacy JSON snapshot does not persist derived storage statistics.
    pub(crate) fn measure_uncompressed(&mut self) -> Result<(), &'static str> {
        let mut size = 0u64;
        for entry in self.entries.values().flat_map(|r| r.values()).flatten() {
            size = size.saturating_add(entry.payload_size()?);
        }
        self.storage = Storage {
            hot_bytes: size,
            requests: self.record_scopes.len() as u64,
            ..Default::default()
        };
        Ok(())
    }

    pub(crate) fn online_count(&self) -> u64 {
        self.watermark.saturating_sub(self.storage.archived)
    }

    pub fn capacity_limited(&self) -> bool {
        let policy = Limits::current();
        self.online_count() >= policy.revisions || self.storage.hot_bytes >= policy.bytes
    }

    pub(crate) fn health(
        &self,
        now: i64,
        low_disk_space: bool,
    ) -> Result<LedgerHealth, &'static str> {
        let start = now.saturating_sub(DAY_MS);
        let mut storage = self.storage;
        let recent = match &self.history {
            Some(history) => history.recent(start, now, self.watermark)?,
            None => {
                storage.requests = self.record_scopes.len() as u64;
                self.entries
                    .values()
                    .flat_map(|records| records.values())
                    .flatten()
                    .filter(|e| (start..=now).contains(&e.attribution.started_at_ms))
                    .count() as u64
            }
        };
        Ok(storage.health(self.watermark, recent, low_disk_space, Limits::current()))
    }
}

impl Storage {
    pub(crate) fn health(
        self,
        watermark: u64,
        recent: u64,
        low_disk_space: bool,
        limit: Limits,
    ) -> LedgerHealth {
        let hot = watermark.saturating_sub(self.archived);
        let limited = hot >= limit.revisions || self.hot_bytes >= limit.bytes;
        // Estimate the first limit to be reached at the last day's gross
        // growth rate. Future archive work can extend this conservative ETA.
        let left = limit.revisions.saturating_sub(hot) as f64;
        let room = if self.hot_bytes > 0 {
            left.min(
                limit.bytes.saturating_sub(self.hot_bytes) as f64 * hot as f64
                    / self.hot_bytes as f64,
            )
        } else {
            left
        };
        let days = if limited {
            Some(0.0)
        } else if recent == 0 {
            None
        } else {
            Some(room / recent as f64)
        };
        let reaches = |pct: u64, horizon: f64| {
            hot.saturating_mul(100) >= limit.revisions * pct
                || self.hot_bytes.saturating_mul(100) >= limit.bytes * pct
                || days.is_some_and(|d| d <= horizon)
        };
        let level = if limited {
            "limited"
        } else if low_disk_space || reaches(95, 3.) {
            "critical"
        } else if reaches(85, 7.) {
            "warning"
        } else if reaches(70, 14.) {
            "notice"
        } else {
            "normal"
        };
        LedgerHealth {
            revision_count: hot,
            admission_limit: limit.revisions,
            capacity_warning: level != "normal",
            capacity_limited: limited,
            retention_policy: super::QUOTA_USAGE_RETENTION_POLICY,
            level,
            total_revisions: watermark,
            archived_revisions: self.archived,
            request_count: self.requests,
            hot_bytes: self.hot_bytes,
            archived_bytes: self.archived_bytes,
            hot_byte_limit: limit.bytes,
            revisions_last24h: recent,
            estimated_days_remaining: days,
            low_disk_space,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earlier_of_online_count_size_and_growth_drives_status() {
        let limit = Limits {
            revisions: 1000,
            bytes: 10000,
        };
        let storage = Storage {
            archived: 2000,
            ..Default::default()
        };
        for (hot, recent, level) in [
            (699, 0, "normal"),
            (700, 0, "notice"),
            (850, 0, "warning"),
            (950, 0, "critical"),
            (1000, 0, "limited"),
            (1200, 1, "limited"),
            (300, 50, "notice"),
            (300, 100, "warning"),
            (400, 200, "critical"),
        ] {
            let health = storage.health(2000 + hot, recent, false, limit);
            assert_eq!(health.level, level);
            assert_eq!(health.capacity_limited, level == "limited");
            assert_eq!(health.revision_count, hot);
        }
        let bytes = Storage {
            hot_bytes: 9000,
            ..storage
        };
        assert_eq!(bytes.health(2100, 0, false, limit).level, "warning");
        assert_eq!(bytes.health(2100, 5, false, limit).level, "critical");
        assert!(
            Storage {
                hot_bytes: 10000,
                ..storage
            }
            .health(2100, 0, false, limit)
            .capacity_limited
        );
        assert_eq!(storage.health(2100, 0, true, limit).level, "critical");
        assert!(storage
            .health(2100, 0, false, limit)
            .estimated_days_remaining
            .is_none());
    }
}
