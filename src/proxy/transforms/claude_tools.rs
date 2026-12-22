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
fn preserve_claude_tool_strictness<'a>(
    declarations: impl IntoIterator<Item = &'a Value>,
    tools: &mut [Value],
) {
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
    for tool in declarations {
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
    for tool in tools {
        if let Some(value) = tool["name"].as_str().and_then(|name| strict.get(name)) {
            tool["strict"] = json!(value);
        }
    }
}

// Resolve names against the full history, but install declarations only where
// they appeared. Reusing the merged tools list here would move a later schema
// into the cached prefix and lose redefinitions of the same tool.
#[derive(Default)]
pub(super) struct Timeline<'a> {
    initial: Vec<&'a Value>,
    late_only: BTreeSet<String>,
    pub(super) additions: BTreeMap<usize, Vec<Value>>,
}

impl<'a> Timeline<'a> {
    fn prepare(
        input: &'a Value,
        context: &ResponsesToolContext,
        allowed: Option<&BTreeSet<String>>,
    ) -> Result<Self, TransformError> {
        let supported = input["model"]
            .as_str()
            .and_then(crate::domain::claude_models::claude_model_capability)
            .is_some_and(|m| m.mid_conversation_tool_changes && m.mid_conversation_system);
        if !supported || response_tools_explicitly_reset(input) || input.get("messages").is_some() {
            return Ok(Self {
                initial: response_tools_from_request(input),
                ..Self::default()
            });
        }
        let mut plan = Self::default();
        plan.initial
            .extend(input["tools"].as_array().into_iter().flatten());
        let mut history = false;
        let mut count = 0;
        for (index, item) in response_input_items(input).iter().enumerate() {
            let additional = item["type"] == "additional_tools";
            if additional && !item["tools"].is_array() {
                return Err(TransformError::new(
                    "Claude additional_tools.tools must be an array",
                ));
            }
            if let Some(declarations) = item.as_object().and_then(history_declaration_tools) {
                if !history || !additional {
                    plan.initial.extend(declarations);
                } else {
                    let mut batch = Vec::new();
                    let mut names = BTreeSet::new();
                    for tool in declarations {
                        let converted = openai_response_tool_to_chat_tools(tool, context);
                        if converted.is_empty()
                            || !matches!(
                                tool["type"].as_str(),
                                None | Some("function" | "custom" | "namespace")
                            )
                        {
                            return Err(TransformError::new(
                                "Claude inline tools require a function, custom tool or namespace",
                            ));
                        }
                        for chat_tool in converted {
                            let Some(definition) = openai_tool_to_anthropic(&chat_tool) else {
                                return Err(TransformError::new("Unsupported Claude inline tool"));
                            };
                            let name = definition["name"].as_str().unwrap_or_default();
                            if name.is_empty() || !names.insert(name.to_ascii_lowercase()) {
                                return Err(TransformError::new("Ambiguous Claude inline tool"));
                            }
                            if allowed.is_some_and(|set| !set.contains(name)) {
                                continue;
                            }
                            count += 1;
                            if count > crate::proxy::claude_oauth::MAX_TOOL_DECLARATIONS {
                                return Err(TransformError::new(
                                    "Too many Claude inline tool declarations",
                                ));
                            }
                            plan.late_only.insert(name.to_owned());
                            batch.push(definition);
                        }
                    }
                    if !batch.is_empty() {
                        preserve_claude_tool_strictness(declarations, &mut batch);
                        let blocks = batch.into_iter().map(|definition| {
                            json!({"type":"tool_addition","tool":{"type":"tool_definition","definition":definition}})
                        }).collect();
                        plan.additions.insert(index, blocks);
                    }
                }
            }
            if !additional && !matches!(item["role"].as_str(), Some("developer" | "system")) {
                history = true;
            }
        }
        if !plan.late_only.is_empty() {
            for tool in &plan.initial {
                for converted in openai_response_tool_to_chat_tools(tool, context) {
                    if let Some(name) = converted.pointer("/function/name").and_then(Value::as_str)
                    {
                        plan.late_only.remove(name);
                    }
                }
            }
        }
        Ok(plan)
    }
}

// Only explicit request declarations grant permission to browse. Historical
// web_search_call items and ordinary functions named web_search do not.
fn web_search_declaration(input: &Value) -> Result<Option<Value>, TransformError> {
    let invalid = || {
        TransformError::new("Claude OAuth cannot preserve these web_search permissions or options")
    };
    let mut declarations = input["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|tool| {
            matches!(
                tool["type"].as_str(),
                Some(
                    "web_search"
                        | "web_search_preview"
                        | "web_search_preview_2025_03_11"
                        | "web_search_2025_08_26"
                )
            )
        })
        .chain(input.get("web_search_options"));
    let Some(spec) = declarations.next() else {
        return Ok(None);
    };
    if declarations.next().is_some()
        || !input["model"]
            .as_str()
            .and_then(crate::domain::claude_models::claude_model_capability)
            .is_some_and(|cap| cap.web_search)
        || spec.as_object().is_none_or(|obj| {
            obj.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "type"
                        | "filters"
                        | "allowed_domains"
                        | "blocked_domains"
                        | "max_uses"
                        | "user_location"
                        | "external_web_access"
                        | "search_context_size"
                )
            })
        })
        || spec.get("external_web_access").is_some_and(|v| v != true)
        || spec.get("filters").is_some_and(|v| {
            v.as_object().is_none_or(|obj| {
                obj.keys()
                    .any(|k| !matches!(k.as_str(), "allowed_domains" | "blocked_domains"))
            })
        })
    {
        return Err(invalid());
    }
    let mut tool = json!({"type":"web_search_20250305","name":"web_search"});
    for key in ["allowed_domains", "blocked_domains"] {
        let mut values = spec.get(key).into_iter().chain(spec["filters"].get(key));
        if let Some(domains) = values.next() {
            if values.next().is_some()
                || domains.as_array().is_none_or(|items| {
                    items.is_empty()
                        || items
                            .iter()
                            .any(|v| v.as_str().is_none_or(|d| d.trim().is_empty()))
                })
            {
                return Err(invalid());
            }
            tool[key] = domains.clone();
        }
    }
    if tool.get("allowed_domains").is_some() && tool.get("blocked_domains").is_some() {
        return Err(invalid());
    }
    if let Some(max) = spec.get("max_uses") {
        if max.as_u64().is_none_or(|n| n == 0) {
            return Err(invalid());
        }
        tool["max_uses"] = max.clone();
    }
    if let Some(loc) = spec.get("user_location").filter(|v| !v.is_null()) {
        if loc["type"] != "approximate" {
            return Err(invalid());
        }
        let fields = loc
            .get("approximate")
            .unwrap_or(loc)
            .as_object()
            .ok_or_else(invalid)?;
        let mut location = json!({"type":"approximate"});
        for (key, value) in fields {
            if key == "type" || value.is_null() {
                continue;
            }
            if !matches!(key.as_str(), "city" | "region" | "country" | "timezone")
                || !value.is_string()
            {
                return Err(invalid());
            }
            location[key] = value.clone();
        }
        tool["user_location"] = location;
    }
    Ok(Some(tool))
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
    let capability = input["model"]
        .as_str()
        .and_then(crate::domain::claude_models::claude_model_capability);
    let choice = &input["tool_choice"];
    let kind = choice.as_str().or_else(|| choice["type"].as_str());
    if matches!(kind, Some("web_search" | "web_search_preview"))
        || (capability.is_some_and(|cap| !cap.forced_tool_choice)
            && matches!(
                kind,
                Some("required" | "any" | "function" | "tool" | "custom" | "tool_search")
            ))
    {
        return Err(TransformError::new(
            "Claude OAuth cannot honor a forced tool_choice for this model or tool",
        ));
    }
    let timeline = Timeline::prepare(input, context, allowed.as_ref())?;
    let mut output = if chat {
        openai_chat_to_anthropic_with_policy(input, AnthropicTarget::ClaudeOAuth)?
    } else {
        openai_responses_to_anthropic_with_policy(
            input,
            AnthropicTarget::ClaudeOAuth,
            timeline.additions,
        )?
    };
    if let Some(ref allowed) = allowed {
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
    if let Some(tools) = output.get_mut("tools").and_then(Value::as_array_mut) {
        tools.retain(|tool| {
            !tool["name"]
                .as_str()
                .is_some_and(|name| timeline.late_only.contains(name))
        });
        preserve_claude_tool_strictness(timeline.initial, tools);
        if tools.is_empty() {
            output.as_object_mut().unwrap().remove("tools");
        }
    }
    if allowed.is_none() {
        if let Some(search) = web_search_declaration(input)? {
            let tools = output
                .as_object_mut()
                .unwrap()
                .entry("tools")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .unwrap();
            if tools.iter().any(|tool| tool["name"] == "web_search") {
                return Err(TransformError::new(
                    "Claude web_search collides with another declaration",
                ));
            }
            tools.push(search);
            context.web_search_requested = true;
            apply_openai_tool_controls_to_anthropic(
                input,
                output.as_object_mut().unwrap(),
                Some(context),
                AnthropicTarget::ClaudeOAuth,
            )?;
        }
    }
    if capability.is_some_and(|cap| cap.max_strict_tools.is_some()) {
        context.claude_json_schema = output["output_config"]["format"]["type"] == "json_schema";
        context.claude_strict_tools = output["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|tool| tool["strict"] == true)
            || output["messages"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|m| m["content"].as_array().into_iter().flatten())
                .any(|b| b["type"] == "tool_addition" && b["tool"]["definition"]["strict"] == true);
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
    fn claude_56_bridge_permissions_and_schema() {
        for model in ["claude-opus-5-6", "claude-sonnet-5-6"] {
            let mut request = json!({"model":model,"input":"q","tools":[{"type":"web_search_preview","filters":{"allowed_domains":["example.org"]},"max_uses":2},{"type":"function","strict":true,"name":"read","parameters":{"type":"object"}}],
                "text":{"format":{"type":"json_schema","name":"answer","schema":{"type":"object"}}}});
            let (out, context) = run(request.clone()).unwrap();
            assert!(
                context.claude_json_schema
                    && context.claude_strict_tools
                    && context.web_search_requested
            );
            assert_eq!(
                out["tools"][1],
                json!({"name":"web_search","type":"web_search_20250305","allowed_domains":["example.org"],"max_uses":2})
            );
            request["tools"][0]["external_web_access"] = json!(false);
            assert!(run(request.clone()).is_err());
            request["tool_choice"] = json!({"type":"allowed_tools","mode":"auto","tools":[{"name":"read","type":"function"}]});
            let (out, context) = run(request).unwrap();
            assert!(!context.web_search_requested);
            assert_eq!(out["tools"].as_array().unwrap().len(), 1);
            let (chat,_) = run(json!({"model":model,"messages":[{"role":"user","content":"q"}],"web_search_options":{"user_location":{"type":"approximate","approximate":{"country":"US"}}},"tool_choice":"none"})).unwrap();
            assert_eq!(chat["tools"][0]["user_location"]["country"], "US");
            assert_eq!(chat["tool_choice"]["type"], "none");
            assert!(run(json!({"model":model,"input":"q","tool_choice":"required"})).is_err());
        }
    }

    #[test]
    fn claude_56_bridge_checks_tool_pairing_before_cleanup() {
        let mut chat = json!({"model":"claude-opus-5-6","messages":[{"role":"user","content":"q"},{"role":"assistant","tool_calls":[{"id":"a","type":"function","function":{"name":"read","arguments":"{}"}}]},{"role":"tool","tool_call_id":"a","content":"ok"}]});
        assert_eq!(run(chat.clone()).unwrap().0["thinking"]["type"], "adaptive");
        chat["messages"][2]["tool_call_id"] = json!("b");
        assert!(run(chat).is_err());
        let mut req = json!({"model":"claude-sonnet-5-6","input":[{"role":"user","content":"q"},{"type":"function_call","call_id":"a","name":"read","arguments":"{}"},{"type":"function_call_output","call_id":"a","output":"ok"}]});
        assert!(run(req.clone()).is_ok());
        req["input"]
            .as_array_mut()
            .unwrap()
            .insert(1, json!({"type":"reasoning","summary":[]}));
        assert!(run(req).is_err());
    }

    #[test]
    fn claude_inline_timeline_keeps_cache_prefix_permissions_and_redefinitions() {
        let thinking =
            json!({"type":"thinking","thinking":"check","signature":"fixture-signature"});
        let reasoning =
            crate::proxy::reasoning_bridge::responses_reasoning_item_from_anthropic_block(
                "rs_1", &thinking,
            )
            .unwrap();
        let input = json!({"model":"claude-opus-5-5","tools":[{"type":"function","name":"Lookup","description":"before"}],
            "input":[{"role":"user","content":"q"},
                {"role":"developer","content":"same","cache_control":{"type":"ephemeral"}},
                {"role":"developer","content":[{"type":"input_text","text":"same","cache_control":{"type":"ephemeral","ttl":"1h"}}]},
                {"type":"additional_tools","role":"developer","tools":[
                    {"type":"function","name":"Lookup","description":"after","strict":true},
                    {"type":"function","name":"excluded"},
                    {"type":"namespace","name":"suite","tools":[{"type":"custom","name":"edit"}]}]},
                reasoning,
                {"type":"custom_tool_call","name":"edit","call_id":"c1","input":"data"},
                {"type":"custom_tool_call_output","call_id":"c1","output":"ok"},
                {"type":"additional_tools","tools":[{"type":"function","name":"Lookup","description":"last"}]}],
            "tool_choice":{"type":"allowed_tools","mode":"auto","tools":[{"type":"function","name":"Lookup"},{"type":"custom","name":"edit"}]}});
        let (out, ctx) = run(input.clone()).unwrap();
        assert_eq!(out["tools"].as_array().unwrap().len(), 1);
        assert_eq!(out["tools"][0]["description"], "before");
        assert!(out["tools"][0].get("strict").is_none());
        let turns = &out["messages"];
        let blocks = &turns[1]["content"];
        assert_eq!(turns[1]["role"], "system");
        assert_eq!(blocks[0]["text"], blocks[1]["text"]);
        assert_eq!(blocks[0]["cache_control"], json!({"type":"ephemeral"}));
        assert_eq!(blocks[1]["cache_control"]["ttl"], "1h");
        assert_eq!(blocks[2]["tool"]["definition"]["description"], "after");
        assert_eq!(blocks[2]["tool"]["definition"]["strict"], true);
        assert_eq!(blocks[3]["tool"]["definition"]["name"], "suite__edit");
        assert_eq!(turns[2]["content"][0], thinking);
        assert_eq!(turns[3]["content"][0]["type"], "tool_result");
        assert_eq!(
            turns[4]["content"][0]["tool"]["definition"]["description"],
            "last"
        );
        assert!(!out.to_string().contains("excluded"));
        assert!(ctx.tool_kind("excluded").is_none());
        assert!(ctx.tool_kind("suite__edit").is_some());
        let mut reset = input;
        reset["tools"] = json!([]);
        assert!(run(reset).is_err());
    }

    #[test]
    fn claude_additions_require_a_legal_turn_and_preserve_explicit_reset() {
        let mut input = json!({"model":"claude-haiku-5-5","input":[
            {"type":"additional_tools","tools":[{"type":"function","name":"first"}]},
            {"role":"developer","content":"keep"},
            {"role":"user","content":"q"},
            {"type":"additional_tools","tools":[{"type":"function","name":"second"}]}]});
        let out = run(input.clone()).unwrap().0;
        assert_eq!(out["system"][0]["text"], "keep");
        assert_eq!(out["tools"][0]["name"], "first");
        assert_eq!(out["tools"].as_array().unwrap().len(), 1);
        assert_eq!(
            out["messages"][1]["content"][0]["tool"]["definition"]["name"],
            "second"
        );
        input["tools"] = json!([]);
        let reset = run(input.clone()).unwrap().0;
        assert!(reset.get("tools").is_none());
        assert!(!reset.to_string().contains("tool_addition"));
        input.as_object_mut().unwrap().remove("tools");
        input["input"][2]["role"] = json!("assistant");
        assert!(run(input).is_err());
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
