//! Only the sanitized projection crosses the HTTP client boundary or enters quota snapshots.
use super::oauth::{
    claude_credential_capability_from_profile, claude_scope_is_inference_only,
    ClaudeCredentialCapability,
};
use super::store::{Account, AccountQuota};
use crate::domain::providers::model::ProviderType;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const TTL: i64 = 300_000;
const MAX_DATE: i64 = 253402300799999;

pub(crate) fn supported(a: &Account) -> bool {
    a.provider_type == ProviderType::ClaudeOAuth
        && claude_credential_capability_from_profile(a.profile.as_ref())
            != Some(ClaudeCredentialCapability::AccessOnlySetupToken)
        && !claude_scope_is_inference_only(Some(&a.scopes.join(" ")))
        && (a.scopes.is_empty()
            || a.scopes
                .iter()
                .flat_map(|s| s.split_whitespace())
                .any(|scope| scope == "user:profile"))
}

fn read_date<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<DateTime<Utc>>, D::Error> {
    Option::<String>::deserialize(d)?
        .map(|s| {
            DateTime::parse_from_rfc3339(&s)
                .map(|at| at.with_timezone(&Utc))
                .map_err(serde::de::Error::custom)
        })
        .transpose()
}

#[derive(Deserialize)]
struct Program {
    eligible: bool,
    at_limit: Option<bool>,
    #[serde(default, deserialize_with = "read_date")]
    cooldown_until: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "read_date")]
    weekly_resets_at: Option<DateTime<Utc>>,
    next_grant_id: Option<String>,
    grants: Vec<Grant>,
}

#[derive(Deserialize)]
struct Grant {
    id: String,
    #[serde(default)]
    label: String,
    resets_left: u32,
    resets_total: Option<u32>,
    #[serde(default, deserialize_with = "read_date")]
    starts_at: Option<DateTime<Utc>>,
    #[serde(default, deserialize_with = "read_date")]
    ends_at: Option<DateTime<Utc>>,
    #[serde(default)]
    paused: bool,
    usable_now: Option<bool>,
    use_requires_limit: Option<bool>,
    #[serde(default)]
    blocking: Vec<String>,
    clears: Vec<String>,
    #[serde(default)]
    percent_used: BTreeMap<String, f64>,
}

pub(crate) struct Live {
    pub status: Status,
    pub next_id: Option<String>,
}

#[derive(Default, Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Status {
    pub eligible: Option<bool>,
    pub at_limit: Option<bool>,
    pub cooldown_until_ms: Option<i64>,
    pub weekly_resets_at_ms: Option<i64>,
    pub fetched_at_ms: i64,
    pub retry_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold_until_ms: Option<i64>,
    pub stale: bool,
    pub grants: Vec<Credit>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Credit {
    pub kind: String,
    pub resets_left: u32,
    pub resets_total: Option<u32>,
    pub starts_at_ms: Option<i64>,
    pub expires_at_ms: Option<i64>,
    pub clears: Vec<String>,
    pub percent_used: BTreeMap<String, f64>,
    pub use_requires_limit: bool,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<BlockedReason>,
}

/// Only an explanation for the account owner. Never forward upstream blocking values.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum BlockedReason {
    UnsupportedScope,
    UpstreamBlocked,
    NotUsable,
    NotSelected,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClaudeLimitResetSummary {
    pub kind: String,
    pub remaining: u32,
    pub state: String,
    pub fresh_until_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
}

pub(crate) fn known_window(w: &str) -> bool {
    matches!(
        w,
        "five_hour"
            | "seven_day"
            | "seven_day_overage_included"
            | "seven_day_opus"
            | "seven_day_sonnet"
            | "seven_day_omelette"
            | "seven_day_cowork"
            | "seven_day_oauth_apps"
    )
}

fn kind(label: &str) -> &'static str {
    match label.trim().to_ascii_lowercase().as_str() {
        "full reset" => "full",
        "5-hour reset" | "five-hour reset" => "fiveHour",
        "weekly reset" | "7-day reset" => "weekly",
        "fable reset" => "fable",
        _ => "other",
    }
}

pub(crate) fn parse(body: &Value, now: i64) -> Option<Live> {
    if !body.is_object() || body.get("error").is_some() {
        return None;
    }
    let mut status = Status {
        fetched_at_ms: now,
        ..Default::default()
    };
    if body.get("cedar_ember").is_none_or(Value::is_null) {
        // An in-band error or response without any usage evidence isn't a zero balance.
        return ["five_hour", "seven_day", "limits", "cedar_ember"]
            .iter()
            .any(|k| body.get(k).is_some())
            .then_some(Live {
                status,
                next_id: None,
            });
    }
    let program: Program = serde_json::from_value(body["cedar_ember"].clone()).ok()?;
    if program.grants.len() > 32 {
        return None;
    }
    status.eligible = Some(program.eligible);
    status.at_limit = program.at_limit;
    status.cooldown_until_ms = program
        .cooldown_until
        .map(|d| d.timestamp_millis())
        .filter(|at| *at > now);
    status.weekly_resets_at_ms = program.weekly_resets_at.map(|d| d.timestamp_millis());
    let mut next_id = None;
    let mut ids = BTreeSet::new();
    for grant in program.grants {
        if grant.id.is_empty()
            || grant.id.len() > 40
            || !grant
                .id
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
            || !ids.insert(grant.id.clone())
            || grant.resets_left > 10_000
            || grant
                .resets_total
                .is_some_and(|n| n < grant.resets_left || n > 10_000)
        {
            return None;
        }
        let start = grant.starts_at.map(|d| d.timestamp_millis());
        let end = grant.ends_at.map(|d| d.timestamp_millis());
        if start.zip(end).is_some_and(|(s, e)| s >= e) || end.is_some_and(|e| e > MAX_DATE) {
            return None;
        }
        if grant.resets_left == 0 || end.is_some_and(|e| e <= now) {
            continue;
        }
        let requires = grant.use_requires_limit.unwrap_or(true);
        let unknown = grant.clears.is_empty()
            || grant.clears.iter().any(|w| !known_window(w))
            || grant.clears.iter().collect::<BTreeSet<_>>().len() != grant.clears.len();
        let mut blocked_reason = None;
        let state = if grant.paused {
            "paused"
        } else if start.is_some_and(|s| s > now) {
            "scheduled"
        } else if !program.eligible {
            "ineligible"
        } else if status.cooldown_until_ms.is_some() {
            "cooldown"
        } else if unknown {
            blocked_reason = Some(BlockedReason::UnsupportedScope);
            "blocked"
        } else if requires && program.at_limit != Some(true) {
            "needsLimit"
        } else if !grant.blocking.is_empty() {
            blocked_reason = Some(BlockedReason::UpstreamBlocked);
            "blocked"
        } else if grant.usable_now != Some(true) {
            blocked_reason = Some(BlockedReason::NotUsable);
            "blocked"
        } else if program.next_grant_id.as_ref() != Some(&grant.id) {
            blocked_reason = Some(BlockedReason::NotSelected);
            "blocked"
        } else {
            next_id = Some(grant.id);
            "ready"
        };
        status.grants.push(Credit {
            kind: kind(&grant.label).into(),
            resets_left: grant.resets_left,
            resets_total: grant.resets_total,
            starts_at_ms: start,
            expires_at_ms: end,
            clears: grant
                .clears
                .into_iter()
                .filter(|w| known_window(w))
                .take(8)
                .collect(),
            percent_used: grant
                .percent_used
                .into_iter()
                .filter(|(w, n)| known_window(w) && (0.0..=100.0).contains(n))
                .collect(),
            use_requires_limit: requires,
            state: state.into(),
            blocked_reason,
        });
    }
    Some(Live { status, next_id })
}

pub(crate) fn cached(account: &Account) -> Option<Status> {
    if !supported(account) {
        return None;
    }
    let value = account
        .quota
        .as_ref()?
        .extra_usage
        .as_ref()?
        .get("claudeLimitResets")?;
    serde_json::from_value(value.clone()).ok()
}

pub(crate) fn attach(quota: &mut AccountQuota, status: &Status) {
    let extra = quota.extra_usage.get_or_insert_with(|| json!({}));
    if let Some(obj) = extra.as_object_mut() {
        obj.insert("claudeLimitResets".into(), json!(status));
    }
}

impl Status {
    pub fn fresh(&self, now: i64) -> bool {
        !self.stale
            && self.hold_until_ms.is_none_or(|at| at <= now)
            && self.fetched_at_ms > 0
            && (self.fetched_at_ms..self.fetched_at_ms.saturating_add(TTL)).contains(&now)
            && self.cooldown_until_ms.is_none_or(|at| at > now)
    }
    pub fn project(&self, now: i64) -> Self {
        let mut view = self.clone();
        view.stale = !self.fresh(now);
        view.grants
            .retain(|g| g.expires_at_ms.is_none_or(|end| end > now));
        if view.stale {
            for g in &mut view.grants {
                if g.state == "ready" {
                    g.state = "stale".into();
                }
            }
        }
        view
    }
    pub fn ready(&self) -> Option<&Credit> {
        self.grants.iter().find(|g| g.state == "ready")
    }
    pub fn public(&self, now: i64) -> Value {
        let view = self.project(now);
        let remaining: u32 = view
            .grants
            .iter()
            .filter(|g| !matches!(g.state.as_str(), "scheduled" | "paused"))
            .map(|g| g.resets_left)
            .fold(0u32, u32::saturating_add);
        let mut v = json!(view);
        v.as_object_mut().unwrap().remove("holdUntilMs");
        v["remainingCount"] = json!(remaining);
        v["redeemableCount"] = json!(view.ready().map_or(0, |g| g.resets_left));
        v
    }
}

pub(crate) fn share(account: &Account, now: i64) -> Vec<ClaudeLimitResetSummary> {
    let Some(status) = cached(account) else {
        return vec![];
    };
    if status.eligible != Some(true)
        || account.needs_relogin
        || status.fetched_at_ms <= 0
        || status.fetched_at_ms > now
        || status.grants.len() > 32
        || now.saturating_sub(status.fetched_at_ms) > 86_400_000
    {
        return vec![];
    }
    status
        .project(now)
        .grants
        .into_iter()
        .filter(|g| {
            matches!(
                g.state.as_str(),
                "ready" | "needsLimit" | "cooldown" | "blocked" | "stale"
            ) && matches!(
                g.kind.as_str(),
                "full" | "fiveHour" | "weekly" | "fable" | "other"
            ) && (1..=10_000).contains(&g.resets_left)
                && g.expires_at_ms.is_none_or(|at| at <= MAX_DATE)
        })
        .map(|g| ClaudeLimitResetSummary {
            kind: g.kind,
            remaining: g.resets_left,
            expires_at_ms: g.expires_at_ms,
            fresh_until_ms: status.fetched_at_ms.saturating_add(TTL),
            state: if !status.fresh(now) {
                "stale".into()
            } else {
                g.state
            },
        })
        .collect()
}

/// Local journal record, persisted before dispatch. Never part of the Share descriptor.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Operation {
    pub id: String,
    pub owner: String,
    pub organization: String,
    pub grant: String,
    pub request_id: String,
    pub created_at_ms: i64,
    pub expires_at_ms: Option<i64>,
    pub outcome: String,
    pub cleared: Vec<String>,
    pub cooldown_until_ms: Option<i64>,
    pub finished_at_ms: Option<i64>,
    pub cycle_advanced: bool,
}
impl Operation {
    pub fn unresolved(&self) -> bool {
        matches!(self.outcome.as_str(), "dispatched" | "unknown")
    }
    pub fn blocks(&self, now: i64) -> bool {
        self.unresolved() && now.saturating_sub(self.created_at_ms) < 86_400_000
    }
    pub fn public(&self) -> Value {
        json!({"operationId":self.id,"createdAtMs":self.created_at_ms,"outcome":if self.unresolved(){"unknown"}else{&self.outcome},
            "cleared":self.cleared,"cooldownUntilMs":self.cooldown_until_ms,"finishedAtMs":self.finished_at_ms,"cycleAdvanced":self.cycle_advanced})
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SharedLimit {
    pub generation: u64,
    pub until: i64,
    pub observed: i64,
    pub five_hour: bool,
    pub seven_day: bool,
}

pub(crate) fn available(quota: &AccountQuota, name: &str) -> bool {
    quota.success
        && quota
            .tiers
            .iter()
            .any(|t| t.name == name && t.utilization.is_some_and(|p| (0.0..1.0).contains(&p)))
}

pub(crate) fn recover(account: &mut Account, limit: Option<&SharedLimit>, at: i64) {
    let Some(quota) = account.quota.as_ref().filter(|q| q.success) else {
        return;
    };
    let generation = account.auth_identity_generation;
    if let Some(l) = limit.filter(|l| {
        l.observed < at && l.generation == generation && Some(l.until) == account.rate_limited_until
    }) {
        if (!l.five_hour || available(quota, "five_hour"))
            && (!l.seven_day || available(quota, "seven_day"))
            && !quota.tiers.iter().any(|t| {
                matches!(t.name.as_str(), "five_hour" | "seven_day")
                    && t.utilization.is_some_and(|p| p >= 1.0)
            })
        {
            account.rate_limited_until = None;
        }
    }
    let pool = super::store::CLAUDE_FABLE_CAPACITY_POOL;
    if available(quota, "seven_day_fable")
        && account.capacity_pool_limits.get(pool).is_some_and(|l| {
            l.source == "anthropic_ratelimit_7d_oi"
                && l.auth_identity_generation == generation
                && l.observed_at_ms < at
        })
    {
        account.capacity_pool_limits.remove(pool);
    }
    account
        .quota_window_observations
        .retain(|k, o| o.observed_at_ms >= at || !available(quota, k));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::accounts::store::{AccountQuotaTier, AccountStore};

    const NOW: i64 = 1_798_113_600_000;
    fn upstream() -> Value {
        json!({"cedar_ember":{"eligible":true,"at_limit":false,"next_grant_id":"private_grant",
          "grants":[{"id":"private_grant","label":"Full reset","resets_left":1,"resets_total":2,
          "ends_at":"2026-12-25T07:59:00Z","clears":["five_hour","seven_day"],
          "percent_used":{"five_hour":0,"seven_day":99,"private":7},"usable_now":true}]}})
    }
    fn account() -> Account {
        let mut store = AccountStore::default();
        store.upsert(
            serde_json::from_value(json!({"id":"a","providerType":"claude_oauth",
          "accessToken":"fake","scopes":["user:profile","user:inference"]}))
            .unwrap(),
        );
        store.accounts.remove(0)
    }

    #[test]
    fn remaining_is_distinct_from_redeemable_and_summary_is_private() {
        let mut a = account();
        let live = parse(&upstream(), NOW).unwrap();
        assert!(live.next_id.is_none());
        let view = live.status.public(NOW);
        assert_eq!(view["remainingCount"], 1);
        assert_eq!(view["redeemableCount"], 0);
        assert_eq!(view["grants"][0]["state"], "needsLimit");
        assert!(!view.to_string().contains("private"));
        attach(a.quota.get_or_insert_with(Default::default), &live.status);
        let summary = share(&a, NOW);
        assert_eq!(summary.len(), 1);
        assert_eq!(summary[0].kind, "full");
        assert_eq!(summary[0].remaining, 1);
        let compact = json!(summary);
        for secret in [
            "private",
            "percentUsed",
            "clears",
            "eligible",
            "organization",
            "grantId",
            "requestId",
        ] {
            assert!(!compact.to_string().contains(secret));
        }
        assert_eq!(share(&a, NOW + TTL)[0].state, "stale");
        assert!(share(&a, summary[0].expires_at_ms.unwrap()).is_empty());
        a.scopes = vec!["user:inference".into()];
        assert!(share(&a, NOW).is_empty());
    }

    #[test]
    fn requires_an_unambiguous_live_grant_and_explicit_eligibility() {
        let mut data = upstream();
        data["cedar_ember"]["at_limit"] = json!(true);
        let live = parse(&data, NOW).unwrap();
        assert_eq!(live.next_id.as_deref(), Some("private_grant"));
        assert_eq!(live.status.public(NOW + TTL)["redeemableCount"], 0);
        for (path, value) in [
            ("/eligible", json!(false)),
            ("/next_grant_id", json!("other")),
            ("/cooldown_until", json!("2026-12-25T01:00:00Z")),
            ("/grants/0/paused", json!(true)),
            ("/grants/0/usable_now", json!(false)),
            ("/grants/0/resets_left", json!(0)),
            ("/grants/0/clears", json!(["unknown"])),
            ("/grants/0/clears", json!([])),
            ("/grants/0/ends_at", json!("2026-12-23T00:00:00Z")),
            ("/grants/0/starts_at", json!("2026-12-25T00:00:00Z")),
            ("/grants/0/blocking", json!(["private_reason"])),
        ] {
            let mut changed = data.clone();
            if let Some(key) = path.strip_prefix("/grants/0/") {
                changed["cedar_ember"]["grants"][0][key] = value;
            } else {
                changed["cedar_ember"][&path[1..]] = value;
            }
            assert!(parse(&changed, NOW).unwrap().next_id.is_none(), "{path}");
        }
        let grant = data["cedar_ember"]["grants"][0].clone();
        data["cedar_ember"]["grants"]
            .as_array_mut()
            .unwrap()
            .push(grant);
        assert!(parse(&data, NOW).is_none());
        assert!(parse(&json!({"error":"private"}), NOW).is_none());
        assert!(parse(&json!({"five_hour":null}), NOW)
            .unwrap()
            .status
            .eligible
            .is_none());
    }

    #[test]
    fn full_reset_with_extra_cli_windows_can_be_used_before_the_limit_only_when_allowed() {
        let mut body = upstream();
        let grant = &mut body["cedar_ember"]["grants"][0];
        grant["clears"] = json!([
            "five_hour",
            "seven_day",
            "seven_day_overage_included",
            "seven_day_cowork",
            "seven_day_omelette",
            "seven_day_oauth_apps"
        ]);
        grant["use_requires_limit"] = json!(false);
        let live = parse(&body, NOW).unwrap();
        assert_eq!(live.next_id.as_deref(), Some("private_grant"));
        assert_eq!(live.status.ready().unwrap().clears.len(), 6);
        assert_eq!(live.status.public(NOW)["redeemableCount"], 1);

        for (field, value, reason) in [
            (
                "clears",
                json!(["five_hour", "private_window"]),
                "unsupportedScope",
            ),
            ("blocking", json!(["private_reason"]), "upstreamBlocked"),
            ("usable_now", json!(false), "notUsable"),
            ("id", json!("different_id"), "notSelected"),
        ] {
            let mut variant = body.clone();
            variant["cedar_ember"]["grants"][0][field] = value;
            let check = parse(&variant, NOW).unwrap();
            assert!(check.next_id.is_none());
            let public = check.status.public(NOW);
            assert_eq!(public["grants"][0]["blockedReason"], reason);
            assert_eq!(public["redeemableCount"], 0);
            assert!(!public.to_string().contains("private"));
            let mut a = account();
            attach(a.quota.get_or_insert_with(Default::default), &check.status);
            let summary = json!(share(&a, NOW));
            assert_eq!(summary[0]["state"], "blocked");
            assert!(summary[0].get("blockedReason").is_none());
        }
        body["cedar_ember"]["grants"][0]["use_requires_limit"] = json!(true);
        let gated = parse(&body, NOW).unwrap();
        assert!(gated.next_id.is_none());
        assert_eq!(gated.status.grants[0].state, "needsLimit");
    }

    #[test]
    fn recovery_needs_fresh_matching_shared_windows_and_leaves_auth_holds_alone() {
        let mut a = account();
        a.rate_limited_until = Some(NOW + 60000);
        let limit = SharedLimit {
            generation: a.auth_identity_generation,
            until: NOW + 60000,
            observed: NOW,
            five_hour: true,
            seven_day: true,
        };
        let tier = |name: &str| AccountQuotaTier {
            name: name.into(),
            utilization: Some(0.2),
            ..Default::default()
        };
        a.quota = Some(AccountQuota {
            success: true,
            tiers: vec![tier("five_hour")],
            ..Default::default()
        });
        recover(&mut a, Some(&limit), NOW + 1);
        assert!(a.rate_limited_until.is_some());
        a.quota.as_mut().unwrap().tiers.push(tier("seven_day"));
        recover(&mut a, Some(&limit), NOW);
        assert!(a.rate_limited_until.is_some());
        recover(&mut a, None, NOW + 1);
        assert!(a.rate_limited_until.is_some());
        recover(&mut a, Some(&limit), NOW + 1);
        assert!(a.rate_limited_until.is_none());
    }
}
