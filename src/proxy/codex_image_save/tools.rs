//! One link per model response. A link can only be filled by a completed
//! upstream tool call. The next CLI request must echo that call and its result.
//! Keep fingerprints, never tool programs, results or local paths.
use super::{digest, Hash, Original, Summary};
use serde_json::Value;
use std::sync::OnceLock;

const MAX_RETURNS: usize = 6;
const MAX_HISTORY_BYTES: usize = 256 * 1024;

// Accounting for the allocated tree avoids scanning large strings in
// unrelated tool results while holding the receipt lock.
fn within_budget(items: &[Value]) -> bool {
    items.len() <= MAX_RETURNS * 6
        && items
            .iter()
            .try_fold(MAX_HISTORY_BYTES, |left, item| {
                left.checked_sub(crate::proxy::request_memory::retained_json_bytes(item))
            })
            .is_some()
}

#[derive(Debug, Default)]
pub(super) struct Step {
    count: usize,
    history: Hash,
    next: OnceLock<Expected>,
}

#[derive(Debug)]
struct Expected {
    call: Hash,
    parent: Option<Hash>,
}

fn call_key(item: &Value) -> Option<Hash> {
    let id = item["call_id"].as_str()?;
    if id.trim().is_empty()
        || id.len() > 512
        || !item["role"].is_null()
        || item.get("status").is_some_and(|s| s != "completed")
        || item
            .get("namespace")
            .is_some_and(|s| !s.is_null() && s != "functions")
    {
        return None;
    }
    let kind = item["type"].as_str()?;
    let name = item["name"].as_str();
    let args = match (kind, name) {
        ("custom_tool_call", Some("exec" | "exec_command" | "shell" | "shell_command")) => {
            item["input"].as_str()?;
            &item["input"]
        }
        ("function_call", Some("exec_command" | "shell" | "shell_command" | "write_stdin")) => {
            item["arguments"].as_str()?;
            &item["arguments"]
        }
        ("local_shell_call" | "shell_call", _) if item["action"].is_object() => &item["action"],
        _ => return None,
    };
    // Item IDs and internal metadata need not survive the CLI round trip.
    Some(digest(&(kind, name, id, args)))
}

fn auxiliary(item: &Value) -> bool {
    (item["type"] == "reasoning" && item["role"].is_null())
        || (item["type"] == "message"
            && item["role"] == "assistant"
            && item["phase"] == "commentary")
}

fn single_call(items: &[Value]) -> Option<Hash> {
    let (call, prefix) = items.split_last()?;
    if !prefix.iter().all(auxiliary) || !within_budget(items) {
        return None;
    }
    call_key(call)
}

impl Step {
    pub(super) fn waiting(&self) -> bool {
        self.next.get().is_some()
    }

    pub(super) fn returns(&self) -> usize {
        self.count
    }

    pub(super) fn matches_parent(&self, id: &str) -> bool {
        self.next
            .get()
            .is_some_and(|e| e.parent == Some(digest(&id)))
    }

    pub(super) fn observe(&self, response: &Value, output: &[Value], streamed: &[Value]) {
        if self.count >= MAX_RETURNS {
            return;
        }
        let Some(call) = single_call(output) else {
            return;
        };
        if !streamed.is_empty() && single_call(streamed) != Some(call) {
            return;
        }
        let parent = response["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 512)
            .map(|id| digest(&id));
        let _ = self.next.set(Expected { call, parent });
    }

    /// Accept exactly one new result. Previously accepted pairs must be
    /// unchanged and in order. Never evaluate or try to interpret shell/JS.
    pub(super) fn advance(&self, items: &[Value], file: &Original) -> Option<(Self, Summary)> {
        let expected = self.next.get()?;
        if !within_budget(items) {
            return None;
        }
        let mut rest = items;
        let mut history = Hash::default();
        let mut ids = [""; MAX_RETURNS];
        for index in 0..=self.count {
            while rest.first().is_some_and(auxiliary) {
                rest = &rest[1..];
            }
            let [call, result, tail @ ..] = rest else {
                return None;
            };
            let key = call_key(call)?;
            let id = call["call_id"].as_str()?;
            if ids[..index].contains(&id)
                || result["call_id"] != id
                || result["type"].as_str()?.strip_suffix("_output")? != call["type"].as_str()?
                || !result["role"].is_null()
            {
                return None;
            }
            ids[index] = id;
            let output = &result["output"];
            let failed = result.get("status").is_some_and(|s| s != "completed")
                || result["is_error"] == true
                || !result["error"].is_null();
            if (failed && index != self.count)
                || (!failed && !output.is_string() && !output.is_array() && !output.is_object())
            {
                return None;
            }
            let previous = history;
            history = digest(&(previous, key, output));
            if index == self.count {
                if !tail.is_empty() || previous != self.history || key != expected.call {
                    return None;
                }
                return Some((
                    Self {
                        count: index + 1,
                        history,
                        next: OnceLock::new(),
                    },
                    if failed {
                        Summary::Stopped
                    } else {
                        tool_result(output, file)
                    },
                ));
            }
            rest = tail;
        }
        None
    }
}

// A matching tool report ends the request for a write. It is not independent
// proof of a file on another machine and never produces a success message.
fn tool_result(output: &Value, file: &Original) -> Summary {
    let expected = hex::encode(file.sha256);
    let matches = |v: &Value| {
        v["sha256"] == expected
            && v["bytes"].as_u64() == Some(file.len as u64)
            && v["path"]
                .as_str()
                .is_some_and(|p| !p.trim().is_empty() && !p.contains(char::is_control))
    };
    let parse = |line: &str| {
        if line.len() > 8192 || !line.trim_start().starts_with('{') {
            return None;
        }
        serde_json::from_str::<Value>(line).ok()
    };
    // Codex's JS tool may print exec_command's envelope instead of its
    // stdout. Recognize one successful envelope, not arbitrary nested JSON.
    let mut mode = Summary::Pending;
    let mut inspect = |v: &Value| {
        let exit = v["exit_code"]
            .as_i64()
            .or_else(|| v["metadata"]["exit_code"].as_i64());
        if exit.is_some_and(|code| code != 0) || v["is_error"] == true || !v["error"].is_null() {
            mode = Summary::Stopped;
        } else if mode == Summary::Pending
            && (matches(v)
                || (exit == Some(0)
                    && v["output"].as_str().is_some_and(|stdout| {
                        stdout.lines().filter_map(parse).any(|line| matches(&line))
                    })))
        {
            mode = Summary::Reported;
        }
    };
    inspect(output);
    let parts = output
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["type"] == "input_text")
        .filter_map(|p| p["text"].as_str());
    for text in output.as_str().into_iter().chain(parts) {
        for line in text.lines().filter_map(parse) {
            inspect(&line);
        }
    }
    mode
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pair(n: usize) -> [Value; 2] {
        let id = format!("id-{n}");
        [
            json!({"type":"custom_tool_call","call_id":id,"name":"exec","input":"text(ALL_TOOLS.map(t=>t.name))\n"}),
            json!({"type":"custom_tool_call_output","call_id":id,"output":"tool list"}),
        ]
    }

    #[test]
    fn codex_chat_bridge_tool_history_requires_matching_order_and_readback() {
        let file = Original::new(b"test", "image/png");
        let first = Step::default();
        let mut history = pair(0).to_vec();
        let parent = json!({"id":"resp_a"});
        assert!(first.advance(&history, &file).is_none());
        first.observe(&parent, &history[..1], &history[..1]);
        assert!(first.matches_parent("resp_a"));
        assert!(!first.matches_parent("resp_b"));
        let (next, mode) = first.advance(&history, &file).unwrap();
        assert_eq!(mode, Summary::Pending);
        let write = json!({"type":"function_call","call_id":"write","name":"exec_command","arguments":"{}"});
        next.observe(&parent, std::slice::from_ref(&write), &[]);
        history.push(write);
        let report = json!({"path":"./image.png","bytes":4,"sha256":hex::encode(file.sha256)});
        for code in [0, 1] {
            let envelope = json!({"exit_code":code,"output":format!("{report}\n")});
            let parts = json!([{"type":"input_text","text":"Script completed\n"},
                {"type":"input_text","text":envelope.to_string()}]);
            assert_eq!(
                tool_result(&parts, &file),
                if code == 0 {
                    Summary::Reported
                } else {
                    Summary::Stopped
                }
            );
        }
        history.push(json!({"type":"function_call_output","call_id":"write",
            "output":[{"type":"input_text","text":format!("Output:\n{report}\n")}]}));
        assert_eq!(next.advance(&history, &file).unwrap().1, Summary::Reported);
        for (key, value) in [
            ("is_error", json!(true)),
            ("status", json!("failed")),
            ("error", json!("denied")),
        ] {
            let mut failed = history.clone();
            failed[3][key] = value;
            assert_eq!(next.advance(&failed, &file).unwrap().1, Summary::Stopped);
        }
        for (i, key, value) in [
            (0, "input", json!("tampered")),
            (1, "output", json!("changed")),
            (2, "arguments", json!("other")),
            (2, "call_id", json!("other")),
            (3, "type", json!("custom_tool_call_output")),
            (3, "call_id", json!("wrong")),
            (3, "role", json!("user")),
        ] {
            let mut changed = history.clone();
            changed[i][key] = value;
            assert!(next.advance(&changed, &file).is_none(), "{i} {key}");
        }
        for extra in [json!({"type":"message","role":"user"}), pair(0)[0].clone()] {
            let mut changed = history.clone();
            changed.insert(2, extra);
            assert!(next.advance(&changed, &file).is_none());
        }
        for (key, bad) in [
            ("bytes", json!(5)),
            ("sha256", json!("wrong")),
            ("path", json!("")),
        ] {
            let mut invalid = report.clone();
            invalid[key] = bad;
            assert_eq!(tool_result(&invalid, &file), Summary::Pending);
        }
    }

    #[test]
    fn codex_chat_bridge_tool_steps_stop_on_ambiguity_and_limits() {
        let file = Original::new(b"test", "image/png");
        let mut step = Step::default();
        let parent = json!({"id":"resp_a"});
        step.observe(&parent, &pair(0)[..1], &pair(1)[..1]);
        step.observe(&parent, &[pair(0)[0].clone(), pair(1)[0].clone()], &[]);
        step.observe(
            &parent,
            &[json!({"type":"custom_tool_call","name":"other","call_id":"id","input":"x"})],
            &[],
        );
        assert!(!step.waiting());
        let mut history = vec![];
        for n in 0..MAX_RETURNS {
            let pair = pair(n);
            step.observe(&parent, &pair[..1], &[]);
            history.extend(pair);
            let mut oversized = history.clone();
            oversized.last_mut().unwrap()["output"] = json!("x".repeat(MAX_HISTORY_BYTES));
            assert!(step.advance(&oversized, &file).is_none());
            step = step.advance(&history, &file).unwrap().0;
        }
        step.observe(&parent, &pair(MAX_RETURNS)[..1], &[]);
        assert!(!step.waiting());
    }
}
