use std::collections::BTreeMap;

use prost::Message;

pub(crate) const LIVE_SOURCE: &str = "devin_cli_model_configs";
pub(crate) const STALE_SOURCE: &str = "devin_cached_model_configs";
pub(crate) const STATIC_SOURCE: &str = "devin_embedded_model_catalog";
pub(crate) const DEFAULT_OUTPUT_LIMIT: u64 = 64_000;
const EFFORTS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
const SPECIAL_LANES: [&str; 4] = ["-fast", "-priority", "-lightning", "-1m"];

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
        // Only the known bootstrap, fixed-policy and connectivity-test UIDs. This
        // is never evidence of entitlements or multimodal support.
        Self::build(
            [
                ("swe-2-high", "SWE-2"),
                ("swe-2-1-low", "SWE-2.1"),
                ("swe-2-1-max", "SWE-2.1"),
            ]
            .into_iter()
            .map(|(uid, label)| ModelConfig {
                uid: uid.into(),
                label: label.into(),
                multimodal: false,
                context_window: 262_000,
            })
            .collect(),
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

    pub fn stale(&self) -> bool {
        self.source != LIVE_SOURCE
    }

    pub fn models(&self) -> impl Iterator<Item = &DevinModel> {
        self.models.values()
    }

    pub fn resolve(
        &self,
        name: &str,
    ) -> Result<(&DevinModel, Option<&'static str>), DevinModelError> {
        let (name, suffix) = selector(name);
        let (model, explicit) = self.resolve_base(name)?;
        if explicit.is_some() {
            return Ok((model, explicit));
        }
        let Some(suffix) = suffix else {
            return Ok((model, None));
        };
        let uid = model.uid(Some(suffix))?;
        Ok((model, model.effort_for_uid(uid)))
    }

    fn resolve_base(
        &self,
        name: &str,
    ) -> Result<(&DevinModel, Option<&'static str>), DevinModelError> {
        if name == "auto" {
            return self
                .models
                .get("devin/swe-2")
                .or_else(|| {
                    // Catalog order carries no default or pricing information.
                    let mut ordinary = self
                        .models
                        .values()
                        .filter(|model| !SPECIAL_LANES.iter().any(|lane| model.id.ends_with(lane)));
                    let only = ordinary.next()?;
                    ordinary.next().is_none().then_some(only)
                })
                .map(|model| (model, None))
                .ok_or(DevinModelError::Unavailable);
        }
        let bare = name.strip_prefix("devin/").unwrap_or(name);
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
            .or_else(|| {
                self.models
                    .get(&format!("devin/{}", bare.to_ascii_lowercase()))
                    .map(|model| (model, None))
            })
            .ok_or(DevinModelError::Unavailable)
    }
}

/// Selector decorations are distinct from a concrete catalog UID. Never
/// manufacture a new UID by appending a requested effort.
pub(crate) fn selector(name: &str) -> (&str, Option<&'static str>) {
    let name = name.trim();
    let pair = name
        .strip_suffix(')')
        .and_then(|s| s.rsplit_once('('))
        .or_else(|| name.rsplit_once(':'));
    if let Some((base, effort)) = pair {
        if let Some(effort) = canonical_effort(effort) {
            return (base.trim(), Some(effort));
        }
    }
    (name, None)
}

pub(crate) fn canonical_effort(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "off" | "disabled" => Some("none"),
        "auto" | "adaptive" => Some("auto"),
        "extra_high" | "extra-high" => Some("xhigh"),
        name => EFFORTS.into_iter().find(|v| *v == name),
    }
}

impl DevinModel {
    fn effort_for_uid(&self, uid: &str) -> Option<&'static str> {
        self.variants
            .iter()
            .find_map(|(&effort, id)| (id == uid).then_some(effort))
    }

    pub fn default_source(&self) -> &'static str {
        if self.default_effort().is_some() {
            "variant_preference"
        } else {
            "base_uid"
        }
    }

    pub fn selection_by_effort(&self) -> BTreeMap<&'static str, &str> {
        EFFORTS
            .into_iter()
            .filter_map(|e| Some((e, self.uid(Some(e)).ok()?)))
            .collect()
    }

    pub fn default_effort(&self) -> Option<&'static str> {
        self.effort_for_uid(&self.default_uid)
    }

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
        let Some(effort) = effort else {
            return Ok(&self.default_uid);
        };
        let effort = canonical_effort(effort).ok_or(DevinModelError::UnsupportedEffort)?;
        if effort == "auto" || self.variants.is_empty() {
            return Ok(&self.default_uid);
        }
        let target = EFFORTS
            .iter()
            .position(|&v| v == effort)
            .ok_or(DevinModelError::UnsupportedEffort)?;
        // Ascending order breaks ties toward the lower effort. Only select
        // variants that this exact lane advertised.
        EFFORTS
            .iter()
            .enumerate()
            .filter_map(|(i, value)| Some((i.abs_diff(target), self.variants.get(value)?)))
            .min_by_key(|(distance, _)| *distance)
            .map(|(_, id)| id.as_str())
            .ok_or(DevinModelError::UnsupportedEffort)
    }
}

pub(crate) fn uid_effort(uid: &str) -> Option<&'static str> {
    split_uid(uid).1
}

fn split_uid(uid: &str) -> (String, Option<&'static str>) {
    let lower = uid.to_ascii_lowercase();
    for lane in SPECIAL_LANES.into_iter().chain([""]) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devin_auto_requires_a_known_default_or_one_unambiguous_ordinary_group() {
        let build = |names: &[&str]| {
            DevinCatalog::build(
                names
                    .iter()
                    .map(|uid| ModelConfig {
                        uid: (*uid).into(),
                        ..Default::default()
                    })
                    .collect(),
                LIVE_SOURCE,
                Some(1),
            )
            .unwrap()
        };
        for lane in SPECIAL_LANES {
            let special = format!("a-high{lane}");
            for names in [[special.as_str(), "b-low"], ["b-low", special.as_str()]] {
                let catalog = build(&names);
                let (model, effort) = catalog.resolve("auto").unwrap();
                assert_eq!(model.uid(effort).unwrap(), "b-low");
                let (model, effort) = catalog.resolve(&special).unwrap();
                assert_eq!(model.uid(effort).unwrap(), special);
            }
            assert!(build(&[&special]).resolve("auto").is_err());
        }
        assert!(build(&["a-high", "b-low"]).resolve("auto").is_err());
        let catalog = build(&["swe-2-high", "b-low", "swe-2-none"]);
        let (model, effort) = catalog.resolve("auto(off)").unwrap();
        assert_eq!(model.uid(effort).unwrap(), "swe-2-none");
        let catalog = build(&["a-high", "a-high-low"]);
        let (model, effort) = catalog.resolve("a-high").unwrap();
        assert_eq!(model.uid(effort).unwrap(), "a-high");
    }

    #[test]
    fn devin_group_defaults_are_independent_of_explicit_uids_and_fast_lanes() {
        let catalog = DevinCatalog::build(
            [
                "gpt-5-low",
                "gpt-5-high",
                "gpt-5-none",
                "gpt-5-low-fast",
                "base",
                "base-high",
            ]
            .into_iter()
            .map(|uid| ModelConfig {
                uid: uid.into(),
                ..Default::default()
            })
            .collect(),
            LIVE_SOURCE,
            Some(1),
        )
        .unwrap();
        for (name, expected) in [
            ("gpt-5", "gpt-5-high"),
            ("gpt-5(off)", "gpt-5-none"),
            ("gpt-5-low:max", "gpt-5-low"),
            ("gpt-5:medium", "gpt-5-low"),
            ("gpt-5-fast:high", "gpt-5-low-fast"),
            ("base", "base"),
        ] {
            let (model, explicit) = catalog.resolve(name).unwrap();
            assert_eq!(model.uid(explicit).unwrap(), expected);
            assert_eq!(
                model.default_source(),
                if name == "base" {
                    "base_uid"
                } else {
                    "variant_preference"
                }
            );
        }
        assert!(catalog.resolve("gpt-5-priority").is_err());
    }

    #[test]
    fn devin_selector_never_invents_a_variant_or_changes_a_lane() {
        let catalog = DevinCatalog::build(
            ["a-low", "a-high", "a-low-fast", "a-max-fast", "b"]
                .into_iter()
                .map(|uid| ModelConfig {
                    uid: uid.into(),
                    ..Default::default()
                })
                .collect(),
            LIVE_SOURCE,
            Some(1),
        )
        .unwrap();
        for (selector, expected) in [
            ("devin/a", "a-high"),
            ("a:medium", "a-low"),
            ("a(MAX)", "a-high"),
            ("a-low:high", "a-low"),
            ("a-fast:xhigh", "a-max-fast"),
            ("a-fast(off)", "a-low-fast"),
            ("b:low", "b"),
        ] {
            let (model, effort) = catalog.resolve(selector).unwrap();
            assert_eq!(model.uid(effort).unwrap(), expected, "{selector}");
        }
        assert!(catalog.resolve("a:unrecognized").is_err());
        assert!(catalog.resolve("a-high-fast").is_err());
    }
}
