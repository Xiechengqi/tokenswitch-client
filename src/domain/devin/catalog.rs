use std::collections::BTreeMap;

use prost::Message;

pub(crate) const LIVE_SOURCE: &str = "devin_cli_model_configs";
pub(crate) const STATIC_SOURCE: &str = "devin_embedded_model_catalog";
pub(crate) const DEFAULT_OUTPUT_LIMIT: u64 = 64_000;
const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

#[derive(Message)]
struct CatalogResponse {
    #[prost(message, repeated, tag = "1")]
    models: Vec<ModelConfig>,
}

#[derive(Message)]
struct ModelConfig {
    #[prost(string, tag = "1")]
    label: String,
    #[prost(bool, tag = "5")]
    multimodal: bool,
    #[prost(uint64, tag = "18")]
    context_window: u64,
    #[prost(string, tag = "22")]
    uid: String,
}

#[derive(Debug, Clone)]
pub(crate) struct DevinCatalog {
    models: BTreeMap<String, DevinModel>,
    pub source: &'static str,
    pub observed_at_ms: Option<i64>,
}

#[derive(Debug, Clone)]
pub(crate) struct DevinModel {
    pub id: String,
    pub label: String,
    pub images: bool,
    pub context_window: Option<u64>,
    default_uid: String,
    variants: BTreeMap<&'static str, String>,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum DevinModelError {
    #[error("invalid Devin model catalog")]
    InvalidCatalog,
    #[error("the selected model is unavailable in the Devin catalog")]
    Unavailable,
    #[error("the selected Devin model does not advertise the requested reasoning effort")]
    UnsupportedEffort,
}

impl DevinCatalog {
    pub fn from_wire(bytes: &[u8], observed_at_ms: i64) -> Result<Self, DevinModelError> {
        let raw = CatalogResponse::decode(bytes).map_err(|_| DevinModelError::InvalidCatalog)?;
        Self::build(raw.models, LIVE_SOURCE, Some(observed_at_ms))
    }

    pub fn fallback() -> Self {
        // Stable model observed as the CLI executor's fallback, with a fixed upstream UID.
        Self::build(
            vec![ModelConfig {
                uid: "swe-2-high".into(),
                label: "SWE-2".into(),
                multimodal: false,
                context_window: 262_000,
            }],
            STATIC_SOURCE,
            None,
        )
        .expect("valid embedded Devin catalog")
    }

    fn build(
        mut configs: Vec<ModelConfig>,
        source: &'static str,
        observed_at_ms: Option<i64>,
    ) -> Result<Self, DevinModelError> {
        if configs.len() > 512 {
            return Err(DevinModelError::InvalidCatalog);
        }
        configs.sort_unstable_by(|left, right| left.uid.cmp(&right.uid));
        let mut models = BTreeMap::<String, DevinModel>::new();
        for config in configs {
            if config.uid.is_empty()
                || config.uid.len() > 128
                || !config
                    .uid
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
                || config.label.len() > 256
            {
                return Err(DevinModelError::InvalidCatalog);
            }
            let (base, effort) = split_uid(&config.uid);
            let id = format!("devin/{base}");
            let model = models.entry(id.clone()).or_insert_with(|| DevinModel {
                id,
                label: config.label.clone(),
                // A group exposes the capabilities common to all of its variants.
                images: config.multimodal,
                context_window: (config.context_window > 0).then_some(config.context_window),
                default_uid: String::new(),
                variants: BTreeMap::new(),
            });
            model.images &= config.multimodal;
            let window = (config.context_window > 0).then_some(config.context_window);
            model.context_window = model
                .context_window
                .zip(window)
                .map(|(left, right)| left.min(right));
            if let Some(effort) = effort {
                if model.variants.insert(effort, config.uid).is_some() {
                    return Err(DevinModelError::InvalidCatalog);
                }
            } else if model.default_uid.is_empty() {
                model.default_uid = config.uid;
                model.label = config.label;
            } else {
                return Err(DevinModelError::InvalidCatalog);
            }
        }
        for model in models.values_mut() {
            if model.default_uid.is_empty() {
                model.default_uid = ["high", "medium", "low", "none", "minimal", "xhigh", "max"]
                    .into_iter()
                    .find_map(|effort| model.variants.get(effort))
                    .expect("Devin model group has a variant")
                    .clone();
            }
            if model.label.is_empty() || model.label.chars().any(char::is_control) {
                model.label = model.id.clone();
            }
        }
        Ok(Self {
            models,
            source,
            observed_at_ms,
        })
    }

    pub fn models(&self) -> impl Iterator<Item = &DevinModel> {
        self.models.values()
    }

    pub fn resolve(
        &self,
        name: &str,
    ) -> Result<(&DevinModel, Option<&'static str>), DevinModelError> {
        let name = name.trim();
        if name == "auto" {
            return self
                .models
                .get("devin/swe-2")
                .or_else(|| self.models.values().next())
                .map(|model| (model, None))
                .ok_or(DevinModelError::Unavailable);
        }
        let bare = name.strip_prefix("devin/").unwrap_or(name);
        if let Some(model) = self
            .models
            .get(&format!("devin/{}", bare.to_ascii_lowercase()))
        {
            return Ok((model, None));
        }
        // An explicitly configured exact UID selects its matching variant.
        self.models
            .values()
            .find_map(|model| {
                model
                    .variants
                    .iter()
                    .find(|(_, uid)| uid.eq_ignore_ascii_case(bare))
                    .map(|(effort, _)| (model, Some(*effort)))
            })
            .ok_or(DevinModelError::Unavailable)
    }
}

impl DevinModel {
    pub fn exact_uids(&self) -> impl Iterator<Item = (&str, Option<&'static str>)> {
        let separate_default = !self.variants.values().any(|uid| uid == &self.default_uid);
        separate_default
            .then_some((self.default_uid.as_str(), None))
            .into_iter()
            .chain(EFFORTS.into_iter().filter_map(|effort| {
                self.variants
                    .get(effort)
                    .map(|uid| (uid.as_str(), Some(effort)))
            }))
    }

    pub fn reasoning_efforts(&self) -> Vec<String> {
        EFFORTS
            .iter()
            .filter(|effort| self.variants.contains_key(**effort))
            .map(|effort| (*effort).into())
            .collect()
    }

    pub fn uid(&self, effort: Option<&str>) -> Result<&str, DevinModelError> {
        match effort {
            Some(effort) if !matches!(effort, "auto" | "adaptive") => self
                .variants
                .get(effort)
                .map(String::as_str)
                .ok_or(DevinModelError::UnsupportedEffort),
            _ => Ok(&self.default_uid),
        }
    }
}

fn split_uid(uid: &str) -> (String, Option<&'static str>) {
    let lower = uid.to_ascii_lowercase();
    for lane in ["-fast", "-priority", "-lightning", "-1m", ""] {
        let Some(model) = lower.strip_suffix(lane) else {
            continue;
        };
        let Some((base, suffix)) = model.rsplit_once(['-', '_']) else {
            continue;
        };
        if !base.is_empty() {
            if let Some(effort) = EFFORTS.into_iter().find(|effort| *effort == suffix) {
                return (format!("{base}{lane}"), Some(effort));
            }
        }
    }
    (lower, None)
}
