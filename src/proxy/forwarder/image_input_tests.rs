mod image_input_tests {
    use super::chat_http_tests::{protocol_fixture_with_models, send};
    use super::*;
    use crate::domain::providers::registry::UpstreamProtocol;

    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    const DEEPSEEK: &str = "Failed to deserialize the JSON body into the target type: messages[0]: unknown variant `image_url`, expected `text` at line 1 column 278";

    fn error(status: u16, message: &str) -> Response {
        (
            StatusCode::from_u16(status).unwrap(),
            axum::Json(json!({"error":{"message":message}})),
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

    fn count(body: &Value, text: &str) -> usize {
        body.to_string().matches(text).count()
    }

    /// The request and the number of images in it.
    fn image_request(
        route: ProxyRoute,
        case: &str,
        model: &str,
        stream: bool,
    ) -> (Option<String>, Value, usize) {
        let data = format!("data:image/png;base64,{PNG}");
        let (text, image, key) = match route {
            ProxyRoute::ClaudeMessages => (
                json!({"type":"text","text":"look"}),
                json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":PNG},
                    "cache_control":{"type":"ephemeral"}}),
                "messages",
            ),
            ProxyRoute::CodexResponses => (
                json!({"type":"input_text","text":"look"}),
                json!({"type":"input_image","image_url":data}),
                "input",
            ),
            ProxyRoute::CodexChatCompletions => (
                json!({"type":"text","text":"look"}),
                json!({"type":"image_url","image_url":{"url":data}}),
                "messages",
            ),
            _ => (
                json!({"text":"look"}),
                json!({"inlineData":{"mimeType":"image/png","data":PNG}}),
                "contents",
            ),
        };
        let gemini = route == ProxyRoute::Gemini;
        let user = |parts: Value| {
            if gemini {
                json!({"role":"user","parts":parts})
            } else {
                json!({"role":"user","content":parts})
            }
        };
        let (turns, images) = match case {
            "one" => (vec![user(json!([text, image]))], 1),
            "two" => (vec![user(json!([image, text, image]))], 2),
            "history" => {
                let answer = match route {
                    ProxyRoute::Gemini => json!({"role":"model","parts":[{"text":"noted"}]}),
                    ProxyRoute::CodexResponses => {
                        json!({"role":"assistant","content":[{"type":"output_text","text":"noted"}]})
                    }
                    _ => json!({"role":"assistant","content":"noted"}),
                };
                (
                    vec![user(json!([text, image])), answer, user(json!([text]))],
                    1,
                )
            }
            "tool" => {
                let mut turns = vec![user(json!([text]))];
                turns.extend(match route {
                    ProxyRoute::ClaudeMessages => vec![
                        json!({"role":"assistant","content":[{"type":"tool_use","id":"call_1","name":"read","input":{"path":"a.png"}}]}),
                        json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","content":[text, image]}]}),
                    ],
                    ProxyRoute::CodexResponses => vec![
                        json!({"type":"function_call","call_id":"call_1","name":"read","arguments":"{\"path\":\"a.png\"}"}),
                        json!({"type":"function_call_output","call_id":"call_1","output":[text, image]}),
                    ],
                    ProxyRoute::CodexChatCompletions => vec![
                        json!({"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"read","arguments":"{\"path\":\"a.png\"}"}}]}),
                        json!({"role":"tool","tool_call_id":"call_1","content":[text, image]}),
                    ],
                    _ => vec![
                        json!({"role":"model","parts":[{"functionCall":{"id":"call_1","name":"read","args":{"path":"a.png"}}}]}),
                        json!({"role":"user","parts":[{"functionResponse":{"id":"call_1","name":"read","response":{"ok":true},"parts":[image]}}]}),
                    ],
                });
                (turns, 1)
            }
            _ => unreachable!(),
        };
        let (path, body) = r5_timing_input(route, model, stream);
        let mut body: Value = serde_json::from_slice(&body).unwrap();
        body[key] = json!(turns);
        (path, body, images)
    }

    /// What the retry must send: the same body with each image part replaced.
    fn with_notes(value: &Value) -> Value {
        match value {
            Value::Array(items) => items.iter().map(with_notes).collect(),
            Value::Object(map) => {
                let text = match map.get("type").and_then(Value::as_str) {
                    Some("input_image") => "input_text",
                    Some("image" | "image_url") => "text",
                    _ => {
                        return map
                            .iter()
                            .map(|(key, value)| (key.clone(), with_notes(value)))
                            .collect::<serde_json::Map<_, _>>()
                            .into()
                    }
                };
                let mut note = json!({"type":text,"text":image_input::NOTE});
                if let Some(cache) = map.get("cache_control") {
                    note["cache_control"] = cache.clone();
                }
                note
            }
            _ => value.clone(),
        }
    }

    // Codex Responses and Chat use the same provider ID and models at two
    // addresses, so this also proves that a new address is judged again.
    #[tokio::test]
    async fn text_only_upstreams_receive_notes_on_every_route_and_protocol() {
        use ProxyRoute::*;
        use UpstreamProtocol::*;
        for route in [ClaudeMessages, CodexResponses, CodexChatCompletions, Gemini] {
            for protocol in [OpenAiChat, AnthropicMessages, OpenAiResponses] {
                let (state, seen, server) = protocol_fixture_with_models(
                    route,
                    protocol,
                    json!(["fixture-model"]),
                    move |body| {
                        if count(body, PNG) > 0 {
                            error(400, DEEPSEEK)
                        } else {
                            success(protocol, body)
                        }
                    },
                )
                .await;
                let mut sends = 0u64;
                for stream in [true, false] {
                    for case in ["one", "two", "tool", "history"] {
                        let label = format!("{route:?} {protocol:?} {case} stream={stream}");
                        // A new model is judged again at the same address.
                        let model = format!("relay-{case}-{stream}");
                        let (path, body, images) = image_request(route, case, &model, stream);
                        for calls in [2, 1] {
                            seen.lock().unwrap().clear();
                            let response = send(&state, route, body.clone(), path.clone()).await;
                            assert_eq!(response.status(), StatusCode::OK, "{label}");
                            let bytes = collect_response_body(response).await;
                            if route == CodexResponses && !stream {
                                let reply: Value = serde_json::from_slice(&bytes).unwrap();
                                assert_eq!(reply["status"], "completed", "{label}");
                                assert!(count(&reply, "hello") > 0, "{label}");
                            } else {
                                assert_line_ending_delivery(&bytes, route, stream, "hello");
                            }
                            sends += 1;
                            let requests = seen.lock().unwrap().clone();
                            assert_eq!(requests.len(), calls, "{label}");
                            let last = requests.last().unwrap();
                            assert_eq!(last["model"], model, "{label}");
                            assert_eq!(count(last, PNG), 0, "{label}");
                            assert_eq!(count(last, image_input::NOTE), images, "{label}");
                            if calls == 2 {
                                assert_eq!(count(&requests[0], PNG), images, "{label}");
                                assert_eq!(last, &with_notes(&requests[0]), "{label}");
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
                let shares = state.shares.read().await;
                let share = &shares.shares[0];
                assert_eq!(
                    (share.requests_count, share.tokens_used),
                    (sends, sends * 2),
                    "{route:?} {protocol:?}"
                );
                drop(shares);
                server.abort();
            }
        }
    }

    #[tokio::test]
    async fn only_a_refusal_of_image_input_sends_the_request_again() {
        let route = ProxyRoute::ClaudeMessages;
        for (status, message, calls) in [
            (404, "No endpoints found that support image input", 2),
            (
                400,
                "messages[0].content.type 参数非法，取值范围 ['text']",
                2,
            ),
            (400, "Model only support text input Request id: 021783", 2),
            (415, "This model does not support image input.", 2),
            (422, "qwen3 is not a multimodal model", 2),
            (501, "image_url is only supported by certain models", 2),
            (400, "image exceeds 5 MB maximum", 1),
            (400, "Could not process image", 1),
            (422, "At most 4 image(s) may be provided in one request.", 1),
            (404, "The model `fixture-model` does not exist", 1),
            (403, "This model does not support image input.", 1),
        ] {
            let (state, seen, server) = protocol_fixture_with_models(
                route,
                UpstreamProtocol::OpenAiChat,
                json!(["fixture-model"]),
                move |body| {
                    if count(body, PNG) > 0 {
                        error(status, message)
                    } else {
                        success(UpstreamProtocol::OpenAiChat, body)
                    }
                },
            )
            .await;
            let (path, body, _) = image_request(route, "one", "fixture-model", true);
            let response = send(&state, route, body, path).await;
            assert_eq!(
                response.status().as_u16(),
                if calls == 2 { 200 } else { status },
                "{message}"
            );
            let bytes = collect_response_body(response).await;
            if calls == 1 {
                let text = String::from_utf8(bytes.to_vec()).unwrap();
                assert!(text.contains(message), "{text}");
            }
            assert_eq!(seen.lock().unwrap().len(), calls, "{message}");
            state.drain_usage_finalizers().await;
            assert_eq!(state.usage_snapshot().await.logs.len(), 1, "{message}");
            server.abort();
        }
    }

    #[tokio::test]
    async fn a_refusal_after_output_is_neither_retried_nor_remembered() {
        let route = ProxyRoute::ClaudeMessages;
        for protocol in [
            UpstreamProtocol::OpenAiChat,
            UpstreamProtocol::AnthropicMessages,
        ] {
            let (state, seen, server) = protocol_fixture_with_models(
                route,
                protocol,
                json!(["fixture-model"]),
                move |_| {
                    let sse = if protocol == UpstreamProtocol::OpenAiChat {
                        let first = json!({"id":"chatcmpl-late","object":"chat.completion.chunk","model":"fixture-model","choices":[{"index":0,"delta":{"role":"assistant","content":"hello"},"finish_reason":null}]});
                        format!("data: {first}\n\ndata: {{\"error\":{{\"message\":\"This model does not support image input\"}}}}\n\n")
                    } else {
                        format!("{CLAUDE_TIMING_CONTENT}event: error\ndata: {{\"type\":\"error\",\"error\":{{\"type\":\"invalid_request_error\",\"message\":\"This model does not support image input\"}}}}\n\n")
                    };
                    ([(CONTENT_TYPE, "text/event-stream")], sse).into_response()
                },
            )
            .await;
            let (path, body, _) = image_request(route, "one", "fixture-model", true);
            for calls in 1..=2 {
                let response = send(&state, route, body.clone(), path.clone()).await;
                assert_eq!(response.status(), StatusCode::OK);
                let _ = axum::body::to_bytes(response.into_body(), 65536).await;
                let requests = seen.lock().unwrap();
                assert_eq!(requests.len(), calls, "{protocol:?}");
                assert_eq!(count(&requests[calls - 1], PNG), 1, "{protocol:?}");
            }
            server.abort();
        }
    }

    #[tokio::test]
    async fn image_and_field_retries_share_three_requests() {
        let route = ProxyRoute::ClaudeMessages;
        for (refuse_effort, status) in [(false, 200), (true, 400)] {
            let (state, seen, server) = protocol_fixture_with_models(
                route,
                UpstreamProtocol::OpenAiChat,
                json!(["fixture-model"]),
                move |body| {
                    if body.get("stream_options").is_some() {
                        error(400, "unknown field stream_options")
                    } else if refuse_effort && body.get("reasoning_effort").is_some() {
                        error(400, "unsupported reasoning_effort")
                    } else if count(body, PNG) > 0 {
                        error(400, DEEPSEEK)
                    } else {
                        success(UpstreamProtocol::OpenAiChat, body)
                    }
                },
            )
            .await;
            let (path, mut body, _) = image_request(route, "one", "fixture-model", true);
            body["output_config"] = json!({"effort":"high"});
            let response = send(&state, route, body.clone(), path.clone()).await;
            assert_eq!(response.status().as_u16(), status);
            let bytes = collect_response_body(response).await;
            if status == 400 {
                assert!(String::from_utf8_lossy(&bytes).contains("unknown variant"));
            }
            assert_eq!(seen.lock().unwrap().len(), 3);
            state.drain_usage_finalizers().await;
            assert_eq!(state.usage_snapshot().await.logs.len(), 1);
            // Everything learned above applies to the next request.
            let response = send(&state, route, body, path).await;
            assert_eq!(response.status(), StatusCode::OK);
            let _ = collect_response_body(response).await;
            assert_eq!(seen.lock().unwrap().len(), 4);
            server.abort();
        }
    }

    #[tokio::test]
    async fn a_declared_text_only_model_gets_the_note_on_the_first_request() {
        let route = ProxyRoute::ClaudeMessages;
        for (model, notes) in [
            (json!({"id":"fixture-model","input_modalities":["text"]}), 1),
            (
                json!({"id":"fixture-model","input_modalities":["text","image"]}),
                0,
            ),
            (json!({"id":"fixture-model"}), 0),
        ] {
            let (state, seen, server) = protocol_fixture_with_models(
                route,
                UpstreamProtocol::OpenAiChat,
                json!([model]),
                |body| success(UpstreamProtocol::OpenAiChat, body),
            )
            .await;
            let (path, body, _) = image_request(route, "one", "fixture-model", true);
            let response = send(&state, route, body, path).await;
            assert_eq!(response.status(), StatusCode::OK);
            let _ = collect_response_body(response).await;
            let requests = seen.lock().unwrap();
            assert_eq!(requests.len(), 1, "{model}");
            assert_eq!(count(&requests[0], image_input::NOTE), notes, "{model}");
            assert_eq!(count(&requests[0], PNG), 1 - notes, "{model}");
            server.abort();
        }
    }
}

#[test]
fn image_refusals_match_only_statements_about_the_model() {
    let image_statuses = [400, 415, 422, 501];
    for message in [
        "Failed to deserialize the JSON body into the target type: messages[0]: unknown variant `image_url`, expected `text` at line 1 column 278",
        "unknown variant `image`, expected one of `text`, `tool_use`, `tool_result`",
        "unknown variant `input_image`, expected `input_text`",
        "messages[3].content.type 参数非法，取值范围 ['text']",
        "Model only support text input Request id: 0217830000000000",
        "Model only supports text input.",
        "Invalid content type. image_url is only supported by certain models.",
        "This model does not support image input",
        "deepseek-chat does not support image inputs.",
        "model does not support image input for this model",
        "Qwen/Qwen3-Coder is not a multimodal model",
        "At most 0 image(s) may be provided in one request.",
    ] {
        for status in 400..600 {
            assert_eq!(
                image_input::text_only(StatusCode::from_u16(status).unwrap(), message),
                image_statuses.contains(&status),
                "{status} {message}"
            );
        }
        // JSON, a bare string, and a relay that nests the upstream body.
        for body in [
            json!({"error":{"message":message,"code":400},"user_id":"user_fixture"}),
            json!({"error":message}),
            json!({"detail":[{"msg":message}]}),
            json!({"error":{"message":"Provider returned error","metadata":{"raw":json!({"error":{"message":message}}).to_string()}}}),
            json!(message),
        ] {
            assert!(
                chat_http::image_rejected(StatusCode::BAD_REQUEST, body.to_string().as_bytes()),
                "{body}"
            );
        }
        for evidence in ["choices", "output", "content"] {
            let mut body = json!({"error":{"message":message}});
            body[evidence] = json!([{"type":"text","text":"hello"}]);
            assert!(
                !chat_http::image_rejected(StatusCode::BAD_REQUEST, body.to_string().as_bytes()),
                "{body}"
            );
        }
    }
    let openrouter = "No endpoints found that support image input";
    for status in 400..600 {
        assert_eq!(
            image_input::text_only(StatusCode::from_u16(status).unwrap(), openrouter),
            status == 404,
            "{status}"
        );
    }
    for message in [
        "image exceeds 5 MB maximum: 7340032 bytes > 5242880 bytes",
        "This model does not support image input larger than 20MB",
        "This model does not support image inputs: image/tiff",
        "This model does not support image input (webp)",
        "Could not process image",
        "Invalid image format. Supported: png, jpeg, gif, webp",
        "Invalid base64 image_url",
        "At most 4 image(s) may be provided in one request.",
        "At most 10 image(s) may be provided in one request.",
        "too many images in request: 120 > 100",
        "Failed to download image from image_url",
        "Timeout while fetching image_url",
        "Your input image may contain content that is not allowed by our safety system",
        "This model does not support image generation",
        "No endpoints found that support image output",
        "messages.content.type 参数非法，取值范围 ['text','image_url']",
        "unknown variant `image`, expected one of `text`, `image_url`",
        "unknown variant `image_url`, expected one of `text`, `input_image`",
        "unknown variant `video_url`, expected `text`",
        "invalid value for image_url.detail",
        "The model `fixture-model` does not exist",
        "No endpoints found for fixture-model.",
        "404 page not found",
        "Rate limit reached for image input",
        "max_tokens is too large",
        "image_url",
        "",
    ] {
        for status in [400, 404, 413, 415, 422, 429, 501, 503] {
            assert!(
                !image_input::text_only(StatusCode::from_u16(status).unwrap(), message),
                "{status} {message}"
            );
        }
    }
}

#[test]
fn image_replacement_keeps_tools_cache_points_and_untouched_bytes() {
    let image = json!({"type":"image","source":{"type":"url","url":"https://example.test/a.png"}});
    let mut cached = image.clone();
    cached["cache_control"] = json!({"type":"ephemeral","ttl":"1h"});
    let mut body = json!({
        "tools":[{"name":"draw","input_schema":{"properties":{"kind":{"type":"image"}}}}],
        "messages":[
            {"role":"assistant","content":[{"type":"tool_use","id":"call_1","name":"draw","input":{"parts":[image]}}]},
            {"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","is_error":false,"content":[image, cached]}]},
            {"role":"user","content":"{\"type\":\"image\"}"}
        ],
        "input":[
            {"type":"function_call","call_id":"call_2","arguments":"{\"type\":\"input_image\"}"},
            {"type":"function_call_output","call_id":"call_2","output":[{"type":"input_image","image_url":"https://example.test/b.png"}]}
        ]
    });
    let mut expected = body.clone();
    let note = json!({"type":"text","text":image_input::NOTE});
    let mut cached_note = note.clone();
    cached_note["cache_control"] = json!({"type":"ephemeral","ttl":"1h"});
    expected["messages"][1]["content"][0]["content"] = json!([note, cached_note]);
    expected["input"][1]["output"] = json!([{"type":"input_text","text":image_input::NOTE}]);
    assert!(image_input::replace(&mut body));
    assert_eq!(body, expected);
    assert!(!image_input::replace(&mut body));

    for text in [
        r#"{ "messages" : [ {"role":"user","content":"an image"} ],  "b":1, "a":2 }"#,
        // A tool schema mentions the type, but no message part carries one.
        r#"{ "tools":[{"input_schema":{"type":"image"}}], "messages" : [ {"role":"user","content":"hi"} ] }"#,
    ] {
        let original = Bytes::from_static(text.as_bytes());
        let mut wire = original.clone();
        chat_http::omit(
            &mut wire,
            chat_http::Fields::from([chat_http::Field::Image]),
        )
        .unwrap();
        // The same buffer: neither rewritten nor copied.
        assert_eq!((wire.as_ptr(), &wire), (original.as_ptr(), &original));
    }
}
