// Request-local validation at the shared Buddy wire boundary. No argument values
// or user-controlled tool/schema names enter diagnostics.
#[derive(Debug, Default)]
struct ToolContractGuard {
    enabled: bool,
    single: bool,
    required: bool,
    schemas: Value,
    request_id: String,
    calls: BTreeMap<usize, GuardedToolCall>,
    pending: Vec<u8>,
}

#[derive(Debug, Default)]
struct GuardedToolCall {
    wire_index: Option<usize>,
    id: String,
    name: String,
    arguments: String,
}

impl ToolContractGuard {
    fn retained_bytes(&self) -> usize {
        retained_json_bytes(&self.schemas)
            + self.request_id.capacity()
            + self.pending.capacity()
            + self
                .calls
                .values()
                .map(|call| {
                    std::mem::size_of::<GuardedToolCall>()
                        + 64
                        + call.id.capacity()
                        + call.name.capacity()
                        + call.arguments.capacity()
                })
                .sum::<usize>()
    }

    fn observe(&mut self, value: &mut Value) -> Result<(), ProxyError> {
        if !self.enabled {
            return Ok(());
        }
        let Some(calls) = value
            .pointer_mut("/choices/0/delta/tool_calls")
            .and_then(Value::as_array_mut)
        else {
            return Ok(());
        };
        for call in calls {
            let id = call
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let wire_index = validate_codebuddy_tool_call_index(call)?;
            let index = self.resolve_index(wire_index, id)?;
            let state = self.calls.entry(index).or_default();
            state.wire_index = state.wire_index.or(wire_index);
            if let Some(id) = id {
                state.id = id.to_owned();
            }
            if let Some(function) = call.get_mut("function") {
                let function = function
                    .as_object_mut()
                    .ok_or_else(|| Self::error("invalid_tool_function"))?;
                // A repeated declared name addresses the same call. Omit that
                // redundant fragment from the canonical wire used by both readers.
                if function.get("name").and_then(Value::as_str) == Some(&state.name)
                    && self.schemas.as_array().is_some_and(|tools| {
                        tools.iter().any(|tool| {
                            tool.pointer("/function/name").and_then(Value::as_str)
                                == Some(&state.name)
                        })
                    })
                {
                    function.remove("name");
                }
                for (field, target) in [
                    ("name", &mut state.name),
                    ("arguments", &mut state.arguments),
                ] {
                    if let Some(fragment) = function.get(field) {
                        let fragment = fragment
                            .as_str()
                            .ok_or_else(|| Self::error("non_string_tool_fragment"))?;
                        if target.len().saturating_add(fragment.len()) > MAX_TEXT_BYTES {
                            return Err(Self::error("tool_arguments_too_large"));
                        }
                        target.push_str(fragment);
                    }
                }
            }
            call["index"] = json!(index);
        }
        Ok(())
    }

    fn resolve_index(&self, wire: Option<usize>, id: Option<&str>) -> Result<usize, ProxyError> {
        if let Some((slot, call)) =
            id.and_then(|id| self.calls.iter().find(|(_, call)| call.id == id))
        {
            if wire
                .zip(call.wire_index)
                .is_some_and(|(index, bound)| index != bound)
            {
                return Err(Self::error("conflicting_tool_identity"));
            }
            return Ok(*slot);
        }

        let mut candidates = self.calls.iter().filter(|(_, call)| {
            wire.is_none()
                || call.wire_index == wire
                || (self.calls.len() == 1 && call.wire_index.is_none())
        });
        if let Some((slot, call)) = candidates.next() {
            if candidates.next().is_none() {
                if id.is_none() || call.id.is_empty() {
                    return Ok(*slot);
                }
            } else if id.is_none() {
                return Err(Self::error("ambiguous_tool_identity"));
            }
        }

        // Keep the original index for ordinary streams. Remap a reused wire
        // index before the strict aggregator and all downstream translators.
        wire.filter(|slot| !self.calls.contains_key(slot))
            .or_else(|| (0..MAX_TOOL_CALLS).find(|slot| !self.calls.contains_key(slot)))
            .ok_or_else(|| Self::error("too_many_tool_calls"))
    }

    fn error(kind: &'static str) -> ProxyError {
        ProxyError::bad_gateway(format!("CodeBuddy tool contract violation: {kind}"))
    }

    fn check_finish(&self, reason: &str) -> Result<(), ProxyError> {
        if !self.enabled {
            return Ok(());
        }
        match reason {
            "tool_calls" if self.calls.is_empty() => Err(Self::error("missing_tool_calls")),
            "stop" if self.required && self.calls.is_empty() => {
                Err(Self::error("required_tool_not_called"))
            }
            "content_filter" if !self.calls.is_empty() => Err(Self::error("filtered_tool_call")),
            _ if self.single && self.calls.len() > 1 => Err(Self::error("parallel_calls_disabled")),
            _ => Ok(()),
        }
    }

    fn validate(&self) -> Result<(), ProxyError> {
        for (index, call) in &self.calls {
            let parsed = serde_json::from_str::<Value>(&call.arguments);
            let result = (|| {
                if call.id.is_empty() || call.name.is_empty() {
                    return Err("missing_tool_identity");
                }
                let arguments = parsed.as_ref().map_err(|_| "invalid_tool_json")?;
                if !arguments.is_object() {
                    return Err("tool_arguments_not_object");
                }
                if let Some(tools) = self.schemas.as_array() {
                    let schema = tools
                        .iter()
                        .find(|tool| {
                            tool.pointer("/function/name").and_then(Value::as_str)
                                == Some(&call.name)
                        })
                        .ok_or("unknown_tool")?;
                    validate_tool_shape(arguments, &schema["function"]["parameters"], 0)?;
                }
                Ok(())
            })();
            if let Err(kind) = result {
                tracing::warn!(request_id = %self.request_id, tool_index = index, argument_bytes = call.arguments.len(), stage = "buddy_wire", violation = kind, "Buddy tool contract rejected");
                return Err(Self::error(kind));
            }
        }
        Ok(())
    }
}

// Deliberately bounded structural checks, not a full JSON Schema interpreter.
// JSON Schema compares numbers by value, including integral floats.
fn tool_literal_matches(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) if x.is_f64() != y.is_f64() => {
            let (integer, float) = if x.is_f64() { (y, x) } else { (x, y) };
            let Some(number) = float.as_f64().filter(|v| v.fract() == 0.0) else {
                return false;
            };
            integer
                .as_i64()
                .map(i128::from)
                .or_else(|| integer.as_u64().map(i128::from))
                == Some(number as i128)
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(v, w)| tool_literal_matches(v, w))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| tool_literal_matches(v, w)))
        }
        _ => a == b,
    }
}
fn validate_tool_shape(value: &Value, schema: &Value, depth: usize) -> Result<(), &'static str> {
    if depth > 64 {
        return Err("tool_schema_depth");
    }
    // Boolean false is encoded as {"not":{}} by buddy_schema.
    if schema == false
        || schema
            .get("not")
            .and_then(Value::as_object)
            .is_some_and(|v| v.is_empty())
    {
        return Err("disallowed_tool_argument");
    }
    if schema
        .get("const")
        .is_some_and(|expected| !tool_literal_matches(expected, value))
    {
        return Err("tool_argument_const_mismatch");
    }
    if schema
        .get("enum")
        .and_then(Value::as_array)
        .is_some_and(|options| !options.iter().any(|item| tool_literal_matches(item, value)))
    {
        return Err("tool_argument_enum_mismatch");
    }
    let matches_type = |kind: &str| match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "number" => value.is_number(),
        "integer" => {
            value.as_i64().is_some()
                || value.as_u64().is_some()
                || value.as_f64().is_some_and(|number| number.fract() == 0.0)
        }
        "null" => value.is_null(),
        _ => true,
    };
    if let Some(kind) = schema.get("type") {
        let valid = match kind {
            Value::String(kind) => matches_type(kind),
            Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).any(matches_type),
            _ => true,
        };
        if !valid {
            return Err("tool_argument_type_mismatch");
        }
    }
    if let Some(object) = value.as_object() {
        if let Some(required) = schema.get("required").and_then(Value::as_array) {
            if required
                .iter()
                .filter_map(Value::as_str)
                .any(|key| !object.contains_key(key))
            {
                return Err("missing_required_tool_argument");
            }
        }
        for (key, field) in object {
            if let Some(property) = schema.get("properties").and_then(|p| p.get(key)) {
                validate_tool_shape(field, property, depth + 1)?;
            } else if schema.get("patternProperties").is_none() {
                if let Some(extra) = schema.get("additionalProperties") {
                    validate_tool_shape(field, extra, depth + 1)?;
                }
            }
        }
    }
    if let (Some(items), Some(item_schema)) = (value.as_array(), schema.get("items")) {
        for item in items {
            validate_tool_shape(item, item_schema, depth + 1)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tool_contract_tests {
    use super::*;

    fn decoder() -> CodeBuddySseDecoder {
        let mut decoder = CodeBuddySseDecoder::default();
        decoder.set_tool_contract(&json!({"tools":[{"type":"function","function":{
            "name":"Bash", "parameters":{"type":"object","properties":{"command":{"type":"string"}},"required":["command"]}
        }}]}), "fixture-request").unwrap();
        decoder
    }

    fn frame(value: Value) -> Bytes {
        Bytes::from(format!("data: {value}\n\n"))
    }

    fn call(arguments: Value) -> Value {
        json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"opaque_a","type":"function","function":{"name":"Bash","arguments":arguments}}]}}]})
    }

    #[test]
    fn buddy_tool_schema_rejects_unknown_fields_and_preserves_numeric_equality() {
        let schema = json!({"properties":{"mode":{"enum":["a","b"]},"count":{"const":1},"blocked":{"not":{}}},"additionalProperties":false});
        assert!(validate_tool_shape(&json!({"mode":"b","count":1.0}), &schema, 0).is_ok());
        for bad in [
            json!({"q":"unknown"}),
            json!({"mode":"c"}),
            json!({"count":2}),
            json!({"blocked":true}),
        ] {
            assert!(validate_tool_shape(&bad, &schema, 0).is_err());
        }
    }

    #[test]
    fn buddy_tool_finish_checks_mandatory_parallel_filtered_and_split_calls() {
        let mut guard = ToolContractGuard {
            enabled: true,
            single: true,
            required: true,
            schemas: json!([{"function":{"name":"Bash","parameters":{"required":["command"]}}}]),
            ..Default::default()
        };
        assert!(guard.check_finish("stop").is_err());
        assert!(guard.check_finish("tool_calls").is_err());
        guard.observe(&mut json!({"choices":[{"delta":{"tool_calls":[{"id":"a","index":0,"function":{"name":"Ba","arguments":"{\"comm"}}]}}]})).unwrap();
        guard.observe(&mut json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"sh","arguments":"and\":\"ls\"}"}}]}}]})).unwrap();
        guard.validate().unwrap();
        guard.check_finish("tool_calls").unwrap();
        assert!(guard.check_finish("content_filter").is_err());
        guard.observe(&mut json!({"choices":[{"delta":{"tool_calls":[{"id":"b","index":1,"function":{"name":"Bash","arguments":"{\"command\":\"pwd\"}"}}]}}]})).unwrap();
        assert!(guard.check_finish("tool_calls").is_err());
        guard.single = false;
        guard.check_finish("tool_calls").unwrap();
        guard.validate().unwrap();
    }

    #[test]
    fn bash_invalid_arguments_never_reach_execution_boundary() {
        for arguments in [
            "{}",
            "{\"cmd\":\"printf test\"}",
            "\"hello\"",
            "{\"command\":3}",
            "{\"command\":",
        ] {
            let mut decoder = decoder();
            assert!(decoder
                .push_classified(frame(call(json!(arguments))))
                .unwrap()
                .is_empty());
            assert!(decoder
                .push_classified(Bytes::from_static(b"data: [DONE]\n\n"))
                .unwrap()
                .is_empty());
            let error = decoder.finish_classified().unwrap_err();
            assert!(!format!("{error:?}").contains("printf test"));
        }
        let mut decoder = decoder();
        assert!(decoder
            .push_classified(frame(call(json!({"command":"printf test"}))))
            .is_err());
    }

    #[test]
    fn fragmented_unicode_arguments_wait_for_validated_eof() {
        let mut decoder = decoder();
        assert!(decoder
            .push_classified(frame(call(json!("{\"command\":"))))
            .unwrap()
            .is_empty());
        assert!(decoder.push_classified(frame(json!({"choices":[{"index":0,"delta":{"tool_calls":[{"function":{"arguments":"\"printf 你好\\n\"}"}}]}}]}))).unwrap().is_empty());
        assert!(decoder
            .push_classified(frame(
                json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]})
            ))
            .unwrap()
            .is_empty());
        decoder
            .push_classified(Bytes::from_static(b"data: [DONE]\n\n"))
            .unwrap();
        let output = decoder.finish_classified().unwrap();
        let text = std::str::from_utf8(&output).unwrap();
        assert!(text.contains("你好"));
        assert!(text.contains("[DONE]"));
        assert!(text.contains("\"index\":0"));
    }

    #[test]
    fn parallel_identity_is_resolved_by_id_and_ambiguity_fails_closed() {
        let mut guard = ToolContractGuard {
            enabled: true,
            ..Default::default()
        };
        guard.observe(&mut call(json!("{}"))).unwrap();
        guard.observe(&mut json!({"choices":[{"delta":{"tool_calls":[{"index":1,"id":"opaque_b","function":{"name":"Bash","arguments":"{}"}}]}}]})).unwrap();
        let mut by_id = json!({"choices":[{"delta":{"tool_calls":[{"id":"opaque_b","function":{"arguments":""}}]}}]});
        guard.observe(&mut by_id).unwrap();
        assert_eq!(
            by_id.pointer("/choices/0/delta/tool_calls/0/index"),
            Some(&json!(1))
        );
        assert!(guard
            .observe(
                &mut json!({"choices":[{"delta":{"tool_calls":[{"function":{"arguments":""}}]}}]})
            )
            .is_err());
        assert!(guard
            .observe(
                &mut json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"opaque_b"}]}}]})
            )
            .is_err());
    }

    #[test]
    fn valid_tool_is_not_released_after_truncated_or_duplicate_terminal() {
        for suffix in ["", "data: [DONE]\n\ndata: [DONE]\n\n"] {
            let mut decoder = decoder();
            assert!(decoder
                .push_classified(frame(call(json!("{\"command\":\"printf test\"}"))))
                .unwrap()
                .is_empty());
            let result = decoder.push_classified(Bytes::from(suffix.to_owned()));
            if result.is_ok() {
                assert!(decoder.finish_classified().is_err());
            }
        }
    }
    #[test]
    fn nested_types_required_and_nullable_fields_are_checked() {
        let schema = json!({"type":"object","required":["items"],"properties":{
            "items":{"type":"array","items":{"type":"object","required":["command"],"properties":{
                "command":{"type":"string"},"timeout":{"type":["integer","null"]}
            }}}
        }});
        assert!(validate_tool_shape(
            &json!({"items":[{"command":"x","timeout":1.0},{"command":"y","timeout":null}]}),
            &schema,
            0
        )
        .is_ok());
        assert!(validate_tool_shape(&json!({"items":[{}]}), &schema, 0).is_err());
        assert!(validate_tool_shape(
            &json!({"items":[{"command":"x","timeout":"1"}]}),
            &schema,
            0
        )
        .is_err());
    }

    #[test]
    fn missing_index_before_identity_is_resolved_only_for_a_single_call() {
        let mut guard = ToolContractGuard {
            enabled: true,
            ..Default::default()
        };
        let mut first =
            json!({"choices":[{"delta":{"tool_calls":[{"function":{"arguments":"{"}}]}}]});
        guard.observe(&mut first).unwrap();
        let mut second = call(json!("\"command\":\"x\"}"));
        guard.observe(&mut second).unwrap();
        assert!(guard.validate().is_ok());
        assert_eq!(guard.calls.len(), 1);
    }

    #[test]
    fn undeclared_tools_are_rejected() {
        let mut decoder = CodeBuddySseDecoder::default();
        decoder.set_tool_contract(&json!({}), "fixture").unwrap();
        assert!(decoder
            .push_classified(frame(call(json!("{}"))))
            .unwrap()
            .is_empty());
        decoder
            .push_classified(Bytes::from_static(b"data: [DONE]\n\n"))
            .unwrap();
        assert!(decoder.finish_classified().is_err());
    }
    #[test]
    fn tool_buffer_memory_is_released_on_cancel_and_output_drop() {
        let budget = RequestMemoryBudget::new(2 * 1024 * 1024);
        let mut decoder = CodeBuddySseDecoder::with_request_memory(Some(budget.clone())).unwrap();
        decoder.set_tool_contract(&json!({"tools":[{"type":"function","function":{"name":"Bash","parameters":{"type":"object"}}}]}), "fixture").unwrap();
        assert!(decoder
            .push_classified(frame(call(json!("{}"))))
            .unwrap()
            .is_empty());
        assert!(budget.snapshot().used_bytes > 0);
        drop(decoder);
        assert_eq!(budget.snapshot().used_bytes, 0);

        let mut decoder = CodeBuddySseDecoder::with_request_memory(Some(budget.clone())).unwrap();
        decoder.set_tool_contract(&json!({"tools":[{"type":"function","function":{"name":"Bash","parameters":{"type":"object"}}}]}), "fixture").unwrap();
        decoder.push_classified(frame(call(json!("{}")))).unwrap();
        decoder
            .push_classified(frame(
                json!({"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}),
            ))
            .unwrap();
        decoder
            .push_classified(Bytes::from_static(b"data: [DONE]\n\n"))
            .unwrap();
        let output = decoder.finish_classified().unwrap();
        drop(decoder);
        assert!(budget.snapshot().used_bytes > 0);
        drop(output);
        assert_eq!(budget.snapshot().used_bytes, 0);
    }
}
