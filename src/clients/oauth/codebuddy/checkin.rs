//! Reviewed WorkBuddy account-maintenance protocol. Never used by inference.
use super::*;
use crate::domain::accounts::checkin::{international, CheckinReceipt};
use crate::domain::accounts::checkin::{unsupported_reason, CheckinStatus};

const STATUS_PATH: &str = "/v2/billing/meter/checkin-activity-status";
const OLD_STATUS_PATH: &str = "/v2/billing/meter/checkin-status";
const SUBMIT_PATH: &str = "/v2/billing/meter/daily-checkin";

#[derive(Debug, Clone)]
pub(crate) struct CheckinFailure {
    pub status: CheckinStatus,
    // Fixed diagnostic keys only: upstream bodies may contain account secrets.
    pub message: &'static str,
    pub retry_after_ms: Option<i64>,
}

impl CheckinFailure {
    pub(crate) fn new(status: CheckinStatus, message: &'static str) -> Self {
        Self {
            status,
            message,
            retry_after_ms: None,
        }
    }
}

fn uncertain(submit: bool, message: &'static str) -> CheckinFailure {
    CheckinFailure::new(
        if submit {
            CheckinStatus::Unknown
        } else {
            CheckinStatus::RetryableError
        },
        message,
    )
}

pub(super) fn retry_after(value: Option<&str>, now: i64) -> Option<i64> {
    let value = value?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(seconds.min(i64::MAX as u64 / 1_000) as i64 * 1_000);
    }
    let time = httpdate::parse_http_date(value)
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some(
        (time.as_millis().min(i64::MAX as u128) as i64)
            .saturating_sub(now)
            .max(0),
    )
}

fn classify(http: StatusCode, body: &[u8], submit: bool) -> Result<Value, CheckinFailure> {
    // An entitlement rejection or a rate limit may be wrapped in HTTP 401.
    // Neither condition can be resolved by rotating the account credential.
    let parsed = serde_json::from_slice::<Value>(body);
    let business = parsed.as_ref().ok().and_then(buddy_business_code);
    if matches!(business, Some(12_005 | 11_212 | 11_216))
        || business.is_some_and(|code| buddy_business_status(code) == StatusCode::FORBIDDEN)
        || http == StatusCode::FORBIDDEN
    {
        return Err(CheckinFailure::new(CheckinStatus::Error, "access_denied"));
    }
    if business.is_some_and(|code| buddy_business_status(code) == StatusCode::TOO_MANY_REQUESTS) {
        return Err(CheckinFailure::new(
            CheckinStatus::RetryableError,
            "rate_limited",
        ));
    }
    if http == StatusCode::UNAUTHORIZED {
        return Err(CheckinFailure::new(
            CheckinStatus::AuthenticationRequired,
            "authentication_required",
        ));
    }
    if http == StatusCode::TOO_MANY_REQUESTS {
        return Err(CheckinFailure::new(
            CheckinStatus::RetryableError,
            "rate_limited",
        ));
    }
    if http.is_server_error() || http == StatusCode::REQUEST_TIMEOUT {
        return Err(uncertain(submit, "upstream_unavailable"));
    }
    let value = parsed.map_err(|_| uncertain(submit, "invalid_response"))?;
    let code = value
        .get("code")
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
        .ok_or_else(|| uncertain(submit, "missing_business_code"))?;
    // Explicit authentication signals only; activity expiry is not token expiry.
    let message = string_at(&value, &["/message", "/msg"])
        .unwrap_or_default()
        .to_lowercase();
    if message.contains("captcha") || message.contains("验证码") {
        return Err(CheckinFailure::new(
            CheckinStatus::Error,
            "verification_required",
        ));
    }
    if code == 403 {
        return Err(CheckinFailure::new(CheckinStatus::Error, "access_denied"));
    }
    if code == 401
        || message.contains("token expired")
        || message.contains("token已过期")
        || message.contains("token失效")
        || message.contains("请重新登录")
    {
        return Err(CheckinFailure::new(
            CheckinStatus::AuthenticationRequired,
            "authentication_required",
        ));
    }
    if (http.is_success() || http == StatusCode::BAD_REQUEST)
        && (message.contains("已签到")
            || message.contains("already checked in")
            || message.contains("already signed in"))
    {
        return Err(CheckinFailure::new(
            CheckinStatus::Already,
            "already_checked_in",
        ));
    }
    if message.contains("签到活动未开启")
        || message.contains("签到活动已过期")
        || message.contains("签到活动未开放")
        || message.contains("check-in activity is inactive")
        || message.contains("checkin activity is inactive")
    {
        return Err(CheckinFailure::new(
            CheckinStatus::Inactive,
            "activity_inactive",
        ));
    }
    if !http.is_success() || !matches!(code, 0 | 200) {
        return Err(CheckinFailure::new(
            CheckinStatus::Error,
            "upstream_rejected",
        ));
    }
    Ok(value.get("data").cloned().unwrap_or(Value::Null))
}

async fn request(
    http: &reqwest::Client,
    account: &Account,
    path: &str,
    submit: bool,
) -> Result<(StatusCode, Vec<u8>, Option<i64>), CheckinFailure> {
    if unsupported_reason(account).is_some() {
        return Err(CheckinFailure::new(
            CheckinStatus::Error,
            "unsupported_account",
        ));
    }
    let profile =
        CodeBuddyAccountProfile::parse_for(account.provider_type, account.profile.as_ref())
            .map_err(|_| CheckinFailure::new(CheckinStatus::Error, "invalid_account"))?;
    let token = profile_access_token(account).map_err(|_| {
        CheckinFailure::new(
            CheckinStatus::AuthenticationRequired,
            "authentication_required",
        )
    })?;
    let site_origin = if profile.site == CodeBuddySite::Intl {
        "https://www.workbuddy.ai"
    } else {
        "https://www.codebuddy.cn"
    };
    // Check-in has its own reviewed origin; never use an account-supplied URL.
    #[allow(unused_mut)]
    let mut origin = Url::parse(site_origin).expect("constant origin");
    #[cfg(test)]
    if let Some(url) = account
        .raw
        .as_ref()
        .and_then(|r| r.get("testWorkBuddyCheckinBaseUrl"))
        .and_then(Value::as_str)
    {
        let test_url = Url::parse(url)
            .map_err(|_| CheckinFailure::new(CheckinStatus::Error, "invalid_test_origin"))?;
        if test_url.scheme() != "http"
            || !test_url
                .host_str()
                .is_some_and(|h| h == "127.0.0.1" || h == "[::1]")
        {
            return Err(CheckinFailure::new(
                CheckinStatus::Error,
                "invalid_test_origin",
            ));
        }
        origin = test_url;
    }
    let identity = buddy_product_policy(account.provider_type, profile.site)
        .map_err(|_| CheckinFailure::new(CheckinStatus::Error, "unsupported_account"))?
        .client_identity;
    let builder = http
        .post(origin.join(path).expect("constant path"))
        .header("Origin", site_origin)
        .header("Referer", format!("{site_origin}/"))
        .json(&json!({}));
    let mut response = authenticated_request(
        identity,
        builder,
        token,
        &profile.uid,
        None,
        &profile.domain,
    )
    .timeout(REQUEST_TIMEOUT)
    .send()
    .await
    .map_err(|_| uncertain(submit, "request_failed"))?;
    let status = response.status();
    let delay = retry_after(
        response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|h| h.to_str().ok()),
        crate::infra::time::now_ms() as i64,
    );
    let body =
        crate::infra::http::read_response_body_limited(&mut response, MAX_RESPONSE_BODY_BYTES)
            .await
            .map_err(|_| {
                let mut error = uncertain(submit, "response_unavailable");
                error.retry_after_ms = delay;
                error
            })?;
    Ok((status, body.to_vec(), delay))
}

pub(crate) async fn query_checkin_status(
    http: &reqwest::Client,
    account: &Account,
) -> Result<(bool, Option<String>, CheckinReceipt), CheckinFailure> {
    let mut response = request(http, account, STATUS_PATH, false).await?;
    // Only an HTTP route miss justifies falling back to the older route.
    if !international(account) && response.0 == StatusCode::NOT_FOUND {
        response = request(http, account, OLD_STATUS_PATH, false).await?;
    }
    let data = classify(response.0, &response.1, false).map_err(|mut e| {
        e.retry_after_ms = response.2;
        e
    })?;
    if ["active", "in_period", "is_active"]
        .iter()
        .any(|k| data.get(k).is_some_and(|v| v != true))
    {
        return Err(CheckinFailure::new(
            CheckinStatus::Inactive,
            "activity_inactive",
        ));
    }
    if ["requires_captcha", "require_verify"]
        .iter()
        .any(|k| data.get(k).is_some_and(|v| v != false))
        || data.get("eligible").is_some_and(|v| v != true)
    {
        return Err(CheckinFailure::new(
            CheckinStatus::Error,
            "verification_required",
        ));
    }
    if data
        .get("timezone")
        .zip(data.get("timeZone"))
        .is_some_and(|(a, b)| a != b)
    {
        return Err(uncertain(false, "invalid_timezone"));
    }
    let a = data.get("today_checked_in");
    let b = data.get("todayCheckedIn");
    if a.is_some_and(|v| !v.is_boolean())
        || b.is_some_and(|v| !v.is_boolean())
        || a.zip(b).is_some_and(|(a, b)| a != b)
    {
        return Err(uncertain(false, "invalid_today_status"));
    }
    let checked = a
        .or(b)
        .and_then(Value::as_bool)
        .ok_or_else(|| uncertain(false, "missing_today_status"))?;
    let zone = data
        .get("timezone")
        .or_else(|| data.get("timeZone"))
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<chrono_tz::Tz>().ok())
        .map(|z| z.name().to_owned());
    Ok((checked, zone, receipt(&data, false)))
}

fn receipt(data: &Value, submitted: bool) -> CheckinReceipt {
    let consistent = |keys: &[&str]| -> Option<f64> {
        let mut result = None;
        for value in keys.iter().filter_map(|k| data.get(*k)) {
            let n = value
                .as_f64()
                .or_else(|| value.as_str()?.parse::<f64>().ok())?;
            if !n.is_finite() || n < 0. || result.is_some_and(|prev| prev != n) {
                return None;
            }
            result = Some(n);
        }
        result
    };
    CheckinReceipt {
        credit: if submitted {
            consistent(&["credit", "points", "creditAmount"])
        } else {
            None
        },
        streak_days: consistent(&["streakDays", "streak_days", "streak", "continuityDays"])
            .filter(|n| n.fract() == 0. && *n <= u32::MAX as f64)
            .map(|n| n as u32),
        source: if submitted { "submit" } else { "status" }.into(),
    }
}

pub(crate) async fn submit_checkin(
    http: &reqwest::Client,
    account: &Account,
) -> Result<CheckinReceipt, CheckinFailure> {
    let (status, body, delay) = request(http, account, SUBMIT_PATH, true).await?;
    classify(status, &body, true)
        .map(|data| receipt(&data, true))
        .map_err(|mut e| {
            e.retry_after_ms = delay;
            e
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkin_strict_envelope_and_business_results() {
        assert_eq!(
            classify(StatusCode::OK, br#"{}"#, true).unwrap_err().status,
            CheckinStatus::Unknown
        );
        assert_eq!(
            classify(
                StatusCode::BAD_REQUEST,
                "{\"code\":400,\"message\":\"今天已签到，请明天再来\"}".as_bytes(),
                true
            )
            .unwrap_err()
            .status,
            CheckinStatus::Already
        );
        assert_eq!(
            classify(
                StatusCode::OK,
                "{\"code\":400,\"message\":\"签到活动已过期\"}".as_bytes(),
                true
            )
            .unwrap_err()
            .status,
            CheckinStatus::Inactive
        );
        assert_eq!(
            classify(
                StatusCode::OK,
                br#"{"code":401,"message":"already checked in"}"#,
                true
            )
            .unwrap_err()
            .status,
            CheckinStatus::AuthenticationRequired
        );
        assert_eq!(
            classify(StatusCode::BAD_GATEWAY, br#"{"code":0}"#, true)
                .unwrap_err()
                .status,
            CheckinStatus::Unknown
        );
        assert_eq!(
            classify(StatusCode::TOO_MANY_REQUESTS, b"", true)
                .unwrap_err()
                .status,
            CheckinStatus::RetryableError
        );
        assert_eq!(
            classify(
                StatusCode::OK,
                br#"{"code":400,"message":"repeat payment"}"#,
                true
            )
            .unwrap_err()
            .status,
            CheckinStatus::Error
        );
    }

    #[test]
    fn checkin_license_and_rate_limits_never_trigger_oauth_refresh() {
        for (http, body, expected) in [
            (403, r#"{"code":403}"#, "access_denied"),
            (200, r#"{"code":11212}"#, "access_denied"),
            (401, r#"{"code":12005}"#, "access_denied"),
            (401, r#"{"code":14003}"#, "rate_limited"),
        ] {
            let failure =
                classify(StatusCode::from_u16(http).unwrap(), body.as_bytes(), false).unwrap_err();
            assert_ne!(failure.status, CheckinStatus::AuthenticationRequired);
            assert_eq!(failure.message, expected);
        }
    }

    #[test]
    fn checkin_retry_after_seconds_and_http_date() {
        assert_eq!(retry_after(Some("120"), 0), Some(120_000));
        assert_eq!(
            retry_after(Some("Thu, 01 Jan 1970 00:02:00 GMT"), 1_000),
            Some(119_000)
        );
        assert_eq!(retry_after(Some("nonsense"), 0), None);
    }
}
