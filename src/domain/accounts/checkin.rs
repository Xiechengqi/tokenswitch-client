//! Buddy check-in belongs to one account, independent of inference and usage.
use chrono::{Datelike, TimeZone};
use serde::{Deserialize, Serialize};
use twox_hash::XxHash64;

use super::store::Account;
use crate::domain::codebuddy::{buddy_account_id, CodeBuddyAccountProfile, CodeBuddySite};
use crate::domain::providers::model::ProviderType;

pub const CHECKIN_TIMEZONE: &str = "Asia/Shanghai";
pub const DEFAULT_CHECKIN_TIME: &str = "09:00";
pub const CHECKIN_DAILY_ATTEMPTS: u32 = 6;
const MAX_CHECKIN_DELAY_SECS: u64 = 600;

pub fn international(a: &Account) -> bool {
    CodeBuddyAccountProfile::parse_for(a.provider_type, a.profile.as_ref())
        .is_ok_and(|p| p.site == CodeBuddySite::Intl)
}

pub fn unsupported_reason(account: &Account) -> Option<&'static str> {
    if !account.provider_type.is_buddy_oauth() {
        return Some("unsupported_provider");
    }
    let Ok(profile) =
        CodeBuddyAccountProfile::parse_for(account.provider_type, account.profile.as_ref())
    else {
        return Some("invalid_account");
    };
    if account.provider_type == ProviderType::CodeBuddyOAuth && profile.site != CodeBuddySite::Intl
    {
        return Some("unsupported_provider");
    }
    if !profile.enterprise_id.is_empty() {
        return Some("unsupported_account");
    }
    None
}

pub fn principal(account: &Account) -> Option<String> {
    unsupported_reason(account).is_none().then_some(())?;
    let profile =
        CodeBuddyAccountProfile::parse_for(account.provider_type, account.profile.as_ref()).ok()?;
    let id = buddy_account_id(
        account.provider_type,
        profile.site,
        &profile.uid,
        &profile.enterprise_id,
    )
    .ok()?;
    if account.provider_type == ProviderType::CodeBuddyOAuth {
        // A change of billing host must not inherit a verified timezone.
        let origin = profile.site.billing_endpoint_for_domain(&profile.domain)?;
        return Some(format!("{id}@{origin}"));
    }
    Some(id)
}

pub fn valid_time(value: &str) -> bool {
    value.len() == 5
        && value.as_bytes()[2] == b':'
        && value
            .bytes()
            .enumerate()
            .all(|(i, c)| i == 2 || c.is_ascii_digit())
        && value[..2].parse::<u32>().is_ok_and(|h| h < 24)
        && value[3..].parse::<u32>().is_ok_and(|m| m < 60)
}

pub fn local_day(now_ms: i64) -> String {
    date_in(chrono_tz::Asia::Shanghai, now_ms)
}
fn date_in(zone: chrono_tz::Tz, now_ms: i64) -> String {
    zone.timestamp_millis_opt(now_ms)
        .single()
        .map(|date| date.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

pub fn scheduled_at(now_ms: i64, time: &str, account_id: &str) -> Option<i64> {
    schedule_in(chrono_tz::Asia::Shanghai, now_ms, time, account_id)
}
fn schedule_in(zone: chrono_tz::Tz, now_ms: i64, time: &str, account_id: &str) -> Option<i64> {
    if !valid_time(time) {
        return None;
    }
    let day = zone.timestamp_millis_opt(now_ms).single()?.date_naive();
    let at = day.and_hms_opt(time[..2].parse().ok()?, time[3..].parse().ok()?, 0)?;
    // Resolve both boundaries on the local clock. DST can skip or repeat
    // even the last hour of the day, or skip midnight itself.
    let resolve = |local: &chrono::NaiveDateTime| {
        zone.from_local_datetime(local)
            .earliest()
            .or_else(|| chrono_tz::GapInfo::new(local, &zone)?.end)
    };
    let base = resolve(&at)?;
    let end = resolve(&day.succ_opt()?.and_hms_opt(0, 0, 0)?)?;
    let seconds_left = (end - base).num_seconds();
    if seconds_left <= 0 {
        return None;
    }
    // A stable draw per account and civil day keeps the UI, worker and restarts
    // in sync. Sample a shorter window near midnight instead of bunching at 23:59:59.
    let slots = (MAX_CHECKIN_DELAY_SECS + 1).min(seconds_left as u64);
    let draw = XxHash64::oneshot(day.num_days_from_ce() as u64, account_id.as_bytes());
    let delay = draw % slots;
    Some(base.timestamp_millis() + delay as i64 * 1_000)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckinStatus {
    Success,
    Already,
    Unconfirmed,
    Inactive,
    AuthenticationRequired,
    RetryableError,
    Error,
    Unknown,
}

impl CheckinStatus {
    pub fn blocks_codebuddy_schedule(self, message: &str) -> bool {
        matches!(self, Self::Inactive | Self::Error)
            || matches!(
                message,
                "invalid_timezone" | "invalid_today_status" | "missing_today_status"
            )
    }
    pub fn confirmed(self) -> bool {
        matches!(self, Self::Success | Self::Already)
    }
    pub fn retryable(self) -> bool {
        matches!(self, Self::Unknown | Self::RetryableError)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckinReceipt {
    pub credit: Option<f64>,
    pub streak_days: Option<u32>,
    pub source: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckinOutcome {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<CheckinReceipt>,
    pub status: CheckinStatus,
    pub at_ms: i64,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AccountCheckin {
    pub international: bool,
    pub observed_zone: Option<String>,
    /// Only set by a successful CodeBuddy status read with no campaign clock.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub beijing_schedule: bool,
    pub principal: String,
    pub enabled: bool,
    pub time: String,
    pub revision: u64,
    pub attempt_day: String,
    pub last_attempt_at: Option<i64>,
    pub last_confirmed_at: Option<i64>,
    pub attempts: u32,
    pub next_retry_at: Option<i64>,
    pub pending: bool,
    pub confirmed_day: Option<String>,
    pub last_result: Option<CheckinOutcome>,
    pub quota_pending: bool,
    pub quota_retry_at: Option<i64>,
    pub quota_attempts: u32,
    pub history: Vec<CheckinOutcome>,
}

impl Default for AccountCheckin {
    fn default() -> Self {
        Self {
            principal: String::new(),
            international: false,
            observed_zone: None,
            beijing_schedule: false,
            enabled: false,
            time: DEFAULT_CHECKIN_TIME.into(),
            revision: 0,
            attempt_day: String::new(),
            last_attempt_at: None,
            last_confirmed_at: None,
            attempts: 0,
            next_retry_at: None,
            pending: false,
            confirmed_day: None,
            last_result: None,
            quota_pending: false,
            quota_retry_at: None,
            quota_attempts: 0,
            history: Vec::new(),
        }
    }
}

impl AccountCheckin {
    pub fn zone(&self) -> Option<chrono_tz::Tz> {
        if self.international {
            self.observed_zone.as_deref()?.parse().ok()
        } else {
            Some(chrono_tz::Asia::Shanghai)
        }
    }
    pub fn schedule_zone(&self) -> Option<chrono_tz::Tz> {
        self.zone().or_else(|| {
            (self.beijing_schedule && self.observed_zone.is_none())
                .then_some(chrono_tz::Asia::Shanghai)
        })
    }
    // UTC partitions the retry budget before the first valid observation.
    pub fn day(&self, now: i64) -> String {
        date_in(self.schedule_zone().unwrap_or(chrono_tz::UTC), now)
    }

    pub(super) fn authentication_recovered(&mut self) {
        if !self.pending
            && self
                .last_result
                .as_ref()
                .is_some_and(|r| r.status == CheckinStatus::AuthenticationRequired)
        {
            // Keep today's attempt budget and historical result. Fresh native
            // credentials allow the scheduler to retry the status query.
            self.next_retry_at = Some(0);
        }
    }

    pub fn matches(&self, account: &Account) -> bool {
        principal(account).as_deref() == Some(&self.principal)
            && international(account) == self.international
            && (!self.beijing_schedule
                || (account.provider_type == ProviderType::CodeBuddyOAuth
                    && self.international
                    && self.observed_zone.is_none()))
    }

    pub fn confirmed_today(&self, now: i64) -> bool {
        if self.beijing_schedule {
            // Suppress repeat submissions in this schedule day. Do not populate
            // confirmed_day with a date the campaign did not establish.
            return self
                .last_result
                .as_ref()
                .is_some_and(|r| r.status.confirmed() && self.day(r.at_ms) == self.day(now));
        }
        self.zone().is_some() && self.confirmed_day.as_deref() == Some(self.day(now).as_str())
    }

    // CodeBuddy learns its schedule from a background status read. A denial
    // or a malformed response still needs a successful recheck before opt-in.
    pub fn can_schedule(&self, account: &Account) -> bool {
        self.schedule_zone().is_some()
            || (account.provider_type == ProviderType::CodeBuddyOAuth
                && self.international
                && self.observed_zone.is_none()
                && !self
                    .last_result
                    .as_ref()
                    .is_some_and(|last| last.status.blocks_codebuddy_schedule(&last.message)))
    }

    // Revision zero includes old manual receipts. Preserve their history and
    // retry budget, and never override an explicit off or a restore fence.
    pub fn policy_enabled(&self, account: &Account, bound: bool) -> bool {
        self.enabled
            || (bound
                && self.revision == 0
                && (!self.international
                    || (account.provider_type == ProviderType::CodeBuddyOAuth
                        && self.can_schedule(account))))
    }

    // The API and worker use the same clock, attempt budget and recovery lease.
    fn next_at(&self, account: &Account, now: i64) -> Option<i64> {
        let today = self.attempt_day == self.day(now);
        let retry = self.next_retry_at;
        let done = self.confirmed_today(now)
            || (today
                && (self.attempts >= CHECKIN_DAILY_ATTEMPTS
                    || (self.last_result.as_ref().is_some_and(|r| {
                        r.message != "operation_cancelled" && r.status != CheckinStatus::Unconfirmed
                    }) && retry.is_none())));
        if today && !done {
            if let Some(at) = retry {
                // Zero signals recovered credentials. Wait until today's
                // scheduled time unless reconciling an uncertain submission.
                if at > 0 || self.pending {
                    return Some(at);
                }
            }
        }
        // Discover the campaign clock without waiting for an editor session.
        // This is a read only. A later worker pass applies the configured time.
        if account.provider_type == ProviderType::CodeBuddyOAuth && self.schedule_zone().is_none() {
            if today && self.attempts >= CHECKIN_DAILY_ATTEMPTS {
                return None;
            }
            return Some(retry.unwrap_or_default().max(now));
        }
        let zone = self.schedule_zone()?;
        let date = if done {
            // A civil day may contain 23 or 25 hours.
            let next = zone
                .timestamp_millis_opt(now)
                .single()?
                .date_naive()
                .succ_opt()?;
            zone.from_local_datetime(&next.and_hms_opt(12, 0, 0)?)
                .earliest()?
                .timestamp_millis()
        } else {
            now
        };
        schedule_in(zone, date, &self.time, &account.id).map(|at| at.max(retry.unwrap_or_default()))
    }

    pub fn due(&self, account: &Account, now: i64) -> bool {
        (self.enabled || self.pending)
            && !account.needs_relogin
            && self.matches(account)
            && self.next_at(account, now).is_some_and(|at| at <= now)
    }

    pub fn begin(&mut self, now: i64) {
        let day = self.day(now);
        if self.attempt_day != day {
            self.attempt_day = day;
            self.attempts = 0;
        }
        self.last_attempt_at = Some(now);
        self.attempts = self.attempts.saturating_add(1);
        self.pending = true;
        self.next_retry_at = Some(now.saturating_add(5 * 60_000));
    }

    pub fn finish(&mut self, result: CheckinOutcome, retry_after_ms: Option<i64>) {
        self.pending = result.status == CheckinStatus::Unknown;
        self.next_retry_at = if result.status.retryable() && self.attempts < CHECKIN_DAILY_ATTEMPTS
        {
            let delay = match self.attempts {
                0 | 1 => 5 * 60_000,
                2 => 15 * 60_000,
                _ => 60 * 60_000,
            };
            Some(
                result
                    .at_ms
                    .saturating_add(delay.max(retry_after_ms.unwrap_or(0))),
            )
        } else {
            None
        };
        if result.status.confirmed() {
            // UTC partitions the retry budget only. A later timezone discovery
            // must not turn an undated receipt into today's confirmation.
            self.confirmed_day = self.zone().map(|zone| date_in(zone, result.at_ms));
            self.last_confirmed_at = Some(result.at_ms);
            self.quota_pending = true;
            self.quota_retry_at = Some(result.at_ms);
            self.quota_attempts = 0;
        }
        self.history
            .retain(|row| row.at_ms >= result.at_ms.saturating_sub(30 * 86_400_000));
        self.history.push(result.clone());
        if self.history.len() > 100 {
            self.history.drain(..self.history.len() - 100);
        }
        self.last_result = Some(result);
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckinView {
    pub schedule_timezone: Option<String>,
    pub history: Vec<CheckinOutcome>,
    pub automatic_supported: bool,
    pub bound: bool,
    pub international: bool,
    pub supported: bool,
    pub reason: Option<&'static str>,
    pub enabled: bool,
    pub time: String,
    pub timezone: String,
    pub effective_enabled: bool,
    pub pause_reason: Option<&'static str>,
    pub next_scheduled_at: Option<i64>,
    pub last_attempt_at: Option<i64>,
    pub last_confirmed_at: Option<i64>,
    pub last_error_code: Option<String>,
    pub attempts_today: u32,
    pub revision: u64,
    pub today_checked_in: bool,
    pub pending: bool,
    pub last_result: Option<CheckinOutcome>,
    pub next_retry_at: Option<i64>,
    pub quota_pending: bool,
}

impl CheckinView {
    pub fn new(account: &Account, record: Option<&AccountCheckin>, bound: bool, now: i64) -> Self {
        let default = AccountCheckin {
            international: international(account),
            ..Default::default()
        };
        let record = record.filter(|r| r.matches(account)).unwrap_or(&default);
        let reason = unsupported_reason(account);
        let enabled = reason.is_none() && record.policy_enabled(account, bound);
        let automatic_supported = reason.is_none() && record.can_schedule(account);
        let pause_reason = reason
            .or((enabled && !automatic_supported).then_some("unknown_timezone"))
            .or((!enabled).then_some("disabled"))
            .or((!bound).then_some("unbound"))
            .or(account.needs_relogin.then_some("needs_relogin"));
        let today = record.attempt_day == record.day(now);
        let next_scheduled_at = if pause_reason.is_some() {
            None
        } else {
            record.next_at(account, now)
        };
        Self {
            supported: reason.is_none(),
            reason: reason.or(account.needs_relogin.then_some("needs_relogin")),
            enabled,
            effective_enabled: pause_reason.is_none(),
            pause_reason,
            next_scheduled_at,
            last_attempt_at: record
                .last_attempt_at
                .or_else(|| record.last_result.as_ref().map(|r| r.at_ms)),
            last_confirmed_at: record.last_confirmed_at.or_else(|| {
                record
                    .history
                    .iter()
                    .rev()
                    .find(|r| r.status.confirmed())
                    .map(|r| r.at_ms)
            }),
            last_error_code: record
                .last_result
                .as_ref()
                .filter(|r| !r.status.confirmed() && r.status != CheckinStatus::Unconfirmed)
                .map(|r| r.message.clone()),
            attempts_today: if today { record.attempts } else { 0 },
            time: record.time.clone(),
            schedule_timezone: record.schedule_zone().map(|z| z.name().to_owned()),
            timezone: record
                .zone()
                .map(|z| z.name().to_string())
                .unwrap_or_default(),
            history: record.history.iter().rev().take(20).cloned().collect(),
            automatic_supported,
            bound,
            international: record.international,
            revision: record.revision,
            today_checked_in: record.confirmed_today(now),
            pending: record.pending,
            last_result: record.last_result.clone(),
            next_retry_at: record.next_retry_at,
            quota_pending: record.quota_pending,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub fn account() -> Account {
        serde_json::from_value(json!({"id":"workbuddy-cn", "providerType":"workbuddy_oauth", "accessToken":"fixture", "scopes":[],
            "profile":{"site":"cn", "uid":"uid-cn", "domain":"www.codebuddy.cn", "enterpriseId":"", "productPlatform":"workbuddy"}})).unwrap()
    }

    #[test]
    fn checkin_product_site_and_personal_scope_are_exact() {
        let mut a = account();
        assert_eq!(unsupported_reason(&a), None);
        a.provider_type = ProviderType::CodeBuddyOAuth;
        assert_eq!(unsupported_reason(&a), Some("invalid_account"));
        a.profile.as_mut().unwrap()["productPlatform"] = json!("CLI");
        assert_eq!(unsupported_reason(&a), Some("unsupported_provider"));
        assert!(!CheckinView::new(&a, None, true, 0).automatic_supported);
        a.profile.as_mut().unwrap()["site"] = json!("intl");
        a.profile.as_mut().unwrap()["domain"] = json!("www.codebuddy.ai");
        assert_eq!(unsupported_reason(&a), None);
        a.profile.as_mut().unwrap()["enterpriseId"] = json!("enterprise");
        assert_eq!(unsupported_reason(&a), Some("unsupported_account"));
        a = account();
        a.profile.as_mut().unwrap()["site"] = json!("intl");
        a.profile.as_mut().unwrap()["domain"] = json!("www.workbuddy.ai");
        a.profile.as_mut().unwrap()["productPlatform"] = json!("workbuddy-ai");
        assert_eq!(unsupported_reason(&a), None);
        assert!(international(&a));
        assert!(!CheckinView::new(&a, None, true, 0).enabled);
    }

    #[test]
    fn checkin_daily_delay_is_stable_and_spreads_accounts_across_the_inclusive_window() {
        let base = chrono::DateTime::parse_from_rfc3339("2026-12-24T09:00:00+08:00")
            .unwrap()
            .timestamp_millis();
        let mut seen = std::collections::BTreeSet::new();
        for n in 0..10_000 {
            let id = format!("account-{n}");
            let at = scheduled_at(base, "09:00", &id).unwrap();
            assert!((base..=base + 600_000).contains(&at));
            assert_eq!(at % 1_000, 0);
            seen.insert(at);
        }
        assert_eq!(seen.len(), 601);
        let id = "workbuddy-cn";
        let at = scheduled_at(base, "09:00", id).unwrap();
        assert_eq!(scheduled_at(base - 1, "09:00", id), Some(at));
        assert_eq!(scheduled_at(at + 1, "09:00", id), Some(at));
        assert_ne!(
            scheduled_at(base + 86_400_000, "09:00", id),
            Some(at + 86_400_000)
        );
    }

    #[test]
    fn checkin_delay_stays_in_the_schedule_day_and_respects_dst() {
        let ms = |s: &str| {
            chrono::DateTime::parse_from_rfc3339(s)
                .unwrap()
                .timestamp_millis()
        };
        use chrono_tz::America::{New_York, Nuuk, Santiago};
        for (zone, time, first, seconds) in [
            (New_York, "23:55", "2026-12-23T23:55:00-05:00", 299),
            (New_York, "23:59", "2026-12-23T23:59:00-05:00", 59),
            (New_York, "02:30", "2026-03-08T03:00:00-04:00", 600),
            (New_York, "01:50", "2026-11-01T01:50:00-04:00", 600),
            (Nuuk, "22:55", "2026-03-28T22:55:00-02:00", 299),
            (Nuuk, "23:55", "2026-10-24T23:55:00-01:00", 600),
            (Santiago, "23:59", "2026-09-05T23:59:00-04:00", 59),
        ] {
            let base = ms(first);
            for n in 0..100 {
                let at = schedule_in(zone, base, time, &format!("acct-{n}")).unwrap();
                assert!((base..=base + seconds * 1_000).contains(&at));
                assert_eq!(date_in(zone, at), date_in(zone, base));
            }
        }
    }

    #[test]
    fn checkin_view_and_worker_share_the_daily_deadline_before_and_after_restart() {
        let mut a = account();
        for (provider, site, platform, domain, zone, base) in [
            (
                ProviderType::WorkBuddyOAuth,
                "cn",
                "workbuddy",
                "www.codebuddy.cn",
                None,
                "2026-12-24T09:00:00+08:00",
            ),
            (
                ProviderType::WorkBuddyOAuth,
                "intl",
                "workbuddy-ai",
                "www.workbuddy.ai",
                Some("America/New_York"),
                "2026-12-24T09:00:00-05:00",
            ),
            (
                ProviderType::CodeBuddyOAuth,
                "intl",
                "CLI",
                "www.codebuddy.ai",
                Some("Asia/Tokyo"),
                "2026-12-24T09:00:00+09:00",
            ),
            (
                ProviderType::CodeBuddyOAuth,
                "intl",
                "CLI",
                "www.codebuddy.ai",
                None,
                "2026-12-24T09:00:00+08:00",
            ),
        ] {
            a.provider_type = provider;
            a.profile = Some(
                json!({"uid":"fixture", "enterpriseId":"", "site":site, "domain":domain, "productPlatform":platform}),
            );
            let base = chrono::DateTime::parse_from_rfc3339(base)
                .unwrap()
                .timestamp_millis();
            let mut record = AccountCheckin {
                principal: principal(&a).unwrap(),
                enabled: true,
                international: site == "intl",
                observed_zone: zone.map(str::to_owned),
                beijing_schedule: site == "intl" && zone.is_none(),
                ..Default::default()
            };
            let view = |record: &AccountCheckin, now| CheckinView::new(&a, Some(record), true, now);
            let before = view(&record, base - 1);
            assert_eq!(before.time, "09:00");
            let at = before.next_scheduled_at.unwrap();
            assert!((base..=base + 600_000).contains(&at));
            record = serde_json::from_value(serde_json::to_value(record).unwrap()).unwrap();
            assert_eq!(view(&record, at - 1).next_scheduled_at, Some(at));
            assert!(!record.due(&a, at - 1));
            assert!(record.due(&a, at));
            record.begin(at);
            record.finish(
                CheckinOutcome {
                    status: CheckinStatus::Success,
                    receipt: None,
                    at_ms: at,
                    message: "checked_in".into(),
                },
                None,
            );
            let tomorrow = view(&record, at).next_scheduled_at.unwrap();
            assert_eq!(
                view(&record, base + 86_400_000).next_scheduled_at,
                Some(tomorrow)
            );
            assert!(!record.due(&a, tomorrow - 1));
            assert!(record.due(&a, tomorrow));
        }
    }

    #[test]
    fn checkin_day_schedule_and_restart_use_shanghai() {
        let a = account();
        let now = chrono::DateTime::parse_from_rfc3339("2026-11-04T01:10:00Z")
            .unwrap()
            .timestamp_millis();
        let mut r = AccountCheckin {
            principal: principal(&a).unwrap(),
            enabled: true,
            ..Default::default()
        };
        assert!(r.due(&a, now));
        assert!(!r.due(&a, now - 11 * 60_000));
        assert_eq!(local_day(now - 10 * 60 * 60_000), "2026-11-03");
        r.begin(now);
        let restored: AccountCheckin =
            serde_json::from_value(serde_json::to_value(&r).unwrap()).unwrap();
        assert!(!restored.due(&a, now));
        assert!(restored.due(&a, now + 5 * 60_000));
        r.finish(
            CheckinOutcome {
                receipt: None,
                status: CheckinStatus::Already,
                at_ms: now,
                message: "already".into(),
            },
            None,
        );
        assert!(!r.due(&a, now + 60 * 60_000));
        assert!(r.due(&a, now + 86_400_000));
        r.enabled = false;
        assert!(!r.due(&a, now + 86_400_000));
    }

    #[test]
    fn checkin_schedule_and_worker_agree_on_recovery_and_cross_midnight_backoff() {
        let a = account();
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-16T08:00:00+08:00")
            .unwrap()
            .timestamp_millis();
        let mut record = AccountCheckin {
            principal: principal(&a).unwrap(),
            enabled: true,
            ..Default::default()
        };
        let view = |r: &AccountCheckin, at| CheckinView::new(&a, Some(r), true, at);
        record.begin(now);
        record.finish(
            CheckinOutcome {
                receipt: None,
                status: CheckinStatus::AuthenticationRequired,
                at_ms: now,
                message: "authentication_required".into(),
            },
            None,
        );
        record.authentication_recovered();
        let scheduled = view(&record, now).next_scheduled_at.unwrap();
        assert!(!record.due(&a, now));
        assert_eq!(Some(scheduled), scheduled_at(now, "09:00", &a.id));
        assert!(record.due(&a, scheduled));
        record.begin(scheduled);
        record.finish(
            CheckinOutcome {
                receipt: None,
                status: CheckinStatus::RetryableError,
                at_ms: scheduled,
                message: "rate_limited".into(),
            },
            Some(26 * 3_600_000),
        );
        let next_day = scheduled + 86_400_000;
        assert!(!record.due(&a, next_day));
        assert_eq!(
            view(&record, next_day).next_scheduled_at,
            record.next_retry_at
        );
        assert!(record.due(&a, record.next_retry_at.unwrap()));
    }

    #[test]
    fn checkin_retries_are_bounded_and_terminal_states_are_quiet() {
        let a = account();
        let now = 1_794_000_000_000;
        let mut r = AccountCheckin {
            principal: principal(&a).unwrap(),
            enabled: true,
            ..Default::default()
        };
        for n in 1..=CHECKIN_DAILY_ATTEMPTS {
            r.begin(now);
            r.finish(
                CheckinOutcome {
                    receipt: None,
                    status: CheckinStatus::Unknown,
                    at_ms: now,
                    message: "unknown".into(),
                },
                Some(7_200_000),
            );
            assert_eq!(
                r.next_retry_at,
                (n < CHECKIN_DAILY_ATTEMPTS).then_some(now + 7_200_000)
            );
        }
        assert!(!r.due(&a, now + 7_200_001));
        for status in [
            CheckinStatus::Inactive,
            CheckinStatus::Error,
            CheckinStatus::AuthenticationRequired,
        ] {
            r.attempts = 1;
            r.finish(
                CheckinOutcome {
                    receipt: None,
                    status,
                    at_ms: now,
                    message: "terminal".into(),
                },
                None,
            );
            assert_eq!(r.next_retry_at, None);
        }
        for bad in ["9:00", "24:00", "12:60", "12:0x", "你好"] {
            assert!(!valid_time(bad));
        }
        assert!(valid_time("09:00"));
    }
}
