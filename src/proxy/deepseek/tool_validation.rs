use super::tools::{MAX_TOOL_CALLS, MAX_TOOL_SCHEMA_BYTES};
use super::{DeepSeekToolCall, DeepSeekToolContract, ProxyError, Value};
use crate::proxy::ProxyRoute;
use std::sync::Arc;

impl DeepSeekToolContract {
    // The generic Messages adapter may drop strict and parallel_tool_calls.
    // Use the original declaration, never the model's interpretation of it.
    pub(crate) fn configure(
        &mut self,
        request: &Value,
        route: ProxyRoute,
    ) -> Result<(), ProxyError> {
        self.single |= match request.get("parallel_tool_calls") {
            Some(Value::Bool(b)) => !*b,
            None | Some(Value::Null) => route == ProxyRoute::CodexResponses,
            _ => return Err(ProxyError::bad_request("Invalid parallel_tool_calls")),
        };
        self.required |=
            request["tool_choice"] == "required" || request["tool_choice"]["type"] == "function";
        let mut budget = MAX_TOOL_SCHEMA_BYTES;
        for tool in request["tools"].as_array().into_iter().flatten() {
            let tool = tool.get("function").unwrap_or(tool);
            if tool["strict"].is_null() || tool["strict"] == false {
                continue;
            }
            let invalid = || {
                ProxyError::bad_request("Invalid or unsupported strict DeepSeek function schema")
            };
            if tool["strict"] != true {
                return Err(invalid());
            }
            let name = tool["name"].as_str().ok_or_else(invalid)?;
            if !self.allowed_names.contains(name) {
                continue;
            }
            let schema = tool
                .get("parameters")
                .or_else(|| tool.get("input_schema"))
                .ok_or_else(invalid)?;
            budget = budget
                .checked_sub(schema.to_string().len())
                .ok_or_else(invalid)?;
            if schema["type"] != "object" || !local_schema(schema, 0) {
                return Err(invalid());
            }
            let validator = jsonschema::options()
                .with_draft(jsonschema::Draft::Draft202012)
                .with_pattern_options(jsonschema::PatternOptions::regex())
                .build(schema)
                .map_err(|_| invalid())?;
            self.validators.insert(name.into(), Arc::new(validator));
        }
        Ok(())
    }

    pub(crate) fn validate_batch(
        &self,
        calls: &[DeepSeekToolCall],
        previous: usize,
    ) -> Result<(), ProxyError> {
        if previous + calls.len() > if self.single { 1 } else { MAX_TOOL_CALLS } {
            return Err(ProxyError::bad_gateway(
                "DeepSeek exceeded the requested tool call limit",
            ));
        }
        for call in calls {
            if self
                .validators
                .get(&call.name)
                .is_some_and(|schema| !schema.is_valid(&call.arguments))
            {
                return Err(ProxyError::bad_gateway(
                    "DeepSeek tool arguments failed strict validation",
                ));
            }
        }
        Ok(())
    }
    pub(crate) fn validate_end(&self, count: usize) -> Result<(), ProxyError> {
        if self.required && count == 0 {
            return Err(ProxyError::bad_gateway(
                "DeepSeek omitted a required tool call",
            ));
        }
        Ok(())
    }
}

// Only inline schemas. No remote retrieval, recursive references or dynamic resolution.
fn local_schema(v: &Value, depth: u32) -> bool {
    if depth > 32 {
        return false;
    }
    match v {
        Value::Object(m) => m.iter().all(|(k, v)| {
            !matches!(k.as_str(), "$ref" | "$dynamicRef" | "$recursiveRef" | "$id")
                && local_schema(v, depth + 1)
        }),
        Value::Array(a) => a.iter().all(|v| local_schema(v, depth + 1)),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn strict_tool_contract_checks_batch_and_required_output() {
        let mut contract = DeepSeekToolContract::default();
        contract.allowed_names.insert("list".into());
        contract.configure(&json!({"tool_choice":"required","tools":[{"name":"list","strict":true,"parameters":{"type":"object","properties":{"limit":{"type":"integer"}},"required":["limit"],"additionalProperties":false}}]}),ProxyRoute::CodexResponses).unwrap();
        let mut call = DeepSeekToolCall {
            id: "call".into(),
            name: "list".into(),
            arguments: json!({"limit":"ten"}),
        };
        assert!(contract.validate_end(0).is_err());
        assert!(contract.validate_batch(&[call.clone()], 0).is_err());
        call.arguments = json!({"limit":10});
        contract.validate_batch(&[call.clone()], 0).unwrap();
        assert!(contract.validate_batch(&[call], 1).is_err());
    }
}
