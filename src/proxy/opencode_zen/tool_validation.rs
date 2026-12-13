use super::{controls::parameter_error, tool_name, ZenWire};
use crate::proxy::ProxyError;
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub(super) fn validate(request: &Value) -> Result<(), ProxyError> {
    let mut names = BTreeSet::new();
    let sources = std::iter::once(request).chain(
        crate::proxy::transforms::response_input_items(request)
            .iter()
            .filter(|v| {
                matches!(
                    v["type"].as_str(),
                    Some("additional_tools" | "tool_search_output")
                )
            }),
    );
    for source in sources {
        let mut local = BTreeSet::new();
        for (i, tool) in source["tools"].as_array().into_iter().flatten().enumerate() {
            let path = format!("tools[{i}]");
            let ns = tool["type"] == "namespace";
            let namespace = if ns { Some(name(tool, &path)?) } else { None };
            let list = if ns {
                tool.get("tools")
                    .or_else(|| tool.get("children"))
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default()
            } else {
                std::slice::from_ref(tool)
            };
            for entry in list {
                let n = if entry["type"] == "tool_search" {
                    "tool_search"
                } else {
                    name(entry, &path)?
                };
                let holder = entry.get("function").unwrap_or(entry);
                if !holder.is_object()
                    || (entry.get("function").is_some()
                        && entry.get("name").is_some_and(|v| v != n))
                    || ["parameters", "input_schema"].iter().any(|k| {
                        holder
                            .get(k)
                            .is_some_and(|v| !v.is_object() && !v.is_null())
                    })
                {
                    return Err(parameter_error(
                        &path,
                        "requires an object tool definition and schema",
                    ));
                }
                if !local.insert((namespace, n)) {
                    return Err(parameter_error(&path, "has a duplicate tool name"));
                }
                names.insert((namespace, n));
            }
        }
    }
    if let Some(choice) = request.get("tool_choice") {
        let kind = choice
            .as_str()
            .or_else(|| choice["type"].as_str())
            .unwrap_or("");
        if matches!(kind, "tool" | "function" | "custom") {
            let n = name(choice, "tool_choice")?;
            let namespace = choice["namespace"]
                .as_str()
                .or_else(|| choice["function"]["namespace"].as_str());
            if !names.contains(&(namespace, n))
                || choice.get("function").is_some_and(|f| {
                    !f.is_object()
                        || f["name"] != n
                        || f.as_object()
                            .is_some_and(|map| map.keys().any(|k| k != "name" && k != "namespace"))
                        || choice.get("name").is_some_and(|v| v != n)
                })
            {
                return Err(parameter_error(
                    "tool_choice",
                    "requires one declared tool identity",
                ));
            }
        } else if matches!(kind, "required" | "any") && names.is_empty() {
            return Err(parameter_error(
                "tool_choice",
                "requires at least one declared tool",
            ));
        } else if choice.get("function").is_some()
            || choice.get("name").is_some()
            || choice.get("namespace").is_some()
        {
            return Err(parameter_error(
                "tool_choice",
                "has a name without a tool selector",
            ));
        }
    }
    Ok(())
}

fn name<'a>(tool: &'a Value, path: &str) -> Result<&'a str, ProxyError> {
    tool_name(tool)
        .filter(|s| {
            !s.is_empty() && s.len() <= 256 && s.trim() == *s && !s.chars().any(char::is_control)
        })
        .ok_or_else(|| parameter_error(path, "requires a valid tool name"))
}

/// Rebuild the selector on the target wire after namespace and custom-tool mapping.
pub(super) fn normalize(request: &mut Value, wire: ZenWire) -> Result<(), ProxyError> {
    let Some(choice) = request.get_mut("tool_choice") else {
        return Ok(());
    };
    let kind = choice
        .as_str()
        .or_else(|| choice["type"].as_str())
        .unwrap_or("");
    match kind {
        "auto" | "required" | "any" => {
            let auto = kind == "auto";
            *choice = match wire {
                ZenWire::Messages => json!({"type":if auto {"auto"}else{"any"}}),
                _ => json!(if auto { "auto" } else { "required" }),
            }
        }
        "function" | "tool" | "custom" => {
            let n = name(choice, "tool_choice")?;
            *choice = match wire {
                ZenWire::Messages => json!({"type":"tool","name":n}),
                ZenWire::Chat => json!({"type":"function","function":{"name":n}}),
                ZenWire::Responses if choice.get("namespace").is_some() || kind == "custom" => {
                    return Ok(())
                }
                ZenWire::Responses => json!({"type":"function","name":n}),
            };
        }
        _ => return Err(parameter_error("tool_choice", "has no supported selector")),
    }
    Ok(())
}

#[test]
fn zen_selector_must_match_one_declared_tool_before_conversion() {
    let mut req = json!({"tools":[{"type":"function","function":{"name":"lookup","parameters":{}}}],
        "tool_choice":{"type":"function","function":{"name":"lookup"}}});
    validate(&req).unwrap();
    for wire in [ZenWire::Chat, ZenWire::Responses, ZenWire::Messages] {
        let mut copy = req.clone();
        normalize(&mut copy, wire).unwrap();
        assert_eq!(super::tool_name(&copy["tool_choice"]), Some("lookup"));
    }
    for invalid in [
        json!({"type":"function","name":"missing"}),
        json!({"type":"auto","name":"lookup"}),
        json!({"type":"function","function":{"name":"lookup","other":true}}),
    ] {
        req["tool_choice"] = invalid;
        assert!(validate(&req).is_err());
    }
    req["tool_choice"] = json!("auto");
    let duplicate = req["tools"][0].clone();
    req["tools"].as_array_mut().unwrap().push(duplicate);
    assert!(validate(&req).is_err());
}
