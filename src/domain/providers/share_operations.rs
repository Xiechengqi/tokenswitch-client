//! Executable Share operations derive from the compiled Registry runtime contract.
use super::{
    model::{AppKind, ProviderType},
    registry::UpstreamProtocol,
    runtime::ProviderRuntimePlan,
    store::StoredProvider,
};
use crate::domain::sharing::capabilities::ShareOperation;
use serde_json::json;

use super::runtime::RuntimeAuthRef;
use crate::domain::accounts::capability_evidence::{self, AccountCapabilityObservationState};
use crate::domain::accounts::store::{effective_codex_workspace_id, Account, AccountStore};

pub(crate) const CODEX_IMAGE_CAPABILITY: &str = "codex_image_access";
pub(crate) const CODEX_IMAGE_EVIDENCE_TTL_MS: i64 = 30 * 60 * 1000;

#[derive(Debug, Clone, Copy)]
pub(crate) enum CodexImageOperation {
    HostedHttp,
    HostedWebSocket,
    ChatBridgeHttp,
    ChatBridgeWebSocket,
    ResponsesGeneration,
    ResponsesEdit,
    DirectGeneration,
    DirectEdit,
}

#[derive(Clone)]
pub(crate) struct CodexImageScope {
    pub account_id: String,
    auth_generation: u64,
    token_generation: u64,
    workspace: String,
    plan: Option<String>,
    pub dimension: String,
}

impl CodexImageScope {
    pub(crate) fn new(
        runtime: &ProviderRuntimePlan,
        accounts: &AccountStore,
        operation: CodexImageOperation,
        models: &[&str],
    ) -> Option<Self> {
        use sha2::{Digest, Sha256};

        let RuntimeAuthRef::ManagedAccount {
            account_id,
            expected_provider_type,
            auth_identity_generation,
        } = &runtime.auth_ref
        else {
            return None;
        };
        if *expected_provider_type != crate::domain::providers::model::ProviderType::CodexOAuth {
            return None;
        }
        let account = accounts.find_for_provider(*expected_provider_type, Some(account_id))?;
        if account.auth_identity_generation != *auth_identity_generation {
            return None;
        }
        let workspace = effective_codex_workspace_id(account)?;
        let dimension = hex::encode(Sha256::digest(
            json!([
                format!("{operation:?}"),
                models,
                workspace,
                account.token_refresh_generation,
                account.subscription_level,
            ])
            .to_string(),
        ));
        Some(Self {
            account_id: account_id.clone(),
            auth_generation: account.auth_identity_generation,
            token_generation: account.token_refresh_generation,
            workspace,
            plan: account.subscription_level.clone(),
            dimension,
        })
    }

    pub(crate) fn matches(&self, account: &Account) -> bool {
        account.provider_type == crate::domain::providers::model::ProviderType::CodexOAuth
            && account.id == self.account_id
            && account.auth_identity_generation == self.auth_generation
            && account.token_refresh_generation == self.token_generation
            && account.subscription_level == self.plan
            && effective_codex_workspace_id(account).as_deref() == Some(self.workspace.as_str())
    }

    pub(crate) fn remaining_ms(&self, accounts: &AccountStore, now: i64) -> Option<i64> {
        self.observed(accounts, now)?;
        let account =
            accounts.find_for_provider(ProviderType::CodexOAuth, Some(&self.account_id))?;
        let key = capability_evidence::observation_key(CODEX_IMAGE_CAPABILITY, &self.dimension);
        Some(
            account
                .capability_observations
                .get(&key)?
                .expires_at_ms
                .saturating_sub(now),
        )
    }

    pub(crate) fn observed(
        &self,
        accounts: &AccountStore,
        now: i64,
    ) -> Option<AccountCapabilityObservationState> {
        let account = accounts.find_for_provider(
            crate::domain::providers::model::ProviderType::CodexOAuth,
            Some(&self.account_id),
        )?;
        self.matches(account)
            .then(|| {
                capability_evidence::fresh_observation_state(
                    account,
                    CODEX_IMAGE_CAPABILITY,
                    &self.dimension,
                    now,
                )
            })
            .flatten()
    }
}
/// What the transport can execute once the request is in its upstream format.
fn upstream_implements(plan: &ProviderRuntimePlan, op: ShareOperation) -> bool {
    use ShareOperation::*;
    let driver = plan.driver_id.as_str();
    if crate::domain::usage::value_pricing::value_metering_strategy(driver).is_none() {
        return false;
    }
    // These transports have a narrower contract than their wire protocol.
    // In particular, Grok Responses does not implement OpenAI file/code tools.
    if driver == "oauth.muse_responses" {
        return matches!(op, WebSearch | WebFetch);
    }
    if driver == "special.muse_web" {
        return matches!(op, ImageGenerate | ImageEdit | VideoGenerate);
    }
    if driver == "oauth.grok_responses" {
        return matches!(op, ImageGenerate | ImageEdit | VideoGenerate | WebSearch);
    }
    if driver == "special.kiro" {
        return op == WebSearch;
    }
    match op {
        ImageGenerate | ImageEdit => {
            matches!(
                plan.upstream_protocol,
                UpstreamProtocol::OpenAiResponses | UpstreamProtocol::GeminiNative
            )
        }
        AudioGenerate => matches!(
            plan.upstream_protocol,
            UpstreamProtocol::OpenAiChat | UpstreamProtocol::GeminiNative
        ),
        WebSearch => {
            matches!(
                plan.upstream_protocol,
                UpstreamProtocol::OpenAiResponses
                    | UpstreamProtocol::AnthropicMessages
                    | UpstreamProtocol::GeminiNative
            ) || matches!(
                driver,
                "special.deepseek_account" | "special.perplexity_web_session"
            )
        }
        WebFetch => matches!(
            plan.upstream_protocol,
            UpstreamProtocol::AnthropicMessages | UpstreamProtocol::GeminiNative
        ),
        FileSearch | CodeExecution => matches!(
            plan.upstream_protocol,
            UpstreamProtocol::OpenAiResponses | UpstreamProtocol::GeminiNative
        ),
        // No reliable hosted computer/remote MCP collector and control contract yet.
        Computer | RemoteMcp | VideoGenerate => false,
    }
}

/// Mirror the request bridges in proxy/adapters.rs. An ordinary function with
/// the same name as a hosted tool does not preserve its execution semantics.
fn declaration_reaches_upstream(plan: &ProviderRuntimePlan, op: ShareOperation) -> bool {
    use AppKind::*;
    use ShareOperation::*;
    use UpstreamProtocol::*;
    match (plan.provider_key.app, plan.upstream_protocol) {
        // All three bridges start by extracting only Gemini functionDeclarations.
        (Gemini, AnthropicMessages | OpenAiChat | OpenAiResponses) => false,
        (Claude, OpenAiChat) => false,
        // Grok's dedicated media routes and inline images also require Codex.
        (Claude, OpenAiResponses) => op == WebSearch,
        (Codex, AnthropicMessages) => {
            op == WebSearch && plan.driver_id.as_str() == "oauth.claude_messages"
        }
        // Both paths carry metadata.geminiGenerationConfig. Only Messages
        // maps a native search declaration to googleSearch.
        (Claude | Codex, GeminiNative) => {
            matches!(op, ImageGenerate | ImageEdit | AudioGenerate)
                || (plan.provider_key.app == Claude && op == WebSearch)
        }
        // Web sessions reject tools and build their own text query. Muse Web
        // exposes its media endpoints only on the Codex binding.
        (app, Special) => match plan.driver_id.as_str() {
            "special.perplexity_web_session" => false,
            "special.muse_web" => app == Codex,
            "special.kiro" => matches!(app, Claude | Codex),
            _ => true,
        },
        _ => true,
    }
}

/// The driver searches by itself when a request asks for it. Plain HTTP
/// protocols are not included, since their upstream receives the tool instead.
pub(crate) fn runs_own_search(plan: &ProviderRuntimePlan) -> bool {
    plan.upstream_protocol == UpstreamProtocol::Special
        && upstream_implements(plan, ShareOperation::WebSearch)
}

pub fn driver_implements(plan: &ProviderRuntimePlan, op: ShareOperation) -> bool {
    upstream_implements(plan, op) && declaration_reaches_upstream(plan, op)
}

const CODEX_IMAGES_OPTION: &str = "codexImageGenerationEnabled";
const CODEX_IMAGES_DEFAULT: bool = true;

impl StoredProvider {
    /// This controls provider availability only. Each user still needs the
    /// corresponding image generation or edit grant on the Share.
    pub(crate) fn codex_images_enabled(&self) -> bool {
        self.provider_type == ProviderType::CodexOAuth
            && self
                .provider
                .meta
                .as_ref()
                .and_then(|meta| {
                    meta.codex_images_api_enabled
                        .or(meta.codex_image_generation_enabled)
                })
                .unwrap_or(CODEX_IMAGES_DEFAULT)
    }
}

/// Independent policies fall back to the old master switch only when absent.
/// Reading old providers never materializes defaults in the grant fingerprint.
pub fn codex_images_api(plan: &ProviderRuntimePlan) -> bool {
    plan.driver_options
        .get("codexImagesApiEnabled")
        .or_else(|| plan.driver_options.get(CODEX_IMAGES_OPTION))
        .is_none_or(|value| value == true)
}

pub fn codex_chat_images(plan: &ProviderRuntimePlan) -> super::model::CodexChatImageMode {
    use super::model::CodexChatImageMode::*;
    match plan.driver_options.get("codexChatImageMode") {
        Some(value) if value == "auto" => Auto,
        Some(value) if value == "explicit" => Explicit,
        Some(_) => Disabled,
        None if plan
            .driver_options
            .get(CODEX_IMAGES_OPTION)
            .is_some_and(|v| v != true) =>
        {
            Disabled
        }
        None if plan
            .driver_options
            .get("codexChatImageAutoInject")
            .is_some_and(|v| v != true) =>
        {
            Explicit
        }
        None => Auto,
    }
}

pub fn codex_chat_enabled(plan: &ProviderRuntimePlan) -> bool {
    codex_chat_images(plan) != super::model::CodexChatImageMode::Disabled
}

/// Provider configuration is separate from implementation and account evidence.
pub fn required_provider_option(
    plan: &ProviderRuntimePlan,
    op: ShareOperation,
) -> Option<&'static str> {
    use ShareOperation::*;
    match (plan.driver_id.as_str(), op) {
        ("oauth.grok_responses", ImageGenerate) => Some("grokImageGenerationEnabled"),
        ("oauth.grok_responses", ImageEdit) => Some("grokImageEditEnabled"),
        ("oauth.grok_responses", VideoGenerate) => Some("grokVideoGenerationEnabled"),
        ("oauth.openai_codex", ImageGenerate | ImageEdit) => Some(CODEX_IMAGES_OPTION),
        _ => None,
    }
}

pub fn provider_enabled(plan: &ProviderRuntimePlan, op: ShareOperation) -> bool {
    if plan.driver_id.as_str() == "oauth.openai_codex"
        && matches!(
            op,
            ShareOperation::ImageGenerate | ShareOperation::ImageEdit
        )
    {
        return codex_images_api(plan) || codex_chat_enabled(plan);
    }
    // Defaults are evaluated on read. Materializing them in driver_options
    // would change the binding fingerprint of unrelated existing grants.
    required_provider_option(plan, op).is_none_or(|key| match plan.driver_options.get(key) {
        Some(value) => value.as_bool() == Some(true),
        None => key == CODEX_IMAGES_OPTION && CODEX_IMAGES_DEFAULT,
    })
}

/// Operations available for new grants on this App surface.
pub fn implemented(plan: &ProviderRuntimePlan, op: ShareOperation) -> bool {
    driver_implements(plan, op) && provider_enabled(plan, op)
}

/// Admission checks the final request, including inherited or model-derived
/// operations. Do not apply the declaration bridge a second time.
pub(crate) fn upstream_enabled(plan: &ProviderRuntimePlan, op: ShareOperation) -> bool {
    upstream_implements(plan, op) && provider_enabled(plan, op)
}

pub(crate) fn market_search_supported(
    plan: &ProviderRuntimePlan,
    accounts: Option<&AccountStore>,
) -> bool {
    declaration_reaches_upstream(plan, ShareOperation::WebSearch)
        && market_search_admissible(plan, accounts)
}

pub(crate) fn market_search_admissible(
    plan: &ProviderRuntimePlan,
    accounts: Option<&AccountStore>,
) -> bool {
    plan.configuration_state != super::runtime::RuntimeConfigurationState::NeedsAttention
        && upstream_enabled(plan, ShareOperation::WebSearch)
        && accounts.and_then(|accounts| {
            observed_account_state(
                plan,
                accounts,
                ShareOperation::WebSearch,
                crate::infra::time::now_ms() as i64,
            )
        }) != Some(AccountCapabilityObservationState::Unsupported)
}

/// Reuse generation-scoped evidence where a Driver already publishes it.
/// Missing/stale evidence remains unknown and never becomes a static success claim.
pub fn observed_account_state(
    plan: &ProviderRuntimePlan,
    accounts: &crate::domain::accounts::store::AccountStore,
    op: ShareOperation,
    now: i64,
) -> Option<crate::domain::accounts::capability_evidence::AccountCapabilityObservationState> {
    use crate::domain::accounts::capability_evidence as evidence;
    let RuntimeAuthRef::ManagedAccount {
        account_id,
        expected_provider_type,
        auth_identity_generation,
    } = &plan.auth_ref
    else {
        return None;
    };
    let account = accounts.find_for_provider(*expected_provider_type, Some(account_id))?;
    if account.auth_identity_generation != *auth_identity_generation {
        return None;
    }
    let (capability, dimension) = match (plan.driver_id.as_str(), op) {
        ("oauth.grok_responses", ShareOperation::ImageGenerate) => (
            evidence::GROK_CODE_PLAN_CAPABILITY,
            evidence::IMAGE_GENERATION_DIMENSION,
        ),
        ("oauth.grok_responses", ShareOperation::ImageEdit) => (
            evidence::GROK_CODE_PLAN_CAPABILITY,
            evidence::IMAGE_EDIT_DIMENSION,
        ),
        ("oauth.grok_responses", ShareOperation::VideoGenerate) => (
            evidence::GROK_CODE_PLAN_CAPABILITY,
            evidence::VIDEO_GENERATION_DIMENSION,
        ),
        ("oauth.grok_responses", ShareOperation::WebSearch) => (
            evidence::GROK_CODE_PLAN_CAPABILITY,
            evidence::SEARCH_DIMENSION,
        ),
        _ => return None,
    };
    evidence::fresh_observation_state(account, capability, dimension, now)
}
