//! Project the executable catalog of one bound Codex Share into the CLI wire format.
pub(in crate::api) mod http;
pub(super) use http::configured_descriptors;

use super::{buddy_share_models, catalog_strings, ApiError, FetchedProviderModel, OpenAiModel};
use crate::api::{kimi_share_rows, providers};
use crate::domain::accounts::copilot::CopilotEndpoint;
use crate::domain::providers::{
    coding_plan::CodingPlanRoute,
    model::ProviderType,
    model_routing::{grok_requires_explicit_model_selection, normalize_grok_model},
    registry::{profile_by_id, provider_registry, CreationPolicy, DriverBinding, ProfileSpec},
    runtime::RuntimeModelPolicy,
};
use crate::proxy::{self, codex_models::openai_api, provider_ops::ProviderExecution};
use crate::state::ServerState;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const DEFAULT_CONTEXT_WINDOW: i64 = 272_000;
const SHORT_PROMPT: &str = "You are a coding assistant.";
const CODEX_PROMPT: &str = include_str!("../../../assets/third-party/codex-prompt.md");

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(in crate::api) enum CatalogView {
    #[default]
    Cli,
    Router,
    Zen,
}

#[derive(Default)]
struct Entry {
    name: Option<String>,
    efforts: Vec<String>,
    default_effort: Option<String>,
    images: Option<bool>,
    tools: Option<bool>,
    context: Option<u64>,
    output: Option<u64>,
    public: Option<openai_api::Features>,
}

impl From<OpenAiModel> for Entry {
    fn from(row: OpenAiModel) -> Self {
        Self {
            efforts: row.reasoning_efforts.unwrap_or_default(),
            default_effort: row
                .route_details
                .default_reasoning_effort
                .map(str::to_owned)
                .or(row.route_details.upstream_default_reasoning_effort),
            images: row
                .input_modalities
                .map(|m| m.iter().any(|v| v.eq_ignore_ascii_case("image"))),
            tools: row.supports_tools,
            context: row.context_window,
            output: row.max_output_tokens,
            public: None,
            name: None,
        }
    }
}

impl Entry {
    fn apply_buddy_auto<'a>(
        &mut self,
        candidates: impl Iterator<Item = &'a proxy::codebuddy_runtime::CodeBuddyModelCapability>,
    ) {
        let mut tools = false;
        let mut images = false;
        let mut combined = false;
        let mut limits = None;
        for cap in candidates {
            tools |= cap.supports_tools;
            images |= cap.supports_images;
            combined |= cap.supports_images && cap.supports_tools;
            let pair = (cap.context_window, cap.max_output_tokens);
            limits = Some(match limits {
                Some((context, output)) => (
                    std::cmp::min(context, pair.0),
                    std::cmp::min(output, pair.1),
                ),
                None => pair,
            });
        }
        self.tools = Some(tools);
        self.images = Some(if tools { combined } else { images });
        (self.context, self.output) = limits.unwrap_or_default();
    }
    /// `default_images` applies to a model without a declaration. `None` leaves
    /// the field out, so the CLI uses its own default and Router claims nothing.
    fn render(
        &self,
        slug: &str,
        devin: bool,
        view: CatalogView,
        default_images: Option<bool>,
    ) -> Value {
        let shell = self.tools.unwrap_or(view != CatalogView::Zen);
        let efforts: Vec<_> = self
            .efforts
            .iter()
            .filter(|v| {
                matches!(
                    v.as_str(),
                    "none"
                        | "minimal"
                        | "low"
                        | "medium"
                        | "high"
                        | "xhigh"
                        | "max"
                        | "ultra"
                        | "persistent"
                )
            })
            .collect();
        let default = self
            .default_effort
            .as_ref()
            .filter(|value| efforts.contains(value))
            .or_else(|| {
                if devin || efforts.len() == 1 {
                    efforts.first().copied()
                } else {
                    None
                }
            });
        let mut row = json!({
            "slug": slug,
            "display_name": self.name.as_deref().unwrap_or(slug),
            "base_instructions": if devin { "You are a coding assistant. Use the available tools to inspect the repository and complete the user's task." } else { SHORT_PROMPT },
            "default_reasoning_level": default,
            "supported_reasoning_levels": efforts.iter().map(|effort| json!({"effort": effort, "description": effort})).collect::<Vec<_>>(),
            "shell_type": if shell { "shell_command" } else { "disabled" },
            "visibility": "list", "supported_in_api": true, "priority": 0, "support_verbosity": false,
            "truncation_policy": {"mode": "tokens", "limit": 10000}, "experimental_supported_tools": [],
        });
        if let Some(images) = self.images.or(default_images) {
            row["input_modalities"] = if images {
                json!(["text", "image"])
            } else {
                json!(["text"])
            };
        }
        if self.tools.is_none()
            && self.context.is_none()
            && self.efforts.is_empty()
            && self.public.is_none()
            && self.images != Some(true)
        {
            row["description"] = json!("Model ID only. Capabilities unverified.");
        }
        if let Some(context) = self
            .context
            .and_then(|v| i64::try_from(v).ok())
            .filter(|v| *v > 0)
            .or_else(|| (view == CatalogView::Cli).then_some(DEFAULT_CONTEXT_WINDOW))
        {
            row["context_window"] = json!(context);
        }
        if let Some(output) = self.output {
            row["max_output_tokens"] = json!(output);
        }
        if let Some(cap) = self.public {
            row["max_output_tokens"] = json!(cap.output);
            row["max_context_window"] = json!(self.context);
            if let Some(inputs) = row
                .get_mut("input_modalities")
                .and_then(Value::as_array_mut)
                .filter(|_| cap.audio)
            {
                inputs.push(json!("audio"));
            }
            if cap.custom && self.tools == Some(true) {
                row["apply_patch_tool_type"] = json!("freeform");
            }
            let mut tiers = Vec::new();
            if cap.fast {
                tiers.push(json!({"id":"priority","name":"Fast","description":"Fast processing at a higher token price"}));
            }
            if cap.ultrafast {
                tiers.push(json!({"id":"ultrafast","name":"Ultrafast","description":"Ultrafast processing at a higher token price"}));
            }
            row["service_tiers"] = json!(tiers);
        }
        if view == CatalogView::Router && row.get("context_window").is_none() {
            // Codex needs a resolved window to recover from context overflow.
            // Router only publishes context_window, so keep the fallback separate.
            row["max_context_window"] = json!(DEFAULT_CONTEXT_WINDOW);
        }
        if devin {
            row["use_responses_lite"] = json!(true);
            row["tool_mode"] = json!("code_mode_only");
        } else {
            row["supports_reasoning_summary_parameter"] = json!(false);
        }
        row
    }
}

type Entries = BTreeMap<String, Entry>;

fn share_catalog_profile(execution: &ProviderExecution) -> Option<&'static ProfileSpec> {
    if execution.stored.resource.profile_id.is_some() {
        return profile_by_id(execution.plan.profile_id.as_str())
            .filter(|profile| profile.creation_policy != CreationPolicy::ExistingOnly);
    }
    // Pre-Registry records carry a compatibility profile in their runtime plan.
    // Use the resolved driver and ProviderType only when a current Surface supports both.
    provider_registry().profiles.iter().find(|profile| {
        profile.app == execution.stored.app
            && profile.creation_policy != CreationPolicy::ExistingOnly
            && profile.coding_plan.is_none()
            && profile.compatibility_provider_type == Some(execution.stored.provider_type)
            && matches!(&profile.driver_binding, DriverBinding::Fixed { driver_id } if driver_id == &execution.plan.driver_id)
    })
}

pub(in crate::api) async fn codex_share_manifest(
    state: &ServerState,
    execution: &ProviderExecution,
    view: CatalogView,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    share_catalog_profile(execution)
        .ok_or_else(|| ApiError::bad_request("This Provider Surface has no Codex CLI catalog"))?;
    let fixed = match &execution.plan.model_policy {
        RuntimeModelPolicy::Single { upstream_model } => Some(upstream_model.trim()),
        RuntimeModelPolicy::Passthrough { .. } => None,
    };
    let devin = execution.driver_is("special.devin_oauth");
    let view = if execution.stored.provider_type == ProviderType::OpenCodeZen {
        CatalogView::Zen
    } else {
        view
    };
    let direct_http = execution.plan.coding_plan.is_none()
        && execution.plan.driver_id.as_str().starts_with("http.");
    let (mut entries, source) =
        if proxy::web_session::is_web_session_driver(execution.plan.driver_id.as_str()) {
            // The reviewed Web Session transport rejects Codex's ordinary tool definitions.
            (
                Entries::new(),
                Some("reviewed_web_session_catalog".to_owned()),
            )
        } else if devin {
            let catalog = providers::bound_devin_catalog(state, execution, None).await?;
            if catalog.observed_at_ms.is_none() {
                return Err(unavailable());
            }
            (
                devin_entries(execution, &catalog, fixed),
                Some(catalog.source.to_owned()),
            )
        } else if execution.stored.provider_type.is_buddy_oauth() {
            let runtime = providers::bound_buddy_runtime(state, execution, None).await?;
            if runtime.catalog.stale {
                return Err(unavailable());
            }
            let fixed = fixed.map(|name| {
                proxy::codebuddy_runtime::normalized_model_selector(name, &runtime.catalog)
            });
            let catalog = buddy_share_models(execution, &runtime);
            let entries = catalog
                .data
                .into_iter()
                .filter(|m| fixed.as_ref().is_none_or(|id| id == &m.id))
                .map(|m| {
                    let id = m.id.clone();
                    let mut entry = Entry::from(m);
                    if fixed.as_deref() == Some("auto") {
                        // The CLI registers its own tools from this menu. Prefer
                        // a tool path and advertise images only if that same
                        // request can carry them. Ordinary SDK auto stays dynamic.
                        entry.apply_buddy_auto(
                            runtime
                                .catalog
                                .capabilities
                                .values()
                                .filter(|c| runtime.catalog.selectable(&c.id)),
                        );
                    }
                    (id, entry)
                })
                .collect();
            (entries, catalog.source)
        } else {
            let catalog = providers::fetch_provider_catalog(
                state,
                execution,
                None,
                providers::CatalogAudience::CodexShare,
            )
            .await;
            let catalog = match catalog {
                Err(error)
                    if execution.plan.driver_id.as_str().starts_with("http.")
                        && execution.plan.coding_plan.is_none()
                        && error.code == Some(providers::http_catalog::NO_MODELS_ENDPOINT) =>
                {
                    http::configured_catalog(execution)
                }
                result => result?,
            };
            if catalog.stale == Some(true) {
                return Err(unavailable());
            }
            let entries = if execution.driver_is("oauth.kimi_code") {
                let models = catalog
                    .models
                    .into_iter()
                    .map(|m| proxy::kimi_runtime::KimiCatalogModel {
                        id: m.id,
                        raw: m.raw,
                    })
                    .collect::<Vec<_>>();
                let wire = fixed.and_then(|name| {
                    proxy::kimi::resolve_catalog_row(name, &models).map(|row| row.id.as_str())
                });
                kimi_share_rows(&execution.stored, &execution.plan.model_policy, &models)
                    .into_iter()
                    .filter(|m| fixed.is_none() || wire == Some(m.id.as_str()))
                    .map(|m| {
                        let id = m.id.clone();
                        let mut entry = Entry::from(m);
                        if proxy::kimi::resolve_catalog_row(&id, &models).is_some_and(|m| {
                            shell_disabled(&m.raw) || descriptor_tools(&m.raw) == Some(false)
                        }) {
                            entry.tools = Some(false);
                        }
                        (id, entry)
                    })
                    .collect()
            } else if direct_http {
                http::entries(execution, &catalog.models, fixed)
            } else {
                catalog_entries(execution, &catalog.models, fixed)
            };
            (entries, catalog.source)
        };
    let filter = execution.plan.model_policy.request_filter().cloned();
    if let Some(filter) = &filter {
        entries.retain(|id, _| filter.allows(id));
    }
    let default_images = undeclared_images(view, direct_http, execution.stored.provider_type);
    let gzip = (view == CatalogView::Cli).then(|| crate::api::web::assets::accepts_gzip(&headers));
    // Serialization, hashing and deflate can process several MiB per request.
    tokio::task::spawn_blocking(move || {
        let body = encode_manifest(entries, devin, source.as_deref(), view, default_images)?;
        proxy::codex_models::negotiated_manifest_response(body, filter.as_ref(), &headers, gzip)
            .map_err(ApiError::proxy)
    })
    .await
    .map_err(ApiError::internal)?
}

/// What the menu says about image input when neither side declared it.
fn undeclared_images(view: CatalogView, direct_http: bool, product: ProviderType) -> Option<bool> {
    match view {
        CatalogView::Cli if direct_http => Some(true),
        // Ollama's own Chat contract has no image fallback. Keep its menu as is.
        CatalogView::Router if direct_http && product != ProviderType::OllamaCloud => None,
        _ => Some(false),
    }
}

fn encode_manifest(
    entries: Entries,
    devin: bool,
    source: Option<&str>,
    view: CatalogView,
    default_images: Option<bool>,
) -> Result<Vec<u8>, ApiError> {
    let mut body = b"{".to_vec();
    if let Some(source) = source {
        body.extend_from_slice(br#""source":"#);
        serde_json::to_writer(&mut body, source).map_err(ApiError::bad_gateway)?;
        body.push(b',');
    }
    body.extend_from_slice(br#""models":["#);
    // Reserve the entire compact catalog first, including separators. Count
    // JSON-escaped bytes so the short tail fits even with long model names.
    let budget: usize = match view {
        CatalogView::Cli => 7 * 1024 * 1024,
        CatalogView::Router => 1536 * 1024,
        CatalogView::Zen => 0,
    };
    let mut full_prompts = 0;
    if !devin && budget > 0 && !entries.is_empty() {
        let mut remaining = budget.saturating_sub(body.len() + entries.len() - 1 + 2);
        let mut scratch = Vec::new();
        for (slug, entry) in &entries {
            scratch.clear();
            serde_json::to_writer(
                &mut scratch,
                &entry.render(slug, devin, view, default_images),
            )
            .map_err(ApiError::bad_gateway)?;
            remaining = remaining.saturating_sub(scratch.len());
            if remaining == 0 {
                break;
            }
        }
        let encoded_len = |text: &str| {
            serde_json::to_vec(text)
                .map(|bytes| bytes.len())
                .map_err(ApiError::bad_gateway)
        };
        let extra = encoded_len(CODEX_PROMPT)? - encoded_len(SHORT_PROMPT)?;
        full_prompts = remaining / extra;
    }
    for (i, (slug, entry)) in entries.into_iter().enumerate() {
        if i > 0 {
            body.push(b',');
        }
        let mut row = entry.render(&slug, devin, view, default_images);
        if full_prompts > 0 && row["shell_type"] != "disabled" {
            row["base_instructions"] = json!(CODEX_PROMPT);
            full_prompts -= 1;
        }
        serde_json::to_writer(&mut body, &row).map_err(ApiError::bad_gateway)?;
        if view == CatalogView::Zen && body.len() + 2 > 8 * 1024 * 1024 {
            return Err(ApiError::bad_gateway("Codex model catalog exceeds 8 MiB"));
        }
    }
    body.extend_from_slice(b"]}");
    Ok(body)
}

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "Bound account model catalog is temporarily unavailable",
    )
}

fn devin_entries(
    execution: &ProviderExecution,
    catalog: &crate::domain::devin::catalog::DevinCatalog,
    fixed: Option<&str>,
) -> Entries {
    let mut rows = Entries::new();
    let mut add = |slug: Option<&str>, selector: &str| {
        if let Ok((model, effort)) = catalog.resolve(selector) {
            rows.insert(
                slug.unwrap_or(&model.id).to_owned(),
                Entry {
                    name: slug.is_none().then(|| model.label.clone()),
                    efforts: effort
                        .map(|v| vec![v.to_owned()])
                        .unwrap_or_else(|| model.reasoning_efforts()),
                    default_effort: effort.or_else(|| model.default_effort()).map(str::to_owned),
                    images: Some(model.images),
                    context: model.context_window,
                    output: None,
                    tools: Some(true),
                    public: None,
                },
            );
        }
    };
    if let Some(fixed) = fixed {
        add(None, fixed);
    } else {
        // Use the first configured mapping, as the Devin generation path does,
        // including when a configured alias shadows a native group name.
        let mut aliases = BTreeMap::new();
        for (alias, target) in proxy::adapters::configured_model_aliases(
            &execution.stored.provider.settings_config,
            execution.stored.app,
            execution.stored.provider_type,
        ) {
            aliases.entry(alias).or_insert(target);
        }
        for m in catalog.models().filter(|m| !aliases.contains_key(&m.id)) {
            add(None, &m.id);
        }
        for (alias, target) in aliases {
            add(Some(&alias), &target);
        }
    }
    rows
}

fn catalog_entries(
    execution: &ProviderExecution,
    models: &[FetchedProviderModel],
    fixed: Option<&str>,
) -> Entries {
    let product = execution.stored.provider_type;
    if execution
        .plan
        .coding_plan
        .as_ref()
        .is_some_and(|p| !p.routes.contains_key(&CodingPlanRoute::CodexResponses))
    {
        return Entries::new();
    }
    let target = fixed.map(|name| match product {
        ProviderType::GrokOAuth => normalize_grok_model(name),
        ProviderType::KiroOAuth => proxy::kiro::kiro_model_id(name).unwrap_or_default(),
        ProviderType::AmazonQOAuth => proxy::kiro::resolve_model(name).unwrap_or_default(),
        _ => name.to_owned(),
    });
    let mut rows = Entries::new();
    for m in models {
        let raw = &m.raw;
        let matched = match product {
            // These readers already restricted the catalog to the resolved Share binding.
            ProviderType::QoderCosy | ProviderType::TraeSolo | ProviderType::OpenCodeZen => true,
            ProviderType::AmazonQOAuth if target.as_deref() == Some("auto") => {
                raw["default"] == true
            }
            ProviderType::AmazonQOAuth | ProviderType::KiroOAuth => target
                .as_ref()
                .is_none_or(|v| v.eq_ignore_ascii_case(&m.id)),
            _ => target
                .as_ref()
                .is_none_or(|v| *v == m.id || *v == m.upstream_model),
        };
        if !matched {
            continue;
        }
        if product == ProviderType::GrokOAuth
            && (grok_requires_explicit_model_selection(&m.id)
                || raw["accountCapability"]["responsesHttpSse"] != "supported")
        {
            continue;
        }
        if product == ProviderType::GitHubCopilot
            && (raw["planStatus"] == "unverified"
                || CopilotEndpoint::select(
                    &catalog_strings(&raw["supportedEndpoints"]).unwrap_or_default(),
                    CopilotEndpoint::Responses,
                )
                .is_err())
        {
            continue;
        }
        let mut row = descriptor_entry(m, None, None);
        if product == ProviderType::OpenCodeZen {
            row.default_effort =
                proxy::opencode_zen::cli_effort(&row.efforts, false).map(str::to_owned);
            row.context = raw
                .pointer("/upstreamDeclared/context_window")
                .and_then(Value::as_u64);
            row.output = raw
                .pointer("/upstreamDeclared/max_output_tokens")
                .and_then(Value::as_u64);
        }
        if matches!(product, ProviderType::TraeRaw | ProviderType::TraeIntl) {
            row.tools = Some(
                row.tools != Some(false)
                    && execution
                        .plan
                        .driver_options
                        .get("traeToolSimulationEnabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
            );
        }
        rows.insert(m.id.clone(), row);
    }
    if let Some(fixed) = fixed.filter(|_| rows.len() > 1) {
        // Qoder can give one site-specific key several public selectors.
        let preferred = fixed.strip_prefix("qoder/").unwrap_or(fixed);
        let canonical = rows
            .keys()
            .find(|v| v.eq_ignore_ascii_case(preferred))
            .or_else(|| rows.keys().next())
            .cloned();
        rows.retain(|id, _| Some(id) == canonical.as_ref());
    }
    rows
}

fn descriptor_images(raw: &Value) -> Option<bool> {
    if raw["capabilities"]["channelAcceptsImages"] == false {
        return Some(false);
    }
    let flags = [
        "/capabilities/images",
        "/capabilities/vision",
        "/capabilities/supportsImages",
        "/supportsImage",
        "/supports_image",
        "/vision",
    ]
    .into_iter()
    .filter_map(|path| raw.pointer(path)?.as_bool());
    let modalities = [
        "/inputModalities",
        "/supported_input_types",
        "/capabilities/inputModalities",
        "/architecture/input_modalities",
        "/input_modalities",
        "/modalities/input",
        "/input",
    ]
    .into_iter()
    .filter_map(|path| raw.pointer(path)?.as_array())
    .map(|items| {
        items
            .iter()
            .filter_map(Value::as_str)
            .any(|s| s.eq_ignore_ascii_case("image"))
    });
    flags.chain(modalities).reduce(|a, b| a && b)
}

use proxy::codex_models::{descriptor_tools, shell_disabled};

fn function_tool_support<'a>(
    sources: impl Iterator<Item = &'a Value>,
    public_model: Option<openai_api::Model>,
) -> Option<bool> {
    // OpenAI's public list often contains IDs only. Use verified capabilities
    // for that profile alone. Every explicit restriction still wins.
    sources
        .filter_map(descriptor_tools)
        .chain(public_model.map(openai_api::Model::supports_function_calling))
        .reduce(|a, b| a && b)
}

use openai_api::{descriptor_context, public_limits};

fn descriptor_efforts<'a>(
    sources: impl Iterator<Item = &'a Value> + Clone,
    public_model: Option<openai_api::Model>,
) -> (Vec<String>, Option<String>) {
    let mut efforts = sources.clone().filter_map(|raw| {
        if raw["capabilities"]["supportsReasoningEffort"] == false {
            return Some(Vec::new());
        }
        raw["capabilities"]["reasoningEfforts"]
            .as_array()
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
    });
    let (mut allowed, fallback) = match public_model {
        Some(openai_api::Model::Reasoning { levels, default }) => (
            levels.iter().copied().map(str::to_owned).collect(),
            Some(default),
        ),
        Some(openai_api::Model::NonReasoning | openai_api::Model::ChatOnly) => (Vec::new(), None),
        None => (efforts.next().unwrap_or_default(), None),
    };
    for subset in efforts {
        allowed.retain(|effort| subset.contains(effort));
    }
    // Codex interprets a missing default as the literal "none". Respect the
    // intersection of the declarations before selecting a verified default.
    let default_effort = sources
        .clone()
        .filter_map(|raw| raw["capabilities"]["reasoningDefault"].as_str())
        .chain(fallback)
        .find(|value| public_model.is_none() || allowed.iter().any(|effort| effort == *value))
        .map(str::to_owned)
        .or_else(|| fallback.and_then(|_| allowed.first().cloned()));
    (allowed, default_effort)
}

/// Resolve capabilities only after the caller has established catalog membership.
/// An alias inherits the target's capabilities and explicit restrictions.
pub(super) fn apply_http_capabilities(
    row: &mut OpenAiModel,
    target: &str,
    public_api: bool,
    upstream: Option<&Value>,
    descriptors: &BTreeMap<String, Value>,
) {
    let model = public_api.then(|| openai_api::lookup(target)).flatten();
    if upstream.is_none() && model.is_none() {
        return;
    }
    let sources = upstream.into_iter().chain(descriptors.get(target));
    let limits = model.and_then(|_| public_limits(target, sources.clone()));
    if let Some(cap) = limits {
        row.context_window = Some(cap.context);
        row.max_output_tokens = Some(cap.output);
    } else if let Some(limit) = sources.clone().filter_map(descriptor_context).min() {
        row.context_window = Some(limit);
    }
    let images = sources
        .clone()
        .filter_map(descriptor_images)
        .chain(limits.map(|_| true))
        .reduce(|a, b| a && b);
    if images.is_some() {
        let mut inputs = vec!["text".into()];
        if images == Some(true) {
            inputs.push("image".into());
        }
        if limits.is_some_and(|cap| cap.audio) {
            inputs.push("audio".into());
        }
        row.input_modalities = Some(inputs);
    }
    row.supports_tools = function_tool_support(sources.clone(), model);
    let (allowed, default) = descriptor_efforts(sources, model);
    row.reasoning_efforts = (!allowed.is_empty()).then_some(allowed);
    if let Some(openai_api::Model::Reasoning { levels, .. }) = model {
        row.route_details.default_reasoning_effort = levels
            .iter()
            .copied()
            .find(|effort| Some(*effort) == default.as_deref());
    }
}

// Some relays only publish the combined input->output modality. Keep
// explicit text-only restrictions even when image support defaults to on.
fn cli_descriptor_images(raw: &Value) -> Option<bool> {
    let text_only = raw
        .pointer("/architecture/modality")
        .and_then(Value::as_str)
        .and_then(|m| m.split_once("->"))
        .is_some_and(|(input, _)| {
            !input
                .split('+')
                .any(|v| v.trim().eq_ignore_ascii_case("image"))
        });
    if text_only || raw["supports_images"] == false || raw["supportsImages"] == false {
        return Some(false);
    }
    descriptor_images(raw)
}

fn descriptor_entry(
    model: &FetchedProviderModel,
    configured: Option<&Value>,
    public_model: Option<openai_api::Model>,
) -> Entry {
    let sources = std::iter::once(&model.raw).chain(configured);
    let (allowed, default_effort) = descriptor_efforts(sources.clone(), public_model);
    let public = public_model.and_then(|_| public_limits(&model.upstream_model, sources.clone()));
    // A model may support function calls while shell access is explicitly off.
    let tools = if sources.clone().any(shell_disabled) {
        Some(false)
    } else {
        function_tool_support(sources.clone(), public_model)
    };
    Entry {
        name: model.display_name.clone().or_else(|| {
            configured
                .and_then(|v| v["displayName"].as_str().or(v["display_name"].as_str()))
                .map(str::to_owned)
        }),
        efforts: allowed,
        default_effort,
        images: sources
            .clone()
            .filter_map(cli_descriptor_images)
            .chain(public.map(|_| true))
            .reduce(|a, b| a && b),
        tools,
        output: None,
        context: public
            .map(|c| c.context)
            .or_else(|| sources.filter_map(descriptor_context).min()),
        public,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buddy_cli_auto_does_not_union_disjoint_image_and_tool_capabilities() {
        let catalog=proxy::codebuddy_runtime::parse_codebuddy_model_catalog(&json!({"models":[
            {"id":"hy3","supportsToolCall":true,"supportsReasoning":false,"maxOutputTokens":5000},
            {"id":"glm-5.2","supportsImages":true,"supportsReasoning":false,"maxOutputTokens":3500}
        ]}),crate::domain::codebuddy::CodeBuddySite::Cn).unwrap();
        let mut row = Entry::default();
        row.apply_buddy_auto(catalog.capabilities.values());
        assert_eq!(
            (row.tools, row.images, row.output),
            (Some(true), Some(false), Some(3500))
        );
        row.apply_buddy_auto(catalog.capabilities.values().filter(|m| m.supports_images));
        assert_eq!((row.tools, row.images), (Some(false), Some(true)));
    }

    #[test]
    fn codex_share_catalog_omits_undeclared_modalities_only_for_router_http() {
        use CatalogView::*;
        let codex = ProviderType::Codex;
        let text = || json!(["text"]);
        let both = || json!(["text", "image"]);
        for (raw, view, direct, product, expected) in [
            (json!({}), Router, true, codex, None),
            (json!({}), Cli, true, codex, Some(both())),
            (json!({}), Router, false, codex, Some(text())),
            (json!({}), Cli, false, codex, Some(text())),
            (
                json!({}),
                Router,
                true,
                ProviderType::OllamaCloud,
                Some(text()),
            ),
            (json!({}), Zen, false, codex, Some(text())),
            (
                json!({"input_modalities":["text","image"]}),
                Router,
                true,
                codex,
                Some(both()),
            ),
            (
                json!({"input_modalities":["text","image"]}),
                Cli,
                true,
                codex,
                Some(both()),
            ),
            (
                json!({"input_modalities":["text"]}),
                Router,
                true,
                codex,
                Some(text()),
            ),
            (
                json!({"input_modalities":["text"]}),
                Cli,
                true,
                codex,
                Some(text()),
            ),
            (
                json!({"architecture":{"modality":"text->text"}}),
                Router,
                true,
                codex,
                Some(text()),
            ),
        ] {
            let model = FetchedProviderModel {
                id: "relay-model".into(),
                upstream_model: "relay-model".into(),
                display_name: None,
                raw,
            };
            let row = descriptor_entry(&model, None, None).render(
                &model.id,
                false,
                view,
                undeclared_images(view, direct, product),
            );
            assert_eq!(
                row.get("input_modalities").cloned(),
                expected,
                "{view:?} {direct} {product:?} {}",
                model.raw
            );
        }
    }

    #[test]
    fn codex_share_catalog_normalizes_amazon_q_modalities_within_channel_limits() {
        let mut model = FetchedProviderModel {
            id: "amazon-q-model".into(),
            upstream_model: "amazon-q-model".into(),
            display_name: None,
            raw: json!({"supported_input_types":["TEXT","IMAGE"]}),
        };
        let modalities = |model: &FetchedProviderModel| {
            descriptor_entry(model, None, None).render(
                &model.id,
                false,
                CatalogView::Cli,
                Some(false),
            )["input_modalities"]
                .clone()
        };
        assert_eq!(modalities(&model), json!(["text", "image"]));
        model.raw["capabilities"] = json!({"channelAcceptsImages":false});
        assert_eq!(modalities(&model), json!(["text"]));
    }

    #[test]
    fn codex_share_catalog_configured_capabilities_fill_gaps_and_respect_upstream_limits() {
        let local = json!({"vision":true, "context_window":10000, "capabilities":{
            "tools":true, "reasoningEfforts":["low","high","ultra"], "reasoningDefault":"high"
        }});
        let mut model = FetchedProviderModel {
            id: "custom".into(),
            upstream_model: "custom".into(),
            display_name: None,
            raw: json!({"id":"custom"}),
        };
        let render = |model: &FetchedProviderModel| {
            descriptor_entry(model, Some(&local), None).render(
                &model.id,
                false,
                CatalogView::Cli,
                Some(false),
            )
        };
        let declared = render(&model);
        assert_eq!(declared["input_modalities"], json!(["text", "image"]));
        assert_eq!(declared["shell_type"], "shell_command");
        assert_eq!(declared["context_window"], 10000);
        assert_eq!(declared["supported_reasoning_levels"][2]["effort"], "ultra");
        model.raw = json!({"input_modalities":["text"], "context_length":8000, "supported_parameters":[],
            "capabilities":{"reasoningEfforts":["low","medium"]}});
        let restricted = render(&model);
        assert_eq!(restricted["input_modalities"], json!(["text"]));
        assert_eq!(restricted["shell_type"], "disabled");
        assert_eq!(restricted["context_window"], 8000);
        assert_eq!(
            restricted["supported_reasoning_levels"],
            json!([{"effort":"low","description":"low"}])
        );
        assert_eq!(restricted["default_reasoning_level"], "low");
    }

    #[test]
    fn codex_share_catalog_public_shell_honors_local_and_upstream_restrictions() {
        let id = "gpt-6.3-astra";
        let render = |raw: Value, configured: Value| {
            let model = FetchedProviderModel {
                id: id.into(),
                upstream_model: id.into(),
                display_name: None,
                raw,
            };
            descriptor_entry(&model, Some(&configured), openai_api::lookup(id)).render(
                id,
                false,
                CatalogView::Cli,
                Some(true),
            )
        };
        let bare = json!({"id":id});
        let allow = json!({"capabilities":{"tools":true}});
        assert_eq!(render(bare.clone(), bare)["shell_type"], "shell_command");
        for denied in [
            json!({"supports_tools":false}),
            json!({"supportsTools":false}),
            json!({"capabilities":{"tools":false}}),
            json!({"supported_parameters":["temperature"]}),
            json!({"shell_type":"disabled"}),
            json!({"shellType":"disabled"}),
        ] {
            for row in [
                render(denied.clone(), allow.clone()),
                render(allow.clone(), denied),
            ] {
                assert_eq!(row["shell_type"], "disabled");
                assert_eq!(row["default_reasoning_level"], "low");
            }
        }
    }

    #[test]
    fn codex_share_catalog_api_efforts_respect_explicit_restrictions_and_defaults() {
        let mut model = FetchedProviderModel {
            id: "gpt-6.3-astra".into(),
            upstream_model: "gpt-6.3-astra".into(),
            display_name: None,
            raw: json!({"capabilities":{"reasoningEfforts":["none","medium","high","max"]}}),
        };
        let public_model = openai_api::lookup(&model.upstream_model);
        let mut config = json!({"capabilities":{
            "reasoningEfforts":["low","high","medium","ultra"],"reasoningDefault":"high"
        }});
        let row = descriptor_entry(&model, Some(&config), public_model);
        assert_eq!(row.efforts, ["medium", "high"]);
        assert_eq!(row.default_effort.as_deref(), Some("high"));
        config["capabilities"]["reasoningDefault"] = json!("none");
        let row = descriptor_entry(&model, Some(&config), public_model);
        assert_eq!(row.default_effort.as_deref(), Some("medium"));
        for caps in [
            json!({"supportsReasoningEffort":false}),
            json!({"reasoningEfforts":[]}),
        ] {
            model.raw["capabilities"] = caps;
            let row = descriptor_entry(&model, Some(&config), public_model);
            assert!(row.efforts.is_empty());
            assert!(row.default_effort.is_none());
        }
    }

    #[test]
    fn codex_share_catalog_router_fallback_overrides_invalid_public_max_window() {
        let id = "gpt-6.3-astra";
        let public = openai_api::features(id).unwrap();
        for context in [None, Some(0), Some(u64::MAX), Some(8192)] {
            let entry = Entry {
                public: Some(public),
                context,
                ..Default::default()
            };
            let row = entry.render(id, false, CatalogView::Router, Some(false));
            assert!(row.get("auto_compact_token_limit").is_none());
            if context == Some(8192) {
                assert_eq!(row["context_window"], 8192);
                assert_eq!(row["max_context_window"], 8192);
            } else {
                assert!(row.get("context_window").is_none());
                assert_eq!(row["max_context_window"], 272000);
            }
        }
        let zen = Entry::default().render(id, false, CatalogView::Zen, Some(false));
        assert!(zen.get("max_context_window").is_none());
    }

    #[test]
    fn large_manifests_keep_complete_rows_for_compact_catalogs() {
        for count in [1500, 3500] {
            let entries = (0..count)
                .map(|i| (format!("text-model-{i:04}"), Entry::default()))
                .collect();
            let bytes = encode_manifest(
                entries,
                false,
                Some("upstream"),
                CatalogView::Router,
                Some(false),
            )
            .unwrap();
            assert!(bytes.len() < 2 * 1024 * 1024);
            let catalog: Value = serde_json::from_slice(&bytes).unwrap();
            let rows = catalog["models"].as_array().unwrap();
            assert_eq!(rows.len(), count);
            if count == 1500 {
                assert!(bytes.len() <= 1536 * 1024);
                assert_eq!(rows[0]["base_instructions"], CODEX_PROMPT);
            } else {
                // Compact rows alone can exceed the prompt budget.
                assert!(rows
                    .iter()
                    .all(|r| r["base_instructions"] == "You are a coding assistant."));
            }
        }
    }
}

#[cfg(test)]
#[test]
fn public_catalog_honors_explicit_lower_limits_and_denials() {
    let source = json!({"context_window":8192,"maxOutputTokens":1024,"supportsCustomTools":false,"input_modalities":["text"],"service_tiers":["default"]});
    let cap = public_limits("gpt-6.3-astra", std::iter::once(&source)).unwrap();
    assert_eq!((cap.context, cap.output), (8192, 1024));
    assert!(!cap.audio && !cap.fast && !cap.custom);
    assert!(public_limits("gpt-6.3-astra-private", std::iter::once(&source)).is_none());
}
