use axum::http::{header::RETRY_AFTER, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::clients::oauth::amazon_q_device::AmazonQDeviceError;
use crate::clients::oauth::codebuddy::CodeBuddyClientError;
use crate::clients::oauth::codex_device::CodexDeviceError;
use crate::clients::oauth::copilot_device::CopilotDeviceError;
use crate::clients::oauth::grok_device::GrokDeviceError;
use crate::clients::oauth::kimi_device::KimiDeviceError;
use crate::clients::oauth::kiro_device::KiroDeviceError;
use crate::clients::oauth::trae::TraeClientError;
use crate::clients::router::email_auth::EmailAuthError;
use crate::proxy;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InferenceSurface {
    OpenAi,
    Anthropic,
    Gemini,
}

#[derive(Debug)]
pub(crate) struct InferenceApiError {
    policy: Option<proxy::policy::Signal>,
    surface: InferenceSurface,
    status: StatusCode,
    message: String,
    code: &'static str,
    error_type: &'static str,
    retryable: bool,
    retry_after_seconds: Option<u64>,
    scope: Option<&'static str>,
    current: Option<u32>,
    limit: Option<u32>,
    request_id: Option<String>,
    param: Option<&'static str>,
    extra_details: Option<Value>,
}

impl InferenceApiError {
    pub(crate) fn proxy(
        surface: InferenceSurface,
        request_id: Option<String>,
        error: proxy::ProxyError,
    ) -> Self {
        let concurrency = error.concurrency_metadata();
        let rejection = error.devin_rejection();
        let (status, error_type) = rejection.map_or_else(
            || (error.status, error.error_type()),
            |reason| reason.presentation(surface == InferenceSurface::Anthropic),
        );
        Self {
            policy: proxy::policy::Signal::from_error(&error).or_else(|| {
                (rejection == Some(proxy::DevinUpstreamRejection::ContentPolicy))
                    .then_some(proxy::policy::Signal::Policy)
            }),
            surface,
            status,
            message: rejection.map_or_else(
                || error.client_message().to_owned(),
                |reason| reason.message_for_request(request_id.as_deref()),
            ),
            code: error.error_code(),
            error_type,
            retryable: error.retryable(),
            retry_after_seconds: error.retry_after_seconds(),
            scope: error.error_scope(),
            current: concurrency.map(|metadata| metadata.current),
            limit: concurrency.map(|metadata| metadata.limit),
            request_id,
            param: error.error_param(),
            extra_details: error.error_details(),
        }
    }

    pub(crate) fn api(
        surface: InferenceSurface,
        request_id: Option<String>,
        error: ApiError,
    ) -> Self {
        let policy = if error.status == StatusCode::BAD_REQUEST {
            error.code.and_then(proxy::policy::Signal::failure)
        } else {
            None
        };
        Self {
            policy,
            surface,
            status: error.status,
            message: error.message,
            code: error.code.unwrap_or_else(|| api_error_code(error.status)),
            error_type: error
                .error_type
                .unwrap_or_else(|| api_error_type(error.status)),
            retryable: error.retryable.unwrap_or(false),
            retry_after_seconds: error.retry_after_seconds,
            scope: if policy.is_some() {
                Some("request")
            } else {
                (error.code == Some("provider_requested_model_filtered")).then_some("provider")
            },
            current: None,
            limit: None,
            request_id,
            param: None,
            extra_details: if matches!(
                error.code,
                Some("price_unavailable" | "unsupported_feature" | "tokenswitch_rate_limited")
            ) {
                error.details.map(|details| *details)
            } else {
                None
            },
        }
    }

    fn details(&self) -> Value {
        let mut details = Map::new();
        if let Some(Value::Object(extra)) = &self.extra_details {
            details.extend(extra.clone());
        }
        details.insert("retryable".to_string(), Value::Bool(self.retryable));
        if self.code == "value_quota_exhausted" {
            if let Some((_, resets_at)) = self.message.split_once("; resets at ") {
                details.insert(
                    "resetsAt".to_string(),
                    Value::String(resets_at.trim().to_string()),
                );
            }
        }
        if let Some(scope) = self.scope {
            details.insert("scope".to_string(), Value::String(scope.to_string()));
            if scope == "account_rate_limit" {
                if let Some(provider_id) = self
                    .message
                    .strip_prefix("provider ")
                    .and_then(|rest| rest.split_once(" account is "))
                    .map(|(provider_id, _)| provider_id)
                {
                    details.insert(
                        "providerId".to_string(),
                        Value::String(provider_id.to_string()),
                    );
                }
                if let Some(retry_at) = self
                    .message
                    .split_once("(until ")
                    .and_then(|(_, rest)| rest.split_once(')'))
                    .map(|(retry_at, _)| retry_at)
                {
                    details.insert("retryAt".to_string(), Value::String(retry_at.to_string()));
                }
            }
        }
        if refused_before_upstream(self.code) {
            details.insert("upstreamSent".into(), Value::Bool(false));
        }
        if let Some(current) = self.current {
            details.insert("current".to_string(), Value::from(current));
        }
        if let Some(limit) = self.limit {
            details.insert("limit".to_string(), Value::from(limit));
        }
        Value::Object(details)
    }

    fn body(&self) -> Value {
        match self.surface {
            InferenceSurface::OpenAi => json!({
                "error": {
                    "message": self.message,
                    "type": self.error_type,
                    "code": self.code,
                    "param": self.param,
                    "details": self.details(),
                },
                "request_id": self.request_id,
            }),
            InferenceSurface::Anthropic => json!({
                "type": "error",
                "error": {
                    "type": self.error_type,
                    "message": self.message,
                    "code": self.code,
                    "details": self.details(),
                },
                "request_id": self.request_id,
            }),
            InferenceSurface::Gemini => {
                let mut metadata = Map::new();
                if let Some(Value::Object(extra)) = &self.extra_details {
                    for (key, value) in extra {
                        if !value.is_null() {
                            metadata.insert(
                                key.clone(),
                                Value::String(
                                    value
                                        .as_str()
                                        .map(str::to_owned)
                                        .unwrap_or_else(|| value.to_string()),
                                ),
                            );
                        }
                    }
                }
                metadata.insert("code".to_string(), Value::String(self.code.to_string()));
                metadata.insert(
                    "retryable".to_string(),
                    Value::String(self.retryable.to_string()),
                );
                if refused_before_upstream(self.code) {
                    metadata.insert("upstreamSent".into(), Value::String("false".into()));
                }
                if let Some(scope) = self.scope {
                    metadata.insert("scope".to_string(), Value::String(scope.to_string()));
                }
                if let Some(current) = self.current {
                    metadata.insert("current".to_string(), Value::String(current.to_string()));
                }
                if let Some(limit) = self.limit {
                    metadata.insert("limit".to_string(), Value::String(limit.to_string()));
                }
                if let Some(request_id) = self.request_id.as_deref() {
                    metadata.insert(
                        "requestId".to_string(),
                        Value::String(request_id.to_string()),
                    );
                }
                json!({
                    "error": {
                        "code": self.status.as_u16(),
                        "message": self.message,
                        "status": proxy::gemini_rpc_status(self.status),
                        "details": [{
                            "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                            "reason": self.code.to_ascii_uppercase(),
                            "domain": "tokenswitch",
                            "metadata": metadata,
                        }],
                    }
                })
            }
        }
    }
}

/// The service's own limits rejected the request, so nothing was sent.
fn refused_before_upstream(code: &str) -> bool {
    code == "provider_requested_model_filtered"
        || crate::domain::usage::traffic::server_tool_unsupported(Some(code))
}

/// Process-local provenance. An upstream response cannot set this extension.
#[derive(Clone)]
pub(super) struct LocalInferenceCode(pub &'static str);

impl IntoResponse for InferenceApiError {
    fn into_response(self) -> Response {
        let mut response = (self.status, Json(self.body())).into_response();
        response
            .extensions_mut()
            .insert(LocalInferenceCode(self.code));
        if let Some(signal) = self.policy {
            response.extensions_mut().insert(signal);
        }
        if refused_before_upstream(self.code) {
            response
                .headers_mut()
                .insert("x-tokenswitch-upstream-sent", HeaderValue::from_static("0"));
        }
        response.headers_mut().insert(
            "x-tokenswitch-error-code",
            HeaderValue::from_static(self.code),
        );
        if let Some(scope) = self.scope {
            response
                .headers_mut()
                .insert("x-tokenswitch-error-scope", HeaderValue::from_static(scope));
        }
        if let Some(request_id) = self.request_id.as_deref() {
            if let Ok(value) = HeaderValue::from_str(request_id) {
                response
                    .headers_mut()
                    .insert("x-tokenswitch-request-id", value.clone());
                response.headers_mut().insert("x-request-id", value);
            }
        }
        if let Some(seconds) = self.retry_after_seconds {
            if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
                response.headers_mut().insert(RETRY_AFTER, value);
            }
        }
        // OpenAI clients and our request audit default to retrying a 429
        // without this header, even when the JSON says retryable=false.
        if self.surface == InferenceSurface::Anthropic
            || self.code == "conversation_history_unreadable"
            || (self.surface == InferenceSurface::OpenAi
                && self.status == StatusCode::TOO_MANY_REQUESTS
                && !self.retryable)
        {
            response.headers_mut().insert(
                "x-should-retry",
                HeaderValue::from_static(if self.retryable { "true" } else { "false" }),
            );
        }
        response
    }
}

fn api_error_code(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST => "tokenswitch_invalid_request",
        StatusCode::UNAUTHORIZED => "tokenswitch_auth_error",
        StatusCode::FORBIDDEN => "tokenswitch_forbidden",
        StatusCode::NOT_FOUND => "tokenswitch_not_found",
        StatusCode::CONFLICT => "tokenswitch_conflict",
        StatusCode::TOO_MANY_REQUESTS => "tokenswitch_rate_limited",
        StatusCode::SERVICE_UNAVAILABLE => "tokenswitch_no_available_provider",
        _ if status.is_server_error() => "tokenswitch_proxy_error",
        _ => "tokenswitch_invalid_request",
    }
}

fn api_error_type(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST => "invalid_request_error",
        StatusCode::UNAUTHORIZED => "authentication_error",
        StatusCode::FORBIDDEN => "permission_error",
        StatusCode::NOT_FOUND => "not_found_error",
        StatusCode::CONFLICT => "conflict_error",
        StatusCode::TOO_MANY_REQUESTS => "rate_limit_error",
        StatusCode::SERVICE_UNAVAILABLE => "unavailable_error",
        _ if status.is_server_error() => "proxy_error",
        _ => "invalid_request_error",
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct ErrorResponse {
    pub(crate) ok: bool,
    pub(crate) error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) code: Option<&'static str>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub(crate) error_type: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) retryable: Option<bool>,
    #[serde(rename = "retryAfterSeconds", skip_serializing_if = "Option::is_none")]
    pub(crate) retry_after_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) details: Option<Value>,
}

#[derive(Debug)]
pub struct ApiError {
    pub(crate) status: StatusCode,
    pub(crate) message: String,
    pub(crate) code: Option<&'static str>,
    pub(crate) error_type: Option<&'static str>,
    pub(crate) retryable: Option<bool>,
    pub(crate) retry_after_seconds: Option<u64>,
    pub(crate) details: Option<Box<Value>>,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            code: None,
            error_type: None,
            retryable: None,
            retry_after_seconds: None,
            details: None,
        }
    }

    pub(crate) fn antigravity_retired() -> Self {
        let mut error = Self::new(
            StatusCode::GONE,
            crate::domain::providers::model::ProviderType::ANTIGRAVITY_RETIREMENT_REASON,
        );
        error.code = Some(crate::proxy::ProxyError::ANTIGRAVITY_RETIRED_CODE);
        error
    }

    pub(crate) fn bad_request(error: impl std::fmt::Display) -> Self {
        Self::new(StatusCode::BAD_REQUEST, error.to_string())
    }

    pub(crate) fn invalid_import(reason: impl std::fmt::Display) -> Self {
        let reason = reason.to_string();
        Self::bad_request_code("account_import_invalid", &reason)
            .with_details(json!({"reason": reason}))
    }

    pub(crate) fn import_without_credentials(reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self::bad_request_code("account_import_invalid", &reason)
            .with_details(json!({"reason": reason, "kind": "no_credentials"}))
    }

    pub(crate) fn account_import(self) -> Self {
        if self.code.is_none() && self.status == StatusCode::BAD_REQUEST {
            return Self::invalid_import(self.message);
        }
        self
    }

    // Admin authentication has already succeeded. A failed provider login
    // must not invalidate the administrator's session.
    pub(crate) fn login_input(mut self) -> Self {
        if self.code.is_some() {
            return self;
        }
        match self.status {
            StatusCode::UNAUTHORIZED | StatusCode::GONE => {
                if self.message.contains("denied") || self.message.contains("rejected") {
                    self.status = StatusCode::BAD_REQUEST;
                    self.code = Some("provider_oauth_code_rejected");
                } else {
                    self.status = StatusCode::GONE;
                    self.code = Some("provider_oauth_flow_expired");
                }
            }
            StatusCode::CONFLICT
                if self.message.contains("expired") || self.message.contains("cancelled") =>
            {
                self.code = Some("provider_oauth_flow_expired");
            }
            _ => {}
        }
        self
    }

    pub(crate) fn bad_request_code(code: &'static str, error: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message: error.into(),
            code: Some(code),
            error_type: None,
            retryable: None,
            retry_after_seconds: None,
            details: None,
        }
    }

    pub(crate) fn unauthorized(error: impl Into<String>) -> Self {
        Self::new(StatusCode::UNAUTHORIZED, error.into())
    }

    /// Only an invalid console credential should initiate a Web session renewal.
    /// Called at management boundaries after checking the administrator, never
    /// by signed discovery or inference.
    pub(crate) fn provider_operation(mut self) -> Self {
        if self.code == Some("tokenswitch_auth_error") {
            return self;
        }
        if self.status == StatusCode::UNAUTHORIZED {
            return Self::unprocessable_code(
                "provider_reauthorization_required",
                "The provider account requires reauthorization",
            );
        }
        if self.code.is_none() {
            self.code = match self.status {
                StatusCode::TOO_MANY_REQUESTS => Some("provider_rate_limited"),
                StatusCode::FORBIDDEN => Some("provider_access_denied"),
                StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE => {
                    Some("provider_upstream_unavailable")
                }
                _ => None,
            };
        }
        self
    }

    pub(crate) fn provider_login_flow(self) -> Self {
        if self.status == StatusCode::UNAUTHORIZED && self.code != Some("tokenswitch_auth_error") {
            return Self::unprocessable_code(
                "provider_oauth_flow_expired",
                "The provider authorization flow is unavailable. Start sign-in again.",
            );
        }
        self.provider_operation()
    }

    pub(crate) fn forbidden(error: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, error.into())
    }

    pub(crate) fn conflict(error: impl Into<String>) -> Self {
        let mut error = Self::new(StatusCode::CONFLICT, error.into());
        error.code = match error.message.as_str() {
            "Client restart in progress" => Some("client_restart_in_progress"),
            "Client update in progress" | "Client update already in progress" => {
                Some("client_update_in_progress")
            }
            "Codex account changed"
            | "Muse account changed"
            | "Muse Web account changed during quota inspection" => {
                Some("tokenswitch_account_revision_conflict")
            }
            _ => None,
        };
        error
    }

    pub(crate) fn counter_repair(error: anyhow::Error) -> Self {
        match error.to_string().as_str() {
            "COUNTER_PREVIEW_STALE" | "QUOTA_CYCLE_CONFLICT" => Self::conflict_code(
                "COUNTER_PREVIEW_STALE",
                "Usage changed. Review the current differences again.",
            ),
            "QUOTA_LEDGER_UNAVAILABLE" => Self::account_quota_preview(error),
            _ => Self::internal(error),
        }
    }

    pub(crate) fn conflict_code(code: &'static str, error: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: error.into(),
            code: Some(code),
            error_type: None,
            retryable: None,
            retry_after_seconds: None,
            details: None,
        }
    }

    pub(crate) fn unprocessable_code(code: &'static str, error: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message: error.into(),
            code: Some(code),
            error_type: None,
            retryable: Some(false),
            retry_after_seconds: None,
            details: None,
        }
    }

    pub(crate) fn provider_contract_mismatch(error: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            message: error.into(),
            code: Some("tokenswitch_provider_contract_mismatch"),
            error_type: Some("provider_contract_mismatch"),
            retryable: Some(false),
            retry_after_seconds: None,
            details: None,
        }
    }

    pub(crate) fn not_implemented(error: impl std::fmt::Display) -> Self {
        Self::new(StatusCode::NOT_IMPLEMENTED, error.to_string())
    }

    pub(crate) fn feature_disabled(error: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            message: error.into(),
            code: Some("tokenswitch_feature_disabled"),
            error_type: Some("feature_disabled"),
            retryable: Some(false),
            retry_after_seconds: None,
            details: None,
        }
    }

    pub(crate) fn web_invoke_unknown(command: impl Into<String>) -> Self {
        let command = command.into();
        Self {
            status: StatusCode::NOT_IMPLEMENTED,
            message: format!(
                "legacy invoke command '{command}' is not registered in tokenswitch-client"
            ),
            code: Some("tokenswitch_web_invoke_unknown"),
            error_type: Some("web_invoke_unknown"),
            retryable: Some(false),
            retry_after_seconds: None,
            details: None,
        }
    }

    pub(crate) fn web_invoke_not_wired(error: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_IMPLEMENTED,
            message: error.into(),
            code: Some("tokenswitch_web_invoke_not_wired"),
            error_type: Some("web_invoke_not_wired"),
            retryable: Some(false),
            retry_after_seconds: None,
            details: None,
        }
    }

    pub(crate) fn bad_gateway(error: impl std::fmt::Display) -> Self {
        Self::new(StatusCode::BAD_GATEWAY, error.to_string())
    }

    pub(crate) fn service_unavailable_code(code: &'static str, error: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: error.into(),
            code: Some(code),
            error_type: Some("unavailable_error"),
            retryable: Some(true),
            retry_after_seconds: Some(1),
            details: None,
        }
    }

    pub(crate) fn provider_write(error: anyhow::Error) -> Self {
        use crate::clients::router::client::ModelFilterIntentError;
        if let Some(rejection) =
            error.downcast_ref::<crate::clients::router::client::RouterCodedRejection>()
        {
            let code = match rejection.code.as_str() {
                "share_market_contract_settings_protected" => {
                    Some("share_market_contract_settings_protected")
                }
                "share_model_filter_sync_pending" => Some("share_model_filter_sync_pending"),
                _ => None,
            };
            if let Some(code) = code {
                return Self::conflict_code(code, rejection.message.clone())
                    .with_details(rejection.details.clone());
            }
        }
        // Only the reservation runs on the write path, before local persistence.
        if let Some(failure) = error.downcast_ref::<ModelFilterIntentError>() {
            return match failure {
                ModelFilterIntentError::Rejected(_) => Self::conflict_code(
                    "SHARE_PROVIDER_MODEL_FILTER_ROUTER_REJECTED",
                    "Not saved. Router rejected the model restriction change. Try again later.",
                ),
                ModelFilterIntentError::Unavailable => Self::service_unavailable_code(
                    "SHARE_PROVIDER_MODEL_FILTER_ROUTER_UNAVAILABLE",
                    "Not saved. Router did not confirm the model restriction change. Try again later.",
                ),
            };
        }
        Self::internal(error)
    }

    pub(crate) fn account_quota_preview(error: anyhow::Error) -> Self {
        if let Some(conflict) = error.downcast_ref::<crate::state::QuotaPreviewConflict>() {
            return Self::conflict_code(
                "QUOTA_CYCLE_CONFLICT",
                "Share changed; reload and preview again",
            )
            .with_details(conflict.0.clone());
        }
        Self::internal(error)
    }

    pub(crate) fn internal(error: impl std::fmt::Display) -> Self {
        if crate::domain::sharing::capabilities::CapabilityRejection::from_message(
            &error.to_string(),
        )
        .is_some()
            || error.to_string().starts_with("VALUE_QUOTA_")
            || error.to_string().starts_with("QUOTA_CONVERSION_")
            || error.to_string() == "price_unavailable"
        {
            return Self::value_quota(error);
        }
        if error.to_string() == "SHARE_PROVIDER_MODEL_FILTER_ROUTER_UPGRADE_REQUIRED" {
            return Self::conflict_code(
                "SHARE_PROVIDER_MODEL_FILTER_ROUTER_UPGRADE_REQUIRED",
                "Upgrade the Router to publish Provider request model filters",
            );
        }
        if error.to_string() == "ACCOUNT_RESET_ROUTER_UPGRADE_REQUIRED" {
            return Self::conflict_code(
                "ACCOUNT_RESET_ROUTER_UPGRADE_REQUIRED",
                "Router must negotiate accountResetV1",
            );
        }
        tracing::error!("internal api error: {error}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal server error")
    }

    /// Preview is an admin validation read: policy/validation failures are
    /// 400, revision conflicts 409, storage failures 503 — never a 500.
    pub(crate) fn value_quota_preview(error: anyhow::Error) -> Self {
        let message = error.to_string();
        if message.contains("REVISION_CONFLICT") {
            return Self::value_quota(message);
        }
        if message == "Share not found" {
            return Self::not_found(message);
        }
        if error
            .chain()
            .any(|cause| cause.downcast_ref::<rusqlite::Error>().is_some())
        {
            return Self::value_quota(message);
        }
        Self::bad_request_code("invalid_policy", message)
    }

    /// USD usage edit / reconcile (`set`/`clear`): validation and
    /// precondition failures are typed 400/409 answers, storage failures
    /// 503 — never a 500.
    pub(crate) fn value_usage_edit(error: anyhow::Error) -> Self {
        let message = error.to_string();
        if message == "Share not found" {
            return Self::not_found(message);
        }
        if let Some(detail) = message.strip_prefix("VALUE_QUOTA_NOT_ACTIVE: ") {
            return Self::conflict_code("value_quota_not_active", detail.to_owned());
        }
        if let Some(detail) = message.strip_prefix("VALUE_QUOTA_TARGET_INVALID: ") {
            return Self::bad_request_code("quota_target_invalid", detail.to_owned());
        }
        if error.chain().any(|cause| {
            cause
                .downcast_ref::<crate::domain::usage::value_pricing::ValueError>()
                .is_some()
        }) {
            return Self::bad_request_code(
                "quota_target_invalid",
                "The target is not a valid unsigned picos amount",
            );
        }
        Self::value_quota(message)
    }

    pub(crate) fn value_quota(error: impl std::fmt::Display) -> Self {
        if let Some(rejection) =
            crate::domain::sharing::capabilities::CapabilityRejection::from_message(
                &error.to_string(),
            )
        {
            let mut error = Self::new(
                StatusCode::from_u16(rejection.status).unwrap(),
                rejection.code,
            );
            error.code = Some(rejection.code);
            return error;
        }

        let message = error.to_string();
        if message.starts_with("QUOTA_CONVERSION_") {
            return Self::conflict_code("quota_conversion_conflict", message);
        }
        if let Some(json) = message.strip_prefix("VALUE_QUOTA_PRICE_COVERAGE: ") {
            let mut error = Self::bad_request_code(
                "invalid_policy",
                "The configured execution model is not priced in the active tariff. Set its price or wait for activation.",
            );
            error.details = serde_json::from_str(json).ok();
            return error;
        }
        if [
            "REVISION_CONFLICT",
            "WATERMARK_CONFLICT",
            "WINDOW_CONFLICT",
            "OPERATION_CONFLICT",
        ]
        .iter()
        .any(|code| message.contains(code))
        {
            return Self::conflict_code(
                "quota_revision_conflict",
                "Quota policy or usage changed; refresh the authoritative preview before retrying",
            );
        }
        if message.contains("TARGET_BELOW_OBSERVED") {
            return Self::bad_request_code(
                "quota_target_invalid",
                "The target cannot be below observed usage or outside the supported range",
            );
        }
        if message.contains("RESOURCE_ROUTER_UPGRADE") || message.contains("RESOURCE_UPGRADE") {
            return Self::conflict_code(
                "resource_upgrade_required",
                "Resource metering requires Router v11 negotiation and an acknowledged v2 tariff",
            );
        }
        if message.contains("RESOURCE_POLICY_REQUIRED") {
            return Self::bad_request_code(
                "resource_policy_required",
                "This operation requires an explicitly selected resource-metering USD policy and its resource prices",
            );
        }
        if message == "price_unavailable" {
            let mut error = Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "No verified tariff for this execution model and tier",
            );
            error.code = Some("price_unavailable");
            return error;
        }
        tracing::warn!(%message, "USD-equivalent quota control unavailable");
        let mut error = Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "USD-equivalent metering is unavailable; check coverage, storage and acknowledged tariff readiness",
        );
        error.code = Some("quota_unavailable");
        error
    }

    pub(crate) fn not_found(error: impl Into<String>) -> Self {
        let mut error = Self::new(StatusCode::NOT_FOUND, error.into());
        error.code = match error.message.as_str() {
            "provider not found"
            | "Provider Bundle not found"
            | "OpenAI OAuth Provider not found" => Some("tokenswitch_provider_not_found"),
            "share not found" | "Share not found" => Some("tokenswitch_share_not_found"),
            "account not found"
            | "codex oauth account not found"
            | "Muse Web account not found"
            | "Devin Account was not found" => Some("tokenswitch_account_not_found"),
            text if text.starts_with("provider not found: ") => {
                Some("tokenswitch_provider_not_found")
            }
            text if text.starts_with("share not found: ") => Some("tokenswitch_share_not_found"),
            text if text.starts_with("Codex account not found: ") => {
                Some("tokenswitch_codex_account_not_found")
            }
            _ => None,
        };
        error
    }

    pub(crate) fn proxy(error: proxy::ProxyError) -> Self {
        let code = error.error_code();
        let error_type = error.error_type();
        let retryable = error.retryable();
        let message = error.client_message().to_string();
        let retry_after_seconds = error.retry_after_seconds();
        Self {
            status: error.status,
            message,
            code: Some(code),
            error_type: Some(error_type),
            retryable: Some(retryable),
            retry_after_seconds,
            details: error.error_details().map(Box::new),
        }
    }

    pub(crate) fn with_retry_after_ms(mut self, retry_after_ms: Option<i64>) -> Self {
        self.retry_after_seconds = retry_after_ms.map(|milliseconds| {
            u64::try_from(milliseconds.max(0))
                .unwrap_or(u64::MAX)
                .saturating_add(999)
                / 1_000
        });
        self
    }

    pub(crate) fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = Some(retryable);
        self
    }

    pub(crate) fn with_details(mut self, details: Value) -> Self {
        self.details = Some(Box::new(details));
        self
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let retry_after_seconds = self.retry_after_seconds;
        let mut response = (
            self.status,
            Json(ErrorResponse {
                ok: false,
                error: self.message,
                code: self.code,
                error_type: self.error_type,
                status: Some(self.status.as_u16()),
                retryable: self.retryable,
                retry_after_seconds,
                details: self.details.map(|details| *details),
            }),
        )
            .into_response();
        if let Some(seconds) = retry_after_seconds {
            if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
                response.headers_mut().insert(RETRY_AFTER, value);
            }
        }
        response
    }
}

pub(crate) fn map_email_auth_error(error: EmailAuthError) -> ApiError {
    ApiError::new(
        StatusCode::from_u16(error.status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
        error.message,
    )
}

// Router verifies the new owner's code and the installation signature here.
// Neither rejection invalidates the administrator's console session.
pub(crate) fn map_owner_change_error(error: EmailAuthError) -> ApiError {
    let mut error = map_email_auth_error(error);
    match (error.status, error.message.as_str()) {
        (
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN,
            "invalid verification code" | "verification code expired or not found",
        ) => {
            error.status = StatusCode::BAD_REQUEST;
            error.code = Some("owner_change_code_rejected");
        }
        (StatusCode::TOO_MANY_REQUESTS, "too many invalid verification attempts") => {
            error.code = Some("owner_change_code_exhausted");
        }
        (StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN, _) => {
            error.status = StatusCode::BAD_GATEWAY;
        }
        _ => {}
    }
    error
}

pub(crate) fn map_share_patch_error(
    error: crate::domain::sharing::shares::SharePatchError,
) -> ApiError {
    match error {
        crate::domain::sharing::shares::SharePatchError::NotFound => {
            ApiError::not_found("share not found")
        }
        crate::domain::sharing::shares::SharePatchError::BindingImmutable => {
            ApiError::conflict_code(
                "tokenswitch_share_binding_immutable",
                "share binding is immutable in ordinary upsert/import; pause the Share and use the binding endpoint",
            )
        }
        crate::domain::sharing::shares::SharePatchError::PolicyDivergent(message) => {
            ApiError::conflict_code("tokenswitch_share_policy_divergent", message)
        }
        crate::domain::sharing::shares::SharePatchError::RevisionConflict {
            expected,
            current,
        } => ApiError::conflict_code(
            "tokenswitch_share_revision_conflict",
            format!(
                "managed grant expected config revision {expected}, current revision is {current}"
            ),
        )
        .with_retryable(true),
        crate::domain::sharing::shares::SharePatchError::GrantRevisionConflict {
            email,
            expected,
            current,
        } => ApiError::conflict_code(
            "tokenswitch_share_user_grant_revision_conflict",
            format!(
                "user grant {email} changed since this editor was opened (expected revision {expected}, current revision {current})"
            ),
        )
        .with_retryable(true),
        crate::domain::sharing::shares::SharePatchError::UsageTargetBelowObserved {
            email,
            target,
            observed,
        } => ApiError::conflict_code(
            "tokenswitch_share_usage_target_below_observed",
            format!(
                "usage target for {email} ({target}) cannot be below observed usage ({observed})"
            ),
        ),
        crate::domain::sharing::shares::SharePatchError::ManagedGrantReadOnly(email) => {
            ApiError::conflict_code(
                "tokenswitch_share_market_grant_read_only",
                format!("Share Market managed user {email} is read-only"),
            )
        }
        crate::domain::sharing::shares::SharePatchError::QuotaCycleConflict { current } => {
            ApiError::conflict_code("QUOTA_CYCLE_CONFLICT", "Account quota cycle changed; preview again")
                .with_retryable(true)
                .with_details(serde_json::json!({ "accountQuotaCycle": current, "previewRequired": true }))
        }
        crate::domain::sharing::shares::SharePatchError::Invalid(message) => {
            match message.as_str() {
                "CAPABILITY_UPGRADE_REQUIRED" => ApiError::conflict_code(
                    "CAPABILITY_UPGRADE_REQUIRED",
                    "Reload the Share editor to use its supported media permissions. For a new Share, save it first, then edit media and tools for the intended user.",
                ),
                "QUOTA_CYCLE_CONFLICT" | "ACCOUNT_RESET_ROUTER_UPGRADE_REQUIRED" => {
                    let code = if message == "QUOTA_CYCLE_CONFLICT" { "QUOTA_CYCLE_CONFLICT" } else { "ACCOUNT_RESET_ROUTER_UPGRADE_REQUIRED" };
                    ApiError::conflict_code(code, message).with_retryable(true)
                }
                "ACCOUNT_RESET_UNSUPPORTED" | "ACCOUNT_RESET_NOT_READY" | "QUOTA_HISTORY_INCOMPLETE" => {
                    let code = match message.as_str() { "ACCOUNT_RESET_UNSUPPORTED" => "ACCOUNT_RESET_UNSUPPORTED",
                        "ACCOUNT_RESET_NOT_READY" => "ACCOUNT_RESET_NOT_READY", _ => "QUOTA_HISTORY_INCOMPLETE" };
                    ApiError::unprocessable_code(code, message)
                }
                _ if message.starts_with("share subdomain is already ") => ApiError::bad_request_code("SHARE_SUBDOMAIN_CONFLICT", message),
                _ if message.starts_with("share slug must be ") => ApiError::bad_request_code("share_subdomain_invalid", message),
                _ if message.starts_with("provider already has ") => ApiError::bad_request_code("tokenswitch_provider_already_shared", message),
                _ if message.contains("tokenPeriodAnchorAtMs") => ApiError::unprocessable_code("INVALID_TOKEN_PERIOD_ANCHOR", message),
                _ => ApiError::bad_request(message),
            }
        }
    }
}

pub(crate) fn map_share_subscription_error(
    error: crate::domain::sharing::subscription_identity::SubscriptionBindingError,
    shares: &crate::domain::sharing::shares::ShareStore,
) -> ApiError {
    use crate::domain::sharing::subscription_identity::SubscriptionBindingError;
    if let SubscriptionBindingError::IdentityConflict {
        existing_share_id, ..
    } = &error
    {
        let name = shares
            .get(existing_share_id)
            .and_then(|share| share.display_name.as_deref());
        return ApiError::conflict_code(error.code(), error.to_string())
            .with_details(json!({"shareId":existing_share_id,"serviceName":name}));
    }
    map_subscription_binding_error(error)
}

pub(crate) fn map_subscription_binding_error(
    error: crate::domain::sharing::subscription_identity::SubscriptionBindingError,
) -> ApiError {
    use crate::domain::sharing::subscription_identity::SubscriptionBindingError as Binding;
    let result = match &error {
        Binding::UnverifiedIdentity { .. } => {
            ApiError::unprocessable_code(error.code(), error.to_string())
        }
        _ => ApiError::conflict_code(error.code(), error.to_string()),
    };
    // Several causes share the existing integrity code. Keep that API contract.
    let reason = match error {
        Binding::AccountMissing { .. } => "account_missing",
        Binding::AccountBindingMissing { .. } | Binding::AccountTypeMismatch { .. } => {
            "account_binding"
        }
        Binding::ProviderMissing { .. } => "provider_missing",
        Binding::ShareNotFound(_) => "share_missing",
        Binding::IdentityConflict {
            existing_share_id, ..
        } => return result.with_details(json!({"shareId":existing_share_id})),
        _ => return result,
    };
    result.with_details(json!({"reason":reason}))
}

pub(crate) fn map_account_write_error(error: anyhow::Error) -> ApiError {
    if let Some(binding) = error
        .downcast_ref::<crate::domain::sharing::subscription_identity::SubscriptionBindingError>(
    ) {
        return map_subscription_binding_error(binding.clone());
    }
    ApiError::internal(error)
}

pub(crate) fn map_codex_active_account_selection_error(
    error: crate::state::CodexActiveAccountSelectionError,
) -> ApiError {
    let code = error.code();
    let message = error.to_string();
    let mut api_error = ApiError::not_found(message);
    api_error.code = Some(code);
    api_error
}

#[cfg(test)]
mod retry_response_tests {
    use axum::response::IntoResponse;
    use http_body_util::BodyExt;

    #[test]
    fn management_errors_preserve_api_messages() {
        use super::{map_share_patch_error, ApiError};
        use crate::domain::sharing::shares::SharePatchError;
        for (message, code) in [
            ("provider not found", "tokenswitch_provider_not_found"),
            (
                "Provider Bundle not found",
                "tokenswitch_provider_not_found",
            ),
            ("account not found", "tokenswitch_account_not_found"),
            ("share not found", "tokenswitch_share_not_found"),
        ] {
            let error = ApiError::not_found(message);
            assert_eq!(error.code, Some(code));
            assert_eq!(error.message, message);
        }
        for (message, code) in [
            ("Client restart in progress", "client_restart_in_progress"),
            (
                "Client update already in progress",
                "client_update_in_progress",
            ),
            (
                "Codex account changed",
                "tokenswitch_account_revision_conflict",
            ),
        ] {
            assert_eq!(ApiError::conflict(message).code, Some(code));
        }
        for (message, code) in [
            (
                "provider already has share other",
                "tokenswitch_provider_already_shared",
            ),
            (
                "provider already has an active share",
                "tokenswitch_provider_already_shared",
            ),
            (
                "share subdomain is already used by other",
                "SHARE_SUBDOMAIN_CONFLICT",
            ),
            (
                "share slug must be 6-30 lowercase DNS characters without '--'",
                "share_subdomain_invalid",
            ),
        ] {
            let error = map_share_patch_error(SharePatchError::Invalid(message.into()));
            assert_eq!(error.code, Some(code));
            assert_eq!(error.message, message);
        }
    }

    #[tokio::test]
    async fn rate_limit_response_exposes_matching_header_and_json_delay() {
        let response = super::ApiError::proxy(crate::proxy::ProxyError::rate_limited(
            "account is cooling down",
            7,
        ))
        .into_response();

        assert_eq!(response.status(), axum::http::StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[axum::http::header::RETRY_AFTER], "7");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["retryAfterSeconds"], 7);
        assert_eq!(json["error"], "account is cooling down");
        assert_eq!(json["retryable"], true);
    }

    #[tokio::test]
    async fn capacity_shed_response_has_stable_code_and_short_retry_delay() {
        let response = super::ApiError::proxy(crate::proxy::ProxyError::upstream_capacity_shed(1))
            .into_response();

        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(response.headers()[axum::http::header::RETRY_AFTER], "1");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["code"], "tokenswitch_upstream_capacity_shed");
        assert_eq!(json["retryAfterSeconds"], 1);
        assert_eq!(json["retryable"], true);
        assert_eq!(
            json["error"],
            "OpenAI Codex upstream is temporarily overloaded; retry shortly"
        );
        assert!(!json["error"]
            .as_str()
            .unwrap_or_default()
            .contains("CC_UPSTREAM_CAPACITY_SHED"));
    }
}

pub(crate) fn map_codex_workspace_rebind_error(
    error: crate::domain::sharing::subscription_identity::CodexWorkspaceRebindError,
) -> ApiError {
    use crate::domain::sharing::subscription_identity::CodexWorkspaceRebindError;

    match error {
        CodexWorkspaceRebindError::ShareNotFound(_)
        | CodexWorkspaceRebindError::AccountNotFound(_) => ApiError::not_found(error.to_string()),
        CodexWorkspaceRebindError::InvalidWorkspace(_) => {
            ApiError::unprocessable_code(error.code(), error.to_string())
        }
        CodexWorkspaceRebindError::SubscriptionBinding(binding) => {
            map_subscription_binding_error(binding)
        }
        CodexWorkspaceRebindError::RevisionConflict { .. }
        | CodexWorkspaceRebindError::MustBePaused
        | CodexWorkspaceRebindError::AccountBindingMismatch
        | CodexWorkspaceRebindError::AccountInUse { .. } => {
            ApiError::conflict_code(error.code(), error.to_string())
        }
    }
}

pub(crate) fn map_copilot_device_error(error: CopilotDeviceError) -> ApiError {
    ApiError::new(
        StatusCode::from_u16(error.status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
        super::providers::redact_provider_test_error(&error.message),
    )
}

pub(crate) fn map_kiro_device_error(error: KiroDeviceError) -> ApiError {
    ApiError::new(
        StatusCode::from_u16(error.status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
        super::providers::redact_provider_test_error(&error.message),
    )
}

pub(crate) fn map_amazon_q_device_error(error: AmazonQDeviceError) -> ApiError {
    ApiError::new(
        StatusCode::from_u16(error.status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
        super::providers::redact_provider_test_error(&error.message),
    )
}

pub(crate) fn map_codex_device_error(error: CodexDeviceError) -> ApiError {
    ApiError::new(
        StatusCode::from_u16(error.status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
        super::providers::redact_provider_test_error(&error.message),
    )
}

pub(crate) fn map_grok_device_error(error: GrokDeviceError) -> ApiError {
    ApiError::new(
        StatusCode::from_u16(error.status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
        super::providers::redact_provider_test_error(&error.message),
    )
}

pub(crate) fn map_kimi_device_error(error: KimiDeviceError) -> ApiError {
    ApiError::new(
        StatusCode::from_u16(error.status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
        super::providers::redact_provider_test_error(&error.message),
    )
}

pub(crate) fn map_qoder_client_error(
    error: crate::clients::oauth::qoder::QoderClientError,
) -> ApiError {
    ApiError::new(
        StatusCode::from_u16(error.status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
        super::providers::redact_provider_test_error(&error.message),
    )
}

pub(crate) fn map_codebuddy_client_error(error: CodeBuddyClientError) -> ApiError {
    ApiError::new(
        error.management_status(),
        super::providers::redact_provider_test_error(&error.message),
    )
}

pub(crate) fn map_trae_client_error(error: TraeClientError) -> ApiError {
    ApiError::new(
        StatusCode::from_u16(error.status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY),
        super::providers::redact_provider_test_error(&error.message),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    #[tokio::test]
    async fn model_filter_reserve_failures_are_distinct_from_uncertain_provider_writes() {
        use crate::clients::router::client;
        use crate::domain::settings::config::ServerConfig;
        let mut config = ServerConfig::empty();
        let mut identity = client::generate_identity_without_installation();
        identity.installation_id = "inst-model-filter".into();
        config.router.identity = Some(identity);
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let unavailable = "SHARE_PROVIDER_MODEL_FILTER_ROUTER_UNAVAILABLE";
        let rejected = "SHARE_PROVIDER_MODEL_FILTER_ROUTER_REJECTED";
        for (status, body, expected, code) in [
            (401, "signature verification failed", 409, rejected),
            (
                403,
                r#"{"code":"unknown","message":"private"}"#,
                409,
                rejected,
            ),
            (408, "", 503, unavailable),
            (502, "private", 503, unavailable),
            (200, "{}", 503, unavailable),
            (
                409,
                r#"{"code":"share_market_contract_settings_protected","details":{"app":"codex"}}"#,
                409,
                "share_market_contract_settings_protected",
            ),
            (
                409,
                r#"{"code":"share_model_filter_sync_pending"}"#,
                409,
                "share_model_filter_sync_pending",
            ),
        ] {
            let app = axum::Router::new().route(
                "/v1/shares/model-filter-intents",
                axum::routing::post(move || async move {
                    (StatusCode::from_u16(status).unwrap(), body)
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            config.router.url = Some(format!("http://{}", listener.local_addr().unwrap()));
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let error = client::model_filter_intents(&http, &config, json!({"op":"reserve"}))
                .await
                .unwrap_err();
            server.abort();
            let error = ApiError::provider_write(error);
            assert_eq!(error.status.as_u16(), expected);
            assert_eq!(error.code, Some(code));
            assert!(!error.message.contains("private"));
            if code == "share_market_contract_settings_protected" {
                assert_eq!(error.details.unwrap()["app"], "codex");
            }
        }
    }

    #[tokio::test]
    async fn upstream_url_removal_preserves_all_inference_error_fields() {
        let message = "proxy upstream request failed: error sending request";
        let code = "tokenswitch_forward_failed";
        for surface in [
            InferenceSurface::Anthropic,
            InferenceSurface::OpenAi,
            InferenceSurface::Gemini,
        ] {
            let error = proxy::ProxyError {
                status: StatusCode::BAD_GATEWAY,
                message: format!(
                    "{message} for url (https://supplier.invalid:43210/path(a)?key=FAKE-KEY)"
                ),
            };
            let response =
                InferenceApiError::proxy(surface, Some("fixture".into()), error).into_response();
            assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
            assert_eq!(response.headers()["x-tokenswitch-error-code"], code);
            assert_eq!(response.headers()["x-tokenswitch-request-id"], "fixture");
            assert_eq!(response.headers()["x-request-id"], "fixture");
            assert_eq!(
                response
                    .headers()
                    .get("x-should-retry")
                    .map(|v| v.to_str().unwrap()),
                (surface == InferenceSurface::Anthropic).then_some("true")
            );
            assert!(!response.headers().contains_key(RETRY_AFTER));
            let expected = match surface {
                InferenceSurface::Anthropic => json!({"type":"error","request_id":"fixture",
                    "error":{"message":message,"type":"upstream_error","code":code,"details":{"retryable":true}}}),
                InferenceSurface::OpenAi => json!({"request_id":"fixture",
                    "error":{"message":message,"type":"upstream_error","code":code,"param":null,"details":{"retryable":true}}}),
                InferenceSurface::Gemini => {
                    json!({"error":{"message":message,"code":502,"status":"UNAVAILABLE",
                    "details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"TOKENSWITCH_FORWARD_FAILED",
                    "domain":"tokenswitch","metadata":{"code":code,"retryable":"true","requestId":"fixture"}}]}})
                }
            };
            assert_eq!(json_body(response).await, expected);
        }
    }

    #[test]
    fn official_key_help_link_survives_proxy_error_rendering() {
        let message = "Get an API key at https://aistudio.google.com/apikey";
        let error = proxy::ProxyError {
            status: StatusCode::UNAUTHORIZED,
            message: message.into(),
        };
        assert_eq!(error.client_message(), message);
    }

    #[test]
    fn policy_errors_are_non_retryable_on_all_surfaces() {
        for surface in [
            InferenceSurface::OpenAi,
            InferenceSurface::Anthropic,
            InferenceSurface::Gemini,
        ] {
            let policy = || proxy::ProxyError {
                status: StatusCode::BAD_REQUEST,
                message: "[CC_POLICY] cyber_policy".into(),
            };
            for error in [
                InferenceApiError::proxy(surface, None, policy()),
                InferenceApiError::api(surface, None, ApiError::proxy(policy())),
            ] {
                assert!(!error.retryable);
                assert!(!error.body().to_string().contains("[CC_POLICY]"));
                let response = error.into_response();
                assert_eq!(response.status(), StatusCode::BAD_REQUEST);
                assert_eq!(response.headers()["x-tokenswitch-error-scope"], "request");
                assert_eq!(
                    response.extensions().get::<proxy::policy::Signal>(),
                    Some(&proxy::policy::Signal::Cyber)
                );
                assert!(!response.headers().contains_key(proxy::policy::HEADER));
                assert!(!response
                    .headers()
                    .contains_key("x-tokenswitch-upstream-sent"));
            }
        }
    }

    #[test]
    fn pricing_rejections_keep_readable_messages_and_structured_facts_on_all_surfaces() {
        let price = crate::domain::usage::value_pricing::PriceRejection {
            reason_code: "tariff_not_effective",
            model: "qiniu/conatus-free".into(),
            tier: "standard".into(),
            resource_dimensions: vec!["image.output".into()],
            active_pricing_revision: Some("old".into()),
            pending_pricing_revision: Some("new".into()),
            effective_from_ms: Some(100),
        };
        let proxy = || crate::proxy::ProxyError {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: format!(
                "price_unavailable: {}\n{}",
                serde_json::to_string(&price).unwrap(),
                price.message()
            ),
        };
        for surface in [
            InferenceSurface::OpenAi,
            InferenceSurface::Anthropic,
            InferenceSurface::Gemini,
        ] {
            for error in [
                InferenceApiError::proxy(surface, None, proxy()),
                InferenceApiError::api(surface, None, ApiError::proxy(proxy())),
            ] {
                let body = error.body();
                assert_eq!(error.code, "price_unavailable");
                assert_eq!(body["error"]["message"], price.message());
                let details = if surface == InferenceSurface::Gemini {
                    &body["error"]["details"][0]["metadata"]
                } else {
                    &body["error"]["details"]
                };
                assert_eq!(details["reasonCode"], "tariff_not_effective");
                if surface == InferenceSurface::Gemini {
                    assert_eq!(details["resourceDimensions"], r#"["image.output"]"#);
                } else {
                    assert_eq!(details["resourceDimensions"][0], "image.output");
                }
                assert_eq!(details["model"], "qiniu/conatus-free");
                assert_eq!(details["activePricingRevision"], "old");
                assert_eq!(details["pendingPricingRevision"], "new");
                assert_eq!(
                    details["effectiveFromMs"],
                    if surface == InferenceSurface::Gemini {
                        json!("100")
                    } else {
                        json!(100)
                    }
                );
            }
        }
        let rejected = ApiError::value_quota(
            "VALUE_QUOTA_PRICE_COVERAGE: {\"code\":\"model_price_coverage\",\"reasonCode\":\"model_unpriced\",\"model\":\"qiniu/conatus-free\"}",
        );
        assert_eq!(rejected.status, StatusCode::BAD_REQUEST);
        assert_eq!(rejected.code, Some("invalid_policy"));
        assert_eq!(rejected.details.unwrap()["reasonCode"], "model_unpriced");
        let bounded = crate::domain::usage::value_pricing::diagnostic_identity(&format!(
            "model\n\r\0{}",
            "界".repeat(400)
        ));
        assert_eq!(bounded.chars().count(), 256);
        assert!(!bounded.chars().any(char::is_control));
    }

    #[test]
    fn value_quota_errors_keep_distinct_non_wallet_codes_on_every_inference_surface() {
        for (code, status) in [
            ("value_quota_exhausted", StatusCode::FORBIDDEN),
            ("price_unavailable", StatusCode::SERVICE_UNAVAILABLE),
            ("quota_unavailable", StatusCode::SERVICE_UNAVAILABLE),
        ] {
            for surface in [
                InferenceSurface::OpenAi,
                InferenceSurface::Anthropic,
                InferenceSurface::Gemini,
            ] {
                let error = InferenceApiError::proxy(
                    surface,
                    None,
                    crate::proxy::ProxyError {
                        status,
                        message: format!("{code}: quota test"),
                    },
                );
                assert_eq!(error.code, code);
                assert_eq!(error.error_type, "quota_error");
                assert!(!error.retryable);
            }
        }
        let busy = InferenceApiError::proxy(
            InferenceSurface::Anthropic,
            None,
            crate::proxy::ProxyError::value_quota_busy(),
        );
        assert_eq!(busy.code, "value_quota_busy");
        assert_eq!(busy.status, StatusCode::TOO_MANY_REQUESTS);
        assert!(busy.retryable);
        assert_eq!(busy.retry_after_seconds, Some(2));
        let storage = InferenceApiError::proxy(
            InferenceSurface::OpenAi,
            None,
            crate::proxy::ProxyError::quota_storage_busy(),
        );
        assert_eq!(storage.code, "quota_unavailable");
        assert!(storage.retryable);
        assert_eq!(storage.retry_after_seconds, Some(5));
        let exhausted = InferenceApiError::proxy(
            InferenceSurface::OpenAi,
            None,
            crate::proxy::ProxyError {
                status: StatusCode::FORBIDDEN,
                message: "value_quota_exhausted: API-equivalent usage limit reached; resets at 2026-11-01T00:00:00Z".into(),
            },
        );
        assert_eq!(exhausted.details()["resetsAt"], "2026-11-01T00:00:00Z");
        assert_eq!(
            ApiError::value_quota_preview(anyhow::anyhow!("invalid token period anchor")).status,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            ApiError::value_quota_preview(anyhow::anyhow!("VALUE_QUOTA_REVISION_CONFLICT")).status,
            StatusCode::CONFLICT
        );
        let inactive = ApiError::value_usage_edit(anyhow::anyhow!(
            "VALUE_QUOTA_NOT_ACTIVE: active USD-equivalent grant required for a@example.com"
        ));
        assert_eq!(inactive.status, StatusCode::CONFLICT);
        assert_eq!(inactive.code, Some("value_quota_not_active"));
        let invalid = ApiError::value_usage_edit(anyhow::anyhow!(
            "VALUE_QUOTA_TARGET_INVALID: clear must not include targetPicos"
        ));
        assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
        assert_eq!(invalid.code, Some("quota_target_invalid"));
        let below = ApiError::value_usage_edit(anyhow::anyhow!(
            "VALUE_QUOTA_TARGET_BELOW_OBSERVED_OR_OUT_OF_RANGE"
        ));
        assert_eq!(below.status, StatusCode::BAD_REQUEST);
        assert_eq!(below.code, Some("quota_target_invalid"));
        let stale = ApiError::value_usage_edit(anyhow::anyhow!("VALUE_QUOTA_REVISION_CONFLICT"));
        assert_eq!(stale.status, StatusCode::CONFLICT);
        assert_eq!(stale.code, Some("quota_revision_conflict"));
        assert_eq!(
            ApiError::value_usage_edit(anyhow::anyhow!("Share not found")).status,
            StatusCode::NOT_FOUND
        );
        assert_ne!(
            ApiError::value_usage_edit(anyhow::anyhow!("disk I/O error")).status,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        let conflict = ApiError::value_quota(anyhow::anyhow!("VALUE_QUOTA_WATERMARK_CONFLICT"));
        assert_eq!(conflict.status, StatusCode::CONFLICT);
        assert_eq!(conflict.code, Some("quota_revision_conflict"));
        let invalid = ApiError::value_quota(anyhow::anyhow!(
            "VALUE_QUOTA_TARGET_BELOW_OBSERVED_OR_OUT_OF_RANGE"
        ));
        assert_eq!(invalid.status, StatusCode::BAD_REQUEST);
        assert_eq!(invalid.code, Some("quota_target_invalid"));
    }

    #[test]
    fn capability_rejections_keep_machine_codes_on_every_inference_surface() {
        use crate::domain::sharing::capabilities::CapabilityRejection;
        for code in [
            "SHARE_CAPABILITY_DISABLED",
            "CAPABILITY_NOT_SUPPORTED",
            "CAPABILITY_CONTEXT_REQUIRED",
            "CAPABILITY_REQUEST_INVALID",
            "CAPABILITY_EXECUTION_QUARANTINED",
            "CAPABILITY_STATE_CHANGED",
            "CAPABILITY_UPGRADE_REQUIRED",
            "QUOTA_COVERAGE_REQUIRED",
            "CAPABILITY_PREVIEW_EXPIRED",
            "MARKET_CAPABILITY_CONFLICT",
        ] {
            let rejection = CapabilityRejection::from_message(code).unwrap();
            let status = StatusCode::from_u16(rejection.status).unwrap();
            for surface in [
                InferenceSurface::OpenAi,
                InferenceSurface::Anthropic,
                InferenceSurface::Gemini,
            ] {
                let proxy = || crate::proxy::ProxyError {
                    status,
                    message: code.into(),
                };
                for error in [
                    InferenceApiError::proxy(surface, None, proxy()),
                    InferenceApiError::api(surface, None, ApiError::proxy(proxy())),
                    InferenceApiError::api(surface, None, ApiError::value_quota(code)),
                ] {
                    assert_eq!(error.code, code);
                    assert_eq!(error.status, status);
                    assert!(!error.retryable);
                    assert!(error.body().to_string().contains(code));
                }
            }
        }
    }

    #[tokio::test]
    async fn opencode_zen_gate_retry_header_matches_json_and_preserves_wait() {
        for (message, category) in [
            ("OpenCode Zen upstream request_gate: HTTP 429; request_id=test; category=free_lane_gate; rejected", "free_lane_gate"),
            ("OpenCode Zen public lane is cooling down; category=local_cooldown; scope=request_profile; cause=free_lane_gate; source_request_ref=test", "local_cooldown"),
        ] {
            let proxy = || proxy::ProxyError::rate_limited(message, 4145);
            for surface in [InferenceSurface::OpenAi, InferenceSurface::Anthropic] {
                for error in [
                    InferenceApiError::proxy(surface, None, proxy()),
                    InferenceApiError::api(surface, None, ApiError::proxy(proxy())),
                ] {
                    let response = error.into_response();
                    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
                    assert_eq!(response.headers()[RETRY_AFTER], "4145");
                    assert_eq!(response.headers()["x-should-retry"], "false");
                    let body = json_body(response).await;
                    assert_eq!(body["error"]["code"], "tokenswitch_rate_limited");
                    let details = &body["error"]["details"];
                    assert_eq!(details["category"], category);
                    assert_eq!(details["retryable"], false);
                    assert_eq!(details["retryAfterSeconds"], 4145);
                    assert_eq!(
                        details["cause"].as_str(),
                        (category == "local_cooldown").then_some("free_lane_gate")
                    );
                }
            }
        }

        let response = InferenceApiError::proxy(
            InferenceSurface::OpenAi,
            None,
            proxy::ProxyError::rate_limited(
                "OpenCode Zen upstream rate_limit: HTTP 429; category=free_usage_limit",
                4145,
            ),
        )
        .into_response();
        assert!(!response.headers().contains_key("x-should-retry"));
        assert_eq!(response.headers()[RETRY_AFTER], "4145");
        assert_eq!(
            json_body(response).await["error"]["details"],
            json!({"retryable":true})
        );
    }

    #[test]
    fn account_rate_limit_inference_error_has_structured_recovery_metadata() {
        let error = InferenceApiError::proxy(
            InferenceSurface::OpenAi,
            Some("request-1".into()),
            crate::proxy::ProxyError::rate_limited(
                "provider provider-1 account is rate_limited (account_rate_limit): upstream rate limit is active, retry in 60s (until 2026-09-17T10:00:00Z)",
                60,
            ),
        );
        let body = error.body();
        assert_eq!(body["error"]["details"]["scope"], "account_rate_limit");
        assert_eq!(body["error"]["details"]["providerId"], "provider-1");
        assert_eq!(body["error"]["details"]["retryAt"], "2026-09-17T10:00:00Z");
    }

    #[tokio::test]
    async fn proxy_api_error_response_includes_stable_code_and_type() {
        let response = ApiError::proxy(crate::proxy::ProxyError::bad_gateway("connection refused"))
            .into_response();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body = json_body(response).await;

        assert_eq!(body["ok"].as_bool(), Some(false));
        assert_eq!(body["code"].as_str(), Some("tokenswitch_forward_failed"));
        assert_eq!(body["type"].as_str(), Some("upstream_error"));
        assert_eq!(body["status"].as_u64(), Some(502));
        assert_eq!(body["retryable"].as_bool(), Some(true));
        assert!(body["error"]
            .as_str()
            .unwrap()
            .contains("connection refused"));
    }

    #[tokio::test]
    async fn cursor_session_loss_has_a_stable_conflict_code() {
        let response = ApiError::proxy(crate::proxy::ProxyError::cursor_session_lost(
            "Cursor session is unavailable",
        ))
        .into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = json_body(response).await;
        assert_eq!(body["code"], "cursor_session_lost");
        assert_eq!(body["error"], "Cursor session is unavailable");
        assert_eq!(body["retryable"], false);
    }

    #[tokio::test]
    async fn revision_conflict_error_preserves_authoritative_details() {
        let response = ApiError::conflict_code(
            "tokenswitch_share_revision_conflict",
            "managed grant expected config revision 3, current revision is 4",
        )
        .with_retryable(true)
        .with_details(serde_json::json!({
            "currentConfigRevision": 4,
            "currentShare": { "shareId": "share-a", "configRevision": 4 },
        }))
        .into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = json_body(response).await;
        assert_eq!(body["code"], "tokenswitch_share_revision_conflict");
        assert_eq!(body["retryable"], true);
        assert_eq!(body["details"]["currentConfigRevision"], 4);
        assert_eq!(body["details"]["currentShare"]["shareId"], "share-a");
        assert_eq!(body["details"]["currentShare"]["configRevision"], 4);
    }

    #[tokio::test]
    async fn previous_response_context_error_uses_stable_openai_shape() {
        let response = InferenceApiError::proxy(
            InferenceSurface::OpenAi,
            Some("request-previous-context".to_string()),
            crate::proxy::ProxyError::response_context_unavailable(),
        )
        .into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = json_body(response).await;
        assert_eq!(body["error"]["type"], "invalid_request_error");
        assert_eq!(body["error"]["code"], "response_context_unavailable");
        assert_eq!(body["error"]["param"], "previous_response_id");
        assert_eq!(
            body["error"]["message"],
            "Required previous response tool context is unavailable"
        );
    }

    #[tokio::test]
    async fn cursor_continuation_in_progress_is_retryable_on_anthropic_surface() {
        let response = InferenceApiError::proxy(
            InferenceSurface::Anthropic,
            Some("request-cursor-continuation".to_string()),
            crate::proxy::ProxyError::cursor_continuation_in_progress(
                "Cursor continuation is already being resumed by another request",
            ),
        )
        .into_response();

        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(
            response
                .headers()
                .get("x-tokenswitch-error-code")
                .and_then(|value| value.to_str().ok()),
            Some("cursor_continuation_in_progress")
        );
        assert_eq!(
            response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
            Some("5")
        );
        assert_eq!(
            response
                .headers()
                .get("x-should-retry")
                .and_then(|value| value.to_str().ok()),
            Some("true")
        );
        let body = json_body(response).await;
        assert_eq!(body["error"]["code"], "cursor_continuation_in_progress");
        assert_eq!(body["error"]["details"]["retryable"], true);
        assert_eq!(
            body["error"]["message"],
            "Cursor continuation is already being resumed by another request"
        );
    }

    #[tokio::test]
    async fn inference_concurrency_errors_use_surface_native_bodies_and_headers() {
        for (surface, expected_path, expected_value) in [
            (
                InferenceSurface::OpenAi,
                "/error/code",
                "tokenswitch_user_concurrency_limit_exceeded",
            ),
            (
                InferenceSurface::Anthropic,
                "/error/code",
                "tokenswitch_user_concurrency_limit_exceeded",
            ),
            (InferenceSurface::Gemini, "/error/status", "ABORTED"),
        ] {
            let response = InferenceApiError::proxy(
                surface,
                Some("request-123".to_string()),
                crate::proxy::ProxyError::concurrency_limited(
                    crate::proxy::ProxyConcurrencyScope::User,
                    2,
                    2,
                    "Your Share user concurrency limit has been reached (2/2).",
                ),
            )
            .into_response();
            assert_eq!(response.status(), StatusCode::CONFLICT);
            assert_eq!(
                response.extensions().get::<LocalInferenceCode>().unwrap().0,
                "tokenswitch_user_concurrency_limit_exceeded"
            );
            assert_eq!(
                response
                    .headers()
                    .get("x-tokenswitch-error-code")
                    .and_then(|value| value.to_str().ok()),
                Some("tokenswitch_user_concurrency_limit_exceeded")
            );
            assert_eq!(
                response
                    .headers()
                    .get("x-tokenswitch-error-scope")
                    .and_then(|value| value.to_str().ok()),
                Some("user")
            );
            assert_eq!(
                response
                    .headers()
                    .get("x-request-id")
                    .and_then(|value| value.to_str().ok()),
                Some("request-123")
            );
            assert!(!response.headers().contains_key(RETRY_AFTER));
            if surface == InferenceSurface::Anthropic {
                assert_eq!(
                    response
                        .headers()
                        .get("x-should-retry")
                        .and_then(|value| value.to_str().ok()),
                    Some("true")
                );
            }
            let body = json_body(response).await;
            assert_eq!(
                body.pointer(expected_path).and_then(Value::as_str),
                Some(expected_value)
            );
            if surface != InferenceSurface::Gemini {
                assert_eq!(body["error"]["details"]["current"], 2);
                assert_eq!(body["error"]["details"]["limit"], 2);
                assert_eq!(body["error"]["details"]["retryable"], true);
            }
        }
    }

    #[tokio::test]
    async fn kiro_tool_json_error_exposes_terminal_code_without_internal_prefix() {
        let error = crate::proxy::kiro::KiroToolJsonError::Incomplete {
            tool_use_id: "toolu_1".to_string(),
            name: "Read".to_string(),
            bytes: 17,
        };
        let response =
            ApiError::proxy(crate::proxy::ProxyError::kiro_tool_json(error)).into_response();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body = json_body(response).await;

        assert_eq!(body["code"].as_str(), Some("TOOL_JSON_INCOMPLETE"));
        assert_eq!(body["type"].as_str(), Some("upstream_tool_json_error"));
        assert_eq!(body["retryable"].as_bool(), Some(false));
        assert!(!body["error"].as_str().unwrap().starts_with('['));

        let response = ApiError::proxy(crate::proxy::ProxyError::kiro_tool_json(
            crate::proxy::kiro::KiroToolJsonError::Limit {
                tool_use_id: "toolu_2".to_string(),
                name: "Write".to_string(),
                bytes: 9,
                max: 8,
            },
        ))
        .into_response();
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body = json_body(response).await;
        assert_eq!(body["code"].as_str(), Some("TOOL_JSON_LIMIT"));
        assert_eq!(body["type"].as_str(), Some("upstream_tool_json_error"));
        assert_eq!(body["retryable"].as_bool(), Some(false));
    }

    #[test]
    fn device_error_mappers_redact_provider_diagnostics() {
        let copilot = map_copilot_device_error(CopilotDeviceError {
            reason: crate::domain::accounts::store::QuotaFailureReason::Other,
            status: reqwest::StatusCode::BAD_GATEWAY,
            message: "request https://client:password@example.com/token?code=private failed"
                .to_string(),
            endpoint_validation: false,
        });
        assert!(!copilot.message.contains("client"));
        assert!(!copilot.message.contains("password"));
        assert!(!copilot.message.contains("private"));

        let kiro = map_kiro_device_error(KiroDeviceError {
            reason: crate::domain::accounts::store::QuotaFailureReason::Other,
            status: reqwest::StatusCode::UNAUTHORIZED,
            message: "provider rejected ksk_abcdefghijklmnop".to_string(),
        });
        assert!(!kiro.message.contains("abcdefghijklmnop"));
        assert!(!kiro.message.contains("mnop"));
        assert!(kiro.message.contains("[REDACTED_KIRO_API_KEY]"));

        let grok = map_grok_device_error(GrokDeviceError {
            status: reqwest::StatusCode::BAD_REQUEST,
            message: "access_token=secret-provider-detail".to_string(),
        });
        assert!(!grok.message.contains("secret-provider-detail"));
        assert!(grok.message.contains("[REDACTED]"));

        let codex = map_codex_device_error(CodexDeviceError {
            status: reqwest::StatusCode::BAD_GATEWAY,
            message: "x".repeat(2_000),
        });
        assert_eq!(codex.message.chars().count(), 800);
    }

    async fn json_body(response: axum::response::Response) -> serde_json::Value {
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&body).unwrap()
    }
}
