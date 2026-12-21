//! Display-only Buddy billing evidence. Never use request credits as quota capacity.
use chrono::{DateTime, Datelike, Months, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::store::{Account, AccountQuota, AccountQuotaTier};
use crate::domain::codebuddy::{CodeBuddyAccountProfile, CodeBuddySite};
use crate::domain::providers::model::ProviderType;

/// Whitelisted account-wide aggregates; request/model details stay on the Server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuddyOfficialUsageSummary {
    pub status: String,
    pub source: String,
    pub scope: String,
    pub timezone: String,
    pub collected_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_today: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage7_days: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_this_month: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_total: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_count: Option<u64>,
}

fn billing_day(site: CodeBuddySite, ms: i64) -> Option<NaiveDate> {
    let tz = match site {
        CodeBuddySite::Cn => chrono_tz::Asia::Shanghai,
        CodeBuddySite::Intl => chrono_tz::UTC,
    };
    Some(
        chrono::DateTime::from_timestamp_millis(ms)?
            .with_timezone(&tz)
            .date_naive(),
    )
}

/// The TTL alone cannot validate "today" across a site-local midnight.
/// Failure snapshots may omit a range, successful scans must include it.
pub(crate) fn usage_is_current(site: CodeBuddySite, usage: &Value, now_ms: i64) -> bool {
    let Some(at) = usage
        .get("collectedAt")
        .and_then(Value::as_i64)
        .filter(|&ms| ms > 0 && ms <= now_ms)
    else {
        return false;
    };
    let Some(day) = billing_day(site, now_ms) else {
        return false;
    };
    if billing_day(site, at) != Some(day) {
        return false;
    }
    match usage.get("rangeEnd") {
        Some(Value::String(end)) => *end == day.to_string(),
        None => usage.get("status").and_then(Value::as_str) == Some("unavailable"),
        _ => false,
    }
}

pub fn buddy_official_usage_summary(account: &Account) -> Option<BuddyOfficialUsageSummary> {
    buddy_official_usage_summary_from_quota(account, account.quota.as_ref())
}

pub fn buddy_official_usage_summary_from_quota(
    account: &Account,
    quota: Option<&AccountQuota>,
) -> Option<BuddyOfficialUsageSummary> {
    buddy_official_usage_summary_at(account, quota, crate::infra::time::now_ms() as i64)
}

pub(crate) fn buddy_official_usage_summary_at(
    account: &Account,
    quota: Option<&AccountQuota>,
    now_ms: i64,
) -> Option<BuddyOfficialUsageSummary> {
    if !account.provider_type.is_buddy_oauth() {
        return None;
    }
    let profile =
        CodeBuddyAccountProfile::parse_for(account.provider_type, account.profile.as_ref()).ok()?;
    let usage = quota?.extra_usage.as_ref()?.get("codeBuddyOfficialUsage")?;
    let collected_at = usage.get("collectedAt")?.as_i64().filter(|at| *at > 0)?;
    chrono::DateTime::from_timestamp_millis(collected_at)?;
    let mut summary = BuddyOfficialUsageSummary {
        status: "unavailable".into(),
        source: "buddy_official_request_usage".into(),
        scope: "account".into(),
        timezone: match profile.site {
            CodeBuddySite::Cn => "Asia/Shanghai",
            CodeBuddySite::Intl => "UTC",
        }
        .into(),
        collected_at,
        range_start: None,
        range_end: None,
        usage_today: None,
        usage7_days: None,
        usage_this_month: None,
        usage_total: None,
        request_count: None,
    };
    if usage.get("status").and_then(Value::as_str) != Some("complete")
        || !usage_is_current(profile.site, usage, now_ms)
    {
        return Some(summary);
    }
    let number = |key: &str| {
        usage
            .get(key)?
            .as_f64()
            .filter(|n| n.is_finite() && *n >= 0.0)
    };
    let complete = || {
        let start = usage.get("rangeStart")?.as_str()?;
        let end = usage.get("rangeEnd")?.as_str()?;
        if start.len() != 10 || end.len() != 10 {
            return None;
        }
        let first = NaiveDate::parse_from_str(start, "%Y-%m-%d").ok()?;
        let last = NaiveDate::parse_from_str(end, "%Y-%m-%d").ok()?;
        if !(0..=30).contains(&(last - first).num_days()) {
            return None;
        }
        Some((
            start.to_string(),
            end.to_string(),
            number("usageToday")?,
            number("usage7Days")?,
            number("usageThisMonth")?,
            number("usageTotal")?,
            usage.get("requestCount")?.as_u64()?,
        ))
    };
    if let Some((start, end, today, week, month, total, count)) = complete() {
        summary.status = "complete".into();
        summary.range_start = Some(start);
        summary.range_end = Some(end);
        summary.usage_today = Some(today);
        summary.usage7_days = Some(week);
        summary.usage_this_month = Some(month);
        summary.usage_total = Some(total);
        summary.request_count = Some(count);
    }
    Some(summary)
}

/// Read deadlines from the same snapshot, including already-persisted accounts.
pub fn buddy_package_expires_at(account: &Account, tier: &AccountQuotaTier) -> Option<i64> {
    buddy_package_expires_at_from_quota(account, account.quota.as_ref(), tier)
}

pub fn buddy_package_expires_at_from_quota(
    account: &Account,
    quota: Option<&AccountQuota>,
    tier: &AccountQuotaTier,
) -> Option<i64> {
    let package = matched_package(account, quota?, tier)?;
    let at = package.get("expiresAt")?.as_i64().filter(|at| *at > 0)?;
    DateTime::from_timestamp_millis(at)?;
    Some(at)
}

fn matched_package<'a>(
    account: &Account,
    quota: &'a AccountQuota,
    tier: &AccountQuotaTier,
) -> Option<&'a Value> {
    if !account.provider_type.is_buddy_oauth() {
        return None;
    }
    let index = tier
        .name
        .strip_prefix("codebuddy_package_")?
        .parse::<usize>()
        .ok()?
        .checked_sub(1)?;
    let package = quota
        .extra_usage
        .as_ref()?
        .pointer("/codeBuddyBilling/packages")?
        .as_array()?
        .get(index)?;
    let package_label = package
        .get("packageName")
        .and_then(Value::as_str)
        .or_else(|| package.get("subProductCode").and_then(Value::as_str));
    // A mismatched or stale package array cannot supply another grant's deadline.
    if tier.limit.is_none()
        || tier
            .label
            .as_deref()
            .is_none_or(|label| label.trim().is_empty())
        || package.get("capacitySize").and_then(Value::as_f64) != tier.limit
        || package_label != tier.label.as_deref()
    {
        return None;
    }
    Some(package)
}

/// Presentation only. The underlying reset and grant expiry stay unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuddyCreditBoundary {
    pub kind: BuddyCreditBoundaryKind,
    pub at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BuddyCreditBoundaryKind {
    Reset,
    CycleEnd,
    EstimatedReset,
}

pub(crate) fn codebuddy_billing_timestamp_ms(value: &str) -> Option<i64> {
    let value = value.trim();
    if let Ok(number) = value.parse::<i64>() {
        if number < 0 {
            return None;
        }
        return Some(if number < 10_000_000_000 {
            number.saturating_mul(1_000)
        } else {
            number
        });
    }
    DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|value| value.timestamp_millis())
        .or_else(|| {
            NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S")
                .ok()
                .and_then(|value| {
                    chrono::TimeZone::from_local_datetime(&chrono_tz::Asia::Shanghai, &value)
                        .single()
                })
                .map(|value| value.timestamp_millis())
        })
}

fn is_month_start(at: DateTime<Utc>) -> bool {
    let local = at.with_timezone(&chrono_tz::Asia::Shanghai);
    local.day() == 1 && local.time() == chrono::NaiveTime::MIN
}

pub(crate) fn buddy_credit_boundary(
    account: &Account,
    quota: &AccountQuota,
    tier: &AccountQuotaTier,
    queried_at: Option<i64>,
) -> Option<BuddyCreditBoundary> {
    use BuddyCreditBoundaryKind::*;
    if account.provider_type != ProviderType::CodeBuddyOAuth
        || !quota.success
        || tier.source.as_deref() != Some("codebuddy_billing_resource_v2")
        || tier
            .scope
            .as_deref()
            .is_some_and(|scope| scope != "account")
        || tier.unit.as_deref() != Some("credits")
    {
        return None;
    }

    let package = matched_package(account, quota, tier)?;
    let remaining = package.get("capacityRemain")?.as_f64()?;
    let limit = tier.limit?;
    let used = tier.used?;
    if package.get("subProductCode")?.as_str()? != "TCACA_code_035_ArVxJcGDsm"
        || package.get("capacityUnit")?.as_str()? != "credits"
        || !(0.0..=limit).contains(&remaining)
        || !(0.0..=limit).contains(&used)
        || (limit - remaining - used).abs() > f64::EPSILON * limit.max(1.0)
        || CodeBuddyAccountProfile::parse_for(account.provider_type, account.profile.as_ref())
            .ok()?
            .site
            != CodeBuddySite::Intl
    {
        return None;
    }
    let (kind, at) = match (tier.resets_at, package.get("cycleEndTime")) {
        (Some(ms), Some(Value::String(raw)))
            if ms > 0 && codebuddy_billing_timestamp_ms(raw) == Some(ms) =>
        {
            let end = DateTime::from_timestamp_millis(ms)?;
            let next = end.checked_add_signed(chrono::Duration::seconds(1))?;
            // This monthly grant reports either the last included second or the new month.
            if is_month_start(end) {
                (Reset, end)
            } else if is_month_start(next) {
                (Reset, next)
            } else {
                (CycleEnd, end)
            }
        }
        (None, None | Some(Value::Null)) => {
            // Anchor the estimate to this bill. Republishing an old snapshot must
            // never roll its balance forward at midnight.
            let collected = DateTime::from_timestamp_millis(queried_at.filter(|at| *at > 0)?)?;
            let tz = chrono_tz::Asia::Shanghai;
            let start = collected
                .with_timezone(&tz)
                .date_naive()
                .with_day(1)?
                .checked_add_months(Months::new(1))?
                .and_hms_opt(0, 0, 0)?;
            (
                EstimatedReset,
                tz.from_local_datetime(&start).single()?.with_timezone(&Utc),
            )
        }
        _ => return None,
    };
    Some(BuddyCreditBoundary {
        kind,
        at: at.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
    })
}

pub fn buddy_package_label(account: &Account, tier: &AccountQuotaTier) -> Option<String> {
    if !account.provider_type.is_buddy_oauth() {
        return None;
    }
    tier.label
        .as_deref()
        .map(str::trim)
        .filter(|label| {
            !label.is_empty() && label.len() <= 256 && !label.chars().any(char::is_control)
        })
        .map(str::to_string)
        .or_else(|| {
            let index = tier
                .name
                .strip_prefix("codebuddy_package_")?
                .parse::<usize>()
                .ok()?;
            let product = if account.provider_type.as_str() == "workbuddy_oauth" {
                "WorkBuddy"
            } else {
                "CodeBuddy"
            };
            Some(format!("{product} package {index}"))
        })
}

pub fn buddy_quota_visual(account: &Account) -> Option<Value> {
    if !account.provider_type.is_buddy_oauth() {
        return None;
    }
    let quota = account.quota.as_ref()?;
    let queried_at =
        super::claude_quota::projected_quota_queried_at(quota, account.quota_refreshed_at);
    Some(json!({
        "success": quota.success,
        "plan": quota.credential_message,
        "queriedAt": queried_at,
        "tiers": quota.tiers.iter().map(|tier| json!({
            "tier": tier, "expiresAt": buddy_package_expires_at(account, tier),
            "buddyCreditBoundary": buddy_credit_boundary(account, quota, tier, queried_at)
        })).collect::<Vec<_>>(),
        "providerUsage": buddy_official_usage_summary(account),
    }))
}

#[cfg(test)]
pub(crate) fn test_buddy_account(
    product: crate::domain::providers::model::ProviderType,
    site: CodeBuddySite,
) -> Account {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/buddy-quota-presentation-v1.json"
    ))
    .unwrap();
    let domain = match site {
        CodeBuddySite::Cn => "www.codebuddy.cn",
        CodeBuddySite::Intl if product.as_str() == "workbuddy_oauth" => "www.workbuddy.ai",
        CodeBuddySite::Intl => "www.codebuddy.ai",
    };
    let platform = crate::domain::codebuddy::buddy_product_policy(product, site)
        .unwrap()
        .auth_platform;
    let tiers = fixture["tiers"].as_array().unwrap().iter().enumerate().map(|(index, tier)| json!({
        "name": format!("codebuddy_package_{}", index + 1), "label": tier["label"],
        "utilization": tier["utilization"].as_f64().unwrap() / 100.0,
        "used": tier["used"], "limit": tier["limit"], "unit": "credits",
        "resetsAt": chrono::DateTime::parse_from_rfc3339(tier["resetsAt"].as_str().unwrap()).unwrap().timestamp_millis(),
        "source": tier["source"],
    })).collect::<Vec<_>>();
    let packages = fixture["tiers"].as_array().unwrap().iter().map(|tier| json!({
        "packageName": tier["label"], "capacitySize": tier["limit"],
        "expiresAt": chrono::DateTime::parse_from_rfc3339(tier["expiresAt"].as_str().unwrap()).unwrap().timestamp_millis(),
    })).collect::<Vec<_>>();
    serde_json::from_value(json!({
        "id": "buddy-fixture", "providerType": product.as_str(), "authIdentityGeneration":1,
        "accessToken":"fixture-access", "refreshToken":"fixture-refresh",
        "profile": {"site": if site == CodeBuddySite::Cn {"cn"} else {"intl"},
            "domain":domain,"uid":"fixture-uid","productPlatform":platform},
        "quotaRefreshedAt":fixture["queriedAt"],
        "quota":{"success":true,"credentialMessage":fixture["plan"],"tiers":tiers,
            "extraUsage":{"codeBuddyBilling":{"packages":packages},"codeBuddyOfficialUsage":fixture["providerUsage"]}}
    })).unwrap()
}

#[cfg(test)]
pub(crate) fn current_buddy_account(
    product: crate::domain::providers::model::ProviderType,
    site: CodeBuddySite,
) -> Account {
    let mut account = test_buddy_account(product, site);
    let usage = &mut account
        .quota
        .as_mut()
        .unwrap()
        .extra_usage
        .as_mut()
        .unwrap()["codeBuddyOfficialUsage"];
    let now = crate::infra::time::now_ms() as i64;
    let today = billing_day(site, now).unwrap();
    usage["collectedAt"] = json!(now);
    usage["rangeStart"] = json!((today - chrono::Duration::days(30)).to_string());
    usage["rangeEnd"] = json!(today.to_string());
    account
}

#[cfg(test)]
pub(crate) fn intl_monthly_account() -> Account {
    let mut account = test_buddy_account(ProviderType::CodeBuddyOAuth, CodeBuddySite::Intl);
    account.quota_refreshed_at = Some(1797820186598);
    let quota = account.quota.as_mut().unwrap();
    quota.credential_message = Some("Free Plan Subscription".into());
    quota.tiers = vec![AccountQuotaTier {
        name: "codebuddy_package_1".into(),
        label: quota.credential_message.clone(),
        source: Some("codebuddy_billing_resource_v2".into()),
        limit: Some(100.0),
        used: Some(100.0 - 98.56),
        utilization: Some((100.0 - 98.56) / 100.0),
        unit: Some("credits".into()),
        resets_at: Some(1798732799000),
        ..Default::default()
    }];
    quota.extra_usage = Some(
        json!({"source":"codebuddy_billing_resource_v2","codeBuddyBilling":{"packages":[{
            "packageName":"Free Plan Subscription","subProductCode":"TCACA_code_035_ArVxJcGDsm",
            "capacitySize":100,"capacityRemain":98.56,"capacityUnit":"credits",
            "expiresAt":2054194615000i64,"cycleEndTime":"2026-12-31 23:59:59"
        }]}}),
    );
    account
}

#[cfg(test)]
mod tests {
    #[test]
    fn buddy_official_usage_expires_at_local_midnight_even_in_ttl() {
        for (site, boundary) in [
            (CodeBuddySite::Cn, "2026-12-31T16:00:00Z"),
            (CodeBuddySite::Intl, "2027-01-01T00:00:00Z"),
        ] {
            let now = chrono::DateTime::parse_from_rfc3339(boundary)
                .unwrap()
                .timestamp_millis();
            let mut usage =
                json!({"collectedAt":now-1,"rangeEnd":"2026-12-31","status":"complete"});
            assert!(usage_is_current(site, &usage, now - 1));
            assert!(!usage_is_current(site, &usage, now));
            usage["collectedAt"] = json!(now);
            assert!(!usage_is_current(site, &usage, now));
            usage["rangeEnd"] = json!("2027-01-01");
            assert!(usage_is_current(site, &usage, now));
            assert!(!usage_is_current(site, &usage, now - 1));
        }
    }
    use super::*;
    use crate::domain::providers::model::ProviderType;

    #[test]
    fn buddy_monthly_uses_observed_cycles_before_estimation_and_never_rolls_a_stale_bill() {
        let a = intl_monthly_account();
        let check = |cycle: Option<&str>, observed: Option<&str>| {
            let mut q = a.quota.clone().unwrap();
            q.tiers[0].resets_at = cycle.and_then(codebuddy_billing_timestamp_ms);
            q.extra_usage.as_mut().unwrap()["codeBuddyBilling"]["packages"][0]["cycleEndTime"] =
                json!(cycle);
            buddy_credit_boundary(
                &a,
                &q,
                &q.tiers[0],
                observed.and_then(codebuddy_billing_timestamp_ms),
            )
            .map(|b| (b.kind, b.at))
        };
        use BuddyCreditBoundaryKind::*;
        for actual in [
            "2026-12-31 23:59:59",
            "2027-01-01T00:00:00+08:00",
            "1798732800",
        ] {
            assert_eq!(
                check(Some(actual), None),
                Some((Reset, "2026-12-31T16:00:00Z".into()))
            );
        }
        assert_eq!(
            check(Some("2026-12-28T12:00:00Z"), None),
            Some((CycleEnd, "2026-12-28T12:00:00Z".into()))
        );
        for (bill, expected) in [
            ("2028-02-29 23:59:59", "2028-02-29T16:00:00Z"),
            ("2026-12-01 00:00:00", "2026-12-31T16:00:00Z"),
            ("2026-12-31T16:00:00Z", "2027-01-31T16:00:00Z"),
        ] {
            assert_eq!(
                check(None, Some(bill)),
                Some((EstimatedReset, expected.into()))
            );
        }
        assert!(check(None, None).is_none());
        assert!(check(Some("invalid"), Some("2026-12-01 00:00:00")).is_none());
    }

    #[test]
    fn buddy_monthly_requires_intl_codebuddy_and_matching_package_evidence() {
        let a = intl_monthly_account();
        let q = a.quota.as_ref().unwrap();
        let eligible = |account: &Account, q: &AccountQuota| {
            buddy_credit_boundary(account, q, &q.tiers[0], account.quota_refreshed_at).is_some()
        };
        assert!(eligible(&a, q));
        assert!(!eligible(
            &test_buddy_account(ProviderType::CodeBuddyOAuth, CodeBuddySite::Cn),
            q
        ));
        assert!(!eligible(
            &test_buddy_account(ProviderType::WorkBuddyOAuth, CodeBuddySite::Intl),
            q
        ));
        for (key, value) in [
            ("subProductCode", json!("TCACA_code_006_DbXS0lrypC")),
            ("capacityRemain", json!(0)),
            ("cycleEndTime", Value::Null),
            ("packageName", json!("Other")),
            ("capacitySize", json!(250)),
        ] {
            let mut mismatch = q.clone();
            mismatch.extra_usage.as_mut().unwrap()["codeBuddyBilling"]["packages"][0][key] = value;
            assert!(!eligible(&a, &mismatch), "{key}");
        }
        let mut legacy = q.clone();
        legacy.tiers[0].source = Some("codebuddy_billing_resource".into());
        assert!(!eligible(&a, &legacy));
    }

    #[test]
    fn buddy_usage_projection_is_product_site_scoped_and_never_copies_private_details() {
        for product in [ProviderType::WorkBuddyOAuth, ProviderType::CodeBuddyOAuth] {
            for site in [CodeBuddySite::Cn, CodeBuddySite::Intl] {
                let mut account = current_buddy_account(product, site);
                let usage = &mut account
                    .quota
                    .as_mut()
                    .unwrap()
                    .extra_usage
                    .as_mut()
                    .unwrap()["codeBuddyOfficialUsage"];
                usage["requests"] =
                    json!([{"prompt":"private-prompt","requestId":"private-request"}]);
                usage["models"] = json!([{"accountId":"private-identity"}]);
                usage["error"] = json!("private-upstream-error");
                let summary = buddy_official_usage_summary(&account).unwrap();
                assert_eq!(
                    summary.timezone,
                    if site == CodeBuddySite::Cn {
                        "Asia/Shanghai"
                    } else {
                        "UTC"
                    }
                );
                assert_eq!(summary.usage_today, Some(0.45));
                assert_eq!(summary.request_count, Some(132));
                let wire = serde_json::to_string(&summary).unwrap();
                assert!(!wire.contains("private"));
                assert!(wire.contains("\"usage7Days\":0.45"));
            }
        }
        let mut other = test_buddy_account(ProviderType::WorkBuddyOAuth, CodeBuddySite::Cn);
        other.provider_type = ProviderType::CodexOAuth;
        assert!(buddy_official_usage_summary(&other).is_none());
    }

    #[test]
    fn buddy_usage_missing_or_invalid_evidence_is_unavailable_not_zero() {
        for (key, value) in [
            ("usageToday", json!(-1)),
            ("usage7Days", Value::Null),
            ("rangeStart", json!("2026-11-04")),
            ("rangeEnd", json!("2027-12-31")),
            ("requestCount", json!(-1)),
            ("status", json!("unavailable")),
        ] {
            let mut account = test_buddy_account(ProviderType::WorkBuddyOAuth, CodeBuddySite::Cn);
            account
                .quota
                .as_mut()
                .unwrap()
                .extra_usage
                .as_mut()
                .unwrap()["codeBuddyOfficialUsage"][key] = value;
            let summary = buddy_official_usage_summary(&account).unwrap();
            assert_eq!(summary.status, "unavailable", "{key}");
            assert!(summary.usage_today.is_none());
            assert!(summary.request_count.is_none());
        }
    }

    #[test]
    fn buddy_package_deadlines_recover_from_existing_snapshot_and_reject_mismatches() {
        let mut account = test_buddy_account(ProviderType::WorkBuddyOAuth, CodeBuddySite::Cn);
        let tier = account.quota.as_ref().unwrap().tiers[0].clone();
        assert_eq!(
            buddy_package_expires_at(&account, &tier),
            Some(1796203104000)
        );
        assert_eq!(
            buddy_package_label(&account, &tier).as_deref(),
            Some("CodeBuddy个人版拉新权益包")
        );
        account
            .quota
            .as_mut()
            .unwrap()
            .extra_usage
            .as_mut()
            .unwrap()["codeBuddyBilling"]["packages"][0]["capacitySize"] = json!(999);
        assert!(buddy_package_expires_at(&account, &tier).is_none());
        let no_label = AccountQuotaTier {
            label: None,
            ..tier
        };
        assert_eq!(
            buddy_package_label(&account, &no_label).as_deref(),
            Some("WorkBuddy package 1")
        );
        let mut account = test_buddy_account(ProviderType::WorkBuddyOAuth, CodeBuddySite::Cn);
        let package = &mut account
            .quota
            .as_mut()
            .unwrap()
            .extra_usage
            .as_mut()
            .unwrap()["codeBuddyBilling"]["packages"][0];
        package["subProductCode"] = package["packageName"].clone();
        package["packageName"] = Value::Null;
        let tier = &account.quota.as_ref().unwrap().tiers[0];
        assert_eq!(
            buddy_package_expires_at(&account, tier),
            Some(1796203104000)
        );
    }
}
