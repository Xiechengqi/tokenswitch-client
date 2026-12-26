use super::{KimiCatalogModel, Value};
use crate::proxy::kimi::K3_DEFAULT_EFFORT;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KimiCapabilities {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_tools: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supports_reasoning: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_modalities: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_reasoning_effort: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upstream_default_reasoning_effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_efforts: Option<Vec<String>>,
}

impl KimiCatalogModel {
    pub(crate) fn capabilities(&self) -> KimiCapabilities {
        KimiCapabilities::from_row(&self.id, &self.raw)
    }
}

impl KimiCapabilities {
    // Omitted declarations are unknown. A malformed explicit declaration
    // cannot be treated as absent and thereby bypass a negative capability.
    pub(super) fn valid_declarations(raw: &Value) -> bool {
        let known = |path: &str| raw.pointer(path).filter(|value| !value.is_null());
        [
            "/supports_tools",
            "/supports_tool_use",
            "/supports_reasoning",
            "/think_efforts/support",
            "/supports_image_in",
        ]
        .iter()
        .all(|path| known(path).is_none_or(Value::is_boolean))
            && [
                "/modalities/input",
                "/think_efforts/valid_efforts",
                "/reasoning/effort/valid",
            ]
            .iter()
            .all(|path| {
                known(path).is_none_or(|value| {
                    value.as_array().is_some_and(|items| {
                        items
                            .iter()
                            .all(|item| item.as_str().is_some_and(|s| !s.trim().is_empty()))
                    })
                })
            })
            && [
                "/context_length",
                "/limit/context",
                "/max_output_tokens",
                "/limit/output",
            ]
            .iter()
            .all(|path| known(path).is_none_or(|v| v.as_u64().is_some_and(|n| n > 0)))
    }

    pub(super) fn from_row(id: &str, raw: &Value) -> Self {
        let k3 = id == crate::domain::kimi_cli::KIMI_K3_MODEL;
        let flag = |paths: &[&str]| paths.iter().filter_map(|p| raw.pointer(p)?.as_bool()).min();
        let limit = |paths: &[&str]| {
            paths
                .iter()
                .filter_map(|p| raw.pointer(p)?.as_u64())
                .filter(|v| *v > 0)
                .min()
        };
        let supports_tools = flag(&["/supports_tools", "/supports_tool_use"]);
        let supports_reasoning = flag(&["/supports_reasoning", "/think_efforts/support"]);
        let image = raw["supports_image_in"].as_bool();
        let input = raw.pointer("/modalities/input").and_then(Value::as_array);
        let input_modalities = (input.is_some() || image.is_some()).then(|| {
            ["text", "image"]
                .into_iter()
                .filter(|kind| {
                    input.map_or(*kind == "text" || image == Some(true), |items| {
                        items.iter().any(|v| v == *kind)
                    })
                })
                .filter(|kind| *kind != "image" || image != Some(false))
                .map(str::to_owned)
                .collect()
        });
        let declared = ["/think_efforts/valid_efforts", "/reasoning/effort/valid"]
            .into_iter()
            .filter_map(|p| raw.pointer(p).and_then(Value::as_array))
            .collect::<Vec<_>>();
        let reasoning_efforts =
            (!declared.is_empty() || supports_reasoning == Some(false)).then(|| {
                ["minimal", "low", "medium", "high", "xhigh", "max"]
                    .into_iter()
                    .filter(|s| {
                        supports_reasoning != Some(false)
                            && (!k3 || matches!(*s, "low" | "high" | "max"))
                    })
                    .filter(|s| declared.iter().all(|items| items.iter().any(|v| v == *s)))
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            });
        let default_reasoning_effort = (k3
            && reasoning_efforts
                .as_ref()
                .is_none_or(|items| items.iter().any(|e| e == K3_DEFAULT_EFFORT)))
        .then_some(K3_DEFAULT_EFFORT);
        Self {
            supports_tools,
            supports_reasoning,
            input_modalities,
            context_window: limit(&["/context_length", "/limit/context"]),
            max_output_tokens: limit(&["/max_output_tokens", "/limit/output"]),
            default_reasoning_effort,
            upstream_default_reasoning_effort: raw
                .pointer("/think_efforts/default_effort")
                .or_else(|| raw.pointer("/reasoning/effort/default"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= 64 && !s.chars().any(char::is_control))
                .map(str::to_owned),
            reasoning_efforts,
        }
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        [&self.input_modalities, &self.reasoning_efforts]
            .into_iter()
            .flatten()
            .map(|v| {
                v.capacity() * std::mem::size_of::<String>()
                    + v.iter().map(String::capacity).sum::<usize>()
            })
            .sum::<usize>()
            + self
                .upstream_default_reasoning_effort
                .as_ref()
                .map_or(0, String::capacity)
    }
}

#[cfg(test)]
mod tests {
    use super::super::parse_kimi_models;
    use serde_json::json;

    #[test]
    fn kimi_checks_continuations_and_compares_normalized_duplicates_after_denials() {
        for mut value in [
            json!({"pagination":{"nextCursor":"p"}}),
            json!({"links":{"next":"p"}}),
        ] {
            value["data"] = json!(["k3"]);
            assert!(parse_kimi_models(&value)
                .unwrap_err()
                .contains("incomplete"));
        }
        for invalid in [
            json!({"id":"k3","supports_tool_use":"false"}),
            json!({"id":"k3","modalities":{"input":false}}),
            json!({"id":"k3","think_efforts":{"valid_efforts":[null]}}),
            json!({"id":"k3","limit":{"context":-1}}),
        ] {
            assert!(parse_kimi_models(&json!([invalid])).is_err());
        }
        let a = json!({"id":"k3","context_length":8192,"supports_tool_use":true});
        let b = json!({"id":"k3","limit":{"context":8192},"supports_tools":true});
        assert_eq!(parse_kimi_models(&json!([a, b])).unwrap().models.len(), 1);
        for diff in [
            json!({"context_length":2048}),
            json!({"supports_tools":false}),
            json!({"supports_image_in":false}),
            json!({"supports_reasoning":false}),
        ] {
            let mut other = a.clone();
            other
                .as_object_mut()
                .unwrap()
                .extend(diff.as_object().unwrap().clone());
            for pair in [json!([a, other]), json!([other, a])] {
                assert!(parse_kimi_models(&pair).is_err());
            }
            assert!(
                parse_kimi_models(&json!([a,other,{"id":"k3","enabled":false}]))
                    .unwrap()
                    .models
                    .is_empty()
            );
        }
        let row = &parse_kimi_models(&json!(["k3"])).unwrap().models[0];
        assert_eq!(row.capabilities().supports_tools, None);
        assert_eq!(row.capabilities().input_modalities, None);
    }
}
