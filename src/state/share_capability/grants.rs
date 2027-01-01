use super::*;
use crate::domain::accounts::capability_evidence::AccountCapabilityObservationState;
use crate::domain::providers::runtime::RuntimeConfigurationState;
use crate::domain::providers::share_operations::{observed_account_state, provider_enabled};
use crate::domain::sharing::router_contract::{ShareGrantManager, ShareUserGrantEdit};
use crate::domain::sharing::shares::{normalize_verified_email, share_enabled_apps, ShareBinding};
use std::collections::BTreeSet;

const TOKEN_GAP: &str = "resource_not_in_token_ledger";

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct GrantPreviewInput {
    expected_config_revision: u64,
    #[serde(default)]
    subject: Option<String>,
    #[serde(default)]
    grant_capability_edits: BTreeMap<String, GrantCapabilityEdit>,
    #[serde(default)]
    user_grant_edits: BTreeMap<String, ShareUserGrantEdit>,
    #[serde(default)]
    share_token_limit: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PermissionRow {
    operation: ShareOperation,
    available: bool,
    available_apps: Vec<String>,
    selected: bool,
    needs_reconfirm: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    codex_billing: Vec<CodexBillingCoverage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usd_available: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CodexBillingCoverage {
    app: String,
    binding: String,
    status: &'static str,
    routes: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    bounded_defaults: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    store_scope: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    image_prices: Vec<ImageRoutePrice>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ImageRoutePrice {
    surface: &'static str,
    model: String,
    variant: &'static str,
    status: &'static str,
}

fn image_price_checks(
    websocket: bool,
    policy: &crate::domain::usage::image::CodexImagePolicy,
    chat_model: &str,
    op: ShareOperation,
    binding: &str,
    snapshot: Option<&PricingSnapshot>,
) -> Vec<ImageRoutePrice> {
    use crate::domain::usage::{
        image::SUBSCRIPTION_DEFAULT, value_pricing::codex_tools::verification,
    };
    let mut checks = Vec::new();
    let variants: &[&str] = if op == ShareOperation::ImageEdit {
        &["high/plain", "high/mask", "low/plain", "low/mask"]
    } else {
        &["1024x1024/medium"]
    };
    for (surface, name, enabled) in [
        ("images", SUBSCRIPTION_DEFAULT, policy.api == "images"),
        (
            "images-bridge",
            policy.driver.as_str(),
            policy.api == "images-bridge",
        ),
        ("http", chat_model, policy.chat != "disabled"),
        ("ws", chat_model, policy.chat != "disabled" && websocket),
    ] {
        if !enabled {
            continue;
        }
        let model = snapshot.and_then(|s| {
            s.models
                .get(s.exact_aliases.get(name).map_or(name, String::as_str))
        });
        let prefix = format!("image.output/codex-v1/{surface}/{SUBSCRIPTION_DEFAULT}/");
        for &variant in variants {
            let mut keys = vec![format!("{prefix}1024x1024/medium")];
            if op == ShareOperation::ImageEdit {
                keys.push(format!("{prefix}reference/{variant}"));
            }
            let status = match model {
                Some(m)
                    if (surface == "images" || m.supported_tiers().next().is_some())
                        && keys
                            .iter()
                            .all(|k| m.resources.get(k).is_some_and(|v| v != "0")) =>
                {
                    if keys
                        .iter()
                        .all(|k| verification(&m.resources, binding, k).is_some())
                    {
                        "ready"
                    } else {
                        "verification"
                    }
                }
                _ => "price",
            };
            checks.push(ImageRoutePrice {
                surface,
                model: name.to_string(),
                variant,
                status,
            });
        }
    }
    checks
}

fn codex_billing_coverage(
    runtime: &crate::domain::providers::runtime::ProviderRuntimePlan,
    app: AppKind,
    op: ShareOperation,
    binding: String,
    store_scope: &str,
    snapshot: Option<&PricingSnapshot>,
    negotiated: bool,
) -> CodexBillingCoverage {
    use crate::domain::usage::value_pricing::codex_tools::{verification, Verification};
    let mut result = CodexBillingCoverage {
        app: app_name(app),
        binding,
        status: "price",
        routes: Vec::new(),
        bounded_defaults: false,
        store_scope: (op == ShareOperation::FileSearch).then(|| store_scope.to_string()),
        image_prices: Vec::new(),
    };
    if !negotiated {
        result.status = "upgrade";
        return result;
    }
    if op.resource() == "tool.code_execution" {
        result.status = "container";
        return result;
    }
    let is_image = matches!(
        op,
        ShareOperation::ImageEdit | ShareOperation::ImageGenerate
    );
    use crate::domain::providers::{
        model::DEFAULT_CODEX_IMAGE_RESPONSES_MODEL,
        runtime::{split_probe_model_modifier, RuntimeModelPolicy},
    };
    use crate::domain::usage::{
        image::CodexImagePolicy,
        value_pricing::codex_tools::{image_model, OUTBOUND_WEB_SEARCH},
    };
    let Some(policy) = CodexImagePolicy::from_plan(runtime) else {
        return result;
    };
    let fixed = match &runtime.model_policy {
        RuntimeModelPolicy::Single { upstream_model } => Some(upstream_model.as_str()),
        _ => None,
    };
    let probe = split_probe_model_modifier(
        runtime
            .test_model
            .as_deref()
            .unwrap_or(DEFAULT_CODEX_IMAGE_RESPONSES_MODEL),
    )
    .0;
    let chat_model = fixed.unwrap_or(&probe);
    let websocket = runtime
        .driver_options
        .get("codexWebsocketEnabled")
        .is_none_or(|v| v == true);
    if is_image {
        result.image_prices = image_price_checks(
            websocket,
            &policy,
            chat_model,
            op,
            &result.binding,
            snapshot,
        );
    }
    let Some(snapshot) = snapshot else {
        return result;
    };
    let canonical = |model: &str| {
        snapshot
            .exact_aliases
            .get(model)
            .map_or_else(|| model.to_string(), Clone::clone)
    };
    let preferred = [
        canonical(chat_model),
        canonical(&policy.driver),
        canonical(crate::domain::usage::image::SUBSCRIPTION_DEFAULT),
    ];
    // The wire list is capped at 32. Show active drivers and the configured
    // probe before older catalog entries when the model is passed through.
    let mut models: Vec<_> = snapshot
        .models
        .iter()
        .filter(|(_, model)| !model.resources.is_empty())
        .collect();
    models.sort_by_key(|(name, _)| !preferred.contains(name));
    // Include additional priced passthrough drivers without expanding the
    // permission response to the full price book. Keep the probe first.
    if is_image && fixed.is_none() && policy.chat != "disabled" {
        let filter = runtime.model_policy.request_filter();
        for (name, model) in &models {
            if *name == &preferred[0]
                || name.len() > 256
                || name.starts_with("gpt-image-")
                || filter.is_some_and(|f| !f.allows(name))
                || !model.resources.keys().any(|key| {
                    key.starts_with("image.output/codex-v1/http/")
                        || (websocket && key.starts_with("image.output/codex-v1/ws/"))
                })
            {
                continue;
            }
            let rows = image_price_checks(
                websocket,
                &policy,
                name,
                op,
                &result.binding,
                Some(snapshot),
            );
            let chat = rows
                .into_iter()
                .filter(|row| matches!(row.surface, "http" | "ws") && row.status == "ready")
                .collect::<Vec<_>>();
            // Router validates at most 16 image prices per app (32 route names).
            if result.image_prices.len() + chat.len() > 16 {
                break;
            }
            result.image_prices.extend(chat);
        }
    }
    let prefix = format!("{}/codex-v1/", op.resource());
    let mut priced = false;
    for (name, model) in models {
        for (key, rate) in &model.resources {
            let Some(tail) = key.strip_prefix(&prefix) else {
                continue;
            };
            let Some((surface, variant)) = tail.split_once('/') else {
                continue;
            };
            if surface == "ws" && !websocket {
                continue;
            }
            let verified = |key: &str| verification(&model.resources, &result.binding, key);
            let execution_model = match surface {
                "http" | "ws" if !is_image || policy.chat != "disabled" => fixed,
                "images" if is_image && policy.api == "images" => variant.split('/').next(),
                "images-bridge" if is_image && policy.api == "images-bridge" => {
                    Some(policy.driver.as_str())
                }
                _ => continue,
            };
            if rate == "0"
                || execution_model.is_some_and(|m| {
                    snapshot.exact_aliases.get(m).map_or(m, String::as_str) != name
                })
            {
                continue;
            }
            if surface != "images" && model.supported_tiers().next().is_none() {
                continue;
            }
            let coverage = verified(key);
            let mut covered = coverage.is_some();
            let mut bounded = coverage == Some(Verification::Bounded);
            match op {
                ShareOperation::ImageEdit => {
                    let Some((image, input)) = variant.split_once("/reference/") else {
                        continue;
                    };
                    if !image_model(image)
                        || !matches!(input, "high/plain" | "high/mask" | "low/plain" | "low/mask")
                    {
                        continue;
                    }
                    let output = format!("{prefix}{surface}/{image}/1024x1024/medium");
                    if model.resources.get(&output).is_none_or(|r| r == "0") {
                        continue;
                    }
                    let output_coverage = verified(&output);
                    covered &= output_coverage.is_some();
                    bounded |= output_coverage == Some(Verification::Bounded);
                }
                ShareOperation::ImageGenerate
                    if !variant
                        .strip_suffix("/1024x1024/medium")
                        .is_some_and(image_model) =>
                {
                    continue
                }
                ShareOperation::WebSearch if variant != OUTBOUND_WEB_SEARCH => continue,
                ShareOperation::FileSearch
                    if !variant.split_once('/').is_some_and(|(scope, id)| {
                        scope == store_scope
                            && id.len() == 64
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    }) =>
                {
                    continue
                }
                _ => {}
            }
            priced = true;
            result.bounded_defaults |= covered && bounded;
            if covered && result.routes.len() < 32 {
                let route = format!("{name} · {surface}");
                if !result.routes.contains(&route) {
                    result.routes.push(route);
                }
            }
        }
    }
    result.status = if !result.routes.is_empty() {
        "ready"
    } else if priced {
        "verification"
    } else {
        "price"
    };
    result
}

struct GrantProposal {
    permissions: GrantCapabilities,
    required: Vec<CoverageAcknowledgement>,
    ticket: PreviewTicket,
}

fn eligible_bindings<'a>(
    share: &'a Share,
    user: &'a ShareUserPolicy,
    providers: &'a ProviderStore,
) -> impl Iterator<Item = &'a ShareBinding> {
    let enabled = share_enabled_apps(share);
    share.bindings.iter().filter(move |binding| {
        enabled.contains(&binding.app)
            && (user.allowed_apps.is_empty() || user.allowed_apps.contains(&binding.app))
            && !providers.surface_is_disabled(binding.app, &binding.provider_id)
    })
}

fn bindings_unavailable(share: &Share, user: &ShareUserPolicy, providers: &ProviderStore) -> bool {
    eligible_bindings(share, user, providers).any(|binding| {
        providers
            .runtime_plan(binding.app, &binding.provider_id)
            .is_none_or(|runtime| {
                runtime.configuration_state == RuntimeConfigurationState::NeedsAttention
            })
    })
}

fn available_bindings(
    share: &Share,
    user: &ShareUserPolicy,
    providers: &ProviderStore,
    accounts: &AccountStore,
    op: ShareOperation,
) -> Vec<OperationBinding> {
    let now = now_ms() as i64;
    eligible_bindings(share, user, providers)
        .filter_map(|binding| {
            let runtime = providers.runtime_plan(binding.app, &binding.provider_id)?;
            if !implemented(&runtime, op)
                || runtime.configuration_state == RuntimeConfigurationState::NeedsAttention
                || observed_account_state(&runtime, accounts, op, now)
                    == Some(AccountCapabilityObservationState::Unsupported)
            {
                return None;
            }
            Some(OperationBinding {
                app: app_name(binding.app),
                fingerprint: grant_binding_fingerprint(share, binding.app, &runtime),
            })
        })
        .collect()
}

fn token_conditions(
    share: &Share,
    permissions: &GrantCapabilities,
) -> Vec<CoverageAcknowledgement> {
    let mut result = Vec::new();
    for (email, grant) in &share.user_grants {
        let Some(policy) = permissions
            .get(email)
            .filter(|_| grant.active && grant.manager != ShareGrantManager::RouterShareMarket)
        else {
            continue;
        };
        let uses_tokens = std::iter::once(&grant.policy)
            .chain(grant.pending_value_quota.as_ref().map(|p| &p.policy))
            .any(|terms| unit(share, Some(terms)) == "tokens");
        if !uses_tokens {
            continue;
        }
        for (op, bindings) in &policy.operation_bindings {
            for binding in bindings {
                let id = condition(email, "tokens", *op, &binding.fingerprint, TOKEN_GAP);
                if !policy.coverage_acknowledgements.iter().any(|a| {
                    a.condition == id
                        && a.scope == *email
                        && !a.actor.is_empty()
                        && a.accepted_at_ms > 0
                }) {
                    result.push(CoverageAcknowledgement {
                        condition: id,
                        scope: email.clone(),
                        operation: *op,
                        quota_unit: "tokens".into(),
                        binding_fingerprint: binding.fingerprint.clone(),
                        actor: String::new(),
                        accepted_at_ms: 0,
                    });
                }
            }
        }
    }
    result.sort_by(|a, b| a.condition.cmp(&b.condition));
    result
}

fn stage_grants(
    share: &Share,
    user_grant_edits: Option<&BTreeMap<String, ShareUserGrantEdit>>,
    user_grants: Option<&BTreeMap<String, crate::domain::sharing::router_contract::ShareUserGrant>>,
    share_token_limit: Option<i64>,
) -> anyhow::Result<Share> {
    let mut draft = ShareStore {
        shares: vec![share.clone()],
        ..Default::default()
    };
    draft
        .apply_settings_patch(
            &share.id,
            ShareSettingsPatch {
                user_grant_edits: user_grant_edits.filter(|e| !e.is_empty()).cloned(),
                user_grants: user_grants.cloned(),
                token_limit: share_token_limit,
                ..Default::default()
            },
        )
        .map_err(|error| anyhow::anyhow!(error))
}

fn grant_proposal(
    original: &Share,
    draft: &Share,
    edits: &BTreeMap<String, GrantCapabilityEdit>,
    providers: &ProviderStore,
    accounts: &AccountStore,
    pricing: Option<&str>,
) -> anyhow::Result<GrantProposal> {
    anyhow::ensure!(edits.len() <= 500, "invalid capability preview size");
    let mut permissions = draft
        .grant_capabilities
        .clone()
        .context("CAPABILITY_UPGRADE_REQUIRED")?;
    for (email, edit) in edits {
        anyhow::ensure!(
            normalize_verified_email(email).map_err(|_| anyhow::anyhow!("invalid grant email"))?
                == *email,
            "invalid grant email"
        );
        edit.validate().map_err(anyhow::Error::msg)?;
        let previous = original.user_grants.get(email);
        anyhow::ensure!(
            previous.map_or(0, |g| g.revision) == edit.expected_revision,
            "CAPABILITY_STATE_CHANGED"
        );
        let grant = draft
            .user_grants
            .get(email)
            .filter(|g| g.active && g.manager != ShareGrantManager::RouterShareMarket)
            .context("CAPABILITY_STATE_CHANGED")?;
        let mut policy = permissions.remove(email).unwrap_or_default();
        let mut operations = edit.operations.clone();
        operations.sort_unstable();
        let additions = operations.iter().filter(|operation| {
            !policy.allowed_operations.contains(operation) || edit.reconfirm.contains(operation)
        });
        let mut additions = additions.peekable();
        if additions.peek().is_some() {
            anyhow::ensure!(
                !bindings_unavailable(draft, &grant.policy, providers),
                "CAPABILITY_STATE_CHANGED"
            );
            for operation in additions {
                let bindings =
                    available_bindings(draft, &grant.policy, providers, accounts, *operation);
                anyhow::ensure!(!bindings.is_empty(), "CAPABILITY_NOT_SUPPORTED");
                policy.operation_bindings.insert(*operation, bindings);
            }
        }
        policy
            .operation_bindings
            .retain(|op, _| operations.contains(op));
        policy.coverage_acknowledgements.retain(|ack| {
            policy
                .operation_bindings
                .get(&ack.operation)
                .is_some_and(|bindings| {
                    bindings
                        .iter()
                        .any(|b| b.fingerprint == ack.binding_fingerprint)
                })
        });
        policy.allowed_operations = operations;
        if !policy.allowed_operations.is_empty() {
            permissions.insert(email.clone(), policy);
        }
    }
    let required = token_conditions(draft, &permissions);
    anyhow::ensure!(required.len() <= 16_384, "CAPABILITY_POLICY_TOO_LARGE");
    let terms = permissions
        .keys()
        .filter_map(|email| {
            draft
                .user_grants
                .get(email)
                .map(|g| (email, &g.policy, &g.pending_value_quota))
        })
        .collect::<Vec<_>>();
    let ticket = PreviewTicket {
        domain: "share-capability-preview-v1".into(),
        share_id: original.id.clone(),
        revision: original.config_revision,
        target: digest(&(
            "grant-capabilities-v14",
            edits,
            &permissions,
            terms,
            draft.token_limit,
            pricing,
        )),
        conditions: digest(&required.iter().map(|a| &a.condition).collect::<Vec<_>>()),
        expires_at_ms: now_ms() as i64 + 900_000,
    };
    Ok(GrantProposal {
        permissions,
        required,
        ticket,
    })
}

impl ServerStateInner {
    pub(crate) async fn capability_block_active(
        &self,
        row: &crate::domain::usage::query::BlockedCaller,
        now: i64,
    ) -> Option<bool> {
        let op = row.operation?;
        if row.last_block_by_app.is_empty() {
            return Some(false);
        }
        let providers = self.providers.read().await;
        let accounts = self.accounts.read().await;
        let shares = self.shares.read().await;
        let share = shares.get(&row.share_id)?;
        let grant = share.user_grants.get(&row.user_email).filter(|g| g.active);
        if grant.is_some_and(|g| {
            g.manager == ShareGrantManager::RouterShareMarket || g.role.starts_with("token_market")
        }) {
            return None;
        }
        let default_policy = ShareUserPolicy::default();
        let policy = grant.map_or(&default_policy, |g| &g.policy);
        let approved = share
            .grant_capabilities
            .as_ref()?
            .get(&row.user_email)
            .filter(|p| grant.is_some() && p.allowed_operations.contains(&op))
            .and_then(|p| p.operation_bindings.get(&op));
        let bindings = available_bindings(share, policy, &providers, &accounts, op);
        Some(row.last_block_by_app.keys().any(|&app| {
            shares
                .check_for_invocation(&row.share_id, app, Some(&row.user_email), now)
                .is_ok()
                && bindings.iter().any(|binding| {
                    app_name(app) == binding.app
                        && approved.is_none_or(|list| !list.contains(binding))
                })
        }))
    }

    pub(super) async fn preview_grant_capabilities(
        &self,
        share_id: &str,
        input: GrantPreviewInput,
    ) -> anyhow::Result<Value> {
        let config = self.config_snapshot().await;
        let providers = self.providers.read().await.clone();
        let accounts = self.accounts.read().await.clone();
        let share = self
            .shares
            .read()
            .await
            .get(share_id)
            .cloned()
            .context("Share not found")?;
        anyhow::ensure!(
            share.grant_capabilities.is_some(),
            "CAPABILITY_UPGRADE_REQUIRED"
        );
        anyhow::ensure!(
            share.config_revision == input.expected_config_revision,
            "CAPABILITY_STATE_CHANGED"
        );
        let ready = self.grant_capability_router_negotiated().await
            && crate::repository::server_sqlite::is_committed(&self.config_dir)?;
        let draft = stage_grants(
            &share,
            Some(&input.user_grant_edits),
            None,
            input.share_token_limit,
        )?;
        let mut unavailable = false;
        let mut rows = Vec::new();
        if let Some(email) = &input.subject {
            anyhow::ensure!(
                normalize_verified_email(email)
                    .map_err(|_| anyhow::anyhow!("invalid grant email"))?
                    == *email,
                "invalid grant email"
            );
            let grant = draft.user_grants.get(email);
            anyhow::ensure!(
                grant.is_none_or(|g| g.manager != ShareGrantManager::RouterShareMarket),
                "MARKET_CAPABILITY_CONFLICT"
            );
            let terms = grant.map(|g| &g.policy).cloned().unwrap_or_default();
            let saved = share
                .grant_capabilities
                .as_ref()
                .and_then(|map| map.get(email));
            unavailable = bindings_unavailable(&draft, &terms, &providers);
            let usd = eligible_bindings(&draft, &terms, &providers).any(|b| {
                providers
                    .runtime_plan(b.app, &b.provider_id)
                    .is_some_and(|p| p.driver_id.as_str() == "oauth.openai_codex")
            });
            let snapshot = if usd && ready {
                tariff(&self.config_dir, &config, &draft)?
            } else {
                None
            };
            let negotiated = usd && self.codex_tools_negotiated(&config).await;
            let store_scope =
                crate::domain::usage::value_pricing::codex_tools::store_scope(share_id, email);
            for operation in ShareOperation::ALL {
                let bindings = available_bindings(&draft, &terms, &providers, &accounts, operation);
                let selected = saved.is_some_and(|p| p.allowed_operations.contains(&operation));
                if selected || !bindings.is_empty() {
                    let approved = saved.and_then(|p| p.operation_bindings.get(&operation));
                    let mut codex_billing = Vec::new();
                    let mut available = !bindings.is_empty();
                    if usd
                        && crate::domain::usage::value_pricing::codex_tools::billed_operation(
                            &operation,
                        )
                    {
                        for binding in &bindings {
                            let Some(source) = draft
                                .bindings
                                .iter()
                                .find(|b| app_name(b.app) == binding.app)
                            else {
                                continue;
                            };
                            let Some(runtime) =
                                providers.runtime_plan(source.app, &source.provider_id)
                            else {
                                continue;
                            };
                            if runtime.driver_id.as_str() != "oauth.openai_codex" {
                                continue;
                            }
                            let id = config
                                .registered_router_identity()
                                .map(|i| i.installation_id.as_str())
                                .unwrap_or_default();
                            let fingerprint =
                                crate::domain::usage::value_pricing::codex_tools::billing_binding(
                                    id,
                                    &binding_fingerprint(&runtime),
                                );
                            codex_billing.push(codex_billing_coverage(
                                &runtime,
                                source.app,
                                operation,
                                fingerprint,
                                &store_scope,
                                snapshot.as_ref().map(|(_, s)| s.as_ref()),
                                negotiated,
                            ));
                        }
                        available = bindings.len() > codex_billing.len()
                            || codex_billing.iter().any(|b| b.status == "ready");
                    }
                    rows.push(PermissionRow {
                        operation,
                        available: !bindings.is_empty(),
                        available_apps: bindings.iter().map(|b| b.app.clone()).collect(),
                        usd_available: (!codex_billing.is_empty()).then_some(available),
                        codex_billing,
                        selected,
                        needs_reconfirm: selected
                            && bindings
                                .iter()
                                .any(|b| approved.is_none_or(|list| !list.contains(b))),
                    });
                }
            }
            return Ok(
                serde_json::json!({"shareId":share_id,"configRevision":share.config_revision,
                "subject":email,"ready":ready,"unavailable":unavailable,"rows":rows,"displayVersion":3}),
            );
        }

        anyhow::ensure!(ready, "CAPABILITY_UPGRADE_REQUIRED");
        let pricing = proposal_pricing(
            &self.config_dir,
            &config,
            &draft,
            &input.grant_capability_edits,
        )?;
        let proposal = grant_proposal(
            &share,
            &draft,
            &input.grant_capability_edits,
            &providers,
            &accounts,
            pricing.as_deref(),
        )?;
        Ok(
            serde_json::json!({"shareId":share_id,"configRevision":share.config_revision,
            "ready":true,"unavailable":unavailable,"rows":rows,"displayVersion":3,
            "requiredAcknowledgements":proposal.required,"previewCredential":sign(&config,&proposal.ticket)?,
            "expiresAt":proposal.ticket.expires_at_ms}),
        )
    }

    pub(super) async fn prepare_grant_capability_patch(
        &self,
        share: &Share,
        mut patch: ShareSettingsPatch,
    ) -> anyhow::Result<ShareSettingsPatch> {
        anyhow::ensure!(
            patch.capability_policy.is_none() && patch.grok_media_policy.is_none(),
            "CAPABILITY_UPGRADE_REQUIRED"
        );
        if patch.grant_capability_edits.is_none()
            && patch.capability_consent.is_none()
            && patch.user_grant_edits.is_none()
            && patch.user_grants.is_none()
            && patch.token_limit.is_none()
        {
            return Ok(patch);
        }
        let config = self.config_snapshot().await;
        let providers = self.providers.read().await.clone();
        let accounts = self.accounts.read().await.clone();
        let edits = patch
            .grant_capability_edits
            .as_ref()
            .cloned()
            .unwrap_or_default();
        let draft = stage_grants(
            share,
            patch.user_grant_edits.as_ref(),
            patch.user_grants.as_ref(),
            patch.token_limit,
        )?;
        let pricing = proposal_pricing(&self.config_dir, &config, &draft, &edits)?;
        let mut proposal = grant_proposal(
            share,
            &draft,
            &edits,
            &providers,
            &accounts,
            pricing.as_deref(),
        )?;
        if edits.is_empty() && proposal.required.is_empty() && patch.capability_consent.is_none() {
            return Ok(patch);
        }
        anyhow::ensure!(
            self.grant_capability_router_negotiated().await
                && crate::repository::server_sqlite::is_committed(&self.config_dir)?,
            "CAPABILITY_UPGRADE_REQUIRED"
        );
        let context = patch
            .edit_context
            .as_ref()
            .context("CAPABILITY_PREVIEW_EXPIRED")?;
        anyhow::ensure!(
            context.expected_config_revision == share.config_revision,
            "CAPABILITY_STATE_CHANGED"
        );
        let consent = patch
            .capability_consent
            .as_ref()
            .context("CAPABILITY_PREVIEW_EXPIRED")?;
        let verified = verify(&config, &consent.credential)?;
        anyhow::ensure!(
            verified.share_id == proposal.ticket.share_id
                && verified.revision == proposal.ticket.revision
                && verified.target == proposal.ticket.target
                && verified.conditions == proposal.ticket.conditions,
            "CAPABILITY_STATE_CHANGED"
        );
        let accepted = consent.accept_uncovered.iter().collect::<BTreeSet<_>>();
        anyhow::ensure!(
            accepted.len() == proposal.required.len()
                && proposal
                    .required
                    .iter()
                    .all(|a| accepted.contains(&a.condition)),
            "QUOTA_COVERAGE_REQUIRED"
        );
        for mut ack in proposal.required {
            ack.actor = context
                .actor
                .as_deref()
                .filter(|actor| !actor.is_empty())
                .unwrap_or("server-admin")
                .into();
            ack.accepted_at_ms = now_ms() as i64;
            let scope = ack.scope.clone();
            proposal
                .permissions
                .get_mut(&scope)
                .expect("coverage belongs to an enabled grant")
                .coverage_acknowledgements
                .push(ack);
        }
        patch.validated_grant_capabilities = Some(proposal.permissions);
        Ok(patch)
    }

    pub(crate) async fn grant_capability_router_negotiated(&self) -> bool {
        let config = self.config_snapshot().await;
        self.router_quota_capability
            .read()
            .await
            .as_ref()
            .is_some_and(|(base, id, at, c)| {
                c.grant_capabilities
                    && at.elapsed() < std::time::Duration::from_secs(300)
                    && config.router_api_base() == Some(base.as_str())
                    && config
                        .registered_router_identity()
                        .is_some_and(|i| i.installation_id == *id)
            })
    }
}

fn proposal_pricing(
    dir: &std::path::Path,
    config: &ServerConfig,
    draft: &Share,
    edits: &BTreeMap<String, GrantCapabilityEdit>,
) -> anyhow::Result<Option<String>> {
    let has_usd = edits.keys().any(|email| {
        draft.user_grants.get(email).is_some_and(|g| {
            g.policy.value_quota.is_some()
                || g.pending_value_quota
                    .as_ref()
                    .is_some_and(|p| p.policy.value_quota.is_some())
        })
    });
    if has_usd {
        Ok(tariff(dir, config, draft)?.map(|(revision, _)| revision))
    } else {
        Ok(None)
    }
}

/// Called again under the settings transaction gate. Previously approved but
/// unavailable bindings remain dormant; only new authority must match now.
pub(super) fn validate_grant_transition(
    before: Option<&Share>,
    share: &Share,
    permissions: &GrantCapabilities,
    providers: &ProviderStore,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        share.capability_policy.is_none(),
        "CAPABILITY_UPGRADE_REQUIRED"
    );
    let previous = before.and_then(|s| s.grant_capabilities.as_ref());
    for (email, policy) in permissions {
        let grant = share
            .user_grants
            .get(email)
            .filter(|g| g.active)
            .context("CAPABILITY_STATE_CHANGED")?;
        policy.validate().map_err(anyhow::Error::msg)?;
        anyhow::ensure!(
            policy
                .coverage_acknowledgements
                .iter()
                .all(|a| a.scope == *email),
            "CAPABILITY_STATE_CHANGED"
        );
        let allowed_before = previous.and_then(|map| map.get(email));
        for (operation, bindings) in &policy.operation_bindings {
            for binding in bindings {
                if allowed_before
                    .and_then(|p| p.operation_bindings.get(operation))
                    .is_some_and(|list| list.contains(binding))
                {
                    continue;
                }
                anyhow::ensure!(
                    grant.manager != ShareGrantManager::RouterShareMarket,
                    "MARKET_CAPABILITY_CONFLICT"
                );
                // Commit also validates restored and migrated approvals. New
                // grants already pass the bridge check in available_bindings.
                anyhow::ensure!(
                    !bindings_unavailable(share, &grant.policy, providers)
                        && eligible_bindings(share, &grant.policy, providers).any(|b| app_name(
                            b.app
                        ) == binding
                            .app
                            && providers
                                .runtime_plan(b.app, &b.provider_id)
                                .is_some_and(|p| upstream_enabled(&p, *operation)
                                    && grant_binding_fingerprint(share, b.app, &p)
                                        == binding.fingerprint)),
                    "CAPABILITY_STATE_CHANGED"
                );
            }
        }
    }
    anyhow::ensure!(
        token_conditions(share, permissions).is_empty(),
        "QUOTA_COVERAGE_REQUIRED"
    );
    Ok(())
}

/// One-time materialization of previously effective named grants. This reads
/// legacy state only during migration; public access never enters the map.
pub(crate) fn migrate_grant_capabilities(
    store: &mut ShareStore,
    providers: &ProviderStore,
) -> usize {
    let mut migrated = 0;
    for share in &mut store.shares {
        if share.grant_capabilities.is_some() {
            continue;
        }
        let mut permissions = GrantCapabilities::new();
        if let Some(legacy) = share
            .capability_policy
            .as_ref()
            .filter(|p| p.validate().is_ok())
        {
            for (email, grant) in share.user_grants.iter().filter(|(_, g)| g.active) {
                let mut policy = ShareCapabilityPolicy::default();
                let uses_tokens = std::iter::once(&grant.policy)
                    .chain(grant.pending_value_quota.as_ref().map(|p| &p.policy))
                    .any(|terms| unit(share, Some(terms)) == "tokens");
                for operation in &legacy.allowed_operations {
                    if grant
                        .policy
                        .allowed_operations
                        .as_ref()
                        .is_some_and(|ops| !ops.contains(operation))
                        || (grant.manager == ShareGrantManager::RouterShareMarket
                            && grant.policy.allowed_operations.is_none())
                        || grant
                            .pending_value_quota
                            .as_ref()
                            .and_then(|p| p.policy.allowed_operations.as_ref())
                            .is_some_and(|ops| !ops.contains(operation))
                    {
                        continue;
                    }
                    let mut approved = Vec::new();
                    for binding in legacy
                        .operation_bindings
                        .get(operation)
                        .into_iter()
                        .flatten()
                    {
                        let active =
                            eligible_bindings(share, &grant.policy, providers).find_map(|b| {
                                if app_name(b.app) != binding.app {
                                    return None;
                                }
                                let runtime = providers.runtime_plan(b.app, &b.provider_id)?;
                                (provider_enabled(&runtime, *operation)
                                    && binding_fingerprint(&runtime) == binding.fingerprint)
                                    .then(|| grant_binding_fingerprint(share, b.app, &runtime))
                            });
                        let Some(new_fingerprint) = active else {
                            continue;
                        };
                        let id =
                            condition(email, "tokens", *operation, &binding.fingerprint, TOKEN_GAP);
                        let ack = legacy.coverage_acknowledgements.iter().find(|a| {
                            a.condition == id
                                && a.scope == *email
                                && a.accepted_at_ms > 0
                                && !a.actor.is_empty()
                        });
                        if uses_tokens
                            && ack.is_none()
                            && grant.manager != ShareGrantManager::RouterShareMarket
                        {
                            continue;
                        }
                        if let Some(ack) = ack {
                            let mut moved = ack.clone();
                            moved.binding_fingerprint = new_fingerprint.clone();
                            moved.condition =
                                condition(email, "tokens", *operation, &new_fingerprint, TOKEN_GAP);
                            policy.coverage_acknowledgements.push(moved);
                        }
                        approved.push(OperationBinding {
                            app: binding.app.clone(),
                            fingerprint: new_fingerprint,
                        });
                    }
                    if !approved.is_empty() {
                        policy.allowed_operations.push(*operation);
                        policy.operation_bindings.insert(*operation, approved);
                    }
                }
                if !policy.allowed_operations.is_empty() {
                    permissions.insert(email.clone(), policy);
                }
            }
        }
        share.capability_policy = None;
        share.grant_capabilities = Some(permissions);
        crate::domain::sharing::shares::normalize_grant_capability_terms(share);
        share.config_revision = share.config_revision.saturating_add(1).max(1);
        share.router_last_sync_error = None;
        migrated += 1;
    }
    migrated
}
