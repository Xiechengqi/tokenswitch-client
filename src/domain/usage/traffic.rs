//! Display-only interpretation of retained user requests. Never used for routing or billing.
use super::store::{UsageLog, UsageOutcome, UsageState};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
    Auth,
    Quota,
    RateLimit,
    Timeout,
    Network,
    Upstream,
    Local,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Traffic {
    Success,
    Failure(FailureReason),
    Ignore,
}

pub fn classify(log: &UsageLog) -> Traffic {
    use FailureReason::*;
    use Traffic::*;
    let stream = log.stream_status.as_deref();
    if !log.is_user_inference()
        || log.is_health_check
        || log.completed_at_ms == 0
        || log.outcome == UsageOutcome::Pending
        || log.usage_state == UsageState::Pending
        || log.delivery_failure.is_some()
        || matches!(
            log.provider_id.as_str(),
            "pending-route" | "unresolved-route"
        )
        || matches!(
            stream,
            Some(
                "pending"
                    | "streaming"
                    | "client_cancelled"
                    | "cancelled"
                    | "canceled"
                    | "interrupted"
                    | "client_error"
                    | "rejected"
                    | "not_sent"
                    | "memory_capacity"
            )
        )
    {
        return Ignore;
    }
    if log.served_by_upstream() {
        return Success;
    }
    let status = log.status_code;
    if (400..500).contains(&status) && !matches!(status, 401..=403 | 408 | 429) {
        return Ignore;
    }

    // HTTP finalization may replace a driver's reason with a generic status
    // fallback. Only accept such codes on a projected Share invocation.
    // Neither attempt_count (defaults to 1) nor elapsed time proves a send.
    let projected = log.share_counter_tokens.is_some()
        && log.share_id.is_some()
        && log.usage_state != UsageState::NotApplicable
        && log.error_message.is_none();
    match log.failure_kind.as_deref() {
        // Also used for local transformations. Only a typed transport error
        // distinguishes a failed connection from these other 502 responses.
        Some("tokenswitch_forward_failed") => Ignore,
        Some(
            "missingCredential"
            | "account_requires_relogin"
            | "no_available_account"
            | "tokenswitch_provider_account_identity_stale"
            | "account_not_found",
        ) => Failure(Local),
        Some(
            "quotaBlocked"
            | "quotaExceeded"
            | "insufficient_quota"
            | "credit_balance_exhausted"
            | "upstream_quota_exhausted"
            | "usage_limit_reached"
            | "subscription_sharing_usage_limit_exceeded",
        ) => Failure(Quota),
        Some("upstream_rate_limited" | "rateLimit" | "turn_rate_limit_exceeded") => {
            Failure(RateLimit)
        }
        Some(
            "upstream_auth_rejected"
            | "tokenswitch_devin_upstream_unauthenticated"
            | "tokenswitch_devin_upstream_forbidden",
        ) => Failure(Auth),
        Some(
            "timeout"
            | "tokenswitch_timeout"
            | "tokenswitch_upstream_timeout"
            | "KIRO_EVENT_STREAM_TIMEOUT"
            | "upstream_connect_timeout"
            | "upstream_stream_timeout",
        ) => Failure(Timeout),
        Some(
            "network"
            | "network_error"
            | "transport_error"
            | "connect_error"
            | "upstream_stream_transport_error"
            | "upstream_connect_error",
        ) => Failure(Network),
        Some(
            "empty_incomplete_response"
            | "upstream_error_no_output"
            | "KIRO_UPSTREAM_STREAM_ERROR"
            | "provider_failed"
            | "upstream_stream_error",
        ) => Failure(Upstream),
        kind if matches!(
            kind,
            None | Some("upstream_error" | "upstream_declared_rejection")
        ) || projected
            && matches!(
                (status, kind),
                (401, Some("tokenswitch_auth_error"))
                    | (403, Some("tokenswitch_forbidden"))
                    | (429, Some("tokenswitch_rate_limited"))
                    | (502, Some("tokenswitch_upstream_error"))
                    | (503, Some("tokenswitch_unavailable"))
                    | (500..=599, Some("tokenswitch_internal_error"))
            ) =>
        {
            match stream {
                Some("timeout") => return Failure(Timeout),
                Some("transport_error") => return Failure(Network),
                Some("upstream_error" | "provider_failed") if status < 400 => {
                    return Failure(Upstream)
                }
                _ => {}
            }
            if matches!(
                log.usage_state,
                UsageState::NotApplicable | UsageState::Interrupted
            ) || log.outcome == UsageOutcome::Interrupted
                || log.attempt_count == 0
                || kind.is_none()
                    && !projected
                    && (log.upstream_duration_ms == 0
                        || log.error_message.is_some()
                        || log.share_id.is_some() && stream != Some("upstream_error"))
            {
                return Ignore;
            }
            match status {
                401 | 403 => Failure(Auth),
                402 => Failure(Quota),
                408 | 504 => Failure(Timeout),
                429 => Failure(RateLimit),
                500..=599 => Failure(Upstream),
                _ => Ignore,
            }
        }
        _ => Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::providers::model::{AppKind, ProviderType};
    use crate::domain::usage::store::UsageRecordKind;

    fn request(status: u16, kind: Option<&str>) -> UsageLog {
        let mut log = UsageLog::new(
            AppKind::Claude,
            "p".into(),
            "p".into(),
            ProviderType::Claude,
            status,
            12,
            Default::default(),
            Default::default(),
        );
        log.failure_kind = kind.map(str::to_string);
        log
    }

    #[test]
    fn only_typed_transport_failures_count_before_response() {
        for (status, kind, expected) in [
            (
                502,
                "upstream_connect_error",
                Traffic::Failure(FailureReason::Network),
            ),
            (
                502,
                "tokenswitch_upstream_timeout",
                Traffic::Failure(FailureReason::Timeout),
            ),
            (
                504,
                "tokenswitch_timeout",
                Traffic::Failure(FailureReason::Timeout),
            ),
            (502, "tokenswitch_forward_failed", Traffic::Ignore),
            (502, "tokenswitch_request_memory_exhausted", Traffic::Ignore),
            (400, "tokenswitch_invalid_request", Traffic::Ignore),
        ] {
            let mut log = request(status, Some(kind));
            log.usage_state = UsageState::Missing;
            log.upstream_duration_ms = 0;
            log.error_message = Some("tokenswitch_forward_failed".into());
            assert_eq!(classify(&log), expected, "{kind}");
            for id in ["unresolved-route", "pending-route"] {
                log.provider_id = id.into();
                assert_eq!(classify(&log), Traffic::Ignore);
            }
        }
    }

    #[test]
    fn service_reasons_and_projected_http_fallbacks() {
        use FailureReason::*;
        assert_eq!(classify(&request(200, None)), Traffic::Success);
        for (code, kind, reason) in [
            (401, Some("upstream_auth_rejected"), Auth),
            (403, None, Auth),
            (402, None, Quota),
            (429, Some("insufficient_quota"), Quota),
            (429, Some("upstream_rate_limited"), RateLimit),
            (504, None, Timeout),
            (502, Some("transport_error"), Network),
            (500, None, Upstream),
            (502, Some("empty_incomplete_response"), Upstream),
            (503, Some("account_requires_relogin"), Local),
            (503, Some("no_available_account"), Local),
        ] {
            assert_eq!(classify(&request(code, kind)), Traffic::Failure(reason));
        }
        for (status, kind, reason) in [
            (401, "tokenswitch_auth_error", Auth),
            (403, "tokenswitch_forbidden", Auth),
            (429, "tokenswitch_rate_limited", RateLimit),
            (500, "tokenswitch_internal_error", Upstream),
        ] {
            let mut log = request(status, Some(kind));
            log.share_id = Some("share".into());
            assert_eq!(classify(&log), Traffic::Ignore);
            log.include_in_share_counters();
            assert_eq!(classify(&log), Traffic::Failure(reason));
        }
        for (stream, reason) in [("timeout", Timeout), ("upstream_error", Upstream)] {
            let mut log = request(200, Some(stream));
            log.stream_status = Some(stream.into());
            log.usage_state = UsageState::Interrupted;
            log.outcome = UsageOutcome::Interrupted;
            assert_eq!(classify(&log), Traffic::Failure(reason));
        }
    }

    #[test]
    fn ignores_admission_policy_clients_protection_and_incomplete_evidence() {
        for code in [400, 404, 413, 422, 499] {
            assert_eq!(classify(&request(code, None)), Traffic::Ignore);
        }
        for (code, kind) in [
            (403, "content_policy_violation"),
            (403, "tokenswitch_devin_content_policy_blocked"),
            (403, "provider_requested_model_filtered"),
            (429, "value_quota_busy"),
            (429, "concurrency"),
            (402, "value_quota_exhausted"),
            (429, "quota_admission"),
            (503, "QUOTA_LEDGER_UNAVAILABLE"),
            (503, "tokenswitch_no_available_provider"),
            (503, "memory_capacity"),
            (503, "tokenswitch_request_memory_exhausted"),
            (502, "downstream_cancelled"),
            (500, "request_cancelled"),
            (502, "upstream_outcome_unknown"),
            (500, "unknown"),
        ] {
            assert_eq!(classify(&request(code, Some(kind))), Traffic::Ignore);
        }
        for stream in [
            "pending",
            "streaming",
            "client_cancelled",
            "cancelled",
            "interrupted",
            "rejected",
            "client_error",
            "not_sent",
        ] {
            let mut log = request(500, None);
            log.stream_status = Some(stream.into());
            assert_eq!(classify(&log), Traffic::Ignore);
        }
        let log = request(500, None);
        for ignored in [
            UsageLog {
                completed_at_ms: 0,
                ..log.clone()
            },
            UsageLog {
                is_health_check: true,
                ..log.clone()
            },
            UsageLog {
                record_kind: UsageRecordKind::HealthProbe,
                ..log.clone()
            },
            UsageLog {
                record_kind: UsageRecordKind::InternalSupplemental,
                ..log.clone()
            },
            UsageLog {
                outcome: UsageOutcome::Pending,
                ..log.clone()
            },
            UsageLog {
                usage_state: UsageState::Pending,
                ..log.clone()
            },
            UsageLog {
                delivery_failure: Some("client_disconnected".into()),
                ..log.clone()
            },
            UsageLog {
                upstream_duration_ms: 0,
                ..log.clone()
            },
            UsageLog {
                attempt_count: 0,
                ..log
            },
        ] {
            assert_eq!(classify(&ignored), Traffic::Ignore);
        }
    }
}
