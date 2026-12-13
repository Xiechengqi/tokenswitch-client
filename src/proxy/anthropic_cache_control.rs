use std::collections::HashSet;

use serde_json::{json, Value};

const MAX_CACHE_BREAKPOINTS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum CachePath {
    Automatic,
    Tool(usize),
    System(usize),
    Message(usize, usize),
}

pub(crate) fn reconcile_forced_tool_choice(body: &mut Value) {
    let forced = body
        .pointer("/tool_choice/type")
        .and_then(Value::as_str)
        .is_some_and(|kind| matches!(kind, "any" | "tool"));
    if !forced {
        return;
    }
    if let Some(object) = body.as_object_mut() {
        object.remove("thinking");
        object.remove("context_management");
    }
}

pub(crate) fn normalize_anthropic_cache_control(body: &mut Value, inject_defaults: bool) {
    normalize_with_defaults(body, inject_defaults.then_some("5m"));
    // Only the final wire layout is authoritative. Earlier passes may still
    // lose billing markers or move leading system turns.
    let mut narrower = false;
    for path in collect_cache_paths(body) {
        if let Some(cc) = cache_control_mut(body, path).and_then(Value::as_object_mut) {
            if cc.get("scope").and_then(Value::as_str) != Some("global") {
                narrower = true;
            } else if narrower {
                cc.remove("scope");
            }
        }
    }
}

pub(super) fn normalize_with_defaults(body: &mut Value, default_ttl: Option<&str>) {
    let automatic = body.get("cache_control").is_some_and(valid_cache_control);
    let reserved_for_thread = body.get("thread").is_some_and(|thread| !thread.is_null());
    let limit = MAX_CACHE_BREAKPOINTS - usize::from(reserved_for_thread);
    if automatic {
        // Anthropic automatically caches the final cacheable input. An explicit
        // marker there describes the same position, including its explicit TTL.
        if let Some(explicit) =
            final_explicit_breakpoint(body).and_then(|path| remove_cache_control(body, path))
        {
            // A bare marker inherits the automatic settings. A block with
            // its own TTL or scope keeps its complete explicit policy.
            if explicit.as_object().is_some_and(|fields| fields.len() > 1) {
                body["cache_control"] = explicit;
            }
        }
    } else if let Some(ttl) = default_ttl {
        inject_default_breakpoints(body, limit, ttl);
    }
    enforce_cache_control_limit(body, limit);
    normalize_cache_control_ttls(body);
}

pub(super) fn has_global_cache_prefix(body: &Value) -> bool {
    collect_cache_paths(body).into_iter().any(|path| {
        !matches!(path, CachePath::Tool(_))
            && cache_control(body, path).is_some_and(|cc| cc["scope"] == "global")
    })
}

pub(crate) fn has_extended_cache_ttl(body: &Value) -> bool {
    collect_cache_paths(body).into_iter().any(|path| {
        cache_control(body, path)
            .and_then(Value::as_object)
            .and_then(|cache| cache.get("ttl"))
            .and_then(Value::as_str)
            == Some("1h")
    })
}

pub(crate) fn strip_extended_cache_ttls(body: &mut Value) {
    for path in collect_cache_paths(body) {
        let Some(cache) = cache_control_mut(body, path).and_then(Value::as_object_mut) else {
            continue;
        };
        if cache.get("ttl").and_then(Value::as_str) == Some("1h") {
            cache.remove("ttl");
        }
    }
}

fn cacheable_system_block(block: &Value) -> bool {
    block.get("type").is_none_or(|kind| kind == "text")
        && block["text"]
            .as_str()
            .is_some_and(|text| !text.trim().is_empty())
}

fn cacheable_message_block(block: &Value) -> bool {
    match block["type"].as_str() {
        Some("text") => block["text"]
            .as_str()
            .is_some_and(|text| !text.trim().is_empty()),
        None | Some("" | "thinking" | "redacted_thinking") => false,
        Some(_) => true,
    }
}

// Stop at the final cacheable input even when it has no explicit marker.
fn final_explicit_breakpoint(body: &Value) -> Option<CachePath> {
    for (m, message) in body["messages"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[])
        .iter()
        .enumerate()
        .rev()
    {
        let content = &message["content"];
        if content.as_str().is_some_and(|s| !s.trim().is_empty()) {
            return None;
        }
        if let Some(blocks) = content.as_array() {
            if let Some((b, block)) = blocks
                .iter()
                .enumerate()
                .rev()
                .find(|(_, block)| cacheable_message_block(block))
            {
                return valid_cache_control(&block["cache_control"])
                    .then_some(CachePath::Message(m, b));
            }
        }
    }
    if body["system"]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty())
    {
        return None;
    }
    if let Some((i, block)) = body["system"].as_array().and_then(|blocks| {
        blocks
            .iter()
            .enumerate()
            .rev()
            .find(|(_, block)| cacheable_system_block(block))
    }) {
        return valid_cache_control(&block["cache_control"]).then_some(CachePath::System(i));
    }
    let (i, tool) = body["tools"]
        .as_array()?
        .iter()
        .enumerate()
        .rev()
        .find(|(_, t)| !tool_is_deferred(t))?;
    valid_cache_control(&tool["cache_control"]).then_some(CachePath::Tool(i))
}

fn inject_default_breakpoints(body: &mut Value, limit: usize, ttl: &str) {
    let default = if ttl == "1h" {
        json!({"type":"ephemeral","ttl":"1h"})
    } else {
        ephemeral_cache_control()
    };
    let paths = collect_cache_paths(body);
    if paths.len() >= limit {
        return;
    }
    // An injected short breakpoint ahead of a caller's long one would shorten it.
    let protected_message = paths.iter().copied().any(|p| {
        matches!(p, CachePath::Message(_, _))
            && cache_control(body, p).is_some_and(|c| c["ttl"] == "1h" || c["scope"] == "global")
    });
    if !protected_message
        && !paths
            .iter()
            .any(|path| matches!(path, CachePath::System(_)))
    {
        if let Some(system) = body.get_mut("system").and_then(Value::as_array_mut) {
            if let Some(block) = system
                .iter_mut()
                .rev()
                .find(|block| cacheable_system_block(block))
                .and_then(Value::as_object_mut)
            {
                block.insert("cache_control".to_string(), default.clone());
            }
        }
    }

    let paths = collect_cache_paths(body);
    let has_system = body["system"]
        .as_array()
        .is_some_and(|blocks| blocks.iter().any(cacheable_system_block));
    if !protected_message
        && !has_system
        && !paths.iter().any(|path| matches!(path, CachePath::Tool(_)))
    {
        if let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) {
            if let Some(tool) = tools
                .iter_mut()
                .rev()
                .find(|tool| !tool_is_deferred(tool))
                .and_then(Value::as_object_mut)
            {
                tool.insert("cache_control".to_string(), default.clone());
            }
        }
    }

    if collect_cache_paths(body).len() >= limit {
        return;
    }
    // A marker may follow a global prefix, but must not break that prefix
    // when the final cached turn is an assistant message.
    let last_global = paths.iter().rev().find_map(|&path| match path {
        CachePath::Message(index, _)
            if cache_control(body, path).is_some_and(|cc| cc["scope"] == "global") =>
        {
            Some(index)
        }
        _ => None,
    });
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for (index, message) in messages.iter_mut().enumerate().rev() {
        if last_global.is_some_and(|global| index < global) {
            return;
        }
        let role = message.get("role").and_then(Value::as_str);
        if role == Some("assistant") {
            continue;
        }
        let Some(content) = message.get_mut("content") else {
            continue;
        };
        if let Some(text) = content.as_str() {
            if text.trim().is_empty() {
                continue;
            }
            *content = json!([{
                "type": "text",
                "text": text,
                "cache_control": default
            }]);
            return;
        }
        if let Some(blocks) = content.as_array_mut() {
            if let Some(block) = blocks
                .iter_mut()
                .rev()
                .find(|block| cacheable_message_block(block))
                .and_then(Value::as_object_mut)
            {
                if !block.get("cache_control").is_some_and(valid_cache_control) {
                    block.insert("cache_control".to_string(), default.clone());
                }
                return;
            }
        }
    }
}

fn tool_is_deferred(tool: &Value) -> bool {
    tool.get("defer_loading").and_then(Value::as_bool) == Some(true)
        || tool
            .pointer("/custom/defer_loading")
            .and_then(Value::as_bool)
            == Some(true)
}

fn ephemeral_cache_control() -> Value {
    json!({"type": "ephemeral"})
}

fn valid_cache_control(value: &Value) -> bool {
    value.get("type").and_then(Value::as_str) == Some("ephemeral")
}

fn normalize_cache_control_ttls(body: &mut Value) {
    let paths = collect_cache_paths(body);
    let mut seen_five_minute = false;
    for path in paths {
        let Some(cache) = cache_control_mut(body, path) else {
            seen_five_minute = true;
            continue;
        };
        let Some(object) = cache.as_object_mut() else {
            seen_five_minute = true;
            continue;
        };
        if object.get("type").and_then(Value::as_str) != Some("ephemeral") {
            seen_five_minute = true;
            continue;
        }
        match object.get("ttl").and_then(Value::as_str) {
            Some("1h") if !seen_five_minute => {}
            Some("1h") => {
                object.remove("ttl");
                seen_five_minute = true;
            }
            Some("5m") => seen_five_minute = true,
            Some(_) => {
                object.remove("ttl");
                seen_five_minute = true;
            }
            None => seen_five_minute = true,
        }
    }
}

fn enforce_cache_control_limit(body: &mut Value, limit: usize) {
    let paths = collect_cache_paths(body);
    if paths.len() <= limit {
        return;
    }

    let last_tool = paths
        .iter()
        .rev()
        .find(|path| matches!(path, CachePath::Tool(_)))
        .copied();
    let last_system = paths
        .iter()
        .rev()
        .find(|path| matches!(path, CachePath::System(_)))
        .copied();
    let mut keep = Vec::with_capacity(limit);
    if paths.contains(&CachePath::Automatic) {
        keep.push(CachePath::Automatic);
    }
    if let Some(path) = last_tool {
        keep.push(path);
    }
    if let Some(path) = last_system.filter(|path| !keep.contains(path)) {
        keep.push(path);
    }
    for path in paths.iter().rev().copied() {
        if keep.len() >= limit {
            break;
        }
        if matches!(path, CachePath::Message(_, _)) && !keep.contains(&path) {
            keep.push(path);
        }
    }
    for path in paths.iter().rev().copied() {
        if keep.len() >= limit {
            break;
        }
        if !keep.contains(&path) {
            keep.push(path);
        }
    }
    let keep = keep.into_iter().collect::<HashSet<_>>();
    for path in paths {
        if !keep.contains(&path) {
            remove_cache_control(body, path);
        }
    }
}

fn collect_cache_paths(body: &Value) -> Vec<CachePath> {
    let mut paths = Vec::new();
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        for (index, tool) in tools.iter().enumerate() {
            if tool.get("cache_control").is_some_and(valid_cache_control) {
                paths.push(CachePath::Tool(index));
            }
        }
    }
    if let Some(system) = body.get("system").and_then(Value::as_array) {
        for (index, block) in system.iter().enumerate() {
            if block.get("cache_control").is_some_and(valid_cache_control) {
                paths.push(CachePath::System(index));
            }
        }
    }
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for (message_index, message) in messages.iter().enumerate() {
            if let Some(blocks) = message.get("content").and_then(Value::as_array) {
                for (block_index, block) in blocks.iter().enumerate() {
                    if block.get("cache_control").is_some_and(valid_cache_control) {
                        paths.push(CachePath::Message(message_index, block_index));
                    }
                }
            }
        }
    }
    if body.get("cache_control").is_some_and(valid_cache_control) {
        paths.push(CachePath::Automatic);
    }
    paths
}

fn cache_control_mut(body: &mut Value, path: CachePath) -> Option<&mut Value> {
    match path {
        CachePath::Automatic => body.get_mut("cache_control"),
        CachePath::Tool(index) => body
            .get_mut("tools")?
            .as_array_mut()?
            .get_mut(index)?
            .get_mut("cache_control"),
        CachePath::System(index) => body
            .get_mut("system")?
            .as_array_mut()?
            .get_mut(index)?
            .get_mut("cache_control"),
        CachePath::Message(message, block) => body
            .get_mut("messages")?
            .as_array_mut()?
            .get_mut(message)?
            .get_mut("content")?
            .as_array_mut()?
            .get_mut(block)?
            .get_mut("cache_control"),
    }
}

fn cache_control(body: &Value, path: CachePath) -> Option<&Value> {
    match path {
        CachePath::Automatic => body.get("cache_control"),
        CachePath::Tool(index) => body
            .get("tools")?
            .as_array()?
            .get(index)?
            .get("cache_control"),
        CachePath::System(index) => body
            .get("system")?
            .as_array()?
            .get(index)?
            .get("cache_control"),
        CachePath::Message(message, block) => body
            .get("messages")?
            .as_array()?
            .get(message)?
            .get("content")?
            .as_array()?
            .get(block)?
            .get("cache_control"),
    }
}

fn remove_cache_control(body: &mut Value, path: CachePath) -> Option<Value> {
    let block = match path {
        CachePath::Automatic => Some(body),
        CachePath::Tool(index) => body
            .get_mut("tools")
            .and_then(Value::as_array_mut)
            .and_then(|items| items.get_mut(index)),
        CachePath::System(index) => body
            .get_mut("system")
            .and_then(Value::as_array_mut)
            .and_then(|items| items.get_mut(index)),
        CachePath::Message(message, block) => body
            .get_mut("messages")
            .and_then(Value::as_array_mut)
            .and_then(|items| items.get_mut(message))
            .and_then(|message| message.get_mut("content"))
            .and_then(Value::as_array_mut)
            .and_then(|items| items.get_mut(block)),
    };
    block?.as_object_mut()?.remove("cache_control")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(body: &Value) -> usize {
        collect_cache_paths(body).len()
    }

    #[test]
    fn invalid_cache_controls_do_not_displace_real_breakpoints_or_ttls() {
        let mut body = json!({
            "system": [
                {"type":"text","text":"ignored","cache_control":null},
                {"type":"text","text":"long","cache_control":{"type":"ephemeral","ttl":"1h"}}
            ],
            "tools": [
                {"name":"invalid","cache_control":{"type":"other"}},
                {"name":"real","cache_control":{"type":"ephemeral","ttl":"1h"}}
            ],
            "messages": [{"role":"user","content":[
                {"type":"text","text":"a","cache_control":{"type":"ephemeral"}},
                {"type":"text","text":"b","cache_control":null},
                {"type":"text","text":"c","cache_control":false},
                {"type":"text","text":"d","cache_control":{"type":"ephemeral"}}
            ]}]
        });
        normalize_anthropic_cache_control(&mut body, false);
        assert_eq!(count(&body), 4);
        assert_eq!(
            body.pointer("/system/1/cache_control/ttl"),
            Some(&json!("1h"))
        );
        assert_eq!(
            body.pointer("/tools/1/cache_control/type"),
            Some(&json!("ephemeral"))
        );
        assert_eq!(
            body.pointer("/messages/0/content/0/cache_control/type"),
            Some(&json!("ephemeral"))
        );
        assert_eq!(
            body.pointer("/messages/0/content/3/cache_control/type"),
            Some(&json!("ephemeral"))
        );
    }

    #[test]
    fn invalid_cache_controls_do_not_block_default_injection() {
        for (mut body, expected) in [
            (
                json!({"system":[{"type":"text","text":"sys","cache_control":null}],"messages":[{"role":"user","content":"ask"}]}),
                "/system/0/cache_control/type",
            ),
            (
                json!({"tools":[{"name":"lookup","cache_control":{"type":"other"}}],"messages":[{"role":"user","content":"ask"}]}),
                "/tools/0/cache_control/type",
            ),
            (
                json!({"messages":[{"role":"user","content":[{"type":"text","text":"ask","cache_control":null}]}]}),
                "/messages/0/content/0/cache_control/type",
            ),
        ] {
            normalize_anthropic_cache_control(&mut body, true);
            assert_eq!(
                body.pointer(expected),
                Some(&json!("ephemeral")),
                "{expected}"
            );
        }
    }

    #[test]
    fn preserves_high_value_breakpoints_and_caps_at_four() {
        let mut body = json!({
            "tools": [
                {"name":"a","cache_control":{"type":"ephemeral","ttl":"1h"}},
                {"name":"b","cache_control":{"type":"ephemeral","ttl":"1h"}}
            ],
            "system": [
                {"type":"text","text":"a","cache_control":{"type":"ephemeral"}},
                {"type":"text","text":"b","cache_control":{"type":"ephemeral"}}
            ],
            "messages": [
                {"role":"user","content":[{"type":"text","text":"old","cache_control":{"type":"ephemeral"}}]},
                {"role":"user","content":[{"type":"text","text":"new","cache_control":{"type":"ephemeral"}}]}
            ]
        });
        normalize_anthropic_cache_control(&mut body, false);
        assert_eq!(count(&body), 4);
        assert!(body.pointer("/tools/1/cache_control").is_some());
        assert!(body.pointer("/system/1/cache_control").is_some());
        assert!(body
            .pointer("/messages/1/content/0/cache_control")
            .is_some());
    }

    #[test]
    fn thread_continuation_reserves_one_of_four_cache_breakpoints() {
        let mut body = json!({
            "thread":{"type":"continue","previous_message_id":"msg_one"},
            "tools":[{"name":"lookup","cache_control":{"type":"ephemeral"}}],
            "system":[{"type":"text","text":"system","cache_control":{"type":"ephemeral"}}],
            "messages":[
                {"role":"user","content":[{"type":"text","text":"old","cache_control":{"type":"ephemeral"}}]},
                {"role":"user","content":[{"type":"text","text":"new","cache_control":{"type":"ephemeral"}}]}
            ]
        });
        normalize_anthropic_cache_control(&mut body, false);
        assert_eq!(count(&body), 3);
        assert!(body.pointer("/tools/0/cache_control").is_some());
        assert!(body.pointer("/system/0/cache_control").is_some());
        assert!(body
            .pointer("/messages/1/content/0/cache_control")
            .is_some());
    }

    #[test]
    fn downgrades_one_hour_marker_after_five_minute_marker() {
        let mut body = json!({
            "system": [
                {"type":"text","text":"a","cache_control":{"type":"ephemeral"}},
                {"type":"text","text":"b","cache_control":{"type":"ephemeral","ttl":"1h"}}
            ]
        });
        normalize_anthropic_cache_control(&mut body, false);
        assert!(body.pointer("/system/1/cache_control/ttl").is_none());
    }

    #[test]
    fn injects_rolling_message_breakpoint_and_is_idempotent() {
        let mut body = json!({
            "system": [{"type":"text","text":"system"}],
            "messages": [
                {"role":"user","content":[{"type":"text","text":"old"}]},
                {"role":"assistant","content":[{"type":"text","text":"answer"}]},
                {"role":"user","content":[{"type":"text","text":"new"}]}
            ]
        });
        normalize_anthropic_cache_control(&mut body, true);
        let once = body.clone();
        normalize_anthropic_cache_control(&mut body, true);
        assert_eq!(body, once);
        assert!(body.pointer("/system/0/cache_control").is_some());
        assert!(body
            .pointer("/messages/2/content/0/cache_control")
            .is_some());
    }

    #[test]
    fn default_tool_breakpoint_skips_trailing_deferred_tools() {
        let mut body = json!({
            "tools": [
                {"name":"immediate","input_schema":{"type":"object"}},
                {"name":"later","defer_loading":true,"input_schema":{"type":"object"}},
                {"name":"custom_later","custom":{"defer_loading":true},"input_schema":{"type":"object"}}
            ],
            "messages": [{"role":"user","content":"find a tool"}]
        });
        normalize_anthropic_cache_control(&mut body, true);
        assert_eq!(
            body.pointer("/tools/0/cache_control/type"),
            Some(&json!("ephemeral"))
        );
        assert!(body.pointer("/tools/1/cache_control").is_none());
        assert!(body.pointer("/tools/2/cache_control").is_none());
    }

    #[test]
    fn all_deferred_tools_get_no_default_tool_breakpoint() {
        let mut body = json!({
            "tools": [
                {"name":"later","defer_loading":true},
                {"name":"custom_later","custom":{"defer_loading":true}}
            ],
            "messages": [{"role":"user","content":"find a tool"}]
        });
        normalize_anthropic_cache_control(&mut body, true);
        assert!(body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool.get("cache_control").is_none()));
        assert!(body
            .pointer("/messages/0/content/0/cache_control")
            .is_some());
    }

    #[test]
    fn reanchors_rolling_breakpoint_when_an_older_message_is_already_cached() {
        let mut body = json!({
            "system": [{"type":"text","text":"system"}],
            "messages": [
                {"role":"user","content":[{"type":"text","text":"old","cache_control":{"type":"ephemeral"}}]},
                {"role":"assistant","content":"answer"},
                {"role":"user","content":"new"}
            ]
        });
        normalize_anthropic_cache_control(&mut body, true);
        let once = body.clone();
        normalize_anthropic_cache_control(&mut body, true);
        assert_eq!(body, once);
        assert_eq!(
            body.pointer("/messages/2/content/0/text")
                .and_then(Value::as_str),
            Some("new")
        );
        assert!(body
            .pointer("/messages/2/content/0/cache_control")
            .is_some());
    }

    #[test]
    fn automatic_breakpoint_shares_the_budget_and_preserves_effective_ttls() {
        let long = json!({"type":"ephemeral","ttl":"1h"});
        for thread in [false, true] {
            let mut body = json!({
                "cache_control": long, "tools":[{"name":"lookup","cache_control":long},{"name":"later","defer_loading":true}],
                "system":[{"type":"text","text":"sys","cache_control":long}],
                "messages":[{"role":"user","content":[
                    {"type":"text","text":"one","cache_control":long},
                    {"type":"text","text":"two","cache_control":long},
                    {"type":"text","text":"last"}]}]
            });
            if thread {
                body["thread"] = json!({"type":"continue","previous_message_id":"msg_a"});
            }
            normalize_anthropic_cache_control(&mut body, true);
            assert_eq!(count(&body), 4 - usize::from(thread));
            assert_eq!(body["cache_control"], long);
            assert!(body.pointer("/tools/1/cache_control").is_none());
            assert!(body
                .pointer("/messages/0/content/2/cache_control")
                .is_none());
            let once = body.clone();
            normalize_anthropic_cache_control(&mut body, true);
            assert_eq!(body, once);
        }
        let mut body = json!({"cache_control":long,"messages":[{"role":"user","content":"hi"}]});
        assert!(has_extended_cache_ttl(&body));
        strip_extended_cache_ttls(&mut body);
        assert!(!has_extended_cache_ttl(&body));
        assert_eq!(body["cache_control"], ephemeral_cache_control());
    }

    #[test]
    fn explicit_final_ttl_and_earlier_short_breakpoints_apply_to_automatic_cache() {
        for (earlier, final_ttl, expected) in [
            ("1h", "1h", Some("1h")),
            ("1h", "5m", Some("5m")),
            ("5m", "1h", None),
        ] {
            let mut body = json!({"cache_control":{"type":"ephemeral","ttl":"1h"},
                "tools":[{"name":"immediate","cache_control":{"type":"ephemeral","ttl":earlier}},{"name":"deferred","defer_loading":true}],
                "messages":[{"role":"user","content":[{"type":"text","text":"last","cache_control":{"type":"ephemeral","ttl":final_ttl}}]}]});
            normalize_anthropic_cache_control(&mut body, true);
            assert_eq!(count(&body), 2);
            assert_eq!(
                body.pointer("/cache_control/ttl").and_then(Value::as_str),
                expected
            );
            assert_eq!(body["tools"][0]["cache_control"]["ttl"], earlier);
            assert!(body
                .pointer("/messages/0/content/0/cache_control")
                .is_none());
            let once = body.clone();
            normalize_anthropic_cache_control(&mut body, true);
            assert_eq!(body, once);
        }
    }

    #[test]
    fn automatic_cache_uses_the_last_cacheable_block_and_its_explicit_policy() {
        let mut body = json!({"cache_control":{"type":"ephemeral","ttl":"1h"},
            "system":[{"type":"text","text":"instructions","cache_control":{"type":"ephemeral","scope":"global"}},
                      {"type":"text","text":"  "}],
            "messages":[{"role":"user","content":[{"type":"text","text":" " }]}]});
        normalize_anthropic_cache_control(&mut body, true);
        assert_eq!(
            body["cache_control"],
            json!({"type":"ephemeral","scope":"global"})
        );
        assert_eq!(count(&body), 1);
        body.as_object_mut().unwrap().remove("cache_control");
        normalize_anthropic_cache_control(&mut body, true);
        assert_eq!(count(&body), 1);
        assert_eq!(
            body["system"][0]["cache_control"],
            ephemeral_cache_control()
        );
    }

    #[test]
    fn global_scope_uses_final_order_without_widening_or_losing_options() {
        let global =
            json!({"type":"ephemeral","scope":"global","ttl":"5m","evict_on_complete":true});
        let mut body = json!({
            "tools":[{"cache_control":global}],
            "system":[{"cache_control":{"type":"ephemeral","scope":"organization"}}],
            "messages":[{"role":"user","content":[{"type":"text","text":"a","cache_control":global},{"type":"text","text":"b"}]}],
            "cache_control":global
        });
        normalize_anthropic_cache_control(&mut body, true);
        assert_eq!(body["tools"][0]["cache_control"], global);
        assert_eq!(body["system"][0]["cache_control"]["scope"], "organization");
        for cc in [
            &body["messages"][0]["content"][0]["cache_control"],
            &body["cache_control"],
        ] {
            assert_eq!(
                cc,
                &json!({"type":"ephemeral","ttl":"5m","evict_on_complete":true})
            );
        }
        let once = body.clone();
        normalize_anthropic_cache_control(&mut body, true);
        assert_eq!(body, once);
        let mut protected = json!({"thread":{"type":"create"},"system":[{"type":"text","text":"s"}],
            "messages":[{"role":"user","content":"hi"},{"role":"assistant","content":[{"type":"text","text":"hello","cache_control":global}]}]});
        normalize_anthropic_cache_control(&mut protected, true);
        assert_eq!(
            protected["messages"][1]["content"][0]["cache_control"],
            global
        );
        assert_eq!(count(&protected), 1);
        protected["messages"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role":"user","content":"later"}));
        normalize_anthropic_cache_control(&mut protected, true);
        assert_eq!(
            protected["messages"][1]["content"][0]["cache_control"],
            global
        );
        assert_eq!(
            protected["messages"][2]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );
        assert_eq!(count(&protected), 2);
    }

    #[test]
    fn forced_tool_choice_removes_incompatible_thinking_state() {
        let mut body = json!({
            "tool_choice":{"type":"tool","name":"Read"},
            "thinking":{"type":"adaptive"},
            "context_management":{"edits":[]}
        });
        reconcile_forced_tool_choice(&mut body);
        assert!(body.get("thinking").is_none());
        assert!(body.get("context_management").is_none());
    }
}
