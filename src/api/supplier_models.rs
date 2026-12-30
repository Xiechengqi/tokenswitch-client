//! The installation directory is a projection of local data. Only the slow
//! worker at the bottom of this module is allowed to initiate discovery.
use std::collections::BTreeMap;
use std::time::Duration;

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::providers::{self, CatalogAudience};
use crate::domain::accounts::store::{active_account_usage_block, AccountStore};
use crate::domain::providers::{
    model::ProviderType,
    runtime::{authoritative_managed_account, ProviderRuntimePlan, RuntimeModelPolicy},
    store::StoredProvider,
};
use crate::proxy::{self, provider_ops::ProviderExecution};
use crate::state::provider_model_menu::supplier_models::{
    Attempt, Catalog, Catalogs, Model, Payload, Source, DAY_MS, MAX_MODELS,
};
use crate::state::ServerState;

const MAX_SUPPLIERS: usize = 64;
const MAX_RESPONSE: usize = 1024 * 1024;

fn local_catalog(
    stored: &StoredProvider,
    plan: &ProviderRuntimePlan,
    accounts: &AccountStore,
) -> Option<Catalog> {
    use crate::domain::muse;
    let ids = |id| (id, None, None);
    match stored.provider_type {
        ProviderType::ClaudeOAuth => {
            use crate::clients::oauth::claude_models::{
                CLAUDE_MODEL_CATALOG_CAPTURED_AT_MS, CLAUDE_MODEL_IDS,
            };
            return Some(Catalog::collect(
                Some(CLAUDE_MODEL_CATALOG_CAPTURED_AT_MS),
                false,
                CLAUDE_MODEL_IDS.iter().copied().map(ids),
            ));
        }
        ProviderType::CodexOAuth => {
            return Some(Catalog::collect(
                None,
                false,
                proxy::codex_models::builtin_subscription_ids().map(ids),
            ))
        }
        ProviderType::KiroOAuth => {
            return Some(Catalog::collect(
                None,
                true,
                crate::domain::providers::kiro::STATIC_MODEL_IDS
                    .iter()
                    .copied()
                    .map(ids),
            ))
        }
        ProviderType::DevinOAuth => {
            return Some(Catalog::devin(
                &crate::domain::devin::catalog::DevinCatalog::fallback(),
            ))
        }
        ProviderType::MuseWeb => {
            return Some(Catalog::collect(
                None,
                false,
                muse::WEB_MODELS.iter().copied().map(ids),
            ))
        }
        ProviderType::MuseOAuth => {
            let policy = RuntimeModelPolicy::Passthrough {
                request_filter: None,
            };
            let models = muse::account_catalog(
                authoritative_managed_account(stored, accounts)?,
                &policy,
                super::now_ms() as i64,
            );
            return Some(Catalog::collect(
                None,
                false,
                models.into_iter().map(|id| (id, None, None)),
            ));
        }
        _ => {}
    }
    if let Some(contract) = &plan.coding_plan {
        let captured = chrono::DateTime::parse_from_rfc3339(&contract.pricing.captured_at)
            .ok()
            .map(|t| t.timestamp_millis());
        return Some(Catalog::collect(
            captured,
            false,
            contract
                .models
                .iter()
                .map(|m| (m.id.as_str(), Some(m.display_name.as_str()), None)),
        ));
    }
    proxy::web_session::reviewed_models_for_driver(plan.driver_id.as_str()).map(|models| {
        Catalog::collect(
            None,
            false,
            models.iter().map(|m| (m.id, Some(m.display_name), None)),
        )
    })
}

pub(super) async fn payload(state: &ServerState) -> Payload {
    if state.market_workspace.management_locked() {
        return encode(Vec::new());
    }
    let providers = state.providers.read().await;
    let accounts = state.accounts.read().await;
    let sources: BTreeMap<_, _> = providers
        .providers
        .iter()
        .filter_map(|p| {
            let source = Source::from_provider(p, &accounts)?;
            Some((source, p))
        })
        .collect();
    let payload = state
        .supplier_cache()
        .render(sources.keys().cloned().collect(), |disk| {
            let local: BTreeMap<_, _> = sources
                .iter()
                .filter(|(s, _)| !disk.observations.contains_key(&s.key))
                .filter_map(|(s, stored)| {
                    let plan = providers.runtime_plan(stored.app, &stored.provider.id)?;
                    Some((&s.key, local_catalog(stored, &plan, &accounts)?))
                })
                .collect();
            let mut groups = BTreeMap::new();
            for (source, stored) in &sources {
                let row = disk
                    .observations
                    .get(&source.key)
                    .or_else(|| local.get(&source.key));
                let group = groups
                    .entry((source.family, source.site))
                    .or_insert_with(|| {
                        Supplier::new(source.family, source.site, stored.provider_type)
                    });
                group.add(
                    stored.provider_type,
                    row,
                    disk.attempts.get(&source.group()),
                );
            }
            encode(groups.into_values().collect())
        });
    // The lease can transition while acquiring the two store locks.
    if state.market_workspace.management_locked() {
        encode(Vec::new())
    } else {
        payload
    }
}

// Serialize in lexicographic field order. Only the final body contains times.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Supplier<'a> {
    family_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    fetched_at_ms: Option<i64>,
    models: Vec<&'a Model>,
    provider_type: Option<ProviderType>,
    site: Option<&'a str>,
    stale: bool,
    truncated: bool,
    #[serde(skip)]
    rows: BTreeMap<&'a str, (i64, &'a Model)>,
}

impl<'a> Supplier<'a> {
    fn new(family_id: &'a str, site: Option<&'a str>, kind: ProviderType) -> Self {
        Self {
            family_id,
            site,
            provider_type: Some(kind),
            fetched_at_ms: None,
            models: vec![],
            stale: false,
            truncated: false,
            rows: BTreeMap::new(),
        }
    }

    fn add(&mut self, kind: ProviderType, catalog: Option<&'a Catalog>, attempt: Option<&Attempt>) {
        if self.provider_type != Some(kind) {
            self.provider_type = None;
        }
        self.stale |= attempt.is_some_and(|a| a.failures > 0);
        let Some(catalog) = catalog else {
            return;
        };
        self.fetched_at_ms = self.fetched_at_ms.max(Some(catalog.fetched_at_ms));
        self.stale |= catalog.stale;
        self.truncated |= catalog.truncated;
        for model in &catalog.models {
            let entry = self
                .rows
                .entry(&model.id)
                .or_insert((catalog.fetched_at_ms, model));
            if catalog.fetched_at_ms > entry.0 {
                *entry = (catalog.fetched_at_ms, model);
            }
            if self.rows.len() > MAX_MODELS {
                self.truncated = true;
                self.rows.pop_last();
            }
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Envelope<'a> {
    schema_version: u8,
    revision: &'a str,
    suppliers: &'a [Supplier<'a>],
}

fn encode(mut suppliers: Vec<Supplier<'_>>) -> Payload {
    if suppliers.len() > MAX_SUPPLIERS {
        suppliers.truncate(MAX_SUPPLIERS);
        suppliers[MAX_SUPPLIERS - 1].truncated = true;
    }
    for supplier in &mut suppliers {
        supplier.stale |= supplier.fetched_at_ms.is_none();
        supplier.fetched_at_ms.get_or_insert(0);
    }
    // Reserve all supplier headers first. Charge the exact escaped byte cost
    // of each model (including separators), without slicing JSON or billing IDs.
    let base = serde_json::to_vec(&Envelope {
        schema_version: 1,
        revision: &"0".repeat(64),
        suppliers: &suppliers,
    })
    .unwrap();
    let mut remaining = MAX_RESPONSE - base.len();
    let mut buf = Vec::new();
    for supplier in &mut suppliers {
        for (_, model) in std::mem::take(&mut supplier.rows).into_values() {
            buf.clear();
            serde_json::to_writer(&mut buf, model).unwrap();
            let bytes = buf.len() + usize::from(!supplier.models.is_empty());
            if bytes > remaining {
                supplier.truncated = true;
                break;
            }
            remaining -= bytes;
            supplier.models.push(model);
        }
    }
    let times: Vec<_> = suppliers
        .iter_mut()
        .map(|s| s.fetched_at_ms.take())
        .collect();
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &suppliers).unwrap();
    let revision = hex::encode(hash.finalize());
    for (s, time) in suppliers.iter_mut().zip(times) {
        s.fetched_at_ms = time;
    }
    let body = serde_json::to_vec(&Envelope {
        schema_version: 1,
        revision: &revision,
        suppliers: &suppliers,
    })
    .unwrap()
    .into();
    Payload {
        etag: format!("\"{revision}\""),
        body,
    }
}

fn may_refresh(stored: &StoredProvider, accounts: &AccountStore, now: i64) -> bool {
    !matches!(
        stored.provider_type,
        ProviderType::ClaudeOAuth
            | ProviderType::CodexOAuth
            | ProviderType::MuseOAuth
            | ProviderType::MuseWeb
    ) && authoritative_managed_account(stored, accounts)
        .is_none_or(|a| !a.needs_relogin && active_account_usage_block(a, now).is_none())
}

fn due(disk: &Catalogs, source: &Source, now: i64) -> bool {
    disk.attempts
        .get(&source.group())
        .is_none_or(|a| a.due(now))
        && disk
            .observations
            .get(&source.key)
            .is_none_or(|c| c.stale || now.saturating_sub(c.fetched_at_ms) >= DAY_MS)
}

pub(super) async fn next_refresh(
    state: &ServerState,
    now: i64,
) -> Option<(Source, ProviderExecution)> {
    let providers = state.providers.read().await;
    let accounts = state.accounts.read().await;
    let mut candidates = state.supplier_cache().read(|disk| {
        providers
            .providers
            .iter()
            .filter_map(|stored| {
                let source = Source::from_provider(stored, &accounts)?;
                if !may_refresh(stored, &accounts, now) || !due(disk, &source, now) {
                    return None;
                }
                let fetched = disk
                    .observations
                    .get(&source.key)
                    .map_or(0, |c| c.fetched_at_ms);
                Some((fetched, source, stored))
            })
            .collect::<Vec<_>>()
    });
    candidates.sort_by_key(|(time, _, _)| *time);
    candidates.into_iter().find_map(|(_, source, stored)| {
        let exec = ProviderExecution::from_store(&providers, stored.clone()).ok()?;
        if matches!(
            exec.plan.driver_id.as_str(),
            "oauth.openai_codex" | "oauth.claude_messages"
        ) || proxy::web_session::is_web_session_driver(exec.plan.driver_id.as_str())
            || exec.plan.coding_plan.is_some() && !exec.has_coding_catalog()
        {
            return None;
        }
        Some((source, exec))
    })
}

async fn refresh_one(state: &ServerState) {
    if state.market_workspace.management_locked() || state.is_shutting_down() {
        return;
    }
    let _permit = crate::infra::resources::background().await;
    let now = super::now_ms() as i64;
    let Some((source, exec)) = next_refresh(state, now).await else {
        return;
    };
    let cache = state.supplier_cache();
    let group = source.group();
    if !cache
        .change(|disk| {
            if !due(disk, &source, now) {
                return false;
            }
            disk.attempts.entry(group.clone()).or_default().started_ms = now;
            true
        })
        .await
    {
        return;
    }
    // Recheck after the durable reservation, including the current surface,
    // not just the original plan's credential generation.
    {
        let providers = state.providers.read().await;
        let accounts = state.accounts.read().await;
        if !providers.providers.iter().any(|p| {
            p.app == exec.stored.app
                && p.provider.id == exec.stored.provider.id
                && Source::from_provider(p, &accounts).as_ref() == Some(&source)
                && may_refresh(p, &accounts, super::now_ms() as i64)
        }) {
            return;
        }
    }
    if !exec.is_current(state).await
        || state.market_workspace.management_locked()
        || state.is_shutting_down()
    {
        return;
    }
    let success = tokio::time::timeout(Duration::from_secs(30), async {
        if exec.stored.provider_type == ProviderType::TraeIntl {
            return providers::model_menu::refresh_intl_directory(state, &exec)
                .await
                .is_ok();
        }
        providers::fetch_provider_catalog(state, &exec, Some(15_000), CatalogAudience::Provider)
            .await
            .is_ok_and(|c| c.stale != Some(true) && c.fetched_at_ms.is_some_and(|t| t > 0))
    })
    .await
    .unwrap_or(false);
    cache
        .change(|disk| {
            let attempt = disk.attempts.entry(group).or_default();
            let failures = if success {
                0
            } else {
                attempt.failures.saturating_add(1)
            };
            let changed = attempt.failures != failures;
            attempt.failures = failures;
            changed
        })
        .await;
}

pub(super) fn spawn(state: ServerState) {
    tokio::spawn(async move {
        let mut shutdown = state.subscribe_shutdown();
        let mut delay = Duration::from_secs(600);
        loop {
            tokio::select! {
                _=shutdown.changed()=>return,
                _=tokio::time::sleep(delay)=>refresh_one(&state).await,
            }
            delay = Duration::from_secs(60);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn supplier_models_revision_excludes_time_but_includes_staleness_and_exact_ids() {
        let rate = serde_json::Number::from_f64(0.5).unwrap();
        let build = |time, stale| {
            let catalog = Catalog::collect(
                Some(time),
                stale,
                [("mmodel", Some("MiniMax M3"), Some(&rate))],
            );
            let mut s = Supplier::new("family.qoder_cosy", Some("intl"), ProviderType::QoderCosy);
            s.add(ProviderType::QoderCosy, Some(&catalog), None);
            encode(vec![s])
        };
        let first = build(10, false);
        let second = build(11, false);
        assert_eq!(first.etag, second.etag);
        assert_ne!(first.body, second.body);
        assert_ne!(first.etag, build(11, true).etag);
        let mut wire: Value = serde_json::from_slice(&first.body).unwrap();
        let row = &mut wire["suppliers"][0];
        assert_eq!(
            row["models"],
            json!([{"id":"mmodel","displayName":"MiniMax M3","rateMultiplier":"0.5"}])
        );
        row.as_object_mut().unwrap().shift_remove("fetchedAtMs");
        assert_eq!(
            wire["revision"],
            hex::encode(Sha256::digest(
                serde_json::to_vec(&wire["suppliers"]).unwrap()
            ))
        );
    }

    #[test]
    fn supplier_models_limit_utf8_lengths_rows_groups_and_escaped_body() {
        let long = "价".repeat(70);
        let catalog = Catalog::collect(
            Some(1),
            false,
            [
                ("a", Some(long.as_str()), None),
                (&"x".repeat(251), None, None),
                ("private@test.net", None, None),
                ("b", Some("https://private.test"), None),
            ],
        );
        assert!(catalog.truncated);
        assert_eq!(catalog.models.len(), 2);
        assert_eq!(catalog.models[0].display_name.as_ref().unwrap().len(), 198);
        assert!(catalog.models[1].display_name.is_none());

        let ids: Vec<_> = (0..1001)
            .rev()
            .map(|i| format!("{i:04}{}", "x".repeat(246)))
            .collect();
        let name = "\"".repeat(200);
        let big = Catalog::collect(
            Some(1),
            false,
            ids.iter()
                .map(|id| (id.as_str(), Some(name.as_str()), None)),
        );
        assert!(big.truncated);
        assert_eq!(big.models.len(), 1000);
        assert_eq!(big.models[0].id, ids[1000]);
        let keys: Vec<_> = (0..65).map(|i| format!("family.vendor_{i:02}")).collect();
        let data = encode(
            keys.iter()
                .map(|k| {
                    let mut s = Supplier::new(k, None, ProviderType::OpenRouter);
                    s.add(ProviderType::OpenRouter, Some(&big), None);
                    s
                })
                .collect(),
        );
        assert!(data.body.len() <= MAX_RESPONSE);
        let body: Value = serde_json::from_slice(&data.body).unwrap();
        let rows = body["suppliers"].as_array().unwrap();
        assert_eq!(rows.len(), 64);
        assert_eq!(rows[0]["models"].as_array().unwrap().len(), 1000);
        assert!(rows[1]["models"].as_array().unwrap().len() < 1000);
        assert_eq!(rows[1]["truncated"], true);
        assert_eq!(rows[63]["truncated"], true);
    }

    #[test]
    fn supplier_models_refresh_excludes_subscriptions_and_backs_off_per_site() {
        for kind in [ProviderType::ClaudeOAuth, ProviderType::CodexOAuth] {
            let stored = serde_json::from_value(
                json!({"app":"codex","providerType":kind,"providerTypeId":kind.as_str(),
                "provider":{"id":"test","name":"Private","settingsConfig":{}}}),
            )
            .unwrap();
            assert!(!may_refresh(&stored, &AccountStore::default(), DAY_MS));
        }
        let mut source = Source {
            family: "family.qoder_cosy",
            site: Some("cn"),
            key: "one".into(),
        };
        let mut disk = Catalogs::default();
        disk.attempts.insert(
            source.group(),
            Attempt {
                started_ms: 1,
                failures: 0,
            },
        );
        source.key = "two".into();
        assert!(!due(&disk, &source, DAY_MS));
        assert!(due(&disk, &source, DAY_MS + 1));
        disk.attempts.get_mut(&source.group()).unwrap().failures = 2;
        assert!(!due(&disk, &source, DAY_MS + 1));
        source.site = Some("intl");
        assert!(due(&disk, &source, DAY_MS));
    }
}
