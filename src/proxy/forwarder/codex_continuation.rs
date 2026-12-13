//! Codex OAuth has no portable server-side parent reference. A cached tool
//! snapshot is valid only in its original credential and Share scope.
use super::*;
use std::collections::BTreeMap;

pub(super) fn has_parent(body: &Value) -> Result<bool, ProxyError> {
    match body.get("previous_response_id") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::String(id)) if !id.is_empty() && id.trim() == id && id.len() <= 512 => Ok(true),
        _ => Err(ProxyError::bad_request("invalid previous_response_id")),
    }
}

fn identity(item: &Value) -> Option<(&str, &str, bool)> {
    let kind = item["type"].as_str()?;
    let id = opaque_nonblank_call_id(item)?;
    if codex_tool_call_context_type(kind) {
        Some((id, kind, false))
    } else {
        Some((id, codex_tool_call_type_for_output(kind)?, true))
    }
}

pub(super) fn merge(body: &mut Value, mut cached: Vec<Value>) -> Result<(), ProxyError> {
    super::super::codex_compaction::normalize_string_input(body);
    let Some(Value::Array(current)) = body.get_mut("input") else {
        return Err(ProxyError::bad_request(
            "a continuation requires string or array input",
        ));
    };
    let conflict = ProxyError::codex_parent_unavailable;
    let mut kinds = BTreeMap::new();
    let mut previous = BTreeSet::new();
    let mut new = BTreeSet::new();

    for (items, keys) in [(&cached, &mut previous), (&*current, &mut new)] {
        for item in items {
            let Some((id, kind, output)) = identity(item) else {
                continue;
            };
            if kinds.insert(id, kind).is_some_and(|old| old != kind) || !keys.insert((id, output)) {
                return Err(conflict());
            }
        }
    }
    let overlap = !new.is_disjoint(&previous);
    // A partially replayed prefix cannot safely be spliced with the cached
    // suffix. Compare only portable items, excluding upstream-only identifiers.
    if overlap {
        let mut replay = current.iter().filter_map(replayable_cached_input_item);
        if !cached
            .iter()
            .all(|item| replay.next().as_ref() == Some(item))
        {
            return Err(conflict());
        }
    } else {
        cached.append(current);
        *current = cached;
    }
    if requires_previous_response_tool_context(body) {
        return Err(conflict());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_replay_preserves_input_and_rejects_ambiguous_tool_history() {
        let call = json!({"type":"function_call","call_id":"a","name":"read","arguments":"{}"});
        let output = json!({"type":"function_call_output","call_id":"a","output":"ok"});
        let history = vec![call.clone(), output.clone()];
        let mut body = json!({"input":"继续分析"});
        merge(&mut body, history.clone()).unwrap();
        assert_eq!(body["input"][2]["content"][0]["text"], "继续分析");
        let named = json!({"type":"function_call_output","name":"read","output":"ok"});
        let mut with_named = json!({"input":[named]});
        merge(&mut with_named, history.clone()).unwrap();
        assert_eq!(with_named["input"][2], named);
        let mut again = body.clone();
        merge(&mut again, history.clone()).unwrap();
        assert_eq!(again, body);
        for input in [
            json!([call]),
            json!([output]),
            json!([{"type":"function_call_output","output":"x"}]),
            json!([{"type":"function_call_output","call_id":"b","output":"x"},{"type":"function_call","call_id":"b"}]),
            json!([call, call, output]),
            json!([{"type":"custom_tool_call","call_id":"a"}]),
            json!([{"type":"function_call","call_id":"a","name":"write"},output]),
            json!([{"type":"function_call_output","call_id":"b","output":"ok"}]),
        ] {
            assert_eq!(
                merge(&mut json!({"input":input}), history.clone())
                    .unwrap_err()
                    .error_code(),
                "previous_response_not_found"
            );
        }
    }
}
