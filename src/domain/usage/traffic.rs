//! Display-only interpretation of retained user requests. Never used for routing or billing.
use super::store::{ResponseFailure, UsageLog, UsageOutcome, UsageState};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureReason {
    Auth,
    Quota,
    RateLimit,
    Timeout,
    Network,
    Upstream,
    Response,
    Local,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Traffic {
    Success,
    Failure(FailureReason),
    Ignore,
}

pub(crate) fn failure_reason_for_code(code: Option<&str>) -> Option<FailureReason> {
    use FailureReason::*;
    if let Some(failure) = ResponseFailure::from_code(code) {
        return Some(match failure {
            ResponseFailure::Invalid => Response,
            ResponseFailure::Auth => Auth,
            ResponseFailure::Quota => Quota,
            ResponseFailure::RateLimit => RateLimit,
            ResponseFailure::Upstream => Upstream,
        });
    }
    match code {
        Some(
            "missingCredential"
            | "account_requires_relogin"
            | "no_available_account"
            | "tokenswitch_provider_account_identity_stale"
            | "account_not_found",
        ) => Some(Local),
        Some(
            "quotaBlocked"
            | "quotaExceeded"
            | "insufficient_quota"
            | "credit_balance_exhausted"
            | "upstream_quota_exhausted"
            | "usage_limit_reached"
            | "subscription_sharing_usage_limit_exceeded",
        ) => Some(Quota),
        Some("upstream_rate_limited" | "rateLimit" | "turn_rate_limit_exceeded") => Some(RateLimit),
        Some(
            "upstream_auth_rejected"
            | "tokenswitch_devin_upstream_unauthenticated"
            | "tokenswitch_devin_upstream_forbidden",
        ) => Some(Auth),
        Some(
            "timeout"
            | "tokenswitch_timeout"
            | "tokenswitch_upstream_timeout"
            | "KIRO_EVENT_STREAM_TIMEOUT"
            | "upstream_connect_timeout"
            | "upstream_stream_timeout",
        ) => Some(Timeout),
        Some(
            "network"
            | "network_error"
            | "transport_error"
            | "connect_error"
            | "upstream_stream_transport_error"
            | "upstream_connect_error",
        ) => Some(Network),
        Some(
            "empty_incomplete_response"
            | "upstream_error_no_output"
            | "KIRO_UPSTREAM_STREAM_ERROR"
            | "provider_failed"
            | "upstream_stream_error",
        ) => Some(Upstream),
        _ => None,
    }
}

/// The upstream lacks a tool it would have to run itself, so nothing was sent.
/// This says something about the request and the service, not its health.
pub const SERVER_TOOL_UNSUPPORTED: [&str; 4] = [
    "web_search_unsupported",
    "web_fetch_unsupported",
    "code_execution_unsupported",
    "server_tool_unsupported",
];

pub fn server_tool_unsupported(kind: Option<&str>) -> bool {
    kind.is_some_and(|kind| SERVER_TOOL_UNSUPPORTED.contains(&kind))
}

pub fn classify(log: &UsageLog) -> Traffic {
    use FailureReason::*;
    use Traffic::*;
    let stream = log.stream_status.as_deref();
    if !log.is_user_inference()
        || matches!(log.failure_kind.as_deref(), Some("provider_requested_model_filtered" | "SHARE_CAPABILITY_DISABLED"))
        || log.is_health_check
        || log.completed_at_ms == 0
        || log.outcome == UsageOutcome::Pending
        || log.usage_state == UsageState::Pending
        // A caller can close as soon as it receives the upstream error.
        // Actual cancellation terminals remain excluded below.
        || (log.delivery_failure.is_some()
            && ResponseFailure::from_code(log.failure_kind.as_deref()).is_none())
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
    if matches!(status, 404 | 405)
        && log.failure_kind.as_deref() == Some(ResponseFailure::Invalid.code())
    {
        return Failure(Response);
    }
    if (400..500).contains(&status) && !matches!(status, 401..=403 | 408 | 429) {
        return Ignore;
    }

    if let Some(reason) = failure_reason_for_code(log.failure_kind.as_deref()) {
        return Failure(reason);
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

// Unknown is a streak explanation only. It must never enter service counts.
#[cfg_attr(test, derive(serde::Deserialize))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StreakReason {
    Unknown,
    #[serde(untagged)]
    Service(FailureReason),
}

pub(crate) fn unknown_service_request(log: &UsageLog) -> bool {
    (500..600).contains(&log.status_code)
        && !log.provider_id.is_empty()
        && !matches!(
            log.provider_id.as_str(),
            "pending-route" | "unresolved-route"
        )
        && !log.is_health_check
        && log.usage_state != UsageState::Pending
        && !matches!(log.stream_status.as_deref(), Some("pending" | "streaming"))
        && log.failure_kind.as_deref() != Some("server_restarted")
        && failure_class(log) == Some(FailureClass::Unknown)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockReason {
    UserExhausted,
    UserExpired,
    Unauthorized,
    OwnerOnly,
    AppNotAllowed,
    UserParallelLimit,
    ShareParallelLimit,
    ShareExhausted,
    ShareExpired,
    SharePaused,
    QuotaUnavailable,
    ModelNotAllowed,
    CapabilityDisabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct ShareBlock {
    pub reason: BlockReason,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operations: Vec<crate::domain::sharing::capabilities::ShareOperation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

impl ShareBlock {
    pub(crate) fn from_capability_error(error: &anyhow::Error) -> Option<Self> {
        let denied =
            error.downcast_ref::<crate::domain::sharing::capabilities::DisabledOperations>()?;
        Some(Self {
            reason: BlockReason::CapabilityDisabled,
            operations: denied.0.clone(),
            limit: None,
        })
    }

    pub(crate) fn from_rejection(
        error: &crate::domain::sharing::shares::ShareInvocationRejection,
    ) -> Option<Self> {
        use crate::domain::sharing::shares::ShareRejectReason as R;
        use BlockReason::*;
        let reason = match error.reason {
            R::UserExhausted => UserExhausted,
            R::UserExpired => UserExpired,
            R::Unauthorized => Unauthorized,
            R::OwnerOnly => OwnerOnly,
            R::AppNotAllowed => AppNotAllowed,
            R::UserParallelLimit => UserParallelLimit,
            R::ParallelLimit => ShareParallelLimit,
            R::Exhausted => ShareExhausted,
            R::Expired => ShareExpired,
            R::Inactive => SharePaused,
            R::QuotaUnavailable => QuotaUnavailable,
            R::NotFound | R::UnsupportedApp | R::UserIdentityRequired => return None,
        };
        Some(Self {
            reason,
            operations: Vec::new(),
            limit: error.concurrency.map(|c| c.limit),
        })
    }
}

// Historical generic 403s have no evidence of which policy was applied.
pub fn share_block(log: &UsageLog) -> Option<ShareBlock> {
    use BlockReason::*;
    log.share_block.clone().or_else(|| {
        let reason = match log.failure_kind.as_deref()? {
            "tokenswitch_user_concurrency_limit_exceeded" => UserParallelLimit,
            "tokenswitch_share_concurrency_limit_exceeded" => ShareParallelLimit,
            "value_quota_exhausted" => UserExhausted,
            "provider_requested_model_filtered" => ModelNotAllowed,
            "SHARE_CAPABILITY_DISABLED" => CapabilityDisabled,
            _ => return None,
        };
        Some(ShareBlock {
            reason,
            operations: Vec::new(),
            limit: None,
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    Service,
    Stopped,
    Blocked,
    Rejected,
    Unknown,
}

#[derive(Debug, Clone, Copy, serde::Deserialize)]
#[serde(untagged)]
pub enum FailureFilter {
    Class(FailureClass),
    Reason(FailureReason),
    Block(BlockReason),
}

impl FailureFilter {
    pub fn matches(self, log: &UsageLog) -> bool {
        match self {
            Self::Class(class) => failure_class(log) == Some(class),
            Self::Block(reason) => {
                failure_class(log) == Some(FailureClass::Blocked)
                    && share_block(log).is_some_and(|b| b.reason == reason)
            }
            Self::Reason(reason) => is_failure(log) && classify(log) == Traffic::Failure(reason),
        }
    }
}

// Keep the terminal boundary identical to the existing failureCount, including
// old rows whose outcome was settled but whose other fields are incomplete.
pub fn is_failure(log: &UsageLog) -> bool {
    log.is_user_inference() && !matches!(log.outcome, UsageOutcome::Success | UsageOutcome::Pending)
}

pub fn failure_class(log: &UsageLog) -> Option<FailureClass> {
    use FailureClass::*;
    if !is_failure(log) {
        return None;
    }
    // Service evidence always wins, including projected HTTP errors and
    // interrupted streams with a typed timeout or transport failure.
    if matches!(classify(log), Traffic::Failure(_)) {
        return Some(Service);
    }
    let stream = log.stream_status.as_deref();
    let kind = log.failure_kind.as_deref();
    // Delivery/cancellation takes precedence over a simultaneous rejection.
    // Recovery also writes "interrupted" after a restart, without a caller stop.
    if log.delivery_failure.is_some()
        || log.status_code == 499
        || matches!(stream, Some("client_cancelled" | "cancelled" | "canceled"))
        || stream == Some("interrupted") && kind != Some("server_restarted")
        || matches!(
            kind,
            Some("client_cancelled" | "request_cancelled" | "downstream_cancelled")
        )
    {
        return Some(Stopped);
    }
    if share_block(log).is_some() {
        return Some(Blocked);
    }
    // Do not infer admission from a placeholder route alone. Generic auth
    // codes on a resolved service may also come from HTTP finalization.
    if (400..500).contains(&log.status_code) && !matches!(log.status_code, 401..=403 | 408 | 429)
        || matches!(
            log.provider_id.as_str(),
            "pending-route" | "unresolved-route"
        ) && matches!(
            (log.status_code, kind),
            (401, Some("tokenswitch_auth_error")) | (403, Some("tokenswitch_forbidden"))
        )
        || matches!(
            stream,
            Some("client_error" | "rejected" | "not_sent" | "memory_capacity")
        )
        || matches!(
            kind,
            Some(
                "content_policy_violation"
                    | "tokenswitch_devin_content_policy_blocked"
                    | "tokenswitch_user_identity_required"
                    | "tokenswitch_provider_account_concurrency_limit_exceeded"
                    | "concurrency"
                    | "value_quota_busy"
                    | "quota_admission"
                    | "quota_unavailable"
                    | "price_unavailable"
                    | "resource_policy_required"
                    | "QUOTA_HISTORY_INCOMPLETE"
                    | "QUOTA_LEDGER_UNAVAILABLE"
                    | "QUOTA_LEDGER_CAPACITY_LIMIT"
                    | "QUOTA_COVERAGE_REQUIRED"
                    | "tokenswitch_request_memory_exhausted"
                    | "memory_capacity"
            )
        )
    {
        return Some(Rejected);
    }
    Some(Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::providers::model::{AppKind, ProviderType};
    use crate::domain::usage::store::UsageRecordKind;
    use FailureClass::{Blocked, Rejected, Service, Stopped, Unknown};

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
    fn response_evidence_survives_delivery_failure_but_not_caller_cancellation() {
        use FailureReason::*;
        for (failure, reason) in [
            (ResponseFailure::Invalid, Response),
            (ResponseFailure::Auth, Auth),
            (ResponseFailure::Quota, Quota),
            (ResponseFailure::RateLimit, RateLimit),
            (ResponseFailure::Upstream, Upstream),
        ] {
            let mut log = request(502, Some(failure.code()));
            log.is_streaming = true;
            log.delivery_failure = Some("downstream_cancelled".into());
            for terminal in ["provider_failed", "protocol_error", "transform_error"] {
                log.stream_status = Some(terminal.into());
                assert_eq!(classify(&log), Traffic::Failure(reason), "{failure:?}");
                assert_eq!(failure_class(&log), Some(Service));
                assert!(FailureFilter::Reason(reason).matches(&log));
                assert!(!FailureFilter::Class(Stopped).matches(&log));
            }
            for terminal in ["client_cancelled", "cancelled", "canceled", "interrupted"] {
                log.stream_status = Some(terminal.into());
                assert_eq!(classify(&log), Traffic::Ignore);
                assert_eq!(failure_class(&log), Some(Stopped));
            }
        }
        for kind in [
            None,
            Some("upstream_connect_error"),
            Some("timeout"),
            Some("provider_failed"),
            Some("upstream_response_other"),
        ] {
            let mut log = request(502, kind);
            log.stream_status = Some("provider_failed".into());
            log.delivery_failure = Some("downstream_cancelled".into());
            assert_eq!(classify(&log), Traffic::Ignore);
            assert_eq!(failure_class(&log), Some(Stopped));
        }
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
            let ignored = match kind {
                "tokenswitch_request_memory_exhausted" | "tokenswitch_invalid_request" => Rejected,
                _ => Unknown,
            };
            assert_eq!(
                failure_class(&log),
                Some(if expected == Traffic::Ignore {
                    ignored
                } else {
                    Service
                })
            );
            for id in ["unresolved-route", "pending-route"] {
                log.provider_id = id.into();
                assert_eq!(classify(&log), Traffic::Ignore);
                assert_eq!(failure_class(&log), Some(ignored));
            }
        }
    }

    #[test]
    fn service_reasons_and_projected_http_fallbacks() {
        use FailureReason::*;
        assert_eq!(classify(&request(200, None)), Traffic::Success);
        assert_eq!(failure_class(&request(200, None)), None);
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
            assert_eq!(failure_class(&request(code, kind)), Some(Service));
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
            assert_eq!(failure_class(&log), Some(Unknown));
            log.include_in_share_counters();
            assert_eq!(classify(&log), Traffic::Failure(reason));
            assert_eq!(failure_class(&log), Some(Service));
        }
        for (stream, reason) in [("timeout", Timeout), ("upstream_error", Upstream)] {
            let mut log = request(200, Some(stream));
            log.stream_status = Some(stream.into());
            log.usage_state = UsageState::Interrupted;
            log.outcome = UsageOutcome::Interrupted;
            assert_eq!(classify(&log), Traffic::Failure(reason));
            assert_eq!(failure_class(&log), Some(Service));
        }
    }

    #[test]
    fn ignores_admission_policy_clients_protection_and_incomplete_evidence() {
        for code in [400, 404, 413, 422, 499] {
            assert_eq!(classify(&request(code, None)), Traffic::Ignore);
            assert_eq!(
                failure_class(&request(code, None)),
                Some(if code == 499 { Stopped } else { Rejected })
            );
        }
        for (code, kind) in [
            (403, "content_policy_violation"),
            (403, "tokenswitch_devin_content_policy_blocked"),
            (403, "provider_requested_model_filtered"),
            (403, "SHARE_CAPABILITY_DISABLED"),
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
            let class = match kind {
                "value_quota_exhausted"
                | "provider_requested_model_filtered"
                | "SHARE_CAPABILITY_DISABLED" => Blocked,
                "downstream_cancelled" | "request_cancelled" => Stopped,
                "tokenswitch_no_available_provider" | "upstream_outcome_unknown" | "unknown" => {
                    Unknown
                }
                _ => Rejected,
            };
            assert_eq!(
                failure_class(&request(code, Some(kind))),
                Some(class),
                "{kind}"
            );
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
            let class = match stream {
                "pending" | "streaming" => Unknown,
                "client_cancelled" | "cancelled" | "interrupted" => Stopped,
                _ => Rejected,
            };
            assert_eq!(failure_class(&log), Some(class));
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
            let expected =
                if !ignored.is_user_inference() || ignored.outcome == UsageOutcome::Pending {
                    None
                } else if ignored.delivery_failure.is_some() {
                    Some(Stopped)
                } else {
                    Some(Unknown)
                };
            assert_eq!(failure_class(&ignored), expected);
        }
    }

    #[test]
    fn failure_filters_partition_legacy_and_admission_rows() {
        for (code, kind, expected) in [
            (403, Some("tokenswitch_forbidden"), Rejected),
            (401, Some("tokenswitch_auth_error"), Rejected),
            (
                429,
                Some("tokenswitch_user_concurrency_limit_exceeded"),
                Blocked,
            ),
            (
                409,
                Some("tokenswitch_share_concurrency_limit_exceeded"),
                Blocked,
            ),
            (
                429,
                Some("tokenswitch_provider_account_concurrency_limit_exceeded"),
                Rejected,
            ),
            (502, None, Unknown),
            (403, None, Unknown),
            (429, None, Unknown),
            (404, None, Rejected),
            (499, None, Stopped),
        ] {
            let mut log = request(code, kind);
            log.provider_id = "unresolved-route".into();
            let matches: Vec<_> = [Service, Stopped, Blocked, Rejected, Unknown]
                .into_iter()
                .filter(|c| FailureFilter::Class(*c).matches(&log))
                .collect();
            assert_eq!(matches, [expected]);
        }
        let mut log = request(502, Some("server_restarted"));
        log.stream_status = Some("interrupted".into());
        assert_eq!(failure_class(&log), Some(Unknown));
        log.delivery_failure = Some("downstream_cancelled".into());
        log.status_code = 404;
        assert_eq!(failure_class(&log), Some(Stopped));
    }

    #[test]
    fn local_blocks_keep_legacy_payload_and_audit_projection_and_respect_priority() {
        use crate::logging::{AuditEvent, AuditRequestDetails};
        let mut log = request(403, Some("tokenswitch_forbidden"));
        log.provider_id = "unresolved-route".into();
        let old = serde_json::to_vec(&log).unwrap();
        let legacy: UsageLog = serde_json::from_slice(&old).unwrap();
        assert_eq!(failure_class(&legacy), Some(Rejected));
        let block = ShareBlock {
            reason: BlockReason::UserExpired,
            operations: Vec::new(),
            limit: None,
        };
        log.share_block = Some(block.clone());
        assert_eq!(serde_json::to_vec(&log).unwrap(), old);
        assert_eq!(failure_class(&log), Some(Blocked));
        let mut event = AuditEvent::new("inference.request.rejected");
        event.failure_kind = log.failure_kind.clone();
        let before = serde_json::to_value(&event).unwrap();
        AuditRequestDetails {
            share_block: Some(block.clone()),
            ..Default::default()
        }
        .apply_to(&mut event);
        assert_eq!(serde_json::to_value(event).unwrap(), before);
        log.stream_status = Some("client_cancelled".into());
        assert_eq!(failure_class(&log), Some(Stopped));
        assert!(!FailureFilter::Block(block.reason).matches(&log));
        let mut failed = request(502, Some("upstream_connect_error"));
        failed.share_block = Some(block);
        assert_eq!(failure_class(&failed), Some(Service));
        assert!(FailureFilter::Block(BlockReason::UserExhausted)
            .matches(&request(403, Some("value_quota_exhausted"))));
        assert!(
            FailureFilter::Block(BlockReason::UserParallelLimit).matches(&request(
                409,
                Some("tokenswitch_user_concurrency_limit_exceeded")
            ))
        );
    }
}
