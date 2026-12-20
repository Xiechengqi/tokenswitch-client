//! Meta's tool reader accepts inline schemas. Expand local pointers only
//! in schema positions. Examples and defaults can contain arbitrary JSON.
use super::{ProxyError, Value};
use crate::infra::resident_memory::serialized_json_bytes;

const PER_TOOL: usize = 256 * 1024;
const PER_REQUEST: usize = 1024 * 1024;
fn invalid() -> ProxyError {
    ProxyError::bad_request("Invalid or excessive Muse tool schema")
}

#[derive(Default)]
struct References {
    scoped: bool,
    local: bool,
}

impl References {
    fn inspect(&mut self, node: &Value, root: bool) -> Result<(), ProxyError> {
        let Some(map) = node.as_object() else {
            return Ok(());
        };
        for (key, value) in map {
            match key.as_str() {
                "$ref" | "$dynamicRef" | "$recursiveRef" => {
                    if !value.as_str().is_some_and(|v| v.starts_with('#')) {
                        return Err(invalid());
                    }
                    self.local = true;
                    self.scoped |= key != "$ref";
                }
                "$id" if !root => self.scoped = true,
                "$anchor" | "$dynamicAnchor" | "$recursiveAnchor" => self.scoped = true,
                "$defs" | "definitions" | "properties" | "patternProperties"
                | "dependentSchemas" | "dependencies" => {
                    for child in value.as_object().into_iter().flat_map(|m| m.values()) {
                        self.inspect(child, false)?;
                    }
                }
                "allOf" | "oneOf" | "anyOf" | "prefixItems" | "items" if value.is_array() => {
                    for child in value.as_array().unwrap() {
                        self.inspect(child, false)?;
                    }
                }
                "unevaluatedProperties" | "unevaluatedItems" => {
                    self.scoped = true;
                    self.inspect(value, false)?;
                }
                "not"
                | "if"
                | "then"
                | "else"
                | "contains"
                | "items"
                | "additionalItems"
                | "propertyNames"
                | "additionalProperties"
                | "contentSchema" => self.inspect(value, false)?,
                _ => {}
            }
        }
        Ok(())
    }
}

fn expand(
    node: &mut Value,
    root: &Value,
    remaining: &mut usize,
    depth: usize,
) -> Result<(), ProxyError> {
    if depth > 48 {
        return Err(invalid());
    }
    let Some(map) = node.as_object_mut() else {
        return Ok(());
    };
    let reference = map.remove("$ref");
    // Only discard definitions after validation. Unfamiliar schema dialects
    // with anchors or their own resource scope were excluded by the caller.
    map.remove("$defs");
    map.remove("definitions");
    for (k, v) in map.iter_mut() {
        match k.as_str() {
            "properties" | "patternProperties" | "dependentSchemas" | "dependencies" => {
                for child in v.as_object_mut().ok_or_else(invalid)?.values_mut() {
                    expand(child, root, remaining, depth + 1)?;
                }
            }
            "allOf" | "oneOf" | "anyOf" | "prefixItems" | "items" if v.is_array() => {
                for child in v.as_array_mut().unwrap() {
                    expand(child, root, remaining, depth + 1)?;
                }
            }
            "not"
            | "if"
            | "then"
            | "else"
            | "contains"
            | "items"
            | "additionalItems"
            | "propertyNames"
            | "additionalProperties"
            | "contentSchema" => {
                expand(v, root, remaining, depth + 1)?;
            }
            _ => {}
        }
    }
    if let Some(r) = reference {
        let pointer = r
            .as_str()
            .and_then(|r| r.strip_prefix('#'))
            .filter(|p| p.starts_with('/') && !p.contains('%'))
            .ok_or_else(invalid)?;
        let target = root.pointer(pointer).ok_or_else(invalid)?;
        let cost = serialized_json_bytes(target, *remaining).ok_or_else(invalid)?;
        *remaining = remaining.checked_sub(cost).ok_or_else(invalid)?;
        let mut target = target.clone();
        expand(&mut target, root, remaining, depth + 1)?;
        // Merging sibling keywords into the target changes additionalProperties
        // and other local constraints. Keep the two conjunctions independent.
        if map.is_empty() {
            *node = target;
        } else if !map.contains_key("allOf") {
            map.insert("allOf".into(), Value::Array(vec![target]));
        } else {
            map["allOf"]
                .as_array_mut()
                .ok_or_else(invalid)?
                .push(target);
        }
    }
    Ok(())
}

pub(super) fn normalize(tools: &mut Value) -> Result<(), ProxyError> {
    fn visit(tools: &mut Value, remaining: &mut usize) -> Result<(), ProxyError> {
        for tool in tools.as_array_mut().into_iter().flatten() {
            match tool["type"].as_str() {
                Some("namespace") => {
                    if let Some(children) = tool.get_mut("tools") {
                        visit(children, remaining)?;
                    }
                }
                Some("web_search") => {
                    tool.as_object_mut().unwrap().remove("search_content_types");
                }
                Some("function") => {
                    let Some(schema) = tool.get_mut("parameters") else {
                        continue;
                    };
                    serialized_json_bytes(schema, PER_TOOL).ok_or_else(invalid)?;
                    let mut references = References::default();
                    references.inspect(schema, true)?;
                    if references.local && !references.scoped {
                        crate::proxy::json_schema::validate_tool_schema(schema)
                            .map_err(|_| invalid())?;
                        let original = schema.clone();
                        let mut budget = PER_TOOL;
                        expand(schema, &original, &mut budget, 0)?;
                        crate::proxy::json_schema::validate_tool_schema(schema)
                            .map_err(|_| invalid())?;
                    }
                    let size = serialized_json_bytes(schema, (*remaining).min(PER_TOOL))
                        .ok_or_else(invalid)?;
                    *remaining -= size;
                }
                _ => {}
            }
        }
        Ok(())
    }
    let mut remaining = PER_REQUEST;
    visit(tools, &mut remaining)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn muse_tool_refs_keep_literals_and_preserve_scopes() {
        let params = json!({"type":"object","properties":{"n":{"$ref":"#/$defs/A~1B","minimum":1}},"$defs":{"A/B":{"type":"integer"}},"required":["n"],"default":{"$ref":"literal"}});
        let mut tools =
            json!([{"type":"namespace","tools":[{"type":"function","parameters":params}]}]);
        normalize(&mut tools).unwrap();
        let p = &tools[0]["tools"][0]["parameters"];
        assert_eq!(p["properties"]["n"]["allOf"][0]["type"], "integer");
        assert_eq!(p["properties"]["n"]["minimum"], 1);
        assert_eq!(p["default"], params["default"]);
        assert_eq!(p["required"], params["required"]);
        assert!(p.get("$defs").is_none());
        let mut scoped = json!([{"type":"function","parameters":{"$defs":{"s":{"$anchor":"a","type":"string"}},"properties":{"n":{"$ref":"#a"}}}}]);
        let mut remote = json!([{"type":"function","parameters":{"$anchor":"local","properties":{"x":{"$ref":"https://example.invalid/schema"}}}}]);
        assert!(normalize(&mut remote).is_err());
        let before = scoped.clone();
        normalize(&mut scoped).unwrap();
        assert_eq!(scoped, before);
        for pointer in ["#", "#/missing", "https://example.invalid/schema"] {
            let mut tools =
                json!([{"type":"function","parameters":{"properties":{"n":{"$ref":pointer}}}}]);
            assert!(normalize(&mut tools).is_err());
        }
    }
}
