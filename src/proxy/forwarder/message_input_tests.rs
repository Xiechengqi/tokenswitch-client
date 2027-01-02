mod message_input_tests {
    use super::chat_http_tests::{protocol_fixture_with_models, send};
    use super::*;
    use crate::domain::providers::registry::UpstreamProtocol;

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    const TOOL_ERROR: &str = "messages[2]: unsupported content[0] type 'tool_reference'";
    const SYSTEM_ERROR: &str = "messages.3.role: Input should be 'user' or 'assistant'";
    const IMAGE_ERROR: &str = "This model does not support image input";

    fn error(status: u16, message: &str) -> Response {
        (
            StatusCode::from_u16(status).unwrap(),
            axum::Json(
                json!({"type":"error","error":{"type":"invalid_request_error","message":message}}),
            ),
        )
            .into_response()
    }

    fn success(body: &Value) -> Response {
        let (json, sse) = protocol_reply("/v1/messages");
        if body["stream"] == true {
            ([(CONTENT_TYPE, "text/event-stream")], sse).into_response()
        } else {
            axum::Json(json).into_response()
        }
    }

    fn has_reference(body: &Value) -> bool {
        body.to_string().contains(r#""tool_reference""#)
    }

    fn has_system(body: &Value) -> bool {
        body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["role"] == "system")
    }

    fn reference(name: &str) -> Value {
        json!({"type":"tool_reference","tool_name":name})
    }

    fn text(text: &str) -> Value {
        json!({"type":"text","text":text})
    }

    fn reminder(content: &str) -> Value {
        text(&format!("<system-reminder>\n{content}\n</system-reminder>"))
    }

    fn png() -> Value {
        json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":PNG}})
    }

    /// What Claude Code sends after a tool search and a mid-conversation notice.
    fn request(model: &str, stream: bool, tools: bool, system: bool) -> Value {
        let result = if tools {
            json!([reference("mcp__docs__read"), reference("mcp__docs__find")])
        } else {
            json!([text("nothing found")])
        };
        let mut body = json!({
            "model":model,"max_tokens":64,"stream":stream,
            "system":"top level",
            "messages":[
                {"role":"user","content":"hello"},
                {"role":"assistant","content":[
                    {"type":"tool_use","id":"toolu_1","name":"ToolSearch","input":{"query":"docs"}},
                    {"type":"tool_use","id":"toolu_2","name":"Read","input":{"file_path":"a.txt"}}
                ]},
                {"role":"user","content":[
                    {"type":"tool_result","tool_use_id":"toolu_1","content":result},
                    {"type":"tool_result","tool_use_id":"toolu_2","content":"plain"}
                ]}
            ],
            "tools":[
                {"name":"ToolSearch","description":"search","input_schema":{"type":"object","properties":{}}},
                {"name":"Read","description":"read","input_schema":{"type":"object","properties":{}}}
            ]
        });
        if tools {
            body["tools"].as_array_mut().unwrap().push(json!({
                "name":"mcp__docs__read","description":"docs","defer_loading":true,
                "input_schema":{"type":"object","properties":{}}
            }));
        }
        if system {
            body["messages"]
                .as_array_mut()
                .unwrap()
                .push(json!({"role":"system","content":"be brief"}));
        }
        body
    }

    /// The same request in the older form, written out by hand.
    fn rewritten(mut body: Value, tools: bool, system: bool) -> Value {
        if tools {
            body["messages"][2]["content"][0]["content"] = json!([
                text("Tool loaded: mcp__docs__read"),
                text("Tool loaded: mcp__docs__find")
            ]);
            body["tools"][2]
                .as_object_mut()
                .unwrap()
                .remove("defer_loading");
        }
        if system {
            let messages = body["messages"].as_array_mut().unwrap();
            assert_eq!(messages.pop().unwrap()["role"], "system");
            messages[2]["content"]
                .as_array_mut()
                .unwrap()
                .push(reminder("be brief"));
        }
        body
    }

    fn assert_sent(sent: &Value, expected: &Value, label: &str) {
        for field in ["model", "system", "messages", "tools"] {
            assert_eq!(sent[field], expected[field], "{label} {field}");
        }
    }

    fn message_scope(key: u8) -> chat_http::Scope {
        chat_http::Scope {
            key: [key; 32],
            chat_fields: false,
            images: true,
            files: true,
            kimi_file_errors: false,
            messages: true,
            output_limit: false,
        }
    }

    #[test]
    fn only_named_refusals_are_claimed() {
        // (tool_reference, defer_loading, system_message)
        const TOOL: (bool, bool, bool) = (true, false, false);
        const DEFER: (bool, bool, bool) = (false, true, false);
        const SYSTEM: (bool, bool, bool) = (false, false, true);
        const NONE: (bool, bool, bool) = (false, false, false);
        let claimed = |status: u16, error: &Value| {
            let claims = message_input::claims(StatusCode::from_u16(status).unwrap(), error);
            (
                claims.tool_reference,
                claims.defer_loading,
                claims.system_message,
            )
        };
        for (message, expected) in [
            (
                "messages[1].content[0]: unsupported content type 'tool_reference'",
                TOOL,
            ),
            ("unsupported content[0] type 'tool_reference'", TOOL),
            ("Unsupported content type tool_reference", TOOL),
            ("Unsupported content type: \"tool_reference\"", TOOL),
            (
                "Failed to deserialize the JSON body into the target type: messages[2]: unknown variant `tool_reference`, expected one of `text`, `image`, `tool_use` at line 1 column 900",
                TOOL,
            ),
            (
                "messages.1.content.0.tool_result.content.0: Input tag 'tool_reference' found using 'type' does not match any of the expected tags: 'text', 'image'",
                TOOL,
            ),
            ("tool_result contains unsupported content", TOOL),
            (
                "Deferred custom tools are only supported on Anthropic models",
                DEFER,
            ),
            (
                "tools.0.custom.defer_loading: Extra inputs are not permitted",
                DEFER,
            ),
            (
                "unknown field `defer_loading`, expected one of `name`, `input_schema`",
                DEFER,
            ),
            ("json: unknown field \"defer_loading\"", DEFER),
            ("Unexpected role \"system\"", SYSTEM),
            (
                "messages[1].role: unknown variant `system`, expected `user` or `assistant` at line 1 column 90",
                SYSTEM,
            ),
            (SYSTEM_ERROR, SYSTEM),
            (
                "Invalid discriminator value. Expected 'user' | 'assistant' at messages.1.role",
                SYSTEM,
            ),
            ("invalid role: system", SYSTEM),
            ("角色信息不正确", SYSTEM),
            ("Tool reference 'x' not found in available tools", NONE),
            ("tool_reference 'x' not found in available tools", NONE),
            ("unsupported content type 'image'", NONE),
            ("unsupported content type 'tool_reference_v2'", NONE),
            (
                "unknown variant `tool_reference`, expected one of `text`, `tool_reference`",
                NONE,
            ),
            (
                "unknown variant `foo`, expected one of `text`, `tool_reference`",
                NONE,
            ),
            ("tool_result contains unsupported content type: image", NONE),
            (
                "unknown field `foo`, expected one of `name`, `defer_loading`",
                NONE,
            ),
            ("defer_loading must be a boolean", NONE),
            ("messages 参数非法", NONE),
            ("Invalid request Error", NONE),
            (
                "messages.0.role: Input should be 'user', 'assistant' or 'system'",
                NONE,
            ),
            (
                "unknown variant `system`, expected one of `enabled`, `disabled`",
                NONE,
            ),
            ("Unexpected role \"tool\"", NONE),
            ("invalid role: systems", NONE),
            (
                "Invalid discriminator value. Expected 'user' | 'assistant' | 'system' at messages.1.role",
                NONE,
            ),
            (
                "Invalid discriminator value. Expected 'text' | 'image' at messages.1.content.0.type",
                NONE,
            ),
        ] {
            let plain = json!({"error":{"message":message}});
            for status in 400..600 {
                let counted = matches!(status, 400 | 415 | 422);
                assert_eq!(
                    claimed(status, &plain),
                    if counted { expected } else { NONE },
                    "{status} {message}"
                );
            }
            // A bare string, and a relay that nests the upstream body.
            let nested = json!({"error":{"message":"Provider returned error","metadata":{"raw":plain.to_string()}}});
            for error in [json!(message), nested] {
                assert_eq!(claimed(400, &error), expected, "{error}");
            }
        }
        for (path, message, expected) in [
            (
                json!(["body", "tools", 0, "defer_loading"]),
                "Extra inputs are not permitted",
                DEFER,
            ),
            (
                json!(["body", "messages", 3, "role"]),
                "Input should be 'user' or 'assistant'",
                SYSTEM,
            ),
            (
                json!(["body", "tools", 0, "foo"]),
                "Extra inputs are not permitted",
                NONE,
            ),
        ] {
            let error = json!({"detail":[{"loc":path,"msg":message}]});
            assert_eq!(claimed(422, &error), expected, "{error}");
        }
    }

    #[test]
    fn a_refusal_counts_only_when_the_request_carries_the_construct() {
        use chat_http::Field::{SystemMessage, ToolReference};
        let refused = |scope, message: &str, body: &Value| {
            let error = json!({"error":{"message":message}}).to_string();
            let wire = Bytes::from(body.to_string());
            chat_http::refused(scope, StatusCode::BAD_REQUEST, error.as_bytes(), &wire).fields
        };
        let scope = message_scope(150);
        let none = chat_http::Fields::new();
        let tools = chat_http::Fields::from([ToolReference]);
        let system = chat_http::Fields::from([SystemMessage]);
        let both = request("m", false, true, true);
        let neither = request("m", false, false, false);
        for (message, expected) in [(TOOL_ERROR, &tools), (SYSTEM_ERROR, &system)] {
            assert_eq!(&refused(scope, message, &both), expected);
            assert_eq!(refused(scope, message, &neither), none);
            let chat = chat_http::Scope {
                messages: false,
                ..scope
            };
            assert_eq!(refused(chat, message, &both), none);
        }
        let deferred = json!({"messages":[{"role":"user","content":"hi"}],"tools":[{"name":"a","defer_loading":true}]});
        assert_eq!(
            refused(
                scope,
                "Deferred custom tools are only supported on Anthropic models",
                &deferred
            ),
            tools
        );
        assert_eq!(
            refused(scope, "tool_result contains unsupported content", &deferred),
            none
        );
        // The same words as tool arguments or quoted text are the user's data.
        let data = json!({"system":"top","messages":[
            {"role":"assistant","content":[{"type":"tool_use","id":"toolu_1","name":"x","input":{"type":"tool_reference","tool_name":"a","role":"system"}}]},
            {"role":"user","content":r#"{"role":"system","type":"tool_reference"}"#}
        ]});
        for message in [TOOL_ERROR, SYSTEM_ERROR] {
            assert_eq!(refused(scope, message, &data), none);
        }
    }

    #[test]
    fn every_field_is_read_back_from_memory() {
        use chat_http::Field::{self, *};
        // No wildcard: a new field does not compile until it is added here.
        fn next(field: Field) -> Option<Field> {
            match field {
                StreamOptions => Some(IncludeUsage),
                IncludeUsage => Some(ReasoningEffort),
                ReasoningEffort => Some(CacheControl),
                CacheControl => Some(Image),
                Image => Some(File),
                File => Some(ToolReference),
                ToolReference => Some(SystemMessage),
                SystemMessage => Some(MaxTokensName),
                MaxTokensName => Some(OutputLimit(8192)),
                OutputLimit(_) => Some(Window(output_limit::Window {
                    size: 32_768,
                    prompt: 9_000,
                    bytes: 40_000,
                })),
                Window(_) => None,
            }
        }
        let all: Vec<_> =
            std::iter::successors(Some(StreamOptions), |field| next(*field)).collect();
        for (index, field) in all.iter().enumerate() {
            let scope = message_scope(160 + index as u8);
            let one = chat_http::Fields::from([*field]);
            chat_http::remember(scope, &one);
            assert_eq!(chat_http::cached(scope), one);
        }
        let everything = all.into_iter().collect::<chat_http::Fields>();
        chat_http::remember(message_scope(181), &everything);
        assert_eq!(chat_http::cached(message_scope(181)), everything);
        for neighbour in [180, 182] {
            assert!(chat_http::cached(message_scope(neighbour)).is_empty());
        }
    }

    #[test]
    fn tool_references_become_text_in_place() {
        let cache = json!({"type":"ephemeral"});
        let mut cached_reference = reference("mcp__b");
        cached_reference["cache_control"] = cache.clone();
        let mut cached_text = text("Tool loaded: mcp__b");
        cached_text["cache_control"] = cache.clone();
        let call = json!({"role":"assistant","content":[
            {"type":"tool_use","id":"toolu_1","name":"x","input":reference("argument")}
        ]});
        let schema = json!({"type":"object","properties":{"defer_loading":{"type":"boolean"}}});
        let mut body = json!({
            "messages":[call, {"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_1","content":[reference("mcp__a"), text("middle"), png(), cached_reference]},
                {"type":"tool_result","tool_use_id":"toolu_2","is_error":false,"content":[reference("mcp__c")]},
                {"type":"tool_result","tool_use_id":"toolu_3","content":"tool_reference"},
                text("go on")
            ]}],
            "tools":[
                {"name":"mcp__a","defer_loading":true,"input_schema":schema,"cache_control":cache},
                {"name":"mcp__b","input_schema":schema}
            ]
        });
        let replaced = message_input::replace_tool_references(&mut body);
        assert!(replaced.tool_reference && replaced.defer_loading);
        let expected = json!({
            "messages":[call, {"role":"user","content":[
                {"type":"tool_result","tool_use_id":"toolu_1","content":[text("Tool loaded: mcp__a"), text("middle"), png(), cached_text]},
                {"type":"tool_result","tool_use_id":"toolu_2","is_error":false,"content":[text("Tool loaded: mcp__c")]},
                {"type":"tool_result","tool_use_id":"toolu_3","content":"tool_reference"},
                text("go on")
            ]}],
            "tools":[
                {"name":"mcp__a","input_schema":schema,"cache_control":cache},
                {"name":"mcp__b","input_schema":schema}
            ]
        });
        // As text, so the key order is compared too.
        assert_eq!(body.to_string(), expected.to_string());
        assert!(!message_input::replace_tool_references(&mut body).any());

        let mut deferred = json!({"messages":[],"tools":[{"name":"a","defer_loading":false}]});
        let replaced = message_input::replace_tool_references(&mut deferred);
        assert!(replaced.defer_loading && !replaced.tool_reference);
        assert_eq!(deferred, json!({"messages":[],"tools":[{"name":"a"}]}));
    }

    #[test]
    fn system_messages_become_reminders_where_they_were() {
        let user = |content: Value| json!({"role":"user","content":content});
        let assistant = |content: &str| json!({"role":"assistant","content":content});
        let system = |content: Value| json!({"role":"system","content":content});
        let result = |id: &str| json!({"type":"tool_result","tool_use_id":id,"content":"done"});
        let cached = |mut block: Value| {
            block["cache_control"] = json!({"type":"ephemeral"});
            block
        };
        for (label, messages, expected) in [
            (
                "after a user",
                json!([user(json!("hi")), system(json!("s")), assistant("ok")]),
                json!([user(json!([text("hi"), reminder("s")])), assistant("ok")]),
            ),
            (
                "before parallel tool results",
                json!([
                    assistant("calls"),
                    system(json!("s")),
                    user(json!([result("1"), cached(result("2")), text("t")]))
                ]),
                json!([
                    assistant("calls"),
                    user(json!([
                        result("1"),
                        cached(result("2")),
                        reminder("s"),
                        text("t")
                    ]))
                ]),
            ),
            (
                "between parallel tool results",
                json!([
                    assistant("calls"),
                    user(json!([result("1")])),
                    system(json!("s")),
                    user(json!([result("2")]))
                ]),
                json!([
                    assistant("calls"),
                    user(json!([result("1"), result("2"), reminder("s")]))
                ]),
            ),
            (
                "between assistants",
                json!([assistant("1"), system(json!("s")), assistant("2")]),
                json!([assistant("1"), user(json!([reminder("s")])), assistant("2")]),
            ),
            (
                "two in a row between users",
                json!([
                    user(json!("q")),
                    system(json!("1")),
                    system(json!("2")),
                    user(json!("r"))
                ]),
                json!([user(json!([
                    text("q"),
                    reminder("1"),
                    reminder("2"),
                    text("r")
                ]))]),
            ),
            (
                "several blocks",
                json!([
                    assistant("1"),
                    system(json!([text("one"), cached(text("two"))]))
                ]),
                json!([
                    assistant("1"),
                    user(json!([
                        text("<system-reminder>\none"),
                        cached(text("two\n</system-reminder>"))
                    ]))
                ]),
            ),
            (
                "one cached block",
                json!([assistant("1"), system(json!([cached(text("s"))]))]),
                json!([assistant("1"), user(json!([cached(reminder("s"))]))]),
            ),
            (
                "nothing to say",
                json!([assistant("1"), system(json!(" ")), user(json!("q"))]),
                json!([assistant("1"), user(json!("q"))]),
            ),
            (
                "users that were already consecutive",
                json!([
                    user(json!("1")),
                    user(json!("2")),
                    assistant("3"),
                    system(json!("s"))
                ]),
                json!([
                    user(json!("1")),
                    user(json!("2")),
                    assistant("3"),
                    user(json!([reminder("s")]))
                ]),
            ),
        ] {
            let mut body = json!({"system":"top","messages":messages});
            assert!(message_input::replace_system_messages(&mut body), "{label}");
            assert_eq!(body, json!({"system":"top","messages":expected}), "{label}");
            assert!(
                !message_input::replace_system_messages(&mut body),
                "{label}"
            );
            assert_eq!(body["messages"], expected, "{label}");
        }
    }

    #[test]
    fn requests_without_the_constructs_keep_their_bytes() {
        let fields = || {
            chat_http::Fields::from([
                chat_http::Field::ToolReference,
                chat_http::Field::SystemMessage,
            ])
        };
        // Spacing and escapes would change if the body were written again.
        let original = Bytes::from_static(br#"{ "system" : "top", "messages" : [ {"role":"user","content":"\u4f60 {\"role\":\"system\",\"type\":\"tool_reference\"}"} ] }"#);
        assert!(!message_input::may_contain_tool_references(&original));
        assert!(!message_input::may_contain_system_message(&original));
        let mut wire = original.clone();
        chat_http::omit(&mut wire, fields()).unwrap();
        assert_eq!(wire, original);
        assert_eq!(wire.as_ptr(), original.as_ptr());

        assert!(message_input::may_contain_system_message(
            br#"{"messages":[{"role" : "system","content":"s"}]}"#
        ));
        let body = request("m", false, true, true);
        let mut wire = Bytes::from(body.to_string());
        chat_http::omit(&mut wire, fields()).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&wire).unwrap(),
            rewritten(body, true, true)
        );
    }

    #[tokio::test]
    async fn refused_input_is_rewritten_once_and_remembered() {
        let route = ProxyRoute::ClaudeMessages;
        let (state, seen, server) = protocol_fixture_with_models(
            route,
            UpstreamProtocol::AnthropicMessages,
            json!(["fixture-model"]),
            |body| {
                if has_reference(body) {
                    error(400, TOOL_ERROR)
                } else if has_system(body) {
                    error(422, SYSTEM_ERROR)
                } else {
                    success(body)
                }
            },
        )
        .await;
        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        let _local = metrics::set_default_local_recorder(&recorder);
        let mut sends = 0u64;
        for stream in [false, true] {
            for (tools, system) in [(true, false), (false, true), (true, true)] {
                let label = format!("tools={tools} system={system} stream={stream}");
                // A new model is judged again at the same address.
                let model = format!("relay-{tools}-{system}-{stream}");
                let plain = request(&model, stream, false, false);
                let body = request(&model, stream, tools, system);
                let expected = rewritten(body.clone(), tools, system);
                let refusals = usize::from(tools) + usize::from(system);
                // The last request repeats the first, after the upstream has
                // been remembered: it must be sent exactly as before.
                for (body, calls) in [(&plain, 1), (&body, 1 + refusals), (&body, 1), (&plain, 1)] {
                    seen.lock().unwrap().clear();
                    let response = send(&state, route, body.clone(), None).await;
                    assert_eq!(response.status(), StatusCode::OK, "{label}");
                    let bytes = collect_response_body(response).await;
                    assert_line_ending_delivery(&bytes, route, stream, "hello");
                    sends += 1;
                    let requests = seen.lock().unwrap().clone();
                    assert_eq!(requests.len(), calls, "{label}");
                    if calls > 1 {
                        assert_sent(&requests[0], body, &label);
                    }
                    let last = requests.last().unwrap();
                    let wanted = if body == &plain { &plain } else { &expected };
                    assert_sent(last, wanted, &label);
                }
            }
        }
        state.drain_usage_finalizers().await;
        let usage = state.usage_snapshot().await;
        assert_eq!(usage.logs.len() as u64, sends);
        for log in &usage.logs {
            assert_eq!(log.outcome, UsageOutcome::Success);
            assert_eq!((log.status_code, log.total_tokens), (200, Some(2)));
        }
        let shares = state.shares.read().await;
        let share = &shares.shares[0];
        assert_eq!(
            (share.requests_count, share.tokens_used),
            (sends, sends * 2)
        );
        drop(shares);
        // The refused requests do not count against the service.
        let rendered = recorder.handle().render();
        let outcomes: Vec<_> = rendered
            .lines()
            .filter(|line| line.starts_with("tokenswitch_provider_outcome_total{"))
            .collect();
        assert!(!outcomes.is_empty());
        assert!(
            outcomes
                .iter()
                .all(|line| line.contains(r#"outcome="success""#)),
            "{outcomes:?}"
        );
        server.abort();
    }

    #[tokio::test]
    async fn the_third_refusal_reaches_the_client() {
        let route = ProxyRoute::ClaudeMessages;
        for stream in [false, true] {
            let (state, seen, server) = protocol_fixture_with_models(
                route,
                UpstreamProtocol::AnthropicMessages,
                json!(["fixture-model"]),
                |body| {
                    if has_reference(body) {
                        error(400, TOOL_ERROR)
                    } else if has_system(body) {
                        error(400, SYSTEM_ERROR)
                    } else if body.to_string().contains(PNG) {
                        error(400, IMAGE_ERROR)
                    } else {
                        success(body)
                    }
                },
            )
            .await;
            let mut body = request("fixture-model", stream, true, true);
            body["messages"][2]["content"][1]["content"] = json!([png()]);
            let response = send(&state, route, body.clone(), None).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            let bytes = collect_response_body(response).await;
            let reply = String::from_utf8_lossy(&bytes);
            assert!(reply.contains(IMAGE_ERROR), "{reply}");
            let requests = seen.lock().unwrap().clone();
            assert_eq!(requests.len(), 3);
            assert!(has_reference(&requests[0]) && has_system(&requests[0]));
            assert!(!has_reference(&requests[1]) && has_system(&requests[1]));
            assert!(!has_reference(&requests[2]) && !has_system(&requests[2]));
            state.drain_usage_finalizers().await;
            assert_eq!(state.usage_snapshot().await.logs.len(), 1);
            // All three refusals were learned.
            let response = send(&state, route, body, None).await;
            assert_eq!(response.status(), StatusCode::OK);
            let _ = collect_response_body(response).await;
            assert_eq!(seen.lock().unwrap().len(), 4);
            server.abort();
        }
    }

    #[tokio::test]
    async fn an_error_the_rewrite_cannot_fix_is_returned_without_looping() {
        let route = ProxyRoute::ClaudeMessages;
        for (message, calls) in [
            // Repeated although the request no longer carries the block.
            (TOOL_ERROR, 2),
            (
                "Tool reference 'mcp__docs__read' not found in available tools",
                1,
            ),
            ("messages 参数非法", 1),
        ] {
            let (state, seen, server) = protocol_fixture_with_models(
                route,
                UpstreamProtocol::AnthropicMessages,
                json!(["fixture-model"]),
                move |_| error(400, message),
            )
            .await;
            let body = request("fixture-model", false, true, true);
            let response = send(&state, route, body, None).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{message}");
            let bytes = collect_response_body(response).await;
            let reply: Value = serde_json::from_slice(&bytes).unwrap();
            assert!(reply.to_string().contains(message), "{reply}");
            assert_eq!(seen.lock().unwrap().len(), calls, "{message}");
            server.abort();
        }
    }

    #[tokio::test]
    async fn count_tokens_is_rewritten_and_shares_the_memory() {
        let (state, seen, server) = protocol_fixture_with_models(
            ProxyRoute::ClaudeMessages,
            UpstreamProtocol::AnthropicMessages,
            json!(["fixture-model"]),
            |body| {
                if has_reference(body) {
                    error(400, TOOL_ERROR)
                } else if has_system(body) {
                    error(400, SYSTEM_ERROR)
                } else if body.get("max_tokens").is_none() {
                    axum::Json(json!({"input_tokens":5})).into_response()
                } else {
                    success(body)
                }
            },
        )
        .await;
        let messages = request("fixture-model", false, true, true);
        let expected = rewritten(messages.clone(), true, true);
        let mut count = messages.clone();
        for field in ["max_tokens", "stream"] {
            count.as_object_mut().unwrap().remove(field);
        }
        let response = send(&state, ProxyRoute::ClaudeCountTokens, count, None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = collect_response_body(response).await;
        let reply: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(reply["input_tokens"], 5);
        assert_eq!(seen.lock().unwrap().len(), 3);

        let response = send(&state, ProxyRoute::ClaudeMessages, messages, None).await;
        assert_eq!(response.status(), StatusCode::OK);
        let _ = collect_response_body(response).await;
        let requests = seen.lock().unwrap().clone();
        assert_eq!(requests.len(), 4);
        for sent in &requests[2..] {
            assert_sent(sent, &expected, "count_tokens");
        }
        server.abort();
    }

    #[tokio::test]
    async fn kimi_rewrites_named_refusals_only() {
        for (name, message, calls) in [
            ("kimi-message-named", TOOL_ERROR, 2),
            ("kimi-message-vague", "Invalid request Error", 1),
        ] {
            let seen = Arc::new(StdMutex::new(Vec::new()));
            let requests = seen.clone();
            let upstream = axum::Router::new().fallback(axum::routing::post(
                move |axum::Json(body): axum::Json<Value>| {
                    requests.lock().unwrap().push(body.clone());
                    async move {
                        if has_reference(&body) {
                            error(400, message)
                        } else {
                            success(&body)
                        }
                    }
                },
            ));
            let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                .await
                .unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let server =
                tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
            let state = forwarder_test_state(name);
            let (provider_id, _) = install_kimi_replay_test_provider(&state, name, endpoint).await;
            install_bound_test_share(
                &state,
                name,
                AppKind::Claude,
                ProviderType::KimiCode,
                &provider_id,
            )
            .await;
            let body = request("kimi-for-coding", false, true, false);
            let response = forward(
                state.clone(),
                ProxyRoute::ClaudeMessages,
                None,
                test_share_headers(name),
                Bytes::from(body.to_string()),
            )
            .await
            .unwrap();
            assert_eq!(
                response.status().as_u16(),
                if calls == 2 { 200 } else { 400 },
                "{message}"
            );
            let bytes = collect_response_body(response).await;
            if calls == 1 {
                assert!(String::from_utf8_lossy(&bytes).contains(message));
            }
            let sent = seen.lock().unwrap().clone();
            assert_eq!(sent.len(), calls, "{message}");
            if calls == 2 {
                assert_eq!(
                    sent[1]["messages"],
                    rewritten(body, true, false)["messages"]
                );
            }
            server.abort();
        }
    }
}
