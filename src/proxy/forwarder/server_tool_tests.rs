mod server_tool_tests {
    use super::chat_http_tests::{protocol_fixture_with_models, send};
    use super::*;
    use crate::domain::providers::registry::UpstreamProtocol;

    const MODEL: &str = "fixture-model";

    async fn fixture(
        route: ProxyRoute,
        protocol: UpstreamProtocol,
    ) -> (
        ServerState,
        Arc<StdMutex<Vec<Value>>>,
        tokio::task::JoinHandle<()>,
    ) {
        protocol_fixture_with_models(route, protocol, json!([MODEL]), move |body| {
            let (json, sse) = protocol_reply(match protocol {
                UpstreamProtocol::AnthropicMessages => "/v1/messages",
                UpstreamProtocol::OpenAiResponses => "/v1/responses",
                UpstreamProtocol::GeminiNative => "/v1beta/models/fixture-model:generateContent",
                _ => "/v1/chat/completions",
            });
            if body["stream"] == true {
                ([(CONTENT_TYPE, "text/event-stream")], sse).into_response()
            } else {
                axum::Json(json).into_response()
            }
        })
        .await
    }

    fn request(route: ProxyRoute, stream: bool, fields: Value) -> (Option<String>, Value) {
        let (path, body) = r5_timing_input(route, MODEL, stream);
        let mut body: Value = serde_json::from_slice(&body).unwrap();
        body.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        (path, body)
    }

    /// The body that reaches the upstream.
    async fn sent(
        state: &ServerState,
        seen: &StdMutex<Vec<Value>>,
        route: ProxyRoute,
        stream: bool,
        fields: Value,
    ) -> Value {
        let (path, body) = request(route, stream, fields);
        let response = send(state, route, body, path).await;
        assert_eq!(response.status(), StatusCode::OK);
        collect_response_body(response).await;
        let mut seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        seen.pop().unwrap()
    }

    async fn refused(
        state: &ServerState,
        route: ProxyRoute,
        stream: bool,
        fields: Value,
    ) -> ProxyError {
        let (path, body) = request(route, stream, fields);
        forward(
            state.clone(),
            route,
            path,
            test_share_headers("chat-share"),
            Bytes::from(body.to_string()),
        )
        .await
        .expect_err("a server tool the upstream lacks")
    }

    fn read_file() -> Value {
        json!({"name":"read_file","description":"Read a file","input_schema":{
            "type":"object","properties":{"path":{"type":"string"}},"required":["path"]}})
    }

    #[tokio::test]
    async fn claude_chat_upstreams_never_receive_an_empty_search_function() {
        let route = ProxyRoute::ClaudeMessages;
        let (state, seen, server) = fixture(route, UpstreamProtocol::OpenAiChat).await;
        let search = json!({"type":"web_search_20250305","name":"web_search","max_uses":8});
        for stream in [false, true] {
            for fields in [
                json!({"tools":[search]}),
                json!({"tools":[search],"tool_choice":{"type":"tool","name":"web_search"}}),
                json!({"tools":[search, read_file()],"tool_choice":{"type":"tool","name":"web_search"}}),
            ] {
                let error = refused(&state, route, stream, fields).await;
                assert_eq!(error.status, StatusCode::BAD_REQUEST);
                assert_eq!(error.error_code(), "web_search_unsupported");
                assert!(seen.lock().unwrap().is_empty());
                assert!(!state.share_in_flight.has_in_flight("chat-share"));
            }
            for (choice, expected) in [("auto", "auto"), ("any", "required")] {
                let choice = json!({"type":choice});
                let mixed = sent(
                    &state,
                    &seen,
                    route,
                    stream,
                    json!({"tools":[search, read_file()],"tool_choice":choice}),
                )
                .await;
                let plain = sent(
                    &state,
                    &seen,
                    route,
                    stream,
                    json!({"tools":[read_file()],"tool_choice":choice}),
                )
                .await;
                assert_eq!(mixed.to_string(), plain.to_string());
                assert_eq!(mixed["tool_choice"], expected);
            }
            // The client's own search is an ordinary function.
            let own = json!({"name":"web_search","description":"My search","input_schema":{
                "type":"object","properties":{"query":{"type":"string"}},"required":["query"]}});
            let body = sent(&state, &seen, route, stream, json!({"tools":[own]})).await;
            assert_eq!(
                body["tools"],
                json!([{"type":"function","function":{"name":"web_search","description":"My search",
                    "parameters":own["input_schema"]}}])
            );
        }
        server.abort();
    }

    #[tokio::test]
    async fn claude_chat_history_keeps_earlier_searches_readable() {
        let route = ProxyRoute::ClaudeMessages;
        let (state, seen, server) = fixture(route, UpstreamProtocol::OpenAiChat).await;
        let body = sent(&state, &seen, route, false, json!({"messages":[
            {"role":"user","content":"what is new"},
            {"role":"assistant","content":[
                {"type":"server_tool_use","id":"srvtoolu_1","name":"web_search","input":{"query":"rust 2027"}},
                {"type":"web_search_tool_result","tool_use_id":"srvtoolu_1","content":[
                    {"type":"web_search_result","title":"Rust blog","url":"https://blog.example/","encrypted_content":"opaque"}]},
                {"type":"text","text":"Rust 2027 is out."}]},
            {"role":"user","content":"tell me more"}]}))
        .await;
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 3, "{body}");
        assert_eq!(messages[1]["role"], "assistant");
        assert!(messages[1].get("tool_calls").is_none());
        let answer = messages[1]["content"].to_string();
        for text in [
            "[Web search: rust 2027]",
            "Rust blog",
            "https://blog.example/",
            "Rust 2027 is out.",
        ] {
            assert!(answer.contains(text), "{text}: {answer}");
        }
        assert!(!body.to_string().contains("opaque"));
        server.abort();
    }

    /// Name shortening, document text and server tool removal in one request.
    #[tokio::test]
    async fn long_tool_names_survive_next_to_a_dropped_search() {
        let route = ProxyRoute::ClaudeMessages;
        let long = format!("mcp__{}__lookup", "x".repeat(80));
        let (state, seen, server) = fixture(route, UpstreamProtocol::OpenAiChat).await;
        for stream in [false, true] {
            let body = sent(&state, &seen, route, stream, json!({
                "tools":[
                    {"type":"web_search_20250305","name":"web_search","max_uses":8},
                    {"name":long,"description":"Look up","input_schema":{"type":"object"}}],
                "tool_choice":{"type":"tool","name":long},
                "messages":[
                    {"role":"user","content":"find it"},
                    {"role":"assistant","content":[
                        {"type":"server_tool_use","id":"srvtoolu_1","name":"web_search","input":{"query":"rust 2027"}},
                        {"type":"web_search_tool_result","tool_use_id":"srvtoolu_1","content":[
                            {"type":"web_search_result","title":"Rust blog","url":"https://blog.example/","encrypted_content":"opaque"}]},
                        {"type":"tool_use","id":"call_1","name":long,"input":{}}]},
                    {"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","content":[
                        {"type":"document","title":"notes.txt","source":{"type":"text","media_type":"text/plain","data":"file body"}},
                        {"type":"tool_reference","tool_name":long}]}]}]}))
            .await;
            let tools = body["tools"].as_array().unwrap();
            assert_eq!(tools.len(), 1, "{body}");
            let wire = tools[0]["function"]["name"].as_str().unwrap();
            assert!(wire.len() <= 64 && wire.starts_with("mcp__"), "{wire}");
            assert_eq!(
                tools[0]["function"]["parameters"],
                json!({"type":"object","properties":{}})
            );
            assert_eq!(
                body["tool_choice"],
                json!({"type":"function","function":{"name":wire}})
            );
            let message = |role: &str| {
                body["messages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|message| message["role"] == role)
                    .unwrap()
            };
            let assistant = message("assistant");
            assert_eq!(assistant["tool_calls"].as_array().unwrap().len(), 1);
            assert_eq!(assistant["tool_calls"][0]["function"]["name"], wire);
            let text = assistant["content"].to_string();
            assert!(text.contains("[Web search: rust 2027]"), "{text}");
            assert!(text.contains("https://blog.example/"), "{text}");
            let result = message("tool");
            assert_eq!(result["tool_call_id"], "call_1");
            let text = result["content"].to_string();
            assert!(text.contains("file body"), "{text}");
            assert!(
                text.contains(&format!("Tool loaded: {wire} (listed as {long})")),
                "{text}"
            );
            assert!(!body.to_string().contains("opaque"));
        }
        server.abort();
    }

    #[tokio::test]
    async fn claude_messages_and_responses_upstreams_still_receive_the_search() {
        let route = ProxyRoute::ClaudeMessages;
        let search = json!({"type":"web_search_20250305","name":"web_search","max_uses":8});
        for (protocol, kind) in [
            (UpstreamProtocol::AnthropicMessages, "web_search_20250305"),
            (UpstreamProtocol::OpenAiResponses, "web_search"),
        ] {
            let (state, seen, server) = fixture(route, protocol).await;
            let body = sent(&state, &seen, route, false, json!({"tools":[search]})).await;
            assert_eq!(body["tools"].as_array().unwrap().len(), 1, "{protocol:?}");
            assert_eq!(body["tools"][0]["type"], kind, "{protocol:?}");
            server.abort();
        }
    }

    #[tokio::test]
    async fn gemini_search_is_refused_by_other_protocols_and_kept_by_gemini() {
        let route = ProxyRoute::Gemini;
        let function = json!({"functionDeclarations":[{"name":"read_file","description":"Read a file",
            "parameters":{"type":"object","properties":{"path":{"type":"string"}}}}]});
        for protocol in [
            UpstreamProtocol::OpenAiChat,
            UpstreamProtocol::AnthropicMessages,
            UpstreamProtocol::OpenAiResponses,
        ] {
            let (state, seen, server) = fixture(route, protocol).await;
            for stream in [false, true] {
                for (tool, code) in [
                    ("googleSearch", "web_search_unsupported"),
                    ("urlContext", "web_fetch_unsupported"),
                ] {
                    let error =
                        refused(&state, route, stream, json!({"tools":[{(tool):{}}]})).await;
                    assert_eq!(error.status, StatusCode::BAD_REQUEST, "{protocol:?}");
                    assert_eq!(error.error_code(), code, "{protocol:?}");
                    assert!(seen.lock().unwrap().is_empty(), "{protocol:?}");
                }
            }
            let mixed = sent(
                &state,
                &seen,
                route,
                false,
                json!({"tools":[function, {"googleSearch":{}}]}),
            )
            .await;
            let plain = sent(&state, &seen, route, false, json!({"tools":[function]})).await;
            assert_eq!(mixed.to_string(), plain.to_string(), "{protocol:?}");
            assert_eq!(plain["tools"].as_array().unwrap().len(), 1, "{protocol:?}");
            server.abort();
        }
        let (state, seen, server) = fixture(route, UpstreamProtocol::GeminiNative).await;
        let tools = json!([{"googleSearch":{}}]);
        let body = sent(&state, &seen, route, false, json!({"tools":tools})).await;
        assert_eq!(body["tools"], tools);
        server.abort();
    }
}
