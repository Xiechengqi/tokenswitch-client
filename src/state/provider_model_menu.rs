pub(crate) mod supplier_models;

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use super::{
    Account, ManagedAccountRefreshAccess, ManagedAccountRefreshError, ProviderType,
    ServerStateInner,
};
use crate::domain::providers::model::AppKind;
use crate::infra::resident_flights::{ResidentFlightGuard, ResidentFlights};
use crate::infra::resident_memory::{process_resident_memory, ResidentMemoryReservation};

const MAX_CATALOGS: usize = 32;
pub(crate) const MODEL_MENU_TTL: Duration = Duration::from_secs(60);
pub(crate) const MODEL_MENU_REFRESH_COALESCE: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModelMenuItem {
    #[serde(flatten)]
    pub kimi: Option<Box<crate::proxy::kimi_runtime::KimiCapabilities>>,
    #[serde(flatten)]
    pub kiro: Option<crate::domain::providers::kiro::ModelCapabilities>,
    pub id: String,
    pub upstream_model: String,
    pub display_name: Option<String>,
    pub note: Option<&'static str>,
    pub upstream_default: bool,
    #[serde(skip)]
    pub codex_shell_disabled: bool,
    #[serde(skip)]
    pub apps: Option<Vec<AppKind>>,
    #[serde(skip)]
    pub codex: Option<Box<crate::proxy::codex_models::ResolvedCodexModelCapability>>,
}

impl ModelMenuItem {
    pub(crate) fn new(id: String, display_name: Option<String>) -> Self {
        Self {
            upstream_model: id.clone(),
            id,
            display_name,
            note: None,
            upstream_default: false,
            codex_shell_disabled: false,
            apps: None,
            codex: None,
            kiro: None,
            kimi: None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ModelMenuCatalog {
    pub items: Vec<ModelMenuItem>,
    pub source: &'static str,
    pub fetched_at_ms: Option<i64>,
    pub source_empty: bool,
    pub stale: bool,
    pub diagnostic: bool,
    pub etag: Option<reqwest::header::HeaderValue>,
}

impl ModelMenuCatalog {
    pub(crate) fn observed(items: Vec<ModelMenuItem>, source: &'static str) -> Self {
        Self {
            source_empty: items.is_empty(),
            items,
            source,
            fetched_at_ms: Some(super::now_ms_i64()),
            stale: false,
            diagnostic: false,
            etag: None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct CachedModelMenu {
    pub key: [u8; 32],
    pub catalog: ModelMenuCatalog,
    pub checked_at: Instant,
    _memory: ResidentMemoryReservation,
}

#[derive(Debug)]
pub(crate) struct ModelMenuCache {
    suppliers: OnceLock<Arc<supplier_models::Cache>>,
    entries: Mutex<hashlink::LruCache<[u8; 32], Arc<CachedModelMenu>>>,
    flights: ResidentFlights<[u8; 32]>,
    trae_test_proofs: Mutex<hashlink::LruCache<[u8; 32], Instant>>,
}

impl Default for ModelMenuCache {
    fn default() -> Self {
        Self {
            suppliers: OnceLock::new(),
            entries: Mutex::new(hashlink::LruCache::new(MAX_CATALOGS)),
            flights: ResidentFlights::new(process_resident_memory(), MAX_CATALOGS),
            trae_test_proofs: Mutex::new(hashlink::LruCache::new(128)),
        }
    }
}

impl ModelMenuCache {
    fn trae_proof_key(key: &[u8; 32], app: AppKind, model: &str) -> [u8; 32] {
        let mut digest = Sha256::new();
        digest.update(key);
        digest.update(app.as_str());
        digest.update(model);
        digest.finalize().into()
    }

    pub(crate) async fn record_trae_test_proof(&self, key: &[u8; 32], app: AppKind, model: &str) {
        self.trae_test_proofs
            .lock()
            .await
            .insert(Self::trae_proof_key(key, app, model), Instant::now());
    }

    pub(crate) async fn verified_trae_models<'a>(
        &self,
        key: &[u8; 32],
        app: AppKind,
        items: &'a [ModelMenuItem],
    ) -> std::collections::BTreeSet<&'a str> {
        let mut proofs = self.trae_test_proofs.lock().await;
        items
            .iter()
            .filter(|item| {
                item.note == Some("directory_only")
                    && proofs
                        .get(&Self::trae_proof_key(key, app, &item.upstream_model))
                        .is_some_and(|observed| {
                            observed.elapsed() < Duration::from_secs(24 * 60 * 60)
                        })
            })
            .map(|item| item.upstream_model.as_str())
            .collect()
    }

    pub(crate) async fn lock(&self, key: &[u8; 32]) -> Option<ResidentFlightGuard> {
        self.flights.lock(key, 0).await
    }

    pub(crate) async fn get(&self, key: &[u8; 32]) -> Option<Arc<CachedModelMenu>> {
        self.entries.lock().await.get(key).cloned()
    }

    #[cfg(test)]
    pub(crate) async fn clear(&self) {
        self.entries.lock().await.clear();
    }

    pub(crate) async fn remove(&self, key: &[u8; 32]) {
        self.entries.lock().await.remove(key);
    }

    pub(crate) async fn insert(
        &self,
        key: [u8; 32],
        catalog: ModelMenuCatalog,
    ) -> Option<Arc<CachedModelMenu>> {
        let snapshot = self.snapshot(key, catalog)?;
        self.entries.lock().await.insert(key, snapshot.clone());
        Some(snapshot)
    }

    pub(crate) fn snapshot(
        &self,
        key: [u8; 32],
        catalog: ModelMenuCatalog,
    ) -> Option<Arc<CachedModelMenu>> {
        let bytes = catalog.items.iter().fold(
            std::mem::size_of::<CachedModelMenu>()
                + catalog.items.capacity() * std::mem::size_of::<ModelMenuItem>()
                + catalog.etag.as_ref().map_or(0, |tag| tag.len())
                + 256,
            |bytes, item| {
                bytes
                    + item
                        .kimi
                        .as_deref()
                        .map_or(0, |c| std::mem::size_of_val(c) + c.heap_bytes())
                    + item.kiro.as_ref().map_or(0, |c| c.heap_bytes())
                    + item.id.capacity()
                    + item.upstream_model.capacity()
                    + item.display_name.as_ref().map_or(0, String::capacity)
                    + item.codex.as_deref().map_or(0, |details| {
                        std::mem::size_of_val(details) + details.heap_bytes()
                    })
                    + item
                        .apps
                        .as_ref()
                        .map_or(0, |apps| apps.capacity() * std::mem::size_of::<AppKind>())
            },
        );
        let snapshot = Arc::new(CachedModelMenu {
            key,
            catalog,
            checked_at: Instant::now(),
            _memory: process_resident_memory().reserve(bytes)?,
        });
        Some(snapshot)
    }
}

// The browser never receives this digest. Include identity material that can
// change without moving the account ID, e.g. a Codex workspace or a Trae device.
pub(crate) fn model_menu_cache_key(account: &Account, incarnation: u64, version: &str) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(b"tokenswitch:model-menu:v1");
    let _ = serde_json::to_writer(
        &mut digest,
        &(
            account.provider_type,
            &account.id,
            incarnation,
            account.auth_identity_generation,
            account.token_refresh_generation,
            &account.access_token,
            &account.token_type,
            &account.api_key,
            &account.profile,
            &account.raw,
            &account.extra_headers,
            &account.subscription_level,
            version,
        ),
    );
    digest.finalize().into()
}

impl ServerStateInner {
    pub(crate) async fn refresh_model_menu_account(
        self: &Arc<Self>,
        account: &Account,
        incarnation: u64,
        force: bool,
    ) -> Result<(), ManagedAccountRefreshError> {
        let access = if account.provider_type == ProviderType::KimiCode {
            ManagedAccountRefreshAccess::BoundKimi(
                crate::proxy::kimi_runtime::KimiCredentialScope::capture(account, incarnation),
            )
        } else {
            ManagedAccountRefreshAccess::BoundIncarnation(incarnation)
        };
        self.refresh_managed_account_inner(
            account.provider_type,
            &account.id,
            Some(account.auth_identity_generation),
            force,
            access,
        )
        .await
    }
}

impl ServerStateInner {
    pub(crate) async fn prepare_qoder_catalog_session(
        &self,
        account: &Account,
        profile: &crate::domain::qoder::QoderAccountProfile,
    ) -> Result<crate::proxy::qoder_runtime::QoderCachedSession, super::QoderRuntimeError> {
        use super::{qoder_client_runtime_error, QoderRuntimeError};
        use crate::domain::qoder::{machine_token_from_raw, QoderCosySession, QoderCredentialRail};
        use crate::proxy::qoder_runtime::QoderCachedSession;

        let now_ms = super::now_ms_i64();
        let endpoints =
            crate::clients::oauth::qoder::QoderEndpoints::from_account(account, profile.site);
        let machine_token = machine_token_from_raw(account.raw.as_ref()).unwrap_or_default();
        let machine = profile.machine(&machine_token);
        machine
            .validate(profile.site)
            .map_err(QoderRuntimeError::InvalidAccount)?;
        let (access_token, refresh_token, expires_at_ms, gateway_base_url) =
            if profile.credential_rail == QoderCredentialRail::PatJobToken {
                let pat = account
                    .api_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| value.starts_with("pt-") && value.len() > 3)
                    .ok_or_else(|| {
                        QoderRuntimeError::InvalidAccount(
                            "Qoder PAT account is missing a pt-* credential".to_string(),
                        )
                    })?;
                let exchanged = crate::clients::oauth::qoder::exchange_pat_job_token(
                    &self.http_client().await,
                    &endpoints,
                    pat,
                    now_ms,
                )
                .await
                .map_err(qoder_client_runtime_error)?;
                let token =
                    exchanged
                        .access_token()
                        .ok_or_else(|| QoderRuntimeError::Upstream {
                            status_code: 502,
                            message: "Qoder PAT exchange returned no job token".to_string(),
                            retryable: false,
                        })?;
                let expires_at_ms = exchanged
                    .expires_at_ms()
                    .unwrap_or_else(|| now_ms.saturating_add(24 * 60 * 60 * 1_000));
                (
                    token.to_string(),
                    exchanged.refresh_token().unwrap_or_default().to_string(),
                    Some(expires_at_ms),
                    endpoints.job_gateway_base_url.clone(),
                )
            } else {
                let token = account
                    .access_token
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        QoderRuntimeError::InvalidAccount(
                            "Qoder OAuth account is missing an access token".to_string(),
                        )
                    })?;
                (
                    token.to_string(),
                    account
                        .refresh_token
                        .as_deref()
                        .map(str::trim)
                        .unwrap_or_default()
                        .to_string(),
                    account.expires_at,
                    endpoints.gateway_base_url.clone(),
                )
            };
        let identity = profile.identity(&access_token, &refresh_token);
        let session = QoderCosySession::new(profile.site, identity, machine)
            .map_err(QoderRuntimeError::InvalidAccount)?;
        QoderCachedSession::new(session, gateway_base_url, expires_at_ms, now_ms)
            .map_err(QoderRuntimeError::InvalidAccount)
    }
}

#[tokio::test]
async fn trae_intl_proofs_expire_and_cannot_grant_other_bindings_or_absent_models() {
    let cache = ModelMenuCache::default();
    let key = [42; 32];
    let mut item = ModelMenuItem::new("Exact".into(), None);
    item.note = Some("directory_only");
    let items = [item];
    cache
        .record_trae_test_proof(&key, AppKind::Codex, "Exact")
        .await;
    assert!(cache
        .verified_trae_models(&key, AppKind::Claude, &items)
        .await
        .is_empty());
    assert!(cache
        .verified_trae_models(&[43; 32], AppKind::Codex, &items)
        .await
        .is_empty());
    assert!(cache
        .verified_trae_models(&key, AppKind::Codex, &[])
        .await
        .is_empty());
    assert!(cache
        .verified_trae_models(&key, AppKind::Codex, &items)
        .await
        .contains("Exact"));
    let id = ModelMenuCache::trae_proof_key(&key, AppKind::Codex, "Exact");
    cache
        .trae_test_proofs
        .lock()
        .await
        .insert(id, Instant::now() - Duration::from_secs(86400));
    assert!(cache
        .verified_trae_models(&key, AppKind::Codex, &items)
        .await
        .is_empty());
}
