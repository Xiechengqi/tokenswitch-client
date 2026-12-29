//! Only Token Market uses these bounds for non-subscription resource debits.
//! A server tool declaration or an error block is not a successful search.
use super::ResourceUsage;
use serde_json::Value;

pub(crate) const MESSAGES: &str = "tool.web_search/token-market-v1";
pub(crate) const RESPONSES: &str = "tool.web_search/codex-v1/http/web_search";

#[derive(Clone, Debug, Default)]
pub(super) struct Results {
    reported: u64,
    ids: std::collections::BTreeSet<String>,
}
impl Results {
    pub(super) fn observe(&mut self, event: &Value, root: &Value) -> Option<u64> {
        let count = root
            .pointer("/usage/server_tool_use/web_search_requests")
            .and_then(Value::as_u64);
        self.reported = self.reported.max(count.unwrap_or_default());
        for b in root["content"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(event.get("content_block"))
        {
            if b["type"] == "web_search_tool_result"
                && b["content"].is_array()
                && self.ids.len() < 5
            {
                if let Some(id) = b["tool_use_id"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 200)
                {
                    self.ids.insert(id.to_owned());
                }
            }
        }
        (count.is_some() || !self.ids.is_empty())
            .then_some(self.reported.min(self.ids.len() as u64))
    }
}

pub(crate) fn quantity(key: &str, usage: Option<&ResourceUsage>, bound: u64) -> Option<u64> {
    matches!(key, MESSAGES | RESPONSES).then(|| {
        usage
            .and_then(|r| r.codex_receipt.as_ref())
            .and_then(|r| r.search_actions)
            .unwrap_or(0)
            .min(bound)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::usage::value_pricing::{price_resources, ResourceUsageObserver};
    use serde_json::json;
    #[test]
    fn quota_uses_completed_searches_and_the_published_rate() {
        for (key, doc) in [
            (
                MESSAGES,
                json!({"content":[
            {"type":"web_search_tool_result","tool_use_id":"a","content":[]},
            {"type":"web_search_tool_result","tool_use_id":"b","content":{"type":"web_search_tool_result_error"}}],
            "usage":{"server_tool_use":{"web_search_requests":2}}}),
            ),
            (
                RESPONSES,
                json!({"output":[{"type":"web_search_call","id":"a","status":"completed","action":{"type":"search"}},
                {"type":"web_search_call","id":"b","status":"completed","action":{"type":"open_page"}}]}),
            ),
        ] {
            let mut obs = ResourceUsageObserver::default();
            obs.observe(&doc);
            obs.observe(&doc);
            let n = quantity(key, obs.usage().as_ref(), 5).unwrap();
            assert_eq!(n, 1);
            let rate = if key == MESSAGES {
                "tool.web_search"
            } else {
                key
            };
            assert_eq!(
                price_resources(
                    &[(rate.into(), "30000000000".into())].into(),
                    &[(key.into(), n)].into()
                )
                .unwrap(),
                30_000_000_000
            );
        }
        assert_eq!(quantity(MESSAGES, None, 5), Some(0));
    }
}
