//! Admission uses the caller's exact model ID, before any provider-specific mapping.
use serde::{de::Error as _, Deserialize, Deserializer, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FilterMode {
    Allowlist,
    Denylist,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "WireFilter")]
pub struct RequestModelFilter {
    pub mode: FilterMode,
    pub models: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireFilter {
    mode: FilterMode,
    models: Vec<String>,
}

impl TryFrom<WireFilter> for RequestModelFilter {
    type Error = &'static str;
    fn try_from(wire: WireFilter) -> Result<Self, Self::Error> {
        let mut models = Vec::with_capacity(wire.models.len().min(100));
        for raw in wire.models {
            let id = raw.trim();
            if id.is_empty()
                || id.len() > 256
                || id.contains('*')
                || id.chars().any(char::is_control)
            {
                return Err("expected an exact request model ID of 1 to 256 bytes");
            }
            models.push(id.to_owned());
        }
        models.sort();
        models.dedup();
        if models.len() > 100 {
            return Err("at most 100 request models are allowed");
        }
        if wire.mode == FilterMode::Allowlist && models.is_empty() {
            return Err("a model allowlist requires at least one ID");
        }
        Ok(Self {
            mode: wire.mode,
            models,
        })
    }
}

pub fn optional_filter<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<RequestModelFilter>, D::Error> {
    let filter = Option::<WireFilter>::deserialize(d)?
        .map(RequestModelFilter::try_from)
        .transpose()
        .map_err(D::Error::custom)?;
    Ok(filter.filter(|f| !f.models.is_empty()))
}

impl RequestModelFilter {
    pub fn allows(&self, model: &str) -> bool {
        let listed = self
            .models
            .binary_search_by(|id| id.as_str().cmp(model.trim()))
            .is_ok();
        listed == (self.mode == FilterMode::Allowlist)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    #[test]
    fn request_model_filter_wire_contract() {
        let cases: Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/request-model-filter-v1.json"
        )))
        .unwrap();
        for case in cases.as_array().unwrap() {
            let filter = serde_json::from_value::<RequestModelFilter>(case["filter"].clone());
            if case["invalid"] == true {
                assert!(filter.is_err());
                continue;
            }
            let filter = filter.unwrap();
            for (id, allowed) in case["decisions"].as_object().unwrap() {
                assert_eq!(filter.allows(id), allowed.as_bool().unwrap(), "{id}");
            }
        }
    }
}
