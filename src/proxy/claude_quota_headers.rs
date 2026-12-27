use axum::http::{HeaderMap, StatusCode};

use crate::domain::accounts::store::{
    AccountQuotaWindowObservationDraft, ClaudeFableEntitlementEvidence, CLAUDE_FABLE_QUOTA_TIER,
    CLAUDE_FIVE_HOUR_OBSERVATION_MAX_FUTURE_MS, CLAUDE_FIVE_HOUR_QUOTA_TIER,
    CLAUDE_SEVEN_DAY_QUOTA_TIER, CLAUDE_WEEKLY_OBSERVATION_MAX_FUTURE_MS,
};

const MAX_UTILIZATION_WITH_OVERSHOOT: f64 = 1.05;

#[derive(Debug, Clone, Copy)]
struct WindowHeaderSpec {
    tier_name: &'static str,
    header_window: &'static str,
    max_future_ms: i64,
}

const WINDOW_HEADERS: &[WindowHeaderSpec] = &[
    WindowHeaderSpec {
        tier_name: CLAUDE_FIVE_HOUR_QUOTA_TIER,
        header_window: "5h",
        max_future_ms: CLAUDE_FIVE_HOUR_OBSERVATION_MAX_FUTURE_MS,
    },
    WindowHeaderSpec {
        tier_name: CLAUDE_SEVEN_DAY_QUOTA_TIER,
        header_window: "7d",
        max_future_ms: CLAUDE_WEEKLY_OBSERVATION_MAX_FUTURE_MS,
    },
    WindowHeaderSpec {
        tier_name: CLAUDE_FABLE_QUOTA_TIER,
        header_window: "7d_oi",
        max_future_ms: CLAUDE_WEEKLY_OBSERVATION_MAX_FUTURE_MS,
    },
];

pub(crate) struct WindowEvidence {
    pub status: Option<String>,
    pub utilization: Option<f64>,
    pub conflicting: bool,
}

impl WindowEvidence {
    pub(crate) fn read(headers: &HeaderMap, window: &str) -> Self {
        let prefix = format!("anthropic-ratelimit-unified-{window}-");
        let status = header_lower(headers, &format!("{prefix}status"));
        let utilization_key = format!("{prefix}utilization");
        let utilization = parse_claude_utilization_header(headers, &utilization_key);
        // An invalid explicit value is not an omitted one. Only omission
        // permits inferring 100% from a rejection.
        let conflicting = (headers.contains_key(&utilization_key) && utilization.is_none())
            || match status.as_deref() {
                Some("rejected") => utilization.is_some_and(|u| u < 1.0),
                Some("allowed" | "allowed_warning") => utilization.is_some_and(|u| u >= 1.0),
                _ => false,
            };
        Self {
            status,
            utilization,
            conflicting,
        }
    }

    pub(crate) fn healthy(&self) -> bool {
        !self.conflicting
            && match self.status.as_deref() {
                Some("allowed" | "allowed_warning") => true,
                None => self.utilization.is_some_and(|u| u < 1.0),
                _ => false,
            }
    }
}

pub(crate) fn parse_claude_quota_headers(
    headers: &HeaderMap,
    status: StatusCode,
    fable_request: bool,
    now_ms: i64,
) -> Vec<AccountQuotaWindowObservationDraft> {
    let duplicates = conflicting_quota_headers(headers);
    let fable_entitlement_evidence = if status.is_success() && fable_request {
        Some(ClaudeFableEntitlementEvidence::SuccessfulFableRequest)
    } else if status == StatusCode::TOO_MANY_REQUESTS
        && claude_fable_only_rejected(headers, fable_request)
    {
        Some(ClaudeFableEntitlementEvidence::FableOnlyRateLimit)
    } else {
        None
    };

    WINDOW_HEADERS
        .iter()
        .filter_map(|spec| {
            // A shared window can survive a duplicate in the other
            // shared window. Pool evidence needs an unambiguous response.
            if duplicates {
                let other = match spec.header_window {
                    "5h" => "anthropic-ratelimit-unified-7d-",
                    "7d" => "anthropic-ratelimit-unified-5h-",
                    _ => return None,
                };
                if conflicting_headers_except(headers, Some(other)) {
                    return None;
                }
            }
            let window = WindowEvidence::read(headers, spec.header_window);
            if window.conflicting {
                return None;
            }
            let reset_header = format!("anthropic-ratelimit-unified-{}-reset", spec.header_window);
            let utilization = window
                .utilization
                .or_else(|| (window.status.as_deref() == Some("rejected")).then_some(1.0));
            let resets_at_ms =
                parse_anthropic_reset_header(headers, &reset_header, now_ms, spec.max_future_ms);
            if utilization.is_none() && resets_at_ms.is_none() {
                return None;
            }
            Some(AccountQuotaWindowObservationDraft {
                tier_name: spec.tier_name,
                utilization,
                resets_at_ms,
                observed_at_ms: now_ms,
                fable_entitlement_evidence: (spec.tier_name == CLAUDE_FABLE_QUOTA_TIER)
                    .then_some(fable_entitlement_evidence)
                    .flatten(),
            })
        })
        .collect()
}

pub(crate) fn conflicting_quota_headers(headers: &HeaderMap) -> bool {
    conflicting_headers_except(headers, None)
}

fn conflicting_headers_except(headers: &HeaderMap, excluded: Option<&str>) -> bool {
    headers
        .keys()
        .filter(|name| name.as_str().starts_with("anthropic-ratelimit-unified-"))
        .filter(|name| !excluded.is_some_and(|prefix| name.as_str().starts_with(prefix)))
        .any(|name| {
            let mut values = headers.get_all(name).iter();
            let first = values.next().and_then(|v| v.to_str().ok()).map(str::trim);
            values.any(|v| {
                !first
                    .zip(v.to_str().ok())
                    .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b.trim()))
            })
        })
}

pub(crate) fn claude_fable_only_rejected(headers: &HeaderMap, fable_request: bool) -> bool {
    if !fable_request || conflicting_quota_headers(headers) {
        return false;
    }
    let fable = WindowEvidence::read(headers, "7d_oi");
    !fable.conflicting
        && fable.status.as_deref() == Some("rejected")
        && WindowEvidence::read(headers, "5h").healthy()
        && WindowEvidence::read(headers, "7d").healthy()
}

pub(crate) fn header_lower(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_ascii_lowercase)
}

pub(crate) fn parse_anthropic_reset_header(
    headers: &HeaderMap,
    name: &str,
    now_ms: i64,
    max_future_ms: i64,
) -> Option<i64> {
    let value = headers.get(name)?.to_str().ok()?.trim();
    parse_anthropic_reset_value(value, now_ms, max_future_ms)
}

pub(crate) fn parse_claude_utilization_header(headers: &HeaderMap, name: &str) -> Option<f64> {
    let value = headers
        .get(name)?
        .to_str()
        .ok()?
        .trim()
        .parse::<f64>()
        .ok()?;
    (value.is_finite() && (0.0..=MAX_UTILIZATION_WITH_OVERSHOOT).contains(&value))
        .then(|| value.clamp(0.0, 1.0))
}

fn parse_anthropic_reset_value(value: &str, now_ms: i64, max_future_ms: i64) -> Option<i64> {
    if value.is_empty() || max_future_ms <= 0 {
        return None;
    }
    let parsed = if let Ok(number) = value.parse::<f64>() {
        if !number.is_finite() || number <= 0.0 {
            return None;
        }
        Some(if number < 10_000_000.0 {
            now_ms.saturating_add((number * 1_000.0).min(i64::MAX as f64) as i64)
        } else if number > 10_000_000_000.0 {
            number.min(i64::MAX as f64) as i64
        } else {
            (number * 1_000.0).min(i64::MAX as f64) as i64
        })
    } else {
        chrono::DateTime::parse_from_rfc3339(value)
            .ok()
            .map(|value| value.timestamp_millis())
            .or_else(|| {
                httpdate::parse_http_date(value).ok().and_then(|value| {
                    value
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()
                        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
                })
            })
    }?;
    (parsed > now_ms && parsed <= now_ms.saturating_add(max_future_ms)).then_some(parsed)
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(values: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in values {
            headers.insert(*name, HeaderValue::from_static(value));
        }
        headers
    }

    #[test]
    fn parses_all_windows_and_preserves_zero_utilization() {
        let now = 1_700_000_000_000;
        let parsed = parse_claude_quota_headers(
            &headers(&[
                ("anthropic-ratelimit-unified-5h-utilization", "0"),
                ("anthropic-ratelimit-unified-5h-reset", "3600"),
                ("anthropic-ratelimit-unified-7d-utilization", "0.24"),
                ("anthropic-ratelimit-unified-7d-reset", "1700500000"),
                ("anthropic-ratelimit-unified-7d_oi-utilization", "0.41"),
                ("anthropic-ratelimit-unified-7d_oi-reset", "1700500000000"),
            ]),
            StatusCode::OK,
            true,
            now,
        );
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].utilization, Some(0.0));
        assert_eq!(parsed[1].utilization, Some(0.24));
        assert_eq!(parsed[2].utilization, Some(0.41));
        assert_eq!(
            parsed[2].fable_entitlement_evidence,
            Some(ClaudeFableEntitlementEvidence::SuccessfulFableRequest)
        );
    }

    #[test]
    fn clamps_small_overshoot_and_rejects_invalid_utilization() {
        let now = 1_700_000_000_000;
        let parsed = parse_claude_quota_headers(
            &headers(&[
                ("anthropic-ratelimit-unified-5h-utilization", "1.02"),
                ("anthropic-ratelimit-unified-7d-utilization", "1.5"),
                ("anthropic-ratelimit-unified-7d_oi-utilization", "NaN"),
            ]),
            StatusCode::OK,
            false,
            now,
        );
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].tier_name, CLAUDE_FIVE_HOUR_QUOTA_TIER);
        assert_eq!(parsed[0].utilization, Some(1.0));

        for invalid in ["-0.1", "inf", "-inf"] {
            let mut headers = HeaderMap::new();
            headers.insert(
                "anthropic-ratelimit-unified-5h-utilization",
                HeaderValue::from_str(invalid).unwrap(),
            );
            assert!(parse_claude_quota_headers(&headers, StatusCode::OK, false, now).is_empty());
        }
    }

    #[test]
    fn valid_weekly_reset_survives_an_unrelated_five_hour_conflict() {
        let now = 1_800_000_000_000;
        let mut h = headers(&[
            ("anthropic-ratelimit-unified-5h-status", "rejected"),
            ("anthropic-ratelimit-unified-5h-utilization", "0.3"),
            ("anthropic-ratelimit-unified-5h-reset", "300"),
            ("anthropic-ratelimit-unified-7d-utilization", "0"),
            ("anthropic-ratelimit-unified-7d-reset", "900"),
        ]);
        for duplicate in [false, true] {
            if duplicate {
                h.append(
                    "anthropic-ratelimit-unified-5h-utilization",
                    HeaderValue::from_static("1"),
                );
            }
            let parsed = parse_claude_quota_headers(&h, StatusCode::OK, false, now);
            assert_eq!(parsed.len(), 1);
            assert_eq!(parsed[0].tier_name, CLAUDE_SEVEN_DAY_QUOTA_TIER);
            assert_eq!(parsed[0].utilization, Some(0.0));
            assert_eq!(parsed[0].resets_at_ms, Some(now + 900_000));
        }
    }

    #[test]
    fn rejected_window_without_utilization_is_full_and_fable_429_is_direct_evidence() {
        let now = 1_700_000_000_000;
        let parsed = parse_claude_quota_headers(
            &headers(&[
                ("anthropic-ratelimit-unified-5h-status", "allowed"),
                ("anthropic-ratelimit-unified-7d-status", "allowed_warning"),
                ("anthropic-ratelimit-unified-7d_oi-status", "rejected"),
                ("anthropic-ratelimit-unified-7d_oi-reset", "3600"),
            ]),
            StatusCode::TOO_MANY_REQUESTS,
            true,
            now,
        );
        let fable = parsed
            .iter()
            .find(|item| item.tier_name == CLAUDE_FABLE_QUOTA_TIER)
            .unwrap();
        assert_eq!(fable.utilization, Some(1.0));
        assert_eq!(
            fable.fable_entitlement_evidence,
            Some(ClaudeFableEntitlementEvidence::FableOnlyRateLimit)
        );
    }

    #[test]
    fn fable_only_evidence_accepts_healthy_utilization_without_status_but_rejects_conflicts() {
        let utilization_only = headers(&[
            ("anthropic-ratelimit-unified-5h-utilization", "0.25"),
            ("anthropic-ratelimit-unified-7d-utilization", "0.75"),
            ("anthropic-ratelimit-unified-7d_oi-status", "rejected"),
        ]);
        assert!(claude_fable_only_rejected(&utilization_only, true));
        assert!(!claude_fable_only_rejected(&utilization_only, false));

        let conflicting = headers(&[
            ("anthropic-ratelimit-unified-5h-status", "allowed"),
            ("anthropic-ratelimit-unified-5h-utilization", "1"),
            ("anthropic-ratelimit-unified-7d-status", "allowed"),
            ("anthropic-ratelimit-unified-7d_oi-status", "rejected"),
        ]);
        assert!(!claude_fable_only_rejected(&conflicting, true));
    }

    #[test]
    fn reset_parser_accepts_supported_formats_and_rejects_bad_horizons() {
        let now = 1_700_000_000_000;
        for value in [
            "3600",
            "1700003600",
            "1700003600000",
            "2023-11-14T23:13:20Z",
            "Tue, 14 Nov 2023 23:13:20 GMT",
        ] {
            assert_eq!(
                parse_anthropic_reset_value(value, now, 8 * 24 * 60 * 60 * 1000),
                Some(1_700_003_600_000),
                "{value}"
            );
        }
        for value in ["", "0", "-1", "NaN", "not-a-date", "1701000000"] {
            assert_eq!(
                parse_anthropic_reset_value(value, now, 8 * 24 * 60 * 60 * 1000),
                None,
                "{value}"
            );
        }
    }
}
