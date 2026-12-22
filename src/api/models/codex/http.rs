use super::{descriptor_entry, Entries, FetchedProviderModel, ProviderExecution, Value};
use crate::api::models::settings_model_string;
use crate::api::providers::ProviderModelsFetchResult;
use crate::domain::providers::{registry::UpstreamProtocol, runtime::RuntimeModelPolicy};
use crate::proxy::{adapters, codex_models::openai_api};
use std::collections::BTreeMap;

type Configured = BTreeMap<String, Value>;

pub(in crate::api::models) fn configured_descriptors(
    stored: &crate::domain::providers::store::StoredProvider,
) -> Configured {
    openai_api::configured_rows(stored)
        .map(|(id, row)| (id.to_owned(), row.clone()))
        .collect()
}

fn configured(execution: &ProviderExecution) -> Configured {
    let stored = &execution.stored;
    let settings = &stored.provider.settings_config;
    let mut targets = configured_descriptors(stored);
    for (_, target) in adapters::responses_catalog_aliases(stored) {
        targets.entry(target).or_default();
    }
    for key in ["MODEL", "OPENAI_MODEL", "CODEX_MODEL"] {
        if let Some(id) = settings_model_string(settings, key) {
            targets.entry(id).or_default();
        }
    }
    if let RuntimeModelPolicy::Single { upstream_model } = &execution.plan.model_policy {
        targets.entry(upstream_model.trim().to_owned()).or_default();
    }
    targets
}

pub(in crate::api) fn configured_catalog(
    execution: &ProviderExecution,
) -> ProviderModelsFetchResult {
    ProviderModelsFetchResult {
        url: String::new(),
        source: Some("configured".into()),
        stale: Some(false),
        fetched_at_ms: None,
        models: configured(execution)
            .into_iter()
            .map(|(id, raw)| FetchedProviderModel {
                upstream_model: id.clone(),
                id,
                display_name: None,
                raw,
            })
            .collect(),
    }
}

pub(super) fn entries(
    execution: &ProviderExecution,
    models: &[FetchedProviderModel],
    fixed: Option<&str>,
) -> Entries {
    let config = configured(execution);
    let public_api =
        execution.plan.profile_id.as_str() == crate::domain::providers::openai_account::PROFILE;
    let eligible: BTreeMap<_, _> = models
        .iter()
        .filter(|m| valid_slug(&m.id) && supports_text(execution, m, config.get(&m.id)))
        .filter_map(|m| {
            // Only supplement an eligible upstream row, never a client alias.
            let model = public_api
                .then(|| openai_api::lookup(&m.upstream_model))
                .flatten();
            let streaming = (model.is_none()
                || openai_api::features(&m.upstream_model).is_some_and(|f| f.streaming))
                && std::iter::once(&m.raw).chain(config.get(&m.id)).all(|r| {
                    r["capabilities"]["stream"] != false
                        && r["supportsStreaming"] != false
                        && r["supports_streaming"] != false
                });
            streaming.then_some((m.id.as_str(), (m, model)))
        })
        .collect();
    if let Some(target) = fixed {
        return eligible
            .get(target)
            .map(|(m, model)| (m.id.clone(), descriptor_entry(m, config.get(&m.id), *model)))
            .into_iter()
            .collect();
    }
    let mut result = Entries::new();
    let aliases = adapters::responses_catalog_aliases(&execution.stored);
    for slug in eligible
        .keys()
        .copied()
        .chain(aliases.iter().map(|(alias, _)| alias.as_str()))
    {
        let target = adapters::responses_catalog_target(&execution.stored, slug);
        if let Some((m, model)) = eligible.get(target.as_str()).filter(|_| valid_slug(slug)) {
            let mut row = descriptor_entry(m, config.get(&m.id), *model);
            if slug != m.id {
                row.name = None;
            }
            result.insert(slug.to_owned(), row);
        }
    }
    result
}

fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.trim() == slug
        && slug.len() <= 256
        && !slug.chars().any(char::is_control)
}

pub(in crate::api) fn declared_text_support(
    raw: &Value,
    protocol: UpstreamProtocol,
) -> Option<bool> {
    let mut evidence = false;
    // An explicit declaration narrows even a configured or familiar model.
    for field in [
        "/architecture/output_modalities",
        "/output_modalities",
        "/outputModalities",
        "/capabilities/outputModalities",
        "/architecture/input_modalities",
        "/input_modalities",
        "/inputModalities",
        "/capabilities/inputModalities",
    ] {
        if let Some(value) = raw.pointer(field).filter(|v| !v.is_null()) {
            if !value.as_array().is_some_and(|v| {
                v.iter()
                    .filter_map(Value::as_str)
                    .any(|item| item.eq_ignore_ascii_case("text"))
            }) {
                return Some(false);
            }
            // Text input alone also describes embeddings and image generators.
            evidence |= field.contains("output");
        }
    }
    if let Some(modality) = raw
        .pointer("/architecture/modality")
        .and_then(Value::as_str)
    {
        if let Some((input, output)) = modality.split_once("->") {
            if !input.split('+').any(|s| s.trim() == "text")
                || !output.split('+').any(|s| s.trim() == "text")
            {
                return Some(false);
            }
            evidence = true;
        }
    }
    if let Some(endpoints) = raw
        .get("supported_endpoints")
        .or_else(|| raw.get("supportedEndpoints"))
        .filter(|v| !v.is_null())
    {
        let path = match protocol {
            UpstreamProtocol::OpenAiChat => "chat/completions",
            UpstreamProtocol::OpenAiResponses => "responses",
            UpstreamProtocol::AnthropicMessages => "messages",
            _ => return Some(false),
        };
        if !endpoints.as_array().is_some_and(|v| {
            v.iter().filter_map(Value::as_str).any(|v| {
                v.trim_start_matches('/')
                    .strip_prefix("v1/")
                    .unwrap_or(v.trim_start_matches('/'))
                    == path
            })
        }) {
            return Some(false);
        }
        evidence = true;
    }
    match crate::domain::providers::model_catalog::text_output(raw) {
        Some(false) => return Some(false),
        Some(true) => evidence = true,
        None => {}
    }
    evidence.then_some(true)
}

pub(in crate::api) fn retain_text_models(
    execution: &ProviderExecution,
    models: &mut Vec<FetchedProviderModel>,
) {
    let local = configured(execution);
    models.retain(|model| supports_text(execution, model, local.get(&model.id)));
}

fn supports_text(
    execution: &ProviderExecution,
    model: &FetchedProviderModel,
    configured: Option<&Value>,
) -> bool {
    let protocol = execution.plan.upstream_protocol;
    let remote = declared_text_support(&model.raw, protocol);
    let local = configured.and_then(|row| declared_text_support(row, protocol));
    if !crate::domain::providers::model_catalog::enabled(&model.raw) {
        return false;
    }
    if let Some(allowed) = remote.or(local) {
        return allowed;
    }
    // For ID-only catalogs, keep unfamiliar text models. Reject recognisable
    // non-chat products, unless the upstream explicitly declared text support.
    let id = model
        .id
        .rsplit('/')
        .next()
        .unwrap_or(&model.id)
        .to_ascii_lowercase();
    if [
        "embed",
        "rerank",
        "moderation",
        "transcribe",
        "gpt-image",
        "dall-e",
        "whisper",
        "tts-",
        "-tts",
        "-audio",
        "-realtime",
        "sora-",
        "stable-diffusion",
        "-guard",
        "davinci",
        "babbage",
        "-search-preview",
        "gpt-3.5-turbo-instruct",
    ]
    .iter()
    .any(|s| id.contains(s))
    {
        return false;
    }
    true
}
