mod claude_tool_name_wire_tests {
    use super::chat_http_tests::{protocol_fixture_with_models, send};
    use super::*;
    use crate::domain::providers::registry::UpstreamProtocol;

    const MODEL: &str = "fixture-model";

    fn long_tool_name() -> String {
        let name = format!("mcp__{}__parallel_lookup", "x".repeat(68));
        assert_eq!(name.chars().count(), 90);
        name
    }

    fn claude_request(long: &str, stream: bool, with_history: bool) -> Value {
        let mut messages = vec![json!({"role":"user","content":"run the tools"})];
        if with_history {
            messages.push(json!({"role":"assistant","content":[
                {"type":"tool_use","id":"hist_a","name":long,"input":{"part":1}},
                {"type":"tool_use","id":"hist_b","name":long,"input":{"part":2}}
            ]}));
            messages.push(json!({"role":"user","content":[
                {"type":"tool_result","tool_use_id":"hist_a","content":"one"},
                {"type":"tool_result","tool_use_id":"hist_b","content":"two"}
            ]}));
        }
        json!({
            "model": MODEL,
            "max_tokens": 128,
            "stream": stream,
            "messages": messages,
            "tools": [{"name": long, "input_schema": {"type":"object","properties":{"part":{"type":"integer"}}}}]
        })
    }

    fn upstream_wire_name(body: &Value, protocol: UpstreamProtocol) -> &str {
        match protocol {
            UpstreamProtocol::OpenAiChat => body["tools"][0]["function"]["name"].as_str().unwrap(),
            UpstreamProtocol::OpenAiResponses => body["tools"][0]["name"].as_str().unwrap(),
            _ => unreachable!(),
        }
    }

    fn parallel_tool_values(name: &str) -> Vec<Value> {
        [
            ("call_a", "{\"part\":1}"),
            ("call_b", "{\"part\":2}"),
        ]
        .into_iter()
        .map(|(id, arguments)| {
            json!({"type":"function_call","call_id":id,"name":name,"arguments":arguments})
        })
        .collect()
    }

    fn reply(protocol: UpstreamProtocol, stream: bool, body: &Value) -> Response {
        let wire = upstream_wire_name(body, protocol).to_string();
        if !stream {
            return match protocol {
                UpstreamProtocol::OpenAiChat => axum::Json(json!({
                    "id":"chatcmpl_tools","object":"chat.completion","created":1,"model":MODEL,
                    "choices":[{"index":0,"message":{"role":"assistant","content":null,"tool_calls":[
                        {"id":"call_a","type":"function","function":{"name":wire,"arguments":"{\"part\":1}"}},
                        {"id":"call_b","type":"function","function":{"name":wire,"arguments":"{\"part\":2}"}}
                    ]},"finish_reason":"tool_calls"}],
                    "usage":{"prompt_tokens":8,"completion_tokens":3,"total_tokens":11}
                }))
                .into_response(),
                UpstreamProtocol::OpenAiResponses => axum::Json(json!({
                    "id":"resp_tools","object":"response","created_at":1,"model":MODEL,"status":"completed",
                    "output": parallel_tool_values(&wire),
                    "usage":{"input_tokens":8,"output_tokens":3,"total_tokens":11}
                }))
                .into_response(),
                _ => unreachable!(),
            };
        }
        let sse = match protocol {
            UpstreamProtocol::OpenAiChat => {
                let first = json!({"id":"chatcmpl_tools","object":"chat.completion.chunk","created":1,"model":MODEL,"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[
                    {"index":0,"id":"call_a","type":"function","function":{"name":wire,"arguments":"{\"part\":"}},
                    {"index":1,"id":"call_b","type":"function","function":{"name":wire,"arguments":"{\"part\":"}}
                ]},"finish_reason":null}]});
                let second = json!({"id":"chatcmpl_tools","object":"chat.completion.chunk","created":1,"model":MODEL,"choices":[{"index":0,"delta":{"tool_calls":[
                    {"index":0,"function":{"arguments":"1}"}},
                    {"index":1,"function":{"arguments":"2}"}}
                ]},"finish_reason":null}]});
                let finish = json!({"id":"chatcmpl_tools","object":"chat.completion.chunk","created":1,"model":MODEL,"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":8,"completion_tokens":3,"total_tokens":11}});
                format!("data: {first}\n\ndata: {second}\n\ndata: {finish}\n\ndata: [DONE]\n\n")
            }
            UpstreamProtocol::OpenAiResponses => {
                let created = json!({"type":"response.created","response":{"id":"resp_tools","model":MODEL,"status":"in_progress"}});
                let mut events = vec![created];
                for (index, (call_id, part)) in
                    [("call_a", 1), ("call_b", 2)].into_iter().enumerate()
                {
                    events.push(json!({"type":"response.output_item.added","output_index":index,"item":{"type":"function_call","call_id":call_id,"name":wire,"arguments":""}}));
                    events.push(json!({"type":"response.function_call_arguments.delta","output_index":index,"delta":format!("{{\"part\":{part}}}")}));
                    events.push(json!({"type":"response.output_item.done","output_index":index,"item":{"type":"function_call","call_id":call_id,"name":wire,"arguments":format!("{{\"part\":{part}}}")}}));
                }
                events.push(json!({"type":"response.completed","response":{"id":"resp_tools","model":MODEL,"status":"completed","output":parallel_tool_values(&wire),"usage":{"input_tokens":8,"output_tokens":3,"total_tokens":11}}}));
                events
                    .into_iter()
                    .map(|event| format!("data: {event}\n\n"))
                    .collect::<String>()
            }
            _ => unreachable!(),
        };
        ([(CONTENT_TYPE, "text/event-stream")], sse).into_response()
    }

    fn assert_parallel_original_names(bytes: &[u8], stream: bool, long: &str) {
        if stream {
            let events = r8_sse_payloads(bytes);
            let names = events
                .iter()
                .filter(|event| event["type"] == "content_block_start")
                .filter(|event| event["content_block"]["type"] == "tool_use")
                .map(|event| event["content_block"]["name"].clone())
                .collect::<Vec<_>>();
            assert_eq!(names, vec![json!(long), json!(long)]);
        } else {
            let body: Value = serde_json::from_slice(bytes).unwrap();
            let names = body["content"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|block| block["type"] == "tool_use")
                .map(|block| block["name"].clone())
                .collect::<Vec<_>>();
            assert_eq!(names, vec![json!(long), json!(long)]);
        }
    }

    fn history_call_names(body: &Value, protocol: UpstreamProtocol) -> Vec<String> {
        match protocol {
            UpstreamProtocol::OpenAiChat => body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|message| message["tool_calls"].as_array().into_iter().flatten())
                .map(|call| call["function"]["name"].as_str().unwrap().to_string())
                .collect(),
            UpstreamProtocol::OpenAiResponses => body["input"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|item| item["type"] == "function_call")
                .map(|item| item["name"].as_str().unwrap().to_string())
                .collect(),
            _ => unreachable!(),
        }
    }

    #[tokio::test]
    async fn generic_chat_and_responses_restore_parallel_long_tool_names_end_to_end() {
        let long = long_tool_name();
        for protocol in [
            UpstreamProtocol::OpenAiChat,
            UpstreamProtocol::OpenAiResponses,
        ] {
            for stream in [false, true] {
                let label = format!("{protocol:?} stream={stream}");
                let (state, seen, server) = protocol_fixture_with_models(
                    ProxyRoute::ClaudeMessages,
                    protocol,
                    json!([MODEL]),
                    move |body| reply(protocol, stream, body),
                )
                .await;
                let first = send(
                    &state,
                    ProxyRoute::ClaudeMessages,
                    claude_request(&long, stream, false),
                    None,
                )
                .await;
                assert_eq!(first.status(), StatusCode::OK, "{label}");
                let first_bytes = collect_response_body(first).await;
                assert_parallel_original_names(&first_bytes, stream, &long);

                let second = send(
                    &state,
                    ProxyRoute::ClaudeMessages,
                    claude_request(&long, stream, true),
                    None,
                )
                .await;
                assert_eq!(second.status(), StatusCode::OK, "{label}");
                drop(collect_response_body(second).await);

                let requests = seen.lock().unwrap().clone();
                assert_eq!(requests.len(), 2, "{label}");
                let wire = upstream_wire_name(&requests[0], protocol).to_string();
                assert_ne!(wire, long, "{label}");
                assert!(wire.chars().count() <= 64, "{label}: {wire}");
                assert!(!requests[0].to_string().contains(&long), "{label}");
                assert_eq!(upstream_wire_name(&requests[1], protocol), wire, "{label}");
                assert_eq!(
                    history_call_names(&requests[1], protocol),
                    vec![wire.clone(), wire.clone()],
                    "{label}: {}",
                    requests[1]
                );
                assert!(!requests[1].to_string().contains(&long), "{label}");
                server.abort();
            }
        }
    }
}
