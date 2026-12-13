//! Local estimate only. Never used for admission, billing, or usage records.
use super::ProxyError;
use crate::domain::providers::runtime::RuntimeModelPolicy;
use axum::{
    http::HeaderValue,
    response::{IntoResponse, Response},
    Json,
};
use bytes::Bytes;
use serde_json::{json, Value};
use tokio::sync::Semaphore;

static WORKERS: Semaphore = Semaphore::const_new(2);

fn text_tokens(mut text: &str) -> usize {
    // Bound the cost of a single BPE run even for degenerate repeated input.
    let bpe = tiktoken_rs::o200k_base_singleton();
    let mut total = 0;
    while !text.is_empty() {
        let mut end = text.len().min(1024);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        total += bpe.count_ordinary(&text[..end]);
        text = &text[end..];
    }
    total
}

fn content_tokens(v: &Value) -> usize {
    match v {
        Value::Null => 0,
        Value::String(s) => text_tokens(s),
        Value::Array(a) => a.iter().map(content_tokens).sum(),
        Value::Object(o) => match v["type"].as_str() {
            Some("input_image" | "image_url" | "image") => {
                if v["detail"] == "low" {
                    85
                } else {
                    1024
                }
            }
            Some("input_file" | "document" | "input_audio") => 1024,
            Some("text" | "input_text" | "output_text") if v["text"].is_string() => {
                content_tokens(&v["text"])
            }
            _ => {
                3 + o
                    .iter()
                    .filter(|(k, _)| {
                        !matches!(
                            k.as_str(),
                            "id" | "cache_control"
                                | "encrypted_content"
                                | "encrypted_function_arguments"
                        )
                    })
                    .map(|(_, v)| content_tokens(v))
                    .sum::<usize>()
            }
        },
        _ => 1,
    }
}

fn estimate(request: &Value, messages: bool) -> Result<usize, ProxyError> {
    let input = if messages {
        &request["messages"]
    } else {
        &request["input"]
    };
    if !(input.is_array() || (!messages && input.is_string())) {
        return Err(ProxyError::bad_request(if messages {
            "messages must be an array"
        } else {
            "input must be a string or array"
        }));
    }
    if input.as_array().is_some_and(|items| {
        items.iter().any(|item| {
            !item.is_object()
                || (messages
                    && (item["role"].as_str().is_none()
                        || !(item["content"].is_array() || item["content"].is_string())))
        })
    }) {
        return Err(ProxyError::bad_request("invalid token count input item"));
    }
    if !request["tools"].is_null() && !request["tools"].is_array() {
        return Err(ProxyError::bad_request("tools must be an array"));
    }
    let mut tokens = 3
        + content_tokens(input)
        + content_tokens(&request[if messages { "system" } else { "instructions" }]);
    for extra in [
        request.get("tools"),
        request.get("tool_choice"),
        request.pointer("/text/format"),
        request.pointer("/output_config/format"),
    ]
    .into_iter()
    .flatten()
    .filter(|v| !v.is_null())
    {
        tokens += text_tokens(&extra.to_string());
    }
    Ok(tokens)
}

pub(crate) async fn response(
    body: Bytes,
    policy: &RuntimeModelPolicy,
    messages: bool,
) -> Result<Response, ProxyError> {
    let permit = WORKERS.try_acquire().map_err(|_| ProxyError {
        status: axum::http::StatusCode::TOO_MANY_REQUESTS,
        message: "local token estimator busy".into(),
    })?;
    let policy = policy.clone();
    let tokens = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let request: Value = serde_json::from_slice(&body)
            .map_err(|_| ProxyError::bad_request("invalid token count JSON"))?;
        ProxyError::check_requested_model(&policy, request.get("model").and_then(Value::as_str))?;
        estimate(&request, messages)
    })
    .await
    .map_err(|_| ProxyError::bad_gateway("local token estimator unavailable"))??;
    let mut value = json!({"input_tokens":tokens,"estimated":true,"estimation_method":"openai_o200k_base_local"});
    if !messages {
        value["object"] = json!("response.input_tokens");
    }
    let mut response = Json(value).into_response();
    response.headers_mut().insert(
        "x-tokenswitch-token-count",
        HeaderValue::from_static("estimated"),
    );
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codex_estimate_includes_schemas_messages_and_media_without_decoding_payloads() {
        let base = estimate(&json!({"input":"中文<|endoftext|>"}), false).unwrap();
        assert!(base > 3);
        assert!(estimate(&json!({"input":"中文<|endoftext|>","tools":[{"name":"read","parameters":{"type":"object"}}]}),false).unwrap()>base);
        assert!(estimate(&json!({"messages":[{"role":"user","content":[{"type":"image","source":{"data":"x".repeat(5000)}}]}]}),true).unwrap()>1024);
        assert_eq!(text_tokens("hello world"), 2);
        assert!(text_tokens(&"中文".repeat(600)) > 300);
        for invalid in [
            json!({}),
            json!({"input":42}),
            json!({"input":[null]}),
            json!({"input":"x","tools":{}}),
        ] {
            assert!(estimate(&invalid, false).is_err());
        }
        assert!(estimate(&json!({"messages":[{}]}), true).is_err());
    }
}
