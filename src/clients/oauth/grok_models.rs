use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::domain::accounts::store::Account;
use crate::infra::resident_memory::{
    process_resident_memory, ResidentMemoryBudget, ResidentMemoryReservation,
};

pub const GROK_MODELS_URL: &str = "https://cli-chat-proxy.grok.com/v1/models";
const DEFAULT_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CACHE_TTL_SECONDS: u64 = 24 * 60 * 60;
const MAX_STALE_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_MODELS_RESPONSE_BODY_BYTES: usize = 1024 * 1024;
const MAX_CACHED_CATALOGS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct GrokModelCatalogScope {
    pub app: String,
    pub provider_id: String,
    pub provider_revision: u64,
    pub runtime_fingerprint: String,
    pub account_id: String,
    pub account_incarnation: u64,
    pub auth_identity_generation: u64,
    pub token_refresh_generation: u64,
    pub request_identity_fingerprint: [u8; 32],
}

impl GrokModelCatalogScope {
    pub(crate) fn from_account(
        plan: &crate::domain::providers::runtime::ProviderRuntimePlan,
        account: &Account,
        account_incarnation: u64,
    ) -> Option<Self> {
        Some(Self {
            app: plan.provider_key.app.as_str().to_string(),
            provider_id: plan.provider_key.provider_id.clone(),
            provider_revision: plan.provider_revision,
            runtime_fingerprint: plan.runtime_fingerprint.clone(),
            account_id: account.id.clone(),
            account_incarnation,
            auth_identity_generation: account.auth_identity_generation,
            token_refresh_generation: account.token_refresh_generation,
            request_identity_fingerprint: request_identity_fingerprint(account)?,
        })
    }
}

#[derive(Debug, Clone)]
pub struct GrokModelCatalog {
    pub websocket_enabled: bool,
    pub models: Vec<String>,
    pub capabilities: BTreeMap<String, GrokModelCapability>,
    pub source: &'static str,
    pub source_url: String,
    pub stale: bool,
    pub fetched_at_ms: Option<i64>,
    pub request_revision: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GrokModelCapability {
    pub text_output: Option<bool>,
    pub reasoning_efforts: Vec<String>,
    pub default_reasoning_effort: Option<String>,
    pub supports_reasoning_effort: Option<bool>,
    pub context_window: Option<u64>,
    pub max_completion_tokens: Option<u64>,
    pub supports_backend_search: Option<bool>,
}

#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct GrokModelCatalogFailure {
    pub status_code: u16,
    pub retryable: bool,
    message: String,
}

impl GrokModelCatalogFailure {
    pub fn is_unauthorized(&self) -> bool {
        self.status_code == 401
    }

    fn new(status_code: u16, retryable: bool, message: impl Into<String>) -> Self {
        Self {
            status_code,
            retryable,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone)]
struct CachedCatalog {
    models: Arc<Vec<String>>,
    capabilities: Arc<BTreeMap<String, GrokModelCapability>>,
    source_url: Arc<str>,
    etag: Option<Arc<str>>,
    fetched_at: Instant,
    fresh_for: Duration,
    fetched_at_ms: i64,
    request_revision: u64,
    _memory: Option<ResidentMemoryReservation>,
}

fn catalog_retained_bytes(scope: &GrokModelCatalogScope, catalog: &CachedCatalog) -> usize {
    let mut bytes = std::mem::size_of::<(GrokModelCatalogScope, CachedCatalog)>()
        .saturating_add(std::mem::size_of::<usize>() * 2)
        .saturating_mul(12);
    for value in [
        &scope.app,
        &scope.provider_id,
        &scope.runtime_fingerprint,
        &scope.account_id,
    ] {
        bytes = bytes.saturating_add(value.capacity());
    }
    bytes = bytes
        .saturating_add(
            catalog
                .models
                .capacity()
                .saturating_mul(std::mem::size_of::<String>()),
        )
        .saturating_add(catalog.models.iter().map(String::capacity).sum::<usize>())
        .saturating_add(catalog.source_url.len())
        .saturating_add(catalog.etag.as_ref().map_or(0, |value| value.len()))
        .saturating_add(std::mem::size_of::<usize>() * 8);
    for (model, capability) in catalog.capabilities.iter() {
        bytes = bytes
            .saturating_add(
                std::mem::size_of::<(String, GrokModelCapability)>()
                    .saturating_add(std::mem::size_of::<usize>() * 2)
                    .saturating_mul(12),
            )
            .saturating_add(model.capacity())
            .saturating_add(
                capability
                    .reasoning_efforts
                    .capacity()
                    .saturating_mul(std::mem::size_of::<String>()),
            )
            .saturating_add(
                capability
                    .reasoning_efforts
                    .iter()
                    .map(String::capacity)
                    .sum::<usize>(),
            )
            .saturating_add(
                capability
                    .default_reasoning_effort
                    .as_ref()
                    .map_or(0, String::capacity),
            );
    }
    bytes
}

static REQUEST_REVISION: AtomicU64 = AtomicU64::new(1);

pub(crate) fn request_identity_fingerprint(account: &Account) -> Option<[u8; 32]> {
    let bearer = account.access_token.as_deref()?.trim();
    if bearer.is_empty() {
        return None;
    }
    let mut digest = Sha256::new();
    digest.update(b"tokenswitch-client:grok-model-request-identity:v1\0");
    digest.update((bearer.len() as u64).to_be_bytes());
    digest.update(bearer.as_bytes());
    digest.update([u8::from(account.needs_relogin)]);
    Some(digest.finalize().into())
}

fn cache() -> &'static Mutex<BTreeMap<GrokModelCatalogScope, CachedCatalog>> {
    static CACHE: OnceLock<Mutex<BTreeMap<GrokModelCatalogScope, CachedCatalog>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn publish_catalog(
    entries: &mut BTreeMap<GrokModelCatalogScope, CachedCatalog>,
    scope: &GrokModelCatalogScope,
    catalog: CachedCatalog,
) -> Result<bool, GrokModelCatalogFailure> {
    // Both 200 and 304 pass this check while holding the cache lock used by
    // begin_hint_refresh. A changed hint can supersede a GET still on the wire.
    if hint_flights()
        .lock()
        .unwrap()
        .get(scope)
        .is_some_and(|attempt| catalog.request_revision < attempt.minimum_catalog_revision)
    {
        return Ok(false);
    }
    publish_catalog_with_parent(entries, scope, catalog, &process_resident_memory())
}

fn publish_catalog_with_parent(
    entries: &mut BTreeMap<GrokModelCatalogScope, CachedCatalog>,
    scope: &GrokModelCatalogScope,
    mut catalog: CachedCatalog,
    parent: &ResidentMemoryBudget,
) -> Result<bool, GrokModelCatalogFailure> {
    let same_owner = |candidate: &GrokModelCatalogScope| {
        candidate.app == scope.app
            && candidate.provider_id == scope.provider_id
            && candidate.account_id == scope.account_id
    };
    let superseded = entries.iter().any(|(candidate, cached)| {
        let candidate_generation = (
            candidate.account_incarnation,
            candidate.provider_revision,
            candidate.auth_identity_generation,
            candidate.token_refresh_generation,
        );
        let incoming_generation = (
            scope.account_incarnation,
            scope.provider_revision,
            scope.auth_identity_generation,
            scope.token_refresh_generation,
        );
        same_owner(candidate)
            && (candidate_generation > incoming_generation
                || (candidate_generation == incoming_generation
                    && candidate == scope
                    && cached.request_revision > catalog.request_revision))
    });
    if superseded {
        return Ok(false);
    }
    entries.retain(|candidate, _| {
        if !same_owner(candidate) {
            return true;
        }
        let candidate_generation = (
            candidate.account_incarnation,
            candidate.provider_revision,
            candidate.auth_identity_generation,
            candidate.token_refresh_generation,
        );
        let incoming_generation = (
            scope.account_incarnation,
            scope.provider_revision,
            scope.auth_identity_generation,
            scope.token_refresh_generation,
        );
        candidate_generation > incoming_generation
            || (candidate_generation == incoming_generation && candidate != scope)
    });
    if catalog._memory.is_none() {
        catalog._memory = Some(
            parent
                .reserve(catalog_retained_bytes(scope, &catalog))
                .ok_or_else(|| {
                    GrokModelCatalogFailure::new(
                        503,
                        false,
                        "Grok model catalog exceeded local process memory capacity",
                    )
                })?,
        );
    }
    entries.insert(scope.clone(), catalog);
    while entries.len() > MAX_CACHED_CATALOGS {
        let Some(oldest) = entries
            .iter()
            .min_by_key(|(_, cached)| (cached.fetched_at_ms, cached.request_revision))
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        entries.remove(&oldest);
    }
    Ok(true)
}

// The catalog GET is authoritative. The inference header can only schedule a
// revalidation, never supply an If-None-Match value or publish capabilities.
pub(crate) fn next_catalog_revision() -> u64 {
    REQUEST_REVISION.load(Ordering::Relaxed)
}

const HINT_BACKOFF: Duration = Duration::from_secs(60);
const MAX_HINT_FLIGHTS: usize = 8;
struct HintAttempt {
    etag: Box<str>,
    minimum_catalog_revision: u64,
    finished_at: Option<Instant>,
}

impl HintAttempt {
    fn suppresses_refresh(&self) -> bool {
        self.finished_at.is_none_or(|t| t.elapsed() < HINT_BACKOFF)
    }
}

type HintFlights = std::sync::Mutex<BTreeMap<GrokModelCatalogScope, HintAttempt>>;

fn hint_flights() -> &'static HintFlights {
    static FLIGHTS: OnceLock<HintFlights> = OnceLock::new();
    FLIGHTS.get_or_init(Default::default)
}

pub(crate) struct HintFlight(GrokModelCatalogScope);

impl Drop for HintFlight {
    fn drop(&mut self) {
        if let Some(slot) = hint_flights().lock().unwrap().get_mut(&self.0) {
            slot.finished_at = Some(Instant::now());
        }
    }
}

pub(crate) async fn begin_hint_refresh(
    scope: &GrokModelCatalogScope,
    revision: u64,
    hint: &str,
) -> Option<HintFlight> {
    let hint = hint.trim();
    if hint.is_empty()
        || hint.len() > 256
        || hint == "*"
        || !hint.bytes().all(|b| b.is_ascii_graphic())
    {
        return None;
    }
    let mut entries = cache().lock().await;
    let cached = entries.get_mut(scope);
    if cached
        .as_ref()
        .is_some_and(|c| c.request_revision >= revision)
    {
        return None;
    }
    let mut flights = hint_flights().lock().unwrap();
    if let Some(previous) = flights.get_mut(scope).filter(|a| a.suppresses_refresh()) {
        if previous.etag.as_ref() != hint && revision >= previous.minimum_catalog_revision {
            previous.etag = hint.into();
            previous.minimum_catalog_revision = revision;
            if let Some(cached) = cached.filter(|c| c.etag.as_deref() != Some(hint)) {
                cached.fresh_for = Duration::ZERO;
            }
        }
        return None;
    }
    if let Some(cached) = cached {
        if cached.etag.as_deref() == Some(hint) {
            return None;
        }
        cached.fresh_for = Duration::ZERO;
    }
    flights.retain(|_, attempt| attempt.suppresses_refresh());
    if flights.len() >= MAX_CACHED_CATALOGS
        || flights.values().filter(|a| a.finished_at.is_none()).count() >= MAX_HINT_FLIGHTS
    {
        return None;
    }
    flights.insert(
        scope.clone(),
        HintAttempt {
            etag: hint.into(),
            minimum_catalog_revision: revision,
            finished_at: None,
        },
    );
    Some(HintFlight(scope.clone()))
}

pub(crate) async fn refresh_from_hint(
    http: &reqwest::Client,
    scope: &GrokModelCatalogScope,
    token: &str,
    url: &str,
) {
    let _ = fetch_catalog_inner(
        http,
        scope,
        token,
        url,
        cache_ttl(),
        DEFAULT_REQUEST_TIMEOUT,
        true,
    )
    .await;
}

pub async fn catalog_revision_is_current(scope: &GrokModelCatalogScope, revision: u64) -> bool {
    cache()
        .lock()
        .await
        .get(scope)
        .is_some_and(|cached| cached.request_revision == revision)
}

pub async fn fresh_grok_model_capability(
    scope: &GrokModelCatalogScope,
    model: &str,
) -> Option<GrokModelCapability> {
    let entries = cache().lock().await;
    let cached = entries.get(scope)?;
    if cached.fetched_at.elapsed() >= cached.fresh_for {
        return None;
    }
    cached.capabilities.get(model).cloned()
}

pub async fn grok_model_catalog(
    http: &reqwest::Client,
    scope: &GrokModelCatalogScope,
    access_token: &str,
    timeout: Duration,
) -> Result<GrokModelCatalog, GrokModelCatalogFailure> {
    fetch_catalog(
        http,
        scope,
        access_token,
        GROK_MODELS_URL,
        cache_ttl(),
        timeout,
    )
    .await
}

#[cfg(test)]
pub(crate) async fn grok_model_catalog_at_test_url(
    http: &reqwest::Client,
    scope: &GrokModelCatalogScope,
    access_token: &str,
    url: &str,
    timeout: Duration,
) -> Result<GrokModelCatalog, GrokModelCatalogFailure> {
    fetch_catalog(http, scope, access_token, url, cache_ttl(), timeout).await
}

async fn fetch_catalog(
    http: &reqwest::Client,
    scope: &GrokModelCatalogScope,
    access_token: &str,
    url: &str,
    ttl: Duration,
    timeout: Duration,
) -> Result<GrokModelCatalog, GrokModelCatalogFailure> {
    fetch_catalog_inner(http, scope, access_token, url, ttl, timeout, false).await
}

pub(crate) async fn refresh_model_menu(
    http: &reqwest::Client,
    scope: &GrokModelCatalogScope,
    access_token: &str,
    timeout: Duration,
) -> Result<GrokModelCatalog, GrokModelCatalogFailure> {
    fetch_catalog_inner(
        http,
        scope,
        access_token,
        GROK_MODELS_URL,
        cache_ttl(),
        timeout,
        true,
    )
    .await
}

#[derive(Clone, Copy)]
struct RefreshResult {
    revision: u64,
    outcome: &'static str,
    status: Option<u16>,
    at: i64,
}

fn refresh_results() -> &'static Mutex<BTreeMap<[u8; 32], RefreshResult>> {
    static RESULTS: OnceLock<Mutex<BTreeMap<[u8; 32], RefreshResult>>> = OnceLock::new();
    RESULTS.get_or_init(Default::default)
}

fn result_key(scope: &GrokModelCatalogScope) -> [u8; 32] {
    let mut hash = Sha256::new();
    for field in [
        &scope.app,
        &scope.provider_id,
        &scope.runtime_fingerprint,
        &scope.account_id,
    ] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field.as_bytes());
    }
    for generation in [
        scope.account_incarnation,
        scope.provider_revision,
        scope.auth_identity_generation,
        scope.token_refresh_generation,
    ] {
        hash.update(generation.to_be_bytes());
    }
    hash.update(scope.request_identity_fingerprint);
    hash.finalize().into()
}

/// Read-only projection: a stale catalog cannot assert model availability.
pub(crate) async fn diagnostics(scope: &GrokModelCatalogScope, mapped: Option<&str>) -> Value {
    let result = refresh_results()
        .lock()
        .await
        .get(&result_key(scope))
        .copied();
    let entries = cache().lock().await;
    let cached = entries.get(scope);
    let fresh = cached.filter(|c| c.fetched_at.elapsed() < c.fresh_for);
    let model = mapped.map(crate::domain::providers::model_routing::normalize_grok_model);
    let available = model
        .as_ref()
        .and_then(|id| fresh.map(|c| c.models.contains(id)));
    let capability = model.as_ref().and_then(|id| fresh?.capabilities.get(id));
    serde_json::json!({
        "state":if fresh.is_some(){"fresh"}else if cached.is_some(){"stale"}else{"missing"},
        "fetchedAtMs":cached.map(|c|c.fetched_at_ms),"modelCount":cached.map(|c|c.models.len()),
        "lastRefresh":result.map(|r|serde_json::json!({"result":r.outcome,"status":r.status,"atMs":r.at})),
        "configuredModel":mapped,"effectiveModel":model,"modelAvailable":available,
        "mappingMismatch":available==Some(false),
        "capabilities":capability.map(|c|serde_json::json!({"contextWindow":c.context_window,"maxOutputTokens":c.max_completion_tokens,
            "reasoningEfforts":c.reasoning_efforts,"reasoningDefault":c.default_reasoning_effort,"supportsBackendSearch":c.supports_backend_search}))
    })
}

async fn fetch_catalog_inner(
    http: &reqwest::Client,
    scope: &GrokModelCatalogScope,
    access_token: &str,
    url: &str,
    ttl: Duration,
    timeout: Duration,
    force_refresh: bool,
) -> Result<GrokModelCatalog, GrokModelCatalogFailure> {
    let revision = REQUEST_REVISION.fetch_add(1, Ordering::Relaxed);
    let result = fetch_catalog_attempt(
        http,
        scope,
        access_token,
        url,
        ttl,
        timeout,
        force_refresh,
        revision,
    )
    .await;
    let (outcome, status) = match &result {
        Ok(c) if c.source == "cache_fresh" => return result,
        Ok(c) => (c.source, None),
        Err(e) => ("failed", Some(e.status_code)),
    };
    let mut results = refresh_results().lock().await;
    let key = result_key(scope);
    if results.get(&key).is_none_or(|old| old.revision < revision) {
        results.insert(
            key,
            RefreshResult {
                revision,
                outcome,
                status,
                at: chrono::Utc::now().timestamp_millis(),
            },
        );
        if results.len() > MAX_CACHED_CATALOGS {
            if let Some(key) = results
                .iter()
                .min_by_key(|(_, v)| v.revision)
                .map(|(k, _)| *k)
            {
                results.remove(&key);
            }
        }
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn fetch_catalog_attempt(
    http: &reqwest::Client,
    scope: &GrokModelCatalogScope,
    access_token: &str,
    url: &str,
    ttl: Duration,
    timeout: Duration,
    force_refresh: bool,
    request_revision: u64,
) -> Result<GrokModelCatalog, GrokModelCatalogFailure> {
    let access_token = access_token.trim();
    if access_token.is_empty() {
        return Err(GrokModelCatalogFailure::new(
            401,
            false,
            "bound Grok account has no access token",
        ));
    }
    let previous = cache().lock().await.get(scope).cloned();
    if let Some(cached) = previous.as_ref() {
        if !force_refresh && cached.fetched_at.elapsed() < ttl.min(cached.fresh_for) {
            crate::metrics::record_grok_model_catalog("cache_fresh");
            return Ok(catalog_from_cache(cached, "cache_fresh", false));
        }
    }

    let (version, user_agent, mode) = crate::domain::grok_cli::inference_identity();
    crate::domain::grok_cli::trace_outbound("models", url, Some(&version));
    let mut request = http
        .get(url)
        .timeout(if timeout.is_zero() {
            DEFAULT_REQUEST_TIMEOUT
        } else {
            timeout
        })
        .bearer_auth(access_token)
        .header("Accept", "application/json")
        .header("User-Agent", user_agent)
        .header(
            "x-xai-token-auth",
            crate::domain::grok_cli::GROK_CLI_TOKEN_AUTH,
        )
        .header(
            "x-grok-client-identifier",
            crate::domain::grok_cli::GROK_CLI_CLIENT_IDENTIFIER,
        )
        .header("x-grok-client-version", version)
        .header("x-authenticateresponse", "authenticate-response");
    if let Some(mode) = mode {
        request = request.header("x-grok-client-mode", mode);
    }
    if let Some(etag) = previous.as_ref().and_then(|cached| cached.etag.as_deref()) {
        request = request.header(reqwest::header::IF_NONE_MATCH, etag);
    }

    let response = match request.send().await.map_err(reqwest::Error::without_url) {
        Ok(response) => response,
        Err(error) => {
            tracing::warn!(error = %error, "fetch Grok model catalog failed");
            return stale_or_failure(
                previous.as_ref(),
                502,
                true,
                "Grok model catalog request failed",
            );
        }
    };
    let status = response.status();
    if status == reqwest::StatusCode::NOT_MODIFIED {
        let Some(mut cached) = previous.filter(|c| {
            c.etag.as_deref().is_some_and(|sent| {
                response
                    .headers()
                    .get(reqwest::header::ETAG)
                    .is_none_or(|tag| {
                        tag.to_str().is_ok_and(|v| {
                            v.trim().trim_start_matches("W/") == sent.trim_start_matches("W/")
                        })
                    })
            })
        }) else {
            return Err(GrokModelCatalogFailure::new(
                502,
                false,
                "Grok model catalog returned 304 without a matching scoped validator",
            ));
        };
        cached.fetched_at = Instant::now();
        cached.fetched_at_ms = chrono::Utc::now().timestamp_millis();
        cached.fresh_for = ttl;
        cached.request_revision = request_revision;
        let result = catalog_from_cache(&cached, "upstream_not_modified", false);
        let mut entries = cache().lock().await;
        if !publish_catalog(&mut entries, scope, cached)? {
            return Err(GrokModelCatalogFailure::new(
                409,
                false,
                "Grok model discovery was superseded",
            ));
        }
        crate::metrics::record_grok_model_catalog("upstream_not_modified");
        return Ok(result);
    }
    if !status.is_success() {
        let status_code = status.as_u16();
        let retryable = status_code == 408 || status_code == 429 || status_code >= 500;
        tracing::warn!(status = %status, "fetch Grok model catalog failed");
        if retryable {
            return stale_or_failure(
                previous.as_ref(),
                status_code,
                true,
                format!("Grok model catalog returned HTTP {status_code}"),
            );
        }
        let mut response = response;
        let detail = crate::infra::http::read_response_body_limited(&mut response, 16384)
            .await
            .ok()
            .and_then(|body| crate::domain::grok_cli::version_rejection(&body));
        let message = format!("Grok model catalog returned HTTP {status_code}");
        return Err(GrokModelCatalogFailure::new(
            status_code,
            false,
            detail
                .map(|detail| format!("{message}. {detail}"))
                .unwrap_or(message),
        ));
    }

    let mut response = response;
    let etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let body = match crate::infra::http::read_response_body_limited(
        &mut response,
        MAX_MODELS_RESPONSE_BODY_BYTES,
    )
    .await
    {
        Ok(body) => body,
        Err(crate::infra::http::BoundedResponseBodyError::Request(error)) => {
            tracing::warn!(error = %error, "read Grok model catalog failed");
            return stale_or_failure(
                previous.as_ref(),
                502,
                true,
                "Grok model catalog response read failed",
            );
        }
        Err(error @ crate::infra::http::BoundedResponseBodyError::TooLarge { .. }) => {
            return Err(GrokModelCatalogFailure::new(
                502,
                false,
                format!("Grok model catalog response was invalid: {error}"),
            ));
        }
    };
    let raw = serde_json::from_slice::<Value>(&body).map_err(|error| {
        GrokModelCatalogFailure::new(
            502,
            false,
            format!("Grok model catalog JSON was invalid: {error}"),
        )
    })?;
    let parsed =
        parse_catalog(&raw).map_err(|message| GrokModelCatalogFailure::new(502, false, message))?;
    let models = parsed.models;
    let capabilities = parsed.capabilities;
    let fetched_at_ms = chrono::Utc::now().timestamp_millis();
    let source_url = url.to_string();
    {
        let mut entries = cache().lock().await;
        if !publish_catalog(
            &mut entries,
            scope,
            CachedCatalog {
                models: Arc::new(models.clone()),
                capabilities: Arc::new(capabilities.clone()),
                source_url: source_url.clone().into(),
                etag: etag.map(Into::into),
                fetched_at: Instant::now(),
                fresh_for: ttl,
                fetched_at_ms,
                request_revision,
                _memory: None,
            },
        )? {
            return Err(GrokModelCatalogFailure::new(
                409,
                false,
                "Grok model discovery was superseded",
            ));
        }
    }
    crate::metrics::record_grok_model_catalog("upstream");
    Ok(GrokModelCatalog {
        websocket_enabled: false,
        models,
        capabilities,
        source: "upstream",
        source_url,
        stale: false,
        fetched_at_ms: Some(fetched_at_ms),
        request_revision,
    })
}

fn stale_or_failure(
    cached: Option<&CachedCatalog>,
    status_code: u16,
    retryable: bool,
    message: impl Into<String>,
) -> Result<GrokModelCatalog, GrokModelCatalogFailure> {
    if retryable {
        if let Some(cached) = cached.filter(|cached| cached.fetched_at.elapsed() <= MAX_STALE_AGE) {
            crate::metrics::record_grok_model_catalog("last_known_good");
            return Ok(catalog_from_cache(cached, "last_known_good", true));
        }
    }
    Err(GrokModelCatalogFailure::new(
        status_code,
        retryable,
        message,
    ))
}

fn catalog_from_cache(
    cached: &CachedCatalog,
    source: &'static str,
    stale: bool,
) -> GrokModelCatalog {
    GrokModelCatalog {
        websocket_enabled: false,
        models: cached.models.as_ref().clone(),
        capabilities: cached.capabilities.as_ref().clone(),
        source,
        source_url: cached.source_url.to_string(),
        stale,
        fetched_at_ms: Some(cached.fetched_at_ms),
        request_revision: cached.request_revision,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedCatalog {
    models: Vec<String>,
    capabilities: BTreeMap<String, GrokModelCapability>,
}

fn parse_catalog(raw: &Value) -> Result<ParsedCatalog, String> {
    if !raw["error"].is_null()
        || raw["type"] == "error"
        || raw["object"] == "error"
        || raw["success"] == false
    {
        return Err("Grok model catalog returned an error envelope".into());
    }
    // Build has no verified continuation request contract. Never publish a partial
    // page as the entire account's catalog or send its credential to a supplied URL.
    for page in [Some(raw), raw.get("pagination"), raw.get("links")]
        .into_iter()
        .flatten()
    {
        if ["has_more", "hasMore"]
            .iter()
            .any(|key| page.get(*key).is_some_and(|v| v != false))
            || [
                "next",
                "next_page",
                "nextPage",
                "next_cursor",
                "nextCursor",
                "next_page_token",
                "nextPageToken",
            ]
            .iter()
            .any(|key| {
                page.get(*key).is_some_and(|v| {
                    !v.is_null() && v.as_str() != Some("") && v.as_bool() != Some(false)
                })
            })
        {
            return Err("Grok model catalog contains an unverified continuation".into());
        }
    }
    let values = raw
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| raw.get("models").and_then(Value::as_array))
        .ok_or_else(|| "Grok model catalog omitted the data/models array".to_string())?;
    let mut capabilities = BTreeMap::new();
    let mut denied = std::collections::BTreeSet::new();
    for value in values {
        let id = value
            .as_str()
            .or_else(|| value.get("id").and_then(Value::as_str))
            .or_else(|| value.get("model").and_then(Value::as_str))
            .or_else(|| value.get("modelId").and_then(Value::as_str))
            .or_else(|| value.get("name").and_then(Value::as_str))
            .or_else(|| value.pointer("/_meta/model").and_then(Value::as_str))
            .or_else(|| value.pointer("/_meta/modelId").and_then(Value::as_str))
            .and_then(normalize_model_id);
        if !crate::domain::providers::model_catalog::enabled(value)
            || value.pointer("/_meta/hidden").and_then(Value::as_bool) == Some(true)
        {
            if let Some(id) = id {
                capabilities.remove(&id);
                denied.insert(id);
            }
            continue;
        }
        let id = id.ok_or_else(|| "Grok model catalog contains an invalid model ID".to_string())?;
        if denied.contains(&id) {
            continue;
        }
        let capability = parse_model_capability(value);
        if capabilities
            .insert(id, capability.clone())
            .is_some_and(|previous| previous != capability)
        {
            return Err("Grok model catalog contains conflicting entries for one model".into());
        }
    }
    Ok(ParsedCatalog {
        models: capabilities.keys().cloned().collect(),
        capabilities,
    })
}

#[cfg(test)]
fn parse_models(raw: &Value) -> Result<Vec<String>, String> {
    parse_catalog(raw).map(|catalog| catalog.models)
}

fn parse_model_capability(value: &Value) -> GrokModelCapability {
    let Some(object) = value.as_object() else {
        return GrokModelCapability::default();
    };
    let reasoning_entries = object
        .get("reasoning_efforts")
        .or_else(|| object.get("reasoningEfforts"))
        .and_then(Value::as_array);
    let mut reasoning_efforts = Vec::new();
    let mut menu_default = None;
    if let Some(entries) = reasoning_entries {
        for entry in entries {
            let (candidate, is_default) = match entry {
                Value::String(value) => (Some(value.as_str()), false),
                Value::Object(object) => (
                    object.get("value").and_then(Value::as_str),
                    object.get("default").and_then(Value::as_bool) == Some(true),
                ),
                _ => (None, false),
            };
            let Some(effort) = candidate.and_then(normalize_reasoning_effort) else {
                continue;
            };
            if !reasoning_efforts.contains(&effort) {
                reasoning_efforts.push(effort.clone());
            }
            if is_default && menu_default.is_none() {
                menu_default = Some(effort);
            }
        }
    }
    let default_reasoning_effort = menu_default
        .or_else(|| {
            object
                .get("reasoning_effort")
                .or_else(|| object.get("reasoningEffort"))
                .and_then(Value::as_str)
                .and_then(normalize_reasoning_effort)
        })
        .filter(|effort| reasoning_efforts.contains(effort));

    GrokModelCapability {
        text_output: crate::domain::providers::model_catalog::text_output(value),
        reasoning_efforts,
        default_reasoning_effort,
        supports_reasoning_effort: optional_bool(
            object,
            "supports_reasoning_effort",
            "supportsReasoningEffort",
        ),
        context_window: optional_u64(object, "context_window", "contextWindow"),
        max_completion_tokens: optional_u64(object, "max_completion_tokens", "maxCompletionTokens"),
        supports_backend_search: optional_bool(
            object,
            "supports_backend_search",
            "supportsBackendSearch",
        ),
    }
}

fn optional_bool(
    object: &serde_json::Map<String, Value>,
    snake_case: &str,
    camel_case: &str,
) -> Option<bool> {
    object
        .get(snake_case)
        .or_else(|| object.get(camel_case))
        .and_then(Value::as_bool)
}

fn optional_u64(
    object: &serde_json::Map<String, Value>,
    snake_case: &str,
    camel_case: &str,
) -> Option<u64> {
    object
        .get(snake_case)
        .or_else(|| object.get(camel_case))
        .and_then(Value::as_u64)
}

fn normalize_reasoning_effort(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    matches!(
        value.as_str(),
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
    )
    .then_some(value)
}

fn normalize_model_id(value: &str) -> Option<String> {
    let value = value.trim().strip_prefix("models/").unwrap_or(value.trim());
    if value.is_empty()
        || value.len() > 256
        || value
            .bytes()
            .any(|byte| !(byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')))
    {
        return None;
    }
    Some(crate::domain::providers::model_routing::normalize_grok_model(value))
}

fn cache_ttl() -> Duration {
    std::env::var("TOKENSWITCH_GROK_MODELS_TTL_SECONDS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(|seconds| Duration::from_secs(seconds.clamp(1, MAX_CACHE_TTL_SECONDS)))
        .unwrap_or(DEFAULT_CACHE_TTL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn scope(name: impl Into<String>, generation: u64) -> GrokModelCatalogScope {
        let name = name.into();
        GrokModelCatalogScope {
            app: "codex".to_string(),
            provider_id: format!("provider-{name}"),
            provider_revision: 1,
            runtime_fingerprint: format!("runtime-{name}"),
            account_id: format!("account-{name}"),
            account_incarnation: 1,
            auth_identity_generation: generation,
            token_refresh_generation: 0,
            request_identity_fingerprint: [1; 32],
        }
    }

    fn resident_catalog() -> CachedCatalog {
        CachedCatalog {
            models: Arc::new(vec!["grok-resident-model".into()]),
            capabilities: Arc::new(BTreeMap::new()),
            source_url: "https://example.test/models".into(),
            etag: Some("etag-resident".into()),
            fetched_at: Instant::now(),
            fresh_for: DEFAULT_CACHE_TTL,
            fetched_at_ms: 1,
            request_revision: 1,
            _memory: None,
        }
    }

    #[tokio::test]
    async fn grok_diagnostics_isolate_credentials_and_never_assert_stale_availability() {
        let key = scope("diagnostic-projection", 1);
        let model = Some("grok-resident-model");
        assert_eq!(diagnostics(&key, model).await["state"], "missing");
        cache().lock().await.insert(key.clone(), resident_catalog());
        let fresh = diagnostics(&key, model).await;
        assert_eq!(fresh["modelAvailable"], true);
        assert_eq!(
            diagnostics(&key, Some("grok-missing")).await["mappingMismatch"],
            true
        );
        cache().lock().await.get_mut(&key).unwrap().fresh_for = Duration::ZERO;
        refresh_results().lock().await.insert(
            result_key(&key),
            RefreshResult {
                revision: 1,
                outcome: "failed",
                status: Some(503),
                at: 42,
            },
        );
        let stale = diagnostics(&key, model).await;
        assert_eq!(stale["state"], "stale");
        assert!(stale["modelAvailable"].is_null());
        assert_eq!(stale["mappingMismatch"], false);
        assert_eq!(stale["lastRefresh"]["status"], 503);
        let mut rotated = key.clone();
        rotated.request_identity_fingerprint = [2; 32];
        assert!(diagnostics(&rotated, model).await["lastRefresh"].is_null());
        cache().lock().await.remove(&key);
        refresh_results().lock().await.remove(&result_key(&key));
    }

    #[test]
    fn grok_r4_catalog_snapshot_shares_payload_and_retains_its_resident_owner() {
        let parent = ResidentMemoryBudget::new(None);
        let scope = scope("resident-catalog", 1);
        let mut entries = BTreeMap::new();
        assert!(
            publish_catalog_with_parent(&mut entries, &scope, resident_catalog(), &parent).unwrap()
        );
        let held = entries.get(&scope).unwrap().clone();
        let used = parent.snapshot().used_bytes;
        assert!(used > 0);
        assert!(Arc::ptr_eq(&held.models, &entries[&scope].models));
        assert!(Arc::ptr_eq(
            &held.capabilities,
            &entries[&scope].capabilities
        ));
        drop(entries);
        assert_eq!(parent.snapshot().used_bytes, used);
        drop(held);
        assert_eq!(parent.snapshot().used_bytes, 0);
    }

    #[test]
    fn grok_r4_catalog_capacity_rejection_removes_superseded_authorization() {
        let parent = ResidentMemoryBudget::new(None);
        let scope = scope("capacity-catalog", 1);
        let mut entries = BTreeMap::new();
        assert!(
            publish_catalog_with_parent(&mut entries, &scope, resident_catalog(), &parent).unwrap()
        );
        parent.configure_limit(Some(0));
        let error = publish_catalog_with_parent(&mut entries, &scope, resident_catalog(), &parent)
            .unwrap_err();
        assert_eq!(error.status_code, 503);
        assert!(!error.is_unauthorized());
        assert!(!error.retryable);
        assert!(entries.is_empty());
        assert_eq!(parent.snapshot().used_bytes, 0);
    }

    #[test]
    fn catalog_publication_prioritizes_account_lifecycle_over_request_order() {
        let old = scope("publication-order", 1);
        let refreshed = GrokModelCatalogScope {
            token_refresh_generation: 2,
            ..old.clone()
        };
        let recreated = GrokModelCatalogScope {
            account_incarnation: 2,
            ..old.clone()
        };
        let cached = |revision| CachedCatalog {
            models: Arc::new(vec!["model".to_string()]),
            capabilities: Arc::new(BTreeMap::new()),
            source_url: "https://example.test/models".into(),
            etag: None,
            fetched_at: Instant::now(),
            fresh_for: DEFAULT_CACHE_TTL,
            fetched_at_ms: 1,
            request_revision: revision,
            _memory: None,
        };
        let mut entries = BTreeMap::new();
        assert!(publish_catalog(&mut entries, &refreshed, cached(2)).unwrap());
        assert!(!publish_catalog(&mut entries, &old, cached(100)).unwrap());
        assert!(publish_catalog(&mut entries, &recreated, cached(1)).unwrap());
        assert!(!publish_catalog(&mut entries, &refreshed, cached(200)).unwrap());
        assert!(!publish_catalog(&mut entries, &recreated, cached(0)).unwrap());
        assert!(publish_catalog(&mut entries, &recreated, cached(3)).unwrap());
        assert_eq!(entries.len(), 1);
        assert_eq!(entries.get(&recreated).unwrap().request_revision, 3);
        let updated_provider = GrokModelCatalogScope {
            provider_revision: 2,
            ..recreated.clone()
        };
        assert!(publish_catalog(&mut entries, &updated_provider, cached(4)).unwrap());
        assert!(!publish_catalog(&mut entries, &recreated, cached(1000)).unwrap());
        assert!(entries.contains_key(&updated_provider));
    }

    #[test]
    fn same_generation_bearers_keep_separate_bounded_catalog_entries() {
        let first = scope("bearer-isolation", 1);
        let second = GrokModelCatalogScope {
            request_identity_fingerprint: [2; 32],
            ..first.clone()
        };
        let cached = |revision: u64| CachedCatalog {
            models: Arc::new(vec![format!("model-{revision}")]),
            capabilities: Arc::new(BTreeMap::new()),
            source_url: "https://example.test/models".into(),
            etag: None,
            fetched_at: Instant::now(),
            fresh_for: DEFAULT_CACHE_TTL,
            fetched_at_ms: revision as i64,
            request_revision: revision,
            _memory: None,
        };
        let mut entries = BTreeMap::new();
        assert!(publish_catalog(&mut entries, &first, cached(1)).unwrap());
        assert!(publish_catalog(&mut entries, &second, cached(2)).unwrap());
        assert_eq!(entries.len(), 2);
        assert!(entries.contains_key(&first));
        assert!(entries.contains_key(&second));
        assert!(publish_catalog(&mut entries, &first, cached(3)).unwrap());
        assert!(entries.contains_key(&second));
        for index in 3..=MAX_CACHED_CATALOGS + 1 {
            let variant = GrokModelCatalogScope {
                request_identity_fingerprint: [index as u8; 32],
                ..first.clone()
            };
            assert!(publish_catalog(&mut entries, &variant, cached(index as u64 + 1)).unwrap());
        }
        assert_eq!(entries.len(), MAX_CACHED_CATALOGS);
        assert!(!entries.contains_key(&second));
    }

    #[test]
    fn request_identity_fingerprint_tracks_bearer_and_relogin_without_exposing_token() {
        let mut account: Account = serde_json::from_value(serde_json::json!({
            "id":"grok-fingerprint-account",
            "providerType":"grok_oauth",
            "accessToken":"grok-secret-a"
        }))
        .unwrap();
        let original = request_identity_fingerprint(&account).unwrap();
        account.access_token = Some("grok-secret-b".into());
        assert_ne!(request_identity_fingerprint(&account).unwrap(), original);
        account.access_token = Some("grok-secret-a".into());
        account.needs_relogin = true;
        assert_ne!(request_identity_fingerprint(&account).unwrap(), original);
        account.access_token = None;
        assert_eq!(request_identity_fingerprint(&account), None);
    }

    #[tokio::test]
    async fn late_old_token_catalog_cannot_evict_new_token_capabilities() {
        use std::sync::Arc;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let old_started = Arc::new(tokio::sync::Notify::new());
        let release_old = Arc::new(tokio::sync::Notify::new());
        let old_started_route = Arc::clone(&old_started);
        let release_old_route = Arc::clone(&release_old);
        let app = axum::Router::new().route(
            "/v1/models",
            axum::routing::get(move |headers: axum::http::HeaderMap| {
                let old_started = Arc::clone(&old_started_route);
                let release_old = Arc::clone(&release_old_route);
                async move {
                    if headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        == Some("Bearer old-token")
                    {
                        old_started.notify_one();
                        release_old.notified().await;
                        axum::Json(serde_json::json!({"data":[{"id":"old-model"}]}))
                    } else {
                        axum::Json(serde_json::json!({"data":[{"id":"new-model"}]}))
                    }
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let url = format!("http://{address}/v1/models");
        let client = reqwest::Client::new();
        let old = scope(address.port().to_string(), 1);
        let new = GrokModelCatalogScope {
            token_refresh_generation: 1,
            ..old.clone()
        };
        let old_client = client.clone();
        let old_url = url.clone();
        let old_task = tokio::spawn(async move {
            fetch_catalog(
                &old_client,
                &old,
                "old-token",
                &old_url,
                DEFAULT_CACHE_TTL,
                DEFAULT_REQUEST_TIMEOUT,
            )
            .await
        });
        old_started.notified().await;
        let published = fetch_catalog(
            &client,
            &new,
            "new-token",
            &url,
            DEFAULT_CACHE_TTL,
            DEFAULT_REQUEST_TIMEOUT,
        )
        .await
        .unwrap();
        assert_eq!(published.models, ["new-model"]);
        release_old.notify_one();
        assert_eq!(old_task.await.unwrap().unwrap_err().status_code, 409);
        assert!(fresh_grok_model_capability(&new, "new-model")
            .await
            .is_some());
        server.abort();
    }

    #[test]
    fn parses_known_model_shapes_hides_entries_and_preserves_identifier_priority() {
        assert_eq!(
            parse_models(&serde_json::json!({
                "data": [
                    {"id": "grok-b", "model": "ignored-model", "name": "ignored-name"},
                    {"name": "models/grok-a"},
                    {"model": "grok-c"},
                    {"modelId": "grok-d"},
                    {"_meta": {"model": "grok-e"}},
                    {"_meta": {"modelId": "models/grok-f"}},
                    {"id": "hidden-top", "hidden": true},
                    {"id": "hidden-meta", "_meta": {"hidden": true}},
                    "grok-b"
                ]
            }))
            .unwrap(),
            vec!["grok-a", "grok-b", "grok-c", "grok-d", "grok-e", "grok-f"]
        );
        assert!(parse_models(&serde_json::json!({"models": []}))
            .unwrap()
            .is_empty());
        assert!(parse_models(&serde_json::json!({"object": "list"})).is_err());
    }

    #[test]
    fn incomplete_and_ambiguous_catalogs_never_replace_the_bound_snapshot() {
        for raw in [
            serde_json::json!({"data":[],"error":{"message":"failed"}}),
            serde_json::json!({"data":["grok-a"],"has_more":true,"last_id":"grok-a"}),
            serde_json::json!({"data":["grok-a"],"pagination":{"nextCursor":"opaque"}}),
            serde_json::json!({"data":[{}]}),
            serde_json::json!({"data":[{"id":"bad model"}]}),
            serde_json::json!({"data":[{"id":"grok-a","context_window":100},{"id":"grok-a","context_window":200}]}),
        ] {
            assert!(parse_catalog(&raw).is_err(), "{raw}");
        }
        assert!(
            parse_catalog(&serde_json::json!({"data":[],"has_more":false}))
                .unwrap()
                .models
                .is_empty()
        );
    }

    #[test]
    fn grok_denials_win_duplicate_order_and_output_declarations_are_retained() {
        let catalog = parse_catalog(&serde_json::json!({
            "data": [
                {"id":"a","enabled":false},{"id":"a"},
                {"id":"b"},{"id":"b","disabled":true},
                {"id":"opaque","outputModalities":["TEXT"]},
                {"id":"grok-text","type":"embedding"}
            ]
        }))
        .unwrap();
        assert_eq!(catalog.models, ["grok-text", "opaque"]);
        assert_eq!(catalog.capabilities["opaque"].text_output, Some(true));
        assert_eq!(catalog.capabilities["grok-text"].text_output, Some(false));
    }

    #[test]
    fn parses_scoped_capability_menu_without_losing_order_or_explicit_zeroes() {
        let parsed = parse_catalog(&serde_json::json!({
            "data": [
                {
                    "id": "grok-4.7",
                    "reasoning_efforts": [
                        {"value": "XHIGH", "default": false},
                        "minimal",
                        {"value": "high", "default": true},
                        {"value": "xhigh", "default": true},
                        {"value": "future"},
                        {"label": "missing value"}
                    ],
                    "reasoning_effort": "low",
                    "supports_reasoning_effort": false,
                    "context_window": 0,
                    "max_completion_tokens": 0,
                    "supports_backend_search": false
                },
                {
                    "id": "grok-missing",
                    "reasoningEfforts": ["low", {"value": "max"}],
                    "reasoningEffort": "unknown",
                    "contextWindow": 500000,
                    "maxCompletionTokens": 1000000,
                    "supportsBackendSearch": true
                }
            ]
        }))
        .unwrap();

        let explicit = &parsed.capabilities["grok-4.7"];
        assert_eq!(explicit.reasoning_efforts, ["xhigh", "minimal", "high"]);
        assert_eq!(explicit.default_reasoning_effort.as_deref(), Some("high"));
        assert_eq!(explicit.supports_reasoning_effort, Some(false));
        assert_eq!(explicit.context_window, Some(0));
        assert_eq!(explicit.max_completion_tokens, Some(0));
        assert_eq!(explicit.supports_backend_search, Some(false));

        let missing = &parsed.capabilities["grok-missing"];
        assert_eq!(missing.reasoning_efforts, ["low", "max"]);
        assert_eq!(missing.default_reasoning_effort, None);
        assert_eq!(missing.supports_reasoning_effort, None);
        assert_eq!(missing.context_window, Some(500000));
        assert_eq!(missing.max_completion_tokens, Some(1000000));
        assert_eq!(missing.supports_backend_search, Some(true));
    }

    #[test]
    fn catalog_default_must_be_a_member_of_the_filtered_menu() {
        let parsed = parse_catalog(&serde_json::json!({
            "models": [
                {
                    "id": "grok-menu",
                    "reasoning_efforts": ["low", "high"],
                    "reasoning_effort": "max"
                }
            ]
        }))
        .unwrap();
        assert_eq!(
            parsed.capabilities["grok-menu"].default_reasoning_effort,
            None
        );
    }

    #[tokio::test]
    async fn grok_hint_coalesces_and_conditionally_revalidates_only_the_outbound_scope() {
        let key = scope("hint-conditional", 1);
        let mut catalog = resident_catalog();
        catalog.capabilities = Arc::new(BTreeMap::from([(
            "grok-test".into(),
            GrokModelCapability::default(),
        )]));
        catalog.etag = Some(r#""v1""#.into());
        catalog.request_revision = REQUEST_REVISION.fetch_add(1, Ordering::Relaxed);
        let old = catalog.request_revision;
        publish_catalog(&mut *cache().lock().await, &key, catalog).unwrap();
        let current = next_catalog_revision();
        for (revision, hint) in [
            (old, "stale-reply"),
            (current, r#""v1""#),
            (current, "*"),
            (current, ""),
        ] {
            assert!(begin_hint_refresh(&key, revision, hint).await.is_none());
        }
        let (a, b) = tokio::join!(
            begin_hint_refresh(&key, current, "inference-hint"),
            begin_hint_refresh(&key, current, "inference-hint")
        );
        assert_ne!(a.is_some(), b.is_some());
        assert!(fresh_grok_model_capability(&key, "grok-test")
            .await
            .is_none());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = axum::Router::new().route(
            "/models",
            axum::routing::get(|headers: axum::http::HeaderMap| async move {
                assert_eq!(headers["if-none-match"], r#""v1""#);
                axum::http::StatusCode::NOT_MODIFIED
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        refresh_from_hint(
            &reqwest::Client::new(),
            &key,
            "synthetic",
            &format!("http://{address}/models"),
        )
        .await;
        assert!(fresh_grok_model_capability(&key, "grok-test")
            .await
            .is_some());
        drop((a, b));
        assert!(
            begin_hint_refresh(&key, next_catalog_revision(), "inference-hint")
                .await
                .is_none()
        );
        assert!(fresh_grok_model_capability(&key, "grok-test")
            .await
            .is_some());
        assert!(
            begin_hint_refresh(&key, next_catalog_revision(), "newer-hint")
                .await
                .is_none()
        );
        assert!(fresh_grok_model_capability(&key, "grok-test")
            .await
            .is_none());
        let next = GrokModelCatalogScope {
            token_refresh_generation: 1,
            ..key.clone()
        };
        assert!(fresh_grok_model_capability(&next, "grok-test")
            .await
            .is_none());
        let flight = begin_hint_refresh(&next, next_catalog_revision(), "inference-hint")
            .await
            .unwrap();
        drop(flight);
        assert!(
            begin_hint_refresh(&next, next_catalog_revision(), "inference-hint")
                .await
                .is_none()
        );
        server.abort();
    }

    #[tokio::test]
    async fn grok_new_catalog_hint_arriving_during_a_conditional_get_fences_its_304() {
        let key = scope("hint-during-conditional-get", 1);
        let mut initial = resident_catalog();
        let model = "grok-resident-model";
        initial.capabilities = Arc::new(BTreeMap::from([(
            model.into(),
            GrokModelCapability::default(),
        )]));
        initial.etag = Some(r#""v1""#.into());
        initial.request_revision = REQUEST_REVISION.fetch_add(1, Ordering::Relaxed);
        publish_catalog(&mut *cache().lock().await, &key, initial).unwrap();
        let _flight = begin_hint_refresh(&key, next_catalog_revision(), "first-hint")
            .await
            .unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/models", listener.local_addr().unwrap());
        let upstream_scope = key.clone();
        let app = axum::Router::new().route(
            "/models",
            axum::routing::get(move |headers: axum::http::HeaderMap| {
                let key = upstream_scope.clone();
                async move {
                    assert_eq!(headers["if-none-match"], r#""v1""#);
                    assert!(
                        begin_hint_refresh(&key, next_catalog_revision(), "newer-hint")
                            .await
                            .is_none()
                    );
                    axum::http::StatusCode::NOT_MODIFIED
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = reqwest::Client::new();
        let read = || {
            fetch_catalog(
                &http,
                &key,
                "synthetic",
                &url,
                DEFAULT_CACHE_TTL,
                DEFAULT_REQUEST_TIMEOUT,
            )
        };
        let first = read().await;
        assert_eq!(first.unwrap_err().status_code, 409);
        assert!(fresh_grok_model_capability(&key, model).await.is_none());
        let second = read().await.unwrap();
        assert_eq!(second.source, "upstream_not_modified");
        assert!(!second.stale);
        assert!(fresh_grok_model_capability(&key, model).await.is_some());
        assert_eq!(read().await.unwrap().source, "cache_fresh");
        server.abort();
    }

    #[tokio::test]
    async fn etag_304_and_same_scope_last_known_good_are_preserved() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for attempt in 0..5 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                loop {
                    let mut chunk = [0u8; 1024];
                    let read = stream.read(&mut chunk).await.unwrap();
                    request.extend_from_slice(&chunk[..read]);
                    if read == 0 || request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let request = String::from_utf8(request).unwrap();
                let request_lowercase = request.to_ascii_lowercase();
                assert!(request_lowercase.contains("authorization: bearer access-token\r\n"));
                match attempt {
                    0 => {
                        let body = r#"{"data":[{"id":"grok-live"}]}"#;
                        stream
                            .write_all(
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                    body.len()
                                )
                                .as_bytes(),
                            )
                            .await
                            .unwrap();
                    }
                    1 => {
                        assert!(request_lowercase.contains("if-none-match: \"v1\"\r\n"));
                        stream
                            .write_all(
                                b"HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await
                            .unwrap();
                    }
                    _ => {
                        stream
                            .write_all(
                                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await
                            .unwrap();
                    }
                }
            }
        });
        let url = format!("http://{address}/v1/models");
        let client = reqwest::Client::new();
        let scope = scope(address.port().to_string(), 1);

        let first = fetch_catalog(
            &client,
            &scope,
            "access-token",
            &url,
            Duration::ZERO,
            DEFAULT_REQUEST_TIMEOUT,
        )
        .await
        .unwrap();
        assert_eq!(first.source, "upstream");
        assert_eq!(first.models, vec!["grok-live"]);
        let second = fetch_catalog(
            &client,
            &scope,
            "access-token",
            &url,
            Duration::ZERO,
            DEFAULT_REQUEST_TIMEOUT,
        )
        .await
        .unwrap();
        assert_eq!(second.source, "upstream_not_modified");
        let third = fetch_catalog(
            &client,
            &scope,
            "access-token",
            &url,
            Duration::ZERO,
            DEFAULT_REQUEST_TIMEOUT,
        )
        .await
        .unwrap();
        assert_eq!(third.source, "last_known_good");
        assert!(third.stale);
        assert!(fresh_grok_model_capability(&scope, "grok-live")
            .await
            .is_none());

        let mut next_generation = scope.clone();
        next_generation.auth_identity_generation += 1;
        let error = fetch_catalog(
            &client,
            &next_generation,
            "access-token",
            &url,
            Duration::ZERO,
            DEFAULT_REQUEST_TIMEOUT,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status_code, 503);

        let mut next_token_generation = scope.clone();
        next_token_generation.token_refresh_generation += 1;
        let error = fetch_catalog(
            &client,
            &next_token_generation,
            "access-token",
            &url,
            Duration::ZERO,
            DEFAULT_REQUEST_TIMEOUT,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status_code, 503);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn authorization_empty_and_malformed_results_are_authoritative_and_fail_closed() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for attempt in 0..4 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                loop {
                    let mut chunk = [0u8; 1024];
                    let read = stream.read(&mut chunk).await.unwrap();
                    request.extend_from_slice(&chunk[..read]);
                    if read == 0 || request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let (status, content_type, body) = match attempt {
                    0 => (
                        "200 OK",
                        "application/json",
                        r#"{"data":[{"id":"grok-live","reasoning_efforts":["max"]}]}"#,
                    ),
                    1 => (
                        "401 Unauthorized",
                        "application/json",
                        r#"{"error":"expired"}"#,
                    ),
                    2 => ("200 OK", "application/json", r#"{"data":[]}"#),
                    _ => ("200 OK", "application/json", "{not-json"),
                };
                stream
                    .write_all(
                        format!(
                            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        )
                        .as_bytes(),
                    )
                    .await
                    .unwrap();
            }
        });
        let url = format!("http://{address}/v1/models");
        let client = reqwest::Client::new();
        let scope = scope(format!("authoritative-{}", address.port()), 1);

        let first = fetch_catalog(
            &client,
            &scope,
            "access-token",
            &url,
            Duration::ZERO,
            DEFAULT_REQUEST_TIMEOUT,
        )
        .await
        .unwrap();
        assert_eq!(first.models, ["grok-live"]);
        assert_eq!(first.capabilities["grok-live"].reasoning_efforts, ["max"]);

        let unauthorized = fetch_catalog(
            &client,
            &scope,
            "access-token",
            &url,
            Duration::ZERO,
            DEFAULT_REQUEST_TIMEOUT,
        )
        .await
        .unwrap_err();
        assert_eq!(unauthorized.status_code, 401);
        assert!(!unauthorized.retryable);

        let empty = fetch_catalog(
            &client,
            &scope,
            "access-token",
            &url,
            Duration::ZERO,
            DEFAULT_REQUEST_TIMEOUT,
        )
        .await
        .unwrap();
        assert!(empty.models.is_empty());
        assert!(empty.capabilities.is_empty());
        assert_eq!(empty.source, "upstream");
        assert!(!empty.stale);

        let malformed = fetch_catalog(
            &client,
            &scope,
            "access-token",
            &url,
            Duration::ZERO,
            DEFAULT_REQUEST_TIMEOUT,
        )
        .await
        .unwrap_err();
        assert_eq!(malformed.status_code, 502);
        assert!(!malformed.retryable);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn fresh_capability_lookup_is_exact_across_every_scope_dimension() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 2048];
            let _ = stream.read(&mut request).await.unwrap();
            let body = r#"{"data":[{"id":"grok-4.7","reasoning_efforts":["minimal","max"]}]}"#;
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        });
        let exact = scope(format!("scope-{}", address.port()), 7);
        fetch_catalog(
            &reqwest::Client::new(),
            &exact,
            "access-token",
            &format!("http://{address}/v1/models"),
            Duration::from_secs(60),
            DEFAULT_REQUEST_TIMEOUT,
        )
        .await
        .unwrap();
        assert_eq!(
            fresh_grok_model_capability(&exact, "grok-4.7")
                .await
                .unwrap()
                .reasoning_efforts,
            ["minimal", "max"]
        );

        for drift in 0..7 {
            let mut changed = exact.clone();
            match drift {
                0 => changed.app.push_str("-changed"),
                1 => changed.provider_id.push_str("-changed"),
                2 => changed.provider_revision += 1,
                3 => changed.runtime_fingerprint.push_str("-changed"),
                4 => changed.account_id.push_str("-changed"),
                5 => changed.auth_identity_generation += 1,
                6 => changed.token_refresh_generation += 1,
                _ => unreachable!(),
            }
            assert!(fresh_grok_model_capability(&changed, "grok-4.7")
                .await
                .is_none());
        }
        assert!(fresh_grok_model_capability(&exact, "grok-unlisted")
            .await
            .is_none());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn oversized_catalog_fails_closed_without_static_fallback() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request).await.unwrap();
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        MAX_MODELS_RESPONSE_BODY_BYTES + 1
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        });
        let error = fetch_catalog(
            &reqwest::Client::new(),
            &scope(format!("oversized-{}", address.port()), 1),
            "access-token",
            &format!("http://{address}/v1/models"),
            Duration::ZERO,
            DEFAULT_REQUEST_TIMEOUT,
        )
        .await
        .unwrap_err();
        assert_eq!(error.status_code, 502);
        assert!(!error.retryable);
        server.await.unwrap();
    }
}
