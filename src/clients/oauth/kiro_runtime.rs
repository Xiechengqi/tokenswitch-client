use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::domain::accounts::store::Account;
use crate::infra::resident_flights::ResidentFlights;
use crate::infra::resident_memory::{ResidentMemoryBudget, ResidentMemoryReservation};
use crate::infra::time::now_ms;

mod resident;

pub const FALLBACK_IDE_VERSION: &str = crate::domain::providers::kiro::DEFAULT_IDE_VERSION;
#[cfg(not(test))]
const IDE_METADATA_URL: &str =
    "https://prod.download.desktop.kiro.dev/stable/metadata-linux-x64-stable.json";
const MODEL_CACHE_TTL_MS: i64 = 5 * 60 * 1000;
const STALE_MODEL_CACHE_TTL_MS: i64 = 24 * 60 * 60 * 1000;
const MAX_MODEL_CATALOG_BYTES: usize = 2 * 1024 * 1024;
const MAX_MODEL_CATALOG_PAGES: usize = 32;

#[derive(Debug, Clone)]
pub struct KiroModelCatalog {
    pub descriptors: Vec<KiroModelDescriptor>,
    pub source: &'static str,
    pub stale: bool,
    pub fetched_at_ms: Option<i64>,
    pub(crate) retry_after_ms: Option<i64>,
    pub(crate) failure_status: Option<reqwest::StatusCode>,
}

#[derive(Debug, Clone)]
struct CachedModels {
    descriptors: Arc<Vec<KiroModelDescriptor>>,
    fetched_at_ms: i64,
    _memory: ResidentMemoryReservation,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq, PartialOrd, Ord)]
struct ModelCacheKey {
    app: String,
    provider_id: String,
    provider_revision: u64,
    runtime_fingerprint: String,
    account_id: String,
    account_incarnation: u64,
    auth_identity_generation: u64,
    token_refresh_generation: u64,
    request_identity_fingerprint: [u8; 32],
    profile_scope: String,
    runtime_region: String,
}

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub struct KiroModelCatalogScope {
    app: String,
    provider_id: String,
    provider_revision: u64,
    runtime_fingerprint: String,
    account_incarnation: u64,
}

impl KiroModelCatalogScope {
    pub fn derive(
        app: &str,
        provider_id: &str,
        provider_revision: u64,
        runtime_fingerprint: &str,
        account_incarnation: u64,
    ) -> Self {
        Self {
            app: app.trim().to_string(),
            provider_id: provider_id.trim().to_string(),
            provider_revision,
            runtime_fingerprint: runtime_fingerprint.trim().to_string(),
            account_incarnation,
        }
    }

    #[cfg(test)]
    fn fixture() -> Self {
        Self::derive(
            "claude",
            "kiro-fixture-provider",
            1,
            "kiro-fixture-runtime",
            0,
        )
    }
}

#[derive(Debug)]
struct RuntimeCache {
    ide_version: Option<(String, i64, ResidentMemoryReservation)>,
    models: BTreeMap<ModelCacheKey, CachedModels>,
    parent: ResidentMemoryBudget,
}

static CACHE: LazyLock<Mutex<RuntimeCache>> = LazyLock::new(|| Mutex::new(RuntimeCache::default()));
static CATALOG_FLIGHTS: LazyLock<ResidentFlights<ModelCacheKey>> = LazyLock::new(|| {
    ResidentFlights::new(
        crate::infra::resident_memory::process_resident_memory(),
        resident::MAX_CACHED_CATALOGS,
    )
});

pub(crate) fn request_identity_fingerprint(account: &Account, access_token: &str) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(b"tokenswitch-client:kiro-model-catalog-request-identity:v1\0");
    let machine_id = account_string(account, &["/machineId", "/machine_id"])
        .unwrap_or_else(|| account.id.clone());
    let auth_kind = super::kiro::account_auth_kind(account);
    let token_type = kiro_token_type(account).unwrap_or("");
    for component in [access_token, machine_id.as_str(), auth_kind, token_type] {
        digest.update((component.len() as u64).to_be_bytes());
        digest.update(component.as_bytes());
    }
    digest.finalize().into()
}

#[cfg(not(test))]
#[derive(Deserialize)]
struct IdeMetadata {
    #[serde(rename = "currentRelease")]
    current_release: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AvailableModelsResponse {
    #[serde(alias = "availableModels")]
    models: Vec<AvailableModel>,
    #[serde(default)]
    next_token: Option<String>,
    #[serde(default)]
    default_model: Option<AvailableDefault>,
    // Keep the typed nextToken above. Other continuation dialects are not
    // valid here, even alongside a usable first page.
    #[serde(flatten)]
    envelope: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AvailableDefault {
    model_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AvailableModel {
    #[serde(default)]
    rate_multiplier: serde_json::Value,
    #[serde(default)]
    rate_unit: serde_json::Value,
    #[serde(default)]
    additional_model_request_fields_schema: serde_json::Value,
    model_id: String,
    #[serde(default, alias = "name")]
    model_name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    token_limits: Option<AvailableModelTokenLimits>,
    #[serde(
        default,
        alias = "inputModalities",
        deserialize_with = "declared_input_types"
    )]
    supported_input_types: Option<Vec<String>>,
}

fn declared_input_types<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<String>>, D::Error> {
    let types = Vec::<String>::deserialize(deserializer)?;
    if types
        .iter()
        .any(|s| s.trim().is_empty() || s.chars().any(char::is_control))
    {
        return Err(serde::de::Error::custom("invalid Kiro input type"));
    }
    Ok(Some(types))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AvailableModelTokenLimits {
    #[serde(default)]
    max_input_tokens: Option<i64>,
    #[serde(default)]
    max_output_tokens: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KiroModelDescriptor {
    #[serde(flatten)]
    pub capabilities: crate::domain::providers::kiro::ModelCapabilities,
    pub model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_input_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supported_input_types: Option<Vec<String>>,
}

impl KiroModelCatalog {
    pub fn model_ids(&self) -> impl Iterator<Item = &str> {
        self.descriptors
            .iter()
            .map(|descriptor| descriptor.model_id.as_str())
    }

    pub fn is_unauthorized(&self) -> bool {
        self.failure_status == Some(reqwest::StatusCode::UNAUTHORIZED)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelDiscoveryFailureKind {
    Transient,
    Unavailable,
}

#[derive(Debug)]
pub(crate) struct ModelDiscoveryFailure {
    kind: ModelDiscoveryFailureKind,
    pub(crate) message: String,
    pub(crate) status: Option<reqwest::StatusCode>,
    pub(crate) retry_after_ms: Option<i64>,
    pub(crate) later_page_failure: bool,
    retired_version: bool,
    profile_arn_compatibility_error: bool,
}

impl ModelDiscoveryFailure {
    fn transient(message: impl Into<String>) -> Self {
        Self {
            kind: ModelDiscoveryFailureKind::Transient,
            message: message.into(),
            status: None,
            retry_after_ms: None,
            later_page_failure: false,
            retired_version: false,
            profile_arn_compatibility_error: false,
        }
    }

    fn unavailable(message: impl Into<String>) -> Self {
        Self {
            kind: ModelDiscoveryFailureKind::Unavailable,
            message: message.into(),
            status: None,
            retry_after_ms: None,
            later_page_failure: false,
            retired_version: false,
            profile_arn_compatibility_error: false,
        }
    }

    fn transient_with_status(message: impl Into<String>, status: reqwest::StatusCode) -> Self {
        Self {
            kind: ModelDiscoveryFailureKind::Transient,
            message: message.into(),
            status: Some(status),
            retry_after_ms: None,
            later_page_failure: false,
            retired_version: false,
            profile_arn_compatibility_error: false,
        }
    }

    fn unavailable_with_status(message: impl Into<String>, status: reqwest::StatusCode) -> Self {
        Self {
            kind: ModelDiscoveryFailureKind::Unavailable,
            message: message.into(),
            status: Some(status),
            retry_after_ms: None,
            later_page_failure: false,
            retired_version: false,
            profile_arn_compatibility_error: false,
        }
    }

    fn with_profile_arn_compatibility_error(mut self, eligible: bool) -> Self {
        self.profile_arn_compatibility_error = eligible;
        self
    }
}

impl std::fmt::Display for ModelDiscoveryFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

pub async fn effective_ide_version(http: &reqwest::Client) -> String {
    #[cfg(test)]
    let _ = http;
    let now = now_ms().min(i64::MAX as u128) as i64;
    if let Some(version) = CACHE
        .lock()
        .await
        .ide_version
        .as_ref()
        .filter(|(_, fetched, _)| now.saturating_sub(*fetched) < 6 * 60 * 60 * 1000)
        .map(|(version, _, _)| version.clone())
    {
        return version;
    }
    #[cfg(test)]
    return FALLBACK_IDE_VERSION.to_string();

    #[cfg(not(test))]
    {
        let version = tokio::time::timeout(Duration::from_secs(2), async {
            let mut response = http
                .get(IDE_METADATA_URL)
                .send()
                .await
                .ok()?
                .error_for_status()
                .ok()?;
            let bytes = crate::infra::http::read_response_body_limited(&mut response, 64 * 1024)
                .await
                .ok()?;
            serde_json::from_slice::<IdeMetadata>(&bytes)
                .ok()?
                .current_release
                .map(|s| s.trim().to_owned())
                .filter(|s| valid_version(s))
        })
        .await
        .ok()
        .flatten();
        if let Some(version) = version {
            CACHE.lock().await.publish_ide(&version, now);
            version
        } else {
            CACHE
                .lock()
                .await
                .ide_version
                .as_ref()
                .map(|(version, _, _)| version.clone())
                .unwrap_or_else(|| FALLBACK_IDE_VERSION.to_string())
        }
    }
}

#[cfg(test)]
pub async fn model_catalog(
    http: &reqwest::Client,
    account: &Account,
    endpoint_override: Option<&str>,
) -> KiroModelCatalog {
    model_catalog_scoped(
        http,
        account,
        &KiroModelCatalogScope::fixture(),
        endpoint_override,
        Duration::from_secs(10),
    )
    .await
}

#[cfg(test)]
pub async fn model_catalog_with_timeout(
    http: &reqwest::Client,
    account: &Account,
    endpoint_override: Option<&str>,
    request_timeout: Duration,
) -> KiroModelCatalog {
    model_catalog_scoped(
        http,
        account,
        &KiroModelCatalogScope::fixture(),
        endpoint_override,
        request_timeout,
    )
    .await
}

pub async fn model_catalog_scoped(
    http: &reqwest::Client,
    account: &Account,
    scope: &KiroModelCatalogScope,
    endpoint_override: Option<&str>,
    request_timeout: Duration,
) -> KiroModelCatalog {
    let deadline = tokio::time::Instant::now() + request_timeout;
    let identity =
        match crate::domain::providers::kiro::operational_runtime_identity_from_account(account) {
            Ok(identity) => identity,
            Err(error) => {
                tracing::warn!(
                    account_id = %account.id,
                    error = %error,
                    "Kiro model discovery rejected unresolved runtime identity"
                );
                return unavailable_model_catalog("kiro_identity_unresolved");
            }
        };
    let access_token = match crate::domain::providers::kiro::resource_token(account) {
        Some(access_token) => access_token,
        None => return unavailable_model_catalog("kiro_credential_unavailable"),
    };
    let cache_key = ModelCacheKey {
        app: scope.app.clone(),
        provider_id: scope.provider_id.clone(),
        provider_revision: scope.provider_revision,
        runtime_fingerprint: scope.runtime_fingerprint.clone(),
        account_id: account.id.clone(),
        account_incarnation: scope.account_incarnation,
        auth_identity_generation: account.auth_identity_generation,
        token_refresh_generation: account.token_refresh_generation,
        request_identity_fingerprint: request_identity_fingerprint(account, access_token),
        profile_scope: identity
            .profile_arn
            .clone()
            .unwrap_or_else(|| "profileless_api_key".to_string()),
        runtime_region: identity.runtime_region.clone(),
    };
    if let Some(cached) = cached_catalog(&cache_key, false).await {
        return cached;
    }
    // Serialize discovery for this exact binding. A late success cannot reinstate
    // a catalog after a later request received an authoritative denial.
    let _flight = match tokio::time::timeout_at(
        deadline,
        CATALOG_FLIGHTS.lock(&cache_key, resident::key_bytes(&cache_key)),
    )
    .await
    {
        Ok(Some(guard)) => guard,
        result => {
            return cached_catalog(&cache_key, true).await.unwrap_or_else(|| {
                unavailable_model_catalog_with_status(
                    "kiro_model_discovery_transient_without_cache",
                    result
                        .is_err()
                        .then_some(reqwest::StatusCode::GATEWAY_TIMEOUT),
                )
            })
        }
    };
    if let Some(cached) = cached_catalog(&cache_key, false).await {
        return cached;
    }
    let fetched = fetch_models(
        http,
        account,
        &identity,
        access_token,
        endpoint_override,
        deadline.saturating_duration_since(tokio::time::Instant::now()),
    )
    .await;
    match fetched {
        Ok(descriptors) => {
            let now = now_ms().min(i64::MAX as u128) as i64;
            CACHE
                .lock()
                .await
                .publish_models(cache_key, &descriptors, now);
            KiroModelCatalog {
                descriptors,
                source: "kiro_list_available_models",
                stale: false,
                fetched_at_ms: Some(now),
                failure_status: None,
                retry_after_ms: None,
            }
        }
        Err(error) if error.kind == ModelDiscoveryFailureKind::Unavailable => {
            tracing::warn!(account_id = %account.id, error = %error, "Kiro model discovery rejected bound account capability");
            // A later transport outage cannot restore a catalog this request invalidated.
            CACHE.lock().await.models.remove(&cache_key);
            unavailable_model_catalog_with_status(
                if error.retired_version {
                    "kiro_ide_version_unsupported"
                } else {
                    "kiro_model_access_unavailable"
                },
                error.status,
            )
        }
        Err(error) => {
            tracing::warn!(account_id = %account.id, error = %error, "Kiro model discovery failed transiently");
            cached_catalog(&cache_key, true).await.unwrap_or_else(|| {
                let mut failed = unavailable_model_catalog_with_status(
                    "kiro_model_discovery_transient_without_cache",
                    error.status,
                );
                failed.retry_after_ms = error.retry_after_ms;
                failed
            })
        }
    }
}

async fn cached_catalog(key: &ModelCacheKey, stale: bool) -> Option<KiroModelCatalog> {
    let now = now_ms().min(i64::MAX as u128) as i64;
    let ttl = if stale {
        STALE_MODEL_CACHE_TTL_MS
    } else {
        MODEL_CACHE_TTL_MS
    };
    let cached = CACHE.lock().await.models_snapshot(key, now, ttl)?;
    Some(KiroModelCatalog {
        descriptors: cached.descriptors.as_ref().clone(),
        source: "kiro_account_cache",
        stale: now.saturating_sub(cached.fetched_at_ms) >= MODEL_CACHE_TTL_MS,
        fetched_at_ms: Some(cached.fetched_at_ms),
        failure_status: None,
        retry_after_ms: None,
    })
}

#[cfg(test)]
async fn cached_model_descriptor(
    account: &Account,
    scope: &KiroModelCatalogScope,
    model_id: &str,
) -> Option<Option<KiroModelDescriptor>> {
    let now = now_ms().min(i64::MAX as u128) as i64;
    let identity =
        crate::domain::providers::kiro::operational_runtime_identity_from_account(account).ok()?;
    let cache_key = ModelCacheKey {
        app: scope.app.clone(),
        provider_id: scope.provider_id.clone(),
        provider_revision: scope.provider_revision,
        runtime_fingerprint: scope.runtime_fingerprint.clone(),
        account_id: account.id.clone(),
        account_incarnation: scope.account_incarnation,
        auth_identity_generation: account.auth_identity_generation,
        token_refresh_generation: account.token_refresh_generation,
        request_identity_fingerprint: request_identity_fingerprint(
            account,
            account.access_token.as_deref()?,
        ),
        profile_scope: identity
            .profile_arn
            .unwrap_or_else(|| "profileless_api_key".to_string()),
        runtime_region: identity.runtime_region,
    };
    CACHE
        .lock()
        .await
        .models_snapshot(&cache_key, now, STALE_MODEL_CACHE_TTL_MS)
        .map(|cached| {
            cached
                .descriptors
                .iter()
                .find(|model| model.model_id.eq_ignore_ascii_case(model_id))
                .cloned()
        })
}

pub fn static_model_catalog(source: &'static str) -> KiroModelCatalog {
    let descriptors = crate::domain::providers::kiro::STATIC_MODEL_IDS
        .iter()
        .map(|model_id| KiroModelDescriptor {
            capabilities: Default::default(),
            model_id: (*model_id).to_string(),
            display_name: None,
            description: None,
            max_input_tokens: None,
            supported_input_types: None,
            max_output_tokens: None,
        })
        .collect();
    KiroModelCatalog {
        descriptors,
        source,
        stale: true,
        fetched_at_ms: None,
        failure_status: None,
        retry_after_ms: None,
    }
}

pub fn unavailable_model_catalog(source: &'static str) -> KiroModelCatalog {
    unavailable_model_catalog_with_status(source, None)
}

fn unavailable_model_catalog_with_status(
    source: &'static str,
    failure_status: Option<reqwest::StatusCode>,
) -> KiroModelCatalog {
    KiroModelCatalog {
        descriptors: Vec::new(),
        source,
        stale: false,
        fetched_at_ms: None,
        failure_status,
        retry_after_ms: None,
    }
}

async fn fetch_models(
    http: &reqwest::Client,
    account: &Account,
    identity: &crate::domain::providers::kiro::KiroRuntimeIdentity,
    access_token: &str,
    endpoint_override: Option<&str>,
    request_timeout: Duration,
) -> Result<Vec<KiroModelDescriptor>, ModelDiscoveryFailure> {
    tokio::time::timeout(
        request_timeout,
        fetch_models_with_profile_fallback(
            http,
            account,
            identity,
            access_token,
            endpoint_override,
            request_timeout,
        ),
    )
    .await
    .map_err(|_| {
        ModelDiscoveryFailure::transient_with_status(
            "model discovery timed out",
            reqwest::StatusCode::GATEWAY_TIMEOUT,
        )
    })?
}

async fn fetch_models_with_profile_fallback(
    http: &reqwest::Client,
    account: &Account,
    identity: &crate::domain::providers::kiro::KiroRuntimeIdentity,
    access_token: &str,
    endpoint_override: Option<&str>,
    request_timeout: Duration,
) -> Result<Vec<KiroModelDescriptor>, ModelDiscoveryFailure> {
    let machine_id = account_string(account, &["/machineId", "/machine_id"])
        .unwrap_or_else(|| account.id.clone());
    if let Some(endpoint) = endpoint_override {
        let host = reqwest::Url::parse(endpoint)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .unwrap_or_else(|| format!("q.{}.amazonaws.com", identity.runtime_region));
        let mut attempts = Vec::new();
        if let Some(profile_arn) = identity.profile_arn.as_deref() {
            attempts.push(Some(profile_arn));
        }
        attempts.push(None);
        let mut last_failure = None;
        for profile_arn in attempts {
            let url = discovery_url(endpoint, profile_arn)?;
            match fetch_models_request(
                http,
                &url,
                &host,
                access_token,
                &machine_id,
                kiro_token_type(account),
                request_timeout,
            )
            .await
            {
                Ok(models) => return Ok(models),
                Err(error) if error.profile_arn_compatibility_error && profile_arn.is_some() => {
                    last_failure = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        return Err(last_failure.unwrap_or_else(|| {
            ModelDiscoveryFailure::transient("Kiro model discovery produced no attempt")
        }));
    }

    let mut last_failure = None;
    for region in discovery_region_candidates(&identity.runtime_region) {
        let host = format!("q.{region}.amazonaws.com");
        let base = format!("https://{host}/ListAvailableModels?origin=AI_EDITOR");
        let mut profile_attempts = Vec::new();
        if let Some(profile_arn) = identity.profile_arn.as_deref() {
            profile_attempts.push(Some(profile_arn));
        }
        profile_attempts.push(None);
        for profile_arn in profile_attempts {
            let url = discovery_url(&base, profile_arn)?;
            match fetch_models_request(
                http,
                &url,
                &host,
                access_token,
                &machine_id,
                kiro_token_type(account),
                request_timeout,
            )
            .await
            {
                Ok(models) => return Ok(models),
                Err(error) if error.profile_arn_compatibility_error && profile_arn.is_some() => {
                    last_failure = Some(error);
                }
                Err(error) => {
                    let retry_region = error.status == Some(reqwest::StatusCode::FORBIDDEN)
                        && !error.later_page_failure
                        && !error.retired_version;
                    last_failure = Some(error);
                    if !retry_region {
                        return Err(last_failure.expect("failure was set"));
                    }
                }
            }
        }
    }
    Err(last_failure.unwrap_or_else(|| {
        ModelDiscoveryFailure::transient("no Kiro discovery endpoint candidates")
    }))
}

pub(crate) async fn fetch_account_models(
    http: &reqwest::Client,
    account: &Account,
    timeout: Duration,
) -> Result<Vec<KiroModelDescriptor>, ModelDiscoveryFailure> {
    use crate::domain::providers::kiro::{
        operational_runtime_identity_from_account, KiroApiDomain,
    };
    let identity = operational_runtime_identity_from_account(account)
        .map_err(|_| ModelDiscoveryFailure::unavailable("Kiro account identity is unavailable"))?;
    let token = crate::domain::providers::kiro::resource_token(account).ok_or_else(|| {
        ModelDiscoveryFailure::unavailable_with_status(
            "Kiro access token is unavailable",
            reqwest::StatusCode::UNAUTHORIZED,
        )
    })?;
    let domain = KiroApiDomain::configured()
        .map_err(|_| ModelDiscoveryFailure::unavailable("invalid Kiro API domain"))?;
    let endpoint = (domain == KiroApiDomain::Kiro).then(|| {
        format!(
            "https://{}/ListAvailableModels?origin=AI_EDITOR",
            domain.management_host(&identity.runtime_region)
        )
    });
    fetch_models(
        http,
        account,
        &identity,
        token,
        endpoint.as_deref(),
        timeout,
    )
    .await
}

pub(crate) async fn fetch_models_for_api_key(
    http: &reqwest::Client,
    region: &str,
    api_key: &str,
    request_timeout: Duration,
) -> Result<Vec<String>, String> {
    let region = crate::domain::providers::kiro::normalize_region(region)
        .ok_or_else(|| "invalid Kiro runtime region".to_string())?;
    let host =
        crate::domain::providers::kiro::KiroApiDomain::configured()?.management_host(&region);
    let url = format!("https://{host}/ListAvailableModels?origin=AI_EDITOR");
    fetch_models_request(
        http,
        &url,
        &host,
        api_key,
        "kiro-api-key",
        Some("API_KEY"),
        request_timeout,
    )
    .await
    .map(|models| models.into_iter().map(|model| model.model_id).collect())
    .map_err(|error| error.to_string())
}

async fn fetch_models_request(
    http: &reqwest::Client,
    url: &str,
    host: &str,
    access_token: &str,
    machine_id: &str,
    token_type: Option<&str>,
    request_timeout: Duration,
) -> Result<Vec<KiroModelDescriptor>, ModelDiscoveryFailure> {
    tokio::time::timeout(
        request_timeout,
        read_models_pages(http, url, host, access_token, machine_id, token_type),
    )
    .await
    .map_err(|_| {
        ModelDiscoveryFailure::transient_with_status(
            "model discovery timed out",
            reqwest::StatusCode::GATEWAY_TIMEOUT,
        )
    })?
}

pub(super) fn management_user_agents(version: &str, machine_id: &str) -> (String, String) {
    let identity = format!("KiroIDE-{version}-{machine_id}");
    let amz = format!("aws-sdk-js/1.0.0 {identity}");
    let user_agent = format!("aws-sdk-js/1.0.0 ua/2.1 os/macos lang/js md/nodejs#22.22.0 api/codewhispererruntime#1.0.0 m/N,E {identity}");
    (amz, user_agent)
}

async fn read_models_pages(
    http: &reqwest::Client,
    url: &str,
    host: &str,
    access_token: &str,
    machine_id: &str,
    token_type: Option<&str>,
) -> Result<Vec<KiroModelDescriptor>, ModelDiscoveryFailure> {
    let version = effective_ide_version(http).await;
    let (amz_user_agent, user_agent) = management_user_agents(&version, machine_id);
    let mut request = http
        .get(url)
        .header("x-amz-user-agent", amz_user_agent)
        .header("user-agent", user_agent)
        .header("host", host)
        .header("authorization", format!("Bearer {access_token}"))
        .header("connection", "close");
    if let Some(token_type) = token_type {
        request = request.header("tokentype", token_type);
    }
    let mut models = BTreeMap::<String, KiroModelDescriptor>::new();
    let mut remaining = MAX_MODEL_CATALOG_BYTES;
    let mut seen = BTreeSet::new();
    let mut cursor: Option<String> = None;
    let mut default_model: Option<String> = None;
    for page in 0..MAX_MODEL_CATALOG_PAGES {
        let mut next = request.try_clone().expect("Kiro catalog GET has no body");
        if let Some(token) = &cursor {
            next = next.query(&[("nextToken", token)]);
        }
        let mut response = next.send().await.map_err(|_| ModelDiscoveryFailure {
            later_page_failure: page > 0,
            ..ModelDiscoveryFailure::transient("Kiro model catalog transport failed")
        })?;
        let status = response.status();
        let bytes = crate::infra::http::read_response_body_limited(&mut response, remaining)
            .await
            .map_err(|error| match error {
                crate::infra::http::BoundedResponseBodyError::TooLarge { .. } => {
                    ModelDiscoveryFailure::unavailable("incomplete Kiro catalog: byte limit")
                }
                _ => ModelDiscoveryFailure::transient("incomplete Kiro catalog: body read failed"),
            })?;
        remaining -= bytes.len();
        if !status.is_success() {
            if crate::domain::providers::kiro::retired_ide_version(status.as_u16(), &bytes) {
                return Err(ModelDiscoveryFailure {
                    retired_version: true,
                    later_page_failure: page > 0,
                    ..ModelDiscoveryFailure::unavailable_with_status(
                        "Kiro IDE version is no longer supported",
                        status,
                    )
                });
            }
            if status == reqwest::StatusCode::FORBIDDEN
                && crate::domain::providers::kiro::rejected_bearer(&bytes)
            {
                return Err(ModelDiscoveryFailure::unavailable_with_status(
                    "Kiro bearer rejected",
                    reqwest::StatusCode::UNAUTHORIZED,
                ));
            }
            let message = format!("Kiro catalog page returned {status}");
            let failure = if status.is_server_error()
                || matches!(
                    status,
                    reqwest::StatusCode::REQUEST_TIMEOUT | reqwest::StatusCode::TOO_MANY_REQUESTS
                ) {
                ModelDiscoveryFailure::transient_with_status(message, status)
            } else {
                ModelDiscoveryFailure::unavailable_with_status(message, status)
            };
            return Err(ModelDiscoveryFailure {
                later_page_failure: page > 0,
                retry_after_ms: super::refresh::parse_retry_after_ms(response.headers()),
                ..failure.with_profile_arn_compatibility_error(
                    page == 0 && profile_arn_compatibility_error(status, &bytes),
                )
            });
        }
        let payload: AvailableModelsResponse = serde_json::from_slice(&bytes).map_err(|_| {
            ModelDiscoveryFailure::unavailable("incomplete Kiro catalog: invalid models page")
        })?;
        if crate::domain::providers::model_catalog::validate_catalog_envelope(
            &payload.envelope,
            &[],
        )
        .is_err()
            || (payload.next_token.as_ref().is_some_and(|v| !v.is_empty())
                && ["has_more", "hasMore"]
                    .iter()
                    .any(|key| payload.envelope[*key] == false))
        {
            return Err(ModelDiscoveryFailure {
                later_page_failure: page > 0,
                ..ModelDiscoveryFailure::unavailable(
                    "incomplete Kiro catalog: invalid page envelope",
                )
            });
        }
        if let Some(default) = payload.default_model {
            if !valid_model_id(&default.model_id)
                || default_model
                    .as_ref()
                    .is_some_and(|prev| prev != &default.model_id)
            {
                return Err(ModelDiscoveryFailure::unavailable(
                    "incomplete Kiro catalog: invalid or conflicting default model",
                ));
            }
            default_model = Some(default.model_id);
        }
        if payload
            .models
            .iter()
            .any(|row| !valid_model_id(&row.model_id))
        {
            return Err(ModelDiscoveryFailure::unavailable(
                "incomplete Kiro catalog: invalid model ID",
            ));
        }
        for descriptor in model_descriptors(payload.models) {
            let key = descriptor.model_id.to_ascii_lowercase();
            if let Some(existing) = models.get_mut(&key) {
                if existing.model_id != descriptor.model_id {
                    return Err(ModelDiscoveryFailure::unavailable(
                        "incomplete Kiro catalog: conflicting model IDs",
                    ));
                }
                merge_descriptor(existing, &descriptor);
            } else {
                models.insert(key, descriptor);
            }
        }
        let Some(token) = payload.next_token.filter(|token| !token.is_empty()) else {
            if default_model.is_some_and(|id| !models.contains_key(&id.to_ascii_lowercase())) {
                return Err(ModelDiscoveryFailure::unavailable(
                    "incomplete Kiro catalog: missing default model",
                ));
            }
            return Ok(models.into_values().collect());
        };
        if token.len() > 4096
            || token.trim() != token
            || token.chars().any(char::is_control)
            || !seen.insert(token.clone())
        {
            return Err(ModelDiscoveryFailure::unavailable(
                "incomplete Kiro catalog: invalid continuation token",
            ));
        }
        cursor = Some(token);
    }
    Err(ModelDiscoveryFailure::unavailable(
        "incomplete Kiro catalog: page limit",
    ))
}

fn model_capabilities(model: &AvailableModel) -> crate::domain::providers::kiro::ModelCapabilities {
    use crate::domain::providers::kiro::{ModelCapabilities, EFFORTS};
    let mut caps = ModelCapabilities {
        rate_multiplier: model
            .rate_multiplier
            .as_number()
            .filter(|n| n.as_f64().is_some_and(|n| (0.0..=1_000_000.0).contains(&n)))
            .cloned(),
        rate_unit: model
            .rate_unit
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 64 && !s.chars().any(char::is_control))
            .map(str::to_owned),
        ..Default::default()
    };
    let schema = &model.additional_model_request_fields_schema;
    for field in ["output_config", "reasoning"] {
        let Some(values) = schema
            .get("properties")
            .and_then(|v| v.get(field))
            .and_then(|v| v.pointer("/properties/effort/enum"))
            .and_then(serde_json::Value::as_array)
        else {
            continue;
        };
        let supported: Vec<_> = EFFORTS
            .iter()
            .filter(|&&s| values.iter().any(|v| v.as_str() == Some(s)))
            .map(|s| s.to_string())
            .collect();
        // They are distinct wire shapes. Keep output_config when both are
        // present and allow the second declaration only to narrow that choice.
        if let Some(current) = &mut caps.reasoning_efforts {
            current.retain(|effort| supported.contains(effort));
        } else {
            caps.effort_field = Some(field);
            caps.reasoning_efforts = Some(supported);
        }
    }
    caps
}

fn model_descriptors(models: Vec<AvailableModel>) -> impl Iterator<Item = KiroModelDescriptor> {
    models.into_iter().filter_map(|model| {
        let model_id = model.model_id.clone();
        valid_model_id(&model_id).then(|| KiroModelDescriptor {
            capabilities: model_capabilities(&model),
            model_id,
            display_name: clean_optional(model.model_name),
            supported_input_types: model.supported_input_types.map(|types| {
                let mut types: Vec<_> = types
                    .iter()
                    .map(|v| v.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                types.sort_unstable();
                types.dedup();
                types
            }),
            description: clean_optional(model.description),
            max_input_tokens: valid_token_limit(
                model
                    .token_limits
                    .as_ref()
                    .and_then(|limits| limits.max_input_tokens),
            ),
            max_output_tokens: valid_token_limit(
                model
                    .token_limits
                    .as_ref()
                    .and_then(|limits| limits.max_output_tokens),
            ),
        })
    })
}

fn profile_arn_compatibility_error(status: reqwest::StatusCode, body: &[u8]) -> bool {
    status == reqwest::StatusCode::FORBIDDEN
        || (status == reqwest::StatusCode::BAD_REQUEST
            && std::str::from_utf8(body).is_ok_and(|body| {
                body.contains("Improperly formed request") || body.contains("Invalid profileArn")
            }))
}

pub fn model_discovery_url(account: &Account) -> Result<String, String> {
    let identity =
        crate::domain::providers::kiro::operational_runtime_identity_from_account(account)
            .map_err(|error| format!("bound account has {error}"))?;
    let domain = crate::domain::providers::kiro::KiroApiDomain::configured()?;
    let region = match domain {
        crate::domain::providers::kiro::KiroApiDomain::Amazonaws => {
            discovery_region_candidates(&identity.runtime_region)[0]
        }
        crate::domain::providers::kiro::KiroApiDomain::Kiro => &identity.runtime_region,
    };
    discovery_url(
        &format!(
            "https://{}/ListAvailableModels?origin=AI_EDITOR",
            domain.management_host(region)
        ),
        identity.profile_arn.as_deref(),
    )
    .map_err(|error| error.to_string())
}

fn discovery_region_candidates(region: &str) -> [&'static str; 2] {
    if region.starts_with("eu-") {
        ["eu-central-1", "us-east-1"]
    } else {
        ["us-east-1", "eu-central-1"]
    }
}

fn discovery_url(base: &str, profile_arn: Option<&str>) -> Result<String, ModelDiscoveryFailure> {
    let mut url = reqwest::Url::parse(base).map_err(|error| {
        ModelDiscoveryFailure::unavailable(format!("invalid model discovery URL: {error}"))
    })?;
    if !url.query_pairs().any(|(key, _)| key == "origin") {
        url.query_pairs_mut().append_pair("origin", "AI_EDITOR");
    }
    if let Some(profile_arn) = profile_arn {
        url.query_pairs_mut().append_pair("profileArn", profile_arn);
    }
    Ok(url.to_string())
}

fn clean_optional(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn valid_token_limit(value: Option<i64>) -> Option<u64> {
    value
        .and_then(|value| u64::try_from(value).ok())
        .filter(|value| (1..=10_000_000).contains(value))
}

fn valid_model_id(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 128
        && model.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':' | b'[' | b']')
        })
}

fn merge_descriptor(target: &mut KiroModelDescriptor, source: &KiroModelDescriptor) {
    let caps = &mut target.capabilities;
    let other = &source.capabilities;
    if let Some(allowed) = &other.reasoning_efforts {
        if let Some(current) = &mut caps.reasoning_efforts {
            current.retain(|e| caps.effort_field == other.effort_field && allowed.contains(e));
            // A field conflict yields no usable effort. Keep this stable under reversal.
            caps.effort_field = caps.effort_field.min(other.effort_field);
        } else {
            caps.reasoning_efforts = Some(allowed.clone());
            caps.effort_field = other.effort_field;
        }
    }
    if (caps.rate_multiplier.as_ref(), caps.rate_unit.as_ref())
        != (other.rate_multiplier.as_ref(), other.rate_unit.as_ref())
    {
        caps.rate_multiplier = None;
        caps.rate_unit = None;
    }
    if source.model_id < target.model_id {
        target.model_id.clone_from(&source.model_id);
    }
    merge_optional_text(&mut target.display_name, &source.display_name);
    merge_optional_text(&mut target.description, &source.description);
    if let Some(types) = &source.supported_input_types {
        match &mut target.supported_input_types {
            Some(current) => current.retain(|t| types.contains(t)),
            None => target.supported_input_types = Some(types.clone()),
        }
    }
    target.max_input_tokens = minimum_optional(target.max_input_tokens, source.max_input_tokens);
    target.max_output_tokens = minimum_optional(target.max_output_tokens, source.max_output_tokens);
}

fn merge_optional_text(target: &mut Option<String>, source: &Option<String>) {
    let replace = match (target.as_deref(), source.as_deref()) {
        (None, Some(_)) => true,
        (Some(current), Some(candidate)) => {
            candidate.len() > current.len()
                || (candidate.len() == current.len() && candidate < current)
        }
        _ => false,
    };
    if replace {
        target.clone_from(source);
    }
}

fn minimum_optional(left: Option<u64>, right: Option<u64>) -> Option<u64> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.min(right)),
        (Some(value), None) | (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

fn account_string(account: &Account, pointers: &[&str]) -> Option<String> {
    [&account.profile, &account.raw]
        .into_iter()
        .filter_map(|value| value.as_ref())
        .find_map(|value| {
            pointers.iter().find_map(|pointer| {
                value
                    .pointer(pointer)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
            })
        })
}

fn kiro_token_type(account: &Account) -> Option<&'static str> {
    match account_string(account, &["/authMethod", "/auth_method"])?
        .to_ascii_lowercase()
        .as_str()
    {
        "api_key" | "api-key" | "apikey" => Some("API_KEY"),
        "external_idp" | "external-idp" | "externalidp" => Some("EXTERNAL_IDP"),
        _ => None,
    }
}

fn valid_version(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.' || byte == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const WIRE_PROTOCOL_JSON: &str =
        include_str!("../../../assets/contract/kiro-wire-protocol.json");

    #[test]
    fn kiro_dual_effort_fields_cannot_override_each_other_or_expand_a_catalog() {
        for (a, b, expected) in [
            (json!(["high"]), json!(["low"]), json!([])),
            (
                json!(["medium", "low"]),
                json!(["high", "medium"]),
                json!(["medium"]),
            ),
            (json!([]), json!(["low"]), json!([])),
        ] {
            for (left, right) in [(&a, &b), (&b, &a)] {
                let row: AvailableModel =
                    serde_json::from_value(json!({"modelId":"m","disabled":true,
                    "additionalModelRequestFieldsSchema":{"properties":{
                    "output_config":{"properties":{"effort":{"enum":left}}},
                    "reasoning":{"properties":{"effort":{"enum":right}}}}}}))
                    .unwrap();
                let visible =
                    serde_json::to_value(model_descriptors(vec![row]).next().unwrap()).unwrap();
                assert_eq!(visible["effortField"], "output_config");
                assert_eq!(visible["reasoningEfforts"], expected);
            }
        }
        let malformed: AvailableModel = serde_json::from_value(json!({"modelId":" m "})).unwrap();
        assert_eq!(model_descriptors(vec![malformed]).count(), 0);
    }

    #[test]
    fn kiro_catalog_limits_dynamic_efforts_and_rates() {
        let page:AvailableModelsResponse=serde_json::from_value(serde_json::json!({"models":[
            {"modelId":"future","rateMultiplier":0.25,"rateUnit":"credit","additionalModelRequestFieldsSchema":{
                "properties":{"output_config":{"properties":{"effort":{"enum":["high","unsafe","low","low",null]}}}}}},
            {"modelId":"other","rateMultiplier":-1,"rateUnit":[],"additionalModelRequestFieldsSchema":{"properties":{"reasoning":{"properties":{"effort":{"enum":["medium","low"]}}}}}},
            {"modelId":"unconfirmed","additionalModelRequestFieldsSchema":false}
        ]})).unwrap();
        let mut rows = model_descriptors(page.models);
        let mut first = rows.next().unwrap();
        let visible = serde_json::to_value(&first).unwrap();
        assert_eq!(
            visible["reasoningEfforts"],
            serde_json::json!(["low", "high"])
        );
        assert_eq!(visible["rateMultiplier"], 0.25);
        assert_eq!(visible["rateUnit"], "credit");
        assert!(visible.get("additionalModelRequestFieldsSchema").is_none());
        let second = rows.next().unwrap();
        assert!(second.capabilities.rate_multiplier.is_none());
        assert_eq!(second.capabilities.effort_field, Some("reasoning"));
        merge_descriptor(&mut first, &second);
        assert!(first.capabilities.reasoning_efforts.unwrap().is_empty());
        assert!(rows
            .next()
            .unwrap()
            .capabilities
            .reasoning_efforts
            .is_none());
    }

    #[tokio::test]
    async fn kiro_model_menu_paginates_and_rejects_repeated_tokens_and_failed_pages() {
        use axum::{
            extract::Query, http::StatusCode, response::IntoResponse, routing::get, Json, Router,
        };
        let app =
            Router::new().route(
                "/models",
                get(
                    |headers: axum::http::HeaderMap,
                     Query(query): Query<BTreeMap<String, String>>| async move {
                        assert_eq!(headers["authorization"], "Bearer fixture");
                        let ua = headers["x-amz-user-agent"].to_str().unwrap();
                        assert!(headers["user-agent"]
                            .to_str()
                            .unwrap()
                            .contains(ua.split_whitespace().last().unwrap()));
                        assert!(ua.ends_with("-machine"));
                        assert_eq!(query["profileArn"], "profile-fixture");
                        match (
                            query.get("nextToken").map(String::as_str),
                            query["case"].as_str(),
                        ) {
                            (token, case @ ("same" | "second" | "split" | "reverse" | "default")) => {
                                let a = json!({"modelId":"a","supportedInputTypes":["image","text"],"rateMultiplier":2,
                                    "tokenLimits":{"maxInputTokens":8192},"additionalModelRequestFieldsSchema":{"properties":{"reasoning":{"properties":{"effort":{"enum":["medium","low"]}}}}}});
                                let b = json!({"modelId":"a","supportedInputTypes":["text"],"rateMultiplier":1,
                                    "tokenLimits":{"maxInputTokens":2048},"additionalModelRequestFieldsSchema":{"properties":{"reasoning":{"properties":{"effort":{"enum":["medium","high"]}}}}}});
                                let rows = match (case,token.is_some()) {
                                    ("same",_) | ("second",true) => json!([a,b]),
                                    ("second",false) => json!([]),
                                    ("reverse",false) | ("split",true) => json!([b]),
                                    _ => json!([a]),
                                };
                                let mut page = json!({"models":rows,"defaultModel":{"modelId":"a"}});
                                if token.is_none() && case != "same" {page["nextToken"]=json!("p+/=");}
                                if case == "default" && token.is_some(){page["defaultModel"]["modelId"]=json!("b");}
                                Json(page).into_response()
                            }
                            (None, _) => {
                                Json(json!({"models":[{"modelId":"model-one"}],"nextToken":"p+/="}))
                                    .into_response()
                            }
                            (Some("p+/="), "case-conflict") => Json(json!({"models":[{"modelId":"MODEL-ONE"}]})).into_response(),
                            (Some("p+/="), "errors") => Json(json!({"models":[],"errors":[{"code":403}]})).into_response(),
                            (Some("p+/="), "more") => Json(json!({"models":[],"hasMore":true})).into_response(),
                            (Some("p+/="), "alias") => Json(json!({"models":[],"nextPageToken":"p2"})).into_response(),
                            (Some("p+/="), "nested") => Json(json!({"models":[],"links":{"next":"https://example.invalid"}})).into_response(),
                            (Some("p+/="), "contradiction") => Json(json!({"models":[],"nextToken":"tail","has_more":false})).into_response(),
                            (Some("p+/="), "repeat") => {
                                Json(json!({"models":[{"modelId":"model-two"}],"nextToken":"p+/="}))
                                    .into_response()
                            }
                            (Some("p+/="), "retired") => (
                                StatusCode::FORBIDDEN,
                                Json(json!({"reason":"FEATURE_NOT_SUPPORTED"})),
                            )
                                .into_response(),
                            (Some("p+/="), "deny") => StatusCode::FORBIDDEN.into_response(),
                            (Some("p+/="), _) => {
                                Json(json!({"models":[{"modelId":"model-two"}]})).into_response()
                            }
                            _ => panic!("wrong cursor"),
                        }
                    },
                ),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let fetch = |sample| {
            let url = format!(
                "http://{addr}/models?origin=AI_EDITOR&profileArn=profile-fixture&case={sample}"
            );
            let client = &client;
            async move {
                fetch_models_request(
                    client,
                    &url,
                    "q.us-east-1.amazonaws.com",
                    "fixture",
                    "machine",
                    None,
                    Duration::from_secs(2),
                )
                .await
            }
        };
        let same = fetch("same").await.unwrap();
        for case in ["split", "second", "reverse"] {
            assert_eq!(fetch(case).await.unwrap(), same);
        }
        assert_eq!(same[0].max_input_tokens, Some(2048));
        assert_eq!(same[0].supported_input_types.as_ref().unwrap(), &["text"]);
        assert_eq!(
            same[0].capabilities.reasoning_efforts.as_ref().unwrap(),
            &["medium"]
        );
        assert!(same[0].capabilities.rate_multiplier.is_none());
        assert!(fetch("default").await.is_err());
        assert!(fetch("case-conflict").await.is_err());
        for case in ["errors", "more", "alias", "nested", "contradiction"] {
            assert!(fetch(case).await.unwrap_err().later_page_failure, "{case}");
        }
        let models = fetch("complete").await.unwrap();
        assert_eq!(
            models
                .iter()
                .map(|m| m.model_id.as_str())
                .collect::<Vec<_>>(),
            ["model-one", "model-two"]
        );
        assert!(fetch("repeat")
            .await
            .unwrap_err()
            .message
            .contains("continuation"));
        let retired = fetch("retired").await.unwrap_err();
        assert!(
            retired.retired_version
                && retired.later_page_failure
                && !retired.profile_arn_compatibility_error
        );
        let denied = fetch("deny").await.unwrap_err();
        assert_eq!(denied.status, Some(StatusCode::FORBIDDEN));
        assert!(denied.later_page_failure);
        assert!(!denied.profile_arn_compatibility_error);
        task.abort();
    }

    #[test]
    fn static_catalog_is_sorted_and_unique() {
        let catalog = static_model_catalog("test");
        let ids = catalog.model_ids().collect::<Vec<_>>();
        let mut sorted = ids.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(ids, sorted);
    }

    #[test]
    fn duplicate_descriptors_merge_deterministically_and_conservatively() {
        let mut first = KiroModelDescriptor {
            capabilities: Default::default(),
            model_id: "Model-A".to_string(),
            display_name: Some("A".to_string()),
            description: None,
            max_input_tokens: Some(1_000_000),
            supported_input_types: None,
            max_output_tokens: None,
        };
        let second = KiroModelDescriptor {
            capabilities: Default::default(),
            model_id: "model-a".to_string(),
            display_name: Some("Model A".to_string()),
            description: Some("complete description".to_string()),
            max_input_tokens: Some(200_000),
            supported_input_types: None,
            max_output_tokens: Some(32_000),
        };
        merge_descriptor(&mut first, &second);
        assert_eq!(first.model_id, "Model-A");
        assert_eq!(first.display_name.as_deref(), Some("Model A"));
        assert_eq!(first.description.as_deref(), Some("complete description"));
        assert_eq!(first.max_input_tokens, Some(200_000));
        assert_eq!(first.max_output_tokens, Some(32_000));
    }

    #[test]
    fn descriptor_token_limits_reject_invalid_values() {
        assert_eq!(valid_token_limit(Some(-1)), None);
        assert_eq!(valid_token_limit(Some(0)), None);
        assert_eq!(valid_token_limit(Some(10_000_001)), None);
        assert_eq!(valid_token_limit(Some(1_000_000)), Some(1_000_000));
    }

    #[test]
    fn version_validation_rejects_header_injection() {
        assert!(valid_version("0.12.3"));
        assert!(!valid_version("0.12.3\r\nx-bad: yes"));
    }

    #[test]
    fn discovery_scope_endpoint_and_ttls_match_the_wire_protocol_fixture() {
        let fixture: Value = serde_json::from_str(WIRE_PROTOCOL_JSON).unwrap();
        let discovery = &fixture["modelDiscovery"];
        assert_eq!(
            discovery["cacheScope"],
            json!([
                "app",
                "provider_id",
                "provider_revision",
                "runtime_fingerprint",
                "account_id",
                "auth_identity_generation",
                "token_refresh_generation",
                "authoritative_profile_arn_or_profileless_api_key",
                "runtime_region"
            ])
        );
        assert_eq!(discovery["freshTtlMs"], MODEL_CACHE_TTL_MS);
        assert_eq!(discovery["staleTtlMs"], STALE_MODEL_CACHE_TTL_MS);
        assert_eq!(discovery["liveCatalogPolicy"], "replace_static");
        assert_eq!(discovery["crossAccountUnion"], false);
        assert_eq!(
            discovery["fallbackEligibility"],
            "network_timeout_408_429_5xx_only"
        );
        assert_eq!(discovery["staticFallbackAllowed"], false);
        assert_eq!(
            discovery["malformedSuccessPolicy"],
            "fail_closed_without_stale"
        );
        assert_eq!(discovery["sameAccount401Replay"], 1);
        assert_eq!(
            discovery["unresolvedIdentityPolicy"],
            json!({
                "catalog": "empty",
                "source": "kiro_identity_unresolved",
                "stale": false,
                "fallbackAllowed": false
            })
        );
        assert_eq!(
            discovery["unavailableCredentialPolicy"],
            json!({
                "catalog": "empty",
                "source": "kiro_credential_unavailable",
                "stale": false,
                "fallbackAllowed": false
            })
        );

        let account: Account = serde_json::from_value(json!({
            "id": "fixture-account",
            "providerType": "kiro_oauth",
            "authIdentityGeneration": 1,
            "profile": {"apiRegion": "eu-west-1"}
        }))
        .unwrap();
        let url = model_discovery_url(&account).unwrap();
        assert!(url.starts_with(
            "https://q.us-east-1.amazonaws.com/ListAvailableModels?origin=AI_EDITOR&profileArn="
        ));
        assert!(url.contains("arn%3Aaws%3Acodewhisperer"));
        assert_eq!(
            fixture["endpoints"]["models"]["url"],
            "https://q.{region}.amazonaws.com/ListAvailableModels?origin=AI_EDITOR"
        );
    }

    #[test]
    fn profile_arn_region_drives_model_discovery_across_idc_regions() {
        let account: Account = serde_json::from_value(json!({
            "id": "cross-region-idc",
            "providerType": "kiro_oauth",
            "authIdentityGeneration": 1,
            "profile": {
                "authRegion": "eu-north-1",
                "apiRegion": "us-east-1",
                "profileArn": "arn:aws:codewhisperer:eu-central-1:123456789012:profile/profile-id"
            }
        }))
        .unwrap();
        let url = model_discovery_url(&account).unwrap();
        assert!(url.starts_with(
            "https://q.eu-central-1.amazonaws.com/ListAvailableModels?origin=AI_EDITOR&profileArn="
        ));
        assert!(url.contains("profile%2Fprofile-id"));
    }

    #[test]
    fn api_key_model_discovery_remains_profileless() {
        let account: Account = serde_json::from_value(json!({
            "id": "profileless-api-key",
            "providerType": "kiro_oauth",
            "authIdentityGeneration": 1,
            "accessToken": "ksk_fixture",
            "profile": {"authMethod":"api_key","apiRegion":"eu-west-1"},
            "raw": {"authMethod":"api_key"}
        }))
        .unwrap();
        let url = model_discovery_url(&account).unwrap();
        assert_eq!(
            url,
            "https://q.eu-central-1.amazonaws.com/ListAvailableModels?origin=AI_EDITOR"
        );
    }

    #[test]
    fn discovery_url_rejects_unsafe_region_from_stored_account() {
        let account: Account = serde_json::from_value(json!({
            "id": "invalid-region-account",
            "providerType": "kiro_oauth",
            "authIdentityGeneration": 1,
            "profile": {"apiRegion": "us-east-1.attacker.invalid"}
        }))
        .unwrap();
        assert!(model_discovery_url(&account).is_err());
    }

    #[test]
    fn discovery_rejects_profileless_and_legacy_fallback_idc_accounts() {
        for profile in [
            json!({
                "authMethod": "idc",
                "runtimeRegion": "eu-central-1"
            }),
            json!({
                "authMethod": "idc",
                "profileArn": "arn:aws:codewhisperer:eu-central-1:610548660232:profile/VNECVYCYYAWN",
                "profileProvenance": "auth_method_default"
            }),
        ] {
            let account: Account = serde_json::from_value(json!({
                "id": "unresolved-idc",
                "providerType": "kiro_oauth",
                "authIdentityGeneration": 1,
                "profile": profile,
                "raw": {"authMethod": "idc"}
            }))
            .unwrap();
            let error = model_discovery_url(&account).unwrap_err();
            assert!(
                error.contains("organization profile ARN")
                    || error.contains("legacy shared fallback"),
                "{error}"
            );
        }
    }

    #[tokio::test]
    async fn model_catalog_isolated_by_bound_account_and_identity_generation() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let observed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed_for_route = std::sync::Arc::clone(&observed);
        let app = axum::Router::new().route(
            "/models",
            axum::routing::get(move |headers: axum::http::HeaderMap| {
                let observed = std::sync::Arc::clone(&observed_for_route);
                async move {
                    let authorization = headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    observed.lock().unwrap().push(authorization.clone());
                    let model = match authorization.as_str() {
                        "Bearer account-a-token" => "model-account-a",
                        "Bearer account-a-refreshed-token" => "model-account-a-refreshed",
                        "Bearer account-a-generation-2-token" => "model-account-a-generation-2",
                        "Bearer account-b-token" => "model-account-b",
                        _ => "unexpected-model",
                    };
                    axum::Json(json!({"models": [{
                        "modelId": model,
                        "modelName": "Bound model",
                        "description": "sanitized fixture",
                        "tokenLimits": {"maxInputTokens": 900000, "maxOutputTokens": 32000}
                    }]}))
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let unique = crate::infra::time::now_ms();
        let account =
            |suffix: &str, generation: u64, token_generation: u64, token: &str| -> Account {
                serde_json::from_value(json!({
                    "id": format!("kiro-model-{unique}-{suffix}"),
                    "providerType": "kiro_oauth",
                    "authIdentityGeneration": generation,
                    "tokenRefreshGeneration": token_generation,
                    "accessToken": token,
                    "profile": {
                        "apiRegion": "us-east-1",
                        "machineId": format!("machine-{suffix}"),
                        "authMethod": "social"
                    }
                }))
                .unwrap()
            };
        let account_a = account("a", 1, 0, "account-a-token");
        let account_b = account("b", 1, 0, "account-b-token");
        let endpoint = format!("http://{address}/models");
        let http = reqwest::Client::new();

        let first_a = model_catalog(&http, &account_a, Some(&endpoint)).await;
        let cached_a = model_catalog(&http, &account_a, Some(&endpoint)).await;
        let first_b = model_catalog(&http, &account_b, Some(&endpoint)).await;
        let account_a_refreshed = account("a", 1, 1, "account-a-refreshed-token");
        let refreshed = model_catalog(&http, &account_a_refreshed, Some(&endpoint)).await;
        let account_a_generation_2 = account("a", 2, 0, "account-a-generation-2-token");
        let second_generation =
            model_catalog(&http, &account_a_generation_2, Some(&endpoint)).await;

        assert_eq!(first_a.model_ids().collect::<Vec<_>>(), ["model-account-a"]);
        assert_eq!(
            first_a.descriptors[0].display_name.as_deref(),
            Some("Bound model")
        );
        assert_eq!(first_a.descriptors[0].max_input_tokens, Some(900_000));
        assert_eq!(first_a.descriptors[0].max_output_tokens, Some(32_000));
        assert_eq!(
            cached_a.model_ids().collect::<Vec<_>>(),
            ["model-account-a"]
        );
        assert_eq!(cached_a.source, "kiro_account_cache");
        assert_eq!(first_b.model_ids().collect::<Vec<_>>(), ["model-account-b"]);
        assert_eq!(
            refreshed.model_ids().collect::<Vec<_>>(),
            ["model-account-a-refreshed"]
        );
        assert_eq!(
            second_generation.model_ids().collect::<Vec<_>>(),
            ["model-account-a-generation-2"]
        );
        assert_eq!(
            observed.lock().unwrap().as_slice(),
            [
                "Bearer account-a-token",
                "Bearer account-b-token",
                "Bearer account-a-refreshed-token",
                "Bearer account-a-generation-2-token"
            ]
        );
        server.abort();
    }

    #[tokio::test]
    async fn model_catalog_does_not_reuse_same_generation_after_credential_replacement() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = std::sync::Arc::clone(&requests);
        let app = axum::Router::new().route(
            "/models",
            axum::routing::get(move |headers: axum::http::HeaderMap| {
                let seen = std::sync::Arc::clone(&seen);
                async move {
                    seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let model = if headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        == Some("Bearer replacement-token")
                    {
                        "replacement-model"
                    } else {
                        "original-model"
                    };
                    axum::Json(json!({"models": [{"modelId": model}]}))
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut account: Account = serde_json::from_value(json!({
            "id": format!("kiro-credential-replacement-{}", now_ms()),
            "providerType": "kiro_oauth",
            "authIdentityGeneration": 1,
            "tokenRefreshGeneration": 0,
            "accessToken": "original-token",
            "profile": {"authMethod": "social", "apiRegion": "us-east-1"}
        }))
        .unwrap();
        let endpoint = format!("http://{address}/models");
        let http = reqwest::Client::new();
        let first = model_catalog(&http, &account, Some(&endpoint)).await;
        account.access_token = Some("replacement-token".to_string());
        let replacement = model_catalog(&http, &account, Some(&endpoint)).await;

        assert_eq!(first.model_ids().collect::<Vec<_>>(), ["original-model"]);
        assert_eq!(
            replacement.model_ids().collect::<Vec<_>>(),
            ["replacement-model"]
        );
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn model_catalog_does_not_reuse_same_token_after_account_recreation() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = std::sync::Arc::clone(&requests);
        let app = axum::Router::new().route(
            "/models",
            axum::routing::get(move || {
                let seen = std::sync::Arc::clone(&seen);
                async move {
                    let request = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    axum::Json(json!({"models": [{"modelId": format!("model-{request}")}]}))
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let account: Account = serde_json::from_value(json!({
            "id": format!("kiro-recreated-account-{}", now_ms()),
            "providerType": "kiro_oauth",
            "authIdentityGeneration": 1,
            "tokenRefreshGeneration": 0,
            "accessToken": "unchanged-token",
            "profile": {"authMethod": "social", "apiRegion": "us-east-1"}
        }))
        .unwrap();
        let endpoint = format!("http://{address}/models");
        let http = reqwest::Client::new();
        let first_scope = KiroModelCatalogScope::derive(
            "claude",
            "kiro-fixture-provider",
            1,
            "kiro-fixture-runtime",
            1,
        );
        let recreated_scope = KiroModelCatalogScope::derive(
            "claude",
            "kiro-fixture-provider",
            1,
            "kiro-fixture-runtime",
            2,
        );
        let first = model_catalog_scoped(
            &http,
            &account,
            &first_scope,
            Some(&endpoint),
            Duration::from_secs(2),
        )
        .await;
        let recreated = model_catalog_scoped(
            &http,
            &account,
            &recreated_scope,
            Some(&endpoint),
            Duration::from_secs(2),
        )
        .await;

        assert_eq!(first.model_ids().collect::<Vec<_>>(), ["model-1"]);
        assert_eq!(recreated.model_ids().collect::<Vec<_>>(), ["model-2"]);
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn model_catalog_does_not_reuse_changed_machine_identity() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = std::sync::Arc::clone(&requests);
        let app = axum::Router::new().route(
            "/models",
            axum::routing::get(move || {
                let seen = std::sync::Arc::clone(&seen);
                async move {
                    let request = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    axum::Json(json!({"models": [{"modelId": format!("machine-model-{request}")}]}))
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut account: Account = serde_json::from_value(json!({
            "id": format!("kiro-machine-change-{}", now_ms()),
            "providerType": "kiro_oauth",
            "authIdentityGeneration": 1,
            "tokenRefreshGeneration": 0,
            "accessToken": "unchanged-token",
            "profile": {
                "authMethod": "social",
                "profileArn": "arn:aws:codewhisperer:us-east-1:123456789012:profile/test",
                "machineId": "machine-a"
            }
        }))
        .unwrap();
        let endpoint = format!("http://{address}/models");
        let http = reqwest::Client::new();
        let first = model_catalog(&http, &account, Some(&endpoint)).await;
        account.profile.as_mut().unwrap()["machineId"] = json!("machine-b");
        let second = model_catalog(&http, &account, Some(&endpoint)).await;

        assert_eq!(first.model_ids().collect::<Vec<_>>(), ["machine-model-1"]);
        assert_eq!(second.model_ids().collect::<Vec<_>>(), ["machine-model-2"]);
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn model_catalog_cache_isolated_by_provider_runtime_scope() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let requests_for_route = std::sync::Arc::clone(&requests);
        let app =
            axum::Router::new().route(
                "/models",
                axum::routing::get(move || {
                    let request =
                        requests_for_route.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    async move {
                        axum::Json(json!({"models": [{"modelId": format!("model-{request}")}]}))
                    }
                }),
            );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let account: Account = serde_json::from_value(json!({
            "id": format!("kiro-runtime-scope-{}", crate::infra::time::now_ms()),
            "providerType": "kiro_oauth",
            "authIdentityGeneration": 3,
            "tokenRefreshGeneration": 5,
            "accessToken": "scope-token",
            "profile": {
                "authMethod": "social",
                "profileArn": "arn:aws:codewhisperer:us-east-1:123456789012:profile/scope"
            }
        }))
        .unwrap();
        let endpoint = format!("http://{address}/models");
        let scope_a = KiroModelCatalogScope::derive("claude", "provider-a", 1, "runtime-a", 0);
        let scope_b = KiroModelCatalogScope::derive("claude", "provider-b", 1, "runtime-b", 0);
        let http = reqwest::Client::new();

        let first_a = model_catalog_scoped(
            &http,
            &account,
            &scope_a,
            Some(&endpoint),
            Duration::from_secs(2),
        )
        .await;
        let first_b = model_catalog_scoped(
            &http,
            &account,
            &scope_b,
            Some(&endpoint),
            Duration::from_secs(2),
        )
        .await;
        let cached_a = model_catalog_scoped(
            &http,
            &account,
            &scope_a,
            Some(&endpoint),
            Duration::from_secs(2),
        )
        .await;

        assert_eq!(first_a.model_ids().collect::<Vec<_>>(), ["model-1"]);
        assert_eq!(first_b.model_ids().collect::<Vec<_>>(), ["model-2"]);
        assert_eq!(cached_a.model_ids().collect::<Vec<_>>(), ["model-1"]);
        assert_eq!(cached_a.source, "kiro_account_cache");
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn malformed_success_does_not_reuse_same_scope_stale_catalog() {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let entered_route = entered.clone();
        let release_route = release.clone();
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let app = axum::Router::new()
            .route(
                "/good",
                axum::routing::get(|| async {
                    axum::Json(json!({"models": [{"modelId": "good-model"}]}))
                }),
            )
            .route(
                "/malformed",
                axum::routing::get(move || {
                    let entered = entered_route.clone();
                    let release = release_route.clone();
                    async move {
                        entered.notify_one();
                        release.notified().await;
                        axum::Json(json!({"unexpected": []}))
                    }
                }),
            )
            .route(
                "/offline",
                axum::routing::get(|| async { axum::http::StatusCode::SERVICE_UNAVAILABLE }),
            );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let account: Account = serde_json::from_value(json!({
            "id": format!("kiro-malformed-scope-{}", crate::infra::time::now_ms()),
            "providerType": "kiro_oauth",
            "authIdentityGeneration": 1,
            "accessToken": "malformed-token",
            "profile": {
                "authMethod": "social",
                "profileArn": "arn:aws:codewhisperer:us-east-1:123456789012:profile/malformed"
            }
        }))
        .unwrap();
        let scope = KiroModelCatalogScope::derive("codex", "provider", 9, "runtime", 0);
        let http = reqwest::Client::new();
        let good = model_catalog_scoped(
            &http,
            &account,
            &scope,
            Some(&format!("http://{address}/good")),
            Duration::from_secs(2),
        )
        .await;
        assert_eq!(good.model_ids().collect::<Vec<_>>(), ["good-model"]);

        let identity =
            crate::domain::providers::kiro::operational_runtime_identity_from_account(&account)
                .unwrap();
        let key = ModelCacheKey {
            app: scope.app.clone(),
            provider_id: scope.provider_id.clone(),
            provider_revision: scope.provider_revision,
            runtime_fingerprint: scope.runtime_fingerprint.clone(),
            account_id: account.id.clone(),
            account_incarnation: scope.account_incarnation,
            auth_identity_generation: account.auth_identity_generation,
            token_refresh_generation: account.token_refresh_generation,
            request_identity_fingerprint: request_identity_fingerprint(
                &account,
                account.access_token.as_deref().unwrap(),
            ),
            profile_scope: identity.profile_arn.unwrap(),
            runtime_region: identity.runtime_region,
        };
        CACHE
            .lock()
            .await
            .models
            .get_mut(&key)
            .unwrap()
            .fetched_at_ms =
            (now_ms().min(i64::MAX as u128) as i64).saturating_sub(MODEL_CACHE_TTL_MS);

        let malformed_url = format!("http://{address}/malformed");
        let malformed = model_catalog_scoped(
            &http,
            &account,
            &scope,
            Some(&malformed_url),
            Duration::from_secs(2),
        );
        let overlapping = async {
            entered.notified().await;
            let url = format!("http://{address}/offline");
            let next =
                model_catalog_scoped(&http, &account, &scope, Some(&url), Duration::from_secs(2));
            tokio::pin!(next);
            assert!(tokio::time::timeout(Duration::from_millis(30), &mut next)
                .await
                .is_err());
            release.notify_one();
            next.await
        };
        let (malformed, offline) = tokio::join!(malformed, overlapping);
        assert!(malformed.descriptors.is_empty());
        assert_eq!(malformed.source, "kiro_model_access_unavailable");
        assert!(!malformed.stale);
        assert_eq!(
            offline.source,
            "kiro_model_discovery_transient_without_cache"
        );
        assert!(offline.descriptors.is_empty());
        assert!(!CACHE.lock().await.models.contains_key(&key));
        server.abort();
    }

    #[tokio::test]
    async fn model_catalog_isolated_by_authoritative_profile_and_fails_closed_when_unresolved() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let requests_for_route = std::sync::Arc::clone(&requests);
        let app = axum::Router::new().route(
            "/models",
            axum::routing::get(move |headers: axum::http::HeaderMap| {
                let requests = std::sync::Arc::clone(&requests_for_route);
                async move {
                    requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let model = match headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                    {
                        Some("Bearer profile-a-token") => "profile-a-model",
                        Some("Bearer profile-b-token") => "profile-b-model",
                        _ => "unexpected-model",
                    };
                    axum::Json(json!({"models": [{"modelId": model}]}))
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let endpoint = format!("http://{address}/models");
        let unique = crate::infra::time::now_ms();
        let account = |profile_id: &str, token: &str| -> Account {
            serde_json::from_value(json!({
                "id": format!("kiro-model-profile-scope-{unique}"),
                "providerType": "kiro_oauth",
                "authIdentityGeneration": 1,
                "accessToken": token,
                "profile": {
                    "authMethod": "idc",
                    "profileArn": format!(
                        "arn:aws:codewhisperer:eu-central-1:123456789012:profile/{profile_id}"
                    ),
                    "profileProvenance": "profile_discovery"
                }
            }))
            .unwrap()
        };
        let http = reqwest::Client::new();

        let profile_a = model_catalog(
            &http,
            &account("profile-a", "profile-a-token"),
            Some(&endpoint),
        )
        .await;
        let profile_b = model_catalog(
            &http,
            &account("profile-b", "profile-b-token"),
            Some(&endpoint),
        )
        .await;
        assert_eq!(
            profile_a.model_ids().collect::<Vec<_>>(),
            ["profile-a-model"]
        );
        assert_eq!(
            profile_b.model_ids().collect::<Vec<_>>(),
            ["profile-b-model"]
        );
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 2);

        let unresolved: Account = serde_json::from_value(json!({
            "id": format!("kiro-model-profile-scope-{unique}"),
            "providerType": "kiro_oauth",
            "authIdentityGeneration": 1,
            "accessToken": "profile-a-token",
            "profile": {
                "authMethod": "idc",
                "runtimeRegion": "eu-central-1",
                "profileProvenance": "profile_resolution_required"
            }
        }))
        .unwrap();
        let catalog = model_catalog(&http, &unresolved, Some(&endpoint)).await;
        assert!(catalog.descriptors.is_empty());
        assert_eq!(catalog.source, "kiro_identity_unresolved");
        assert!(!catalog.stale);
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 2);
        server.abort();
    }

    #[test]
    fn model_profile_fallback_only_accepts_evidenced_status_and_body_pairs() {
        for (status, body) in [
            (reqwest::StatusCode::FORBIDDEN, b"profile denied".as_slice()),
            (
                reqwest::StatusCode::BAD_REQUEST,
                br#"{"message":"Improperly formed request."}"#.as_slice(),
            ),
            (
                reqwest::StatusCode::BAD_REQUEST,
                br#"{"message":"Invalid profileArn."}"#.as_slice(),
            ),
        ] {
            assert!(profile_arn_compatibility_error(status, body));
        }

        for (status, body) in [
            (
                reqwest::StatusCode::BAD_REQUEST,
                b"invalid request".as_slice(),
            ),
            (reqwest::StatusCode::UNAUTHORIZED, b"expired".as_slice()),
            (
                reqwest::StatusCode::TOO_MANY_REQUESTS,
                b"slow down".as_slice(),
            ),
            (
                reqwest::StatusCode::INTERNAL_SERVER_ERROR,
                b"retry later".as_slice(),
            ),
        ] {
            assert!(
                !profile_arn_compatibility_error(status, body),
                "unexpected profile fallback for {status}"
            );
        }
    }

    #[tokio::test]
    async fn discovery_retries_profileless_after_evidenced_bad_request_only() {
        use axum::response::IntoResponse;

        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let observed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed_for_route = std::sync::Arc::clone(&observed);
        let app = axum::Router::new().route(
            "/models",
            axum::routing::get(move |uri: axum::http::Uri| {
                let observed = std::sync::Arc::clone(&observed_for_route);
                async move {
                    let query = uri.query().unwrap_or_default().to_string();
                    observed.lock().unwrap().push(query.clone());
                    if query.contains("profileArn=") {
                        (
                            axum::http::StatusCode::BAD_REQUEST,
                            axum::Json(json!({"message":"Invalid profileArn."})),
                        )
                            .into_response()
                    } else {
                        axum::Json(json!({"models":[{"modelId":"profileless-model"}]}))
                            .into_response()
                    }
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let account: Account = serde_json::from_value(json!({
            "id": format!("kiro-profile-400-fallback-{}", crate::infra::time::now_ms()),
            "providerType": "kiro_oauth",
            "authIdentityGeneration": 1,
            "accessToken": "valid-token",
            "profile": {
                "authMethod": "social",
                "profileArn": "arn:aws:codewhisperer:us-east-1:123456789012:profile/test"
            }
        }))
        .unwrap();
        let catalog = model_catalog(
            &reqwest::Client::new(),
            &account,
            Some(&format!("http://{address}/models?origin=AI_EDITOR")),
        )
        .await;
        assert_eq!(
            catalog.model_ids().collect::<Vec<_>>(),
            ["profileless-model"]
        );
        let observed = observed.lock().unwrap();
        assert_eq!(observed.len(), 2);
        assert!(observed[0].contains("profileArn="));
        assert!(!observed[1].contains("profileArn="));
        drop(observed);
        server.abort();
    }

    #[tokio::test]
    async fn discovery_retries_profileless_only_after_profile_forbidden() {
        use axum::response::IntoResponse;

        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let observed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let observed_for_route = std::sync::Arc::clone(&observed);
        let app = axum::Router::new().route(
            "/models",
            axum::routing::get(move |uri: axum::http::Uri| {
                let observed = std::sync::Arc::clone(&observed_for_route);
                async move {
                    let query = uri.query().unwrap_or_default().to_string();
                    observed.lock().unwrap().push(query.clone());
                    if query.contains("profileArn=") {
                        (
                            axum::http::StatusCode::FORBIDDEN,
                            axum::Json(json!({"message":"profile denied"})),
                        )
                            .into_response()
                    } else {
                        axum::Json(json!({"models":[{"modelId":"profileless-model"}]}))
                            .into_response()
                    }
                }
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let account: Account = serde_json::from_value(json!({
            "id": format!("kiro-profile-fallback-{}", crate::infra::time::now_ms()),
            "providerType": "kiro_oauth",
            "authIdentityGeneration": 1,
            "accessToken": "valid-token",
            "profile": {
                "authMethod": "social",
                "profileArn": "arn:aws:codewhisperer:us-east-1:123456789012:profile/test"
            }
        }))
        .unwrap();
        let catalog = model_catalog(
            &reqwest::Client::new(),
            &account,
            Some(&format!("http://{address}/models?origin=AI_EDITOR")),
        )
        .await;
        assert_eq!(
            catalog.model_ids().collect::<Vec<_>>(),
            ["profileless-model"]
        );
        let observed = observed.lock().unwrap();
        assert_eq!(observed.len(), 2);
        assert!(observed[0].contains("profileArn="));
        assert!(!observed[1].contains("profileArn="));
        server.abort();
    }

    #[tokio::test]
    async fn model_catalog_distinguishes_authoritative_empty_denial_and_transient_failure() {
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let app = axum::Router::new()
            .route(
                "/empty",
                axum::routing::get(|| async { axum::Json(json!({"models": []})) }),
            )
            .route(
                "/denied",
                axum::routing::get(|| async {
                    (
                        axum::http::StatusCode::UNAUTHORIZED,
                        axum::Json(json!({"message": "expired"})),
                    )
                }),
            )
            .route(
                "/transient",
                axum::routing::get(|| async {
                    (
                        axum::http::StatusCode::SERVICE_UNAVAILABLE,
                        axum::Json(json!({"message": "retry later"})),
                    )
                }),
            );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let unique = crate::infra::time::now_ms();
        let account = |suffix: &str| -> Account {
            serde_json::from_value(json!({
                "id": format!("kiro-model-failure-{unique}-{suffix}"),
                "providerType": "kiro_oauth",
                "authIdentityGeneration": 1,
                "accessToken": "valid-token",
                "profile": {
                    "authMethod": "social",
                    "profileArn": "arn:aws:codewhisperer:us-east-1:123456789012:profile/test"
                }
            }))
            .unwrap()
        };
        let http = reqwest::Client::new();

        let empty = model_catalog(
            &http,
            &account("empty"),
            Some(&format!("http://{address}/empty")),
        )
        .await;
        assert!(empty.descriptors.is_empty());
        assert_eq!(empty.source, "kiro_list_available_models");
        assert!(!empty.stale);

        let denied = model_catalog(
            &http,
            &account("denied"),
            Some(&format!("http://{address}/denied")),
        )
        .await;
        assert!(denied.descriptors.is_empty());
        assert_eq!(denied.source, "kiro_model_access_unavailable");
        assert!(!denied.stale);

        let transient = model_catalog(
            &http,
            &account("transient"),
            Some(&format!("http://{address}/transient")),
        )
        .await;
        assert!(transient.descriptors.is_empty());
        assert_eq!(
            transient.source,
            "kiro_model_discovery_transient_without_cache"
        );
        assert!(!transient.stale);
        server.abort();
    }

    #[tokio::test]
    async fn hot_path_ignores_catalog_entries_beyond_the_stale_ttl() {
        let account: Account = serde_json::from_value(json!({
            "id": format!("kiro-expired-cache-{}", crate::infra::time::now_ms()),
            "providerType": "kiro_oauth",
            "authIdentityGeneration": 7,
            "tokenRefreshGeneration": 3,
            "accessToken": "fixture-token",
            "profile": {
                "authMethod": "social",
                "profileArn": "arn:aws:codewhisperer:us-east-1:123456789012:profile/test"
            }
        }))
        .unwrap();
        let identity =
            crate::domain::providers::kiro::operational_runtime_identity_from_account(&account)
                .unwrap();
        let scope = KiroModelCatalogScope::fixture();
        let key = ModelCacheKey {
            app: scope.app.clone(),
            provider_id: scope.provider_id.clone(),
            provider_revision: scope.provider_revision,
            runtime_fingerprint: scope.runtime_fingerprint.clone(),
            account_id: account.id.clone(),
            account_incarnation: scope.account_incarnation,
            auth_identity_generation: account.auth_identity_generation,
            token_refresh_generation: account.token_refresh_generation,
            request_identity_fingerprint: request_identity_fingerprint(
                &account,
                account.access_token.as_deref().unwrap(),
            ),
            profile_scope: identity.profile_arn.unwrap(),
            runtime_region: identity.runtime_region,
        };
        let descriptor = KiroModelDescriptor {
            capabilities: Default::default(),
            model_id: "expired-model".to_string(),
            display_name: None,
            description: None,
            max_input_tokens: None,
            supported_input_types: None,
            max_output_tokens: None,
        };
        CACHE.lock().await.publish_models(
            key,
            &[descriptor],
            (now_ms().min(i64::MAX as u128) as i64).saturating_sub(STALE_MODEL_CACHE_TTL_MS),
        );

        assert_eq!(
            cached_model_descriptor(&account, &scope, "expired-model").await,
            None
        );
    }
}
