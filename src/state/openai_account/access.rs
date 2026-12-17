//! Explicit per-Share opt-ins for public API features that are not part of
//! the legacy tool grant. Persist opaque scope digests, never user emails.
use super::*;
use crate::domain::settings::config::ServerConfig;
use crate::domain::sharing::{router_contract::ShareGrantManager, shares::Share};

const INVALID: &str = "invalid_policy";
#[derive(Default, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Access {
    #[serde(default)]
    audio: bool,
    #[serde(default)]
    video: bool,
    #[serde(default)]
    persistent: bool,
    #[serde(default)]
    background: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Policy {
    revision: String,
    scope: String,
    allow: Access,
}
type Grants = BTreeMap<String, Access>;

fn scope(
    config: &ServerConfig,
    plan: &ProviderRuntimePlan,
    share: &Share,
    email: &str,
) -> Option<String> {
    let identity = config.registered_router_identity()?;
    let generation = generation(plan)?;
    let email = email.trim().to_ascii_lowercase();
    let grant = share.user_grants.get(&email)?;
    if !share.enabled
        || share.status != "active"
        || !grant.active
        || grant.manager == ShareGrantManager::RouterShareMarket
        || !share
            .bindings
            .iter()
            .any(|b| b.app == AppKind::Codex && b.provider_id == plan.provider_key.provider_id)
    {
        return None;
    }
    let key = json!([
        config.router_api_base(),
        identity.installation_id,
        share.id,
        share.config_revision,
        email,
        grant.revision,
        plan.provider_key.provider_id,
        plan.runtime_fingerprint,
        generation
    ]);
    Some(hex::encode(Sha256::digest(key.to_string())))
}

fn path(dir: &Path, plan: &ProviderRuntimePlan) -> PathBuf {
    dir.join("openai-access").join(format!(
        "{}.json",
        hex::encode(Sha256::digest(plan.provider_key.provider_id.as_bytes()))
    ))
}
fn read(dir: &Path, plan: &ProviderRuntimePlan) -> Result<Grants> {
    let file = path(dir, plan);
    match std::fs::symlink_metadata(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Grants::new()),
        Ok(m) if m.is_file() && m.len() <= 1024 * 1024 => {
            serde_json::from_slice(&std::fs::read(file).map_err(|_| INVALID)?).map_err(|_| INVALID)
        }
        _ => Err(INVALID),
    }
}
fn revision(grants: &Grants) -> String {
    hex::encode(Sha256::digest(
        serde_json::to_vec(grants).expect("serializable permissions"),
    ))
}
pub(crate) fn permitted(
    dir: &Path,
    config: &ServerConfig,
    plan: &ProviderRuntimePlan,
    share: &Share,
    email: &str,
    features: &[String],
) -> bool {
    if features.is_empty() {
        return true;
    }
    let Some(id) = scope(config, plan, share, email) else {
        return false;
    };
    let Ok(grants) = read(dir, plan) else {
        return false;
    };
    grants.get(&id).is_some_and(|allow| {
        features.iter().all(|flag| match flag.as_str() {
            "audio" => allow.audio,
            "video" => allow.video,
            "persistent" => allow.persistent,
            "background" => allow.background,
            _ => false,
        })
    })
}

impl ServerStateInner {
    pub(super) async fn openai_access_policy(&self, plan: &ProviderRuntimePlan) -> Result<Value> {
        let config = self.config_snapshot().await;
        let grants = read(&self.config_dir, plan)?;
        let mut rows = vec![];
        let shares = self.shares.read().await;
        for share in &shares.shares {
            for email in share.user_grants.keys() {
                if let Some(id) = scope(&config, plan, share, email) {
                    rows.push(json!({"scope":id,"email":email,"share":share.display_name.as_deref().unwrap_or(&share.id),
                        "allow":grants.get(&id).cloned().unwrap_or_default()}));
                }
            }
        }
        Ok(json!({"revision":revision(&grants),"rows":rows}))
    }

    pub(super) async fn save_openai_access_policy(
        &self,
        plan: &ProviderRuntimePlan,
        policy: &Policy,
    ) -> Result<Value> {
        let _gate = self.shares_persistence.gate.lock().await;
        let config = self.config_snapshot().await;
        let providers = self.providers.read().await;
        let current = providers
            .runtime_plan(AppKind::Codex, &plan.provider_key.provider_id)
            .ok_or(STALE)?;
        if current.runtime_fingerprint != plan.runtime_fingerprint
            || current.provider_revision != plan.provider_revision
        {
            return Err(STALE);
        }
        let shares = self.shares.read().await;
        let mut active = BTreeSet::new();
        for share in &shares.shares {
            for email in share.user_grants.keys() {
                if let Some(id) = scope(&config, plan, share, email) {
                    active.insert(id);
                }
            }
        }
        let dir = &self.config_dir;
        let mut grants = read(dir, plan)?;
        if !active.contains(&policy.scope) || revision(&grants) != policy.revision {
            return Err(STALE);
        }
        grants.retain(|id, _| active.contains(id));
        if policy.allow == Access::default() {
            grants.remove(&policy.scope);
        } else {
            grants.insert(policy.scope.clone(), policy.allow.clone());
        }
        let bytes = serde_json::to_vec(&grants).map_err(|_| INVALID)?;
        if bytes.len() > 1024 * 1024 {
            return Err(INVALID);
        }
        crate::infra::storage::write_bytes_atomic(&path(dir, plan), &bytes).map_err(|_| INVALID)?;
        Ok(json!({}))
    }
}
