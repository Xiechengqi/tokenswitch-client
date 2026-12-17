//! Admin-only diagnostics for official OpenAI API keys. The forwarding path
//! publishes observations; it never waits for a control-plane refresh.
use super::*;
use crate::clients::openai_account::{self as api, Admin, Window};
use crate::domain::providers::{
    openai_account::{generation, Signals, PROFILE},
    registry::profile_by_id,
    runtime::{ProviderRuntimePlan, RuntimeModelPolicy},
};
use crate::domain::usage::query::openai_account::LocalUsage;
use serde_json::json;
use zeroize::Zeroizing;
pub(crate) mod access;
mod diagnostics;
mod vault;

type Result<T> = std::result::Result<T, &'static str>;
const STALE: &str = "stale_provider";
const EXPIRED: &str = "setup_expired";
const REFRESH_MS: i64 = 30 * 60 * 1000;

fn now() -> i64 {
    crate::infra::time::now_ms() as i64
}
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Official {
    last_attempt: Option<i64>,
    last_error: Option<&'static str>,
    data: Option<Value>,
}

struct Setup {
    challenge: String,
    expires: Instant,
    org: String,
    projects: Vec<String>,
    project: String,
    keys: Vec<String>,
    ciphertext: String,
}
impl Setup {
    fn challenge(&self, request: &Command) -> Result<String> {
        if self.expires <= Instant::now() || request.challenge.as_deref() != Some(&self.challenge) {
            return Err(EXPIRED);
        }
        Ok(self.challenge.clone())
    }
}
#[derive(Default)]
struct Slot {
    signals: Mutex<Signals>,
    official: Mutex<Official>,
    // Serializes setup, mutation and synchronization for this provider only.
    gate: AsyncMutex<Option<Setup>>,
    last_probe: Mutex<Option<Instant>>,
}

type Slots = BTreeMap<(String, String), Arc<Slot>>;
#[derive(Default)]
struct ReportCache {
    at: i64,
    day: i64,
    rows: Option<BTreeMap<String, LocalUsage>>,
}
#[derive(Default)]
pub(super) struct Accounts {
    slots: Mutex<Slots>,
    report: AsyncMutex<ReportCache>,
    transport: vault::Transport,
}
impl std::fmt::Debug for Accounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiAccounts").finish_non_exhaustive()
    }
}
impl Accounts {
    fn slot(&self, plan: &ProviderRuntimePlan) -> Arc<Slot> {
        lock(&self.slots)
            .entry((
                plan.provider_key.provider_id.clone(),
                plan.runtime_fingerprint.clone(),
            ))
            .or_default()
            .clone()
    }

    // Called only at the provider commit point while holding the writer.
    pub(super) fn committed(&self, dir: &Path, old: &ProviderStore, new: &ProviderStore) {
        for p in &old.providers {
            if p.resource
                .profile_id
                .as_ref()
                .is_none_or(|id| id.as_str() != PROFILE)
            {
                continue;
            }
            let id = &p.provider.id;
            if !new.providers.iter().any(|n| {
                n.app == p.app
                    && n.provider.id == *id
                    && n.resource.profile_id == p.resource.profile_id
                    && n.resource.credential_generation == p.resource.credential_generation
            }) && vault::remove(dir, id).is_err()
            {
                tracing::warn!("could not remove invalidated OpenAI billing binding");
            }
        }
        lock(&self.slots).retain(|(id, fingerprint), _| {
            new.runtime_plan(AppKind::Codex, id).is_some_and(|plan| {
                plan.runtime_fingerprint == *fingerprint && generation(&plan).is_some()
            })
        });
    }
    pub(super) fn reset(&self) {
        lock(&self.slots).clear();
        if let Ok(mut cache) = self.report.try_lock() {
            *cache = ReportCache::default();
        }
    }
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Action {
    Status,
    Catalog,
    Probe,
    Policy,
    Prepare,
    Discover,
    Keys,
    Bind,
    Sync,
    Disable,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Command {
    pub action: Action,
    provider_id: String,
    provider_revision: u64,
    runtime_fingerprint: String,
    challenge: Option<String>,
    ciphertext: Option<String>,
    project_id: Option<String>,
    key_id: Option<String>,
    probe: Option<diagnostics::Probe>,
    policy: Option<access::Policy>,
}

fn plan_for(store: &ProviderStore, request: &Command) -> Result<Arc<ProviderRuntimePlan>> {
    store
        .runtime_plan(AppKind::Codex, &request.provider_id)
        .filter(|plan| {
            generation(plan).is_some()
                && plan.provider_revision == request.provider_revision
                && plan.runtime_fingerprint == request.runtime_fingerprint
        })
        .ok_or(STALE)
}

fn secret(store: &ProviderStore, request: &Command) -> Result<Zeroizing<String>> {
    let plan = plan_for(store, request)?;
    let crate::domain::providers::runtime::RuntimeAuthRef::StaticCredential { slots, .. } =
        &plan.auth_ref
    else {
        return Err(STALE);
    };
    let slots = slots
        .iter()
        .filter(|s| {
            crate::domain::providers::static_auth::codex_static_slot(s)
                && !plan.extra_headers.iter().any(|h| h.credential_slot == **s)
        })
        .map(String::as_str);
    let stored = store
        .providers
        .iter()
        .find(|p| {
            p.app == AppKind::Codex
                && p.provider.id == request.provider_id
                && p.resource.revision == request.provider_revision
        })
        .ok_or(STALE)?;
    let mut materialized = store
        .materialize_provider_record(stored)
        .map_err(|_| "inference_key")?;
    let result = crate::domain::providers::credentials::unique_runtime_credential(
        &materialized.provider,
        slots,
    )
    .ok()
    .flatten()
    .map(Zeroizing::new)
    .ok_or("inference_key");
    crate::domain::providers::credentials::zeroize_materialized_provider(
        &mut materialized.provider,
    );
    result
}

fn model(plan: &ProviderRuntimePlan) -> String {
    match &plan.model_policy {
        RuntimeModelPolicy::Single { upstream_model } => upstream_model.clone(),
        RuntimeModelPolicy::Passthrough { .. } => profile_by_id(PROFILE)
            .and_then(|p| p.default_upstream_model.clone())
            .or_else(|| plan.test_model.clone())
            .unwrap_or_default(),
    }
}

fn choices(values: &[Value]) -> Vec<String> {
    values
        .iter()
        .filter_map(|p| p["id"].as_str().map(str::to_owned))
        .collect()
}

impl ServerStateInner {
    pub(crate) fn observe_openai_api(
        &self,
        plan: &ProviderRuntimePlan,
        model: Option<&str>,
        headers: &http::HeaderMap,
        status: u16,
        body: &[u8],
    ) {
        if generation(plan).is_none() {
            return;
        }
        let Ok(store) = self.providers.try_read() else {
            return;
        };
        let Some(current) = store.runtime_plan(AppKind::Codex, &plan.provider_key.provider_id)
        else {
            return;
        };
        if current.runtime_fingerprint != plan.runtime_fingerprint
            || current.provider_revision != plan.provider_revision
        {
            return;
        }
        let slot = self.openai_accounts.slot(plan);
        drop(store);
        lock(&slot.signals).observe(now(), model, headers, status, body);
    }

    pub(crate) fn observe_openai_terminal(&self, stored: &StoredProvider, code: Option<&str>) {
        if stored
            .resource
            .profile_id
            .as_ref()
            .is_none_or(|p| p.as_str() != PROFILE)
        {
            return;
        }
        let Ok(store) = self.providers.try_read() else {
            return;
        };
        let Some(plan) = store.runtime_plan(AppKind::Codex, &stored.provider.id) else {
            return;
        };
        if generation(&plan) != Some(stored.resource.credential_generation)
            || plan.provider_revision != stored.resource.revision
        {
            return;
        }
        let slot = self.openai_accounts.slot(&plan);
        drop(store);
        lock(&slot.signals).terminal(now(), code);
    }

    async fn local_openai_usage(&self, id: &str) -> Option<LocalUsage> {
        let mut cache = self.openai_accounts.report.lock().await;
        let window = Window::now();
        let at = now();
        if cache.day != window.today || at - cache.at >= 60000 {
            let scope = share_value_quota::scope(&*self.config.read().await, "", "").ok();
            let dir = self.config_dir.clone();
            let rows = self
                .query_usage(move |usage| {
                    let prices = scope.and_then(|scope| {
                        crate::repository::server_sqlite::value_quota::reporting_snapshot(
                            &dir, &scope,
                        )
                        .ok()
                        .flatten()
                    });
                    usage.openai_account_usage(
                        window.month as u128 * 1000,
                        window.today as u128 * 1000,
                        at as u128,
                        prices.as_deref(),
                    )
                })
                .await
                .ok();
            *cache = ReportCache {
                at,
                day: window.today,
                rows,
            };
        }
        cache
            .rows
            .as_ref()
            .map(|rows| rows.get(id).cloned().unwrap_or_default())
    }

    pub(crate) async fn openai_account_command(
        self: &Arc<Self>,
        request: Command,
    ) -> Result<Value> {
        if request.action == Action::Probe {
            return tokio::time::timeout(Duration::from_secs(45), self.run_openai_probe(&request))
                .await
                .map_err(|_| "timeout")?;
        }
        tokio::time::timeout(
            Duration::from_secs(45),
            self.run_openai_account_command(&request, false),
        )
        .await
        .map_err(|_| "timeout")?
    }

    async fn run_openai_account_command(
        &self,
        request: &Command,
        automatic: bool,
    ) -> Result<Value> {
        let (plan, slot) = {
            let store = self.providers.read().await;
            let plan = plan_for(&store, request)?;
            let slot = self.openai_accounts.slot(&plan);
            (plan, slot)
        };
        let id = &request.provider_id;
        let dir = &self.config_dir;
        let epoch = generation(&plan).ok_or(STALE)?;
        let result = if request.action == Action::Status {
            let usage = self.local_openai_usage(id).await;
            let enabled = vault::file(dir, id).is_file();
            let policy = self.openai_access_policy(&plan).await?;
            let official = lock(&slot.official);
            json!({"signals":lock(&slot.signals).current(now()),"local":usage,
                "capabilities":diagnostics::describe(&plan),"policy":policy,
                "enabled":enabled,"official":enabled.then_some(&*official)})
        } else {
            let mut setup = slot.gate.try_lock().map_err(|_| "busy")?;
            let store = self.providers.read().await;
            plan_for(&store, request)?;
            if request.action == Action::Policy {
                drop(store);
                let policy = request.policy.as_ref().ok_or("invalid_policy")?;
                return self.save_openai_access_policy(&plan, policy).await;
            }
            if request.action == Action::Disable {
                vault::remove(dir, id)?;
                *lock(&slot.official) = Official::default();
                *setup = None;
                return Ok(json!({}));
            }
            let inference = secret(&store, request)?;
            drop(store);
            let transport = &self.openai_accounts.transport;
            match request.action {
                Action::Catalog => {
                    if lock(&slot.signals)
                        .catalog
                        .as_ref()
                        .is_none_or(|c| now() - c.at >= 10000)
                    {
                        let (catalog, hint) = api::catalog(&inference, model(&plan), now()).await;
                        let mut signals = lock(&slot.signals);
                        signals.catalog = Some(catalog);
                        if hint.is_some() {
                            signals.organization_hint = hint;
                        }
                    }
                    json!({})
                }
                Action::Prepare => {
                    let public_key = transport.public_key().await?;
                    let challenge = uuid::Uuid::new_v4().to_string();
                    *setup = Some(Setup {
                        challenge: challenge.clone(),
                        expires: Instant::now() + Duration::from_secs(600),
                        org: String::new(),
                        projects: vec![],
                        project: String::new(),
                        keys: vec![],
                        ciphertext: String::new(),
                    });
                    json!({"publicKey":public_key,"challenge":challenge})
                }
                Action::Discover => {
                    let flow = setup.as_mut().ok_or(EXPIRED)?;
                    let challenge = flow.challenge(request)?;
                    let ciphertext = request.ciphertext.as_deref().ok_or(EXPIRED)?;
                    let token = transport.open(ciphertext, challenge).await?;
                    let discovered = Admin::new(&token)?.discover().await?;
                    flow.org = discovered["organization"]["id"]
                        .as_str()
                        .ok_or(EXPIRED)?
                        .into();
                    flow.projects = choices(discovered["projects"].as_array().ok_or(EXPIRED)?);
                    flow.ciphertext = ciphertext.into();
                    flow.keys.clear();
                    discovered
                }
                Action::Keys => {
                    let flow = setup.as_mut().ok_or(EXPIRED)?;
                    let challenge = flow.challenge(request)?;
                    let project = request
                        .project_id
                        .as_ref()
                        .filter(|id| flow.projects.contains(id))
                        .ok_or("invalid_id")?;
                    let token = transport.open(&flow.ciphertext, challenge).await?;
                    let keys = Admin::new(&token)?.keys(project, &inference).await?;
                    flow.keys = choices(&keys);
                    flow.project = project.clone();
                    json!({"keys":keys})
                }
                Action::Bind => {
                    let flow = setup.as_ref().ok_or(EXPIRED)?;
                    let challenge = flow.challenge(request)?;
                    let key = request
                        .key_id
                        .as_ref()
                        .filter(|id| flow.keys.contains(id))
                        .ok_or("key_mismatch")?;
                    if request.project_id.as_ref() != Some(&flow.project) {
                        return Err("scope_mismatch");
                    }
                    let mut token = transport.open(&flow.ciphertext, challenge).await?;
                    Admin::new(&token)?
                        .verify(&flow.project, key, &inference)
                        .await?;
                    let binding = vault::Binding {
                        token: std::mem::take(&mut *token),
                        org: flow.org.clone(),
                        project: flow.project.clone(),
                        key_id: key.clone(),
                    };
                    let store = self.providers.read().await;
                    plan_for(&store, request)?;
                    if !Arc::ptr_eq(&slot, &self.openai_accounts.slot(&plan)) {
                        return Err(STALE);
                    }
                    vault::save(dir, id, epoch, &inference, &binding)?;
                    *lock(&slot.official) = Official::default();
                    *setup = None;
                    json!({})
                }
                Action::Sync => {
                    let at = now();
                    let interval = if automatic { REFRESH_MS } else { 30000 };
                    if lock(&slot.official)
                        .last_attempt
                        .is_some_and(|time| at - time < interval)
                    {
                        return Ok(json!({}));
                    }
                    let result = tokio::time::timeout(Duration::from_secs(40), async {
                        let binding = vault::read(dir, id, epoch, &inference)?;
                        Admin::new(&binding.token)?
                            .sync(&binding.org, &binding.project, &binding.key_id, &inference)
                            .await
                    })
                    .await
                    .unwrap_or(Err("timeout"));
                    let mut view = lock(&slot.official);
                    view.last_attempt = Some(at);
                    match result {
                        Ok(data) => {
                            view.data = Some(data);
                            view.last_error = None;
                        }
                        Err(error) => view.last_error = Some(error),
                    }
                    json!({})
                }
                Action::Disable | Action::Status | Action::Policy | Action::Probe => unreachable!(),
            }
        };
        let store = self.providers.read().await;
        plan_for(&store, request)?;
        if !Arc::ptr_eq(&slot, &self.openai_accounts.slot(&plan)) {
            return Err(STALE);
        }
        Ok(result)
    }

    pub(super) async fn refresh_openai_accounts(&self) {
        if self.market_workspace.management_locked() && !self.market_workspace.access().2 {
            return;
        }
        let targets = {
            let store = self.providers.read().await;
            store
                .providers
                .iter()
                .filter_map(|p| {
                    if p.resource.profile_id.as_ref()?.as_str() != PROFILE {
                        return None;
                    }
                    let id = &p.provider.id;
                    let plan = store.runtime_plan(AppKind::Codex, id)?;
                    generation(&plan)?;
                    if !vault::file(&self.config_dir, id).is_file() {
                        return None;
                    }
                    let slot = self.openai_accounts.slot(&plan);
                    if lock(&slot.official)
                        .last_attempt
                        .is_some_and(|time| now() - time < REFRESH_MS)
                    {
                        return None;
                    }
                    Some(Command {
                        action: Action::Sync,
                        provider_id: id.clone(),
                        provider_revision: plan.provider_revision,
                        runtime_fingerprint: plan.runtime_fingerprint.clone(),
                        challenge: None,
                        ciphertext: None,
                        project_id: None,
                        key_id: None,
                        probe: None,
                        policy: None,
                    })
                })
                .collect::<Vec<_>>()
        };
        for target in targets {
            if self.is_shutting_down() {
                break;
            }
            let _ = self.run_openai_account_command(&target, true).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::providers::{
        credentials::{CredentialPatch, ProviderWriteDraft},
        model::Provider,
        registry::ProfileId,
    };
    fn draft(value: &str, expected_revision: Option<u64>) -> ProviderWriteDraft {
        ProviderWriteDraft {
            app: AppKind::Codex,
            provider: Provider {
                id: "account-fixture".into(),
                name: "Key".into(),
                settings_config: json!({"modelMapping":{"mode":"passthrough"}}),
                category: None,
                meta: None,
                extra: Default::default(),
            },
            profile_id: Some(ProfileId::parse(PROFILE).unwrap()),
            custom_binding: None,
            expected_revision,
            client_request_id: None,
            credential_patches: BTreeMap::from([(
                "/settingsConfig/apiKey".into(),
                CredentialPatch::Replace {
                    value: value.into(),
                },
            )]),
        }
    }
    fn status(plan: &ProviderRuntimePlan) -> Command {
        serde_json::from_value(json!({"action":"status","providerId":plan.provider_key.provider_id,
            "providerRevision":plan.provider_revision,"runtimeFingerprint":plan.runtime_fingerprint})).unwrap()
    }

    #[tokio::test]
    async fn provider_identity_gates_and_retires_evidence_and_billing() {
        let state = crate::state::tests::test_state();
        let first = state
            .upsert_provider_draft_command(draft("first-fixture-key", None))
            .await
            .unwrap()
            .unwrap();
        let id = &first.provider.id;
        let store = state.providers_snapshot().await;
        let plan = store.runtime_plan(AppKind::Codex, id).unwrap();
        assert_eq!(
            secret(&store, &status(&plan)).unwrap().as_str(),
            "first-fixture-key"
        );
        let mut wrong = plan.as_ref().clone();
        wrong.endpoint = "https://other.example/v1".into();
        assert_eq!(generation(&wrong), None);
        wrong = plan.as_ref().clone();
        wrong.profile_id = ProfileId::parse("codex.openai_oauth").unwrap();
        assert_eq!(generation(&wrong), None);
        let mut headers = http::HeaderMap::new();
        headers.insert("x-ratelimit-remaining-tokens", "99".parse().unwrap());
        state.observe_openai_api(
            &plan,
            Some("test-model"),
            &headers,
            429,
            br#"{"error":{"code":"insufficient_quota"}}"#,
        );
        let slot = state.openai_accounts.slot(&plan);
        lock(&slot.signals).catalog = Some(crate::domain::providers::openai_account::Catalog {
            at: now(),
            status: "ok",
            count: Some(2),
            model: model(&plan),
            visible: Some(true),
        });
        let view = state.openai_account_command(status(&plan)).await.unwrap();
        assert_eq!(view["signals"]["billing"]["status"], "insufficient_quota");
        assert_eq!(view["signals"]["models"][0]["limits"][0]["remaining"], 99);
        assert!(!view.to_string().contains("first-fixture-key"));
        state.observe_openai_terminal(&first, None);
        assert!(lock(&slot.signals).billing.is_none());
        let binding = vault::Binding {
            token: "test-admin".into(),
            org: "org".into(),
            project: "proj".into(),
            key_id: "key".into(),
        };
        vault::save(
            &state.config_dir,
            id,
            generation(&plan).unwrap(),
            "first-fixture-key",
            &binding,
        )
        .unwrap();
        state
            .upsert_provider_draft_command(draft(
                "second-fixture-key",
                Some(first.resource.revision),
            ))
            .await
            .unwrap()
            .unwrap();
        assert!(!vault::file(&state.config_dir, id).exists());
        assert_eq!(
            state
                .openai_account_command(status(&plan))
                .await
                .unwrap_err(),
            STALE
        );
        state.observe_openai_terminal(&first, Some("invalid_api_key"));
        let current = state
            .providers_snapshot()
            .await
            .runtime_plan(AppKind::Codex, id)
            .unwrap();
        let view = state
            .openai_account_command(status(&current))
            .await
            .unwrap();
        assert!(view["signals"]["models"].as_array().unwrap().is_empty());
        assert!(view["signals"]["inference"].is_null());
        assert_eq!(view["enabled"], false);
    }
}
