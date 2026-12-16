//! One policy per durable Codex account identity. Only a verified binding
//! can use the default. A saved opt-out always takes precedence.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ResetMode {
    InheritShare,
    Disabled,
    #[default]
    BeforeExpiry,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResetPolicy {
    pub mode: ResetMode,
    pub lead_minutes: u32,
    pub revision: u64,
    pub owner: String,
}

const DEFAULT_LEAD_MINUTES: u32 = 3;

impl Default for ResetPolicy {
    fn default() -> Self {
        Self {
            mode: ResetMode::BeforeExpiry,
            lead_minutes: DEFAULT_LEAD_MINUTES,
            revision: 0,
            owner: String::new(),
        }
    }
}

impl ResetPolicy {
    pub fn effective(
        record: Option<&Self>,
        owner: &str,
        generation: u64,
        legacy_share: bool,
    ) -> Self {
        match record {
            // Only pre-policy accounts can still be governed by a Share.
            None if legacy_share => Self {
                mode: ResetMode::InheritShare,
                ..Self::default()
            },
            None if !owner.is_empty() => Self {
                owner: owner.into(),
                ..Self::default()
            },
            // The previous release seeded new accounts with an ownerless,
            // revision-zero disabled record. An explicit save always has an
            // owner and a positive revision. Never adopt a rotated identity.
            Some(policy)
                if generation == 1
                    && !owner.is_empty()
                    && policy.owner.is_empty()
                    && policy.revision == 0
                    && policy.lead_minutes == DEFAULT_LEAD_MINUTES
                    && matches!(policy.mode, ResetMode::Disabled | ResetMode::BeforeExpiry) =>
            {
                Self {
                    owner: owner.into(),
                    ..Self::default()
                }
            }
            Some(policy)
                if !owner.is_empty()
                    && policy.owner == owner
                    && (1..=10080).contains(&policy.lead_minutes) =>
            {
                policy.clone()
            }
            _ => Self {
                mode: ResetMode::Disabled,
                revision: record.map_or(0, |policy| policy.revision),
                ..Self::default()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_overrides_and_identity_fences_win_over_defaults() {
        let resolve = |policy: &ResetPolicy| ResetPolicy::effective(Some(policy), "owner", 1, true);
        let mut policy = ResetPolicy {
            mode: ResetMode::Disabled,
            lead_minutes: 15,
            revision: 3,
            owner: "owner".into(),
        };
        assert_eq!(resolve(&policy), policy);
        policy.mode = ResetMode::BeforeExpiry;
        assert_eq!(resolve(&policy), policy);
        policy.owner = "former".into();
        assert_eq!(resolve(&policy).mode, ResetMode::Disabled);
        policy.owner.clear();
        assert_eq!(resolve(&policy).mode, ResetMode::Disabled);
        policy = ResetPolicy::default();
        assert_eq!(
            ResetPolicy::effective(Some(&policy), "new-owner", 2, false).mode,
            ResetMode::Disabled
        );
        assert_eq!(
            ResetPolicy::effective(Some(&policy), "", 1, false).mode,
            ResetMode::Disabled
        );
        policy.lead_minutes = 0;
        assert_eq!(resolve(&policy).mode, ResetMode::Disabled);
    }
}
