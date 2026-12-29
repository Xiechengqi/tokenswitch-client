//! One bounded Zen listing drives management discovery and generation admission.
use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
    Mutex,
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{
    base_model_id, gateway_headers, legacy_free_id, legacy_wire_for, now_ms,
    session_for_conversation, ZenWire, ORIGIN,
};

pub const CATALOG_PATH: &str = "/zen/v1/models";
const FRESH_MS: i64 = 8 * 60 * 1000;
const MAX_STALE_MS: i64 = 24 * 60 * 60 * 1000;
const REFRESH_INTERVAL_MS: i64 = 30_000;
const MAX_MODELS: usize = 512;
const MAX_BYTES: usize = 1024 * 1024;
const CACHE_SCHEMA: u32 = 5;

// These are reviewed fixed routes. A listing never becomes an arbitrary URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CatalogEndpoint {
    LegacyChat,
    LegacyResponses,
    LegacyMessages,
    Chat,
    Responses,
    Messages,
}

impl CatalogEndpoint {
    pub(super) fn wire(self) -> ZenWire {
        match self {
            Self::LegacyChat | Self::Chat => ZenWire::Chat,
            Self::LegacyResponses | Self::Responses => ZenWire::Responses,
            Self::LegacyMessages | Self::Messages => ZenWire::Messages,
        }
    }

    pub(super) fn path(self) -> &'static str {
        match self {
            Self::LegacyChat => "/inference/v1/chat/completions",
            Self::LegacyResponses => "/inference/v1/responses",
            Self::LegacyMessages => "/inference/v1/messages",
            Self::Chat => "/inference/openai/v1/chat/completions",
            Self::Responses => "/inference/openai/v1/responses",
            Self::Messages => "/inference/anthropic/v1/messages",
        }
    }

    pub(super) fn legacy(id: &str) -> Self {
        match legacy_wire_for(id) {
            ZenWire::Chat => Self::LegacyChat,
            ZenWire::Responses => Self::LegacyResponses,
            ZenWire::Messages => Self::LegacyMessages,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Pricing {
    Free,
    Paid,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PricingSource {
    UpstreamDeclared,
    LegacyId,
    Unspecified,
}

/// Declarations are not keyless-lane acceptance receipts. Missing and false
/// remain distinct, and stale declarations cannot enable optional controls.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ZenModelCapabilities {
    pub tools: Option<bool>,
    pub strict_tools: Option<bool>,
    pub tool_choices: Option<Vec<String>>,
    pub reasoning: Option<bool>,
    pub reasoning_toggle: Option<bool>,
    pub reasoning_efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chat_reasoning_content: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) plain_reasoning_field: Option<PlainReasoningField>,
    pub structured_output: Option<bool>,
    pub temperature: Option<bool>,
    pub top_p: Option<bool>,
    pub top_k: Option<bool>,
    pub input_modalities: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub png_input: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::proxy) enum PlainReasoningField {
    Thinking,
    ReasoningDetails,
}

impl ZenModelCapabilities {
    pub(super) fn can_disable_codex_reasoning(&self, protocol: ZenWire) -> bool {
        protocol == ZenWire::Messages
            && self.reasoning == Some(true)
            && self.reasoning_toggle == Some(true)
    }
    fn valid(&self) -> bool {
        [
            self.tool_choices.as_deref().unwrap_or_default(),
            &self.reasoning_efforts,
            &self.input_modalities,
        ]
        .iter()
        .all(|list| {
            list.len() <= 16
                && list
                    .iter()
                    .all(|s| s.len() <= 32 && !s.chars().any(char::is_control))
        })
    }

    fn effective(&self, stale: bool) -> Value {
        json!({"text":true,"tools":self.tools != Some(false),"images":false,
            "reasoningEfforts":if stale || self.reasoning != Some(true) { Vec::<String>::new() } else { self.reasoning_efforts.clone() },
            "structuredOutput":!stale && self.structured_output == Some(true),
            "verification":"fixture_verified","liveState":"live_pending"})
    }
}

fn selected_api(row: &Value, endpoint: Option<CatalogEndpoint>) -> &Value {
    let key = match endpoint.map(CatalogEndpoint::wire) {
        Some(ZenWire::Chat) => "chat-completions",
        Some(ZenWire::Responses) => "responses",
        Some(ZenWire::Messages) => "messages",
        None => return &Value::Null,
    };
    &row["api"][key]
}

fn modality(entry: &Value) -> Option<&str> {
    entry
        .as_str()
        .or_else(|| entry["type"].as_str())
        .map(str::trim)
}

fn text_modality(item: &Value) -> bool {
    modality(item).is_some_and(|s| {
        s.split('/')
            .next()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("text"))
    })
}

fn text_eligible(row: &Value) -> bool {
    crate::domain::providers::model_catalog::text_output_with(row, text_modality) != Some(false)
}

fn token_limit(row: &Value, api: &Value, output: bool) -> Option<u64> {
    let (flat, nested, modalities, path) = if output {
        (
            "max_output_tokens",
            "/limit/output",
            "output_modalities",
            "/max_length/value",
        )
    } else {
        (
            "context_window",
            "/limit/context",
            "input_modalities",
            "/supported_inputs/max_context_length/value",
        )
    };
    [row, api]
        .into_iter()
        .filter_map(|entry| {
            let modal = entry[modalities]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|item| text_modality(item))
                .filter_map(|item| limit(item.pointer(path)))
                .min();
            [limit(entry.get(flat)), limit(entry.pointer(nested)), modal]
                .into_iter()
                .flatten()
                .min()
        })
        .min()
}

fn declared_capabilities(row: &Value, endpoint: Option<CatalogEndpoint>) -> ZenModelCapabilities {
    let c = row.get("capabilities").unwrap_or(&Value::Null);
    let selected = selected_api(row, endpoint);
    let local = &selected["capabilities"];
    let flag = |path: &str| {
        [c, local]
            .into_iter()
            .filter_map(|source| source.pointer(path)?.as_bool())
            .min()
    };
    fn words(value: Option<&Value>, allowed: &[&str]) -> Vec<String> {
        let mut out = Vec::new();
        for word in value
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(32)
            .filter_map(Value::as_str)
        {
            if allowed.contains(&word) && !out.iter().any(|s| s == word) {
                out.push(word.to_string());
            }
        }
        out
    }
    let common_words = |path: &str, allowed: &[&str]| {
        let mut declarations = [c, local]
            .into_iter()
            .filter_map(|source| source.pointer(path))
            .map(|v| words(Some(v), allowed));
        let mut values = declarations.next()?;
        for more in declarations {
            values.retain(|v| more.contains(v));
        }
        Some(values)
    };
    let mut input_modalities: Option<Vec<String>> = None;
    let mut png_input = None;
    for list in [row, selected]
        .into_iter()
        .flat_map(|source| {
            [
                source.pointer("/modalities/input"),
                source.get("input_modalities"),
            ]
        })
        .flatten()
    {
        let mut names = Vec::new();
        let mut png = false;
        for word in list
            .as_array()
            .into_iter()
            .flatten()
            .take(64)
            .filter_map(modality)
        {
            png |= word == "image/png";
            let normalized = match word.split('/').next().unwrap_or(word) {
                "text" => "text",
                "image" => "image",
                "audio" => "audio",
                "video" => "video",
                "file" | "document" | "application" => "file",
                _ => continue,
            };
            if !names.iter().any(|s| s == normalized) {
                names.push(normalized.to_owned());
            }
        }
        if let Some(previous) = &mut input_modalities {
            previous.retain(|item| names.contains(item));
        } else {
            input_modalities = Some(names);
        }
        png_input = Some(png_input.unwrap_or(true) && png);
    }
    ZenModelCapabilities {
        tools: flag("/tools/supported"),
        strict_tools: flag("/tools/strict"),
        tool_choices: common_words(
            "/tools/choice",
            &["auto", "none", "required", "tool", "any"],
        ),
        reasoning: flag("/reasoning/supported"),
        reasoning_toggle: flag("/reasoning/toggle"),
        reasoning_efforts: common_words("/reasoning/effort", super::controls::EFFORT_RUNGS)
            .unwrap_or_default(),
        chat_reasoning_content: endpoint.is_some_and(|e| e.wire() == ZenWire::Chat)
            && selected
                .pointer("/compatibility/reasoning_field")
                .and_then(Value::as_str)
                == Some("reasoning_content"),
        plain_reasoning_field: match selected
            .pointer("/compatibility/reasoning_field")
            .and_then(Value::as_str)
        {
            Some("thinking") => Some(PlainReasoningField::Thinking),
            Some("reasoning_details") => Some(PlainReasoningField::ReasoningDetails),
            _ => None,
        },
        structured_output: flag("/structured_output"),
        temperature: flag("/temperature"),
        top_p: flag("/top_p"),
        top_k: flag("/top_k"),
        input_modalities: input_modalities.unwrap_or_default(),
        png_input: png_input.unwrap_or(false),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogModel {
    id: String,
    name: String,
    model_type: String,
    pricing: Pricing,
    pricing_source: PricingSource,
    endpoint: Option<CatalogEndpoint>,
    declares_chat: bool,
    context_window: Option<u64>,
    max_output_tokens: Option<u64>,
    #[serde(default)]
    capabilities: ZenModelCapabilities,
}

impl CatalogModel {
    fn unavailable_reason(&self) -> Option<&'static str> {
        if self.model_type != "chat"
            || self
                .id
                .rsplit('/')
                .next()
                .unwrap_or(&self.id)
                .starts_with("jev")
        {
            Some("unsupported_model_type")
        } else if self.pricing == Pricing::Paid {
            Some("paid_model")
        } else if self.pricing == Pricing::Unknown {
            Some("pricing_unknown")
        } else if self.endpoint.is_none() {
            Some("unsupported_protocol")
        } else {
            None
        }
    }

    fn view(&self, stale: bool) -> ZenModelView {
        let mut effective = self.capabilities.effective(stale);
        if !stale && self.unavailable_reason().is_none() && self.capabilities.png_input {
            if let Some(until) = self
                .endpoint
                .and_then(|endpoint| super::media::expires(&self.id, endpoint))
            {
                effective["images"] = json!(true);
                effective["imageExpiresAtMs"] = json!(until);
            }
        }
        ZenModelView {
            id: self.id.clone(),
            upstream_model: self.id.clone(),
            display_name: self.name.clone(),
            model_type: self.model_type.clone(),
            pricing: self.pricing,
            pricing_source: self.pricing_source,
            selectable: self.unavailable_reason().is_none(),
            unavailable_reason: self.unavailable_reason(),
            protocol: self.endpoint.map(CatalogEndpoint::wire),
            endpoint: self.endpoint,
            context_window: self.context_window,
            max_output_tokens: self.max_output_tokens,
            capabilities: self.capabilities.clone(),
            effective_capabilities: effective,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZenModelView {
    pub id: String,
    upstream_model: String,
    pub display_name: String,
    model_type: String,
    pricing: Pricing,
    pricing_source: PricingSource,
    pub selectable: bool,
    unavailable_reason: Option<&'static str>,
    protocol: Option<ZenWire>,
    #[serde(skip)]
    endpoint: Option<CatalogEndpoint>,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub capabilities: ZenModelCapabilities,
    pub effective_capabilities: Value,
}

impl ZenModelView {
    /// Effective effort menu for this Share. None means the binding cannot serve the row.
    pub(crate) fn share_efforts(
        &self,
        app: crate::domain::providers::model::AppKind,
        policy: &crate::domain::providers::runtime::RuntimeModelPolicy,
        stale: bool,
    ) -> Option<Vec<String>> {
        use crate::domain::providers::{model::AppKind, runtime::RuntimeModelPolicy};
        if !self.selectable
            || policy
                .request_filter()
                .is_some_and(|filter| !filter.allows(&self.id))
        {
            return None;
        }
        let mut efforts = if !stale && self.capabilities.reasoning == Some(true) {
            self.capabilities.reasoning_efforts.clone()
        } else {
            Vec::new()
        };
        if !stale
            && app == AppKind::Codex
            && self
                .protocol
                .is_some_and(|wire| self.capabilities.can_disable_codex_reasoning(wire))
        {
            efforts.push("none".into());
        }
        if let RuntimeModelPolicy::Single { upstream_model } = policy {
            if super::base_model_id(upstream_model) != self.id {
                return None;
            }
            if let Some(pinned) = super::effort_suffix(upstream_model) {
                efforts.retain(|effort| effort == pinned);
                if efforts.is_empty() {
                    return None;
                }
            }
        }
        Some(efforts)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ZenModelCatalogView {
    pub source: &'static str,
    pub fetched_at_ms: i64,
    pub stale: bool,
    pub models: Vec<ZenModelView>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ZenCliConnections {
    pub fixed: bool,
    pub models: Vec<ZenCliModel>,
    // Old consumers see only explicit positive efforts in models.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub alternatives_v2: Vec<ZenCliAlternative>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ZenCliAlternative {
    pub(crate) id: String,
    display_name: String,
    mode: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ZenCliModel {
    pub(crate) id: String,
    display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_output_tokens: Option<u64>,
    effort: String,
}

pub(in crate::proxy) struct ZenAdmission {
    pub endpoint: CatalogEndpoint,
    pub capabilities: ZenModelCapabilities,
    pub stale: bool,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
}

impl ZenAdmission {
    // The catalog may have changed while the request waited for its lane.
    // Never switch protocols on a request already encoded for one endpoint.
    pub(in crate::proxy) fn ensure_current(
        &self,
        id: &str,
    ) -> Result<(), crate::proxy::ProxyError> {
        let guard = CATALOG.lock().unwrap_or_else(|p| p.into_inner());
        let now = now_ms();
        let id = base_model_id(id);
        let valid = guard.as_ref().is_some_and(|catalog| {
            catalog.usable(now)
                && (self.stale
                    || (now.saturating_sub(catalog.fetched_at_ms) < FRESH_MS
                        && !LAST_FAILED.load(Ordering::Relaxed)))
                && catalog.models.iter().any(|row| {
                    if row.id != id || row.unavailable_reason().is_some() {
                        return false;
                    }
                    // A second generation also needs current evidence for the
                    // exact endpoint. Another free protocol cannot authorize it.
                    row.endpoint == Some(self.endpoint)
                        && row.capabilities == self.capabilities
                        && row.context_window == self.context_window
                        && row.max_output_tokens == self.max_output_tokens
                })
        });
        valid.then_some(()).ok_or_else(super::catalog_unavailable)
    }
}

pub(crate) fn cli_effort(menu: &[String], claude: bool) -> Option<&'static str> {
    ["high", "medium", "low", "xhigh", "max", "minimal"]
        .into_iter()
        .find(|effort| {
            (!claude || *effort != "minimal") && menu.iter().any(|value| value == *effort)
        })
}

impl ZenAdmission {
    pub(in crate::proxy) fn extra_plain_reasoning(&self) -> Option<PlainReasoningField> {
        if self.stale
            || self.endpoint != CatalogEndpoint::Chat
            || self.capabilities.reasoning != Some(true)
        {
            return None;
        }
        self.capabilities.plain_reasoning_field
    }
}

impl ZenModelCatalogView {
    /// Include traffic history only in authenticated administration views.
    pub(crate) fn with_observations(mut self) -> Self {
        for m in &mut self.models {
            if let Some(endpoint) = m.endpoint.filter(|_| m.selectable) {
                m.effective_capabilities["observations"] = super::evidence::view(&m.id, endpoint);
            }
        }
        self
    }

    pub(crate) fn cli_connections(
        &self,
        app: crate::domain::providers::model::AppKind,
        policy: &crate::domain::providers::runtime::RuntimeModelPolicy,
    ) -> ZenCliConnections {
        use crate::domain::providers::model::AppKind;
        use crate::domain::providers::runtime::RuntimeModelPolicy;
        let fixed = matches!(policy, RuntimeModelPolicy::Single { .. });
        let mut models = Vec::new();
        let mut alternatives_v2 = Vec::new();
        let claude = app == AppKind::Claude;
        for model in &self.models {
            let Some(menu) = model.share_efforts(app, policy, self.stale) else {
                continue;
            };
            if self.stale {
                continue;
            }
            let (mode, reason) = if model.capabilities.tools == Some(false) {
                ("unavailable", Some("tools"))
            } else if !claude && model.protocol == Some(ZenWire::Responses) {
                // Codex sends namespace tools even with a positive effort and
                // web search disabled. Only the Chat/Messages bridges map them.
                ("unavailable", Some("protocol"))
            } else if claude && model.max_output_tokens.is_none() {
                ("unavailable", Some("output"))
            } else if let Some(effort) = cli_effort(&menu, claude) {
                models.push(ZenCliModel {
                    id: model.id.clone(),
                    display_name: model.display_name.clone(),
                    max_output_tokens: if claude {
                        model.max_output_tokens.map(|v| v.min(32_000))
                    } else {
                        None
                    },
                    effort: effort.into(),
                });
                continue;
            } else if claude || model.capabilities.tools != Some(true) {
                ("unavailable", Some("effort"))
            } else if menu.iter().any(|e| e == "none") {
                ("none", None)
            } else if menu.is_empty() && model.capabilities.reasoning == Some(false) {
                ("omit", None)
            } else {
                ("unavailable", Some("effort"))
            };
            alternatives_v2.push(ZenCliAlternative {
                id: model.id.clone(),
                display_name: model.display_name.clone(),
                mode,
                reason,
            });
        }
        ZenCliConnections {
            fixed,
            models,
            alternatives_v2,
        }
    }

    pub(in crate::proxy) fn admit(&self, id: &str) -> Result<ZenAdmission, &'static str> {
        if !(0..=MAX_STALE_MS).contains(&now_ms().saturating_sub(self.fetched_at_ms)) {
            return Err("OpenCode Zen catalog has expired");
        }
        let m = self
            .models
            .iter()
            .find(|m| m.id == base_model_id(id))
            .ok_or("OpenCode Zen catalog does not list this free-lane model")?;
        if !m.selectable {
            return Err("OpenCode Zen only forwards supported free-lane models");
        }
        let endpoint = match m
            .protocol
            .ok_or("OpenCode Zen model protocol is unsupported")?
        {
            ZenWire::Chat => CatalogEndpoint::Chat,
            ZenWire::Responses => CatalogEndpoint::Responses,
            ZenWire::Messages => CatalogEndpoint::Messages,
        };
        // Resolve the fixed legacy/modern path from this very view, not a later
        // global snapshot. Private path state never follows arbitrary URLs.
        Ok(ZenAdmission {
            endpoint: m.endpoint.unwrap_or(endpoint),
            capabilities: m.capabilities.clone(),
            stale: self.stale,
            context_window: m.context_window,
            max_output_tokens: m.max_output_tokens,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CatalogSnapshot {
    schema_version: u32,
    fetched_at_ms: i64,
    models: Vec<CatalogModel>,
}

impl CatalogSnapshot {
    fn usable(&self, now: i64) -> bool {
        (0..=MAX_STALE_MS).contains(&now.saturating_sub(self.fetched_at_ms))
    }

    #[cfg(test)]
    fn ids(&self) -> Vec<String> {
        self.models
            .iter()
            .filter(|m| m.unavailable_reason().is_none())
            .map(|m| m.id.clone())
            .collect()
    }

    fn view(&self) -> ZenModelCatalogView {
        let stale = now_ms().saturating_sub(self.fetched_at_ms) >= FRESH_MS
            || LAST_FAILED.load(Ordering::Relaxed);
        ZenModelCatalogView {
            source: "opencode_zen_live_model_catalog",
            fetched_at_ms: self.fetched_at_ms,
            stale,
            models: self.models.iter().map(|m| m.view(stale)).collect(),
        }
    }
}

static CATALOG: Mutex<Option<CatalogSnapshot>> = Mutex::new(None);
static FETCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static RETRY_AT: AtomicI64 = AtomicI64::new(0);
static LAST_ATTEMPT: AtomicI64 = AtomicI64::new(0);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static LAST_FAILED: AtomicBool = AtomicBool::new(false);

fn snapshot() -> Option<CatalogSnapshot> {
    CATALOG.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

/// Called while publishing a PNG receipt. Do not build a view here as it
/// would look up the same receipt. Catalog writers release CATALOG first.
pub(super) fn current_png_target(
    model: &str,
    endpoint: CatalogEndpoint,
    catalog_at_ms: i64,
) -> bool {
    let guard = CATALOG.lock().unwrap_or_else(|p| p.into_inner());
    guard.as_ref().is_some_and(|s| {
        s.fetched_at_ms == catalog_at_ms
            && !LAST_FAILED.load(Ordering::Relaxed)
            && (0..FRESH_MS).contains(&now_ms().saturating_sub(catalog_at_ms))
            && s.models.iter().any(|row| {
                row.id == model
                    && row.endpoint == Some(endpoint)
                    && row.unavailable_reason().is_none()
                    && row.capabilities.png_input
            })
    })
}

#[cfg(test)]
fn model(id: &str) -> Option<CatalogModel> {
    let guard = CATALOG.lock().unwrap_or_else(|p| p.into_inner());
    guard
        .as_ref()?
        .models
        .iter()
        .find(|m| m.id == base_model_id(id))
        .cloned()
}

#[cfg(test)]
pub(super) fn catalog_endpoint(id: &str) -> Option<CatalogEndpoint> {
    model(id)?.endpoint
}
#[cfg(test)]
pub(super) fn catalog_free_status(id: &str) -> Option<bool> {
    Some(model(id)?.pricing == Pricing::Free)
}
#[cfg(test)]
pub fn current_catalog() -> Option<Vec<String>> {
    snapshot().map(|s| s.ids())
}
#[cfg(test)]
pub fn catalog_fetched_at_ms() -> Option<i64> {
    snapshot().map(|s| s.fetched_at_ms)
}
pub fn catalog_is_stale() -> bool {
    snapshot().is_none_or(|s| s.view().stale)
}

#[cfg(test)]
pub fn catalog_metadata(id: &str) -> Value {
    let Some(m) = model(id) else {
        return json!({});
    };
    let mut out = serde_json::Map::new();
    if let Some(n) = m.context_window {
        out.insert("context_window".into(), n.into());
    }
    if let Some(n) = m.max_output_tokens {
        out.insert("max_output_tokens".into(), n.into());
    }
    Value::Object(out)
}

#[cfg(test)]
pub fn generation_endpoint(id: &str) -> Result<CatalogEndpoint, &'static str> {
    let s = snapshot().ok_or("OpenCode Zen catalog is unavailable")?;
    if !s.usable(now_ms()) {
        return Err("OpenCode Zen catalog has expired");
    }
    let m = s
        .models
        .iter()
        .find(|m| m.id == base_model_id(id))
        .ok_or("OpenCode Zen catalog does not list this free-lane model")?;
    if m.unavailable_reason().is_some() {
        return Err("OpenCode Zen only forwards supported free-lane models");
    }
    m.endpoint
        .ok_or("OpenCode Zen model protocol is unsupported")
}

#[cfg(test)]
pub fn generation_allowed(id: &str) -> Result<(), &'static str> {
    generation_endpoint(id).map(|_| ())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':'))
}

fn limit(value: Option<&Value>) -> Option<u64> {
    value?.as_u64().filter(|n| *n > 0 && *n <= 100_000_000)
}

// Preserve unknown/invalid pricing as unknown; never turn a missing price into zero.
// Every declared text tier/cache/mode price must be zero, with an
// explicit zero base input AND output. A positive price always wins over the ID.
fn pricing(row: &Value, api: &Value, id: &str) -> (Pricing, PricingSource) {
    fn price_state(value: &Value, paid: &mut bool, invalid: &mut bool) {
        match value {
            Value::Number(n) => {
                let n = n.as_f64().unwrap_or(f64::NAN);
                if n > 0.0 {
                    *paid = true;
                } else if n != 0.0 {
                    *invalid = true;
                }
            }
            Value::Object(map) => {
                for (k, v) in map {
                    // IDs, conditions and multiplier factors aren't token prices.
                    if k == "when" || k == "tier" || k == "multipliers" {
                        continue;
                    }
                    if k == "unit" {
                        if v.as_str() != Some("token") {
                            *invalid = true;
                        }
                        continue;
                    }
                    price_state(v, paid, invalid);
                }
            }
            Value::Array(rows) => {
                for v in rows {
                    price_state(v, paid, invalid);
                }
            }
            _ => {
                *invalid = true;
            }
        }
    }
    let mut paid = false;
    let mut invalid = false;
    for scope in [row, api] {
        if let Some(cost) = scope.get("cost") {
            let text = cost.get("text").unwrap_or(cost);
            price_state(text, &mut paid, &mut invalid);
            for field in ["input", "output"] {
                let price = &text[field];
                if price.get("price").unwrap_or(price).as_f64() != Some(0.0) {
                    invalid = true;
                }
            }
        }
        if let Some(modes) = scope
            .pointer("/experimental/modes")
            .and_then(Value::as_object)
        {
            for mode in modes.values() {
                if let Some(cost) = mode.get("cost") {
                    price_state(cost.get("text").unwrap_or(cost), &mut paid, &mut invalid);
                }
            }
        }
    }
    if paid {
        return (Pricing::Paid, PricingSource::UpstreamDeclared);
    }
    if invalid {
        return (Pricing::Unknown, PricingSource::UpstreamDeclared);
    }
    // The selected endpoint can narrow eligibility, never grant a missing
    // model-level price. Only the original flat list permits legacy IDs.
    if row.get("cost").is_some() {
        (Pricing::Free, PricingSource::UpstreamDeclared)
    } else if legacy_free_id(id)
        && (row.is_string()
            || (row.get("api").is_none()
                && row.get("type").is_none()
                && row.get("limit").is_none()))
    {
        (Pricing::Free, PricingSource::LegacyId)
    } else {
        (Pricing::Unknown, PricingSource::Unspecified)
    }
}

fn endpoint(row: &Value, id: &str) -> Option<CatalogEndpoint> {
    let Some(api) = row.get("api") else {
        return Some(CatalogEndpoint::legacy(id));
    };
    let api = api.as_object()?;
    for (key, modern, old) in [
        (
            "chat-completions",
            CatalogEndpoint::Chat,
            CatalogEndpoint::LegacyChat,
        ),
        (
            "responses",
            CatalogEndpoint::Responses,
            CatalogEndpoint::LegacyResponses,
        ),
        (
            "messages",
            CatalogEndpoint::Messages,
            CatalogEndpoint::LegacyMessages,
        ),
    ] {
        let Some(entry) = api.get(key) else {
            continue;
        };
        let base = entry.get("base_url").and_then(Value::as_str).unwrap_or("");
        if base == "https://opencode.ai/inference/v1" {
            return Some(old);
        }
        if matches!(
            (key, base),
            (
                "chat-completions" | "responses",
                "https://opencode.ai/inference/openai/v1"
            ) | ("messages", "https://opencode.ai/inference/anthropic/v1")
        ) {
            return Some(modern);
        }
    }
    None
}

fn parse_model(row: &Value) -> Option<CatalogModel> {
    if !row["error"].is_null() || row["success"] == false {
        return None;
    }
    let id = row.as_str().or_else(|| row.get("id")?.as_str())?;
    if !valid_id(id) {
        return None;
    }
    let name = row
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
        .unwrap_or(id);
    let kind = match row.get("type") {
        None => "chat",
        Some(value) => value.as_str().unwrap_or("unknown"),
    };
    let allowed = crate::domain::providers::model_catalog::enabled(row);
    let reviewed_endpoint = if allowed { endpoint(row, id) } else { None };
    let api = selected_api(row, reviewed_endpoint);
    let reviewed_endpoint = reviewed_endpoint.filter(|_| {
        api.is_null()
            || (crate::domain::providers::model_catalog::enabled(api)
                && crate::domain::providers::model_catalog::validate_catalog_envelope(api, &[])
                    .is_ok())
    });
    let (pricing, pricing_source) = pricing(row, api, id);
    let kind = if kind == "chat" && (!text_eligible(row) || !text_eligible(api)) {
        "non_text"
    } else {
        kind
    };
    Some(CatalogModel {
        id: id.into(),
        name: name.into(),
        model_type: kind.chars().take(32).collect(),
        pricing,
        pricing_source,
        endpoint: reviewed_endpoint,
        declares_chat: row.pointer("/api/chat-completions").is_some(),
        context_window: token_limit(row, api, false),
        max_output_tokens: token_limit(row, api, true),
        capabilities: declared_capabilities(row, reviewed_endpoint),
    })
}

fn parse_catalog(payload: &Value, fetched_at_ms: i64) -> Result<CatalogSnapshot, String> {
    let rows = crate::domain::providers::model_catalog::single_page_rows(payload, true)
        .map_err(|reason| format!("OpenCode Zen catalog: {reason}"))?;
    if rows.len() > MAX_MODELS {
        return Err("OpenCode Zen catalog exceeds 512 models".into());
    }
    let mut models: BTreeMap<String, CatalogModel> = BTreeMap::new();
    for row in rows {
        let Some(m) = parse_model(row) else {
            return Err("OpenCode Zen catalog has an invalid model".into());
        };
        if models.get(&m.id).is_some_and(|previous| previous != &m) {
            return Err("OpenCode Zen catalog has conflicting model IDs".into());
        }
        models.insert(m.id.clone(), m);
    }
    // A successful empty roster is authoritative, unlike a failed refresh.
    Ok(CatalogSnapshot {
        schema_version: CACHE_SCHEMA,
        fetched_at_ms,
        models: models.into_values().collect(),
    })
}

fn load_catalog_cache(path: &std::path::Path) -> Option<CatalogSnapshot> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_BYTES {
        return None;
    }
    // v4 could admit an explicitly disabled or paid endpoint and did not
    // retain the original declarations needed to re-evaluate it.
    let snapshot: CatalogSnapshot = serde_json::from_slice(&bytes).ok()?;
    if snapshot.schema_version != CACHE_SCHEMA || snapshot.models.len() > MAX_MODELS {
        return None;
    }
    let mut ids = std::collections::BTreeSet::new();
    for m in &snapshot.models {
        if !valid_id(&m.id)
            || !ids.insert(&m.id)
            || m.name.len() > 256
            || m.name.chars().any(char::is_control)
            || m.model_type.len() > 32
            || !m.capabilities.valid()
            || m.context_window.is_some_and(|n| n == 0 || n > 100_000_000)
            || m.max_output_tokens
                .is_some_and(|n| n == 0 || n > 100_000_000)
            || (m.pricing_source == PricingSource::LegacyId
                && (!legacy_free_id(&m.id) || m.pricing != Pricing::Free))
        {
            return None;
        }
    }
    snapshot.usable(now_ms()).then_some(snapshot)
}

#[cfg(test)]
pub async fn refresh_catalog(
    client: &reqwest::Client,
    config_dir: &std::path::Path,
) -> Result<Vec<String>, String> {
    refresh_model_catalog(client, config_dir, false)
        .await
        .map(|view| {
            view.models
                .into_iter()
                .filter(|m| m.selectable)
                .map(|m| m.id)
                .collect()
        })
}

pub async fn refresh_model_catalog(
    client: &reqwest::Client,
    config_dir: &std::path::Path,
    force: bool,
) -> Result<ZenModelCatalogView, String> {
    refresh_model_catalog_at(client, config_dir, force, ORIGIN).await
}

async fn refresh_model_catalog_at(
    client: &reqwest::Client,
    config_dir: &std::path::Path,
    force: bool,
    origin: &str,
) -> Result<ZenModelCatalogView, String> {
    let observed = GENERATION.load(Ordering::Relaxed);
    let _flight = FETCH.lock().await;
    let cache_path = config_dir.join("opencode-zen-catalog.json");
    if snapshot().is_none() {
        let path = cache_path.clone();
        if let Ok(Some(s)) = tokio::task::spawn_blocking(move || load_catalog_cache(&path)).await {
            *CATALOG.lock().unwrap_or_else(|p| p.into_inner()) = Some(s);
        }
    }
    let cached = || snapshot().filter(|s| s.usable(now_ms())).map(|s| s.view());
    if GENERATION.load(Ordering::Relaxed) != observed || (!force && !catalog_is_stale()) {
        if let Some(view) = cached() {
            return Ok(view);
        }
    }
    let now = now_ms();
    if now < RETRY_AT.load(Ordering::Relaxed)
        || (force && now.saturating_sub(LAST_ATTEMPT.load(Ordering::Relaxed)) < REFRESH_INTERVAL_MS)
    {
        return cached().ok_or_else(|| "OpenCode Zen catalog refresh is cooling down".into());
    }
    LAST_ATTEMPT.store(now, Ordering::Relaxed);
    // Cancellation drops the single-flight guard. Reserve the cooldown before
    // the first await so the next queued caller cannot immediately start over.
    RETRY_AT.store(now.saturating_add(REFRESH_INTERVAL_MS), Ordering::Relaxed);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    let mut result = fetch_catalog(client, origin, deadline).await;
    if result
        .as_ref()
        .is_err_and(|e| e.transient && e.retry_after.is_none())
        && cached().is_none()
        && deadline.saturating_duration_since(tokio::time::Instant::now())
            > std::time::Duration::from_secs(1)
    {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        result = fetch_catalog(client, origin, deadline).await;
    }
    match result {
        Ok(s) => {
            RETRY_AT.store(0, Ordering::Relaxed);
            *CATALOG.lock().unwrap_or_else(|p| p.into_inner()) = Some(s.clone());
            LAST_FAILED.store(false, Ordering::Relaxed);
            super::media::retain_current(|model, endpoint| {
                s.models.iter().any(|row| {
                    row.id == model
                        && row.unavailable_reason().is_none()
                        && row.endpoint == Some(endpoint)
                        && row.capabilities.png_input
                })
            });
            let view = s.view();
            GENERATION.fetch_add(1, Ordering::Relaxed);
            // Cache IO is best effort; the upstream success is already accepted.
            let _ = tokio::task::spawn_blocking(move || {
                crate::infra::storage::write_json_pretty(&cache_path, &s)
            })
            .await;
            Ok(view)
        }
        Err(e) => {
            LAST_FAILED.store(true, Ordering::Relaxed);
            super::media::invalidate();
            let wait = e.retry_after.unwrap_or_default().min(86_400) as i64 * 1000;
            RETRY_AT.store(now_ms() + REFRESH_INTERVAL_MS.max(wait), Ordering::Relaxed);
            cached().ok_or(e.message)
        }
    }
}

struct CatalogFailure {
    message: String,
    transient: bool,
    retry_after: Option<u64>,
}
impl From<String> for CatalogFailure {
    fn from(message: String) -> Self {
        Self {
            message,
            transient: false,
            retry_after: None,
        }
    }
}
async fn fetch_catalog(
    client: &reqwest::Client,
    origin: &str,
    deadline: tokio::time::Instant,
) -> Result<CatalogSnapshot, CatalogFailure> {
    let session = session_for_conversation("catalog:opencode-zen");
    let mut request = client
        .get(format!("{origin}{CATALOG_PATH}"))
        .timeout(deadline.saturating_duration_since(tokio::time::Instant::now()));
    for (name, value) in gateway_headers(&session, false) {
        if name != "content-type" {
            request = request.header(name, value);
        }
    }
    let mut response = request.send().await.map_err(|_| CatalogFailure {
        message: "OpenCode Zen catalog transport failed".into(),
        transient: true,
        retry_after: None,
    })?;
    if !response.status().is_success() {
        let status = response.status();
        return Err(CatalogFailure {
            message: format!(
                "OpenCode Zen catalog {}: HTTP {}",
                super::classify_upstream_status(status.as_u16()),
                status.as_u16()
            ),
            transient: status.is_server_error(),
            retry_after: super::errors::ResponseHints::from(response.headers()).retry_after,
        });
    }
    let bytes = crate::infra::http::read_response_body_limited(&mut response, MAX_BYTES)
        .await
        .map_err(|_| "OpenCode Zen catalog body invalid or exceeds 1 MiB".to_string())?;
    let payload = serde_json::from_slice(&bytes)
        .map_err(|_| "OpenCode Zen catalog invalid JSON".to_string())?;
    parse_catalog(&payload, now_ms()).map_err(Into::into)
}

#[cfg(test)]
pub(crate) fn clear_catalog() {
    *CATALOG.lock().unwrap_or_else(|p| p.into_inner()) = None;
    RETRY_AT.store(0, Ordering::Relaxed);
    LAST_ATTEMPT.store(0, Ordering::Relaxed);
    LAST_FAILED.store(false, Ordering::Relaxed);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

#[cfg(test)]
pub(crate) fn store_catalog(ids: Vec<String>, fetched_at_ms: i64) -> Vec<String> {
    let s = parse_catalog(&json!(ids), fetched_at_ms).unwrap();
    let ids = s.ids();
    *CATALOG.lock().unwrap_or_else(|p| p.into_inner()) = Some(s);
    ids
}

#[cfg(test)]
pub(crate) fn store_catalog_payload(payload: &Value) {
    *CATALOG.lock().unwrap_or_else(|p| p.into_inner()) =
        Some(parse_catalog(payload, now_ms()).unwrap());
    LAST_FAILED.store(false, Ordering::Relaxed);
}

#[cfg(test)]
pub(crate) fn store_stale_catalog_payload(payload: &Value) {
    *CATALOG.lock().unwrap_or_else(|p| p.into_inner()) =
        Some(parse_catalog(payload, now_ms() - FRESH_MS - 1).unwrap());
    LAST_FAILED.store(true, Ordering::Relaxed);
    RETRY_AT.store(now_ms() + REFRESH_INTERVAL_MS, Ordering::Relaxed);
}

#[cfg(test)]
pub(crate) async fn lock_catalog_refresh_for_test() -> tokio::sync::MutexGuard<'static, ()> {
    FETCH.lock().await
}

#[cfg(test)]
mod tests {
    use super::super::CATALOG_TEST_LOCK;
    use super::*;

    fn zero_model(id: &str) -> Value {
        json!({"id":id,"name":"A free model","type":"chat", "limit":{"context":200000,"output":32000},
            "cost":{"text":{"input":{"price":0,"cache":{"read":0}},"output":{"price":0}}},
            "api":{"chat-completions":{"base_url":"https://opencode.ai/inference/openai/v1"}}})
    }

    #[test]
    fn opencode_zen_cli_settings_use_the_admitted_model_and_effort() {
        use crate::domain::providers::model::AppKind;
        use crate::domain::providers::runtime::RuntimeModelPolicy;
        let mut compatible = zero_model("chat-free");
        compatible["limit"]["output"] = json!(25000);
        compatible["capabilities"]["reasoning"] = json!({"supported":true,"effort":["low","high"]});
        let mut text_only = compatible.clone();
        text_only["id"] = json!("text-only-free");
        text_only["capabilities"]["tools"] = json!({"supported":false});
        let snapshot = parse_catalog(
            &json!({"data":[compatible, text_only, zero_model("unknown-free")]}),
            now_ms(),
        )
        .unwrap();
        let mut catalog = snapshot.view();
        catalog.stale = false;
        let passthrough = catalog.cli_connections(
            AppKind::Claude,
            &RuntimeModelPolicy::Passthrough {
                request_filter: None,
            },
        );
        assert!(!passthrough.fixed);
        assert_eq!(passthrough.models.len(), 1);
        assert_eq!(passthrough.models[0].max_output_tokens, Some(25000));
        assert_eq!(passthrough.models[0].effort, "high");
        let policy = RuntimeModelPolicy::Single {
            upstream_model: " chat-free(low) ".into(),
        };
        let fixed = catalog.cli_connections(AppKind::Claude, &policy);
        assert!(fixed.fixed);
        assert_eq!(fixed.models[0].id, "chat-free");
        assert_eq!(fixed.models[0].effort, "low");
        let codex = catalog.cli_connections(AppKind::Codex, &policy);
        assert_eq!(
            serde_json::to_value(codex).unwrap(),
            json!({
                "fixed":true,"models":[{"id":"chat-free","displayName":"A free model","effort":"low"}],
            })
        );
        catalog.stale = true;
        assert!(catalog
            .cli_connections(
                AppKind::Codex,
                &RuntimeModelPolicy::Passthrough {
                    request_filter: None
                }
            )
            .models
            .is_empty());
    }

    #[test]
    fn zen_cli_v2_requires_explicit_evidence_to_omit_effort() {
        use crate::domain::providers::{model::AppKind, runtime::RuntimeModelPolicy};
        let mut model = zero_model("simple-free");
        model["capabilities"] = json!({"tools":{"supported":true},"reasoning":{"supported":false}});
        let mut view = parse_catalog(&json!({"data":[model]}), now_ms())
            .unwrap()
            .view();
        view.stale = false;
        let policy = RuntimeModelPolicy::Passthrough {
            request_filter: None,
        };
        let codex = view.cli_connections(AppKind::Codex, &policy);
        assert!(codex.models.is_empty());
        assert_eq!(codex.alternatives_v2[0].mode, "omit");
        assert_eq!(
            view.cli_connections(AppKind::Claude, &policy)
                .alternatives_v2[0]
                .mode,
            "unavailable"
        );
        view.models[0].protocol = Some(ZenWire::Responses);
        view.models[0].capabilities.reasoning = Some(true);
        view.models[0].capabilities.reasoning_efforts = vec!["high".into()];
        let native = view.cli_connections(AppKind::Codex, &policy);
        assert!(native.models.is_empty());
        assert_eq!(native.alternatives_v2[0].reason, Some("protocol"));
        assert!(view.models[0]
            .share_efforts(AppKind::Codex, &policy, false)
            .is_some());
        view.models[0].protocol = Some(ZenWire::Chat);
        view.models[0].capabilities.reasoning = None;
        assert_eq!(
            view.cli_connections(AppKind::Codex, &policy)
                .alternatives_v2[0]
                .mode,
            "unavailable"
        );
        view.stale = true;
        assert!(view
            .cli_connections(AppKind::Codex, &policy)
            .alternatives_v2
            .is_empty());
    }

    #[test]
    fn opencode_zen_requires_text_output_and_combines_only_the_selected_endpoint() {
        for exclusion in [
            json!({"task":"embedding"}),
            json!({"task":"text_to_image"}),
            json!({"modalities":{"output":["image"]}}),
            json!({"output_modalities":[{"type":"image"}]}),
        ] {
            let mut row = zero_model("m-free");
            row.as_object_mut().unwrap().remove("type");
            row.as_object_mut()
                .unwrap()
                .extend(exclusion.as_object().unwrap().clone());
            assert_eq!(
                parse_model(&row).unwrap().unavailable_reason(),
                Some("unsupported_model_type")
            );
        }
        let mut row = zero_model("m-free");
        row["input_modalities"] = json!([{"type":"image"},{"type":"text","supported_inputs":{"max_context_length":{"value":8192}}}]);
        row["output_modalities"] = json!([{"type":"text","max_length":{"value":2048}}]);
        row["capabilities"] =
            json!({"tools":{"supported":true},"reasoning":{"effort":["high","low"]}});
        row["api"]["responses"] = json!({"capabilities":{"tools":{"supported":false}}});
        assert_eq!(parse_model(&row).unwrap().capabilities.tools, Some(true));
        row["api"]["chat-completions"]["capabilities"] =
            json!({"tools":{"supported":false},"reasoning":{"effort":["low"]}});
        let model = parse_model(&row).unwrap();
        assert_eq!(model.unavailable_reason(), None);
        assert_eq!(model.capabilities.tools, Some(false));
        assert_eq!(model.capabilities.reasoning_efforts, ["low"]);
        assert_eq!(model.context_window, Some(8192));
        assert_eq!(model.max_output_tokens, Some(2048));
        assert!(!model.capabilities.png_input);
        assert_eq!(model.capabilities.tool_choices, None);
        row["capabilities"]["tools"]["choice"] = json!(["required"]);
        row["api"]["chat-completions"]["capabilities"]["tools"]["choice"] = json!(["none"]);
        let model = parse_model(&row).unwrap();
        assert_eq!(model.capabilities.tool_choices, Some(Vec::new()));
    }

    #[test]
    fn opencode_zen_selected_endpoint_vetoes_prices_and_revocation_cannot_be_bypassed() {
        let _lock = CATALOG_TEST_LOCK.blocking_lock();
        clear_catalog();
        let mut row = zero_model("test-free");
        row["api"]["responses"] = json!({
            "base_url":"https://opencode.ai/inference/openai/v1",
            "enabled":false, "cost":{"input":1,"output":1}
        });
        store_catalog_payload(&json!([row]));
        let admitted = snapshot().unwrap().view().admit("test-free").unwrap();
        assert!(admitted.ensure_current("test-free").is_ok());
        let patches = [
            json!({"enabled":false}),
            json!({"disabled":true}),
            json!({"status":"denied"}),
            json!({"error":{"code":403}}),
            json!({"errors":[{"code":403}]}),
            json!({"success":false}),
            json!({"cost":{"text":{"input":{"price":1},"output":{"price":0}}}}),
            json!({"cost":{"input":0}}),
            json!({"cost":null}),
            json!({"experimental":{"modes":{"fast":{"cost":{"input":1}}}}}),
        ];
        row["api"]["responses"] = json!({"base_url":"https://opencode.ai/inference/openai/v1"});
        for patch in patches {
            let mut denied = row.clone();
            denied["api"]["chat-completions"]
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            store_catalog_payload(&json!([denied]));
            assert!(current_catalog().unwrap().is_empty(), "{patch}");
            assert!(
                snapshot().unwrap().view().admit("test-free").is_err(),
                "{patch}"
            );
            assert!(admitted.ensure_current("test-free").is_err(), "{patch}");
        }
        // If the new default changes, a veto without a usable base URL still
        // applies to the old endpoint of the in-flight generation.
        let mut changed = row.clone();
        changed["api"]["chat-completions"] = json!({"enabled":false});
        store_catalog_payload(&json!([changed]));
        assert!(admitted.ensure_current("test-free").is_err());
        changed["api"]
            .as_object_mut()
            .unwrap()
            .remove("chat-completions");
        store_catalog_payload(&json!([changed]));
        assert!(admitted.ensure_current("test-free").is_err());
        row["api"]["chat-completions"]["cost"] = json!({"input":0,"output":0});
        store_catalog_payload(&json!([row]));
        assert!(admitted.ensure_current("test-free").is_ok());
        row.as_object_mut().unwrap().remove("cost");
        store_catalog_payload(&json!([row]));
        assert!(current_catalog().unwrap().is_empty());
        clear_catalog();
    }

    #[test]
    fn opencode_zen_catalog_classifies_prices_without_suffix_or_missing_price_guesses() {
        let mut paid = zero_model("looks-free");
        paid["cost"]["text"]["output"]["price"] = json!(1);
        let mut partial = zero_model("partial-free");
        partial["cost"]["text"]
            .as_object_mut()
            .unwrap()
            .remove("output");
        let mut tiered = zero_model("tiered-free");
        tiered["cost"]["text"]["input"]["overrides"] =
            json!([{"when":{"context":{"gt":200000}},"price":0.1}]);
        let mut cached = zero_model("cache-free");
        cached["cost"]["text"]["input"]["cache"]["write"] = json!({"1h":0.1});
        let mut mode = zero_model("mode-free");
        mode["experimental"] = json!({"modes":{"fast":{"cost":{"input":0,"output":0.2}}}});
        let mut invalid = zero_model("invalid-free");
        invalid["cost"]["text"]["input"]["price"] = json!(-1);
        let mut missing = zero_model("missing-cost-free");
        missing.as_object_mut().unwrap().remove("cost");
        for row in [paid, tiered, cached, mode] {
            assert_eq!(parse_model(&row).unwrap().pricing, Pricing::Paid);
        }
        for row in [
            partial,
            invalid,
            missing,
            json!({"id":"unknown-free","cost":{}}),
        ] {
            let model = parse_model(&row).unwrap();
            assert_eq!(model.pricing, Pricing::Unknown);
            assert_eq!(model.unavailable_reason(), Some("pricing_unknown"));
        }
        for row in [
            zero_model("big-pickle"),
            json!({"id":"old-zero","cost":{"input":0,"output":0,"cache_read":0}}),
        ] {
            let model = parse_model(&row).unwrap();
            assert_eq!(model.pricing, Pricing::Free);
            assert_eq!(model.pricing_source, PricingSource::UpstreamDeclared);
            assert!(model.unavailable_reason().is_none());
        }
        let old = parse_model(&json!("old-free")).unwrap();
        assert_eq!(old.pricing_source, PricingSource::LegacyId);
    }

    #[test]
    fn opencode_zen_catalog_unifies_discovery_admission_and_reviewed_protocols() {
        let _lock = CATALOG_TEST_LOCK.blocking_lock();
        clear_catalog();
        let mut image = zero_model("image-free");
        image["type"] = json!("image");
        let mut foreign = zero_model("foreign-free");
        foreign["api"]["chat-completions"]["base_url"] = json!("https://arbitrary.invalid/v1");
        let mut messages = zero_model("new-messages-free");
        messages["api"] =
            json!({"messages":{"base_url":"https://opencode.ai/inference/anthropic/v1"}});
        let mut paid = zero_model("paid-free");
        paid["cost"]["text"]["input"]["price"] = json!(2);
        store_catalog_payload(
            &json!({"data":[zero_model("big-pickle"),image,foreign,messages,paid]}),
        );
        assert_eq!(
            current_catalog().unwrap(),
            ["big-pickle", "new-messages-free"]
        );
        assert!(generation_allowed("big-pickle").is_ok());
        assert!(generation_allowed("new-messages-free(high)").is_ok());
        for id in ["image-free", "foreign-free", "paid-free", "missing-free"] {
            assert!(generation_allowed(id).is_err());
        }
        assert!(!super::super::is_free_model("paid-free"));
        assert_eq!(
            super::super::endpoint_for("big-pickle"),
            "/inference/openai/v1/chat/completions"
        );
        assert_eq!(
            super::super::wire_for("new-messages-free"),
            ZenWire::Messages
        );
        assert_eq!(
            catalog_metadata("big-pickle"),
            json!({"context_window":200000,"max_output_tokens":32000})
        );
        assert_eq!(
            serde_json::to_value(snapshot().unwrap().view()).unwrap()["models"]
                .as_array()
                .unwrap()
                .len(),
            5
        );
        // One authoritative empty success withdraws the previous roster.
        store_catalog_payload(&json!({"data":[]}));
        assert_eq!(current_catalog(), Some(vec![]));
        assert!(generation_allowed("big-pickle").is_err());
        clear_catalog();
    }

    #[test]
    fn opencode_zen_catalog_rejects_conflicts_invalid_ids_and_oversized_rosters() {
        let free = zero_model("one-free");
        let mut paid = free.clone();
        paid["cost"]["text"]["output"]["price"] = json!(1);
        for data in [
            json!({"data":[free,paid]}),
            json!({"data":[free],"success":false}),
            json!({"data":[],"error":{"code":"unavailable"}}),
            json!({"data":[free],"has_more":true}),
            json!({"data":[free],"pagination":{"nextCursor":"p"}}),
            json!({"data":[free,{"id":"two-free","error":"denied"}]}),
            json!({"data":[{"id":"invalid id-free"}]}),
            json!({"unexpected":[]}),
            json!({"data":vec![json!("one-free");513]}),
        ] {
            assert!(parse_catalog(&data, now_ms()).is_err());
        }
    }

    #[test]
    fn opencode_zen_capability_snapshot_is_atomic_and_stale_cannot_enable_controls() {
        let _lock = super::super::CATALOG_TEST_LOCK.blocking_lock();
        let row = json!({"id":"test-free","type":"chat","cost":{"input":0,"output":0},
            "limit":{"context":200000,"output":16000},
            "api":{"chat-completions":{"base_url":"https://opencode.ai/inference/openai/v1","capabilities":{"tools":{"strict":true,"choice":["auto","tool"]}}}},
            "capabilities":{"tools":{"supported":true},"reasoning":{"supported":true,"toggle":true,"effort":["high","low","invented"]},"structured_output":true,"temperature":true},"modalities":{"input":["text","image/png"]}});
        let snap = parse_catalog(&json!({"data":[row]}), now_ms()).unwrap();
        let fresh = snap.view();
        let admitted = fresh.admit("test-free(high)").unwrap();
        assert_eq!(admitted.endpoint, CatalogEndpoint::Chat);
        assert_eq!(admitted.context_window, Some(200000));
        assert_eq!(admitted.capabilities.reasoning_efforts, ["high", "low"]);
        assert_eq!(
            fresh.models[0].capabilities.input_modalities,
            ["text", "image"]
        );
        assert_eq!(fresh.models[0].effective_capabilities["images"], false);
        *CATALOG.lock().unwrap() =
            Some(parse_catalog(&json!([zero_model("other-free")]), now_ms()).unwrap());
        assert!(fresh.admit("test-free").is_ok());
        assert!(fresh.admit("other-free").is_err());
        let mut old = snap;
        old.fetched_at_ms = now_ms() - FRESH_MS - 1;
        let stale = old.view();
        assert!(stale.stale);
        assert!(stale.models[0].capabilities.structured_output.unwrap());
        assert_eq!(
            stale.models[0].effective_capabilities["structuredOutput"],
            false
        );
        assert_eq!(
            stale.models[0].effective_capabilities["reasoningEfforts"],
            json!([])
        );
        clear_catalog();
    }

    #[test]
    fn opencode_zen_old_cache_cannot_restore_unverified_text_or_tools() {
        let path = std::env::temp_dir().join(format!("zen-v2-{}.json", now_ms()));
        let mut snapshot = serde_json::to_value(
            parse_catalog(&json!([zero_model("test-free")]), now_ms()).unwrap(),
        )
        .unwrap();
        snapshot["schema_version"] = json!(4);
        crate::infra::storage::write_json_pretty(&path, &snapshot).unwrap();
        assert!(load_catalog_cache(&path).is_none());
        snapshot["schema_version"] = json!(2);
        snapshot["models"][0]
            .as_object_mut()
            .unwrap()
            .remove("capabilities");
        crate::infra::storage::write_json_pretty(&path, &snapshot).unwrap();
        assert!(load_catalog_cache(&path).is_none());
        snapshot["schema_version"] = json!(3);
        crate::infra::storage::write_json_pretty(&path, &snapshot).unwrap();
        assert!(load_catalog_cache(&path).is_none());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn opencode_zen_disk_cache_accepts_recent_success_only() {
        let path = std::env::temp_dir().join(format!(
            "zen-catalog-{}.json",
            session_for_conversation("catalog-disk-test")
        ));
        let old = json!({"ids":["chat-free","paid","jev-free"],"fetched_at_ms":now_ms(),"metadata":{"chat-free":{"context_window":32768}}});
        crate::infra::storage::write_json_pretty(&path, &old).unwrap();
        assert!(load_catalog_cache(&path).is_none());
        let modern = parse_catalog(&json!([zero_model("big-pickle")]), now_ms()).unwrap();
        crate::infra::storage::write_json_pretty(&path, &modern).unwrap();
        assert_eq!(load_catalog_cache(&path).unwrap().ids(), ["big-pickle"]);
        for time in [now_ms() - MAX_STALE_MS - 1, now_ms() + 10000] {
            let mut expired = modern.clone();
            expired.fetched_at_ms = time;
            crate::infra::storage::write_json_pretty(&path, &expired).unwrap();
            assert!(load_catalog_cache(&path).is_none());
        }
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn opencode_zen_cold_catalog_refresh_is_single_flight_with_backoff() {
        use futures_util::StreamExt;
        use std::sync::{atomic::AtomicUsize, Arc};
        let _lock = CATALOG_TEST_LOCK.lock().await;
        clear_catalog();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let router = axum::Router::new().fallback(move || {
            count.fetch_add(1, Ordering::SeqCst);
            async { http::StatusCode::BAD_GATEWAY }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let client = crate::infra::http::test_outbound_client_builder_with_proxy(&proxy)
            .unwrap()
            .build()
            .unwrap();
        let directory = std::env::temp_dir().join(format!("zen-catalog-flight-{}", now_ms()));
        let mut requests = futures_util::stream::FuturesUnordered::new();
        for _ in 0..16 {
            requests.push(refresh_catalog(&client, &directory));
        }
        while let Some(result) = requests.next().await {
            assert!(result.is_err());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // A failed forced refresh marks even a fresh saved snapshot stale, retains
        // its time and contents, and the next caller obeys the same backoff.
        store_catalog_payload(&json!([zero_model("big-pickle")]));
        LAST_ATTEMPT.store(0, Ordering::Relaxed);
        RETRY_AT.store(0, Ordering::Relaxed);
        let before = catalog_fetched_at_ms();
        let view = refresh_model_catalog(&client, &directory, true)
            .await
            .unwrap();
        assert!(view.stale);
        assert_eq!(view.fetched_at_ms, before.unwrap());
        assert_eq!(current_catalog().unwrap(), ["big-pickle"]);
        assert!(
            refresh_model_catalog(&client, &directory, true)
                .await
                .unwrap()
                .stale
        );
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        clear_catalog();
        server.abort();
    }

    #[tokio::test]
    async fn zen_catalog_never_retries_rejections_or_retry_after_and_honors_the_deadline() {
        use std::sync::{atomic::AtomicUsize, Arc};
        let _lock = CATALOG_TEST_LOCK.lock().await;
        for (status, seconds) in [(429, None), (503, Some(120)), (403, None)] {
            clear_catalog();
            let calls = Arc::new(AtomicUsize::new(0));
            let count = calls.clone();
            let router = axum::Router::new().fallback(move || {
                count.fetch_add(1, Ordering::SeqCst);
                async move {
                    let mut response = http::Response::builder().status(status);
                    if let Some(wait) = seconds {
                        response = response.header("retry-after", wait.to_string())
                    }
                    response.body(axum::body::Body::empty()).unwrap()
                }
            });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                axum::serve(listener, router).await.unwrap();
            });
            let directory = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
            let before = now_ms();
            for force in [false, true] {
                assert!(refresh_model_catalog_at(
                    &reqwest::Client::builder().no_proxy().build().unwrap(),
                    &directory,
                    force,
                    &origin
                )
                .await
                .is_err());
            }
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert!(RETRY_AT.load(Ordering::Relaxed) >= before + seconds.unwrap_or(30) * 1000);
            server.abort();
        }
        clear_catalog();
    }

    #[tokio::test]
    async fn opencode_zen_force_refresh_coalesces_persists_and_withdraws_empty_rosters() {
        use futures_util::StreamExt;
        use std::sync::{atomic::AtomicUsize, Arc};
        let _lock = CATALOG_TEST_LOCK.lock().await;
        clear_catalog();
        let calls = Arc::new(AtomicUsize::new(0));
        let data = Arc::new(Mutex::new(json!({"data":[zero_model("big-pickle")]})));
        let count = calls.clone();
        let upstream_data = data.clone();
        let router = axum::Router::new().route(
            CATALOG_PATH,
            axum::routing::get(move |headers: axum::http::HeaderMap| {
                assert_eq!(headers["authorization"], "Bearer public");
                count.fetch_add(1, Ordering::SeqCst);
                let body = upstream_data.lock().unwrap().clone();
                async move { axum::Json(body) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let directory = std::env::temp_dir().join(format!("zen-catalog-success-{}", now_ms()));
        refresh_model_catalog_at(&client, &directory, false, &origin)
            .await
            .unwrap();
        refresh_model_catalog_at(&client, &directory, false, &origin)
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        LAST_ATTEMPT.store(0, Ordering::Relaxed);
        let mut pending = futures_util::stream::FuturesUnordered::new();
        for _ in 0..16 {
            pending.push(refresh_model_catalog_at(&client, &directory, true, &origin));
        }
        while let Some(result) = pending.next().await {
            assert!(!result.unwrap().stale);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            load_catalog_cache(&directory.join("opencode-zen-catalog.json"))
                .unwrap()
                .ids(),
            ["big-pickle"]
        );
        let path = directory.join("opencode-zen-catalog.json");
        let before = std::fs::read(&path).unwrap();
        let original_time = catalog_fetched_at_ms();
        for payload in [
            json!({"data":[],"error":{"code":"unavailable"}}),
            json!({"data":[zero_model("new-free")],"links":{"next":"p"}}),
        ] {
            clear_catalog(); // reload the last successful disk snapshot
            *data.lock().unwrap() = payload;
            let view = refresh_model_catalog_at(&client, &directory, true, &origin)
                .await
                .unwrap();
            assert!(view.stale);
            assert_eq!(catalog_fetched_at_ms(), original_time);
            assert_eq!(current_catalog().unwrap(), ["big-pickle"]);
            assert!(generation_allowed("new-free").is_err());
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
        RETRY_AT.store(0, Ordering::Relaxed);
        *data.lock().unwrap() = json!({"data":[]});
        LAST_ATTEMPT.store(0, Ordering::Relaxed);
        assert!(refresh_model_catalog_at(&client, &directory, true, &origin)
            .await
            .unwrap()
            .models
            .is_empty());
        assert!(generation_allowed("big-pickle").is_err());
        assert!(
            load_catalog_cache(&directory.join("opencode-zen-catalog.json"))
                .unwrap()
                .models
                .is_empty()
        );
        clear_catalog();
        server.abort();
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
