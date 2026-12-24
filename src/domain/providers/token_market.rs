//! Reviewed execution routes, keyed by Registry driver and buyer API.
//! This contract is also the input to the Router's release-time importer.
//! New drivers and driver revisions are closed until explicitly reviewed.
use super::{
    model::AppKind,
    registry::{self, CreationPolicy, DriverBinding, ProfileVisibility, UpstreamProtocol},
    runtime::ProviderRuntimePlan,
};
use serde::Deserialize;
use std::{collections::BTreeMap, sync::OnceLock};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Wire {
    Responses,
    Messages,
    Chat,
    Gemini,
    Bedrock,
    Devin,
    Qoder,
    Buddy,
    Zen,
    Trae,
    Kiro,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Metering {
    Text,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Contract {
    revision: u32,
    protocol: UpstreamProtocol,
    #[serde(default)]
    #[cfg_attr(not(test), allow(dead_code))]
    custom_providers: BTreeMap<registry::AuthScheme, super::model::ProviderType>,
    custom_app: Option<AppKind>,
    blocked: Option<String>,
    /// The upstream reports no tokens. The Router counts the text instead.
    /// The Router imports this field. Here it only has to be reviewed.
    #[serde(default)]
    #[cfg_attr(not(test), allow(dead_code))]
    metering: Option<Metering>,
    routes: BTreeMap<String, Wire>,
}
fn contracts() -> &'static BTreeMap<String, Contract> {
    static CONTRACTS: OnceLock<BTreeMap<String, Contract>> = OnceLock::new();
    CONTRACTS.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../assets/contract/token-market-capabilities.json"
        ))
        .expect("checked Token Market contract")
    })
}

pub(crate) fn app(api: &str) -> Option<AppKind> {
    match api {
        "responses" | "chat" => Some(AppKind::Codex),
        "messages" => Some(AppKind::Claude),
        "gemini" => Some(AppKind::Gemini),
        _ => None,
    }
}

pub(crate) fn route(plan: &ProviderRuntimePlan, api: &str) -> Option<Wire> {
    let c = contracts().get(plan.driver_id.as_str())?;
    if c.blocked.is_some()
        || app(api)? != plan.provider_key.app
        || c.revision != plan.driver_contract_revision
        || c.protocol != plan.upstream_protocol
    {
        return None;
    }
    let profile = registry::profile_by_id(plan.profile_id.as_str())?;
    if profile.app != plan.provider_key.app
        || profile.creation_policy != CreationPolicy::CreateAllowed
        || profile.visibility != ProfileVisibility::Visible
    {
        return None;
    }
    match &profile.driver_binding {
        DriverBinding::Fixed { driver_id } if driver_id != &plan.driver_id => return None,
        DriverBinding::Custom { custom_policy_id }
            if c.custom_app != Some(plan.provider_key.app)
                || !registry::provider_registry()
                    .custom_policies
                    .iter()
                    .any(|policy| {
                        policy.custom_policy_id == *custom_policy_id
                            && policy.allowed_driver_ids.contains(&plan.driver_id)
                    }) =>
        {
            return None
        }
        _ => {}
    }
    c.routes.get(api).copied()
}
pub(crate) fn apis(plan: &ProviderRuntimePlan) -> Vec<String> {
    ["messages", "responses", "chat", "gemini"]
        .into_iter()
        .filter(|api| route(plan, api).is_some())
        .map(String::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::providers::registry::{provider_registry, DriverBinding};
    #[test]
    fn token_market_contract_is_pinned_to_every_creatable_driver_and_surface() {
        let registry = provider_registry();
        for (id, contract) in contracts() {
            let d = registry
                .drivers
                .iter()
                .find(|d| d.driver_id.as_str() == id)
                .unwrap();
            assert_eq!(d.upstream_protocol, contract.protocol);
            assert_eq!(d.driver_contract_revision, contract.revision);
            assert_eq!(contract.metering.is_some(), id == "special.muse_web");
            assert!(contract.custom_providers.is_empty() || contract.custom_app.is_some());
            assert!(contract.blocked.is_none(), "{id}");
            assert!(
                !contract.routes.is_empty() && contract.routes.keys().all(|a| app(a).is_some())
            );
        }
        for family in &registry.families {
            for surface in &family.surfaces {
                let profile = registry
                    .profiles
                    .iter()
                    .find(|p| p.profile_id == surface.profile_id)
                    .unwrap();
                if profile.creation_policy != CreationPolicy::CreateAllowed
                    || profile.visibility != ProfileVisibility::Visible
                {
                    continue;
                }
                if let DriverBinding::Fixed { driver_id } = &profile.driver_binding {
                    let contract = &contracts()[driver_id.as_str()];
                    assert!(
                        contract.routes.keys().any(|a| app(a) == Some(surface.app)),
                        "{}",
                        profile.profile_id
                    );
                }
            }
        }
    }
}
