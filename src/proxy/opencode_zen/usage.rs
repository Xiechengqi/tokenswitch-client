//! One accumulator per upstream generation. Normalize on the Zen boundary so
//! client frames, documents, logs and attempt evidence observe the same counters.
use super::ZenWire;
use crate::proxy::ProxyError;
use serde_json::Value;

#[derive(Default, Clone, Copy)]
pub(super) struct Counters {
    input: Option<u64>,
    output: Option<u64>,
    total: Option<u64>,
    read: Option<u64>,
    written: Option<u64>,
    reasoning: Option<u64>,
    five: Option<u64>,
    hour: Option<u64>,
}

// Only reviewed, static identifiers may reach the error or private diagnostics.
#[derive(Clone, Copy)]
enum Violation {
    Type(&'static str),
    Alias(&'static str),
    Cache,
    Reasoning,
    Total,
    Snapshot,
    Overflow,
}

impl Violation {
    fn error(self, wire: ZenWire, format: &str) -> ProxyError {
        let (reason, field) = match self {
            Self::Type(field) => ("field_type", field),
            Self::Alias(field) => ("alias_conflict", field),
            Self::Cache => ("cache_conflict", "cache"),
            Self::Reasoning => ("reasoning_exceeds_output", "reasoning"),
            Self::Total => ("total_conflict", "total"),
            Self::Snapshot => ("snapshot_conflict", "usage"),
            Self::Overflow => ("overflow", "usage"),
        };
        ProxyError::bad_gateway(format!("OpenCode Zen inconsistent or invalid usage counters; reason={reason}; field={field}; wire={wire:?}; format={format}"))
    }
}

fn take(u: &mut Value, keys: &[&'static str]) -> Result<Option<u64>, Violation> {
    let mut n = None;
    for k in keys {
        let (map, field) = match k.split_once('.') {
            Some((parent, field)) => {
                let Some(m) = u.get_mut(parent).filter(|v| !v.is_null()) else {
                    continue;
                };
                (m, field)
            }
            None => (&mut *u, *k),
        };
        if let Some(value) = map
            .as_object_mut()
            .ok_or(Violation::Type(keys[0]))?
            .remove(field)
        {
            let v = value.as_u64().ok_or(Violation::Type(keys[0]))?;
            if n.replace(v).is_some_and(|old| old != v) {
                return Err(Violation::Alias(keys[0]));
            }
        }
    }
    Ok(n)
}

fn project(u: &mut Value, key: &str, n: Option<u64>) {
    if let Some(n) = n {
        if let Some((parent, field)) = key.split_once('.') {
            u[parent][field] = n.into()
        } else {
            u[key] = n.into()
        }
    }
}

const INPUT: &[&str] = &[
    "prompt_tokens",
    "input_tokens",
    "inputTokens",
    "promptTokens",
];
const OUTPUT: &[&str] = &[
    "completion_tokens",
    "output_tokens",
    "completionTokens",
    "outputTokens",
];
pub(super) fn has_token_pair(u: &Value) -> bool {
    [INPUT, OUTPUT]
        .iter()
        .all(|keys| keys.iter().any(|k| u.get(*k).is_some_and(Value::is_u64)))
}

impl Counters {
    pub fn normalize(&mut self, wire: ZenWire, v: &mut Value) -> Result<(), ProxyError> {
        self.report(wire, v, "sse")
    }

    pub(super) fn report(
        &mut self,
        wire: ZenWire,
        v: &mut Value,
        format: &'static str,
    ) -> Result<(), ProxyError> {
        self.merge(wire, v)
            .map_err(|violation| violation.error(wire, format))
    }

    fn merge(&mut self, wire: ZenWire, v: &mut Value) -> Result<(), Violation> {
        let doc = match wire {
            ZenWire::Messages if v.pointer("/message/usage").is_some() => &mut v["message"],
            ZenWire::Responses if v.pointer("/response/usage").is_some() => &mut v["response"],
            _ => v,
        };
        let Some(u) = doc.get_mut("usage").filter(|u| !u.is_null()) else {
            return Ok(());
        };
        if !u.is_object() {
            return Err(Violation::Type("usage"));
        }
        let mut next = *self;
        let input = take(u, INPUT)?;
        let output = take(u, OUTPUT)?;
        let total = take(u, &["total_tokens", "totalTokens"])?;
        let read = take(
            u,
            &[
                "cache_read_tokens",
                "cacheReadTokens",
                "cached_tokens",
                "cachedTokens",
                "cache_read_input_tokens",
                "cacheReadInputTokens",
                "prompt_cache_hit_tokens",
                "prompt_tokens_details.cached_tokens",
                "input_tokens_details.cached_tokens",
            ],
        )?;
        let writes = take(
            u,
            &[
                "cache_write_tokens",
                "cacheWriteTokens",
                "cache_creation_input_tokens",
                "cacheCreationInputTokens",
                "cache_creation_tokens",
                "cacheCreationTokens",
                "cache_write_input_tokens",
                "cacheWriteInputTokens",
                "prompt_cache_write_tokens",
                "prompt_tokens_details.cache_write_tokens",
                "input_tokens_details.cache_write_tokens",
                "prompt_tokens_details.cache_creation_tokens",
                "prompt_tokens_details.cached_creation_tokens",
                "input_tokens_details.cache_creation_tokens",
            ],
        )?;
        let reasoning = take(
            u,
            &[
                "reasoning_tokens",
                "completion_tokens_details.reasoning_tokens",
                "output_tokens_details.reasoning_tokens",
            ],
        )?;
        next.input = next.input.max(input);
        next.output = next.output.max(output);
        next.read = next.read.max(read);
        next.reasoning = next.reasoning.max(reasoning);
        let five = take(u, &["cache_creation.ephemeral_5m_input_tokens"])?;
        let hour = take(u, &["cache_creation.ephemeral_1h_input_tokens"])?;
        // Reject contradictions within a single report before applying the
        // high-water marks. Later SSE frames may repeat smaller snapshots.
        let detail_floor = five
            .unwrap_or(0)
            .checked_add(hour.unwrap_or(0))
            .ok_or(Violation::Overflow)?;
        if writes.is_some_and(|n| {
            n < detail_floor || (five.is_some() && hour.is_some() && n != detail_floor)
        }) {
            return Err(Violation::Cache);
        }
        if output.zip(reasoning).is_some_and(|(n, r)| r > n) {
            return Err(Violation::Reasoning);
        }
        if wire != ZenWire::Messages {
            let reported_cache = read
                .unwrap_or(0)
                .checked_add(writes.unwrap_or(detail_floor))
                .ok_or(Violation::Overflow)?;
            if input.is_some_and(|n| reported_cache > n) {
                return Err(Violation::Cache);
            }
            if let Some((n, (i, o))) = total.zip(input.zip(output)) {
                if i.checked_add(o).ok_or(Violation::Overflow)? != n {
                    return Err(Violation::Total);
                }
            }
        }
        next.five = next.five.max(five);
        next.hour = next.hour.max(hour);
        let detail = next
            .five
            .zip(next.hour)
            .map(|(a, b)| a.checked_add(b).ok_or(Violation::Overflow))
            .transpose()?;
        next.written = next.written.max(writes).max(detail);
        let cache = next
            .read
            .unwrap_or(0)
            .checked_add(next.written.unwrap_or(0))
            .ok_or(Violation::Overflow)?;
        let exclusive = wire == ZenWire::Messages;
        if (!exclusive && next.input.is_some_and(|n| cache > n))
            || next.output.zip(next.reasoning).is_some_and(|(n, r)| r > n)
            || detail.zip(next.written).is_some_and(|(d, n)| d != n)
        {
            return Err(Violation::Snapshot);
        }
        next.total = next.total.max(total);
        if let Some((i, o)) = next.input.zip(next.output) {
            let actual = i
                .checked_add(o)
                .and_then(|v| v.checked_add(if exclusive { cache } else { 0 }))
                .ok_or(Violation::Overflow)?;
            if next.total.is_some_and(|n| n > actual) {
                return Err(Violation::Snapshot);
            }
            if next.total.is_some() {
                next.total = Some(actual)
            }
        }
        let (ik, ok, rk, wk, tk) = match wire {
            ZenWire::Chat => (
                "prompt_tokens",
                "completion_tokens",
                "prompt_tokens_details.cached_tokens",
                "prompt_tokens_details.cache_write_tokens",
                "completion_tokens_details.reasoning_tokens",
            ),
            ZenWire::Responses => (
                "input_tokens",
                "output_tokens",
                "input_tokens_details.cached_tokens",
                "input_tokens_details.cache_write_tokens",
                "output_tokens_details.reasoning_tokens",
            ),
            ZenWire::Messages => (
                "input_tokens",
                "output_tokens",
                "cache_read_input_tokens",
                "cache_creation_input_tokens",
                "reasoning_tokens",
            ),
        };
        project(u, ik, next.input);
        project(u, ok, next.output);
        project(u, rk, next.read);
        project(u, wk, next.written);
        project(u, tk, next.reasoning);
        project(u, "total_tokens", next.total);
        project(u, "cache_creation.ephemeral_5m_input_tokens", next.five);
        project(u, "cache_creation.ephemeral_1h_input_tokens", next.hour);
        for key in [
            "prompt_tokens_details",
            "input_tokens_details",
            "completion_tokens_details",
            "output_tokens_details",
        ] {
            if let Some(m) = u.get(key).filter(|v| !v.is_null()) {
                if !m.is_object()
                    || [
                        "audio_tokens",
                        "accepted_prediction_tokens",
                        "rejected_prediction_tokens",
                    ]
                    .iter()
                    .any(|k| m.get(*k).is_some_and(|v| !v.is_u64()))
                {
                    return Err(Violation::Type(key));
                }
            }
        }
        *self = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn zen_counters_accumulate_split_aliases_without_reset_or_double_count() {
        let mut c = Counters::default();
        let mut start = json!({"usage":{"promptTokens":11,"cached_tokens":5,"cacheCreationTokens":2,"completion_tokens":0}});
        c.normalize(ZenWire::Chat, &mut start).unwrap();
        let mut second = json!({"usage":{"output_tokens":7,"reasoning_tokens":3,"totalTokens":18}});
        c.normalize(ZenWire::Chat, &mut second).unwrap();
        let mut tail = json!({"usage":{"prompt_tokens":0,"completion_tokens":2,"total_tokens":2}});
        c.normalize(ZenWire::Chat, &mut tail).unwrap();
        assert_eq!(tail, second);
        assert_eq!(
            tail["usage"],
            json!({"prompt_tokens":11,"completion_tokens":7,"total_tokens":18,
            "prompt_tokens_details":{"cached_tokens":5,"cache_write_tokens":2},
            "completion_tokens_details":{"reasoning_tokens":3}})
        );
        let mut nested = json!({"response":{"usage":{"inputTokens":5,"output_tokens":2,"cache_read_input_tokens":3}}});
        Counters::default()
            .normalize(ZenWire::Responses, &mut nested)
            .unwrap();
        assert_eq!(
            nested["response"]["usage"]["input_tokens_details"]["cached_tokens"],
            3
        );
        let mut claude = json!({"message":{"usage":{"input_tokens":1,"cache_creation":{"ephemeral_5m_input_tokens":5,"ephemeral_1h_input_tokens":7}}}});
        Counters::default()
            .normalize(ZenWire::Messages, &mut claude)
            .unwrap();
        assert_eq!(
            claude["message"]["usage"]["cache_creation_input_tokens"],
            12
        );
    }
    #[test]
    fn zen_prior_highs_cannot_hide_contradictions_within_one_report() {
        let mut c = Counters::default();
        c.normalize(ZenWire::Chat, &mut json!({"usage":{"prompt_tokens":100,"completion_tokens":80,"cache_write_tokens":16}})).unwrap();
        for usage in [
            json!({"completion_tokens":2,"reasoning_tokens":3}),
            json!({"input_tokens":5,"cached_tokens":3,"cache_write_tokens":3}),
            json!({"cache_write_tokens":2,"cache_creation":{"ephemeral_5m_input_tokens":3}}),
            json!({"input_tokens":2,"cache_creation":{"ephemeral_1h_input_tokens":3}}),
        ] {
            assert!(c
                .normalize(ZenWire::Chat, &mut json!({"usage":usage}))
                .is_err());
        }
        let mut tail = json!({"usage":{"input_tokens":1,"output_tokens":1}});
        c.normalize(ZenWire::Chat, &mut tail).unwrap();
        assert_eq!(tail["usage"]["prompt_tokens"], 100);
        assert_eq!(tail["usage"]["completion_tokens"], 80);
        assert!(tail["usage"]["completion_tokens_details"].is_null());
    }

    #[test]
    fn zen_counters_reject_conflicts_overflow_and_invalid_cache_values() {
        for usage in [
            json!({"prompt_tokens":1,"input_tokens":2}),
            json!({"completion_tokens":-1}),
            json!({"input_tokens":u64::MAX,"output_tokens":1}),
            json!({"input_tokens":3,"cached_tokens":4}),
            json!({"prompt_tokens_details":"oops"}),
            json!({"completion_tokens":0,"reasoning_tokens":1}),
            json!({"completion_tokens":0,"prompt_tokens":1,"total_tokens":3}),
            json!({"completion_tokens":1,"prompt_tokens":2,"total_tokens":1}),
            json!({"cache_creation_input_tokens":1,"cache_creation":{"ephemeral_5m_input_tokens":1,"ephemeral_1h_input_tokens":1}}),
        ] {
            assert!(Counters::default()
                .normalize(ZenWire::Chat, &mut json!({"usage":usage}))
                .is_err());
        }
    }

    #[test]
    fn zen_diagnostics_are_bounded_and_distinguish_stale_usage_from_a_contradiction() {
        for (usage, reason) in [
            (json!({"input_tokens":"sensitive"}), "field_type"),
            (
                json!({"input_tokens":5,"prompt_tokens":6}),
                "alias_conflict",
            ),
            (
                json!({"cached_tokens":3,"prompt_tokens":2}),
                "cache_conflict",
            ),
            (
                json!({"reasoning_tokens":2,"completion_tokens":1}),
                "reasoning_exceeds_output",
            ),
            (
                json!({"input_tokens":10,"output_tokens":2,"total_tokens":11}),
                "total_conflict",
            ),
            (
                json!({"input_tokens":u64::MAX,"output_tokens":1}),
                "overflow",
            ),
        ] {
            let error = Counters::default()
                .normalize(ZenWire::Chat, &mut json!({"usage":usage}))
                .unwrap_err();
            assert!(error.message.contains(reason) && !error.message.contains("sensitive"));
        }
        let mut c = Counters::default();
        c.normalize(
            ZenWire::Chat,
            &mut json!({"usage":{"input_tokens":10,"output_tokens":2}}),
        )
        .unwrap();
        let mut stale = json!({"usage":{"total_tokens":11}});
        c.normalize(ZenWire::Chat, &mut stale).unwrap();
        assert_eq!(stale["usage"]["total_tokens"], 12);
        let err = c
            .normalize(ZenWire::Chat, &mut json!({"usage":{"total_tokens":13}}))
            .unwrap_err();
        assert!(err.message.contains("snapshot_conflict"));
    }
}
