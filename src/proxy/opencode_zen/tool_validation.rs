use super::{controls::parameter_error, tool_name, ZenWire};
use crate::proxy::{
    transforms::{response_input_items, response_tools_from_request, ResponsesToolContext},
    ProxyError,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

// Only inspect protocol discriminators. Function names, descriptions and
// schemas can contain the same words and belong to the caller.
pub(super) fn hosted_tool(kind: &str) -> Option<&'static str> {
    match kind {
        "web_search"
        | "web_search_preview"
        | "web_search_preview_2025_03_11"
        | "web_search_2025_08_26" => Some("web_search"),
        "web_fetch" => Some("web_fetch"),
        "image_generation" => Some("image_generation"),
        "file_search" => Some("file_search"),
        "code_interpreter" => Some("code_interpreter"),
        "code_execution" => Some("code_execution"),
        "computer" => Some("computer"),
        "computer_use_preview" => Some("computer_use_preview"),
        "mcp" => Some("mcp"),
        _ => None,
    }
}

pub(super) fn unsupported_type(parameter: &str, kind: &str) -> ProxyError {
    if let Some(name) = hosted_tool(kind) {
        return parameter_error(
            parameter,
            &format!("cannot provide hosted {name} on this protocol"),
        );
    }
    // Do not reflect arbitrary request strings in errors or audit logs.
    let reason = match kind {
        "tool_search" => "cannot map tool_search in this position on this protocol",
        "namespace" => "cannot map a tool namespace in this position on this protocol",
        "custom" => "cannot map a custom tool on this protocol",
        "local_shell" => "cannot map native local_shell on this protocol",
        "shell" => "cannot map native shell on this protocol",
        "apply_patch" => "cannot map native apply_patch on this protocol",
        _ => "does not support this tool type on this protocol",
    };
    parameter_error(parameter, reason)
}

// The shared bridge always returns execution=client. Require that contract
// both when exposing discovery and when replaying calls or loading results.
pub(super) fn require_client_search(item: &Value, parameter: &str) -> Result<(), ProxyError> {
    if item["execution"] != "client" {
        return Err(parameter_error(
            parameter,
            "requires explicit execution=\"client\" for tool_search and its history",
        ));
    }
    Ok(())
}

fn entries(tool: &Value) -> &[Value] {
    if tool["type"] == "namespace" {
        tool.get("tools")
            .or_else(|| tool.get("children"))
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
    } else {
        std::slice::from_ref(tool)
    }
}

fn active_entries(request: &Value) -> impl Iterator<Item = (Option<&str>, &Value)> {
    response_tools_from_request(request)
        .into_iter()
        .flat_map(|tool| {
            let namespace = if tool["type"] == "namespace" {
                tool_name(tool)
            } else {
                None
            };
            entries(tool).iter().map(move |entry| (namespace, entry))
        })
}

fn validate_definitions(request: &Value) -> Result<(), ProxyError> {
    let sources =
        std::iter::once(request).chain(response_input_items(request).iter().filter(|v| {
            matches!(
                v["type"].as_str(),
                Some("additional_tools" | "tool_search_output")
            )
        }));
    for source in sources {
        let mut local = BTreeSet::new();
        for (i, tool) in source["tools"].as_array().into_iter().flatten().enumerate() {
            let path = format!("tools[{i}]");
            let ns = tool["type"] == "namespace";
            let namespace = if ns { Some(name(tool, &path)?) } else { None };
            if ns && tool.get("tools").is_some() && tool.get("children").is_some() {
                return Err(parameter_error(
                    &path,
                    "has competing namespace declarations",
                ));
            }
            for entry in entries(tool) {
                let n = if entry["type"] == "tool_search" {
                    "tool_search"
                } else {
                    name(entry, &path)?
                };
                let holder = entry.get("function").unwrap_or(entry);
                if !holder.is_object()
                    || (entry.get("function").is_some()
                        && entry.get("name").is_some_and(|v| v != n))
                    || entry
                        .get("strict")
                        .zip(entry.pointer("/function/strict"))
                        .is_some_and(|(a, b)| a != b)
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
            }
        }
    }
    Ok(())
}

/// Resolve against the same active set as the bridge. A reset or an unfinished
/// search may leave valid declarations in history without making them callable.
pub(super) fn validate(request: &Value) -> Result<(), ProxyError> {
    validate_definitions(request)?;
    let mut names = BTreeMap::new();
    for (namespace, entry) in active_entries(request) {
        let n = if entry["type"] == "tool_search" {
            "tool_search"
        } else {
            name(entry, "tools")?
        };
        let custom = entry["type"] == "custom";
        if names
            .insert((namespace, n), custom)
            .is_some_and(|old| old != custom)
        {
            return Err(parameter_error("tools", "has conflicting tool kinds"));
        }
    }
    if let Some(choice) = request.get("tool_choice") {
        let kind = choice
            .as_str()
            .or_else(|| choice["type"].as_str())
            .unwrap_or("");
        if matches!(kind, "tool" | "function" | "custom") {
            let n = name(choice, "tool_choice")?;
            let outer = choice.get("namespace");
            let inner = choice.pointer("/function/namespace");
            let namespace = outer.or(inner);
            let ns = namespace.and_then(Value::as_str);
            if outer.zip(inner).is_some_and(|(a, b)| a != b)
                || namespace.is_some_and(|_| ns.is_none_or(str::is_empty))
                || names.get(&(ns, n)) != Some(&(kind == "custom"))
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

/// Restore explicit controls from the source before adding any transport tools.
/// Use the bridge's collision-safe names for inline and namespaced declarations.
pub(super) fn normalize(
    source: &Value,
    request: &mut Value,
    wire: ZenWire,
    context: &ResponsesToolContext,
) -> Result<(), ProxyError> {
    let mut strict = BTreeMap::new();
    for (namespace, entry) in active_entries(source) {
        if let Some(flag) = entry
            .get("strict")
            .or_else(|| entry.pointer("/function/strict"))
        {
            let mapped = context.chat_name_for_response_function(name(entry, "tools")?, namespace);
            if strict.insert(mapped, flag).is_some_and(|old| old != flag) {
                return Err(parameter_error(
                    "tools.strict",
                    "has conflicting strictness",
                ));
            }
        }
    }
    for tool in request
        .get_mut("tools")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(flag) = tool_name(tool).and_then(|n| strict.remove(n)) {
            let holder = if tool.get("function").is_some() {
                &mut tool["function"]
            } else {
                tool
            };
            holder["strict"] = flag.clone();
        }
    }
    if !strict.is_empty() {
        return Err(parameter_error(
            "tools.strict",
            "could not retain an explicit tool contract",
        ));
    }
    let Some(choice) = source.get("tool_choice") else {
        return Ok(());
    };
    let kind = choice
        .as_str()
        .or_else(|| choice["type"].as_str())
        .unwrap_or("");
    request["tool_choice"] = match kind {
        "auto" | "required" | "any" => {
            let auto = kind == "auto";
            if !auto && request["tools"].as_array().is_none_or(Vec::is_empty) {
                return Err(parameter_error(
                    "tool_choice",
                    "requires an active upstream tool",
                ));
            }
            match wire {
                ZenWire::Messages => json!({"type":if auto {"auto"}else{"any"}}),
                _ => json!(if auto { "auto" } else { "required" }),
            }
        }
        "function" | "tool" | "custom" => {
            let ns = choice["namespace"]
                .as_str()
                .or_else(|| choice["function"]["namespace"].as_str());
            let n = context.chat_name_for_response_function(name(choice, "tool_choice")?, ns);
            if !request["tools"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|t| tool_name(t) == Some(&n))
            {
                return Err(parameter_error(
                    "tool_choice",
                    "could not map the selected tool",
                ));
            }
            match wire {
                ZenWire::Messages => json!({"type":"tool","name":n}),
                ZenWire::Chat => json!({"type":"function","function":{"name":n}}),
                ZenWire::Responses => json!({"type":"function","name":n}),
            }
        }
        _ => return Err(parameter_error("tool_choice", "has no supported selector")),
    };
    Ok(())
}

#[test]
fn zen_only_completed_search_results_can_authorize_a_selected_tool() {
    let tool = json!({"type":"function","name":"lookup","parameters":{},"strict":true});
    let mut request = json!({
        "input":[{"type":"tool_search_output","status":"in_progress","tools":[tool]}],
        "tool_choice":{"type":"function","name":"lookup"}
    });
    assert_eq!(
        validate(&request).unwrap_err().error_param(),
        Some("tool_choice")
    );
    request["input"][0]["status"] = json!("completed");
    validate(&request).unwrap();
    let mut converted = json!({"tools":[{"type":"function","function":{"name":"lookup"}}]});
    normalize(&request, &mut converted, ZenWire::Chat, &Default::default()).unwrap();
    assert_eq!(converted["tools"][0]["function"]["strict"], true);

    request["tools"] = json!([tool]);
    request["tools"][0]["strict"] = json!(false);
    let err = normalize(&request, &mut converted, ZenWire::Chat, &Default::default()).unwrap_err();
    assert_eq!(err.error_param(), Some("tools.strict"));
}

#[test]
fn zen_selector_must_match_one_declared_tool_before_conversion() {
    let mut req = json!({"tools":[{"type":"function","function":{"name":"lookup","parameters":{}}}],
        "tool_choice":{"type":"function","function":{"name":"lookup"}}});
    validate(&req).unwrap();
    for wire in [ZenWire::Chat, ZenWire::Responses, ZenWire::Messages] {
        let mut copy = req.clone();
        normalize(&req, &mut copy, wire, &Default::default()).unwrap();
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
