use super::{BTreeMap, BTreeSet, Value};
use crate::proxy::grok::HostedSearchTools;

/// Indexes are local to one response. Never guess which parallel call an
/// unlabelled fragment belongs to. Keep tombstones until the response ends.
#[derive(Debug, Default)]
pub(super) struct GrokCalls {
    ids: BTreeMap<(bool, String), i64>,
    used: BTreeSet<i64>,
    identified: BTreeSet<(i64, bool)>,
    wire_indices: BTreeMap<i64, i64>,
    assigned: BTreeSet<i64>,
    pub(super) overflow: bool,
    hosted: BTreeMap<i64, (&'static str, String)>,
    finished: BTreeSet<i64>,
    args_done: BTreeSet<i64>,
    next: i64,
}

impl GrokCalls {
    pub(super) fn retained_bytes(&self) -> usize {
        let nodes = self.ids.len()
            + self.used.len()
            + self.identified.len()
            + self.wire_indices.len()
            + self.assigned.len()
            + self.hosted.len()
            + self.finished.len()
            + self.args_done.len();
        let bytes = self
            .ids
            .keys()
            .fold(nodes.saturating_mul(80), |sum, (_, id)| {
                sum.saturating_add(id.capacity())
            });
        self.hosted
            .values()
            .fold(bytes, |n, (_, id)| n.saturating_add(id.capacity()))
    }

    pub(super) fn item_index(&self, item: &Value) -> Option<i64> {
        let find =
            |is_call: bool, id: &Value| self.ids.get(&(is_call, id.as_str()?.to_string())).copied();
        match (find(false, &item["id"]), find(true, &item["call_id"])) {
            (Some(a), Some(b)) if a != b => None,
            (a, b) => a.or(b),
        }
    }

    pub(super) fn native_items(&self, event: &mut Value, tools: HostedSearchTools) -> bool {
        let mut changed = false;
        let index = event["output_index"].as_i64();
        crate::proxy::grok::compat::each_item(event, |item| {
            if !matches!(
                item["type"].as_str(),
                Some("function_call" | "custom_tool_call")
            ) {
                return;
            }
            let known = self
                .item_index(item)
                .or(index)
                .and_then(|n| self.hosted.get(&n));
            changed |= crate::proxy::grok::compat::restore_hosted_item(
                item,
                tools,
                known.map(|(kind, id)| (*kind, id.as_str())),
            );
        });
        changed
    }

    pub(super) fn normalize(&mut self, event: &mut Value, tools: HostedSearchTools) -> bool {
        self.normalize_for(event, tools, false)
    }

    // Only the Messages bridge consumes internal fragments for a search query.
    pub(super) fn normalize_for(
        &mut self,
        event: &mut Value,
        tools: HostedSearchTools,
        search_query: bool,
    ) -> bool {
        let kind = event["type"].as_str().unwrap_or_default();
        let item_event = matches!(
            kind,
            "response.output_item.added" | "response.output_item.done"
        );
        let fragment = matches!(
            kind,
            "response.function_call_arguments.delta"
                | "response.function_call_arguments.done"
                | "response.custom_tool_call_input.delta"
                | "response.custom_tool_call_input.done"
        );
        if !item_event && !fragment {
            return true;
        }
        let item = &event["item"];
        let index = event["output_index"]
            .as_i64()
            .filter(|i| *i >= 0 && *i < i64::MAX);
        if !event["output_index"].is_null() && index.is_none() {
            return false;
        }
        let mut found = index.and_then(|i| self.wire_indices.get(&i).copied());
        let mut keys = Vec::new();
        for (is_call, outer, inner) in [
            (false, &event["item_id"], &item["id"]),
            (true, &event["call_id"], &item["call_id"]),
        ] {
            let outer = outer.as_str().filter(|s| !s.is_empty());
            let inner = inner.as_str().filter(|s| !s.is_empty());
            if outer.is_some() && inner.is_some() && outer != inner {
                return false;
            }
            let Some(id) = outer.or(inner) else { continue };
            if id.len() > 1024 {
                self.overflow = true;
                return false;
            }
            let key = (is_call, id.to_owned());
            if let Some(&n) = self.ids.get(&key) {
                if found.is_some_and(|prev| prev != n) {
                    return false;
                }
                found = Some(n);
            }
            keys.push(key);
        }
        let n = match (found, index) {
            (Some(n), _) => n,
            (_, Some(n)) => n,
            _ if item_event => self.next,
            _ => return false,
        };
        if self.finished.contains(&n) || (fragment && !self.used.contains(&n)) {
            return false;
        }
        if !self.used.contains(&n) && self.used.len() >= 4096 {
            self.overflow = true;
            return false;
        }
        if keys
            .iter()
            .any(|key| self.identified.contains(&(n, key.0)) && self.ids.get(key) != Some(&n))
        {
            return false;
        }
        if let Some(i) = index {
            if self.assigned.contains(&n) && self.wire_indices.get(&i) != Some(&n)
                || i != n && self.used.contains(&i)
            {
                return false;
            }
            self.wire_indices.insert(i, n);
            self.assigned.insert(n);
        }
        let existed = !self.used.insert(n);
        while self.used.contains(&self.next) || self.wire_indices.contains_key(&self.next) {
            self.next += 1;
        }
        for key in keys {
            self.identified.insert((n, key.0));
            self.ids.insert(key, n);
        }
        if existed && kind == "response.output_item.added" {
            return false;
        }
        if item_event {
            if let Some(kind) = tools.kind(item) {
                let id = item["call_id"]
                    .as_str()
                    .or_else(|| item["id"].as_str())
                    .unwrap_or_default();
                self.hosted
                    .entry(n)
                    .or_insert_with(|| (kind, id.to_owned()));
            }
        }
        if kind == "response.output_item.done" {
            self.finished.insert(n);
        }
        if fragment
            && ((!search_query && self.hosted.contains_key(&n)) || self.args_done.contains(&n))
        {
            return false;
        }
        if fragment && kind.ends_with(".done") {
            self.args_done.insert(n);
        }
        event["output_index"] = Value::from(n);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::FramePayloadExt;
    use super::super::{transforms, GrokResponsesToolsState};
    use serde_json::json;

    #[test]
    fn grok_parallel_missing_indices_are_correlated_and_done_is_idempotent() {
        let ctx =
            transforms::responses_tool_context(&json!({"tools":[{"type":"custom","name":"exec"}]}));
        let mut state = GrokResponsesToolsState::new(ctx);
        let initial = state.retained_bytes();
        for (index, id) in ["a", "b"].into_iter().enumerate() {
            let out=state.transform(&json!({"type":"response.output_item.added","item":{"id":id,"type":"function_call","call_id":format!("c{id}"),"name":"exec"}}));
            assert_eq!(out[0].payload_json()["output_index"], index);
        }
        assert!(state.retained_bytes() > initial);
        assert!(state.transform(&json!({"type":"response.function_call_arguments.delta","item_id":"b","output_index":0,"delta":"bad"})).is_empty());
        for id in ["b", "a"] {
            let c = format!("c{id}");
            state.transform(&json!({"type":"response.function_call_arguments.delta","call_id":c,"delta":json!({"input":id}).to_string()}));
            let done = json!({"type":"response.function_call_arguments.done","item_id":id});
            assert_eq!(state.transform(&done)[0].payload_json()["delta"], id);
            assert!(state.transform(&done).is_empty());
            let item = json!({"type":"response.output_item.done","item":{"id":id,"call_id":c,"name":"exec","type":"function_call"}});
            assert_eq!(
                state.transform(&item)[0].payload_json()["item"]["input"],
                id
            );
            assert!(state.transform(&item).is_empty());
        }
        state.transform(
            &json!({"type":"response.completed","response":{"status":"completed","output":[]}}),
        );
        assert_eq!(state.retained_bytes(), initial);
    }
}
