pub(crate) mod openai_api;

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::domain::providers::store::StoredProvider;
use crate::infra::resident_memory::{
    process_resident_memory, ResidentMemoryBudget, ResidentMemoryReservation,
};

const MANIFEST_CACHE_SCOPE_LIMIT: usize = 4;
const MANIFEST_TTL: Duration = Duration::from_secs(5 * 60);
const MANIFEST_RETRY_DELAY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CodexModelCapability {
    pub id: &'static str,
    pub reasoning_efforts: &'static [&'static str],
    pub input_modalities: &'static [&'static str],
    pub service_tiers: &'static [&'static str],
    pub use_responses_lite: bool,
    pub context_window: Option<u64>,
    pub supports_reasoning_effort_updates: Option<bool>,
}

const GPT_56_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max", "ultra"];
const GPT_6_ASTRA_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const GPT_56_LUNA_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const STANDARD_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh"];
const TEXT_IMAGE: &[&str] = &["text", "image"];
const TEXT_ONLY: &[&str] = &["text"];
const PRIORITY: &[&str] = &["priority"];
const NO_SERVICE_TIERS: &[&str] = &[];

// Additional defaults for the managed OAuth driver. Share discovery uses account rows.
const ASTRA_63: CodexModelCapability = CodexModelCapability {
    id: "gpt-6.3-astra",
    reasoning_efforts: GPT_6_ASTRA_EFFORTS,
    input_modalities: &["text", "image", "audio"],
    service_tiers: PRIORITY,
    use_responses_lite: true,
    context_window: Some(272_000),
    supports_reasoning_effort_updates: Some(true),
};

const BUILTIN_CODEX_MODELS: &[CodexModelCapability] = &[
    CodexModelCapability {
        id: "gpt-6.2-sol",
        reasoning_efforts: GPT_6_ASTRA_EFFORTS,
        input_modalities: TEXT_IMAGE,
        service_tiers: &["priority", "ultrafast"],
        use_responses_lite: true,
        context_window: Some(500_000),
        supports_reasoning_effort_updates: Some(true),
    },
    CodexModelCapability {
        id: "gpt-6.2-astra",
        reasoning_efforts: GPT_6_ASTRA_EFFORTS,
        input_modalities: TEXT_IMAGE,
        service_tiers: PRIORITY,
        use_responses_lite: true,
        context_window: Some(272_000),
        supports_reasoning_effort_updates: Some(true),
    },
    // Keep a cold-start capability for Astra. The bound account manifest still
    // wins field-by-field and remains the entitlement authority.
    CodexModelCapability {
        id: "gpt-6-astra",
        reasoning_efforts: GPT_6_ASTRA_EFFORTS,
        input_modalities: TEXT_IMAGE,
        service_tiers: PRIORITY,
        use_responses_lite: true,
        context_window: None,
        supports_reasoning_effort_updates: None,
    },
    CodexModelCapability {
        id: "gpt-5.6-sol",
        reasoning_efforts: GPT_56_EFFORTS,
        input_modalities: TEXT_IMAGE,
        service_tiers: PRIORITY,
        use_responses_lite: true,
        context_window: None,
        supports_reasoning_effort_updates: None,
    },
    CodexModelCapability {
        id: "gpt-5.6-terra",
        reasoning_efforts: GPT_56_EFFORTS,
        input_modalities: TEXT_IMAGE,
        service_tiers: PRIORITY,
        use_responses_lite: true,
        context_window: None,
        supports_reasoning_effort_updates: None,
    },
    CodexModelCapability {
        id: "gpt-5.6-luna",
        reasoning_efforts: GPT_56_LUNA_EFFORTS,
        input_modalities: TEXT_IMAGE,
        service_tiers: PRIORITY,
        use_responses_lite: true,
        context_window: None,
        supports_reasoning_effort_updates: None,
    },
    CodexModelCapability {
        id: "gpt-5.5",
        reasoning_efforts: STANDARD_EFFORTS,
        input_modalities: TEXT_IMAGE,
        service_tiers: PRIORITY,
        use_responses_lite: false,
        context_window: None,
        supports_reasoning_effort_updates: None,
    },
    CodexModelCapability {
        id: "gpt-5.4",
        reasoning_efforts: STANDARD_EFFORTS,
        input_modalities: TEXT_IMAGE,
        service_tiers: PRIORITY,
        use_responses_lite: false,
        context_window: None,
        supports_reasoning_effort_updates: None,
    },
    CodexModelCapability {
        id: "gpt-5.4-mini",
        reasoning_efforts: STANDARD_EFFORTS,
        input_modalities: TEXT_IMAGE,
        service_tiers: NO_SERVICE_TIERS,
        use_responses_lite: false,
        context_window: None,
        supports_reasoning_effort_updates: None,
    },
    CodexModelCapability {
        id: "gpt-5.3-codex-spark",
        reasoning_efforts: STANDARD_EFFORTS,
        input_modalities: TEXT_ONLY,
        service_tiers: NO_SERVICE_TIERS,
        use_responses_lite: false,
        context_window: None,
        supports_reasoning_effort_updates: None,
    },
    CodexModelCapability {
        id: "gpt-5.2",
        reasoning_efforts: STANDARD_EFFORTS,
        input_modalities: TEXT_IMAGE,
        service_tiers: NO_SERVICE_TIERS,
        use_responses_lite: false,
        context_window: None,
        supports_reasoning_effort_updates: None,
    },
    CodexModelCapability {
        id: "codex-auto-review",
        reasoning_efforts: STANDARD_EFFORTS,
        input_modalities: TEXT_IMAGE,
        service_tiers: NO_SERVICE_TIERS,
        use_responses_lite: true,
        context_window: None,
        supports_reasoning_effort_updates: None,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CapabilitySupport {
    Supported,
    Unsupported,
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResolvedCodexModelCapability {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_efforts: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multi_agent_reasoning_effort: Option<String>,
    // Never retain the catalog's instruction text in the capability cache.
    #[serde(skip)]
    pub persistent_budget_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_modalities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tiers: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_responses_lite: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_search_tool: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_reasoning_effort_updates: Option<bool>,
}

impl ResolvedCodexModelCapability {
    pub(crate) fn heap_bytes(&self) -> usize {
        let mut bytes = self
            .default_reasoning_effort
            .as_ref()
            .map_or(0, String::capacity);
        bytes += self
            .multi_agent_reasoning_effort
            .as_ref()
            .map_or(0, String::capacity);
        for values in [
            &self.reasoning_efforts,
            &self.input_modalities,
            &self.service_tiers,
        ]
        .into_iter()
        .flatten()
        {
            bytes += values.capacity() * std::mem::size_of::<String>();
            bytes += values.iter().map(String::capacity).sum::<usize>();
        }
        bytes
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ManifestModelCapability {
    pub id: String,
    pub display_name: Option<String>,
    pub listed: bool,
    pub capabilities: ResolvedCodexModelCapability,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ManifestModelScope {
    account_id: String,
    account_incarnation: Option<u64>,
    workspace_id: Option<String>,
    auth_identity_generation: u64,
    client_version: String,
}

#[derive(Debug)]
struct ManifestModelCacheEntry {
    scope: ManifestModelScope,
    models: Vec<ManifestModelCapability>,
    expires_at: Instant,
    request_started: Instant,
    _memory: ResidentMemoryReservation,
}

#[derive(Debug)]
struct ManifestModelCache {
    entries: Vec<ManifestModelCacheEntry>,
    parent: ResidentMemoryBudget,
    index_memory: Option<ResidentMemoryReservation>,
}

impl Default for ManifestModelCache {
    fn default() -> Self {
        Self::with_parent(process_resident_memory())
    }
}

impl ManifestModelCache {
    fn with_parent(parent: ResidentMemoryBudget) -> Self {
        Self {
            entries: Vec::new(),
            parent,
            index_memory: None,
        }
    }

    #[cfg(test)]
    fn update_from_body(&mut self, scope: Option<ManifestModelScope>, body: &[u8]) -> usize {
        let Some(models) = parse_manifest_models(body) else {
            return self.model_ids(scope.as_ref()).len();
        };
        self.replace(scope, models)
    }

    #[cfg(test)]
    fn replace(
        &mut self,
        scope: Option<ManifestModelScope>,
        models: Vec<ManifestModelCapability>,
    ) -> usize {
        self.install(scope, models, Instant::now())
    }

    fn install(
        &mut self,
        scope: Option<ManifestModelScope>,
        models: Vec<ManifestModelCapability>,
        request_started: Instant,
    ) -> usize {
        let Some(scope) = scope else { return 0 };
        let previous = self.entries.iter().find(|entry| entry.scope == scope);
        if let Some(newer) = previous.filter(|entry| entry.request_started > request_started) {
            return newer.models.len();
        }
        let previous_count = previous.map_or(0, |entry| entry.models.len());
        let bytes = models.iter().fold(
            scope
                .account_id
                .capacity()
                .saturating_add(scope.client_version.capacity())
                .saturating_add(scope.workspace_id.as_ref().map_or(0, String::capacity))
                .saturating_add(
                    models
                        .capacity()
                        .saturating_mul(std::mem::size_of::<ManifestModelCapability>()),
                ),
            |bytes, model| {
                bytes
                    .saturating_add(model.id.capacity())
                    .saturating_add(model.display_name.as_ref().map_or(0, String::capacity))
                    .saturating_add(model.capabilities.heap_bytes())
            },
        );
        let Some(memory) = self.parent.reserve(bytes) else {
            return previous_count;
        };
        if self.index_memory.is_none() {
            let Some(index_memory) = self.parent.reserve(
                MANIFEST_CACHE_SCOPE_LIMIT
                    .saturating_mul(std::mem::size_of::<ManifestModelCacheEntry>()),
            ) else {
                return previous_count;
            };
            self.entries = Vec::with_capacity(MANIFEST_CACHE_SCOPE_LIMIT);
            self.index_memory = Some(index_memory);
        }
        self.entries.retain(|entry| entry.scope != scope);
        if self.entries.len() == MANIFEST_CACHE_SCOPE_LIMIT {
            self.entries.remove(0);
        }
        let model_count = models.len();
        self.entries.push(ManifestModelCacheEntry {
            scope,
            models,
            expires_at: Instant::now() + MANIFEST_TTL,
            request_started,
            _memory: memory,
        });
        model_count
    }

    #[cfg(test)]
    fn model_ids(&self, scope: Option<&ManifestModelScope>) -> Vec<String> {
        let Some(scope) = scope else {
            return Vec::new();
        };
        self.entries
            .iter()
            .rev()
            .find(|entry| &entry.scope == scope && entry.expires_at > Instant::now())
            .map(|entry| entry.models.iter().map(|model| model.id.clone()).collect())
            .unwrap_or_default()
    }

    fn contains_model(&self, scope: &ManifestModelScope, model: &str) -> Option<bool> {
        let entry = self
            .entries
            .iter()
            .rev()
            .find(|entry| &entry.scope == scope && entry.expires_at > Instant::now())?;
        Some(entry.models.iter().any(|entry| entry.id == model))
    }

    fn capability(
        &self,
        scope: Option<&ManifestModelScope>,
        model: &str,
    ) -> Option<ManifestModelCapability> {
        let scope = scope?;
        self.entries
            .iter()
            .rev()
            .find(|entry| &entry.scope == scope && entry.expires_at > Instant::now())?
            .models
            .iter()
            .find(|capability| capability.id == model)
            .cloned()
    }
}

fn manifest_model_cache() -> &'static RwLock<ManifestModelCache> {
    static CACHE: OnceLock<RwLock<ManifestModelCache>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(ManifestModelCache::default()))
}

fn manifest_model_scope(provider: &StoredProvider) -> Option<ManifestModelScope> {
    if provider.provider_type != crate::domain::providers::model::ProviderType::CodexOAuth {
        return None;
    }
    let meta = provider.provider.meta.as_ref()?;
    let binding = meta.auth_binding.as_ref()?;
    let account_id = binding.account_id.as_deref()?.trim();
    if account_id.is_empty() {
        return None;
    }
    let identity = meta.codex_catalog_identity.as_ref();
    Some(ManifestModelScope {
        account_id: account_id.to_owned(),
        account_incarnation: identity.map(|id| id.account_incarnation),
        workspace_id: identity.and_then(|id| id.workspace_id.clone()),
        auth_identity_generation: binding.auth_identity_generation?,
        client_version: identity
            .map(|id| id.client_version.clone())
            .unwrap_or_else(crate::codex_identity::configured_version),
    })
}

#[cfg(test)]
pub(crate) fn update_manifest_models(provider: &StoredProvider, body: &[u8]) {
    update_manifest_models_for_version(
        provider,
        &crate::codex_identity::configured_version(),
        body,
        Instant::now(),
    )
    .unwrap();
}

pub(crate) fn update_manifest_models_for_version(
    provider: &StoredProvider,
    version: &str,
    body: &[u8],
    request_started: Instant,
) -> Result<(Value, ResidentMemoryReservation), super::ProxyError> {
    let manifest = parse_manifest(body)?;
    let scope = manifest_model_scope(provider).map(|mut scope| {
        scope.client_version = version.to_owned();
        scope
    });
    manifest_model_cache()
        .write()
        .unwrap_or_else(|p| p.into_inner())
        .install(scope, manifest.models, request_started);
    Ok((manifest.document, manifest.memory))
}

/// One bounded singleflight slot per identity/version, independent of inference leases.
struct ManifestRefreshFlight {
    scope: ManifestModelScope,
    gate: Arc<tokio::sync::Mutex<()>>,
    last_attempt: std::sync::Mutex<Option<Instant>>,
    _memory: ResidentMemoryReservation,
}

pub(crate) struct ManifestRefreshGuard {
    flight: Arc<ManifestRefreshFlight>,
    _guard: tokio::sync::OwnedMutexGuard<()>,
}

impl ManifestRefreshGuard {
    pub(crate) fn client_version(&self) -> &str {
        &self.flight.scope.client_version
    }

    // A second click during the cooldown may reuse a successful refresh,
    // but must not report a previous cached result when the last fetch failed.
    pub(super) fn check_refresh_result(&self) -> Result<(), super::ProxyError> {
        let attempted = *self
            .flight
            .last_attempt
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let cache = manifest_model_cache()
            .read()
            .unwrap_or_else(|p| p.into_inner());
        if cache.entries.iter().any(|entry| {
            entry.scope == self.flight.scope
                && entry.expires_at > Instant::now()
                && attempted.is_some_and(|at| entry.request_started >= at)
        }) {
            Ok(())
        } else {
            Err(super::ProxyError::bad_gateway(
                "image_test_catalog_unavailable",
            ))
        }
    }

    pub(crate) fn should_refresh(&self, force: bool) -> bool {
        self.should_refresh_before(force, Duration::ZERO)
    }
    pub(super) fn should_refresh_before(&self, force: bool, margin: Duration) -> bool {
        let cache = manifest_model_cache()
            .read()
            .unwrap_or_else(|p| p.into_inner());
        if !force
            && cache.entries.iter().any(|entry| {
                entry.scope == self.flight.scope && entry.expires_at > Instant::now() + margin
            })
        {
            return false;
        }
        let mut attempted = self
            .flight
            .last_attempt
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let cooldown = if force {
            Duration::from_secs(2)
        } else {
            MANIFEST_RETRY_DELAY
        };
        if attempted.is_some_and(|at| at.elapsed() < cooldown) {
            return false;
        }
        *attempted = Some(Instant::now());
        true
    }
}

pub(super) fn manifest_remaining(provider: &StoredProvider) -> Option<Duration> {
    let scope = manifest_model_scope(provider)?;
    manifest_model_cache()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .iter()
        .find(|entry| entry.scope == scope)?
        .expires_at
        .checked_duration_since(Instant::now())
}

pub(super) fn try_manifest_refresh_guard(
    provider: &StoredProvider,
) -> Option<ManifestRefreshGuard> {
    let flight = manifest_flight(provider)?;
    let guard = flight.gate.clone().try_lock_owned().ok()?;
    Some(ManifestRefreshGuard {
        flight,
        _guard: guard,
    })
}

pub(crate) async fn manifest_refresh_guard(
    provider: &StoredProvider,
) -> Option<ManifestRefreshGuard> {
    let flight = manifest_flight(provider)?;
    let guard = Arc::clone(&flight.gate).lock_owned().await;
    Some(ManifestRefreshGuard {
        flight,
        _guard: guard,
    })
}

fn manifest_flight(provider: &StoredProvider) -> Option<Arc<ManifestRefreshFlight>> {
    static FLIGHTS: OnceLock<std::sync::Mutex<Vec<Arc<ManifestRefreshFlight>>>> = OnceLock::new();
    let scope = manifest_model_scope(provider)?;
    let flight = {
        let mut flights = FLIGHTS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(flight) = flights.iter().find(|flight| flight.scope == scope) {
            Arc::clone(flight)
        } else {
            if flights.len() >= 16 {
                let index = flights
                    .iter()
                    .position(|flight| Arc::strong_count(flight) == 1)?;
                flights.remove(index);
            }
            let memory = process_resident_memory().reserve(
                2048 + scope.account_id.len()
                    + scope.client_version.len()
                    + scope.workspace_id.as_ref().map_or(0, String::len),
            )?;
            let flight = Arc::new(ManifestRefreshFlight {
                scope,
                gate: Arc::new(tokio::sync::Mutex::new(())),
                last_attempt: std::sync::Mutex::new(None),
                _memory: memory,
            });
            flights.push(Arc::clone(&flight));
            flight
        }
    };
    Some(flight)
}

pub(crate) struct ParsedManifest {
    document: Value,
    pub(crate) models: Vec<ManifestModelCapability>,
    memory: ResidentMemoryReservation,
}

pub(crate) fn parse_manifest(body: &[u8]) -> Result<ParsedManifest, super::ProxyError> {
    let memory = process_resident_memory()
        .reserve(super::request_memory::json_parse_working_bytes(body))
        .ok_or_else(super::ProxyError::request_memory_exhausted)?;
    let invalid = || super::ProxyError::bad_gateway("Invalid native Codex model manifest");
    let document = serde_json::from_slice(body).map_err(|_| invalid())?;
    let models = manifest_rows(&document).ok_or_else(invalid)?;
    Ok(ParsedManifest {
        document,
        models,
        memory,
    })
}

#[cfg(test)]
fn parse_manifest_models(body: &[u8]) -> Option<Vec<ManifestModelCapability>> {
    Some(parse_manifest(body).ok()?.models)
}

pub(crate) fn modern_modes(version: &str) -> bool {
    semver::Version::parse(version.trim().trim_start_matches('v'))
        .is_ok_and(|v| v >= semver::Version::new(0, 177, 0))
}

fn persistent_budget(model: &Value) -> Option<u64> {
    model
        .pointer("/model_messages/persistent_instructions")?
        .as_str()
        .filter(|s| !s.trim().is_empty())?;
    model
        .pointer("/model_messages/persistent_turn_budget/budget_seconds")?
        .as_u64()
        .filter(|n| *n > 0)
}

fn special_mode(value: &str) -> bool {
    matches!(value, "persistent" | "ultra" | "disabled")
}

/// Project the client-facing copy only. The account/version cache has already
/// captured the upstream's capability evidence before this step.
pub(super) fn project_modes(manifest: &mut Value, server: &str, downstream: Option<&str>) -> bool {
    let modern = modern_modes(server) && downstream.is_none_or(modern_modes);
    let mut changed = false;
    for model in manifest
        .get_mut("models")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let persistent = modern && persistent_budget(model).is_some();
        let special_default = model["default_reasoning_level"]
            .as_str()
            .is_some_and(|s| special_mode(&s.to_ascii_lowercase()));
        let Some(levels) = model
            .get_mut("supported_reasoning_levels")
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        let len = levels.len();
        levels.retain(|level| {
            let effort = level["effort"].as_str().unwrap_or_default();
            !effort.eq_ignore_ascii_case("disabled")
                && (persistent || !effort.eq_ignore_ascii_case("persistent"))
        });
        changed |= levels.len() != len;
        if special_default {
            let default = levels
                .iter()
                .filter_map(|l| l["effort"].as_str())
                .find(|s| !special_mode(&s.to_ascii_lowercase()))
                .map(str::to_owned);
            if let Some(default) = default {
                model["default_reasoning_level"] = Value::String(default);
            } else if let Some(row) = model.as_object_mut() {
                row.remove("default_reasoning_level");
            }
            changed = true;
        }
    }
    changed
}

fn manifest_rows(value: &Value) -> Option<Vec<ManifestModelCapability>> {
    let models = value.get("models")?.as_array()?;
    if models.len() > 512 {
        return None;
    }
    let mut parsed = BTreeMap::new();
    for model in models {
        let id = model.get("slug")?.as_str()?;
        if !valid_capability_token(id, 128) || parsed.contains_key(&id.to_ascii_lowercase()) {
            return None;
        }
        let optional_text = |key| match model.get(key) {
            None | Some(Value::Null) => Some(None),
            Some(value) => Some(Some(value.as_str()?)),
        };
        let visibility = optional_text("visibility")?;
        let display_name = optional_text("display_name")?.map(|label| {
            label
                .chars()
                .filter(|ch| !ch.is_control())
                .take(160)
                .collect::<String>()
        });
        let input_modalities = parse_capability_values(model, "input_modalities", None)?;
        let listed = visibility.is_none_or(|v| v == "list")
            && input_modalities
                .as_ref()
                .is_none_or(|values| values.iter().any(|v| v == "text"));
        let limit = |key| match model.get(key) {
            None | Some(Value::Null) => Some(None),
            Some(value) => Some(Some(value.as_u64()?).filter(|n| *n > 0)),
        };
        let flag = |key| match model.get(key) {
            None | Some(Value::Null) => Some(None),
            Some(value) => Some(Some(value.as_bool()?)),
        };
        let persistent_budget_seconds = persistent_budget(model);
        let mut reasoning_efforts =
            parse_capability_values(model, "supported_reasoning_levels", Some("effort"))?;
        if let Some(levels) = &mut reasoning_efforts {
            levels.retain(|level| {
                level != "disabled"
                    && (level != "persistent" || persistent_budget_seconds.is_some())
            });
        }
        let capabilities = ResolvedCodexModelCapability {
            multi_agent_reasoning_effort: optional_text("multi_agent_reasoning_effort")?
                .filter(|s| valid_capability_token(s, 64))
                .map(str::to_ascii_lowercase),
            persistent_budget_seconds,
            reasoning_efforts,
            input_modalities,
            service_tiers: parse_capability_values(model, "service_tiers", Some("id"))?,
            use_responses_lite: flag("use_responses_lite")?,
            context_window: limit("context_window")?,
            max_context_window: limit("max_context_window")?,
            max_output_tokens: limit("max_output_tokens")?,
            default_reasoning_effort: optional_text("default_reasoning_level")?
                .filter(|s| valid_capability_token(s, 64) && !special_mode(&s.to_ascii_lowercase()))
                .map(str::to_ascii_lowercase),
            supports_search_tool: flag("supports_search_tool")?,
            supports_reasoning_effort_updates: flag("supports_reasoning_effort_updates")?,
        };
        parsed.insert(
            id.to_ascii_lowercase(),
            ManifestModelCapability {
                id: id.to_string(),
                display_name,
                listed,
                capabilities,
            },
        );
    }
    Some(parsed.into_values().collect())
}

fn parse_capability_values(
    model: &Value,
    field: &str,
    member: Option<&str>,
) -> Option<Option<Vec<String>>> {
    let Some(value) = model.get(field).filter(|v| !v.is_null()) else {
        return Some(None);
    };
    let values = value.as_array()?;
    if values.len() > 64 {
        return None;
    }
    let mut parsed = Vec::with_capacity(values.len());
    for value in values {
        let token = match member {
            Some(key) => value.get(key)?.as_str()?,
            None => value.as_str()?,
        };
        if !valid_capability_token(token, 64) {
            return None;
        }
        let token = token.to_ascii_lowercase();
        if !parsed.contains(&token) {
            parsed.push(token)
        }
    }
    Some(Some(parsed))
}

fn valid_capability_token(value: &str, max_len: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// The diagnostic picker and both stages of a chat image test must use
/// the same account, workspace and client version as inference.
pub(super) fn image_chat_models(provider: &StoredProvider) -> Option<Vec<String>> {
    let scope = manifest_model_scope(provider)?;
    let cache = manifest_model_cache()
        .read()
        .unwrap_or_else(|p| p.into_inner());
    let entry = cache
        .entries
        .iter()
        .rev()
        .find(|entry| entry.scope == scope && entry.expires_at > Instant::now())?;
    Some(
        entry
            .models
            .iter()
            .filter(|row| row.listed && !row.id.to_ascii_lowercase().starts_with("gpt-image-"))
            .map(|row| row.id.clone())
            .collect(),
    )
}

/// None means no fresh account manifest, including failed or expired fetches.
/// A fresh empty manifest is authoritative and returns Some(false).
pub(crate) fn manifest_contains_model(provider: &StoredProvider, model: &str) -> Option<bool> {
    let scope = manifest_model_scope(provider)?;
    manifest_model_cache()
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .contains_model(&scope, model)
}

pub(super) fn manifest_contains_model_for_version(
    provider: &StoredProvider,
    model: &str,
    version: &str,
) -> Option<bool> {
    let mut scope = manifest_model_scope(provider)?;
    scope.client_version = version.to_owned();
    let cache = manifest_model_cache()
        .read()
        .unwrap_or_else(|p| p.into_inner());
    cache.contains_model(&scope, model)
}

pub(crate) fn builtin_subscription_ids() -> impl Iterator<Item = &'static str> {
    BUILTIN_CODEX_MODELS
        .iter()
        .chain([&ASTRA_63])
        .map(|model| model.id)
}

fn builtin_capability(
    provider: &StoredProvider,
    model: &str,
) -> Option<&'static CodexModelCapability> {
    if model == ASTRA_63.id
        && provider.provider_type == crate::domain::providers::model::ProviderType::CodexOAuth
    {
        return Some(&ASTRA_63);
    }
    let model = normalize_model_id(model);
    BUILTIN_CODEX_MODELS.iter().find(|cap| model == cap.id)
}

pub(super) fn live_capability(
    provider: &StoredProvider,
    model: &str,
) -> Option<ResolvedCodexModelCapability> {
    let scope = manifest_model_scope(provider)?;
    manifest_model_cache()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .capability(Some(&scope), model)
        .map(|row| row.capabilities)
}

pub(crate) fn resolved_capability_for_model(
    provider: &StoredProvider,
    model: &str,
) -> Option<ResolvedCodexModelCapability> {
    let manifest = manifest_model_cache()
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .capability(manifest_model_scope(provider).as_ref(), model)
        .map(|row| row.capabilities);
    let builtin = builtin_capability(provider, model);
    let Some(builtin) = builtin else {
        return manifest;
    };
    let mut merged = manifest.unwrap_or_default();
    merged
        .reasoning_efforts
        .get_or_insert_with(|| strings(builtin.reasoning_efforts));
    merged
        .input_modalities
        .get_or_insert_with(|| strings(builtin.input_modalities));
    merged
        .service_tiers
        .get_or_insert_with(|| strings(builtin.service_tiers));
    merged
        .use_responses_lite
        .get_or_insert(builtin.use_responses_lite);
    merged.context_window = merged.context_window.or(builtin.context_window);
    merged.supports_reasoning_effort_updates = merged
        .supports_reasoning_effort_updates
        .or(builtin.supports_reasoning_effort_updates);
    Some(merged)
}

pub(crate) fn responses_lite_support(provider: &StoredProvider, model: &str) -> CapabilitySupport {
    match resolved_capability_for_model(provider, model)
        .and_then(|capability| capability.use_responses_lite)
    {
        Some(true) => CapabilitySupport::Supported,
        Some(false) => CapabilitySupport::Unsupported,
        None => CapabilitySupport::Unknown,
    }
}

pub(crate) fn service_tier_support(
    capability: Option<&ResolvedCodexModelCapability>,
    service_tier: &str,
) -> CapabilitySupport {
    let Some(service_tiers) = capability.and_then(|cap| cap.service_tiers.as_ref()) else {
        return CapabilitySupport::Unknown;
    };
    if service_tiers
        .iter()
        .any(|tier| tier.eq_ignore_ascii_case(service_tier))
    {
        CapabilitySupport::Supported
    } else {
        CapabilitySupport::Unsupported
    }
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

pub(super) fn resolve_effort(
    capability: Option<&ResolvedCodexModelCapability>,
    effort: &str,
) -> String {
    let effort = effort.trim().to_ascii_lowercase();
    if effort != "ultra" {
        return effort;
    }
    let Some(cap) = capability else {
        return "max".into();
    };
    let Some(levels) = &cap.reasoning_efforts else {
        return "max".into();
    };
    if let Some(preferred) = cap
        .multi_agent_reasoning_effort
        .as_ref()
        .filter(|level| !special_mode(level) && levels.contains(level))
    {
        return preferred.clone();
    }
    levels
        .iter()
        .find(|s| s.as_str() == "max")
        .or_else(|| levels.iter().rev().find(|s| !special_mode(s)))
        .cloned()
        .unwrap_or_else(|| "medium".into())
}

pub(super) fn supports_persistent(
    provider: &StoredProvider,
    cap: &ResolvedCodexModelCapability,
) -> bool {
    cap.persistent_budget_seconds.is_some()
        && cap
            .reasoning_efforts
            .as_ref()
            .is_some_and(|levels| levels.iter().any(|s| s == "persistent"))
        && manifest_model_scope(provider).is_some_and(|scope| modern_modes(&scope.client_version))
}

fn normalize_model_id(model: &str) -> String {
    model
        .trim()
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase()
        .replace('_', "-")
}

/// Applies the transport-specific structured-output subset observed for Codex.
/// String length constraints are accepted only by Astra on native Responses
/// Lite WebSocket. Tool schemas are normalized separately and never use this
/// exception.
pub(crate) fn normalize_structured_output_for_transport(
    body: &mut Value,
    final_model: Option<&str>,
    websocket: bool,
    responses_lite: bool,
) {
    let preserve_string_lengths = websocket
        && responses_lite
        && final_model.is_some_and(|model| normalize_model_id(model) == "gpt-6-astra");
    if preserve_string_lengths {
        return;
    }
    let Some(format) = body.pointer_mut("/text/format") else {
        return;
    };
    if let Some(schema) = format.get_mut("schema") {
        strip_structured_string_lengths(schema);
    }
    if let Some(schema) = format.pointer_mut("/json_schema/schema") {
        strip_structured_string_lengths(schema);
    }
}

fn strip_structured_string_lengths(schema: &mut Value) {
    if let Some(object) = schema.as_object_mut() {
        object.remove("minLength");
        object.remove("maxLength");
        super::tool_schema::visit_subschemas(object, strip_structured_string_lengths);
    }
}

pub(crate) fn shell_disabled(raw: &Value) -> bool {
    raw["shell_type"] == "disabled" || raw["shellType"] == "disabled"
}

pub(crate) fn descriptor_tools(raw: &Value) -> Option<bool> {
    ["/capabilities/tools", "/supports_tools", "/supportsTools"]
        .into_iter()
        .filter_map(|key| raw.pointer(key)?.as_bool())
        .chain(
            raw["supported_parameters"]
                .as_array()
                .map(|parameters| parameters.iter().any(|name| name == "tools")),
        )
        .reduce(|a, b| a && b)
}

pub(crate) fn projected_manifest_response(
    body: Vec<u8>,
    policy: Option<&crate::domain::providers::request_filter::RequestModelFilter>,
    headers: &axum::http::HeaderMap,
) -> Result<axum::response::Response, super::ProxyError> {
    negotiated_manifest_response(body, policy, headers, None)
}

/// Only synthetic CLI menus opt into encoding negotiation. A weak validator
/// identifies the same catalog across gzip and identity representations.
pub(crate) fn negotiated_manifest_response(
    body: Vec<u8>,
    policy: Option<&crate::domain::providers::request_filter::RequestModelFilter>,
    headers: &axum::http::HeaderMap,
    gzip: Option<bool>,
) -> Result<axum::response::Response, super::ProxyError> {
    use axum::{
        body::Body,
        http::{header, StatusCode},
        response::Response,
    };
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    if let Some(filter) = policy {
        digest.update(serde_json::to_vec(filter).map_err(super::ProxyError::bad_gateway)?);
        digest.update([0]);
    }
    digest.update(&body);
    let etag = format!(r#""ts-{}""#, hex::encode(digest.finalize()));
    let unchanged = headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .any(|candidate| {
            candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == etag
        });
    let mut response = Response::builder()
        .header(header::CACHE_CONTROL, "private, no-cache")
        .header(header::CONTENT_TYPE, "application/json");
    if gzip.is_some() {
        response = response
            .header(header::VARY, "Accept-Encoding")
            .header(header::ETAG, format!("W/{etag}"));
    } else {
        response = response.header(header::ETAG, etag);
    }
    if unchanged {
        return response
            .status(StatusCode::NOT_MODIFIED)
            .body(Body::empty())
            .map_err(super::ProxyError::bad_gateway);
    }
    let body = if gzip == Some(true) {
        use std::io::Write;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder
            .write_all(&body)
            .map_err(super::ProxyError::bad_gateway)?;
        response = response.header(header::CONTENT_ENCODING, "gzip");
        encoder.finish().map_err(super::ProxyError::bad_gateway)?
    } else {
        body
    };
    response
        .body(Body::from(body))
        .map_err(super::ProxyError::bad_gateway)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::providers::model::{
        AppKind, AuthBinding, Provider, ProviderMeta, ProviderType,
    };
    use crate::domain::providers::store::ProviderResourceMetadata;
    use serde_json::json;
    use std::collections::BTreeMap;

    fn manifest_provider(account_id: &str, auth_identity_generation: u64) -> StoredProvider {
        StoredProvider {
            app: AppKind::Codex,
            provider: Provider {
                id: format!("provider-{account_id}-{auth_identity_generation}"),
                name: "Codex OAuth".to_string(),
                settings_config: json!({}),
                category: None,
                meta: Some(ProviderMeta {
                    provider_type: Some("codex_oauth".to_string()),
                    auth_binding: Some(AuthBinding {
                        source: Some("account".to_string()),
                        auth_provider: Some("codex_oauth".to_string()),
                        account_id: Some(account_id.to_string()),
                        auth_identity_generation: Some(auth_identity_generation),
                    }),
                    ..ProviderMeta::default()
                }),
                extra: BTreeMap::new(),
            },
            provider_type: ProviderType::CodexOAuth,
            provider_type_id: ProviderType::CodexOAuth.as_str().to_string(),
            resource: ProviderResourceMetadata::default(),
        }
    }

    #[test]
    fn preserves_wire_reasoning_effort_except_for_ultra() {
        assert_eq!(resolve_effort(None, "ultra"), "max");
        assert_eq!(resolve_effort(None, " ULTRA "), "max");
        assert_eq!(resolve_effort(None, "max"), "max");
        assert_eq!(resolve_effort(None, "xhigh"), "xhigh");
        assert_eq!(BUILTIN_CODEX_MODELS[0].input_modalities, ["text", "image"]);
        assert_eq!(BUILTIN_CODEX_MODELS[0].id, "gpt-6.2-sol");
        assert!(BUILTIN_CODEX_MODELS[0].reasoning_efforts.contains(&"max"));
        assert!(BUILTIN_CODEX_MODELS[0].use_responses_lite);
    }

    #[test]
    fn manifest_cache_expires_and_isolates_client_versions() {
        let provider = manifest_provider("cache-version-test", 1);
        let scope = manifest_model_scope(&provider).unwrap();
        let mut cache = ManifestModelCache::default();
        assert_eq!(cache.contains_model(&scope, "model-a"), None);
        cache.replace(Some(scope.clone()), Vec::new());
        assert_eq!(cache.contains_model(&scope, "model-a"), Some(false));
        cache.replace(Some(scope.clone()), vec![manifest_model("model-a")]);
        assert_eq!(cache.contains_model(&scope, "model-a"), Some(true));
        assert_eq!(cache.contains_model(&scope, "model-b"), Some(false));
        assert!(cache.capability(Some(&scope), "model-a").is_some());
        let mut newer = scope.clone();
        newer.client_version = "99.0.0".into();
        assert_eq!(cache.contains_model(&newer, "model-a"), None);
        assert!(cache.model_ids(Some(&newer)).is_empty());
        assert!(cache.capability(Some(&newer), "model-a").is_none());
        cache.entries[0].expires_at = Instant::now() - Duration::from_secs(1);
        assert_eq!(cache.contains_model(&scope, "model-a"), None);
        assert!(cache.model_ids(Some(&scope)).is_empty());
        assert!(cache.capability(Some(&scope), "model-a").is_none());
        cache.replace(Some(scope.clone()), vec![manifest_model("model-b")]);
        assert_eq!(cache.model_ids(Some(&scope)), ["model-b"]);
    }

    #[tokio::test]
    async fn manifest_refresh_singleflight_serializes_and_backs_off_failures() {
        use futures_util::FutureExt;
        let provider = manifest_provider("refresh-singleflight-test", 1);
        let guard = manifest_refresh_guard(&provider).await.unwrap();
        assert_eq!(
            guard.client_version(),
            crate::codex_identity::configured_version()
        );
        assert!(guard.should_refresh(false));
        let mut waiter = Box::pin(manifest_refresh_guard(&provider));
        assert!(waiter.as_mut().now_or_never().is_none());
        drop(guard);
        let guard = waiter.await.unwrap();
        assert!(
            !guard.should_refresh(false),
            "failed refreshes must not stampede"
        );
        *guard.flight.last_attempt.lock().unwrap() = Some(Instant::now() - MANIFEST_RETRY_DELAY);
        assert!(
            guard.should_refresh(false),
            "backoff is bounded even without a cache entry"
        );
        assert!(!guard.should_refresh(true));
        assert!(guard.check_refresh_result().is_err());
        update_manifest_models(&provider, br#"{"models":[{"slug":"chat"}]}"#);
        guard.check_refresh_result().unwrap();
        *guard.flight.last_attempt.lock().unwrap() = Some(Instant::now() - Duration::from_secs(3));
        assert!(!guard.should_refresh(false));
        assert!(guard.should_refresh(true));
        assert!(guard.check_refresh_result().is_err());
    }

    #[test]
    fn codex63_manifest_ignores_late_results_and_isolates_incarnations_and_workspaces() {
        let mut provider = manifest_provider("astra-isolation", 1);
        let meta = provider.provider.meta.as_mut().unwrap();
        let identity = |account_incarnation, workspace_id| {
            crate::domain::providers::model::CodexCatalogIdentity {
                account_incarnation,
                workspace_id,
                client_version: "0.177.1".into(),
            }
        };
        meta.codex_catalog_identity = Some(identity(11, Some("workspace-a".into())));
        let scope = manifest_model_scope(&provider).unwrap();
        let start = Instant::now();
        let mut cache = ManifestModelCache::default();
        cache.install(
            Some(scope.clone()),
            vec![manifest_model("gpt-6.3-astra")],
            start,
        );
        cache.install(
            Some(scope.clone()),
            Vec::new(),
            start - Duration::from_secs(1),
        );
        assert_eq!(cache.contains_model(&scope, "gpt-6.3-astra"), Some(true));
        for id in [
            "gpt_6.3_astra",
            "GPT-6.3-ASTRA",
            "Astra",
            "provider/gpt-6.3-astra",
            "gpt-5.5",
        ] {
            assert_eq!(cache.contains_model(&scope, id), Some(false));
            assert!(cache.capability(Some(&scope), id).is_none());
        }
        for (incarnation, workspace) in [
            (12, Some("workspace-a".into())),
            (11, Some("workspace-b".into())),
        ] {
            provider
                .provider
                .meta
                .as_mut()
                .unwrap()
                .codex_catalog_identity = Some(identity(incarnation, workspace));
            assert_eq!(
                cache.contains_model(&manifest_model_scope(&provider).unwrap(), "gpt-6.3-astra"),
                None
            );
        }
    }

    #[test]
    fn codex63_persistent_requires_an_explicit_account_capability() {
        let provider = manifest_provider("astra63-persistent", 1);
        let model = "gpt-6.3-astra";
        let original = json!({"model":model,"input":[{"type":"configuration_update","reasoning":{"effort":"persistent"}}]});
        let apply = |body: &mut Value| {
            let intent = crate::proxy::codex_request_policy::extract_intent(body);
            crate::proxy::codex_request_policy::apply(body, &provider, Some(model), false, &intent)
        };
        assert!(apply(&mut original.clone()).is_err());
        update_manifest_models(&provider,br#"{"models":[{"slug":"gpt-6.3-astra","model_messages":{"persistent_instructions":"test","persistent_turn_budget":{"budget_seconds":600}},"supported_reasoning_levels":[{"effort":"persistent"}],"supports_reasoning_effort_updates":true}]}"#);
        let mut body = original.clone();
        let policy = apply(&mut body).unwrap();
        assert_eq!(body["input"][0]["reasoning"]["effort"], "disabled");
        assert_eq!(
            policy.requested_reasoning_effort.as_deref(),
            Some("persistent")
        );
        assert_eq!(
            policy.effective_reasoning_effort.as_deref(),
            Some("disabled")
        );
        for history in [
            json!([]),
            json!([{"role":"user","content":"full history"}]),
            json!([{"type":"function_call","call_id":"a","name":"f","arguments":"{}"},{"type":"function_call_output","call_id":"a","output":"ok"}]),
        ] {
            let mut turn = json!({"model":model,"previous_response_id":"resp_previous","reasoning":{"effort":"persistent"},"input":history,
                "max_output_tokens":2048,"metadata":{"budget_seconds":"73"}});
            apply(&mut turn).unwrap();
            let once = turn.clone();
            apply(&mut turn).unwrap();
            assert_eq!(turn, once);
            assert_eq!(turn["input"], history);
            assert_eq!(turn["max_output_tokens"], 2048);
            assert_eq!(turn["metadata"]["budget_seconds"], "73");
        }
        let mut baseline = json!({"input":"x","reasoning":{"effort":"disabled"}});
        assert_eq!(
            apply(&mut baseline)
                .unwrap()
                .effective_reasoning_effort
                .as_deref(),
            Some("disabled")
        );
        assert!(apply(&mut json!({"messages":[],"reasoning":{"effort":"disabled"}})).is_err());
        assert!(update_manifest_models_for_version(
            &provider,
            &crate::codex_identity::configured_version(),
            br#"{"models":[{"slug":"gpt-6.3-astra","supported_reasoning_levels":[{}]}]}"#,
            Instant::now()
        )
        .is_err());
        assert!(apply(&mut body).is_ok());
    }

    #[test]
    fn codex_modes_project_by_version_and_resolve_ultra() {
        let mut raw = json!({"models":[{"slug":"m","multi_agent_reasoning_effort":"xhigh",
            "supported_reasoning_levels":[{"effort":"xhigh"},{"effort":"max"},{"effort":"persistent"},{"effort":"ultra"}],
            "default_reasoning_level":"persistent",
            "model_messages":{"persistent_instructions":"p","persistent_turn_budget":{"budget_seconds":60}}}]});
        let cap = manifest_rows(&raw).unwrap().remove(0).capabilities;
        assert_eq!(resolve_effort(Some(&cap), "ultra"), "xhigh");
        assert!(project_modes(&mut raw, "0.177.1", Some("0.176.0")));
        assert_eq!(
            raw["models"][0]["supported_reasoning_levels"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(raw["models"][0]["default_reasoning_level"], "xhigh");
        assert!(!project_modes(&mut raw, "0.177.1", Some("0.176.0")));
    }

    #[test]
    fn manifest_parser_rejects_duplicates_and_bounds_model_count() {
        assert!(parse_manifest_models(
            br#"{"models":[{"slug":"duplicate"},{"slug":"duplicate"}]}"#
        )
        .is_none());
        let models = (0..513)
            .map(|i| json!({"slug": format!("model-{i}")}))
            .collect::<Vec<_>>();
        assert!(
            parse_manifest_models(&serde_json::to_vec(&json!({"models": models})).unwrap())
                .is_none()
        );
        let parsed = parse_manifest_models(br#"{"models":[{"slug":"gpt-6.2-sol","supports_reasoning_effort_updates":true,"context_window":500000}]}"#).unwrap();
        assert_eq!(
            parsed[0].capabilities.supports_reasoning_effort_updates,
            Some(true)
        );
        assert_eq!(parsed[0].capabilities.context_window, Some(500_000));
    }

    #[test]
    fn astra_lite_websocket_preserves_structured_string_lengths_only() {
        let template = json!({
            "text": {"format": {"type": "json_schema", "schema": {
                "type": "object",
                "properties": {"name": {"type": "string", "minLength": 2, "maxLength": 8}}
            }}},
            "tools": [{"type": "function", "parameters": {
                "type": "object", "properties": {"query": {"type": "string", "minLength": 1}}
            }}]
        });

        let mut astra_ws_lite = template.clone();
        normalize_structured_output_for_transport(
            &mut astra_ws_lite,
            Some("gpt-6-astra"),
            true,
            true,
        );
        assert_eq!(
            astra_ws_lite.pointer("/text/format/schema/properties/name/minLength"),
            Some(&json!(2))
        );

        for (model, websocket, lite) in [
            ("gpt-6.3-astra", true, true),
            ("gpt-6-astra", false, true),
            ("gpt-6-astra", true, false),
            ("gpt-5.6-luna", true, true),
        ] {
            let mut body = template.clone();
            normalize_structured_output_for_transport(&mut body, Some(model), websocket, lite);
            assert!(body
                .pointer("/text/format/schema/properties/name/minLength")
                .is_none());
            assert!(body
                .pointer("/text/format/schema/properties/name/maxLength")
                .is_none());
            assert_eq!(
                body.pointer("/tools/0/parameters/properties/query/minLength"),
                Some(&json!(1))
            );
        }
    }

    #[test]
    fn sol_62_modalities_follow_the_bound_manifest_until_expiry() {
        let provider = manifest_provider("sol-62-modality-scope", 1);
        let scope = manifest_model_scope(&provider).unwrap();
        update_manifest_models(
            &provider,
            br#"{"models":[{"slug":"gpt-6.2-sol","input_modalities":["text","image","audio"]}]}"#,
        );
        assert!(resolved_capability_for_model(&provider, "gpt-6.2-sol")
            .unwrap()
            .input_modalities
            .unwrap()
            .iter()
            .any(|m| m == "audio"));
        {
            let mut cache = manifest_model_cache()
                .write()
                .unwrap_or_else(|p| p.into_inner());
            cache
                .entries
                .iter_mut()
                .find(|entry| entry.scope == scope)
                .unwrap()
                .expires_at = Instant::now() - Duration::from_secs(1);
        }
        assert_eq!(
            resolved_capability_for_model(&provider, "gpt-6.2-sol")
                .unwrap()
                .input_modalities,
            Some(strings(TEXT_IMAGE))
        );
    }

    #[test]
    fn astra_builtin_is_overridden_field_by_field_by_manifest() {
        let provider = manifest_provider("astra-manifest-account", 1);
        update_manifest_models(
            &provider,
            br#"{"models":[{"slug":"gpt-6-astra","use_responses_lite":false,"service_tiers":[],"supported_reasoning_levels":[{"effort":"high"}]}]}"#,
        );
        let capability = resolved_capability_for_model(&provider, "gpt-6-astra").unwrap();
        assert_eq!(capability.reasoning_efforts, Some(vec!["high".to_string()]));
        assert_eq!(capability.service_tiers, Some(Vec::new()));
        assert_eq!(capability.use_responses_lite, Some(false));
        assert_eq!(capability.input_modalities, Some(strings(TEXT_IMAGE)));
    }

    #[test]
    fn manifest_rows_are_sorted_and_a_malformed_row_invalidates_the_snapshot() {
        let models =
            parse_manifest_models(br#"{"models":[{"slug":"gpt-5.6-sol"},{"slug":"gpt-5.5"}]}"#)
                .unwrap();
        assert_eq!(
            models
                .iter()
                .map(|model| model.id.clone())
                .collect::<Vec<_>>(),
            vec!["gpt-5.5".to_string(), "gpt-5.6-sol".to_string()]
        );
        for row in [
            json!({"slug":" bad "}),
            json!({"slug":"bad/model"}),
            json!({"id":"ignored"}),
            json!({}),
        ] {
            assert!(parse_manifest_models(
                &serde_json::to_vec(&json!({"models":[{"slug":"valid"},row]})).unwrap()
            )
            .is_none());
        }
        assert!(parse_manifest_models(b"not-json").is_none());
        assert!(parse_manifest_models(br#"{"models":null}"#).is_none());
    }

    #[test]
    fn manifest_preserves_explicit_empty_and_missing_capabilities() {
        let models = parse_manifest_models(
            br#"{"models":[{"slug":"known-empty","service_tiers":[],"supported_reasoning_levels":[{"effort":"HIGH"}],"context_window":400000,"supports_search_tool":true},{"slug":"unknown-fields"}]}"#,
        )
        .unwrap();
        assert_eq!(models[0].id, "known-empty");
        assert_eq!(models[0].capabilities.service_tiers, Some(Vec::new()));
        assert_eq!(
            models[0].capabilities.reasoning_efforts,
            Some(vec!["high".to_string()])
        );
        assert_eq!(models[0].capabilities.context_window, Some(400000));
        assert_eq!(models[0].capabilities.supports_search_tool, Some(true));
        assert_eq!(models[1].id, "unknown-fields");
        assert_eq!(models[1].capabilities.service_tiers, None);
        assert_eq!(models[1].capabilities.reasoning_efforts, None);
        assert_eq!(models[1].capabilities.context_window, None);
        assert_eq!(models[1].capabilities.supports_search_tool, None);
    }

    #[test]
    fn responses_lite_support_is_tri_state_and_manifest_overrides_builtin() {
        let provider = manifest_provider("responses-lite-capability", 1);
        update_manifest_models(
            &provider,
            br#"{"models":[{"slug":"gpt-5.6-sol","use_responses_lite":false},{"slug":"manifest-lite","use_responses_lite":true},{"slug":"manifest-unknown"}]}"#,
        );
        assert_eq!(
            responses_lite_support(&provider, "gpt-5.6-sol"),
            CapabilitySupport::Unsupported
        );
        assert_eq!(
            responses_lite_support(&provider, "manifest-lite"),
            CapabilitySupport::Supported
        );
        assert_eq!(
            responses_lite_support(&provider, "manifest-unknown"),
            CapabilitySupport::Unknown
        );
        assert_eq!(
            responses_lite_support(&provider, "future-model"),
            CapabilitySupport::Unknown
        );
    }

    #[test]
    fn manifest_service_tier_support_is_tri_state() {
        let provider = manifest_provider("service-tier-capability", 1);
        update_manifest_models(
            &provider,
            br#"{"models":[{"slug":"manifest-supported","service_tiers":[{"id":"priority"}]},{"slug":"manifest-unsupported","service_tiers":[]},{"slug":"manifest-unknown"}]}"#,
        );

        use crate::domain::providers::model::CodexServiceTier;
        use crate::proxy::codex_request_policy::{apply, extract_intent};
        for (tier, model, allowed) in [
            ("priority", "manifest-supported", true),
            ("ultrafast", "manifest-supported", false),
            ("priority", "manifest-unknown", false),
            ("priority", "gpt-6.2-sol", false),
            ("bogus", "manifest-supported", false),
        ] {
            let mut body = json!({"service_tier":tier});
            let intent = extract_intent(&body);
            let result = apply(
                &mut body,
                &provider,
                Some(model),
                CodexServiceTier::Passthrough,
                &intent,
            );
            assert_eq!(result.is_ok(), allowed);
            if allowed {
                assert_eq!(body["service_tier"], tier);
                assert_eq!(
                    result.unwrap().effective_service_tier.as_deref(),
                    Some(tier)
                );
            }
        }

        assert_eq!(
            service_tier_support(
                resolved_capability_for_model(&provider, "manifest-supported").as_ref(),
                "priority"
            ),
            CapabilitySupport::Supported
        );
        assert_eq!(
            service_tier_support(
                resolved_capability_for_model(&provider, "manifest-unsupported").as_ref(),
                "priority"
            ),
            CapabilitySupport::Unsupported
        );
        assert_eq!(
            service_tier_support(
                resolved_capability_for_model(&provider, "manifest-unknown").as_ref(),
                "priority"
            ),
            CapabilitySupport::Unknown
        );
    }

    #[test]
    fn manifest_cache_isolated_by_account_identity_generation() {
        let first = manifest_provider("account-a", 1);
        let same_identity = manifest_provider("account-a", 1);
        let reauthorized = manifest_provider("account-a", 2);
        let switched = manifest_provider("account-b", 1);
        let mut cache = ManifestModelCache::default();

        cache.replace(
            manifest_model_scope(&first),
            vec![manifest_model("account-a-model")],
        );

        assert_eq!(
            cache.model_ids(manifest_model_scope(&same_identity).as_ref()),
            ["account-a-model"]
        );
        assert!(cache
            .model_ids(manifest_model_scope(&reauthorized).as_ref())
            .is_empty());
        assert!(cache
            .model_ids(manifest_model_scope(&switched).as_ref())
            .is_empty());

        cache.replace(
            manifest_model_scope(&switched),
            vec![manifest_model("account-b-model")],
        );
        assert_eq!(
            cache.model_ids(manifest_model_scope(&first).as_ref()),
            ["account-a-model"]
        );
        assert_eq!(
            cache.model_ids(manifest_model_scope(&switched).as_ref()),
            ["account-b-model"]
        );
    }

    #[test]
    fn manifest_cache_is_bounded_without_stale_scope_overwrite() {
        let mut cache = ManifestModelCache::default();
        for generation in 1..=MANIFEST_CACHE_SCOPE_LIMIT as u64 + 1 {
            let provider = manifest_provider("account-a", generation);
            cache.replace(
                manifest_model_scope(&provider),
                vec![manifest_model(&format!("model-{generation}"))],
            );
        }

        assert!(cache
            .model_ids(manifest_model_scope(&manifest_provider("account-a", 1)).as_ref())
            .is_empty());
        assert_eq!(
            cache.model_ids(
                manifest_model_scope(&manifest_provider(
                    "account-a",
                    MANIFEST_CACHE_SCOPE_LIMIT as u64 + 1,
                ))
                .as_ref(),
            ),
            [format!("model-{}", MANIFEST_CACHE_SCOPE_LIMIT + 1)]
        );
    }

    #[test]
    fn invalid_manifest_keeps_last_valid_snapshot() {
        let provider = manifest_provider("last-known-good-account", 1);
        let mut cache = ManifestModelCache::default();
        cache.update_from_body(
            manifest_model_scope(&provider),
            br#"{"models":[{"slug":"gpt-last-known-good"}]}"#,
        );

        assert_eq!(
            cache.update_from_body(manifest_model_scope(&provider), b"not-json"),
            1
        );
        assert_eq!(
            cache.model_ids(manifest_model_scope(&provider).as_ref()),
            ["gpt-last-known-good"]
        );
    }

    #[test]
    fn codex_r4_manifest_owners_release_on_replacement_eviction_and_drop() {
        let parent = ResidentMemoryBudget::new(None);
        let mut cache = ManifestModelCache::with_parent(parent.clone());
        let scope = manifest_model_scope(&manifest_provider("owner-account", 1));
        let mut model = manifest_model("large-capability");
        model.capabilities.reasoning_efforts = Some(vec!["effort".repeat(1000)]);
        assert_eq!(cache.replace(scope.clone(), vec![model]), 1);
        let large = parent.snapshot().used_bytes;
        assert!(large > 6_000);
        assert_eq!(
            cache.replace(scope.clone(), vec![manifest_model("small")]),
            1
        );
        assert!(parent.snapshot().used_bytes < large);
        for generation in 2..=8 {
            cache.replace(
                manifest_model_scope(&manifest_provider("owner-account", generation)),
                vec![manifest_model("other")],
            );
        }
        assert!(cache.model_ids(scope.as_ref()).is_empty());
        assert_eq!(cache.entries.len(), MANIFEST_CACHE_SCOPE_LIMIT);
        drop(cache);
        assert_eq!(parent.snapshot().used_bytes, 0);
        assert_eq!(parent.snapshot().active_reservations, 0);
    }

    #[test]
    fn codex_r4_manifest_capacity_denial_keeps_last_good_identity_snapshot() {
        let parent = ResidentMemoryBudget::new(None);
        let mut cache = ManifestModelCache::with_parent(parent.clone());
        let scope = manifest_model_scope(&manifest_provider("capacity-account", 1));
        cache.replace(scope.clone(), vec![manifest_model("known-good")]);
        let used = parent.snapshot().used_bytes;
        parent.configure_limit(Some(used));
        assert_eq!(
            cache.replace(scope.clone(), vec![manifest_model("rejected")]),
            1
        );
        assert_eq!(cache.model_ids(scope.as_ref()), ["known-good"]);
        assert_eq!(parent.snapshot().used_bytes, used);
        assert!(parent.snapshot().rejections > 0);
        drop(cache);
        assert_eq!(parent.snapshot().used_bytes, 0);
    }

    fn manifest_model(id: &str) -> ManifestModelCapability {
        ManifestModelCapability {
            id: id.to_string(),
            display_name: None,
            listed: true,
            capabilities: Default::default(),
        }
    }
}
