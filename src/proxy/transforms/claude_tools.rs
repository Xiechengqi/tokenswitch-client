//! Only the OpenAI to Claude OAuth bridge accepts these selectors. Historical
//! calls and new tool permissions deliberately use different declaration sets.
use super::*;

fn validate_instructions(input: &Value, field: &str) -> Result<(), TransformError> {
    let unsupported = input["model"]
        .as_str()
        .and_then(crate::domain::claude_models::claude_model_capability)
        .is_some_and(|m| !m.mid_conversation_system);
    if field == "input" && !claude_oauth_system_policy(input) {
        claude_system_blocks(&input["instructions"])?;
    }
    let mut history = false;
    for (index, item) in input[field].as_array().into_iter().flatten().enumerate() {
        if matches!(item["role"].as_str(), Some("system" | "developer")) {
            if unsupported && history {
                return Err(TransformError::new(format!(
                    "{field}.{index}.role: selected Claude model does not support mid-conversation system instructions"
                )));
            }
            if !claude_oauth_system_policy(input) {
                claude_system_blocks(&item["content"])?;
            }
        } else if item["type"] != "additional_tools" {
            history = true;
        }
    }
    Ok(())
}

// Determine uniqueness before filtering. Excluding another tool must never
// convert a previously ambiguous bare name into a new permission.
fn unique_children(context: &ResponsesToolContext) -> BTreeMap<String, ResponsesToolSpec> {
    let mut children = BTreeMap::new();
    for spec in context.chat_name_to_spec.values() {
        if spec.namespace.is_some() && !context.chat_name_to_spec.contains_key(&spec.name) {
            children
                .entry(spec.name.clone())
                .and_modify(|entry| *entry = None)
                .or_insert(Some(spec));
        }
    }
    children
        .into_iter()
        .filter_map(|(name, spec)| Some((name, spec?.clone())))
        .collect()
}

fn qualify(item: &mut Value, children: &BTreeMap<String, ResponsesToolSpec>) {
    if item.get("namespace").is_some() || item.pointer("/function/namespace").is_some() {
        return;
    }
    let Some(spec) = response_tool_name(item).and_then(|name| children.get(&name)) else {
        return;
    };
    if matches!(
        (item["type"].as_str(), spec.kind),
        (
            Some("function" | "function_call"),
            ResponsesToolKind::Namespace
        ) | (
            Some("custom" | "custom_tool_call"),
            ResponsesToolKind::Custom
        )
    ) {
        item["namespace"] = json!(spec.namespace);
    }
}

fn restrict_choice(
    choice: &mut Value,
    context: &ResponsesToolContext,
    children: &BTreeMap<String, ResponsesToolSpec>,
) -> Result<Option<BTreeSet<String>>, TransformError> {
    let invalid = || {
        TransformError::new("Claude allowed_tools requires an unambiguous list of declared functions or custom tools and mode auto or required")
    };
    if choice["type"] != "allowed_tools" {
        if choice.get("allowed_tools").is_some() || choice == "allowed_tools" {
            return Err(invalid());
        }
        qualify(choice, children);
        return Ok(None);
    }
    let policy = if choice.get("allowed_tools").is_some() {
        if choice.get("tools").is_some() || choice.get("mode").is_some() {
            return Err(invalid());
        }
        &choice["allowed_tools"]
    } else {
        &*choice
    };
    let mode = policy["mode"]
        .as_str()
        .filter(|m| matches!(*m, "auto" | "required"))
        .ok_or_else(invalid)?;
    let mut allowed = BTreeSet::new();
    for selector in policy["tools"]
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(invalid)?
    {
        if !matches!(selector["type"].as_str(), Some("function" | "custom"))
            || (selector.get("name").is_some() && selector.pointer("/function/name").is_some())
            || (selector.get("namespace").is_some()
                && selector.pointer("/function/namespace").is_some())
            || selector
                .get("namespace")
                .or_else(|| selector.pointer("/function/namespace"))
                .is_some_and(|ns| ns.as_str().is_none_or(|s| s.trim().is_empty()))
        {
            return Err(invalid());
        }
        let mut selector = selector.clone();
        qualify(&mut selector, children);
        let name = context.selected_chat_name(&selector)?.ok_or_else(invalid)?;
        allowed.insert(name);
    }
    *choice = json!(mode);
    Ok(Some(allowed))
}

// Project strictness by the same flattened identity used for declarations.
// Never pair entries by array position after filtering or deduplication.
fn preserve_claude_tool_strictness(input: &Value, output: &mut Value) {
    let mut strict = HashMap::new();
    let mut record = |tool: &Value, namespace: Option<&str>| {
        let function = tool.get("function").unwrap_or(tool);
        let Some(name) = response_tool_name(tool) else {
            return;
        };
        let name =
            namespace.map_or_else(|| name.clone(), |ns| flatten_namespace_tool_name(ns, &name));
        if let Some(value) = function
            .get("strict")
            .or_else(|| tool.get("strict"))
            .and_then(Value::as_bool)
        {
            strict
                .entry(name)
                .and_modify(|prior| *prior |= value)
                .or_insert(value);
        }
    };
    for tool in response_tools_from_request(input) {
        if tool["type"] == "namespace" {
            for child in tool
                .get("tools")
                .or_else(|| tool.get("children"))
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                record(child, tool["name"].as_str());
            }
        } else {
            record(tool, None);
        }
    }
    for tool in output
        .get_mut("tools")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(value) = tool["name"].as_str().and_then(|name| strict.get(name)) {
            tool["strict"] = json!(value);
        }
    }
}

pub(crate) fn convert(
    input: &mut Value,
    context: &mut ResponsesToolContext,
) -> Result<Value, TransformError> {
    let chat = input.get("messages").is_some();
    validate_instructions(input, if chat { "messages" } else { "input" })?;
    if let Some(error) = &context.validation_error {
        return Err(TransformError::new(error));
    }
    let children = if chat {
        BTreeMap::new()
    } else {
        unique_children(context)
    };
    for item in input
        .get_mut("input")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if matches!(
            item["type"].as_str(),
            Some("function_call" | "custom_tool_call")
        ) {
            qualify(item, &children);
        }
    }
    let allowed = match input.get_mut("tool_choice") {
        Some(choice) => restrict_choice(choice, context, &children)?,
        None => None,
    };
    let mut output = if chat {
        openai_chat_to_anthropic_with_policy(input, AnthropicTarget::ClaudeOAuth)?
    } else {
        openai_responses_to_anthropic_with_policy(input, AnthropicTarget::ClaudeOAuth)?
    };
    preserve_claude_tool_strictness(input, &mut output);
    if let Some(allowed) = allowed {
        let missing = || {
            TransformError::new(
                "Claude allowed_tools contains a tool that cannot be represented upstream",
            )
        };
        let tools = output
            .get_mut("tools")
            .and_then(Value::as_array_mut)
            .ok_or_else(missing)?;
        let mut remaining = allowed.clone();
        tools.retain(|tool| {
            tool["name"]
                .as_str()
                .is_some_and(|name| remaining.remove(name))
        });
        if !remaining.is_empty() {
            return Err(missing());
        }
        context
            .chat_name_to_spec
            .retain(|alias, _| allowed.contains(alias));
        context
            .namespace_name_to_chat_name
            .retain(|_, alias| allowed.contains(alias));
        context.web_search_requested = false;
    }
    // Add bare aliases only to the finished response context. They cannot
    // become declarations or grant a selector access to a historical call.
    for (bare, child) in children {
        if context
            .namespace_name_to_chat_name
            .contains_key(&(child.namespace.clone().unwrap(), bare.clone()))
        {
            context.chat_name_to_spec.insert(bare, child);
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(mut input: Value) -> Result<(Value, ResponsesToolContext), TransformError> {
        let mut context = responses_tool_context(&input);
        let output = convert(&mut input, &mut context)?;
        Ok((output, context))
    }

    #[test]
    fn allowed_tools_keeps_history_separate_and_restores_unique_children() {
        let input = json!({"model":"claude-sonnet-4-6",
            "input":[{"role":"user","content":"first"},
                {"type":"additional_tools","tools":[{"type":"namespace","name":"shell","tools":[
                    {"type":"function","name":"exec","parameters":{"type":"object"}},
                    {"type":"custom","name":"edit"}]}]},
                {"type":"function_call","call_id":"c1","name":"exec","arguments":"{}"},
                {"type":"function_call_output","call_id":"c1","output":"ok"},
                {"role":"user","content":"next"}],
            "tool_choice":{"type":"allowed_tools","mode":"auto","tools":[{"type":"custom","name":"edit"}]},
            "parallel_tool_calls":false});
        let (output, context) = run(input.clone()).unwrap();
        assert_eq!(output["tools"].as_array().unwrap().len(), 1);
        assert_eq!(output["tools"][0]["name"], "shell__edit");
        assert_eq!(output["messages"][1]["content"][0]["name"], "shell__exec");
        assert_eq!(
            output["tool_choice"],
            json!({"type":"auto","disable_parallel_tool_use":true})
        );
        assert!(context.tool_kind("shell__exec").is_none());
        assert!(context.tool_kind("exec").is_none());
        for name in ["edit", "shell__edit"] {
            let reply=anthropic_response_to_openai_responses_with_tool_context(&json!({"id":"m","content":[
                {"type":"tool_use","id":"c2","name":name,"input":{"input":"patch"}}],"stop_reason":"tool_use"}),&context).unwrap();
            assert_eq!(reply["output"][0]["type"], "custom_tool_call");
            assert_eq!(reply["output"][0]["namespace"], "shell");
            assert_eq!(reply["output"][0]["name"], "edit");
            assert_eq!(reply["output"][0]["input"], "patch");
        }
        for reset in [json!([]), Value::Null] {
            let mut reset_input = input.clone();
            reset_input["tools"] = reset;
            assert!(run(reset_input).is_err());
        }
    }

    #[test]
    fn ambiguous_children_never_grant_a_selector_and_direct_names_win() {
        let mut input = json!({"input":"q","tools":[
            {"type":"namespace","name":"a","tools":[{"type":"function","name":"go"}]},
            {"type":"namespace","name":"b","tools":[{"type":"function","name":"go","strict":true}]}],
            "tool_choice":{"type":"allowed_tools","mode":"auto","tools":[{"type":"function","name":"go"}]}});
        assert!(run(input.clone()).is_err());
        input["tool_choice"]["tools"][0]["namespace"] = json!("b");
        let (body, context) = run(input.clone()).unwrap();
        assert_eq!(body["tools"][0]["name"], "b__go");
        assert_eq!(body["tools"][0]["strict"], true);
        assert_eq!(context.tool_kind("go"), None);
        input["tools"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"function","name":"go","strict":true}));
        input["tool_choice"]["tools"][0] = json!({"type":"function","name":"go"});
        let (body, context) = run(input).unwrap();
        assert_eq!(body["tools"][0]["name"], "go");
        assert_eq!(body["tools"][0]["strict"], true);
        assert_eq!(context.tool_kind("go"), Some(ResponsesToolKind::Function));
    }

    #[test]
    fn allowed_nested_required_and_invalid_limits_do_not_fall_back_to_all_tools() {
        let mut chat = json!({"model":"claude-sonnet-4-6","messages":[{"role":"user","content":"ask"}],
            "tools":[{"type":"function","function":{"name":"skip"}},{"type":"function","function":{"name":"read","strict":true}}],
            "tool_choice":{"type":"allowed_tools","allowed_tools":{"mode":"required","tools":[{"type":"function","function":{"name":"read"}}]}}});
        let (output, _) = run(chat.clone()).unwrap();
        assert_eq!(output["tool_choice"]["type"], "any");
        assert_eq!(output["tools"].as_array().unwrap().len(), 1);
        assert_eq!(output["tools"][0]["name"], "read");
        assert_eq!(output["tools"][0]["strict"], true);
        for policy in [
            json!({"mode":"auto","tools":[]}),
            json!({"mode":"other","tools":[{"type":"function","name":"read"}]}),
            json!({"mode":"auto","tools":[{"type":"custom","name":"read"}]}),
            json!({"mode":"auto","tools":[{"type":"function","name":"missing"}]}),
            json!({"mode":"auto","tools":[{"type":"web_search"}]}),
        ] {
            chat["tool_choice"]["allowed_tools"] = policy;
            assert!(run(chat.clone()).is_err());
        }
        chat["tool_choice"] = json!("auto");
        chat["messages"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role":"developer","content":"changed"}));
        assert!(run(chat).is_err());
    }
}
