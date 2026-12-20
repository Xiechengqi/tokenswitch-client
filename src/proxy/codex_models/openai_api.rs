//! Public API capabilities for the fixed OpenAI API Key profile. These are
//! constraints on an already selected upstream ID, never an entitlement list.
//! See docs/provider/protocol-evidence.md for the reviewed model cards.
use crate::domain::providers::store::StoredProvider;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Model {
    Reasoning {
        // In ascending order. The menu default and the minimum can differ.
        levels: &'static [&'static str],
        default: &'static str,
    },
    NonReasoning,
    ChatOnly,
}

impl Model {
    /// Public function calling lets Codex offer its own local tools. This
    /// does not grant access to hosted code execution or any other service.
    pub(crate) fn supports_function_calling(self) -> bool {
        match self {
            Self::Reasoning { .. } | Self::NonReasoning => true,
            Self::ChatOnly => false,
        }
    }
}

const NONE_TO_HIGH: &[&str] = &["none", "low", "medium", "high"];
const NONE_TO_XHIGH: &[&str] = &["none", "low", "medium", "high", "xhigh"];
const NONE_TO_MAX: &[&str] = &["none", "low", "medium", "high", "xhigh", "max"];
const LOW_TO_XHIGH: &[&str] = &["low", "medium", "high", "xhigh"];
const LOW_TO_MAX: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const PRO: &[&str] = &["medium", "high", "xhigh"];

/// Match only verified slugs and their published snapshots. In particular a
/// healthcare variant, deployment name or future snapshot is a distinct ID.
pub(crate) fn lookup(id: &str) -> Option<Model> {
    let (levels, default) = match id {
        "gpt-4.1"
        | "gpt-4.1-2025-04-14"
        | "gpt-4.1-mini"
        | "gpt-4.1-mini-2025-04-14"
        | "gpt-4o"
        | "gpt-4o-2024-08-06"
        | "gpt-4o-2024-11-20"
        | "gpt-4o-mini"
        | "gpt-4o-mini-2024-07-18" => return Some(Model::NonReasoning),
        "gpt-5-search-api" | "gpt-5-search-api-2025-10-14" => return Some(Model::ChatOnly),
        "gpt-5.1" | "gpt-5.1-2025-11-13" => (NONE_TO_HIGH, "none"),
        "gpt-5.2"
        | "gpt-5.2-2025-12-11"
        | "gpt-5.4"
        | "gpt-5.4-2026-03-05"
        | "gpt-5.4-mini"
        | "gpt-5.4-mini-2026-03-17"
        | "gpt-5.4-nano"
        | "gpt-5.4-nano-2026-03-17" => (NONE_TO_XHIGH, "none"),
        "gpt-5.5" | "gpt-5.5-2026-04-23" => (NONE_TO_XHIGH, "medium"),
        "gpt-5.6-luna" | "gpt-5.6-terra" | "gpt-5.6-sol" | "gpt-6-luna" | "gpt-6-sol"
        | "gpt-6.1-terra" => (NONE_TO_MAX, "medium"),
        "gpt-5.2-pro" | "gpt-5.2-pro-2025-12-11" | "gpt-5.4-pro" | "gpt-5.4-pro-2026-03-05" => {
            (PRO, "medium")
        }
        "gpt-5.5-pro" | "gpt-5.5-pro-2026-04-23" => (PRO, "high"),
        "gpt-5.3-codex" => (LOW_TO_XHIGH, "low"),
        "gpt-6.1-sol" => (LOW_TO_MAX, "medium"),
        "gpt-6-astra" | "gpt-6.2-astra" | "gpt-6.2-sol" | "gpt-6.3-astra" => (LOW_TO_MAX, "low"),
        _ => return None,
    };
    Some(Model::Reasoning { levels, default })
}

/// Bump when the public Share projection changes. Used by Router cache scopes.
pub(crate) const CATALOG_REVISION: u32 = 3;

#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Features {
    pub context: u64,
    pub output: u64,
    pub streaming: bool,
    pub audio: bool,
    pub custom: bool,
    pub structured: bool,
    pub fast: bool,
    pub ultrafast: bool,
    pub persistent: bool,
}

/// Only IDs admitted by lookup() may inherit a family default. Never guess
/// capabilities from a user alias, deployment name or an unpublished snapshot.
pub(crate) fn features(id: &str) -> Option<Features> {
    let model = lookup(id)?;
    if model == Model::ChatOnly {
        return None;
    }
    let (context, output) = if id.starts_with("gpt-4o") {
        (128_000, 16_384)
    } else if id.starts_with("gpt-4.1") {
        (1_047_576, 32_768)
    } else if [
        "gpt-5.1",
        "gpt-5.2",
        "gpt-5.3",
        "gpt-5.4-mini",
        "gpt-5.4-nano",
    ]
    .iter()
    .any(|prefix| id.starts_with(prefix))
    {
        (400_000, 128_000)
    } else {
        (1_050_000, 128_000)
    };
    let astra = id == "gpt-6.3-astra";
    let ultrafast = matches!(
        id,
        "gpt-6.2-astra" | "gpt-6.2-sol" | "gpt-6-astra" | "gpt-6.1-sol"
    );
    Some(Features {
        context,
        output,
        streaming: !id.starts_with("gpt-5.5-pro"),
        audio: astra,
        custom: matches!(model, Model::Reasoning { .. }) && !id.contains("-pro"),
        structured: !id.starts_with("gpt-5.2-pro") && !id.starts_with("gpt-5.4-pro"),
        fast: astra
            || ultrafast
            || id.starts_with("gpt-5.6-")
            || matches!(id, "gpt-6-luna" | "gpt-6-sol" | "gpt-6.1-terra"),
        ultrafast,
        persistent: astra,
    })
}

pub(crate) fn descriptor_context(raw: &Value) -> Option<u64> {
    [
        "/capabilities/contextWindow",
        "/contextWindow",
        "/context_window",
        "/capabilities/maxTokens",
        "/context_length",
        "/limits/maxContextWindowTokens",
        "/token_limits/max_input_tokens",
        "/upstreamDeclared/context_window",
    ]
    .into_iter()
    .find_map(|path| raw.pointer(path)?.as_u64().filter(|v| *v > 0))
}

pub(crate) fn public_limits<'a>(
    id: &str,
    sources: impl Iterator<Item = &'a Value>,
) -> Option<Features> {
    let mut cap = features(id)?;
    for row in sources {
        if let Some(n) = descriptor_context(row) {
            cap.context = cap.context.min(n);
        }
        for p in [
            "/max_output_tokens",
            "/maxOutputTokens",
            "/capabilities/maxOutputTokens",
        ] {
            if let Some(n) = row.pointer(p).and_then(Value::as_u64).filter(|n| *n > 0) {
                cap.output = cap.output.min(n);
            }
        }
        cap.streaming &=
            row["supportsStreaming"] != false && row["capabilities"]["streaming"] != false;
        cap.structured &= row["supportsStructuredOutputs"] != false
            && row["capabilities"]["structuredOutputs"] != false;
        cap.persistent &= row["supportsPersistentReasoning"] != false
            && row["capabilities"]["persistent"] != false;
        cap.custom &= row["supportsCustomTools"] != false
            && row["capabilities"]["customTools"] != false
            && row["apply_patch_tool_type"] != "disabled";
        for path in [
            "/inputModalities",
            "/input_modalities",
            "/capabilities/inputModalities",
            "/supported_input_types",
            "/architecture/input_modalities",
            "/modalities/input",
            "/input",
        ] {
            if let Some(values) = row.pointer(path).and_then(Value::as_array) {
                cap.audio &= values.iter().any(|v| v == "audio");
            }
        }
        cap.audio &= row["supportsAudio"] != false && row["capabilities"]["audio"] != false;
        if let Some(tiers) = row["service_tiers"]
            .as_array()
            .or_else(|| row["serviceTiers"].as_array())
        {
            let tier = |id: &str| tiers.iter().any(|v| v == id || v["id"] == id);
            cap.fast &= tier("priority") || tier("fast");
            cap.ultrafast &= tier("ultrafast");
        }
    }
    Some(cap)
}

/// Apply only descriptors belonging to this provider and this upstream model.
/// Never grant capabilities from an unverified deployment name.
pub(crate) fn configured_rows(stored: &StoredProvider) -> impl Iterator<Item = (&str, &Value)> {
    let settings = &stored.provider.settings_config;
    let catalog = settings
        .get("modelCatalog")
        .or_else(|| settings.get("model_catalog"));
    [
        settings.get("models"),
        catalog.and_then(|c| c.get("models")),
    ]
    .into_iter()
    .flatten()
    .flat_map(|src| {
        src.as_array()
            .map(Vec::as_slice)
            .unwrap_or(std::slice::from_ref(src))
    })
    .filter(|row| crate::proxy::adapters::responses_catalog_row_applies(stored, row))
    .filter_map(|row| {
        let id = row
            .as_str()
            .or_else(|| {
                ["upstreamModel", "upstream_model", "id", "model", "name"]
                    .into_iter()
                    .filter_map(|k| row[k].as_str())
                    .find(|s| !s.trim().is_empty())
            })?
            .trim();
        (!id.is_empty()).then_some((id, row))
    })
}

pub(crate) fn fixed(provider: &crate::domain::providers::store::StoredProvider) -> bool {
    provider
        .resource
        .profile_id
        .as_ref()
        .is_some_and(|p| p.as_str() == crate::domain::providers::openai_account::PROFILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_fast_is_independent_of_ultrafast() {
        for id in ["gpt-6-luna", "gpt-6-sol", "gpt-6.1-terra", "gpt-6.3-astra"] {
            let cap = features(id).unwrap();
            assert!(cap.fast && !cap.ultrafast, "{id}");
        }
    }

    #[test]
    fn public_api_models_match_exact_ids_and_defaults_belong_to_the_menu() {
        // Check both the picker default and the least valid replacement for
        // a previously saved "none", including published snapshots.
        let mut count = 0;
        for (names, default, minimum, maximum) in [
            ("gpt-5.1 gpt-5.1-2025-11-13", "none", "none", "high"),
            ("gpt-5.2 gpt-5.2-2025-12-11 gpt-5.4 gpt-5.4-2026-03-05 gpt-5.4-mini gpt-5.4-mini-2026-03-17 gpt-5.4-nano gpt-5.4-nano-2026-03-17", "none", "none", "xhigh"),
            ("gpt-5.5 gpt-5.5-2026-04-23", "medium", "none", "xhigh"),
            ("gpt-5.6-luna gpt-5.6-sol gpt-5.6-terra gpt-6-sol gpt-6-luna gpt-6.1-terra", "medium", "none", "max"),
            ("gpt-5.2-pro gpt-5.2-pro-2025-12-11 gpt-5.4-pro gpt-5.4-pro-2026-03-05", "medium", "medium", "xhigh"),
            ("gpt-5.5-pro gpt-5.5-pro-2026-04-23", "high", "medium", "xhigh"),
            ("gpt-5.3-codex", "low", "low", "xhigh"),
            ("gpt-6.1-sol", "medium", "low", "max"),
            ("gpt-6-astra gpt-6.2-astra gpt-6.2-sol gpt-6.3-astra", "low", "low", "max"),
        ] {
            for id in names.split_ascii_whitespace() {
                let Some(Model::Reasoning { levels, default: selected }) = lookup(id) else {
                    panic!("missing public reasoning model {id}");
                };
                assert_eq!(selected, default, "{id}");
                assert!(levels.contains(&selected), "{id}");
                assert_eq!(levels.first(), Some(&minimum), "{id}");
                assert_eq!(levels.last(), Some(&maximum), "{id}");
                assert!(!levels.contains(&"ultra"), "{id}");
                count += 1;
            }
        }
        assert_eq!(count, 30);
        for id in [
            "gpt-4.1",
            "gpt-4.1-2025-04-14",
            "gpt-4.1-mini",
            "gpt-4.1-mini-2025-04-14",
            "gpt-4o",
            "gpt-4o-2024-08-06",
            "gpt-4o-2024-11-20",
            "gpt-4o-mini",
            "gpt-4o-mini-2024-07-18",
        ] {
            assert_eq!(lookup(id), Some(Model::NonReasoning));
        }
        for id in ["gpt-5-search-api", "gpt-5-search-api-2025-10-14"] {
            assert_eq!(lookup(id), Some(Model::ChatOnly));
        }
        for id in [
            "gpt-5.4-healthcare",
            "gpt-6.3-astra-2099-01-01",
            "custom/gpt-6.2-sol",
            "gpt-6.3-astra-preview",
            "gpt-5.5-pro-test",
        ] {
            assert_eq!(lookup(id), None);
        }
    }
}
