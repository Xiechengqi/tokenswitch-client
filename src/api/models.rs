pub(in crate::api) mod codex;
pub(super) use codex::codex_share_manifest;

use super::types::{
    FetchedProviderModel, GeminiModel, GeminiModelsResponse, OpenAiModel, OpenAiModelsResponse,
};
use super::ApiError;
use crate::domain::providers::gemini_ingress::GeminiIngress;
use crate::domain::providers::runtime::RuntimeModelPolicy;
use crate::domain::providers::store::ProviderStore;
use crate::proxy::provider_ops::ProviderExecution;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::Value;
use std::collections::BTreeMap;

use crate::domain::providers::model::{AppKind, ProviderType};
use crate::domain::providers::registry::profile_by_id;
use crate::domain::providers::store::StoredProvider;
use crate::proxy::ProxyError;
use crate::state::ServerState;

pub(in crate::api) async fn gemini_models_response(
    state: &ServerState,
    headers: &HeaderMap,
    path: &str,
) -> Result<Option<Response>, ProxyError> {
    let path = path.trim_matches('/');
    if path != "models" && !path.starts_with("models/") {
        return Ok(None);
    }
    let (provider_id, _share_guard) =
        super::validate_router_share_surface(state, headers, AppKind::Gemini).await?;
    let providers = state.providers.read().await.clone();
    let binding = providers
        .providers
        .iter()
        .find(|p| p.app == AppKind::Gemini && p.provider.id == provider_id)
        .and_then(StoredProvider::gemini_ingress)
        .ok_or_else(|| ProxyError::bad_request("This Provider does not support the Gemini API"))?;
    let openai_models =
        super::proxy_models_in_store(state, &providers, Some(AppKind::Gemini), Some(&provider_id))
            .await
            .map_err(|error| ProxyError {
                status: error.status,
                message: error.message,
            })?
            .0
            .data;
    let models = openai_models
        .into_iter()
        .map(|model| gemini_model_from_openai(model, &binding))
        .collect::<Vec<_>>();
    if path == "models" {
        return Ok(Some(Json(GeminiModelsResponse { models }).into_response()));
    }
    let requested = path.trim_start_matches("models/").trim();
    let requested_name = gemini_model_name(requested);
    let model = models
        .into_iter()
        .find(|model| model.name == requested_name || model.name == requested)
        .ok_or_else(|| ProxyError::not_found("Gemini model not found"))?;
    Ok(Some(Json(model).into_response()))
}

pub(in crate::api) fn gemini_model_from_openai(
    model: OpenAiModel,
    binding: &GeminiIngress,
) -> GeminiModel {
    let id = model.id.trim_start_matches("models/").to_string();
    GeminiModel {
        name: gemini_model_name(&id),
        version: "001".to_string(),
        display_name: id.clone(),
        description: format!("tokenswitch provider model {id}"),
        input_token_limit: model.context_window,
        output_token_limit: model.max_output_tokens,
        supported_generation_methods: match model.gemini_methods {
            Some(methods) => methods
                .into_iter()
                .filter(|m| binding.accepts_action(m))
                .collect(),
            None => binding
                .generation_methods()
                .iter()
                .map(|m| (*m).to_owned())
                .collect(),
        },
    }
}

pub(in crate::api) fn gemini_model_name(model_id: &str) -> String {
    if model_id.starts_with("models/") {
        model_id.to_string()
    } else {
        format!("models/{model_id}")
    }
}

pub(super) async fn discovered_share_models(
    state: &ServerState,
    store: &ProviderStore,
    provider: &StoredProvider,
) -> Result<OpenAiModelsResponse, ApiError> {
    let execution = ProviderExecution::from_store_for_operation(store, provider.clone())
        .map_err(ApiError::proxy)?;
    discovered_share_models_for_execution(state, &execution).await
}

pub(super) async fn discovered_share_models_for_execution(
    state: &ServerState,
    execution: &ProviderExecution,
) -> Result<OpenAiModelsResponse, ApiError> {
    let provider = &execution.stored;
    let generic = execution.plan.driver_id.as_str().starts_with("http.")
        && execution.plan.coding_plan.is_none()
        && !matches!(
            execution.plan.upstream_protocol,
            crate::domain::providers::registry::UpstreamProtocol::GeminiNative
                | crate::domain::providers::registry::UpstreamProtocol::Bedrock
        );
    let mut catalog = match super::providers::fetch_provider_models_inner(state, execution, None)
        .await
    {
        Err(err)
            if generic && err.code == Some(super::providers::http_catalog::NO_MODELS_ENDPOINT) =>
        {
            codex::http::configured_catalog(execution)
        }
        result => result?,
    };
    if generic {
        codex::http::retain_text_models(execution, &mut catalog.models);
    }
    if catalog.stale == Some(true) && execution.driver_is("oauth.claude_messages") {
        return Err(ApiError::bad_gateway(
            "Fresh Claude model directory is unavailable",
        ));
    }
    if !state
        .provider_runtime_plan(provider.app, &provider.provider.id)
        .await
        .is_some_and(|current| {
            current.provider_revision == execution.plan.provider_revision
                && current.runtime_fingerprint == execution.plan.runtime_fingerprint
        })
    {
        return Err(ApiError::conflict(
            "Provider binding changed during model discovery",
        ));
    }
    let mut selected = visible_catalog_rows(execution, &catalog.models);
    if generic
        && matches!(
            execution.plan.model_policy,
            RuntimeModelPolicy::Passthrough { .. }
        )
    {
        for (alias, target) in crate::proxy::adapters::configured_model_aliases(
            &provider.provider.settings_config,
            provider.app,
            provider.provider_type,
        ) {
            selected.remove(&alias);
            if let Some(model) = catalog
                .models
                .iter()
                .find(|m| m.id == target || m.upstream_model == target)
            {
                selected.insert(alias, model);
            }
        }
    }
    if let Some(filter) = execution.plan.model_policy.request_filter() {
        selected.retain(|id, _| filter.allows(id));
    }
    let owner = model_owner(provider);
    let native = execution.driver_is("http.gemini_native");
    let codex = execution.driver_is("oauth.openai_codex");
    let devin_targets = execution.driver_is("special.devin_oauth").then(|| {
        let mut targets = BTreeMap::new();
        for (alias, target) in crate::proxy::adapters::configured_model_aliases(
            &provider.provider.settings_config,
            provider.app,
            provider.provider_type,
        ) {
            targets.entry(alias).or_insert(target);
        }
        targets
    });
    let local = generic.then(|| codex::configured_descriptors(provider));
    let public_api =
        execution.plan.profile_id.as_str() == crate::domain::providers::openai_account::PROFILE;
    let data = selected
        .into_iter()
        .map(|(id, model)| {
            let raw = &model.raw;
            let claude = execution
                .driver_is("oauth.claude_messages")
                .then(|| {
                    crate::domain::claude_models::claude_model_capability(&model.upstream_model)
                })
                .flatten();
            let caps = &raw["capabilities"];
            let images = caps["supportsImages"]
                .as_bool()
                .or_else(|| caps["vision"].as_bool());
            let mut row = OpenAiModel {
                route_details: super::types::ModelRouteDetails {
                    upstream_default_reasoning_effort: caps["defaultReasoningEffort"]
                        .as_str()
                        .filter(|_| codex)
                        .map(str::to_owned),
                    max_mode_context_window: caps["maxContextWindow"].as_u64().filter(|_| codex),
                    ..Default::default()
                },
                id,
                object: "model",
                owned_by: owner.clone(),
                gemini_methods: native.then(|| {
                    super::providers::gemini_catalog::declared_methods(raw)
                        .into_iter()
                        .map(str::to_owned)
                        .collect()
                }),
                reasoning_efforts: catalog_strings(&caps["reasoningEfforts"])
                    .or_else(|| {
                        claude.map(|c| c.effort_levels.iter().map(|s| s.to_string()).collect())
                    })
                    .filter(|v| codex || !v.is_empty()),
                input_modalities: if let Some(c) = claude {
                    Some(c.input_modalities.iter().map(|s| s.to_string()).collect())
                } else if execution.plan.coding_plan.is_some() {
                    catalog_strings(&raw["inputModalities"])
                } else if codex {
                    catalog_strings(&caps["inputModalities"])
                } else {
                    images.map(|yes| {
                        if yes {
                            vec!["text".into(), "image".into()]
                        } else {
                            vec!["text".into()]
                        }
                    })
                },
                context_window: caps[if codex { "contextWindow" } else { "maxTokens" }]
                    .as_u64()
                    .or_else(|| raw.pointer("/limits/maxContextWindowTokens")?.as_u64())
                    .or_else(|| raw["inputTokenLimit"].as_u64())
                    .or_else(|| raw["contextWindow"].as_u64())
                    .or_else(|| claude.map(|c| c.context_window)),
                max_output_tokens: caps["maxOutputTokens"]
                    .as_u64()
                    .or_else(|| raw.pointer("/limits/maxOutputTokens")?.as_u64())
                    .or_else(|| raw["outputTokenLimit"].as_u64())
                    .or_else(|| claude.map(|c| c.max_output_tokens)),
                supports_tools: caps["tools"].as_bool().or_else(|| claude.map(|_| true)),
            };
            if let Some(targets) = &devin_targets {
                use crate::domain::devin::catalog::{selector, uid_effort};
                let target = match &execution.plan.model_policy {
                    RuntimeModelPolicy::Single { upstream_model } => upstream_model.as_str(),
                    _ => targets.get(&row.id).map_or(row.id.as_str(), String::as_str),
                };
                let (base, suffix) = selector(target);
                let explicit = raw["modelVariants"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .find(|v| v.eq_ignore_ascii_case(base.strip_prefix("devin/").unwrap_or(base)))
                    .or_else(|| raw["uidByEffort"].get(suffix?)?.as_str());
                if let Some(uid) = explicit.or_else(|| raw["modelUid"].as_str()) {
                    let effort = uid_effort(uid);
                    row.route_details.default_uid = Some(uid.into());
                    row.route_details.default_reasoning_effort = effort;
                    row.route_details.selection = Some(if explicit.is_some() {
                        "explicit_variant"
                    } else if effort.is_some() {
                        "variant_preference"
                    } else {
                        "base_uid"
                    });
                    if explicit.is_some() {
                        row.reasoning_efforts = effort.map(|v| vec![v.to_owned()]);
                    }
                }
            }
            if let Some(local) = &local {
                codex::apply_http_capabilities(
                    &mut row,
                    &model.upstream_model,
                    public_api,
                    Some(raw),
                    local,
                );
            }
            row
        })
        .collect();
    Ok(OpenAiModelsResponse {
        object: "list",
        data,
        source: catalog.source,
        stale: catalog.stale,
        fetched_at_ms: catalog.fetched_at_ms,
        catalog_entries: None,
        claude_code: None,
        codex_cli: None,
    })
}

pub(super) fn buddy_share_models(
    execution: &ProviderExecution,
    runtime: &crate::proxy::codebuddy_runtime::PreparedCodeBuddyRuntime,
) -> OpenAiModelsResponse {
    use crate::proxy::codebuddy_runtime::{normalized_model_selector, CodeBuddyModelCapability};
    let catalog = &runtime.catalog;
    let mut visible = BTreeMap::<String, Option<&CodeBuddyModelCapability>>::new();
    let routable = |id: &str| {
        catalog
            .capabilities
            .get(id)
            .filter(|_| catalog.selectable(id))
    };
    match &execution.plan.model_policy {
        RuntimeModelPolicy::Passthrough { .. } => {
            for id in &catalog.enabled_models {
                if let Some(cap) = routable(id) {
                    visible.insert(id.clone(), Some(cap));
                }
            }
        }
        RuntimeModelPolicy::Single { upstream_model } => {
            let selector = normalized_model_selector(upstream_model, catalog);
            let row = if selector == "auto" {
                catalog
                    .resolve_current_model(
                        runtime.profile.site,
                        "auto",
                        &serde_json::json!({}),
                        false,
                    )
                    .ok()
                    .map(|_| None)
            } else {
                routable(&selector).map(Some)
            };
            if let Some(cap) = row {
                visible.insert(selector.clone(), cap);
                visible.insert(upstream_model.clone(), cap);
                for (alias, target) in crate::proxy::adapters::configured_model_aliases(
                    &execution.stored.provider.settings_config,
                    execution.stored.app,
                    execution.stored.provider_type,
                ) {
                    if normalized_model_selector(&target, catalog) == selector {
                        visible.insert(alias, cap);
                    }
                }
            }
        }
    }
    let owner = model_owner(&execution.stored);
    let data = visible
        .into_iter()
        .map(|(id, cap)| {
            // The menu describes what this binding can actually emit. Aliases
            // inherit their target's policy, while auto is request-dependent.
            let effort = cap.and_then(|c| c.upstream_default_reasoning_effort().ok().flatten());
            OpenAiModel {
                route_details: super::types::ModelRouteDetails {
                    upstream_default_reasoning_effort: effort.map(str::to_owned),
                    selection: cap.is_none().then_some("request_dependent"),
                    ..Default::default()
                },
                id,
                object: "model",
                owned_by: owner.clone(),
                gemini_methods: None,
                reasoning_efforts: cap.map(|cap| cap.callable_efforts()),
                input_modalities: cap.map(|c| {
                    if c.supports_images {
                        vec!["text".into(), "image".into()]
                    } else {
                        vec!["text".into()]
                    }
                }),
                context_window: cap.and_then(|c| c.context_window),
                supports_tools: cap.map(|c| c.supports_tools),
                max_output_tokens: cap.and_then(|c| c.max_output_tokens),
            }
        })
        .collect();
    OpenAiModelsResponse {
        object: "list",
        data,
        source: Some(
            if runtime.provider_type == ProviderType::WorkBuddyOAuth {
                "workbuddy_live_model_catalog"
            } else {
                "codebuddy_live_model_catalog"
            }
            .into(),
        ),
        stale: Some(catalog.stale),
        fetched_at_ms: Some(catalog.fetched_at_ms),
        catalog_entries: None,
        claude_code: None,
        codex_cli: None,
    }
}

fn catalog_strings(value: &Value) -> Option<Vec<String>> {
    Some(
        value
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
    )
}

fn visible_catalog_rows<'a>(
    execution: &ProviderExecution,
    models: &'a [FetchedProviderModel],
) -> BTreeMap<String, &'a FetchedProviderModel> {
    if execution.driver_is("oauth.openai_codex") {
        return models
            .iter()
            .filter(|row| match &execution.plan.model_policy {
                RuntimeModelPolicy::Single { upstream_model } => row.id == upstream_model.trim(),
                RuntimeModelPolicy::Passthrough { request_filter } => {
                    request_filter.as_ref().is_none_or(|f| f.allows(&row.id))
                }
            })
            .map(|row| (row.id.clone(), row))
            .collect();
    }
    if execution.driver_is("special.devin_oauth") {
        let find = |selector: &str| {
            let (selector, _) = crate::domain::devin::catalog::selector(selector);
            models.iter().find(|model| {
                let selector = selector.strip_prefix("devin/").unwrap_or(selector);
                (selector == "auto" && model.raw["default"] == true)
                    || model
                        .id
                        .strip_prefix("devin/")
                        .is_some_and(|id| id.eq_ignore_ascii_case(selector))
                    || model.raw["modelVariants"]
                        .as_array()
                        .is_some_and(|variants| {
                            variants.iter().any(|variant| {
                                variant
                                    .as_str()
                                    .is_some_and(|id| id.eq_ignore_ascii_case(selector))
                            })
                        })
            })
        };
        let aliases = crate::proxy::adapters::configured_model_aliases(
            &execution.stored.provider.settings_config,
            execution.stored.app,
            execution.stored.provider_type,
        );
        return match &execution.plan.model_policy {
            RuntimeModelPolicy::Passthrough { .. } => {
                let mut rows: BTreeMap<_, _> = models
                    .iter()
                    .map(|model| (model.id.clone(), model))
                    .collect();
                let mut seen = std::collections::BTreeSet::new();
                for (alias, target) in aliases {
                    if seen.insert(alias.clone()) {
                        rows.remove(&alias);
                        if let Some(row) = find(&target) {
                            rows.insert(alias, row);
                        }
                    }
                }
                rows
            }
            RuntimeModelPolicy::Single { upstream_model } => {
                let Some(row) = find(upstream_model) else {
                    return BTreeMap::new();
                };
                let mut rows = BTreeMap::from([(row.id.clone(), row)]);
                for (alias, target) in aliases {
                    if find(&target).is_some_and(|model| model.id == row.id) {
                        rows.insert(alias, row);
                    }
                }
                rows
            }
        };
    }
    let RuntimeModelPolicy::Single { upstream_model } = &execution.plan.model_policy else {
        return models
            .iter()
            .map(|model| (model.id.clone(), model))
            .collect();
    };
    if execution.driver_is("http.gemini_native") {
        let selected = crate::domain::providers::gemini_ingress::native_model_id(upstream_model);
        return models
            .iter()
            .filter(|m| Some(m.id.as_str()) == selected)
            .map(|m| (m.id.clone(), m))
            .collect();
    }
    let mut rows = BTreeMap::new();
    if let Some(model) = models
        .iter()
        .find(|model| model.id == *upstream_model || model.upstream_model == *upstream_model)
    {
        let id = if model.upstream_model == *upstream_model {
            &model.id
        } else {
            upstream_model
        };
        rows.insert(id.clone(), model);
        for (alias, target) in crate::proxy::adapters::configured_model_aliases(
            &execution.stored.provider.settings_config,
            execution.stored.app,
            execution.stored.provider_type,
        ) {
            if target == *upstream_model || target == model.id || target == model.upstream_model {
                rows.insert(alias, model);
            }
        }
    }
    rows
}

pub(in crate::api) fn openai_model_list(
    providers: &[StoredProvider],
    app: Option<AppKind>,
    provider_id: Option<&str>,
) -> Vec<OpenAiModel> {
    let mut models = BTreeMap::<String, OpenAiModel>::new();
    for provider in providers.iter().filter(|provider| {
        !provider.provider_type.is_retired()
            && app.is_none_or(|app| provider.app == app)
            && provider_id.is_none_or(|id| provider.provider.id == id)
    }) {
        // Managed Codex catalogs are served by the bound-account discovery path.
        if provider.provider_type == ProviderType::CodexOAuth {
            continue;
        }
        let owned_by = model_owner(provider);
        let coding_plan = provider
            .resource
            .profile_id
            .as_ref()
            .and_then(|profile_id| profile_by_id(profile_id.as_str()))
            .and_then(|profile| profile.coding_plan.as_ref());
        let mut provider_models = if let Some(contract) = coding_plan {
            contract
                .models
                .iter()
                .map(|model| model.id.clone())
                .collect()
        } else if provider.app == AppKind::Claude
            && provider.provider_type == ProviderType::ClaudeOAuth
        {
            crate::clients::oauth::claude_models::CLAUDE_MODEL_IDS
                .iter()
                .map(|model| (*model).to_string())
                .collect()
        } else {
            provider_model_ids(provider)
        };
        if provider.provider_type == ProviderType::KiroOAuth {
            provider_models.extend(crate::proxy::kiro::supported_models());
        }
        if provider.provider_type == ProviderType::AmazonQOAuth {
            // Amazon Q entitlement is authoritative only after the bound
            // account's ListAvailableModels response has been validated.
            provider_models.clear();
        }
        let public_descriptors = provider
            .resource
            .profile_id
            .as_ref()
            .filter(|id| id.as_str() == crate::domain::providers::openai_account::PROFILE)
            .map(|_| codex::configured_descriptors(provider));
        for model_id in dedupe_non_empty(provider_models) {
            let capability = (provider.app == AppKind::Codex)
                .then(|| {
                    crate::proxy::codex_models::resolved_capability_for_model(provider, &model_id)
                })
                .flatten();
            let claude_capability = (provider.app == AppKind::Claude
                && provider.provider_type == ProviderType::ClaudeOAuth)
                .then(|| crate::domain::claude_models::claude_model_capability(&model_id))
                .flatten();
            let coding_plan_modalities = coding_plan
                .and_then(|contract| contract.models.iter().find(|model| model.id == model_id))
                .map(|model| {
                    model
                        .input_modalities
                        .iter()
                        .map(|modality| match modality {
                            crate::domain::providers::coding_plan::CodingPlanModality::Text => {
                                "text".to_string()
                            }
                            crate::domain::providers::coding_plan::CodingPlanModality::Image => {
                                "image".to_string()
                            }
                        })
                        .collect::<Vec<_>>()
                });
            let key = format!("{model_id}\u{0}{owned_by}");
            let mut row = OpenAiModel {
                route_details: Default::default(),
                gemini_methods: None,
                id: model_id,
                object: "model",
                owned_by: owned_by.clone(),
                reasoning_efforts: capability
                    .as_ref()
                    .and_then(|capability| capability.reasoning_efforts.clone())
                    .or_else(|| {
                        claude_capability.map(|capability| {
                            capability
                                .effort_levels
                                .iter()
                                .map(|effort| (*effort).to_string())
                                .collect()
                        })
                    })
                    .filter(|efforts: &Vec<String>| !efforts.is_empty()),
                input_modalities: coding_plan_modalities.or_else(|| {
                    capability
                        .as_ref()
                        .and_then(|capability| capability.input_modalities.clone())
                        .or_else(|| {
                            claude_capability.map(|capability| {
                                capability
                                    .input_modalities
                                    .iter()
                                    .map(|modality| (*modality).to_string())
                                    .collect()
                            })
                        })
                }),
                context_window: capability
                    .as_ref()
                    .and_then(|capability| capability.context_window)
                    .or_else(|| claude_capability.map(|capability| capability.context_window)),
                supports_tools: claude_capability.map(|_| true),
                max_output_tokens: claude_capability.map(|cap| cap.max_output_tokens),
            };
            if let Some(descriptors) = &public_descriptors {
                let target = crate::proxy::adapters::responses_catalog_target(provider, &row.id);
                codex::apply_http_capabilities(&mut row, &target, true, None, descriptors);
            }
            models.entry(key).or_insert(row);
        }
    }
    models.into_values().collect()
}

pub(in crate::api) fn model_owner(provider: &StoredProvider) -> String {
    let public_name = provider.public_name();
    let name = public_name.trim();
    if name.is_empty() {
        provider.provider.id.clone()
    } else {
        name.to_string()
    }
}

pub(in crate::api) fn provider_model_ids(provider: &StoredProvider) -> Vec<String> {
    let settings = &provider.provider.settings_config;
    let mut models = Vec::new();
    push_model_catalog(
        settings
            .get("modelCatalog")
            .or_else(|| settings.get("model_catalog")),
        &mut models,
    );
    push_models_value(settings.get("models"), &mut models);
    push_model_mapping(settings, provider.app, provider.provider_type, &mut models);
    for key in [
        "MODEL",
        "OPENAI_MODEL",
        "ANTHROPIC_MODEL",
        "CLAUDE_MODEL",
        "CODEX_MODEL",
        "GEMINI_MODEL",
    ] {
        if let Some(model) = settings_model_string(settings, key) {
            models.push(model);
        }
    }
    dedupe_non_empty(models)
}

pub(in crate::api) fn push_model_catalog(catalog: Option<&Value>, models: &mut Vec<String>) {
    let Some(catalog) = catalog else {
        return;
    };
    push_models_value(catalog.get("models"), models);
}

pub(in crate::api) fn push_models_value(value: Option<&Value>, models: &mut Vec<String>) {
    match value {
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(model) = model_id_from_value(item) {
                    models.push(model);
                }
            }
        }
        Some(value) => {
            if let Some(model) = model_id_from_value(value) {
                models.push(model);
            }
        }
        None => {}
    }
}

fn push_model_mapping(
    settings: &Value,
    app: AppKind,
    provider_type: ProviderType,
    models: &mut Vec<String>,
) {
    use crate::domain::providers::model_routing::policy_from_settings;
    if let Some(policy) = policy_from_settings(settings) {
        models.extend(policy.upstream_model);
    } else if let Some(mapping) = settings
        .get("modelMapping")
        .or_else(|| settings.get("model_mapping"))
    {
        models.extend(string_field(mapping, &["upstreamModel", "upstream_model"]));
    }
    for (alias, target) in
        crate::proxy::adapters::configured_model_aliases(settings, app, provider_type)
    {
        models.extend([alias, target]);
    }
}

pub(in crate::api) fn model_id_from_value(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|model| !model.is_empty())
        .map(str::to_string)
        .or_else(|| string_field(value, &["id", "model", "name"]))
}

pub(in crate::api) fn string_field(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

pub(in crate::api) fn settings_model_string(settings: &Value, key: &str) -> Option<String> {
    settings
        .pointer(&format!("/env/{key}"))
        .and_then(Value::as_str)
        .or_else(|| settings.get(key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

pub(in crate::api) fn dedupe_non_empty(values: Vec<String>) -> Vec<String> {
    let mut deduped = BTreeMap::<String, ()>::new();
    for value in values {
        let value = value.trim();
        if !value.is_empty() {
            deduped.entry(value.to_string()).or_insert(());
        }
    }
    deduped.into_keys().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_list_separates_policy_fields_from_routable_names() {
        use serde_json::json;
        for (mapping, names) in [
            (json!({"mode":"passthrough"}), vec![]),
            (json!({"mode":"single","model":"fixed"}), vec!["fixed"]),
            (
                json!({"old":"up","mappings":{"new":{"to":"up"}},"rules":[
                    {"from":["exact","any-*"],"target":"up"}, {"app":"claude","from":"other-app","target":"other"}, {"route":"messages","from":"wrong-route","target":"other"}, {"enabled":false,"from":"disabled","target":"up"}
                ]}),
                vec!["exact", "new", "old", "up"],
            ),
        ] {
            let mut ids = Vec::new();
            push_model_mapping(
                &json!({"modelMapping":mapping}),
                AppKind::Codex,
                ProviderType::Codex,
                &mut ids,
            );
            assert_eq!(dedupe_non_empty(ids), names);
        }
    }

    #[test]
    fn gemini_model_response_wraps_openai_model_id() {
        let model = gemini_model_from_openai(
            OpenAiModel {
                route_details: Default::default(),
                gemini_methods: None,
                id: "gemini-2.5-pro".to_string(),
                object: "model",
                owned_by: "gemini".to_string(),
                reasoning_efforts: None,
                input_modalities: None,
                context_window: None,
                supports_tools: None,
                max_output_tokens: None,
            },
            &GeminiIngress {
                profile_id: "gemini.custom_http".into(),
                driver_id: "http.openai_chat".into(),
            },
        );

        assert_eq!(model.name, "models/gemini-2.5-pro");
        assert!(model
            .supported_generation_methods
            .contains(&"generateContent".to_string()));
        assert!(model
            .supported_generation_methods
            .contains(&"streamGenerateContent".to_string()));
        assert_eq!(
            gemini_model_name("models/gemini-2.5-pro"),
            "models/gemini-2.5-pro"
        );
    }
}
