use super::{descriptor_entry, Entries, FetchedProviderModel, ProviderExecution, Value};
use crate::api::models::{model_id_from_value, settings_model_string, string_field};
use crate::api::providers::ProviderModelsFetchResult;
use crate::domain::providers::{registry::UpstreamProtocol, runtime::RuntimeModelPolicy};
use crate::proxy::{adapters, codex_models::openai_api};
use std::collections::BTreeMap;

type Configured = BTreeMap<String, Value>;

pub(in crate::api::models) fn configured_descriptors(
    stored: &crate::domain::providers::store::StoredProvider,
) -> Configured {
    let settings = &stored.provider.settings_config;
    let mut targets = BTreeMap::new();
    let catalog = settings
        .get("modelCatalog")
        .or_else(|| settings.get("model_catalog"));
    for source in [
        settings.get("models"),
        catalog.and_then(|c| c.get("models")),
    ]
    .into_iter()
    .flatten()
    {
        let rows = source
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(source));
        for row in rows {
            if adapters::responses_catalog_row_applies(stored, row) {
                if let Some(id) = string_field(row, &["upstreamModel", "upstream_model"])
                    .or_else(|| model_id_from_value(row))
                {
                    targets.insert(id, row.clone());
                }
            }
        }
    }
    targets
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

pub(super) fn configured_catalog(execution: &ProviderExecution) -> ProviderModelsFetchResult {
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
    registry_default: Option<&str>,
) -> Entries {
    let config = configured(execution);
    let public_api =
        execution.plan.profile_id.as_str() == crate::domain::providers::openai_account::PROFILE;
    let eligible: BTreeMap<_, _> = models
        .iter()
        .filter(|m| {
            valid_slug(&m.id) && supports_text(execution, m, config.get(&m.id), registry_default)
        })
        .filter_map(|m| {
            // Only supplement an eligible upstream row, never a client alias.
            let model = public_api
                .then(|| openai_api::lookup(&m.upstream_model))
                .flatten();
            let streaming = model.is_none()
                || (openai_api::features(&m.upstream_model).is_some_and(|f| f.streaming)
                    && std::iter::once(&m.raw).chain(config.get(&m.id)).all(|r| {
                        r["capabilities"]["stream"] != false
                            && r["supportsStreaming"] != false
                            && r["supports_streaming"] != false
                    }));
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

fn declared_text_support(raw: &Value, protocol: UpstreamProtocol) -> Option<bool> {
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
    for field in [
        "type",
        "model_type",
        "modelType",
        "pipeline_tag",
        "task",
        "mode",
    ] {
        if let Some(kind) = raw[field].as_str() {
            match kind.to_ascii_lowercase().replace('_', "-").as_str() {
                "chat" | "llm" | "language-model" | "responses" | "text-generation"
                | "conversational" | "image-text-to-text" => evidence = true,
                "embedding"
                | "embeddings"
                | "feature-extraction"
                | "rerank"
                | "reranker"
                | "moderation"
                | "image"
                | "audio"
                | "video"
                | "completion"
                | "text-to-image"
                | "image-generation"
                | "image-edit"
                | "image-to-image"
                | "image-classification"
                | "audio-transcription"
                | "realtime"
                | "video-generation"
                | "text-to-video"
                | "text-to-audio"
                | "speech-to-text"
                | "text-to-speech"
                | "automatic-speech-recognition" => return Some(false),
                _ => {}
            }
        }
    }
    evidence.then_some(true)
}

fn supports_text(
    execution: &ProviderExecution,
    model: &FetchedProviderModel,
    configured: Option<&Value>,
    registry_default: Option<&str>,
) -> bool {
    let protocol = execution.plan.upstream_protocol;
    let remote = declared_text_support(&model.raw, protocol);
    let local = configured.and_then(|row| declared_text_support(row, protocol));
    if remote == Some(false) || local == Some(false) {
        return false;
    }
    if remote == Some(true) || local == Some(true) {
        return true;
    }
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
    configured.is_some()
        || Some(model.id.as_str()) == registry_default
        || execution.plan.upstream_protocol == UpstreamProtocol::AnthropicMessages
        || execution.driver_is("http.openai_chat")
            && execution.stored.provider_type == super::ProviderType::DeepSeekApi
        || [
            "gpt-4",
            "gpt-5",
            "gpt-6",
            "gpt-3.5-turbo",
            "chatgpt-",
            "claude-",
            "deepseek-chat",
            "deepseek-reasoner",
            "gpt-oss-",
            "gpt-oss:",
        ]
        .iter()
        .any(|s| id.starts_with(s))
        || ["o1", "o3", "o4"].iter().any(|v| {
            id == *v
                || id
                    .strip_prefix(v)
                    .is_some_and(|suffix| suffix.starts_with('-'))
        })
        || id.ends_with("-instruct")
        || id.ends_with("-chat")
}
