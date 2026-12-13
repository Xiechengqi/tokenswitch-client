//! One authorization per durable Codex account identity. Missing records are
//! pre-upgrade accounts only. New and rotated identities start opted out.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ResetMode {
    InheritShare,
    #[default]
    Disabled,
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

impl Default for ResetPolicy {
    fn default() -> Self {
        Self {
            mode: ResetMode::Disabled,
            lead_minutes: 3,
            revision: 0,
            owner: String::new(),
        }
    }
}

impl ResetPolicy {
    pub fn effective(record: Option<&Self>, owner: &str) -> Self {
        match record {
            None => Self {
                mode: ResetMode::InheritShare,
                ..Self::default()
            },
            Some(policy)
                if !owner.is_empty()
                    && policy.owner == owner
                    && (1..=10080).contains(&policy.lead_minutes) =>
            {
                policy.clone()
            }
            Some(policy) => Self {
                revision: policy.revision,
                ..Self::default()
            },
        }
    }
}
