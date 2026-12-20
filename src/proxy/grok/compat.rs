use super::{json, HostedSearchTools, Map, ProxyError, Value};
use crate::proxy::transforms;

pub(in crate::proxy) const VIEW_ALIAS: &str = "tokenswitch_view_image";

fn domains(value: &Value) -> Result<Vec<String>, ProxyError> {
    let invalid =
        || ProxyError::protocol_incompatible("Grok web search requires one to five domain names");
    let values = value
        .as_array()
        .filter(|a| (1..=5).contains(&a.len()))
        .ok_or_else(invalid)?;
    let mut names = Vec::new();
    for value in values {
        let name = value
            .as_str()
            .ok_or_else(invalid)?
            .trim()
            .to_ascii_lowercase();
        if name.len() > 253
            || name.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err(invalid());
        }
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(names)
}

pub(super) fn normalize_search(tool: &mut Map<String, Value>) -> Result<(), ProxyError> {
    let invalid = || {
        ProxyError::protocol_incompatible("Grok web search filters are unsupported or conflicting")
    };
    let mut filters = match tool.remove("filters") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(filters)) => filters,
        _ => return Err(invalid()),
    };
    let mut normalized = Map::new();
    for key in ["allowed_domains", "excluded_domains"] {
        let mut selected: Option<Vec<String>> = None;
        for value in [filters.remove(key), tool.remove(key)]
            .into_iter()
            .flatten()
        {
            let names = domains(&value)?;
            if selected.as_ref().is_some_and(|prev| {
                prev.len() != names.len() || names.iter().any(|s| !prev.contains(s))
            }) {
                return Err(invalid());
            }
            selected = Some(names);
        }
        if let Some(names) = selected {
            normalized.insert(key.to_string(), json!(names));
        }
    }
    if !filters.is_empty()
        || normalized.len() > 1
        || tool.keys().any(|key| {
            !matches!(
                key.as_str(),
                "type" | "external_web_access" | "enable_image_understanding"
            )
        })
    {
        return Err(invalid());
    }
    if !normalized.is_empty() {
        tool.insert("filters".into(), Value::Object(normalized));
    }
    Ok(())
}

pub(super) fn normalize_x_search(tool: &mut Map<String, Value>) -> Result<(), ProxyError> {
    let mut previous = None;
    for key in ["from_date", "to_date"] {
        let Some(value) = tool.get(key) else { continue };
        if value.is_null() {
            tool.remove(key);
            continue;
        }
        let date = value
            .as_str()
            .and_then(|s| {
                let date = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
                (s.len() == 10 && !s.starts_with("0000") && date.to_string() == s).then_some(date)
            })
            .ok_or_else(|| {
                ProxyError::bad_request(format!("Grok x_search.{key} must be YYYY-MM-DD"))
            })?;
        if previous.is_some_and(|from| from > date) {
            return Err(ProxyError::bad_request(
                "Grok x_search.from_date exceeds to_date",
            ));
        }
        previous = Some(date);
    }
    Ok(())
}

fn search_alias(kind: &str) -> bool {
    matches!(
        kind,
        "web_search"
            | "web_search_preview"
            | "web_search_preview_2025_03_11"
            | "web_search_2025_08_26"
    )
}

// The generic Chat converter only carries function declarations. Preserve
// hosted declarations and permission controls until the Grok wire check.
pub(in crate::proxy) fn chat_request(input: &Value) -> Result<Value, transforms::TransformError> {
    let mut out = transforms::openai_chat_to_responses(input)?;
    let mut tools = out
        .get_mut("tools")
        .and_then(Value::as_array_mut)
        .map(std::mem::take)
        .unwrap_or_default();
    for tool in input["tools"].as_array().into_iter().flatten() {
        let kind = tool["type"].as_str().unwrap_or_default();
        if search_alias(kind) || kind == "x_search" {
            tools.push(tool.clone());
        } else if kind.starts_with("web_search") {
            return Err(transforms::TransformError::new(
                "Unsupported Grok search declaration",
            ));
        }
    }
    if let Some(options) = input.get("web_search_options").filter(|o| !o.is_null()) {
        let mut fields = options
            .as_object()
            .filter(|o| !o.contains_key("type"))
            .cloned()
            .ok_or_else(|| transforms::TransformError::new("Invalid Grok web_search_options"))?;
        if let Some(location) = fields
            .get_mut("user_location")
            .filter(|v| v["type"] == "approximate")
        {
            if let Some(approx) = location.get("approximate") {
                let mut inner = approx.as_object().cloned().ok_or_else(|| {
                    transforms::TransformError::new("Invalid approximate location")
                })?;
                inner.insert("type".into(), json!("approximate"));
                *location = Value::Object(inner);
            }
        }
        fields.insert("type".into(), json!("web_search"));
        tools.push(Value::Object(fields));
    }
    if !tools.is_empty() || input.get("tools").is_some() {
        out["tools"] = Value::Array(tools);
    }
    if let Some(control) = input.get("external_web_access") {
        out["external_web_access"] = control.clone();
    }
    Ok(out)
}

pub(in crate::proxy) fn messages_request(
    input: &Value,
    context: &mut transforms::ResponsesToolContext,
) -> Result<Value, transforms::TransformError> {
    let mut out = transforms::anthropic_to_openai_responses(input)?;
    if let Some(control) = input.get("external_web_access") {
        out["external_web_access"] = control.clone();
    }
    let Some(source) = input.get("tools").filter(|t| !t.is_null()) else {
        return Ok(out);
    };
    let declarations = source
        .as_array()
        .ok_or_else(|| transforms::TransformError::new("Grok tools must be an array"))?;
    let mut tools = Vec::with_capacity(declarations.len());
    for tool in declarations {
        let kind = tool["type"].as_str().unwrap_or_default();
        if !matches!(
            kind,
            "web_search_20250305" | "web_search_20260209" | "web_search"
        ) {
            if kind.starts_with("web_search_") {
                return Err(transforms::TransformError::new(
                    "Unsupported Grok search version",
                ));
            }
            // A client function may itself be named web_search.
            tools.push(transforms::anthropic_function_to_responses(tool));
            continue;
        }
        let name = tool["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("web_search");
        if context.codex_search_name.is_some()
            || declarations.iter().filter(|d| d["name"] == name).count() > 1
        {
            return Err(transforms::TransformError::new(
                "Ambiguous Grok search declaration",
            ));
        }
        context.codex_search_name = Some(name.into());
        let mut search = tool.as_object().expect("typed tool").clone();
        search.remove("name");
        search.remove("cache_control");
        search.insert("type".into(), json!("web_search"));
        if let Some(blocked) = search.remove("blocked_domains").filter(|v| !v.is_null()) {
            if search.insert("excluded_domains".into(), blocked).is_some() {
                return Err(transforms::TransformError::new(
                    "Conflicting Grok domain exclusions",
                ));
            }
        }
        if input["tool_choice"]["type"] == "tool" && input["tool_choice"]["name"] == name {
            out["tool_choice"] = json!({"type":"web_search"});
        }
        tools.push(Value::Object(search));
    }
    out["tools"] = Value::Array(tools);
    Ok(out)
}

fn agent_text(content: &Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        return Some(s.to_owned());
    }
    let blocks = content.as_array()?;
    let mut text = Vec::new();
    for block in blocks {
        if !matches!(
            block["type"].as_str(),
            Some("text" | "input_text" | "output_text")
        ) {
            return None;
        }
        text.push(block["text"].as_str()?);
    }
    Some(text.join("\n"))
}

// Only inspect protocol item slots. Never walk into user JSON, schemas or opaque reasoning.
pub(super) fn normalize_model_input(request: &mut Value) -> Result<bool, ProxyError> {
    let Some(input) = request.get_mut("input") else {
        return Ok(false);
    };
    let mut changed = input.is_object();
    if changed {
        *input = Value::Array(vec![input.take()]);
    }
    for item in input.as_array_mut().into_iter().flatten() {
        match item["type"].as_str() {
            Some("reasoning") => {
                let fields = item.as_object_mut().expect("typed reasoning");
                changed |= fields.remove("status").is_some();
                if fields.get("content").is_some_and(Value::is_null) {
                    fields.remove("content");
                    changed = true;
                }
                match fields.get("summary") {
                    None | Some(Value::Null) => {
                        fields.insert("summary".into(), json!([]));
                        changed = true;
                    }
                    Some(Value::Array(_)) => (),
                    _ => {
                        return Err(ProxyError::bad_request(
                            "Grok reasoning summary must be an array",
                        ))
                    }
                }
            }
            Some("function_call") if item["arguments"].is_object() => {
                item["arguments"] = Value::String(item["arguments"].to_string());
                changed = true;
            }
            Some("function_call_output") if item["output"].is_object() => {
                item["output"] = Value::String(item["output"].to_string());
                changed = true;
            }
            Some("message") | None
                if item["role"] == "assistant" && item["status"] != "completed" =>
            {
                if let Some(blocks) = item["content"].as_array().filter(|v| {
                    !v.is_empty()
                        && v.iter().all(|b| {
                            b["type"] == "output_text"
                                && b["text"].is_string()
                                && b.as_object().is_some_and(|fields| fields.len() == 2)
                        })
                }) {
                    item["content"] =
                        Value::String(blocks.iter().filter_map(|b| b["text"].as_str()).collect());
                    changed = true;
                }
            }
            _ => (),
        }
    }
    Ok(changed)
}

pub(super) fn prepare_history(request: &mut Value) -> Result<bool, ProxyError> {
    let Some(items) = request.get("input").and_then(Value::as_array) else {
        return Ok(false);
    };
    if !items.iter().any(|item| {
        matches!(
            item["type"].as_str(),
            Some(
                "agent_message"
                    | "custom_tool_call"
                    | "custom_tool_call_output"
                    | "function_call"
                    | "function_call_output"
                    | "x_search_call"
                    | "web_search_call"
                    | "file_search_call"
            )
        )
    }) {
        return Ok(false);
    }
    let hosted = HostedSearchTools::new(&transforms::responses_tool_context(request));
    let is_internal =
        |item: &Value| item["type"] != "web_search_call" && hosted.kind(item).is_some();
    let mut internal = std::collections::BTreeSet::new();
    let mut client = std::collections::BTreeSet::new();
    for item in items {
        let Some(id) = item["call_id"].as_str().or_else(|| item["id"].as_str()) else {
            continue;
        };
        if is_internal(item) {
            internal.insert(id.to_owned());
        } else if matches!(
            item["type"].as_str(),
            Some("function_call" | "custom_tool_call")
        ) {
            client.insert(id.to_owned());
        }
    }
    if !client.is_disjoint(&internal) {
        return Err(ProxyError::protocol_incompatible(
            "Conflicting Grok tool call IDs",
        ));
    }
    let items = request["input"].as_array_mut().expect("array checked");
    let old_len = items.len();
    items.retain(|item| {
        let kind = item["type"].as_str();
        let id = item["call_id"].as_str().unwrap_or_default();
        !(is_internal(item)
            || (kind == Some("file_search_call")
                && item["id"].as_str().is_some_and(|v| v.starts_with("as_")))
            || (matches!(
                kind,
                Some("custom_tool_call_output" | "function_call_output")
            ) && (internal.contains(id)
                || (!client.contains(id) && (id.starts_with("xs_") || id.starts_with("as_"))))))
    });
    let mut changed = items.len() != old_len;
    for item in items {
        match item["type"].as_str() {
            Some("agent_message") => {
                let text = agent_text(&item["content"])
                    .filter(|s| !s.trim().is_empty())
                    .ok_or_else(|| {
                        ProxyError::protocol_incompatible(
                            "Grok agent messages require visible text",
                        )
                    })?;
                *item = json!({"type":"message","role":"user","content":[{"type":"input_text","text":format!("[Delegated agent output]\n{text}")}]});
                changed = true;
            }
            Some("custom_tool_call_output" | "function_call_output")
                if item["output"].is_array() =>
            {
                let blocks = item["output"].as_array_mut().unwrap();
                for block in blocks {
                    match block["type"].as_str() {
                        Some("input_image")
                            if ["image_url", "file_id"].iter().any(|key| {
                                block[key].as_str().is_some_and(|v| !v.trim().is_empty())
                            }) => {}
                        Some("input_text" | "text" | "output_text")
                            if block["text"].is_string() =>
                        {
                            block["type"] = json!("input_text")
                        }
                        _ => {
                            return Err(ProxyError::protocol_incompatible(
                                "Unsupported Grok tool output block",
                            ))
                        }
                    }
                }
                item["type"] = json!("function_call_output");
                changed = true;
            }
            _ => (),
        }
    }
    Ok(changed)
}

pub(super) fn alias_image_tool(request: &mut Value) -> Result<(), ProxyError> {
    let is_fn = |t: &Value| matches!(t["type"].as_str(), Some("function" | "function_call"));
    let names = ["tools", "input"]
        .into_iter()
        .flat_map(|k| request[k].as_array().into_iter().flatten())
        .chain(request.get("tool_choice"))
        .filter(|v| is_fn(v))
        .filter_map(|v| v["name"].as_str());
    if !names.clone().any(|v| v == "view_image") {
        return Ok(());
    }
    if names.clone().any(|v| v == VIEW_ALIAS) {
        return Err(ProxyError::protocol_incompatible(
            "Grok view_image alias conflicts with another function",
        ));
    }
    for key in ["tools", "input"] {
        if let Some(items) = request.get_mut(key).and_then(Value::as_array_mut) {
            for item in items {
                if is_fn(item) && item["name"] == "view_image" {
                    item["name"] = json!(VIEW_ALIAS);
                }
            }
        }
    }
    if let Some(choice) = request
        .get_mut("tool_choice")
        .filter(|t| is_fn(t) && t["name"] == "view_image")
    {
        choice["name"] = json!(VIEW_ALIAS);
    }
    Ok(())
}

pub(in crate::proxy) fn search_counts(usage: Option<&Value>) -> Option<(u64, u64, u64)> {
    let details = usage?.get("server_side_tool_usage_details")?.as_object()?;
    let count = |key: &str| match details.get(key) {
        None => Some(0),
        Some(n) => n.as_u64(),
    };
    Some((
        count("web_search_calls")?,
        count("x_search_calls")?,
        count("document_search_calls")?,
    ))
}

pub(in crate::proxy) fn set_search_usage(
    usage: &mut Value,
    reported: Option<(u64, u64, u64)>,
    web: u64,
    x: u64,
) {
    let (web, x, documents) = reported.unwrap_or((web, x, 0));
    let total = web.saturating_add(x);
    if reported.is_some() || total > 0 {
        usage["server_tool_use"] = json!({"web_search_requests":total,"x_search_requests":x});
        if documents > 0 {
            usage["server_tool_use"]["document_search_requests"] = json!(documents);
        }
    }
}

pub(in crate::proxy) fn each_item(value: &mut Value, mut action: impl FnMut(&mut Value)) {
    if let Some(item) = value.get_mut("item") {
        action(item);
    }
    for pointer in ["/output", "/response/output"] {
        if let Some(items) = value.pointer_mut(pointer).and_then(Value::as_array_mut) {
            for item in items {
                action(item);
            }
        }
    }
}

pub(in crate::proxy) fn restore_view_names(value: &mut Value) {
    each_item(value, |item| {
        if item["type"] == "function_call" && item["name"] == VIEW_ALIAS {
            item["name"] = json!("view_image");
        }
    });
}

pub(in crate::proxy) fn restore_native(value: &mut Value, tools: HostedSearchTools) {
    if tools.view_image {
        restore_view_names(value);
    }
    each_item(value, |item| {
        restore_hosted_item(item, tools, None);
    });
}

pub(in crate::proxy) fn restore_hosted_item(
    item: &mut Value,
    tools: HostedSearchTools,
    known: Option<(&str, &str)>,
) -> bool {
    if !matches!(
        item["type"].as_str(),
        Some("custom_tool_call" | "function_call")
    ) {
        return false;
    }
    let kind = match known.map(|v| v.0).or_else(|| tools.kind(item)) {
        Some("attachment_search") => "file_search_call",
        Some("x_search") => "x_search_call",
        _ => return false,
    };
    let id = known
        .map(|v| v.1)
        .filter(|v| !v.is_empty())
        .or_else(|| item["call_id"].as_str().filter(|v| !v.is_empty()))
        .or_else(|| item["id"].as_str())
        .unwrap_or_default();
    *item = json!({"type":kind,"id":id,"status":item["status"].as_str().unwrap_or("completed")});
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::{grok::patch_grok_request_body, ProxyRoute};
    fn wire(v: Value) -> Result<Value, ProxyError> {
        let mut bytes = bytes::Bytes::from(v.to_string());
        patch_grok_request_body(&mut bytes, ProxyRoute::CodexResponses)?;
        Ok(serde_json::from_slice(&bytes).unwrap())
    }

    #[test]
    fn grok_http_and_ws_normalize_only_protocol_items() {
        let input = json!({"type":"reasoning","summary":null,"status":"completed","content":null,"encrypted_content":"opaque+proof/=="});
        let req = json!({"input":input,"client_metadata":{"private":"secret"}});
        let expected =
            json!([{"type":"reasoning","summary":[],"encrypted_content":"opaque+proof/=="}]);
        let http = wire(req.clone()).unwrap();
        assert_eq!(http["input"], expected);
        assert_eq!(http["store"], false);
        assert!(http.get("client_metadata").is_none());
        let mut flat = req.clone();
        flat["type"] = json!("response.create");
        for event in [
            req.clone(),
            flat,
            json!({"type":"response.create","response":req,"previous_response_id":"unowned","input":"untrusted","client_metadata":{"private":true}}),
        ] {
            let ws = super::super::ws_message_body(event, None).unwrap();
            let inner = ws.get("response").unwrap_or(&ws);
            assert_eq!(inner["input"], expected);
            assert!(inner.get("client_metadata").is_none());
            assert!(ws.get("client_metadata").is_none());
            assert!(ws.get("previous_response_id").is_none());
        }
        let business =
            json!({"type":"reasoning","summary":null,"client_metadata":{"private":"data"}});
        let mapped = wire(json!({"input":[
            {"type":"function_call","name":"lookup","call_id":"c","arguments":business},
            {"type":"function_call_output","call_id":"c","output":business}
        ]}))
        .unwrap();
        for (index, key) in [(0, "arguments"), (1, "output")] {
            assert_eq!(
                serde_json::from_str::<Value>(mapped["input"][index][key].as_str().unwrap())
                    .unwrap(),
                business
            );
        }
        for bad in [
            json!({"input":{"type":"reasoning","summary":"bad"}}),
            json!({"input":{"type":"compaction","encrypted_content":"tsgc.v1.invalid"}}),
            json!({"input":"x","previous_response_id":"unowned"}),
        ] {
            assert!(wire(bad).is_err());
        }
    }

    #[test]
    fn grok_search_dates_must_be_valid_ordered_calendar_dates() {
        let check = |from: &str, to: &str| {
            wire(
                json!({"input":"test","tools":[{"type":"x_search","from_date":from,"to_date":to}]}),
            )
        };
        assert!(check("2024-02-29", "2024-02-29").is_ok());
        for bad in [
            "2023-02-29",
            "2024-02-30",
            "2024-2-01",
            "0000-01-01",
            "2024-04-01",
        ] {
            assert!(check(bad, "2024-03-31").is_err(), "{bad}");
        }
    }

    #[test]
    fn grok_search_aliases_and_nested_restrictions_cannot_expand_access() {
        for kind in [
            "web_search",
            "web_search_preview",
            "web_search_preview_2025_03_11",
            "web_search_2025_08_26",
        ] {
            let tool = json!({"type":kind,"filters":{"allowed_domains":["Example.com"]},"allowed_domains":["example.com"]});
            let mapped = wire(json!({"tools":[tool],"input":"test"})).unwrap();
            assert_eq!(
                mapped["tools"][0]["filters"]["allowed_domains"],
                json!(["example.com"])
            );
            for extra in [
                json!({"allowed_domains":["other.test"]}),
                json!({"excluded_domains":["x.test"]}),
                json!({"filters":{"unverified":false}}),
                json!({"filters":"invalid"}),
                json!({"filters":{"allowed_domains":["a","b","c","d","e","f"]}}),
                json!({"filters":{"allowed_domains":[]}}),
                json!({"external_web_access":false}),
            ] {
                let mut bad = tool.clone();
                bad.as_object_mut()
                    .unwrap()
                    .extend(extra.as_object().unwrap().clone());
                assert!(wire(json!({"tools":[bad],"input":"test"})).is_err());
            }
        }
    }

    #[test]
    fn grok_rejects_competing_search_declarations_and_keeps_regular_history() {
        assert!(wire(json!({"input":"x","tools":[{"type":"web_search","allowed_domains":["example.org"]},{"type":"web_search_preview"}]})).is_err());
        let request = json!({"input":[
            {"type":"web_search_call","status":"completed","id":"ws_1"},
            {"type":"function_call","name":"lookup","call_id":"xs_client","arguments":"{}"},
            {"type":"function_call_output","call_id":"xs_client","output":"ok"}
        ]});
        assert_eq!(wire(request.clone()).unwrap()["input"], request["input"]);
    }

    #[test]
    fn grok_agent_content_history_view_alias_and_image_blocks_are_scoped() {
        let request = json!({"tools":[{"type":"function","name":"view_image"}],"tool_choice":{"type":"function","name":"view_image"},"input":[
            {"type":"agent_message","role":"developer","content":[{"type":"output_text","text":"delegate"}],"encrypted_content":"hidden"},
            {"type":"custom_tool_call","call_id":"xs_1","name":"x_search","input":"news"},
            {"type":"custom_tool_call_output","call_id":"xs_1","output":"private"},
            {"type":"function_call","name":"view_image","arguments":"{}","call_id":"ok"},
            {"type":"function_call_output","call_id":"ok","output":[{"type":"input_image","image_url":"https://example.test/p.png"}]}
        ]});
        let mapped = wire(request.clone()).unwrap();
        assert_eq!(mapped["input"][0]["role"], "user");
        assert!(!mapped.to_string().contains("hidden"));
        assert_eq!(mapped["input"][1]["name"], VIEW_ALIAS);
        assert_eq!(mapped["input"][2]["output"][0]["type"], "input_image");
        assert_eq!(mapped["tool_choice"]["name"], VIEW_ALIAS);
        let mut out = json!({"output":[{"type":"function_call","name":VIEW_ALIAS},{"type":"custom_tool_call","call_id":"as_a","name":"search"}]});
        transforms::restore_grok_responses_tool_items(
            &mut out,
            &transforms::responses_tool_context(&request),
        );
        assert_eq!(out["output"][0]["name"], "view_image");
        assert_eq!(out["output"][1]["type"], "file_search_call");
        assert!(
            wire(json!({"input":[{"type":"agent_message","encrypted_content":"hidden"}]})).is_err()
        );
        assert!(wire(json!({"tools":[{"type":"function","name":"view_image"},{"type":"function","name":VIEW_ALIAS}]})).is_err());
    }

    #[test]
    fn grok_search_usage_zero_overrides_terminal_item_counts() {
        for n in [0, 3] {
            let response = json!({"object":"response","status":"completed","output":[{"type":"web_search_call","id":"a"}],"usage":{"server_side_tool_usage_details":{"x_search_calls":n,"document_search_calls":2}}});
            let tools = HostedSearchTools::default();
            assert_eq!(
                super::super::grok_response_has_completed_search(
                    response.to_string().as_bytes(),
                    tools
                ),
                n > 0
            );
            let out =
                transforms::responses_to_messages_with_provider_tools(&response, None, Some(tools))
                    .unwrap();
            assert_eq!(out["usage"]["server_tool_use"]["web_search_requests"], n);
            assert_eq!(
                out["usage"]["server_tool_use"]["document_search_requests"],
                2
            );
        }
    }
}
