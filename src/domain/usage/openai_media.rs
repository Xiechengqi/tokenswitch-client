//! Only walk typed Responses parts. Tool arguments, JSON strings, schemas,
//! metadata and arbitrary objects returned by a function are opaque.
use serde_json::Value;

pub(crate) fn parts(item: &Value) -> Option<&'static str> {
    match item["type"].as_str() {
        Some("message") | None => Some("content"),
        Some("function_call_output" | "custom_tool_call_output") => Some("output"),
        _ => None,
    }
}

pub(crate) fn contains(body: &Value, kind: &str) -> bool {
    body["input"].as_array().is_some_and(|items| {
        items.iter().any(|item| {
            item["type"] == kind
                || parts(item).is_some_and(|field| {
                    item[field]
                        .as_array()
                        .is_some_and(|parts| parts.iter().any(|p| p["type"] == kind))
                })
        })
    })
}
