//! Buddy account-maintenance protocol. Never used by inference.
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

fn explicit_duplicate(message: &str) -> bool {
    matches!(
        message.trim_end_matches(['。', '.', '!', '！']),
        "已签到"
            | "今天已签到"
            | "今日已签到"
            | "今天已签到，请明天再来"
            | "今日已签到，请明天再来"
            | "already checked in"
            | "already checked in today"
            | "already signed in"
            | "already signed in today"
            | "you have already checked in today"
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
    let messages: Vec<_> = ["/message", "/msg", "/data/message", "/data/msg"]
        .into_iter()
        .filter_map(|path| value.pointer(path)?.as_str())
        .map(|message| message.trim().to_lowercase())
        .collect();
    let contains = |terms: &[&str]| {
        messages
            .iter()
            .any(|m| terms.iter().any(|term| m.contains(term)))
    };
    if contains(&[
        "captcha",
        "验证码",
        "not eligible",
        "ineligible",
        "无签到资格",
        "不符合参与条件",
    ]) {
        return Err(CheckinFailure::new(
            CheckinStatus::Error,
            "verification_required",
        ));
    }
    if code == 429 {
        return Err(CheckinFailure::new(
            CheckinStatus::RetryableError,
            "rate_limited",
        ));
    }
    if code == 403 || business == Some(12_153) {
        return Err(CheckinFailure::new(CheckinStatus::Error, "access_denied"));
    }
    if code == 401 || contains(&["token expired", "token已过期", "token失效", "请重新登录"])
    {
        return Err(CheckinFailure::new(
            CheckinStatus::AuthenticationRequired,
            "authentication_required",
        ));
    }
    if contains(&[
        "签到活动未开启",
        "签到活动已过期",
        "签到活动未开放",
        "check-in activity is inactive",
        "checkin activity is inactive",
    ]) {
        return Err(CheckinFailure::new(
            CheckinStatus::Inactive,
            "activity_inactive",
        ));
    }
    // The business code alone can be zero even on rejection. A pending POST
    // must use the persisted status-only recovery path, never a fresh submit.
    if contains(&["处理中", "请勿重复操作", "in progress"])
        || messages.iter().any(|m| {
            m.split(|c: char| !c.is_ascii_alphabetic())
                .any(|word| matches!(word, "processing" | "pending"))
        })
    {
        return Err(uncertain(submit, "awaiting_confirmation"));
    }
    if contains(&[
        "失败",
        "不足",
        "未成功",
        "failed",
        "failure",
        "unsuccessful",
    ]) || ["/success", "/data/success"]
        .iter()
        .any(|path| value.pointer(path) == Some(&Value::Bool(false)))
    {
        return Err(CheckinFailure::new(
            CheckinStatus::Error,
            "upstream_rejected",
        ));
    }
    let duplicate = messages.iter().any(|m| explicit_duplicate(m));
    let receipt_http = http.is_success() || http == StatusCode::BAD_REQUEST;
    if receipt_http
        && (submit || duplicate)
        && contains(&["未签到", "not checked in", "not signed in"])
    {
        return Err(uncertain(submit, "conflicting_receipt"));
    }
    if receipt_http
        && (submit || duplicate)
        && ["/data/today_checked_in", "/data/todayCheckedIn"]
            .iter()
            .any(|path| value.pointer(path).is_some_and(|v| v != true))
    {
        return Err(uncertain(submit, "conflicting_receipt"));
    }
    // Status reads still require a typed boolean and a verified business code.
    if submit && duplicate && receipt_http {
        return Err(CheckinFailure::new(
            CheckinStatus::Already,
            "already_checked_in",
        ));
    }
    if submit && receipt_http && contains(&["已签到", "already checked in", "already signed in"])
    {
        return Err(uncertain(true, "ambiguous_receipt"));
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
    let site_origin = if account.provider_type == ProviderType::CodeBuddyOAuth {
        // Probe only this login's approved billing host. A missing route is
        // never permission to forward a CLI credential to the other brand.
        profile
            .site
            .billing_endpoint_for_domain(&profile.domain)
            .ok_or_else(|| CheckinFailure::new(CheckinStatus::Error, "invalid_account"))?
    } else if profile.site == CodeBuddySite::Intl {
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
    if international(account)
        && matches!(
            response.0,
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
        )
    {
        return Err(CheckinFailure::new(
            CheckinStatus::Error,
            "status_unavailable",
        ));
    }
    let data = classify(response.0, &response.1, false).map_err(|mut e| {
        e.retry_after_ms = response.2;
        e
    })?;
    if ["active", "in_period", "inPeriod", "is_active", "isActive"]
        .iter()
        .any(|k| data.get(k).is_some_and(|v| v != true))
    {
        return Err(CheckinFailure::new(
            CheckinStatus::Inactive,
            "activity_inactive",
        ));
    }
    if [
        "requires_captcha",
        "requiresCaptcha",
        "require_verify",
        "requireVerify",
    ]
    .iter()
    .any(|k| data.get(k).is_some_and(|v| v != false))
        || ["eligible", "is_eligible", "isEligible"]
            .iter()
            .any(|k| data.get(k).is_some_and(|v| v != true))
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
    if !checked
        && ["can_checkin", "can_check_in", "canCheckin", "canCheckIn"]
            .iter()
            .any(|k| data.get(k).is_some_and(|v| v != true))
    {
        return Err(CheckinFailure::new(
            CheckinStatus::Error,
            "verification_required",
        ));
    }
    let reported_zone = data.get("timezone").or_else(|| data.get("timeZone"));
    let zone = reported_zone
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<chrono_tz::Tz>().ok())
        .map(|z| z.name().to_owned());
    if account.provider_type == ProviderType::CodeBuddyOAuth
        && zone.is_none()
        && reported_zone.is_some_and(|v| !v.is_null() && v != "")
    {
        return Err(uncertain(false, "invalid_timezone"));
    }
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
        .and_then(|data| {
            let result = receipt(&data, true);
            // A generic OK envelope from an unverified international route
            // does not establish that the account actually checked in.
            if account.provider_type == ProviderType::CodeBuddyOAuth
                && result.credit.is_none()
                && !["today_checked_in", "todayCheckedIn", "success"]
                    .iter()
                    .any(|k| data.get(k).is_some_and(|v| v == true))
            {
                return Err(uncertain(true, "awaiting_confirmation"));
            }
            Ok(result)
        })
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
    fn checkin_rejections_and_processing_override_success_and_duplicate_text() {
        assert!(classify(
            StatusCode::OK,
            br#"{"code":0,"msg":"spending credits updated"}"#,
            true
        )
        .is_ok());
        for (body, expected) in [
            (
                json!({"code":0,"message":"未签到","msg":"今天已签到"}),
                CheckinStatus::Unknown,
            ),
            (
                json!({"code":429,"msg":"今天已签到"}),
                CheckinStatus::RetryableError,
            ),
            (
                json!({"code":12153,"msg":"今天已签到"}),
                CheckinStatus::Error,
            ),
            (
                json!({"code":0,"msg":"签到失败，已签到天数不足 7 天"}),
                CheckinStatus::Error,
            ),
            (
                json!({"code":0,"message":"ok","msg":"签到失败"}),
                CheckinStatus::Error,
            ),
            (
                json!({"code":0,"data":{"success":false}}),
                CheckinStatus::Error,
            ),
            (
                json!({"code":0,"msg":"今天已签到，请明天再来"}),
                CheckinStatus::Already,
            ),
            (
                json!({"code":10001,"msg":"今天已签到"}),
                CheckinStatus::Already,
            ),
            (
                json!({"code":0,"msg":"Already checked in today."}),
                CheckinStatus::Already,
            ),
            (
                json!({"code":0,"message":"已签到天数 7 天"}),
                CheckinStatus::Unknown,
            ),
            (json!({"code":0,"msg":"尚未签到"}), CheckinStatus::Unknown),
            (
                json!({"code":0,"message":"已签到","data":{"todayCheckedIn":false}}),
                CheckinStatus::Unknown,
            ),
            (
                json!({"code":10001,"msg":"请求处理中，请勿重复操作"}),
                CheckinStatus::Unknown,
            ),
            (
                json!({"code":0,"message":"Already checked in","msg":"Processing"}),
                CheckinStatus::Unknown,
            ),
        ] {
            let error = classify(StatusCode::OK, body.to_string().as_bytes(), true).unwrap_err();
            assert_eq!(error.status, expected, "{body}");
        }
        let body = json!({"code":0,"msg":"今天已签到","data":{"today_checked_in":false}});
        assert_eq!(
            classify(StatusCode::OK, body.to_string().as_bytes(), false)
                .unwrap_err()
                .status,
            CheckinStatus::RetryableError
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
