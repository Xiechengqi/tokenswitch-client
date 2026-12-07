use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::store::Account;

pub(crate) const PROFILE_KEY: &str = "agyProjectState";

pub(crate) fn preserve_record(previous: Option<&Value>, profile: &mut Value) {
    if let Some(profile) = profile.as_object_mut() {
        profile.remove(PROFILE_KEY);
        if let Some(record) = previous.and_then(|value| value.get(PROFILE_KEY)) {
            profile.insert(PROFILE_KEY.into(), record.clone());
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProjectStatus {
    #[default]
    Unchecked,
    Ready,
    ReadyWithoutProject,
    SetupRequired,
    ValidationRequired,
    Ineligible,
    Missing,
    Unavailable,
    Provisioning,
    ConfirmationPending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectAction {
    Check,
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProjectOrigin {
    Daily,
    Production,
}

impl ProjectOrigin {
    pub(crate) fn url(self) -> &'static str {
        match self {
            Self::Daily => "https://daily-cloudcode-pa.googleapis.com",
            Self::Production => {
                crate::domain::providers::model::ProviderType::ANTIGRAVITY_OAUTH_ORIGIN
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub(crate) enum ProjectOperation {
    Unconfirmed,
    Polling { origin: ProjectOrigin, name: String },
    Verifying { project_id: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectRecord {
    pub(crate) status: ProjectStatus,
    pub(crate) checked_at_ms: Option<i64>,
    pub(crate) operation: Option<ProjectOperation>,
    #[serde(default)]
    pub(crate) catalog_ready: Option<bool>,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectView {
    pub(crate) status: ProjectStatus,
    pub(crate) checked_at_ms: Option<i64>,
    pub(crate) catalog_ready: Option<bool>,
}

impl ProjectRecord {
    pub(crate) fn from_account(account: &Account) -> Self {
        let Some(value) = account
            .profile
            .as_ref()
            .and_then(|profile| profile.get(PROFILE_KEY))
        else {
            return Self::default();
        };
        serde_json::from_value(value.clone()).unwrap_or(Self {
            status: ProjectStatus::Unavailable,
            operation: Some(ProjectOperation::Unconfirmed),
            ..Self::default()
        })
    }

    pub(crate) fn view(&self) -> ProjectView {
        let status = match self.operation {
            Some(_)
                if matches!(
                    self.status,
                    ProjectStatus::ValidationRequired | ProjectStatus::Ineligible
                ) =>
            {
                self.status
            }
            Some(ProjectOperation::Unconfirmed | ProjectOperation::Verifying { .. }) => {
                ProjectStatus::ConfirmationPending
            }
            Some(ProjectOperation::Polling { .. }) => ProjectStatus::Provisioning,
            None if self.status == ProjectStatus::SetupRequired => ProjectStatus::Unavailable,
            None => self.status,
        };
        ProjectView {
            status,
            checked_at_ms: self.checked_at_ms,
            catalog_ready: self.catalog_ready,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ProjectEligibility {
    Ready(String),
    EligibleForSetup(String),
    ValidationRequired,
    Ineligible,
    Missing,
}

impl ProjectEligibility {
    pub(crate) fn status(&self) -> ProjectStatus {
        match self {
            Self::Ready(_) => ProjectStatus::Ready,
            Self::ValidationRequired => ProjectStatus::ValidationRequired,
            Self::Ineligible => ProjectStatus::Ineligible,
            Self::EligibleForSetup(_) | Self::Missing => ProjectStatus::Missing,
        }
    }
}

const PROJECT_ID_FIELDS: [&str; 4] = [
    "cloudaicompanionProject",
    "cloudaicompanion_project",
    "projectId",
    "project",
];

pub(crate) fn has_reported_project(value: &Value) -> bool {
    PROJECT_ID_FIELDS
        .into_iter()
        .filter_map(|key| value.get(key))
        .any(|field| !field.is_null() && field.as_str().is_none_or(|id| !id.trim().is_empty()))
}

pub(crate) fn project_id(value: &Value) -> Result<Option<&str>, &'static str> {
    let mut projects = PROJECT_ID_FIELDS
        .into_iter()
        .filter_map(|key| value.get(key))
        .filter_map(|field| {
            field
                .as_str()
                .or_else(|| field.get("id").and_then(Value::as_str))
        })
        .map(str::trim)
        .map(|id| id.strip_prefix("projects/").unwrap_or(id))
        .filter(|id| {
            (6..=30).contains(&id.len())
                && id.as_bytes()[0].is_ascii_lowercase()
                && !id.ends_with('-')
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                && !matches!(
                    *id,
                    "default-cli-project" | "outside-of-project" | "agy-sobi-project"
                )
        });
    let project = projects.next();
    if projects.any(|other| Some(other) != project) {
        return Err("Google returned inconsistent Antigravity projects");
    }
    Ok(project)
}

#[derive(Debug)]
pub(crate) enum PaidTier {
    Granted(String),
    Denied(ProjectStatus),
    Unavailable,
}

pub(crate) fn paid_tier(value: &Value) -> Result<PaidTier, &'static str> {
    let mut ids = ["paidTier", "paid_tier"]
        .into_iter()
        .filter_map(|key| value.get(key)?.get("id")?.as_str().map(str::trim));
    let tier = ids.next();
    if ids.any(|id| Some(id) != tier) {
        return Err("Google returned inconsistent Antigravity paid tiers");
    }
    let Some(tier) =
        tier.filter(|id| matches!(*id, "g1-plus-tier" | "g1-pro-tier" | "g1-ultra-tier"))
    else {
        return Ok(PaidTier::Unavailable);
    };
    Ok(match tier_denial(value, Some(tier))? {
        Some(denial) => PaidTier::Denied(denial.status()),
        None => PaidTier::Granted(tier.into()),
    })
}

pub(crate) fn assess(value: &Value) -> Result<ProjectEligibility, &'static str> {
    if ["projectValidationError", "project_validation_error"]
        .into_iter()
        .any(|key| value.get(key).is_some_and(|error| !error.is_null()))
    {
        return Ok(ProjectEligibility::ValidationRequired);
    }
    let project = project_id(value)?;
    let default_tier = default_tier(value)?;
    let active_tier = ["paidTier", "paid_tier", "currentTier", "current_tier"]
        .into_iter()
        .find_map(|key| {
            value
                .get(key)?
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| valid_tier_id(id))
        });
    let selected = if project.is_some() {
        active_tier.or(default_tier)
    } else {
        default_tier.or(active_tier)
    };
    if let Some(denial) = tier_denial(value, selected)? {
        return Ok(denial);
    }
    Ok(match (project, default_tier) {
        (Some(id), _) => ProjectEligibility::Ready(id.to_string()),
        (None, Some(tier)) => ProjectEligibility::EligibleForSetup(tier.to_string()),
        (None, None) => ProjectEligibility::Missing,
    })
}

fn tier_denial(
    value: &Value,
    selected: Option<&str>,
) -> Result<Option<ProjectEligibility>, &'static str> {
    let mut validation_required = false;
    for key in ["ineligibleTiers", "ineligible_tiers"] {
        let Some(denials) = value.get(key).filter(|entry| !entry.is_null()) else {
            continue;
        };
        let denials = denials
            .as_array()
            .ok_or("Google returned an invalid Antigravity eligibility list")?;
        for entry in denials {
            let tier = denial_field(entry, "tierId", "tier_id")?;
            let reason = denial_field(entry, "reasonCode", "reason_code")?;
            if matches!((selected, tier), (Some(selected), Some(tier)) if !selected.eq_ignore_ascii_case(tier))
            {
                if !matches!(
                    reason,
                    Some(
                        "DASHER_USER"
                            | "INELIGIBLE_ACCOUNT"
                            | "NON_USER_ACCOUNT"
                            | "RESTRICTED_AGE"
                            | "RESTRICTED_NETWORK"
                            | "UNKNOWN_LOCATION"
                            | "UNSUPPORTED_CLIENT"
                            | "UNSUPPORTED_LOCATION"
                            | "VALIDATION_REQUIRED"
                            | "LICENSE_REQUIRED"
                            | "TOS_VIOLATION"
                    )
                ) {
                    return Err("Google returned an unknown Antigravity tier denial");
                }
                continue;
            }
            if reason != Some("VALIDATION_REQUIRED") {
                return Ok(Some(ProjectEligibility::Ineligible));
            }
            validation_required = true;
        }
    }
    Ok(validation_required.then_some(ProjectEligibility::ValidationRequired))
}

fn denial_field<'a>(
    entry: &'a Value,
    camel_case: &str,
    snake_case: &str,
) -> Result<Option<&'a str>, &'static str> {
    let mut values = [camel_case, snake_case]
        .into_iter()
        .filter_map(|key| entry.get(key));
    let Some(value) = values.next() else {
        return Ok(None);
    };
    let value = value
        .as_str()
        .filter(|value| valid_tier_id(value))
        .ok_or("Google returned an invalid Antigravity tier denial")?;
    if values.any(|other| other.as_str() != Some(value)) {
        return Err("Google returned conflicting Antigravity tier denials");
    }
    Ok(Some(value))
}

fn valid_tier_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn default_tier(value: &Value) -> Result<Option<&str>, &'static str> {
    let mut default = None;
    for key in ["allowedTiers", "allowed_tiers"] {
        let Some(tiers) = value.get(key).filter(|entry| !entry.is_null()) else {
            continue;
        };
        let tiers = tiers
            .as_array()
            .ok_or("Google returned an invalid Antigravity tier list")?;
        for tier in tiers {
            let camel = tier.get("isDefault");
            let snake = tier.get("is_default");
            let is_default = camel.or(snake);
            if is_default.is_some_and(|flag| !flag.is_boolean())
                || matches!((camel, snake), (Some(a), Some(b)) if a != b)
            {
                return Err("Google returned an invalid default Antigravity tier flag");
            }
            if is_default.and_then(Value::as_bool) != Some(true) {
                continue;
            }
            let id = tier
                .get("id")
                .and_then(Value::as_str)
                .filter(|id| valid_tier_id(id))
                .ok_or("Google returned an invalid default Antigravity tier")?;
            if default.is_some_and(|previous| previous != id) {
                return Err("Google returned conflicting default Antigravity tiers");
            }
            default = Some(id);
        }
    }
    Ok(default)
}
