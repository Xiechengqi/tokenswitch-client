#![allow(dead_code)]

mod account_headers;
pub mod adapters;
mod agent_client;
mod anthropic_cache_control;
mod anthropic_dateline;
mod anthropic_semantics;
mod anthropic_tool_wire;
mod bedrock;
mod buddy_schema;
mod buddy_wire;
mod cache_injector;
mod chat_reasoning;
mod claude_client_detection;
mod claude_compat;
pub(crate) mod claude_oauth;
mod claude_quota_headers;
pub(crate) mod claude_thread_alias;
pub(crate) mod claude_thread_profile;
pub(crate) mod codebuddy;
pub(crate) mod codebuddy_runtime;
mod codex_compaction;
mod codex_compat;
mod codex_hosted_images;
mod codex_http;
pub(crate) mod codex_image_save;
mod codex_metadata;
pub(crate) mod codex_models;
mod codex_negotiation;
mod codex_request_policy;
mod codex_tools;
mod copilot_model_map;
mod copilot_optimizer;
pub(crate) mod deepseek;
pub(crate) mod deepseek_runtime;
mod devin;
mod downstream_keepalive;
mod execution;
mod forwarder;
pub(crate) use forwarder::codex_session;
pub(crate) use forwarder::codex_ws_turn::Transfer as WsTransfer;
#[cfg(test)]
pub(crate) use forwarder::tests::{
    interrupt_turn_fixture, loopback_turn_fixture, market_turn_fixture, openrouter_probe_fixture,
    signed_turn_fixture,
};
mod gemini_grounding;
mod gemini_response_identity;
mod gemini_semantics;
pub(crate) mod json_schema;
mod muse;
pub(crate) mod responses_estimate;
pub(crate) use gemini_semantics::gemini_rpc_status;
mod grok;
pub(crate) use grok::errors::{
    classify_grok_error, grok_probe_error, verify_grok_probe, GrokError,
};
pub(crate) mod grok_replay;
pub(crate) use grok::results::grok_media_probe_ok;
pub(crate) mod grok_resources;
pub(crate) use forwarder::grok_resources::lookup as lookup_response;
pub(crate) use forwarder::grok_voice::probe as grok_voice_probe;
pub(crate) use forwarder::openai_background::poll_pending as poll_openai_responses;
mod context_length;
mod grok_timing;
pub(crate) mod kimi;
pub(crate) mod kimi_runtime;
pub(crate) mod kiro;
mod kiro_prompt_cache;
mod ollama;
mod openai_capacity_shed;
mod openai_chat_compat;
mod openai_client_video;
pub(crate) mod openai_estimate;
mod openai_media_input;
pub(crate) mod opencode_zen;
mod openrouter_model_map;
mod outbound_identity;
pub(crate) mod outbound_request;
mod overflow_compact;
pub(crate) mod policy;
pub mod protocol_compat;
pub(crate) mod provider_ops;
mod providers;
pub(crate) mod qoder;
pub(crate) mod qoder_runtime;
pub(crate) mod reasoning_bridge;
mod remote_image;
mod request_governance;
pub(crate) mod request_memory;
mod request_timing;
mod response_semantics;
pub(crate) use response_semantics::retry_after_ms_from_headers;
mod responses_phase;
mod responses_tool_identity;
mod responses_transport;
mod responses_wire;
mod retry_policy;
mod router;

/// Read the same account slot counters used by the actual acquisition. Never
/// expose an upstream account identifier to the Router.
pub(crate) async fn market_capacity(
    state: &crate::state::ServerState,
    app: &str,
    provider: &str,
) -> Option<(u32, u32)> {
    let providers = state.providers.read().await;
    let mut bindings = providers
        .providers
        .iter()
        .filter(|p| p.app.as_str() == app && p.provider.id == provider);
    let bound = bindings.next()?;
    if bindings.next().is_some() {
        return None;
    }
    let accounts = state.accounts.read().await;
    let load = router::account_concurrency_for_provider(
        bound,
        &accounts,
        &state.account_in_flight.snapshot(),
    )?;
    Some((load.current, load.max_concurrent?))
}

mod server_tools;
mod sse_transport;
mod stream_transforms;
mod streaming;
mod terminal_detector;
mod thinking;
mod token_estimate;
mod tool_media;
mod tool_schema;
pub(crate) mod trae;
pub(crate) mod trae_runtime;
mod transforms;
mod unique_json;
mod usage;
pub(crate) use usage::{record_model_block, share_reported_model};
pub(crate) mod value_metering;
pub(crate) mod web_session;
pub(crate) mod web_session_runtime;

use serde_json::Value;

pub(crate) use forwarder::canonical_deepseek_request;
pub(crate) use forwarder::fetch_codex_model_menu_manifest;
pub use forwarder::forward;
pub(crate) use forwarder::forward_admitted_responses_ws;
pub use forwarder::forward_codex_alpha_search;
pub(crate) use forwarder::forward_codex_responses;
pub use forwarder::forward_codex_responses_ws;
pub use forwarder::forward_grok_media;
pub(crate) use forwarder::forward_grok_media_provider_test;
pub(crate) use forwarder::forward_provider_test;
pub(crate) use forwarder::refresh_codex_model_capabilities;
pub(crate) use forwarder::request_context_from_headers;
pub(crate) use forwarder::ProviderTestActualModel;
pub(crate) use forwarder::{bind_codex_models_manifest, forward_codex_models_manifest};
pub(crate) use forwarder::{codex_image_models, codex_image_probe_for_model};

pub(crate) fn grok_fixed_api_base_url() -> &'static str {
    grok::default_base_url()
}
pub use forwarder::forward_images_edits;
pub use forwarder::forward_images_generations;
pub(crate) use forwarder::muse_cli::forward as muse_cli;
pub(crate) use forwarder::muse_web::lookup as muse_media_lookup;
pub(crate) use forwarder::{
    validate_and_acquire_share_invocation, validate_and_acquire_share_invocation_value_operation,
};
pub(crate) use request_governance::decode_request_body_for_proxy_with_limit;
pub use router::ProxyRoute;
pub(crate) use sse_transport::SseEventDecoder;

/// Router 未声明上限时，普通 API 档的兜底值。等于本特性上线前的硬编码值。
pub const LEGACY_REQUEST_BODY_LIMIT_BYTES: usize = 2 * 1024 * 1024;
/// Router 未声明上限时，视频档的兜底值。
pub const MEDIA_REQUEST_BODY_LIMIT_BYTES: usize = 32 * 1024 * 1024;
/// Router 未声明上限时，图片档的兜底值。
pub const CODEX_IMAGES_REQUEST_BODY_LIMIT_BYTES: usize = 48 * 1024 * 1024;
pub const MEDIA_RESPONSE_BODY_LIMIT_BYTES: usize = 64 * 1024 * 1024;

pub(super) const MAX_UPSTREAM_RATE_LIMIT_COOLDOWN_MS: i64 = 8 * 24 * 60 * 60 * 1000;

pub(super) fn bounded_upstream_rate_limit_until(now_ms: i64, until_ms: i64) -> i64 {
    until_ms.clamp(
        now_ms.saturating_add(1_000),
        now_ms.saturating_add(MAX_UPSTREAM_RATE_LIMIT_COOLDOWN_MS),
    )
}

pub(crate) use devin::UpstreamRejection as DevinUpstreamRejection;

pub fn capabilities() -> Vec<adapters::AdapterCapability> {
    adapters::all_capabilities()
}

#[derive(Debug)]
pub struct ProxyError {
    pub status: axum::http::StatusCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyConcurrencyScope {
    User,
    Share,
    ProviderAccount,
}

impl ProxyConcurrencyScope {
    fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Share => "share",
            Self::ProviderAccount => "provider_account",
        }
    }

    fn from_str(value: &str) -> Option<Self> {
        match value {
            "user" => Some(Self::User),
            "share" => Some(Self::Share),
            "provider_account" => Some(Self::ProviderAccount),
            _ => None,
        }
    }

    fn error_code(self) -> &'static str {
        match self {
            Self::User => "tokenswitch_user_concurrency_limit_exceeded",
            Self::Share => "tokenswitch_share_concurrency_limit_exceeded",
            Self::ProviderAccount => "tokenswitch_provider_account_concurrency_limit_exceeded",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProxyConcurrencyMetadata {
    pub scope: ProxyConcurrencyScope,
    pub current: u32,
    pub limit: u32,
}

impl std::fmt::Display for ProxyError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ProxyError {}

fn without_request_url(message: &str) -> &str {
    let Some((prefix, target)) = message.split_once(" for url (") else {
        return message;
    };
    if target.ends_with(')')
        && (target.starts_with("https://") || target.starts_with("http://"))
        && !target.contains(char::is_whitespace)
        && [
            "error sending request",
            "builder error",
            "request or response body error",
            "error decoding response body",
            "error following redirect",
            "error upgrading connection",
        ]
        .iter()
        .any(|kind| prefix.ends_with(kind))
    {
        prefix
    } else {
        message
    }
}

impl ProxyError {
    pub(crate) const ANTIGRAVITY_RETIRED_CODE: &'static str =
        "tokenswitch_antigravity_oauth_retired";

    pub(crate) fn devin_rejection(&self) -> Option<DevinUpstreamRejection> {
        DevinUpstreamRejection::from_marker(self.status, &self.message)
    }

    pub(crate) fn retired_provider(
        provider_type: crate::domain::providers::model::ProviderType,
    ) -> Option<Self> {
        provider_type.retirement().map(|(_, reason)| Self {
            status: if provider_type == crate::domain::providers::model::ProviderType::GeminiCli {
                axum::http::StatusCode::BAD_REQUEST
            } else {
                axum::http::StatusCode::GONE
            },
            message: reason.to_owned(),
        })
    }

    const TOOL_JSON_INVALID_PREFIX: &'static str = "[TOOL_JSON_INVALID] ";
    const TOOL_JSON_INCOMPLETE_PREFIX: &'static str = "[TOOL_JSON_INCOMPLETE] ";
    const TOOL_JSON_LIMIT_PREFIX: &'static str = "[TOOL_JSON_LIMIT] ";
    const KIRO_EVENT_STREAM_INVALID_PREFIX: &'static str = "[KIRO_EVENT_STREAM_INVALID] ";
    const KIRO_EVENT_STREAM_LIMIT_PREFIX: &'static str = "[KIRO_EVENT_STREAM_LIMIT] ";
    const KIRO_EVENT_STREAM_TIMEOUT_PREFIX: &'static str = "[KIRO_EVENT_STREAM_TIMEOUT] ";
    const KIRO_UPSTREAM_STREAM_ERROR_PREFIX: &'static str = "[KIRO_UPSTREAM_STREAM_ERROR] ";
    const CURSOR_SESSION_LOST_PREFIX: &'static str = "[CURSOR_SESSION_LOST] ";
    const CURSOR_RESPONSE_STATE_LOST_PREFIX: &'static str = "[CURSOR_RESPONSE_STATE_LOST] ";
    const CURSOR_CONVERSATION_BUSY_PREFIX: &'static str = "[CURSOR_CONVERSATION_BUSY] ";
    const CURSOR_SESSION_CAPACITY_EXHAUSTED_PREFIX: &'static str =
        "[CURSOR_SESSION_CAPACITY_EXHAUSTED] ";
    const CURSOR_CONTINUATION_IN_PROGRESS_PREFIX: &'static str =
        "[CURSOR_CONTINUATION_IN_PROGRESS] ";
    const CURSOR_CONTINUATION_CLAIM_CAPACITY_PREFIX: &'static str =
        "[CURSOR_CONTINUATION_CLAIM_CAPACITY] ";
    const RETRY_AFTER_PREFIX: &'static str = "[CC_RETRY_AFTER_SECONDS=";
    const CODEX_LIMIT_PREFIX: &'static str = "[CC_CODEX_LIMIT] ";
    const CAPACITY_SHED_PREFIX: &'static str = "[CC_UPSTREAM_CAPACITY_SHED] ";
    const CONCURRENCY_PREFIX: &'static str = "[CC_CONCURRENCY:";
    const USER_IDENTITY_REQUIRED_PREFIX: &'static str = "[CC_USER_IDENTITY_REQUIRED] ";
    const PROTOCOL_INCOMPATIBLE_PREFIX: &'static str = "[CC_PROTOCOL_INCOMPATIBLE] ";
    const CODEX_PARENT_UNAVAILABLE_PREFIX: &'static str = "[CODEX_PARENT_UNAVAILABLE] ";
    const CODEX_UNSUPPORTED_PREFIX: &'static str = "[CODEX_UNSUPPORTED] ";
    const RESPONSE_CONTEXT_UNAVAILABLE_PREFIX: &'static str = "[CC_RESPONSE_CONTEXT_UNAVAILABLE] ";
    const REQUEST_MEMORY_EXHAUSTED_PREFIX: &'static str = "[CC_REQUEST_MEMORY_EXHAUSTED] ";

    pub(crate) fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::BAD_REQUEST,
            message: message.into(),
        }
    }

    pub(crate) fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::UNAUTHORIZED,
            message: message.into(),
        }
    }

    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::NOT_FOUND,
            message: message.into(),
        }
    }

    pub(crate) fn conflict(message: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::CONFLICT,
            message: message.into(),
        }
    }

    pub(super) fn concurrency_limited(
        scope: ProxyConcurrencyScope,
        current: u32,
        limit: u32,
        message: impl Into<String>,
    ) -> Self {
        Self {
            status: axum::http::StatusCode::CONFLICT,
            message: format!(
                "{}{scope}:{current}:{limit}] {}",
                Self::CONCURRENCY_PREFIX,
                message.into(),
                scope = scope.as_str(),
            ),
        }
    }

    pub(super) fn user_identity_required(message: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::UNAUTHORIZED,
            message: format!("{}{}", Self::USER_IDENTITY_REQUIRED_PREFIX, message.into()),
        }
    }

    pub(super) fn protocol_incompatible(message: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            message: format!("{}{}", Self::PROTOCOL_INCOMPATIBLE_PREFIX, message.into()),
        }
    }

    pub(super) fn codex_parent_unavailable() -> Self {
        Self {
            status: axum::http::StatusCode::CONFLICT,
            message: format!("{}Previous response not found. Resend the full conversation without previous_response_id.", Self::CODEX_PARENT_UNAVAILABLE_PREFIX),
        }
    }

    pub(super) fn response_context_unavailable() -> Self {
        Self {
            status: axum::http::StatusCode::CONFLICT,
            message: format!(
                "{}Required previous response tool context is unavailable",
                Self::RESPONSE_CONTEXT_UNAVAILABLE_PREFIX
            ),
        }
    }

    pub(super) fn qoder_response_context_unavailable() -> Self {
        Self {
            status: axum::http::StatusCode::CONFLICT,
            message: format!(
                "{}Qoder previous response context is unavailable",
                Self::RESPONSE_CONTEXT_UNAVAILABLE_PREFIX
            ),
        }
    }

    pub(super) fn is_protocol_incompatible(&self) -> bool {
        self.message_without_retry_metadata()
            .starts_with(Self::PROTOCOL_INCOMPATIBLE_PREFIX)
    }

    pub(super) fn cursor_session_lost(message: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::CONFLICT,
            message: format!("{}{}", Self::CURSOR_SESSION_LOST_PREFIX, message.into()),
        }
    }

    pub(super) fn cursor_response_state_lost(message: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::CONFLICT,
            message: format!(
                "{}{}",
                Self::CURSOR_RESPONSE_STATE_LOST_PREFIX,
                message.into()
            ),
        }
    }

    pub(super) fn cursor_conversation_busy(message: impl Into<String>) -> Self {
        Self {
            status: axum::http::StatusCode::CONFLICT,
            message: format!(
                "{}{}",
                Self::CURSOR_CONVERSATION_BUSY_PREFIX,
                message.into()
            ),
        }
    }

    pub(super) fn cursor_session_capacity_exhausted() -> Self {
        Self {
            status: axum::http::StatusCode::SERVICE_UNAVAILABLE,
            message: format!(
                "{}1]{}Cursor live session capacity is exhausted; retry shortly",
                Self::RETRY_AFTER_PREFIX,
                Self::CURSOR_SESSION_CAPACITY_EXHAUSTED_PREFIX,
            ),
        }
    }

    pub(super) fn cursor_continuation_in_progress(message: impl Into<String>) -> Self {
        const RETRY_AFTER_SECONDS: u64 = 5;
        Self {
            status: axum::http::StatusCode::CONFLICT,
            message: format!(
                "{}{RETRY_AFTER_SECONDS}]{}{}",
                Self::RETRY_AFTER_PREFIX,
                Self::CURSOR_CONTINUATION_IN_PROGRESS_PREFIX,
                message.into()
            ),
        }
    }

    pub(super) fn cursor_continuation_claim_capacity_exhausted() -> Self {
        Self {
            status: axum::http::StatusCode::SERVICE_UNAVAILABLE,
            message: format!(
                "{}5]{}Cursor continuation claim capacity is exhausted; retry shortly",
                Self::RETRY_AFTER_PREFIX,
                Self::CURSOR_CONTINUATION_CLAIM_CAPACITY_PREFIX,
            ),
        }
    }

    pub(super) fn upstream_request(error: reqwest::Error) -> Self {
        Self::bad_gateway(error.without_url())
    }

    const BAD_GATEWAY_PREFIX: &'static str = "proxy upstream request failed: ";

    pub(super) fn bad_gateway(error: impl std::fmt::Display) -> Self {
        Self {
            status: axum::http::StatusCode::BAD_GATEWAY,
            message: format!("{}{error}", Self::BAD_GATEWAY_PREFIX),
        }
    }

    /// The upstream stream closed before its terminal event. These are fixed
    /// local diagnostics; malformed frames and identity errors never match.
    fn is_early_stream_end(&self) -> bool {
        self.message
            .strip_prefix(Self::BAD_GATEWAY_PREFIX)
            .is_some_and(|detail| {
                [
                    "upstream stream ended before ",
                    "OpenAI Chat stream ended before ",
                    "Chat stream ended before ",
                    "OpenAI Responses stream ended before ",
                    "Anthropic stream ended before ",
                    "Gemini stream ended before ",
                    "Gemini stream ended without generated output",
                    "Ollama Cloud stream ended before ",
                ]
                .iter()
                .any(|prefix| detail.starts_with(prefix))
            })
    }

    pub(super) fn upstream_capacity_shed(retry_after_seconds: u64) -> Self {
        Self {
            status: axum::http::StatusCode::SERVICE_UNAVAILABLE,
            message: format!(
                "{}{retry_after_seconds}]{}OpenAI Codex upstream is temporarily overloaded; retry shortly",
                Self::RETRY_AFTER_PREFIX,
                Self::CAPACITY_SHED_PREFIX,
            ),
        }
    }

    pub(crate) fn request_memory_exhausted() -> Self {
        Self {
            status: axum::http::StatusCode::SERVICE_UNAVAILABLE,
            message: format!(
                "{}1]{}Request resident-memory capacity exhausted; retry later",
                Self::RETRY_AFTER_PREFIX,
                Self::REQUEST_MEMORY_EXHAUSTED_PREFIX,
            ),
        }
    }

    pub(super) fn is_request_memory_exhausted(&self) -> bool {
        self.message_without_retry_metadata()
            .starts_with(Self::REQUEST_MEMORY_EXHAUSTED_PREFIX)
    }

    pub(crate) fn value_quota_busy() -> Self {
        Self::rate_limited("value_quota_busy: USD-equivalent quota is busy with in-flight requests; retry shortly / 额度暂时被占用，请稍后再试",2)
    }

    fn value_quota_busy_for(
        reason: Option<crate::domain::usage::value_pricing::ValueQuotaBusy>,
    ) -> Self {
        use crate::domain::usage::value_pricing::{ValueQuotaBusy as Reason, PICOS_PER_USD};
        let (seconds,message)=match reason {
            Some(Reason::Running(n)) if n>0 => (10,format!("You already have {n} requests running, which is your limit. Try again when one finishes. / 你已有 {n} 个请求在跑，到上限了。等一个结束后再试")),
            Some(Reason::Reserved(left,s)) if left>0 => {
                let cents=left/(PICOS_PER_USD/100);
                let left=if cents==0 {"<$0.01".into()} else {format!("${}.{:02}",cents/100,cents%100)};
                (s,format!("{left} of your quota is left, but running or just-ended requests are holding it. Try again in {s}s. / 额度还剩 {left}，暂时被正在跑或刚结束的请求占着。{s} 秒后再试"))
            }
            Some(Reason::Unmetered(s)) => (s,format!("Several recent requests were stopped before their usage arrived. Try again in {s}s. / 最近有多个请求中途停止，用量还没确认。{s} 秒后再试")),
            _=>return Self::value_quota_busy(),
        };
        Self::rate_limited(format!("value_quota_busy: {message}"), seconds)
    }

    /// Transient SQLite contention on the quota ledger.
    pub(crate) fn quota_storage_busy() -> Self {
        Self {
            status: axum::http::StatusCode::SERVICE_UNAVAILABLE,
            message: format!(
                "{}5]quota_unavailable: quota storage is busy; retry shortly",
                Self::RETRY_AFTER_PREFIX
            ),
        }
    }

    fn codex_billing_exhausted(code: &str, message: &str) -> Self {
        Self {
            status: axum::http::StatusCode::TOO_MANY_REQUESTS,
            message: format!("{}{code}: {message}", Self::CODEX_LIMIT_PREFIX),
        }
    }

    const CLAUDE_MODEL_LIMIT_PREFIX: &'static str = "[CC_CLAUDE_MODEL_LIMIT] ";

    fn claude_model_limit(message: String, until_ms: i64, now: i64) -> Self {
        Self::rate_limited(
            format!("{}{message}", Self::CLAUDE_MODEL_LIMIT_PREFIX),
            (until_ms.saturating_sub(now).max(1) as u64).div_ceil(1000),
        )
    }

    pub(crate) fn rate_limited(message: impl Into<String>, retry_after_seconds: u64) -> Self {
        Self {
            status: axum::http::StatusCode::TOO_MANY_REQUESTS,
            message: format!(
                "{}{retry_after_seconds}]{}",
                Self::RETRY_AFTER_PREFIX,
                message.into()
            ),
        }
    }

    pub(super) fn kiro_tool_json(error: kiro::KiroToolJsonError) -> Self {
        Self {
            status: axum::http::StatusCode::BAD_GATEWAY,
            message: format!("[{}] {error}", error.code()),
        }
    }

    const CONTEXT_PREFIX: &'static str = "[CC_CONTEXT_LENGTH] ";

    pub(super) fn context_length(message: &str) -> Self {
        Self::bad_request(format!("{}{message}", Self::CONTEXT_PREFIX))
    }

    pub fn client_message(&self) -> &str {
        if let Some(message) = self.message.strip_prefix(Self::CONTEXT_PREFIX) {
            return message;
        }
        if let Some((_, message)) = self.model_rejection().or(self.server_tool_rejection()) {
            return message;
        }
        if policy::Signal::from_error(self).is_some() {
            return "The upstream policy prevented completion of this request";
        }
        if self
            .message_without_retry_metadata()
            .starts_with(Self::CODEX_UNSUPPORTED_PREFIX)
        {
            return "Codex cannot honor the requested fields in strict compatibility mode";
        }
        if let Some(rejection) = self.devin_rejection() {
            return rejection.client_message();
        }
        let message = self
            .concurrency_metadata_and_message()
            .map(|(_, message)| message)
            .unwrap_or_else(|| self.message_without_retry_metadata());
        // Only strip reqwest's trailing request URL. User-facing help links are intentional.
        let message = without_request_url(message);
        if let Some((_, readable)) = message
            .strip_prefix("price_unavailable: ")
            .and_then(|s| s.split_once('\n'))
        {
            return readable;
        }
        message
            .strip_prefix(Self::TOOL_JSON_INVALID_PREFIX)
            .or_else(|| message.strip_prefix(Self::TOOL_JSON_INCOMPLETE_PREFIX))
            .or_else(|| message.strip_prefix(Self::TOOL_JSON_LIMIT_PREFIX))
            .or_else(|| message.strip_prefix(Self::KIRO_EVENT_STREAM_INVALID_PREFIX))
            .or_else(|| message.strip_prefix(Self::KIRO_EVENT_STREAM_LIMIT_PREFIX))
            .or_else(|| message.strip_prefix(Self::KIRO_EVENT_STREAM_TIMEOUT_PREFIX))
            .or_else(|| message.strip_prefix(Self::KIRO_UPSTREAM_STREAM_ERROR_PREFIX))
            .or_else(|| message.strip_prefix(Self::CURSOR_SESSION_LOST_PREFIX))
            .or_else(|| message.strip_prefix(Self::CURSOR_RESPONSE_STATE_LOST_PREFIX))
            .or_else(|| message.strip_prefix(Self::CURSOR_CONVERSATION_BUSY_PREFIX))
            .or_else(|| message.strip_prefix(Self::CURSOR_CONTINUATION_IN_PROGRESS_PREFIX))
            .or_else(|| message.strip_prefix(Self::CURSOR_CONTINUATION_CLAIM_CAPACITY_PREFIX))
            .or_else(|| message.strip_prefix(Self::USER_IDENTITY_REQUIRED_PREFIX))
            .or_else(|| message.strip_prefix(Self::PROTOCOL_INCOMPATIBLE_PREFIX))
            .or_else(|| message.strip_prefix(Self::CODEX_PARENT_UNAVAILABLE_PREFIX))
            .or_else(|| message.strip_prefix(Self::RESPONSE_CONTEXT_UNAVAILABLE_PREFIX))
            .or_else(|| message.strip_prefix(Self::CAPACITY_SHED_PREFIX))
            .or_else(|| message.strip_prefix(Self::CODEX_LIMIT_PREFIX))
            .or_else(|| message.strip_prefix(Self::CLAUDE_MODEL_LIMIT_PREFIX))
            .or_else(|| message.strip_prefix(Self::REQUEST_MEMORY_EXHAUSTED_PREFIX))
            .unwrap_or(message)
    }

    fn zen_free_lane_gate(&self) -> Option<opencode_zen::errors::FreeLaneGate> {
        if self.status != axum::http::StatusCode::TOO_MANY_REQUESTS {
            return None;
        }
        opencode_zen::errors::free_lane_gate(self.message_without_retry_metadata())
    }

    pub fn error_details(&self) -> Option<serde_json::Value> {
        if let Some(gate) = self.zen_free_lane_gate() {
            use opencode_zen::errors::FreeLaneGate;
            let mut details = match gate {
                FreeLaneGate::Upstream => serde_json::json!({"category":"free_lane_gate"}),
                FreeLaneGate::LocalCooldown => {
                    serde_json::json!({"category":"local_cooldown","cause":"free_lane_gate"})
                }
            };
            if let Some(seconds) = self.retry_after_seconds() {
                details["retryAfterSeconds"] = seconds.into();
            }
            return Some(details);
        }
        if let Some(fields) = self
            .message_without_retry_metadata()
            .strip_prefix(Self::CODEX_UNSUPPORTED_PREFIX)
        {
            return Some(
                serde_json::json!({"fields":fields.split(',').collect::<Vec<_>>(),"upstreamSent":false}),
            );
        }
        self.price_details()
    }

    pub fn price_details(&self) -> Option<serde_json::Value> {
        let (json, _) = self
            .message_without_retry_metadata()
            .strip_prefix("price_unavailable: ")?
            .split_once('\n')?;
        serde_json::from_str(json).ok()
    }

    pub fn retry_after_seconds(&self) -> Option<u64> {
        let encoded = self.message.strip_prefix(Self::RETRY_AFTER_PREFIX)?;
        let (seconds, _) = encoded.split_once(']')?;
        seconds.parse::<u64>().ok()
    }

    pub fn concurrency_metadata(&self) -> Option<ProxyConcurrencyMetadata> {
        self.concurrency_metadata_and_message()
            .map(|(metadata, _)| metadata)
    }

    // The bounded ID contains no controls, so even quotes or delimiters in it
    // cannot change the boundary between local metadata and public wording.
    const REQUEST_MODEL_REJECTION: &'static str = "[request_model_filtered]";

    fn model_rejection(&self) -> Option<(&str, &str)> {
        if self.status != axum::http::StatusCode::FORBIDDEN {
            return None;
        }
        self.message
            .strip_prefix(Self::REQUEST_MODEL_REJECTION)?
            .split_once('\n')
    }

    pub(crate) fn check_requested_model(
        policy: &crate::domain::providers::runtime::RuntimeModelPolicy,
        model: Option<&str>,
    ) -> Result<(), Self> {
        let Some(filter) = policy.request_filter() else {
            return Ok(());
        };
        let model = model
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                Self::bad_request("A request model is required by the Provider model filter")
            })?;
        if !filter.allows(model) {
            use crate::domain::providers::request_filter::FilterMode;
            let id = crate::domain::usage::value_pricing::diagnostic_identity(model);
            let quoted = serde_json::Value::String(id.clone());
            let message = match filter.mode {
                FilterMode::Allowlist => {
                    let mut allowed = filter
                        .models
                        .iter()
                        .take(5)
                        .map(|name| name.replace('\\', "\\\\").replace('"', r#"\""#))
                        .collect::<Vec<_>>()
                        .join(", ");
                    if filter.models.len() > 5 {
                        allowed.push_str(&format!(" and {} more", filter.models.len() - 5));
                    }
                    format!(
                        "Model {quoted} is not allowed on this service. Allowed models: {allowed}."
                    )
                }
                FilterMode::Denylist => {
                    format!("Model {quoted} is blocked on this service. Choose another model.")
                }
            };
            return Err(Self {
                status: axum::http::StatusCode::FORBIDDEN,
                message: format!("{}{id}\n{message}", Self::REQUEST_MODEL_REJECTION),
            });
        }
        Ok(())
    }

    pub fn error_scope(&self) -> Option<&'static str> {
        if self.status == axum::http::StatusCode::TOO_MANY_REQUESTS
            && self
                .message_without_retry_metadata()
                .starts_with(Self::CLAUDE_MODEL_LIMIT_PREFIX)
        {
            return Some("model_rate_limit");
        }
        if policy::Signal::from_error(self).is_some() {
            return Some("request");
        }
        if self.model_rejection().is_some() {
            return Some("provider");
        }
        if let Some(rejection) = self.devin_rejection() {
            return rejection.scope();
        }
        self.concurrency_metadata()
            .map(|metadata| metadata.scope.as_str())
            .or_else(|| {
                self.message_without_retry_metadata()
                    .contains("(account_rate_limit)")
                    .then_some("account_rate_limit")
            })
    }

    fn concurrency_metadata_and_message(&self) -> Option<(ProxyConcurrencyMetadata, &str)> {
        let encoded = self
            .message_without_retry_metadata()
            .strip_prefix(Self::CONCURRENCY_PREFIX)?;
        let (metadata, message) = encoded.split_once("] ")?;
        let mut parts = metadata.split(':');
        let scope = ProxyConcurrencyScope::from_str(parts.next()?)?;
        let current = parts.next()?.parse().ok()?;
        let limit = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some((
            ProxyConcurrencyMetadata {
                scope,
                current,
                limit,
            },
            message,
        ))
    }

    fn message_without_retry_metadata(&self) -> &str {
        self.message
            .strip_prefix(Self::RETRY_AFTER_PREFIX)
            .and_then(|encoded| encoded.split_once(']').map(|(_, message)| message))
            .unwrap_or(&self.message)
    }

    pub(crate) fn deepseek_credential_invalid(operation: &str, reason: &str) -> Self {
        Self {
            status: axum::http::StatusCode::BAD_GATEWAY,
            message: format!("deepseek_credential_invalid: DeepSeek {operation} ({reason}). Ask the provider administrator to update the DeepSeek Web access token."),
        }
    }

    pub fn error_code(&self) -> &'static str {
        if self.message == forwarder::sealed_reasoning::MESSAGE {
            return forwarder::sealed_reasoning::HISTORY;
        }
        if let Some(signal) = policy::Signal::from_error(self) {
            return signal.reason();
        }
        for code in ["deepseek_credential_invalid", "deepseek_access_denied"] {
            if self
                .message_without_retry_metadata()
                .strip_prefix(code)
                .is_some_and(|rest| rest.starts_with(": "))
            {
                return code;
            }
        }
        if self.status == axum::http::StatusCode::PAYLOAD_TOO_LARGE
            && self.message.contains("negotiated upstream limit")
        {
            return "websocket_message_too_big";
        }
        if self
            .message_without_retry_metadata()
            .starts_with(Self::CODEX_UNSUPPORTED_PREFIX)
        {
            return "unsupported_feature";
        }
        if self.status == axum::http::StatusCode::BAD_REQUEST
            && (self.message.starts_with(Self::CONTEXT_PREFIX)
                || Some(self.message.as_str()) == GrokError::Context(None).message())
        {
            return "context_length_exceeded";
        }
        if self.model_rejection().is_some() {
            return "provider_requested_model_filtered";
        }
        if let Some((code, _)) = self.server_tool_rejection() {
            return code;
        }
        if let Some(rejection) = self.devin_rejection() {
            return rejection.code();
        }
        let message = self.message_without_retry_metadata();
        if self.status == axum::http::StatusCode::GONE
            && message
                == crate::domain::providers::model::ProviderType::ANTIGRAVITY_RETIREMENT_REASON
        {
            return Self::ANTIGRAVITY_RETIRED_CODE;
        }
        if let Some(code) = message
            .strip_prefix(Self::CODEX_LIMIT_PREFIX)
            .and_then(|m| m.split_once(": "))
            .and_then(|(code, _)| providers::codex::limit_code(code))
        {
            return code;
        }
        if let Some(rejection) =
            crate::domain::sharing::capabilities::CapabilityRejection::from_message(message)
        {
            return rejection.code;
        }
        for code in [
            "value_quota_exhausted",
            "value_quota_busy",
            "price_unavailable",
            "resource_policy_required",
            "quota_unavailable",
        ] {
            if message
                .strip_prefix(code)
                .is_some_and(|suffix| suffix.starts_with(':'))
            {
                return code;
            }
        }
        if self.status == axum::http::StatusCode::SERVICE_UNAVAILABLE {
            for code in [
                "ACCOUNT_RESET_ROUTER_UPGRADE_REQUIRED",
                "ACCOUNT_RESET_NOT_READY",
                "QUOTA_HISTORY_INCOMPLETE",
                "QUOTA_LEDGER_UNAVAILABLE",
                "QUOTA_LEDGER_CAPACITY_LIMIT",
            ] {
                if message.strip_prefix(code).is_some_and(|suffix| {
                    suffix.is_empty() || suffix.starts_with(':') || suffix.starts_with(' ')
                }) {
                    return code;
                }
            }
        }
        if let Some(metadata) = self.concurrency_metadata() {
            return metadata.scope.error_code();
        }
        if message.starts_with(Self::USER_IDENTITY_REQUIRED_PREFIX) {
            return "tokenswitch_user_identity_required";
        }
        if message.starts_with(Self::CAPACITY_SHED_PREFIX) {
            return "tokenswitch_upstream_capacity_shed";
        }
        if message.starts_with(Self::REQUEST_MEMORY_EXHAUSTED_PREFIX) {
            return "tokenswitch_request_memory_exhausted";
        }
        if message.starts_with(Self::PROTOCOL_INCOMPATIBLE_PREFIX) {
            return "tokenswitch_protocol_incompatible";
        }
        if message.starts_with(Self::CODEX_PARENT_UNAVAILABLE_PREFIX) {
            return "previous_response_not_found";
        }
        if message.starts_with(Self::RESPONSE_CONTEXT_UNAVAILABLE_PREFIX) {
            return "response_context_unavailable";
        }
        if message.starts_with(Self::TOOL_JSON_INVALID_PREFIX) {
            return "TOOL_JSON_INVALID";
        }
        if message.starts_with(Self::TOOL_JSON_INCOMPLETE_PREFIX) {
            return "TOOL_JSON_INCOMPLETE";
        }
        if message.starts_with(Self::TOOL_JSON_LIMIT_PREFIX) {
            return "TOOL_JSON_LIMIT";
        }
        if message.starts_with(Self::KIRO_EVENT_STREAM_INVALID_PREFIX) {
            return "KIRO_EVENT_STREAM_INVALID";
        }
        if message.starts_with(Self::KIRO_EVENT_STREAM_LIMIT_PREFIX) {
            return "KIRO_EVENT_STREAM_LIMIT";
        }
        if message.starts_with(Self::KIRO_EVENT_STREAM_TIMEOUT_PREFIX) {
            return "KIRO_EVENT_STREAM_TIMEOUT";
        }
        if message.starts_with(Self::KIRO_UPSTREAM_STREAM_ERROR_PREFIX) {
            return "KIRO_UPSTREAM_STREAM_ERROR";
        }
        if message.starts_with(Self::CURSOR_SESSION_LOST_PREFIX) {
            return "cursor_session_lost";
        }
        if message.starts_with(Self::CURSOR_RESPONSE_STATE_LOST_PREFIX) {
            return "cursor_response_state_lost";
        }
        if message.starts_with(Self::CURSOR_CONVERSATION_BUSY_PREFIX) {
            return "cursor_conversation_busy";
        }
        if message.starts_with(Self::CURSOR_SESSION_CAPACITY_EXHAUSTED_PREFIX) {
            return "cursor_session_capacity_exhausted";
        }
        if message.starts_with(Self::CURSOR_CONTINUATION_IN_PROGRESS_PREFIX) {
            return "cursor_continuation_in_progress";
        }
        if message.starts_with(Self::CURSOR_CONTINUATION_CLAIM_CAPACITY_PREFIX) {
            return "cursor_continuation_claim_capacity_exhausted";
        }
        match self.status {
            axum::http::StatusCode::BAD_REQUEST => "tokenswitch_invalid_request",
            axum::http::StatusCode::UNAUTHORIZED => "tokenswitch_auth_error",
            axum::http::StatusCode::FORBIDDEN => "tokenswitch_forbidden",
            axum::http::StatusCode::NOT_FOUND => "tokenswitch_not_found",
            axum::http::StatusCode::CONFLICT => "tokenswitch_conflict",
            axum::http::StatusCode::TOO_MANY_REQUESTS => "tokenswitch_rate_limited",
            axum::http::StatusCode::UNPROCESSABLE_ENTITY => "tokenswitch_transform_error",
            axum::http::StatusCode::GATEWAY_TIMEOUT => "tokenswitch_timeout",
            axum::http::StatusCode::BAD_GATEWAY => "tokenswitch_forward_failed",
            axum::http::StatusCode::SERVICE_UNAVAILABLE => "tokenswitch_no_available_provider",
            axum::http::StatusCode::INTERNAL_SERVER_ERROR => "tokenswitch_internal_error",
            status if status.is_server_error() => "tokenswitch_proxy_error",
            status if status.is_client_error() => "tokenswitch_invalid_request",
            _ => "tokenswitch_proxy_error",
        }
    }

    pub fn error_type(&self) -> &'static str {
        let message = self.message_without_retry_metadata();
        if matches!(
            self.error_code(),
            "insufficient_quota"
                | "credit_balance_exhausted"
                | "value_quota_exhausted"
                | "value_quota_busy"
                | "price_unavailable"
                | "resource_policy_required"
                | "quota_unavailable"
        ) {
            return "quota_error";
        }
        if self.concurrency_metadata().is_some() {
            return "concurrency_limit_error";
        }
        if message.starts_with(Self::PROTOCOL_INCOMPATIBLE_PREFIX)
            || message.starts_with(Self::CODEX_UNSUPPORTED_PREFIX)
        {
            return "invalid_request_error";
        }
        if message == forwarder::sealed_reasoning::MESSAGE
            || message.starts_with(Self::RESPONSE_CONTEXT_UNAVAILABLE_PREFIX)
            || message.starts_with(Self::CODEX_PARENT_UNAVAILABLE_PREFIX)
        {
            return "invalid_request_error";
        }
        if message.starts_with(Self::TOOL_JSON_INVALID_PREFIX)
            || message.starts_with(Self::TOOL_JSON_INCOMPLETE_PREFIX)
            || message.starts_with(Self::TOOL_JSON_LIMIT_PREFIX)
        {
            return "upstream_tool_json_error";
        }
        if message.starts_with(Self::KIRO_EVENT_STREAM_INVALID_PREFIX)
            || message.starts_with(Self::KIRO_EVENT_STREAM_LIMIT_PREFIX)
            || message.starts_with(Self::KIRO_EVENT_STREAM_TIMEOUT_PREFIX)
            || message.starts_with(Self::KIRO_UPSTREAM_STREAM_ERROR_PREFIX)
        {
            return "upstream_protocol_error";
        }
        match self.status {
            axum::http::StatusCode::BAD_REQUEST => "invalid_request_error",
            axum::http::StatusCode::UNAUTHORIZED => "authentication_error",
            axum::http::StatusCode::FORBIDDEN => "permission_error",
            axum::http::StatusCode::NOT_FOUND => "not_found_error",
            axum::http::StatusCode::CONFLICT => "conflict_error",
            axum::http::StatusCode::TOO_MANY_REQUESTS => "rate_limit_error",
            axum::http::StatusCode::UNPROCESSABLE_ENTITY => "invalid_request_error",
            axum::http::StatusCode::GATEWAY_TIMEOUT => "timeout_error",
            axum::http::StatusCode::BAD_GATEWAY => "upstream_error",
            axum::http::StatusCode::SERVICE_UNAVAILABLE => "unavailable_error",
            status if status.is_server_error() => "proxy_error",
            _ => "proxy_error",
        }
    }

    pub fn retryable(&self) -> bool {
        if policy::Signal::from_error(self).is_some() {
            return false;
        }
        if self.zen_free_lane_gate().is_some() {
            return false;
        }
        let message = self.message_without_retry_metadata();
        if crate::domain::sharing::capabilities::CapabilityRejection::from_message(message)
            .is_some()
        {
            // A policy conflict or quarantined runtime needs management action.
            return false;
        }
        match self.error_code() {
            "deepseek_credential_invalid" | "deepseek_access_denied" => return false,
            "value_quota_busy" => return true,
            // Only transient storage contention (with Retry-After) retries.
            "quota_unavailable" => return self.retry_after_seconds().is_some(),
            "insufficient_quota"
            | "credit_balance_exhausted"
            | "value_quota_exhausted"
            | "price_unavailable"
            | "resource_policy_required" => return false,
            _ => {}
        }
        if message.starts_with(Self::CURSOR_CONTINUATION_IN_PROGRESS_PREFIX) {
            return true;
        }
        // Nothing was sent upstream and a slot frees up on its own. The status
        // stays 409, so this must say that trying again helps.
        if self.concurrency_metadata().is_some() {
            return true;
        }
        if message.starts_with(Self::USER_IDENTITY_REQUIRED_PREFIX)
            || message.starts_with(Self::PROTOCOL_INCOMPATIBLE_PREFIX)
            || message.starts_with(Self::RESPONSE_CONTEXT_UNAVAILABLE_PREFIX)
            || message.starts_with(Self::CODEX_PARENT_UNAVAILABLE_PREFIX)
        {
            return false;
        }
        if message.starts_with(Self::TOOL_JSON_INVALID_PREFIX)
            || message.starts_with(Self::TOOL_JSON_INCOMPLETE_PREFIX)
            || message.starts_with(Self::TOOL_JSON_LIMIT_PREFIX)
        {
            return false;
        }
        matches!(
            self.status,
            axum::http::StatusCode::TOO_MANY_REQUESTS
                | axum::http::StatusCode::BAD_GATEWAY
                | axum::http::StatusCode::SERVICE_UNAVAILABLE
                | axum::http::StatusCode::GATEWAY_TIMEOUT
        )
    }

    pub fn error_param(&self) -> Option<&'static str> {
        if self.error_code() == context_length::CODE {
            return Some("input");
        }
        let message = self.message_without_retry_metadata();
        if message.starts_with(Self::RESPONSE_CONTEXT_UNAVAILABLE_PREFIX)
            || message.starts_with(Self::CODEX_PARENT_UNAVAILABLE_PREFIX)
            || message.starts_with(Self::CURSOR_RESPONSE_STATE_LOST_PREFIX)
        {
            return Some("previous_response_id");
        }
        for (prefix, parameter) in [
            ("unsupported parameter `n`", "n"),
            ("unsupported parameter `logprobs`", "logprobs"),
            ("unsupported parameter `modalities`", "modalities"),
            ("unsupported parameter `audio`", "audio"),
            ("unsupported parameter `functions`", "functions"),
            ("unsupported parameter `background`", "background"),
            ("unsupported parameter `candidateCount`", "candidateCount"),
            ("unsupported parameter `stream`", "stream"),
            ("unsupported parameter `thinking.type`", "thinking.type"),
            (
                "unsupported parameter `thinking.display`",
                "thinking.display",
            ),
            (
                "unsupported parameter `output_config.effort`",
                "output_config.effort",
            ),
            ("unsupported parameter `tools`", "tools"),
            ("unsupported parameter `input`: OpenCode Zen ", "input"),
            ("unsupported parameter `tool_choice`", "tool_choice"),
            ("unsupported parameter `tools.strict`", "tools.strict"),
            ("unsupported parameter `reasoning`", "reasoning"),
            (
                "unsupported parameter `reasoning.context`",
                "reasoning.context",
            ),
            (
                "unsupported parameter `reasoning.effort`",
                "reasoning.effort",
            ),
            ("unsupported parameter `thinking`", "thinking"),
            ("unsupported parameter `output_config`", "output_config"),
            ("unsupported parameter `text`", "text"),
            ("unsupported parameter `text.verbosity`", "text.verbosity"),
            ("unsupported parameter `tools.format`", "tools.format"),
            (
                "unsupported parameter `input.additional_tools`",
                "input.additional_tools",
            ),
            (
                "unsupported parameter `input.custom_tool_call`",
                "input.custom_tool_call",
            ),
            (
                "unsupported parameter `input.custom_tool_call_output`",
                "input.custom_tool_call_output",
            ),
        ] {
            if message.starts_with(prefix) {
                return Some(parameter);
            }
        }
        None
    }
}

pub(super) fn setting(
    provider: &crate::domain::providers::model::Provider,
    keys: &[&str],
) -> Option<String> {
    for key in keys {
        if let Some(value) = provider
            .settings_config
            .pointer(&format!("/env/{key}"))
            .and_then(Value::as_str)
            .or_else(|| provider.settings_config.get(*key).and_then(Value::as_str))
        {
            if !value.trim().is_empty() {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

/// Resolve Codex provider API key from env, auth.json, and config.toml shapes.
pub(super) fn codex_provider_api_key(
    provider: &crate::domain::providers::model::Provider,
) -> Option<String> {
    if let Some(key) = setting(
        provider,
        &[
            "OPENAI_API_KEY",
            "XAI_API_KEY",
            "GROK_API_KEY",
            "CODEX_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "API_KEY",
        ],
    ) {
        return Some(key);
    }

    if let Some(auth) = provider.settings_config.get("auth") {
        if let Some(key) = auth
            .get("OPENAI_API_KEY")
            .or_else(|| auth.get("openai_api_key"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return Some(key.to_string());
        }
    }

    let config_text = provider
        .settings_config
        .get("config")
        .and_then(Value::as_str)
        .unwrap_or_default();
    for line in config_text.lines() {
        let line = line.split('#').next().unwrap_or(line).trim();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key != "api_key" && key != "experimental_bearer_token" {
            continue;
        }
        let value = value.trim().trim_matches('"').trim_matches('\'').trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }

    None
}

pub(super) fn join_url(base_url: &str, path: &str) -> String {
    format!(
        "{}/{}",
        base_url.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

pub(crate) fn debug_replay(events: &[crate::debug_capture::Event]) -> serde_json::Value {
    tokio::runtime::Handle::current().block_on(devin::replay(events))
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use serde_json::{json, Value};

    use crate::domain::accounts::store::AccountStore;
    use crate::domain::providers::model::{AppKind, Provider, ProviderMeta, ProviderType};
    use crate::domain::providers::store::StoredProvider;
    use crate::proxy::adapters::ProviderAdapter;

    use super::*;

    #[test]
    fn early_stream_end_is_recognized_behind_the_gateway_prefix() {
        for detail in [
            "upstream stream ended before a terminal event",
            "upstream stream ended before the Gemini bridge completed",
            "OpenAI Chat stream ended before choices[0].finish_reason",
            "Chat stream ended before [DONE]",
            "OpenAI Responses stream ended before a terminal response event",
            "Anthropic stream ended before message_start",
            "Anthropic stream ended before message_stop",
            "Anthropic stream ended before message_delta.stop_reason",
            "Gemini stream ended before candidate.finishReason",
            "Gemini stream ended before the downstream bridge completed",
            "Gemini stream ended without generated output and terminal candidate finishReason values or blocked prompt feedback",
            "Ollama Cloud stream ended before [DONE]",
        ] {
            assert!(ProxyError::bad_gateway(detail).is_early_stream_end(), "{detail}");
        }
        for detail in [
            "upstream stream sent DONE before a terminal event",
            "upstream SSE data is not valid JSON: expected value",
            "Anthropic stream ended with open content blocks",
            "Gemini function call has an invalid or unavailable tool identity",
            "chat_response_id_changed",
        ] {
            assert!(
                !ProxyError::bad_gateway(detail).is_early_stream_end(),
                "{detail}"
            );
        }
    }

    #[test]
    fn extracts_codex_base_url_from_toml_config() {
        let provider = Provider {
            id: "p1".to_string(),
            name: "codex".to_string(),
            settings_config: json!({
                "config": "[model_providers.custom]\nbase_url = \"https://example.com/v1\"\n"
            }),
            category: None,
            meta: None,
            extra: Default::default(),
        };

        assert_eq!(
            adapters::codex_config_base_url(&provider).as_deref(),
            Some("https://example.com/v1")
        );
    }

    #[test]
    fn extracts_codex_api_key_from_auth_json() {
        let provider = Provider {
            id: "p1".to_string(),
            name: "default".to_string(),
            settings_config: json!({
                "auth": { "OPENAI_API_KEY": "sk-custom-key" },
                "config": "base_url = \"https://relay.example/v1\"\n"
            }),
            category: Some("custom".to_string()),
            meta: None,
            extra: Default::default(),
        };

        assert_eq!(
            codex_provider_api_key(&provider).as_deref(),
            Some("sk-custom-key")
        );
    }

    #[test]
    fn builds_auth_header_from_bound_account() {
        let stored = StoredProvider {
            app: AppKind::Codex,
            provider: Provider {
                id: "p1".to_string(),
                name: "codex oauth".to_string(),
                settings_config: json!({}),
                category: None,
                meta: Some(ProviderMeta {
                    provider_type: Some("codex_oauth".to_string()),
                    auth_binding: Some(crate::domain::providers::model::AuthBinding {
                        source: Some("managed_account".to_string()),
                        auth_provider: Some("codex_oauth".to_string()),
                        account_id: Some("a1".to_string()),
                        auth_identity_generation: Some(1),
                    }),
                    ..Default::default()
                }),
                extra: Default::default(),
            },
            provider_type: ProviderType::CodexOAuth,
            provider_type_id: "codex_oauth".to_string(),
            resource: Default::default(),
        };
        let mut accounts = AccountStore::default();
        accounts.upsert(crate::domain::accounts::store::UpsertAccountInput {
            id: Some("a1".to_string()),
            provider_type: ProviderType::CodexOAuth,
            email: None,
            access_token: Some("token".to_string()),
            refresh_token: None,
            id_token: None,
            token_type: None,
            api_key: None,
            extra_headers: None,
            scopes: Vec::new(),
            profile: Some(json!({
                "verifiedOpenAiClaims": {"chatgpt_account_id":"acct_123"}
            })),
            raw: None,
            subscription_level: None,
            entitlement_status: None,
            quota: None,
            quota_percent: None,
            quota_refreshed_at: None,
            quota_next_refresh_at: None,
            expires_at: None,
            rate_limited_until: None,
            last_refresh_error: None,
        });

        let adapter = adapters::adapter_for(AppKind::Codex, ProviderType::CodexOAuth);
        let headers = adapter
            .build_headers(AppKind::Codex, &stored, &accounts)
            .unwrap();
        assert_eq!(
            headers,
            vec![
                ("authorization", "Bearer token".to_string()),
                ("chatgpt-account-id", "acct_123".to_string()),
                ("originator", "codex_cli_rs".to_string()),
                ("version", crate::codex_identity::configured_version()),
            ]
        );
    }

    #[test]
    fn applies_single_model_mapping() {
        let provider = Provider {
            id: "p1".to_string(),
            name: "mapped".to_string(),
            settings_config: json!({
                "modelMapping": {
                    "mode": "single",
                    "upstreamModel": "glm-5.2"
                }
            }),
            category: None,
            meta: None,
            extra: Default::default(),
        };

        let stored = StoredProvider {
            app: AppKind::Claude,
            provider,
            provider_type: ProviderType::Claude,
            provider_type_id: "claude".to_string(),
            resource: Default::default(),
        };
        let adapter = adapters::adapter_for(AppKind::Claude, ProviderType::Claude);
        let request = adapter
            .transform_request(
                Bytes::from_static(br#"{"model":"gpt-5.5","messages":[]}"#),
                &stored,
            )
            .unwrap();
        let value: Value = serde_json::from_slice(&request.body).unwrap();

        assert_eq!(request.model.as_deref(), Some("glm-5.2"));
        assert_eq!(value.get("model").and_then(Value::as_str), Some("glm-5.2"));
    }

    #[test]
    fn cursor_state_conflicts_have_stable_public_codes() {
        let lost = ProxyError::cursor_response_state_lost("expired");
        assert_eq!(lost.status, axum::http::StatusCode::CONFLICT);
        assert_eq!(lost.error_code(), "cursor_response_state_lost");
        assert_eq!(lost.client_message(), "expired");

        let busy = ProxyError::cursor_conversation_busy("running");
        assert_eq!(busy.error_code(), "cursor_conversation_busy");
        assert_eq!(busy.client_message(), "running");

        let capacity = ProxyError::cursor_session_capacity_exhausted();
        assert_eq!(capacity.status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(capacity.error_code(), "cursor_session_capacity_exhausted");
        assert_eq!(capacity.retry_after_seconds(), Some(1));
        assert!(capacity.retryable());

        let continuation =
            ProxyError::cursor_continuation_in_progress("continuation is still running");
        assert_eq!(continuation.status, axum::http::StatusCode::CONFLICT);
        assert_eq!(continuation.error_code(), "cursor_continuation_in_progress");
        assert_eq!(continuation.retry_after_seconds(), Some(5));
        assert!(continuation.retryable());
        assert_eq!(
            continuation.client_message(),
            "continuation is still running"
        );

        let claim_capacity = ProxyError::cursor_continuation_claim_capacity_exhausted();
        assert_eq!(
            claim_capacity.status,
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            claim_capacity.error_code(),
            "cursor_continuation_claim_capacity_exhausted"
        );
        assert_eq!(claim_capacity.retry_after_seconds(), Some(5));
        assert!(claim_capacity.retryable());
        assert!(!claim_capacity.client_message().contains("[CURSOR_"));

        let unsupported = ProxyError::bad_request(
            "unsupported parameter `background`: Cursor responses run synchronously",
        );
        assert_eq!(unsupported.error_param(), Some("background"));
    }
}
