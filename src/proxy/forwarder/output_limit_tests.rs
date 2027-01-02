mod output_limit_tests {
    use super::chat_http_tests::{protocol_fixture_with_models, send};
    use super::*;
    use crate::domain::providers::registry::UpstreamProtocol;

    const ASKED: u64 = 32_000;
    const NAMES: [&str; 3] = ["max_tokens", "max_completion_tokens", "max_output_tokens"];
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    const IMAGE_ERROR: &str = "This model does not support image input";
    const RENAME: &str = "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.";

    /// The five ways an upstream states its limit.
    fn too_large(wording: usize, name: &str, sent: u64, limit: u64) -> String {
        match wording {
            0 => format!("{name} is too large: {sent}. This model supports at most {limit} completion tokens, whereas you provided {sent}."),
            1 => format!("Invalid {name} value, the valid range of {name} is [1, {limit}]"),
            2 => format!("<400> InternalError.Algo.InvalidParameter: Range of {name} should be [1, {limit}]"),
            3 => format!("The parameter `{name}` specified in the request is not valid: integer above maximum value, expected a value <= {limit}, but got {sent} instead. Request id: 0217"),
            4 => format!("{name}: {sent} > {limit}, which is the maximum allowed number of output tokens for fixture-model"),
            _ => unreachable!(),
        }
    }

    fn over_window(prompt: u64, sent: u64) -> String {
        format!(
            "This model's maximum context length is 32768 tokens. However, you requested {} tokens ({prompt} in the messages, {sent} in the completion). Please reduce the length of the messages or completion.",
            prompt + sent
        )
    }

    /// The wording since vLLM 0.11.
    fn over_window_by_output(prompt: u64, sent: u64) -> String {
        format!("'max_tokens' or 'max_completion_tokens' is too large: {sent}. This model's maximum context length is 32768 tokens and your request has {prompt} input tokens ({sent} > 32768 - {prompt}).")
    }

    fn error(message: &str) -> Response {
        (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error":{"type":"invalid_request_error","message":message}})),
        )
            .into_response()
    }

    fn success(protocol: UpstreamProtocol, body: &Value) -> Response {
        let (json, sse) = protocol_reply(match protocol {
            UpstreamProtocol::AnthropicMessages => "/v1/messages",
            UpstreamProtocol::OpenAiResponses => "/v1/responses",
            _ => "/v1/chat/completions",
        });
        if body["stream"] == true {
            ([(CONTENT_TYPE, "text/event-stream")], sse).into_response()
        } else {
            axum::Json(json).into_response()
        }
    }

    /// The one output parameter in the request.
    fn sent(body: &Value) -> (&'static str, u64) {
        let present: Vec<_> = NAMES
            .into_iter()
            .filter(|name| body.get(*name).is_some())
            .collect();
        assert_eq!(present.len(), 1, "{body}");
        (present[0], body[present[0]].as_u64().unwrap())
    }

    fn request(route: ProxyRoute, model: &str, stream: bool) -> Value {
        let (_, body) = r5_timing_input(route, model, stream);
        let mut body: Value = serde_json::from_slice(&body).unwrap();
        body[if route == ProxyRoute::CodexResponses {
            "max_output_tokens"
        } else {
            "max_tokens"
        }] = json!(ASKED);
        body
    }

    async fn assert_answered(response: Response, route: ProxyRoute, stream: bool, label: &str) {
        assert_eq!(response.status(), StatusCode::OK, "{label}");
        let bytes = collect_response_body(response).await;
        if route == ProxyRoute::CodexResponses && !stream {
            let reply: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(reply["status"], "completed", "{label}");
        } else {
            assert_line_ending_delivery(&bytes, route, stream, "hello");
        }
    }

    fn claimed(status: u16, error: &Value) -> output_limit::Claims {
        output_limit::claims(StatusCode::from_u16(status).unwrap(), error)
    }

    fn limit(limit: u64) -> output_limit::Claims {
        output_limit::Claims {
            limit: Some(limit),
            ..Default::default()
        }
    }

    fn window(size: u64, prompt: u64) -> output_limit::Claims {
        output_limit::Claims {
            window: Some((size, prompt)),
            ..Default::default()
        }
    }

    #[test]
    fn stated_limits_are_read_from_the_upstream_error_only() {
        let none = output_limit::Claims::default();
        let rename = output_limit::Claims {
            rename: true,
            ..Default::default()
        };
        let mut cases = vec![
            (RENAME.to_string(), rename),
            (
                "max_tokens is too large: 32000. This model supports at most 16,384 completion tokens"
                    .into(),
                limit(16_384),
            ),
            (
                "Invalid max_tokens value, the valid range of max_tokens is [1,393,216]".into(),
                limit(393_216),
            ),
            (
                "max_tokens: 32000 \\u003e 8192, which is the maximum allowed number of output tokens for m"
                    .into(),
                limit(8192),
            ),
            (over_window(9_000, ASKED), window(32_768, 9_000)),
            (over_window_by_output(9_000, ASKED), window(32_768, 9_000)),
            (
                "This model's maximum context length is 32,768 tokens. However, you requested 41,000 tokens (8,000 in the messages, 1,000 in the functions, and 32,000 in the completion)."
                    .into(),
                window(32_768, 9_000),
            ),
            (
                "maximum context length is 32768 tokens (9000 in the input, 32000 for the completion)"
                    .into(),
                window(32_768, 9_000),
            ),
            (over_window(30_720, ASKED), window(32_768, 30_720)),
            (over_window(30_721, ASKED), none),
            (over_window_by_output(30_720, ASKED), window(32_768, 30_720)),
            (over_window_by_output(30_721, ASKED), none),
            (over_window(40_000, ASKED), none),
        ];
        for name in NAMES {
            for wording in 0..5 {
                cases.push((too_large(wording, name, ASKED, 8192), limit(8192)));
                cases.push((too_large(wording, name, ASKED, 256), limit(256)));
                cases.push((too_large(wording, name, ASKED, 255), none));
            }
        }
        for message in [
            "This request requires more credits, or fewer max_tokens. You requested up to 32000 tokens, but can only afford 1234",
            "Insufficient balance: range of max_tokens is [1, 1234]",
            "Rate limit reached: max_tokens is too large: 32000. This tier supports at most 8192 output tokens per minute",
            "max_tokens must be at least 1",
            "max_tokens is too large",
            "max_tokens is too large: 32000",
            "temperature is too large: 3. This model supports at most 1000 completion tokens",
            "Range of input length should be [1, 129024]",
            "This model's maximum context length is 32768 tokens. However, your messages resulted in 41000 tokens.",
            "This model's maximum context length is 32768 tokens. However, you requested 41000 tokens (9000 in the messages).",
            "This model's maximum context length is 32768 tokens. However, your request has 9000 input tokens. Please reduce the length of the input messages.",
            "This model's maximum context length is 32768 tokens. However, your request has 40000 input tokens. Please reduce the length of the input messages.",
            "Unsupported parameter: 'max_completion_tokens' is not supported with this model. Use 'max_tokens' instead.",
            "Unsupported parameter: 'max_tokens' is not supported with this model.",
            "prompt is too long: 210012 tokens > 200000 maximum",
            "",
        ] {
            cases.push((message.into(), none));
        }
        for (message, expected) in cases {
            let plain = json!({"error":{"message":message}});
            for status in 400..600 {
                let counted = matches!(status, 400 | 422);
                assert_eq!(
                    claimed(status, &plain),
                    if counted { expected } else { none },
                    "{status} {message}"
                );
            }
            for error in [
                json!(message),
                json!({"object":"error","message":message,"type":"BadRequestError","param":null,"code":400}),
                json!({"detail":[{"msg":message}]}),
                json!({"error":{"message":"Provider returned error","metadata":{"raw":plain.to_string()}}}),
                json!({"error":{"message":format!("Error from provider(deepseek: 400): {plain}")}}),
            ] {
                assert_eq!(claimed(400, &error), expected, "{error}");
            }
            // The same words in an echoed request are the user's.
            let echoed = json!({"error":{"message":"bad input","param":message,"input":message}});
            for error in [
                echoed.clone(),
                json!({"detail":[{"msg":"bad input","input":{"messages":[message]}}]}),
                json!({"error":{"message":format!("upstream 400: {echoed}")}}),
            ] {
                assert_eq!(claimed(400, &error), none, "{error}");
            }
        }
    }

    #[test]
    fn a_refusal_counts_only_when_the_request_can_change() {
        use chat_http::Field::{MaxTokensName, OutputLimit, Window};
        let none = chat_http::Fields::new();
        let chat = chat_http::Scope {
            key: [200; 32],
            chat_fields: true,
            images: true,
            files: true,
            kimi_file_errors: false,
            messages: false,
            output_limit: true,
        };
        let refused = |scope, message: &str, body: &Value| {
            let error = json!({"error":{"message":message}}).to_string();
            chat_http::output_rejected(
                scope,
                StatusCode::BAD_REQUEST,
                error.as_bytes(),
                &Bytes::from(body.to_string()),
            )
        };
        let stated = too_large(0, "max_tokens", ASKED, 8192);
        for name in NAMES {
            for (value, expected) in [
                (json!(ASKED), chat_http::Fields::from([OutputLimit(8192)])),
                (json!(8193), chat_http::Fields::from([OutputLimit(8192)])),
                (json!(8192), none.clone()),
                (json!(64), none.clone()),
                (Value::Null, none.clone()),
            ] {
                assert_eq!(refused(chat, &stated, &json!({(name):value})), expected);
            }
        }
        assert_eq!(refused(chat, &stated, &json!({"messages":[]})), none);
        // 32768 - 9000 = 23768. Three quarters of it is 17826.
        for message in [
            over_window(9_000, ASKED),
            over_window_by_output(9_000, ASKED),
        ] {
            for body in [json!({"messages":[]}), json!({"max_tokens":17_826})] {
                assert_eq!(refused(chat, &message, &body), none);
            }
            let body = json!({"max_tokens":17_827});
            let window = output_limit::Window {
                size: 32_768,
                prompt: 9_000,
                bytes: body.to_string().len() as u64,
            };
            assert_eq!(
                refused(chat, &message, &body),
                chat_http::Fields::from([Window(window)])
            );
        }
        let other = chat_http::Scope {
            output_limit: false,
            ..chat
        };
        assert_eq!(refused(other, &stated, &json!({"max_tokens":ASKED})), none);

        let renamed = chat_http::Fields::from([MaxTokensName]);
        assert_eq!(refused(chat, RENAME, &json!({"max_tokens":ASKED})), renamed);
        assert_eq!(
            refused(chat, RENAME, &json!({"max_completion_tokens":ASKED})),
            none
        );
        let messages = chat_http::Scope {
            chat_fields: false,
            messages: true,
            ..chat
        };
        assert_eq!(
            refused(messages, RENAME, &json!({"max_tokens":ASKED})),
            none
        );
        // An error with usage is not a plain refusal.
        let error = json!({"error":{"message":stated},"usage":{"prompt_tokens":1}}).to_string();
        let wire = Bytes::from(json!({"max_tokens":ASKED}).to_string());
        assert_eq!(
            chat_http::output_rejected(chat, StatusCode::BAD_REQUEST, error.as_bytes(), &wire),
            none
        );
    }

    #[test]
    fn rewriting_touches_only_the_fields_that_are_too_large() {
        for (mut body, limit, expected) in [
            (
                json!({"model":"m","max_tokens":32000,"stream":true}),
                8192,
                json!({"model":"m","max_tokens":8192,"stream":true}),
            ),
            (
                json!({"max_output_tokens":32000,"input":"max_tokens"}),
                8192,
                json!({"max_output_tokens":8192,"input":"max_tokens"}),
            ),
            (
                json!({"max_tokens":4096,"max_completion_tokens":32000}),
                8192,
                json!({"max_tokens":4096,"max_completion_tokens":8192}),
            ),
            (
                json!({"max_tokens":32000,"thinking":{"type":"enabled","budget_tokens":31999,"display":"summarized"}}),
                8192,
                json!({"max_tokens":8192,"thinking":{"type":"enabled","budget_tokens":4096,"display":"summarized"}}),
            ),
            (
                json!({"max_tokens":32000,"thinking":{"type":"enabled","budget_tokens":2000}}),
                8192,
                json!({"max_tokens":8192,"thinking":{"type":"enabled","budget_tokens":2000}}),
            ),
            (
                json!({"max_tokens":32000,"thinking":{"type":"enabled","budget_tokens":31999}}),
                1500,
                json!({"max_tokens":1500,"thinking":{"type":"enabled","budget_tokens":1024}}),
            ),
            (
                json!({"max_tokens":32000,"thinking":{"type":"enabled","budget_tokens":31999}}),
                1024,
                json!({"max_tokens":1024,"thinking":{"type":"disabled"}}),
            ),
            (
                json!({"max_tokens":32000,"thinking":{"type":"adaptive"}}),
                1024,
                json!({"max_tokens":1024,"thinking":{"type":"adaptive"}}),
            ),
            // Chat services switch thinking on without a budget.
            (
                json!({"max_tokens":32000,"thinking":{"type":"enabled"}}),
                1024,
                json!({"max_tokens":1024,"thinking":{"type":"enabled"}}),
            ),
        ] {
            assert!(output_limit::lower(&mut body, limit), "{expected}");
            assert_eq!(body.to_string(), expected.to_string());
            assert!(!output_limit::lower(&mut body, limit), "{expected}");
        }
        for mut body in [
            json!({"model":"m"}),
            json!({"max_tokens":8192,"thinking":{"type":"enabled","budget_tokens":8000}}),
            json!({"max_tokens":null}),
            json!([]),
        ] {
            let original = body.clone();
            assert!(!output_limit::lower(&mut body, 8192));
            assert_eq!(body, original);
        }

        for (mut body, expected) in [
            (
                json!({"model":"m","max_tokens":1}),
                json!({"model":"m","max_completion_tokens":1}),
            ),
            (
                json!({"max_tokens":1,"max_completion_tokens":2}),
                json!({"max_completion_tokens":2}),
            ),
        ] {
            assert!(output_limit::rename_max_tokens(&mut body));
            assert_eq!(body, expected);
            assert!(!output_limit::rename_max_tokens(&mut body));
        }
    }

    #[test]
    fn remembered_limits_keep_smaller_requests_byte_for_byte() {
        use chat_http::Field::{MaxTokensName, OutputLimit};
        let original = Bytes::from_static(
            br#"{ "messages" : [ {"role":"user","content":"hi"} ],  "max_tokens":4096, "a":2 }"#,
        );
        for fields in [
            chat_http::Fields::new(),
            chat_http::Fields::from([OutputLimit(4096), OutputLimit(8192)]),
        ] {
            let mut wire = original.clone();
            chat_http::omit(&mut wire, fields).unwrap();
            // The same buffer: neither rewritten nor copied.
            assert_eq!((wire.as_ptr(), &wire), (original.as_ptr(), &original));
        }
        // The smallest limit wins, and it applies under the new name.
        let mut wire = Bytes::from(json!({"max_tokens":ASKED}).to_string());
        chat_http::omit(
            &mut wire,
            chat_http::Fields::from([OutputLimit(8192), MaxTokensName, OutputLimit(4096)]),
        )
        .unwrap();
        assert_eq!(wire, r#"{"max_completion_tokens":4096}"#);
    }

    #[test]
    fn a_remembered_window_follows_the_size_of_the_request() {
        use chat_http::Field::{OutputLimit, Window};
        let window = |size, prompt, bytes| {
            Window(output_limit::Window {
                size,
                prompt,
                bytes,
            })
        };
        // Exactly 20 bytes.
        let original = Bytes::from_static(br#"{"max_tokens":32000}"#);
        for (fields, expected) in [
            // 1000 tokens in 10 bytes make 2000 here: 30768 / 4 * 3.
            (vec![window(32_768, 1_000, 10)], Some(23_076)),
            // 30000 make 2768 / 4 * 3.
            (vec![window(32_768, 15_000, 10)], Some(2_076)),
            // The smaller of both numbers.
            (
                vec![OutputLimit(8_192), window(32_768, 1_000, 10)],
                Some(8_192),
            ),
            // The lowered request has 19 bytes, so 28500: 4268 / 4 * 3.
            (
                vec![OutputLimit(8_192), window(32_768, 15_000, 10)],
                Some(3_201),
            ),
            // 30720 leave just enough room, 30722 do not.
            (vec![window(32_768, 15_360, 10)], Some(1_536)),
            (vec![window(32_768, 15_361, 10)], None),
            (vec![window(32_768, 9_000, 0)], None),
            (vec![window(u64::MAX, u64::MAX, 1)], None),
            (vec![window(u64::MAX, 1, u64::MAX)], None),
        ] {
            let mut wire = original.clone();
            chat_http::omit(&mut wire, fields.iter().copied().collect()).unwrap();
            if let Some(expected) = expected {
                assert_eq!(
                    wire,
                    json!({"max_tokens":expected}).to_string(),
                    "{fields:?}"
                );
            } else {
                assert_eq!(wire.as_ptr(), original.as_ptr(), "{fields:?}");
            }
        }

        let scope = chat_http::Scope {
            key: [201; 32],
            chat_fields: true,
            images: true,
            files: true,
            kimi_file_errors: false,
            messages: false,
            output_limit: true,
        };
        let none = chat_http::Fields::new();
        let first = chat_http::Fields::from([window(32_768, 9_000, 40_000), OutputLimit(8_192)]);
        chat_http::remember(scope, &first);
        assert_eq!(chat_http::known(scope, &none), first);
        // A newer measurement replaces the old one, whichever is larger.
        for prompt in [20_000, 1_000] {
            let newer = chat_http::Fields::from([window(32_768, prompt, 40_000)]);
            chat_http::remember(scope, &newer);
            assert_eq!(
                chat_http::known(scope, &none),
                chat_http::Fields::from([OutputLimit(8_192), window(32_768, prompt, 40_000)])
            );
        }
        // The request that was just refused uses the upstream's own count.
        assert_eq!(
            chat_http::known(
                scope,
                &chat_http::Fields::from([window(32_768, 9_000, 50_000)])
            ),
            chat_http::Fields::from([OutputLimit(8_192), OutputLimit(17_826)])
        );
    }

    #[tokio::test]
    async fn a_stated_limit_is_applied_and_remembered_on_every_protocol() {
        use ProxyRoute::*;
        use UpstreamProtocol::*;
        for route in [ClaudeMessages, CodexResponses, CodexChatCompletions] {
            for protocol in [OpenAiChat, AnthropicMessages, OpenAiResponses] {
                let (state, seen, server) = protocol_fixture_with_models(
                    route,
                    protocol,
                    json!(["fixture-model"]),
                    move |body| {
                        let (name, value) = sent(body);
                        let model = body["model"].as_str().unwrap();
                        let wording = model.split('-').nth(1).unwrap().parse().unwrap();
                        if value > 8192 {
                            error(&too_large(wording, name, value, 8192))
                        } else {
                            success(protocol, body)
                        }
                    },
                )
                .await;
                let mut sends = 0u64;
                for stream in [true, false] {
                    for wording in 0..5 {
                        let label = format!("{route:?} {protocol:?} {wording} stream={stream}");
                        // A new model is judged again at the same address.
                        let model = format!("relay-{wording}-{stream}");
                        let body = request(route, &model, stream);
                        for calls in [2, 1] {
                            seen.lock().unwrap().clear();
                            let response = send(&state, route, body.clone(), None).await;
                            assert_answered(response, route, stream, &label).await;
                            sends += 1;
                            let requests = seen.lock().unwrap().clone();
                            assert_eq!(requests.len(), calls, "{label}");
                            let last = requests.last().unwrap();
                            let (name, value) = sent(last);
                            assert_eq!(value, 8192, "{label}");
                            if calls == 2 {
                                assert_eq!(sent(&requests[0]), (name, ASKED), "{label}");
                                let mut expected = requests[0].clone();
                                expected[name] = json!(8192);
                                assert_eq!(last, &expected, "{label}");
                            }
                        }
                    }
                }
                state.drain_usage_finalizers().await;
                let usage = state.usage_snapshot().await;
                assert_eq!(usage.logs.len() as u64, sends, "{route:?} {protocol:?}");
                for log in &usage.logs {
                    assert_eq!(log.outcome, UsageOutcome::Success);
                    assert_eq!((log.status_code, log.total_tokens), (200, Some(2)));
                }
                server.abort();
            }
        }
    }

    #[tokio::test]
    async fn a_renamed_parameter_can_still_be_too_large() {
        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        let _local = metrics::set_default_local_recorder(&recorder);
        for route in [ProxyRoute::ClaudeMessages, ProxyRoute::CodexChatCompletions] {
            for stream in [true, false] {
                let (state, seen, server) = protocol_fixture_with_models(
                    route,
                    UpstreamProtocol::OpenAiChat,
                    json!(["fixture-model"]),
                    |body| match sent(body) {
                        ("max_tokens", _) => error(RENAME),
                        (name, value) if value > 16_384 => {
                            error(&too_large(0, name, value, 16_384))
                        }
                        _ => success(UpstreamProtocol::OpenAiChat, body),
                    },
                )
                .await;
                let label = format!("{route:?} stream={stream}");
                let body = request(route, "fixture-model", stream);
                for calls in [3, 4] {
                    let response = send(&state, route, body.clone(), None).await;
                    assert_answered(response, route, stream, &label).await;
                    assert_eq!(seen.lock().unwrap().len(), calls, "{label}");
                }
                let requests = seen.lock().unwrap().clone();
                assert_eq!(
                    requests.iter().map(sent).collect::<Vec<_>>(),
                    [
                        ("max_tokens", ASKED),
                        ("max_completion_tokens", ASKED),
                        ("max_completion_tokens", 16_384),
                        ("max_completion_tokens", 16_384),
                    ],
                    "{label}"
                );
                state.drain_usage_finalizers().await;
                assert_eq!(state.usage_snapshot().await.logs.len(), 2, "{label}");
                server.abort();
            }
        }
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
    }

    #[tokio::test]
    async fn a_limit_and_an_image_are_refused_one_after_the_other() {
        let route = ProxyRoute::ClaudeMessages;
        for protocol in [
            UpstreamProtocol::OpenAiChat,
            UpstreamProtocol::AnthropicMessages,
            UpstreamProtocol::OpenAiResponses,
        ] {
            let (state, seen, server) = protocol_fixture_with_models(
                route,
                protocol,
                json!(["fixture-model"]),
                move |body| {
                    let (name, value) = sent(body);
                    if value > 8192 {
                        error(&too_large(1, name, value, 8192))
                    } else if body.to_string().contains(PNG) {
                        error(IMAGE_ERROR)
                    } else {
                        success(protocol, body)
                    }
                },
            )
            .await;
            let mut body = request(route, "fixture-model", true);
            body["messages"] = json!([{"role":"user","content":[
                {"type":"text","text":"look"},
                {"type":"image","source":{"type":"base64","media_type":"image/png","data":PNG}}
            ]}]);
            for calls in [3, 4] {
                let response = send(&state, route, body.clone(), None).await;
                assert_answered(response, route, true, &format!("{protocol:?}")).await;
                let requests = seen.lock().unwrap().clone();
                assert_eq!(requests.len(), calls, "{protocol:?}");
                let last = requests.last().unwrap();
                assert_eq!(sent(last).1, 8192, "{protocol:?}");
                assert!(last.to_string().contains(image_input::NOTE), "{protocol:?}");
            }
            server.abort();
        }
    }

    #[tokio::test]
    async fn repeated_refusals_reach_the_client() {
        let route = ProxyRoute::ClaudeMessages;
        // The same limit again is no new change. A smaller one is, twice.
        for (halve, values) in [
            (false, vec![ASKED, 8192]),
            (true, vec![ASKED, 16_000, 8_000]),
        ] {
            for stream in [true, false] {
                let (state, seen, server) = protocol_fixture_with_models(
                    route,
                    UpstreamProtocol::OpenAiChat,
                    json!(["fixture-model"]),
                    move |body| {
                        let (name, value) = sent(body);
                        let limit = if halve { value / 2 } else { 8192 };
                        error(&too_large(0, name, value, limit))
                    },
                )
                .await;
                let body = request(route, "fixture-model", stream);
                let response = send(&state, route, body, None).await;
                assert_eq!(response.status(), StatusCode::BAD_REQUEST);
                let bytes = collect_response_body(response).await;
                let reply: Value = serde_json::from_slice(&bytes).unwrap();
                let last = *values.last().unwrap();
                let limit = if halve { last / 2 } else { 8192 };
                assert_eq!(
                    reply["error"]["message"],
                    too_large(0, "max_tokens", last, limit)
                );
                let requests = seen.lock().unwrap().clone();
                assert_eq!(
                    requests.iter().map(|body| sent(body).1).collect::<Vec<_>>(),
                    values
                );
                state.drain_usage_finalizers().await;
                let usage = state.usage_snapshot().await;
                assert_eq!(usage.logs.len(), 1);
                assert_eq!(usage.logs[0].status_code, 400);
                server.abort();
            }
        }
    }

    #[tokio::test]
    async fn a_long_answer_is_shortened_and_a_long_prompt_is_not() {
        use UpstreamProtocol::*;
        for route in [ProxyRoute::ClaudeMessages, ProxyRoute::CodexResponses] {
            for protocol in [OpenAiChat, AnthropicMessages, OpenAiResponses] {
                for (prompt, fits, over) in [
                    (9_000, true, over_window as fn(u64, u64) -> String),
                    (31_000, false, over_window),
                    (9_000, true, over_window_by_output),
                    (31_000, false, over_window_by_output),
                ] {
                    let (state, seen, server) = protocol_fixture_with_models(
                        route,
                        protocol,
                        json!(["fixture-model"]),
                        move |body| {
                            let (_, value) = sent(body);
                            if prompt + value > 32_768 {
                                error(&over(prompt, value))
                            } else {
                                success(protocol, body)
                            }
                        },
                    )
                    .await;
                    let label = format!("{route:?} {protocol:?} {prompt}");
                    let body = request(route, "fixture-model", true);
                    let response = send(&state, route, body.clone(), None).await;
                    if fits {
                        assert_answered(response, route, true, &label).await;
                        let response = send(&state, route, body, None).await;
                        assert_answered(response, route, true, &label).await;
                        let requests = seen.lock().unwrap().clone();
                        assert_eq!(
                            requests.iter().map(|body| sent(body).1).collect::<Vec<_>>(),
                            [ASKED, 17_826, 17_826],
                            "{label}"
                        );
                    } else {
                        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{label}");
                        let bytes = collect_response_body(response).await;
                        let message = over(prompt, ASKED);
                        let expected = if route == ProxyRoute::CodexResponses {
                            json!({"error":context_length::error(&message)})
                        } else {
                            json!({"error":{"type":"invalid_request_error","message":message}})
                        };
                        assert_eq!(bytes, expected.to_string().as_bytes(), "{label}");
                        assert_eq!(seen.lock().unwrap().len(), 1, "{label}");
                        assert_context_usage(&state, None).await;
                    }
                    server.abort();
                }
            }
        }
    }

    #[tokio::test]
    async fn the_room_for_the_answer_follows_the_conversation() {
        use UpstreamProtocol::*;
        let route = ProxyRoute::ClaudeMessages;
        for protocol in [OpenAiChat, AnthropicMessages, OpenAiResponses] {
            for over in [over_window as fn(u64, u64) -> String, over_window_by_output] {
                // One token per byte, two in a dense conversation.
                let count = |body: &Value| {
                    let text = body.to_string();
                    text.len() as u64 * if text.contains("dense") { 2 } else { 1 }
                };
                let (state, seen, server) = protocol_fixture_with_models(
                    route,
                    protocol,
                    json!(["fixture-model"]),
                    move |body| {
                        let (_, value) = sent(body);
                        if count(body) + value > 32_768 {
                            error(&over(count(body), value))
                        } else {
                            success(protocol, body)
                        }
                    },
                )
                .await;
                for (text, calls) in [
                    // A long conversation is refused once, then known.
                    ("x".repeat(28_000), 2),
                    ("x".repeat(28_000), 1),
                    // A new one has the whole window, and shrinks as it grows.
                    ("hi".into(), 1),
                    ("x".repeat(20_000), 1),
                    ("x".repeat(26_000), 1),
                    // The estimate is too low here. The upstream corrects it.
                    (format!("dense{}", "x".repeat(10_000)), 2),
                    (format!("dense{}", "x".repeat(10_000)), 1),
                ] {
                    let label = format!("{protocol:?} {calls} {}", text.len());
                    let mut body = request(route, "fixture-model", true);
                    body["messages"][0]["content"] = json!(text);
                    seen.lock().unwrap().clear();
                    let response = send(&state, route, body, None).await;
                    assert_answered(response, route, true, &label).await;
                    let requests = seen.lock().unwrap().clone();
                    assert_eq!(requests.len(), calls, "{label}");
                    let (name, value) = sent(requests.last().unwrap());
                    let mut asked = requests.last().unwrap().clone();
                    asked[name] = json!(ASKED);
                    assert_eq!(value, (32_768 - count(&asked)) / 4 * 3, "{label}");
                    assert_eq!(value > 24_000, text == "hi", "{label}");
                }
                // Too little room: sent as asked, and the client hears why.
                let mut body = request(route, "fixture-model", true);
                body["messages"][0]["content"] = json!("x".repeat(31_000));
                seen.lock().unwrap().clear();
                let response = send(&state, route, body, None).await;
                assert_eq!(response.status(), StatusCode::BAD_REQUEST);
                let requests = seen.lock().unwrap().clone();
                assert_eq!(requests.len(), 1);
                assert_eq!(sent(&requests[0]).1, ASKED);
                let bytes = collect_response_body(response).await;
                let reply: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(reply["error"]["message"], over(count(&requests[0]), ASKED));
                server.abort();
            }
        }
    }
}
