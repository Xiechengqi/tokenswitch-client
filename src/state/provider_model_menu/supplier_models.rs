//! Installation-local observations, independent of Share visibility and routing policy.
//! Keep each account's last complete directory separate so disabling a provider
//! can remove its contribution without contacting the vendor.
use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::domain::accounts::store::AccountStore;
use crate::domain::providers::{
    bundle::surface_enabled, model::ProviderType, registry, runtime, store::StoredProvider,
};
use crate::infra::storage::write_bytes_atomic;
use crate::state::ServerStateInner;

pub(crate) const MAX_MODELS: usize = 1000;
const MAX_FILE: usize = 3 * 1024 * 1024;
pub(crate) const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Source {
    pub family: &'static str,
    pub site: Option<&'static str>,
    pub key: String,
}

impl Source {
    pub fn from_provider(stored: &StoredProvider, accounts: &AccountStore) -> Option<Self> {
        let kind = stored.provider_type;
        if !surface_enabled(&stored.provider)
            || !stored.supports_client_app()
            || kind.is_retired()
            || kind.is_archived()
            || stored.resource.custom_binding.is_some()
        {
            return None;
        }
        let profile = match stored
            .resource
            .profile_id
            .as_ref()
            .and_then(|id| registry::profile_by_id(id.as_str()))
        {
            Some(p) if p.endpoint_policy != registry::EndpointPolicy::FrozenLegacy => p,
            _ => {
                // Only a unique, typed account binding can identify a legacy
                // vendor. Never infer it from a user-supplied URL or label.
                let account = runtime::authoritative_managed_account(stored, accounts)?;
                let mut profiles=registry::provider_registry().profiles.iter().filter(|p|p.app==stored.app
                    && matches!(p.credential_policy,registry::CredentialPolicy::ManagedAccount{account_provider_type} if account_provider_type==account.provider_type));
                let profile = profiles.next()?;
                if profiles.next().is_some() {
                    return None;
                }
                profile
            }
        };
        if !matches!(
            profile.driver_binding,
            registry::DriverBinding::Fixed { .. }
        ) {
            return None;
        }
        let family = registry::family_for_profile(profile.profile_id.as_str())
            .map_or(profile.profile_id.as_str(), |f| f.family_id.as_str());
        if family == "family.custom_http" {
            return None;
        }
        let account = runtime::authoritative_managed_account(stored, accounts);
        let site = match kind {
            ProviderType::CodeBuddyOAuth | ProviderType::WorkBuddyOAuth => Some(
                crate::domain::codebuddy::CodeBuddyAccountProfile::parse_for(
                    kind,
                    account?.profile.as_ref(),
                )
                .ok()?
                .site
                .as_str(),
            ),
            ProviderType::QoderCosy => Some(
                match crate::domain::qoder::QoderAccountProfile::parse(account?.profile.as_ref())
                    .ok()?
                    .site
                {
                    crate::domain::qoder::QoderSite::Global => "intl",
                    crate::domain::qoder::QoderSite::Cn => "cn",
                },
            ),
            ProviderType::TraeIntl => Some("intl"),
            ProviderType::TraeSolo | ProviderType::TraeRaw => Some("cn"),
            _ => None,
        };
        // Private cache index only. Never persist credentials, user labels or raw account IDs.
        let mut digest = Sha256::new();
        if runtime::managed_account_provider_type(stored).is_some() {
            let account = account?;
            serde_json::to_writer(
                &mut digest,
                &(
                    family,
                    site,
                    kind,
                    &account.id,
                    account.auth_identity_generation,
                ),
            )
            .ok()?;
        } else {
            serde_json::to_writer(
                &mut digest,
                &(
                    family,
                    site,
                    stored.app,
                    &stored.provider.id,
                    stored.resource.credential_generation,
                ),
            )
            .ok()?;
        }
        Some(Self {
            family,
            site,
            key: hex::encode(digest.finalize()),
        })
    }

    pub fn group(&self) -> String {
        format!("{}:{}", self.family, self.site.unwrap_or_default())
    }
}

// Field order is also the lexicographic order used for the revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Model {
    pub display_name: Option<String>,
    pub id: String,
    pub rate_multiplier: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Catalog {
    pub fetched_at_ms: i64,
    pub stale: bool,
    pub truncated: bool,
    pub models: Vec<Model>,
}

fn public_text(value: &str) -> bool {
    !value.is_empty()
        && !value.contains("://")
        && !value.contains('@')
        && !value.chars().any(char::is_control)
        && !value
            .split_whitespace()
            .any(|s| s.starts_with("sk-") || s.eq_ignore_ascii_case("bearer"))
}

impl Catalog {
    pub fn collect<'a>(
        fetched_at_ms: Option<i64>,
        stale: bool,
        rows: impl IntoIterator<Item = (&'a str, Option<&'a str>, Option<&'a serde_json::Number>)>,
    ) -> Self {
        let mut models = BTreeMap::new();
        let mut truncated = false;
        for (id, name, rate) in rows {
            if id.len() > 250
                || !public_text(id)
                || !crate::domain::providers::model_catalog::valid_id(id)
            {
                truncated = true;
                continue;
            }
            let display_name = name.map(str::trim).filter(|s| public_text(s)).map(|s| {
                if s.len() > 200 {
                    truncated = true;
                    &s[..s.floor_char_boundary(200)]
                } else {
                    s
                }
            });
            models.entry(id).or_insert_with(|| Model {
                display_name: display_name.map(str::to_owned),
                id: id.to_owned(),
                rate_multiplier: rate
                    .filter(|n| n.as_f64().is_some_and(|v| v >= 0.0))
                    .map(ToString::to_string),
            });
            if models.len() > MAX_MODELS {
                truncated = true;
                models.pop_last();
            }
        }
        Self {
            fetched_at_ms: fetched_at_ms.unwrap_or_default(),
            stale,
            truncated,
            models: models.into_values().collect(),
        }
    }

    pub fn buddy(catalog: &crate::proxy::codebuddy_runtime::CodeBuddyModelCatalog) -> Self {
        Self::collect(
            Some(catalog.fetched_at_ms),
            catalog.stale,
            catalog.enabled_models.iter().map(|id| {
                (
                    id.as_str(),
                    catalog
                        .capabilities
                        .get(id)
                        .and_then(|m| m.display_name.as_deref()),
                    None,
                )
            }),
        )
    }

    pub fn devin(catalog: &crate::domain::devin::catalog::DevinCatalog) -> Self {
        Self::collect(
            catalog.observed_at_ms,
            catalog.stale(),
            catalog.models().flat_map(|m| {
                m.exact_uids()
                    .map(move |(uid, _)| (uid, Some(m.label.as_str()), None))
            }),
        )
    }
}

#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Attempt {
    pub started_ms: i64,
    pub failures: u8,
}

impl Attempt {
    pub fn due(&self, now: i64) -> bool {
        let days = (1_i64 << self.failures.saturating_sub(1).min(3)).min(7);
        now.saturating_sub(self.started_ms) >= days * DAY_MS
    }
}

#[derive(Default, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Catalogs {
    pub observations: BTreeMap<String, Catalog>,
    pub attempts: BTreeMap<String, Attempt>,
}

#[derive(Debug, Clone)]
pub(crate) struct Payload {
    pub etag: String,
    pub body: Bytes,
}

#[derive(Debug, Default)]
struct Inner {
    disk: Catalogs,
    rendered: Option<(Vec<Source>, Payload)>,
    dirty: bool,
}

#[derive(Debug)]
pub(crate) struct Cache {
    path: PathBuf,
    inner: Mutex<Inner>,
    writer: Mutex<()>,
}

impl Cache {
    fn open(path: PathBuf) -> Self {
        let disk = std::fs::File::open(&path)
            .ok()
            .and_then(|file| {
                let mut buf = Vec::new();
                file.take(MAX_FILE as u64 + 1).read_to_end(&mut buf).ok()?;
                if buf.len() > MAX_FILE {
                    return None;
                }
                let data: Catalogs = serde_json::from_slice(&buf).ok()?;
                data.observations
                    .values()
                    .all(|c| {
                        c.models.len() <= MAX_MODELS
                            && c.models.iter().all(|m| {
                                m.id.len() <= 250
                                    && public_text(&m.id)
                                    && m.display_name
                                        .as_ref()
                                        .is_none_or(|n| n.len() <= 200 && public_text(n))
                                    && m.rate_multiplier
                                        .as_ref()
                                        .is_none_or(|n| n.parse::<serde_json::Number>().is_ok())
                            })
                    })
                    .then_some(data)
            })
            .unwrap_or_default();
        Self {
            path,
            inner: Mutex::new(Inner {
                disk,
                ..Default::default()
            }),
            writer: Mutex::new(()),
        }
    }

    pub fn read<T>(&self, f: impl FnOnce(&Catalogs) -> T) -> T {
        f(&self.inner.lock().unwrap().disk)
    }

    pub fn render(&self, keys: Vec<Source>, build: impl FnOnce(&Catalogs) -> Payload) -> Payload {
        let mut inner = self.inner.lock().unwrap();
        if let Some((previous, payload)) = &inner.rendered {
            if *previous == keys {
                return payload.clone();
            }
        }
        let payload = build(&inner.disk);
        inner.rendered = Some((keys, payload.clone()));
        payload
    }

    // Serialize writers, but never hold the reader lock over fsync. A refresh
    // reservation is awaited before doing any I/O against a vendor.
    pub async fn change(self: &Arc<Self>, update: impl FnOnce(&mut Catalogs) -> bool) -> bool {
        {
            let mut inner = self.inner.lock().unwrap();
            if !update(&mut inner.disk) {
                return false;
            }
            inner.dirty = true;
            inner.rendered = None;
        }
        let cache = self.clone();
        tokio::task::spawn_blocking(move || {
            let _writer = cache.writer.lock().unwrap();
            let bytes = {
                let mut inner = cache.inner.lock().unwrap();
                if !inner.dirty {
                    return true;
                }
                let mut bytes = serde_json::to_vec(&inner.disk).unwrap();
                // Bound storage even with many independent large account catalogs.
                while bytes.len() > MAX_FILE {
                    let Some(oldest) = inner
                        .disk
                        .observations
                        .values_mut()
                        .filter(|c| !c.models.is_empty())
                        .min_by_key(|c| c.fetched_at_ms)
                    else {
                        return false;
                    };
                    oldest.models.clear();
                    oldest.truncated = true;
                    inner.rendered = None;
                    bytes = serde_json::to_vec(&inner.disk).unwrap();
                }
                inner.dirty = false;
                bytes
            };
            if write_bytes_atomic(&cache.path, &bytes).is_err() {
                cache.inner.lock().unwrap().dirty = true;
                tracing::warn!("Could not save supplier model cache");
                return false;
            }
            true
        })
        .await
        .unwrap_or(false)
    }

    async fn record(self: &Arc<Self>, source: Source, catalog: Catalog) {
        self.change(|disk| {
            let attempt = disk.attempts.get_mut(&source.group());
            let recovered = attempt.is_some_and(|a| {
                if !catalog.stale && catalog.fetched_at_ms >= a.started_ms && a.failures != 0 {
                    a.failures = 0;
                    true
                } else {
                    false
                }
            });
            if let Some(old) = disk.observations.get_mut(&source.key) {
                if catalog.stale || catalog.fetched_at_ms < old.fetched_at_ms {
                    let changed =
                        catalog.stale && !old.stale && catalog.fetched_at_ms >= old.fetched_at_ms;
                    old.stale |= changed;
                    return changed || recovered;
                }
                if old.models == catalog.models
                    && old.truncated == catalog.truncated
                    && old.stale == catalog.stale
                {
                    old.fetched_at_ms = catalog.fetched_at_ms;
                    return recovered;
                }
            }
            if catalog.fetched_at_ms == 0 && catalog.models.is_empty() {
                return false;
            }
            disk.observations.insert(source.key, catalog);
            true
        })
        .await;
    }
}

impl ServerStateInner {
    pub(crate) fn supplier_cache(&self) -> &Arc<Cache> {
        self.provider_model_menus
            .suppliers
            .get_or_init(|| Arc::new(Cache::open(self.config_dir.join("supplier-models.json"))))
    }

    pub(crate) async fn remember_codex_manifest(
        &self,
        stored: &StoredProvider,
        manifest: &serde_json::Value,
    ) {
        let Some(rows) = manifest["models"].as_array() else {
            return;
        };
        let catalog = Catalog::collect(
            Some(super::super::now_ms_i64()),
            false,
            rows.iter().filter_map(|row| {
                Some((row["slug"].as_str()?, row["display_name"].as_str(), None))
            }),
        );
        self.remember_supplier_catalog(stored, catalog).await;
    }

    pub(crate) async fn remember_supplier_catalog(
        &self,
        stored: &StoredProvider,
        catalog: Catalog,
    ) {
        if self.market_workspace.management_locked() {
            return;
        }
        let source = Source::from_provider(stored, &*self.accounts.read().await);
        if let Some(source) = source {
            self.supplier_cache().record(source, catalog).await;
        }
    }

    pub(crate) async fn remember_account_catalog(
        &self,
        kind: ProviderType,
        id: &str,
        generation: u64,
        catalog: Catalog,
    ) {
        if self.market_workspace.management_locked() {
            return;
        }
        let source = {
            let providers = self.providers.read().await;
            let accounts = self.accounts.read().await;
            providers
                .providers
                .iter()
                .filter(|stored| {
                    runtime::managed_account_binding_with_generation(stored)
                        == Some((kind, id, generation))
                })
                .find_map(|stored| Source::from_provider(stored, &accounts))
        };
        if let Some(source) = source {
            self.supplier_cache().record(source, catalog).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn supplier_models_corrupt_file_is_empty_and_failed_refresh_keeps_the_previous_observation(
    ) {
        let path =
            std::env::temp_dir().join(format!("supplier-models-{}.json", uuid::Uuid::new_v4()));
        std::fs::write(&path, b"{broken").unwrap();
        let cache = Arc::new(Cache::open(path.clone()));
        assert!(cache.read(|d| d.observations.is_empty()));
        let source = Source {
            family: "family.test",
            site: None,
            key: "opaque".into(),
        };
        cache
            .record(
                source.clone(),
                Catalog::collect(Some(10), false, [("unpriced", None, None)]),
            )
            .await;
        let saved = std::fs::read(&path).unwrap();
        cache
            .record(
                source.clone(),
                Catalog::collect(Some(11), false, [("unpriced", None, None)]),
            )
            .await;
        assert_eq!(std::fs::read(&path).unwrap(), saved);
        cache
            .record(source.clone(), Catalog::collect(Some(12), true, []))
            .await;
        let loaded = Cache::open(path.clone());
        loaded.read(|disk| {
            let row = &disk.observations[&source.key];
            assert!(row.stale);
            assert_eq!(row.models[0].id, "unpriced");
        });
        std::fs::remove_file(path).unwrap();
    }
}
