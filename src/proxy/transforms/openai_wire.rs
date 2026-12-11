use super::{
    anthropic_function_to_responses, anthropic_tool_choice_name, anthropic_tool_choice_type,
    TransformError,
};
use serde_json::{json, Map, Value};

pub(super) fn map_messages_tools<'a>(
    input: &'a Value,
    output: &mut Map<String, Value>,
) -> Result<Option<&'a str>, TransformError> {
    let Some(value) = input.get("tools") else {
        return Ok(None);
    };
    let declarations = value
        .as_array()
        .ok_or_else(|| TransformError::new("tools must be an array"))?;
    let mut tools = Vec::with_capacity(declarations.len());
    let mut search_name = None;
    for (index, tool) in declarations.iter().enumerate() {
        let kind = tool.get("type").and_then(Value::as_str).unwrap_or_default();
        if !matches!(kind, "web_search_20250305" | "web_search_20260209") {
            if kind.starts_with("web_search_") {
                return Err(TransformError::new(format!(
                    "tools[{index}].type is an unsupported hosted search version"
                )));
            }
            tools.push(anthropic_function_to_responses(tool));
            continue;
        }
        let field_error = |field: &str| {
            TransformError::new(format!(
                "tools[{index}].{field} cannot be represented by Codex hosted web search"
            ))
        };
        let name = tool["name"]
            .as_str()
            .filter(|v| !v.trim().is_empty())
            .ok_or_else(|| field_error("name"))?;
        if search_name.replace(name).is_some()
            || declarations
                .iter()
                .filter(|d| d["name"].as_str() == Some(name))
                .count()
                != 1
        {
            return Err(TransformError::new(
                "Ambiguous hosted web search tool declaration",
            ));
        }
        for field in ["blocked_domains", "max_uses", "allowed_callers"] {
            if !tool[field].is_null() {
                return Err(field_error(field));
            }
        }
        let mut search = json!({"type":"web_search"});
        if let Some(domains) = tool.get("allowed_domains").filter(|v| !v.is_null()) {
            if !domains.as_array().is_some_and(|values| {
                !values.is_empty()
                    && values
                        .iter()
                        .all(|v| v.as_str().is_some_and(|s| !s.trim().is_empty()))
            }) {
                return Err(field_error("allowed_domains"));
            }
            search["filters"] = json!({"allowed_domains":domains});
        }
        if let Some(location) = tool.get("user_location").filter(|v| !v.is_null()) {
            if !location.is_object() {
                return Err(field_error("user_location"));
            }
            search["user_location"] = location.clone();
        }
        if let Some(access) = tool.get("external_web_access") {
            if !access.is_boolean() {
                return Err(field_error("external_web_access"));
            }
            search["external_web_access"] = access.clone();
        }
        tools.push(search);
    }
    output.insert("tools".into(), Value::Array(tools));
    if let Some(choice) = input.get("tool_choice") {
        if anthropic_tool_choice_type(choice) == Some("tool")
            && search_name.is_some()
            && anthropic_tool_choice_name(choice) == search_name
        {
            output.insert("tool_choice".into(), json!({"type":"web_search"}));
        }
    }
    if search_name.is_some() {
        output.insert("include".into(), json!(["web_search_call.action.sources"]));
    }
    Ok(search_name)
}

pub(super) fn chat_response_format(format: &Value) -> Result<Value, TransformError> {
    if format["type"] != "json_schema" {
        return Ok(format.clone());
    }
    let descriptor = format.get("json_schema").unwrap_or(format);
    structured_descriptor(descriptor, "response_format.json_schema", false)
}

pub(super) fn messages_response_format(format: &Value) -> Result<Value, TransformError> {
    match format["type"].as_str() {
        Some("json_schema") => structured_descriptor(format, "output_config.format", true),
        Some("json_object" | "text") => Ok(format.clone()),
        _ => Err(TransformError::new("unsupported output_config.format.type")),
    }
}

fn structured_descriptor(
    descriptor: &Value,
    path: &str,
    messages: bool,
) -> Result<Value, TransformError> {
    let schema = descriptor
        .get("schema")
        .filter(|v| v.is_object())
        .ok_or_else(|| TransformError::new(format!("{path}.schema must be an object")))?;
    let mut format = json!({"type":"json_schema","schema":schema});
    match descriptor.get("name") {
        Some(name) if name.as_str().is_some_and(|s| !s.trim().is_empty()) => {
            format["name"] = name.clone()
        }
        None if messages => format["name"] = json!("structured_output"),
        _ => {
            return Err(TransformError::new(format!(
                "{path}.name must be a non-empty string"
            )))
        }
    }
    if let Some(strict) = descriptor.get("strict").filter(|v| !v.is_null()) {
        if !strict.is_boolean() {
            return Err(TransformError::new(format!(
                "{path}.strict must be boolean"
            )));
        }
        format["strict"] = strict.clone();
    } else if messages {
        format["strict"] = json!(true);
    }
    if let Some(description) = descriptor.get("description").filter(|v| !v.is_null()) {
        if !description.is_string() {
            return Err(TransformError::new(format!(
                "{path}.description must be a string"
            )));
        }
        format["description"] = description.clone();
    }
    Ok(format)
}
