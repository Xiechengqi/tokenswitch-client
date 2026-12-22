//! Metadata only. Never export input, prompt, URLs or encoded output.
use super::store::{UsageLog, UsageOutcome, UsageState};
use crate::domain::providers::{
    model::{CodexChatImageMode, DEFAULT_CODEX_IMAGE_RESPONSES_MODEL},
    runtime::{ProviderRuntimePlan, RuntimeModelPolicy},
    share_operations::{codex_chat_images, codex_images_api},
};
use serde_json::Value;
/// Public Images and subscription-hosted tools have independent entitlements.
/// A successful diagnostic does not authorize an unverified Share route.
pub(crate) const SUBSCRIPTION_DEFAULT: &str = "gpt-image-2";
pub(crate) const PUBLIC_DEFAULT: &str = "gpt-image-2.6-flare";
pub(crate) const PUBLIC_26: &[&str] = &[PUBLIC_DEFAULT, "gpt-image-2.6-sunburst"];
pub(crate) fn image_supported(id: &str, public: bool, diagnostic: bool) -> bool {
    id == SUBSCRIPTION_DEFAULT || ((public || diagnostic) && PUBLIC_26.contains(&id))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ImageSummary {
    pub entry: String,
    pub transport: String,
    pub trigger: String,
    pub action: String,
    pub status: String,
    pub image_model: Option<String>,
    pub driver_model: Option<String>,
    pub requested_size: Option<String>,
    pub quality: Option<String>,
    pub format: Option<String>,
    pub output_count: Option<u32>,
    pub reference_count: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bytes: Option<u64>,
    pub is_test: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub spec_mismatch: bool,
    pub upstream_request_id: Option<String>,
    pub subscription_credits: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chat_protocol: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_available: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexImagePolicy {
    pub api: String,
    pub chat: String,
    pub driver: String,
}

impl CodexImagePolicy {
    pub fn from_plan(plan: &ProviderRuntimePlan) -> Option<Self> {
        if plan.driver_id.as_str() != "oauth.openai_codex" {
            return None;
        }
        let driver = match &plan.model_policy {
            RuntimeModelPolicy::Single { upstream_model } => upstream_model,
            _ => plan
                .driver_options
                .get("codexImageResponsesModel")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_CODEX_IMAGE_RESPONSES_MODEL),
        };
        Some(Self {
            api: if !codex_images_api(plan) {
                "disabled"
            } else if plan
                .driver_options
                .get("codexImageTransport")
                .is_some_and(|v| v == "images")
            {
                "images"
            } else {
                "images-bridge"
            }
            .into(),
            chat: match codex_chat_images(plan) {
                CodexChatImageMode::Disabled => "disabled",
                CodexChatImageMode::Auto => "auto",
                CodexChatImageMode::Explicit => "explicit",
            }
            .into(),
            driver: driver.into(),
        })
    }
}

fn word(s: &Value) -> Option<String> {
    s.as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
        })
        .map(str::to_owned)
}

impl ImageSummary {
    pub fn skipped_test(body: &Value, reason: &str) -> Box<Self> {
        Box::new(Self {
            entry: "chat".into(),
            transport: "http".into(),
            trigger: "auto".into(),
            action: "generate".into(),
            driver_model: word(&body["model"]),
            is_test: true,
            reason: Some(reason.to_owned()),
            status: "unused".into(),
            ..Self::default()
        })
    }

    pub fn request(body: &Value, transport: &str, auto: bool, test: bool) -> Option<Box<Self>> {
        let direct = transport == "images";
        let api = direct || transport == "images-bridge";
        let tool = if direct {
            body
        } else {
            crate::domain::sharing::capability_intent::declared_tools(body)
                .find(|t| matches!(t["type"].as_str(), Some("image_generation" | "image_gen")))?
        };
        let refs = if direct {
            body["images"].as_array().map_or(0, Vec::len)
        } else {
            body["input"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|v| {
                    std::iter::once(v)
                        .chain(v["content"].as_array().into_iter().flatten())
                        .chain(v["output"].as_array().into_iter().flatten())
                })
                .filter(|v| {
                    matches!(
                        v["type"].as_str(),
                        Some("input_image" | "computer_screenshot")
                    )
                })
                .count()
        };
        Some(Box::new(Self {
            entry: if api { "api" } else { "chat" }.into(),
            transport: transport.into(),
            trigger: if api {
                "api"
            } else if auto {
                "auto"
            } else {
                "explicit"
            }
            .into(),
            action: if direct {
                if refs > 0 {
                    "edit"
                } else {
                    "generate"
                }
            } else {
                match tool["action"].as_str() {
                    Some("edit") => "edit",
                    Some("generate") => "generate",
                    _ => "auto",
                }
            }
            .into(),
            driver_model: (!direct).then(|| word(&body["model"])).flatten(),
            image_model: word(&tool["model"]),
            quality: word(&tool["quality"]),
            requested_size: word(&tool["size"]),
            reference_count: u32::try_from(refs).ok(),
            is_test: test,
            status: if api { "pending" } else { "declared" }.to_owned(),
            ..Self::default()
        }))
    }
}

impl UsageLog {
    pub(crate) fn has_observed_image(&self) -> bool {
        self.image_count.is_some_and(|n| n > 0) && self.image_bytes.is_some_and(|n| n > 0)
            || self.value_resources.as_ref().is_some_and(|r| {
                r.quantities.get("image.output").is_some_and(|n| *n > 0)
                    || r.codex_receipt.as_ref().is_some_and(|r| {
                        r.image_called || r.has_image_usage() || r.image_result.is_some()
                    })
            })
    }
    pub fn resolved_image_summary(&self) -> Option<ImageSummary> {
        use super::store::InferenceOperation;
        let receipt = self
            .value_resources
            .as_ref()
            .and_then(|r| r.codex_receipt.as_ref());
        let observed = self.has_observed_image();
        // A receipt can outlive the original declaration (old Clients, or
        // upstream-hosted tools). Never infer this from a prompt or input image.
        let mut m = self.image_summary.as_deref().cloned().or_else(|| {
            (observed
                && !self.is_health_check
                && self.provider_type == crate::domain::providers::model::ProviderType::CodexOAuth
                && matches!(
                    self.operation,
                    InferenceOperation::Responses
                        | InferenceOperation::ChatCompletions
                        | InferenceOperation::Messages
                ))
            .then(|| ImageSummary {
                entry: "chat".into(),
                transport: if self.request_id.starts_with("turn_")
                    || self.request_id.starts_with("req_turn_")
                {
                    "ws"
                } else {
                    "http"
                }
                .into(),
                trigger: "observed".into(),
                action: "auto".into(),
                driver_model: self
                    .actual_model
                    .as_ref()
                    .or(self.model.as_ref())
                    .and_then(|id| word(&Value::String(id.clone()))),
                is_test: self.request_id.starts_with("req_image_test_"),
                ..Default::default()
            })
        })?;
        let pending =
            self.outcome == UsageOutcome::Pending || self.usage_state == UsageState::Pending;
        let interrupted = matches!(
            self.outcome,
            UsageOutcome::Interrupted | UsageOutcome::Timeout
        ) || matches!(
            self.stream_status.as_deref(),
            Some("client_cancelled" | "interrupted" | "timeout" | "cancelled")
        );
        let failed = self.status_code >= 400
            || self.outcome != UsageOutcome::Success
            || matches!(
                self.stream_status.as_deref(),
                Some("failed" | "error" | "upstream_error" | "protocol_error" | "incomplete")
            );
        if m.execution_mode.as_deref() == Some("bridge") && receipt.is_some_and(|r| r.image_failed)
        {
            m.reason = Some("image_stage_failed".into());
        }
        let called =
            m.entry == "api" || observed || m.reason.as_deref() == Some("image_stage_failed");
        let complete = receipt.is_some_and(|r| r.inventory_complete);
        let image = receipt.and_then(|r| r.image_result.as_ref());
        m.output_count = self
            .image_count
            .filter(|n| *n > 0)
            .or_else(|| image.map(|i| i.count))
            .or_else(|| (complete && !called).then_some(0));
        m.width = self.image_width.or_else(|| image.and_then(|i| i.width));
        m.height = self.image_height.or_else(|| image.and_then(|i| i.height));
        m.bytes = self.image_bytes.or_else(|| image.map(|i| i.bytes));
        m.format = self
            .image_format
            .clone()
            .or_else(|| image.map(|i| i.format.clone()));
        m.subscription_credits = receipt
            .filter(|_| {
                self.provider_type == crate::domain::providers::model::ProviderType::CodexOAuth
                    && m.image_model.as_deref() == Some(SUBSCRIPTION_DEFAULT)
            })
            .and_then(|r| r.image_credits.clone());
        m.spec_mismatch = matches!((m.width,m.height,m.requested_size.as_deref()),(Some(w),Some(h),Some(size)) if size!="auto"&&size!=format!("{w}x{h}"))
            || m.output_count.is_some_and(|n| n > 1)
            || receipt.is_some_and(|r| {
                r.reported_image_quality
                    .as_deref()
                    .zip(m.quality.as_deref())
                    .is_some_and(|(got, requested)| requested != "auto" && got != requested)
            });
        m.status = if pending && self.status_code < 400 {
            if called {
                "pending"
            } else {
                "declared"
            }
        } else if m.reason.as_deref() == Some("image_stage_failed") {
            "failed"
        } else if interrupted {
            "cancelled"
        } else if failed && (called || m.is_test || m.trigger == "explicit") {
            "failed"
        } else if m.output_count.unwrap_or(0) > 0 {
            "completed"
        } else if called {
            "unknown"
        } else if complete || m.is_test {
            "unused"
        } else {
            "declared"
        }
        .into();
        Some(m)
    }
}
