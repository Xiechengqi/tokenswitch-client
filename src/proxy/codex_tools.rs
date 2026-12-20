//! Resolve only protocol-owned selectors. Arguments, schemas and tool results
//! may contain arbitrary user JSON and must never be treated as declarations.
use super::ProxyError;
use crate::domain::usage::value_pricing::codex_tools::{search_variant, OUTBOUND_WEB_SEARCH};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Declarations {
    names: BTreeMap<(String, String), BTreeSet<String>>,
    search: bool,
}

fn kind(tool: &Value) -> &str {
    tool["type"].as_str().unwrap_or_default()
}

fn identity(tool: &Value) -> Option<(String, String)> {
    let kind = match kind(tool) {
        "function" | "function_call" => "function",
        "custom" | "custom_tool_call" => "custom",
        _ => return None,
    };
    let name = tool["name"]
        .as_str()
        .or_else(|| tool.pointer("/function/name")?.as_str())?
        .trim();
    (!name.is_empty()).then(|| (kind.to_string(), name.to_string()))
}

fn normalize_search(tool: &mut Value) -> Result<(), ProxyError> {
    let unsupported = || ProxyError::bad_request("unsupported web_search restriction or option");
    for (key, value) in tool.as_object().ok_or_else(unsupported)? {
        let valid = match key.as_str() {
            "type" => true,
            "external_web_access" | "indexed_web_access" => value.is_boolean(),
            "filters" => value.as_object().is_some_and(|filters| {
                filters.iter().all(|(field, domains)| {
                    field == "allowed_domains"
                        && domains.as_array().is_some_and(|a| {
                            !a.is_empty()
                                && a.iter()
                                    .all(|d| d.as_str().is_some_and(|s| !s.trim().is_empty()))
                        })
                })
            }),
            "user_location" => value.is_object(),
            "search_context_size" => matches!(value.as_str(), Some("low" | "medium" | "high")),
            "search_content_types" => value.as_array().is_some_and(|a| {
                !a.is_empty()
                    && a.iter()
                        .all(|v| matches!(v.as_str(), Some("image" | "text")))
            }),
            _ => false,
        };
        if !valid {
            return Err(unsupported());
        }
    }
    tool["type"] = Value::String(OUTBOUND_WEB_SEARCH.into());
    Ok(())
}

impl Declarations {
    fn collect(&mut self, group: &mut Value) -> Result<(), ProxyError> {
        for tool in group
            .get_mut("tools")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if search_variant(kind(tool)) {
                if self.search {
                    return Err(ProxyError::bad_request("declare web_search only once"));
                }
                normalize_search(tool)?;
                self.search = true;
            } else if kind(tool).starts_with("web_search_") {
                return Err(ProxyError::bad_request("unsupported web_search version"));
            } else if let Some(key) = identity(tool) {
                self.names.entry(key).or_default().insert(String::new());
            } else if kind(tool) == "namespace" {
                let Some(ns) = tool["name"].as_str().filter(|s| !s.trim().is_empty()) else {
                    continue;
                };
                for child in tool["tools"].as_array().into_iter().flatten() {
                    if search_variant(kind(child)) {
                        return Err(ProxyError::bad_request(
                            "declare web_search outside namespaces",
                        ));
                    }
                    if let Some(key) = identity(child) {
                        self.names.entry(key).or_default().insert(ns.to_string());
                    }
                }
            }
        }
        Ok(())
    }

    fn qualify(&self, item: &mut Value) -> Result<(), ProxyError> {
        if item["namespace"]
            .as_str()
            .is_some_and(|ns| !ns.trim().is_empty())
        {
            return Ok(());
        }
        let Some(names) = identity(item).and_then(|key| self.names.get(&key)) else {
            return Ok(());
        };
        if names.contains("") {
            return Ok(());
        }
        if names.len() != 1 {
            return Err(ProxyError::bad_request(
                "ambiguous tool name, specify namespace",
            ));
        }
        item["namespace"] = Value::String(names.first().unwrap().clone());
        Ok(())
    }

    fn selector(&self, choice: &mut Value) -> Result<(), ProxyError> {
        if kind(choice) == "allowed_tools" {
            if let Some(choices) = choice.get_mut("tools").and_then(Value::as_array_mut) {
                for target in choices {
                    self.selector(target)?;
                }
            }
        } else if search_variant(kind(choice)) {
            if !self.search {
                return Err(ProxyError::bad_request(
                    "web_search tool_choice requires an explicit tool declaration",
                ));
            }
            normalize_search(choice)?;
        } else if kind(choice).starts_with("web_search_") {
            return Err(ProxyError::bad_request("unsupported web_search selector"));
        } else {
            self.qualify(choice)?;
        }
        Ok(())
    }
}

// Only references to a preceding declaration in this exact request are
// portable. Never pass an upstream history handle through store=false.
fn local_references(items: &mut [Value], http: bool) -> Result<(), ProxyError> {
    let invalid = || ProxyError::bad_request("Invalid or unbound additional_tools reference");
    let mut ids = BTreeMap::new();
    for item in items {
        let Some(raw) = item["id"].as_str().filter(|v| v.starts_with("at_")) else {
            continue;
        };
        if !matches!(kind(item), "additional_tools" | "item_reference") {
            continue;
        }
        let suffix = &raw[3..];
        if !matches!(suffix.len(), 32 | 36) {
            return Err(invalid());
        }
        let id = uuid::Uuid::parse_str(suffix).map_err(|_| invalid())?;
        let compact = format!("at_{}", id.simple());
        if kind(item) == "additional_tools" {
            if item["tools"].as_array().is_none_or(Vec::is_empty)
                || ids.insert(id, raw.to_string()).is_some()
            {
                return Err(invalid());
            }
        } else if item.as_object().is_none_or(|o| o.len() != 2)
            || ids.get(&id).map(String::as_str) != Some(raw)
        {
            return Err(invalid());
        }
        if http {
            item["id"] = Value::String(compact);
        }
    }
    Ok(())
}

pub(super) fn normalize(body: &mut Value) -> Result<(), ProxyError> {
    normalize_transport(body, true)
}

pub(super) fn normalize_transport(body: &mut Value, http: bool) -> Result<(), ProxyError> {
    let mut declarations = Declarations::default();
    declarations.collect(body)?;
    if let Some(items) = body.get_mut("input").and_then(Value::as_array_mut) {
        local_references(items, http)?;
        for item in items
            .iter_mut()
            .filter(|item| kind(item) == "additional_tools")
        {
            declarations.collect(item)?;
        }
        for item in items
            .iter_mut()
            .filter(|item| matches!(kind(item), "function_call" | "custom_tool_call"))
        {
            declarations.qualify(item)?;
        }
    }
    if let Some(choice) = body.get_mut("tool_choice") {
        declarations.selector(choice)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn codex_search_normalization_preserves_restrictions_and_price_identity() {
        use crate::domain::usage::value_pricing::codex_tools::inspect;
        let mut body = json!({"tools":[{"type":"function","name":"web_search"}],
            "input":[{"type":"additional_tools","tools":[{"type":"web_search_preview_2025_03_11","external_web_access":false,"filters":{"allowed_domains":["example.org"]}}]}],
            "tool_choice":{"type":"allowed_tools","tools":[{"type":"web_search_2025_08_26"}]},"max_tool_calls":2});
        normalize(&mut body).unwrap();
        let t = &body["input"][0]["tools"][0];
        assert_eq!(t["type"], "web_search");
        assert_eq!(t["external_web_access"], false);
        assert_eq!(t["filters"]["allowed_domains"][0], "example.org");
        assert_eq!(body["tool_choice"]["tools"][0]["type"], "web_search");
        assert_eq!(body["tools"][0]["type"], "function");
        let plan = inspect(
            &body,
            crate::domain::usage::store::InferenceOperation::Unknown,
        )
        .unwrap();
        assert!(plan.quantities.keys().any(|k| k.ends_with("/web_search")));
        for mut bad in [
            json!({"tools":[{"type":"web_search_preview","blocked_domains":["x"]}]}),
            json!({"tools":[{"type":"web_search","external_web_access":"false"}]}),
            json!({"input":[{"type":"web_search_call"}],"tool_choice":{"type":"web_search"}}),
        ] {
            assert!(normalize(&mut bad).is_err());
        }
        let mut history = json!({"input":[{"type":"web_search_call"}]});
        normalize(&mut history).unwrap();
        assert!(history.get("tools").is_none());
    }
    #[test]
    fn codex_local_tool_references_bind_only_preceding_declarations() {
        let id = "at_01234567-89ab-cdef-0123-456789abcdef";
        let declaration = json!({"type":"additional_tools","id":id,"tools":[{"type":"function","name":"lookup"}]});
        let r = json!({"type":"item_reference","id":id});
        let original = json!({"input":[declaration,r,{"type":"function_call_output","call_id":id,"output":r}]});
        for http in [true, false] {
            let mut data = original.clone();
            normalize_transport(&mut data, http).unwrap();
            assert_eq!(
                data["input"][0]["id"],
                if http { id.replace('-', "") } else { id.into() }
            );
            assert_eq!(data["input"][0]["id"], data["input"][1]["id"]);
            assert_eq!(data["input"][2], original["input"][2]);
        }
        for items in [
            json!([r]),
            json!([r, declaration]),
            json!([declaration, declaration]),
            json!([declaration,{"type":"item_reference","id":id,"tools":[]}]),
        ] {
            assert!(normalize(&mut json!({"input":items})).is_err());
        }
    }

    #[test]
    fn codex_namespace_requires_unique_declarations() {
        let mut body = json!({"tools":[{"type":"namespace","name":"one","tools":[{"type":"function","name":"read"},{"type":"custom","name":"write"}]}],
            "input":[{"type":"function_call","name":"read","arguments":"{}"},{"type":"custom_tool_call","name":"write"}],
            "tool_choice":{"type":"function","name":"read"}});
        let mut ambiguous = body.clone();
        normalize(&mut body).unwrap();
        for item in [&body["input"][0], &body["input"][1], &body["tool_choice"]] {
            assert_eq!(item["namespace"], "one");
        }
        ambiguous["tools"].as_array_mut().unwrap().push(
            json!({"type":"namespace","name":"two","tools":[{"type":"function","name":"read"}]}),
        );
        assert!(normalize(&mut ambiguous).is_err());
        ambiguous["tools"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"function","name":"read"}));
        normalize(&mut ambiguous).unwrap();
        assert!(ambiguous["input"][0].get("namespace").is_none());
    }
}
