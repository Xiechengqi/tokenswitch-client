#[test]
fn static_r5_all_26_profiles_compile_exact_rails_models_auth_and_routes() {
    let registry = crate::domain::providers::registry::provider_registry();
    let accounts = AccountStore::default();
    let profiles: Vec<_> = registry
        .profiles
        .iter()
        .filter(|profile| {
            profile.coding_plan.is_some()
                || matches!(
                    profile.profile_id.as_str(),
                    "claude.aws_bedrock_aksk"
                        | "claude.aws_bedrock_api_key"
                        | "claude.nvidia"
                        | "codex.nvidia"
                        | "claude.deepseek_api"
                        | "codex.deepseek_api"
                )
        })
        .collect();
    assert_eq!(profiles.len(), 26);
    for profile in profiles {
        let id = profile.profile_id.as_str();
        let coding = profile.coding_plan.as_ref();
        let model = coding
            .map(|contract| contract.models[0].id.as_str())
            .or(profile.default_upstream_model.as_deref())
            .unwrap();
        for stream in [false, true] {
            let execution = typed_execution(
                profile.app,
                id,
                Provider {
                    id: id.to_string(),
                    name: id.to_string(),
                    settings_config: json!({"apiKey":"provider-key","env":{"ANTHROPIC_BASE_URL":"https://bedrock-runtime.us-west-2.amazonaws.com","ANTHROPIC_AUTH_TOKEN":"provider-key","OPENAI_API_KEY":"provider-key","AWS_BEARER_TOKEN_BEDROCK":"provider-key","AWS_REGION":"us-west-2","AWS_ACCESS_KEY_ID":"AKIATESTSTATIC","AWS_SECRET_ACCESS_KEY":"test-secret","AWS_SESSION_TOKEN":"test-session"}}),
                    category: None,
                    meta: None,
                    extra: Default::default(),
                },
                &accounts,
                4,
            );
            let stored = execution.runtime_stored_view();
            let adapter = adapters::adapter_for(profile.app, stored.provider_type);
            let route = if profile.app == AppKind::Claude {
                ProxyRoute::ClaudeMessages
            } else {
                ProxyRoute::CodexResponses
            };
            let input = if profile.app == AppKind::Claude {
                json!({"model":model,"stream":stream,"max_tokens":128,"messages":[{"role":"user","content":"read"}],"tools":[{"name":"Read","input_schema":{"type":"object"}}]})
            } else {
                json!({"model":model,"stream":stream,"input":"read","tools":[{"type":"function","name":"Read","parameters":{"type":"object"}}]})
            };
            let mut request = adapter
                .transform_request_for_route(
                    Bytes::from(serde_json::to_vec(&input).unwrap()),
                    &stored,
                    route,
                    None,
                )
                .unwrap();
            execution.enforce_model_policy(&mut request).unwrap();
            execution.finalize_request(&mut request).unwrap();
            let mut endpoint = execution.resolve_endpoint(route, None, &request).unwrap();
            let mut headers = Vec::new();
            let auth = execution.materialize_auth(&accounts).unwrap();
            execution
                .apply_auth(&mut headers, &mut endpoint, &auth)
                .unwrap();
            execution
                .finalize_protocol_auth(&accounts, &mut request, &mut endpoint, &mut headers)
                .unwrap();
            execution
                .guard_coding_plan_request(route, &request, &endpoint, None)
                .unwrap();
            assert_eq!(request.actual_model.as_deref(), Some(model), "{id}");
            let header = headers
                .iter()
                .find(|(name, _)| {
                    name.eq_ignore_ascii_case("authorization")
                        || name.eq_ignore_ascii_case("x-api-key")
                })
                .unwrap();
            assert!(!header.1.is_empty(), "{id}");
            assert!(
                String::from_utf8_lossy(&request.body).contains("Read"),
                "{id}"
            );
            match id {
                "claude.aws_bedrock_aksk" | "claude.aws_bedrock_api_key" => {
                    let (mut catalog_url, mut catalog_headers) = adapters::bedrock_catalog_request(
                        &execution.runtime_stored_view(),
                        &execution.plan,
                    )
                    .unwrap();
                    execution
                        .apply_auth_for_method("GET", &mut catalog_headers, &mut catalog_url, &auth)
                        .unwrap();
                    assert_eq!(
                        catalog_url,
                        "https://bedrock.us-west-2.amazonaws.com/foundation-models"
                    );
                    let auth_header = &catalog_headers
                        .iter()
                        .find(|(name, _)| name == "authorization")
                        .unwrap()
                        .1;
                    if id == "claude.aws_bedrock_api_key" {
                        assert_eq!(auth_header, "Bearer provider-key");
                    } else {
                        assert!(auth_header.starts_with("AWS4-HMAC-SHA256 "));
                        assert!(catalog_headers
                            .iter()
                            .any(|(n, _)| n == "x-amz-security-token"));
                    }
                    // Run the same response projection for both independently
                    // authenticated requests, without dispatching a signed AWS request.
                    use crate::proxy::bedrock;
                    assert!(bedrock::is_profile(&stored));
                    let receipt = if stream {
                        let mut parser = bedrock::ConverseStream::new(model.to_owned());
                        parser.push(&bedrock::tests::text_stream()).unwrap();
                        let end = parser.finish().unwrap();
                        let data = std::str::from_utf8(&end)
                            .unwrap()
                            .lines()
                            .find_map(|line| line.strip_prefix("data: "))
                            .unwrap();
                        serde_json::from_str::<Value>(data).unwrap()
                    } else {
                        let body = json!({"output":{"message":{"role":"assistant","content":[{"text":"hello"}]}},
                            "stopReason":"end_turn","usage":{"inputTokens":11,"outputTokens":2,"totalTokens":13,
                            "cacheReadInputTokens":7,"cacheWriteInputTokens":3,
                            "cacheDetails":[{"ttl":"1h","inputTokens":2},{"ttl":"5m","inputTokens":1}]}});
                        serde_json::from_slice(
                            &bedrock::converse_json(&serde_json::to_vec(&body).unwrap(), model)
                                .unwrap(),
                        )
                        .unwrap()
                    };
                    let metered = crate::domain::usage::store::usage_from_json(&receipt);
                    assert_eq!(metered.cache_creation_tokens, Some(3));
                    assert_eq!(metered.cache_read_tokens, Some(7));
                    assert!(metered.cache_creation_details.is_some());
                    assert!(
                        endpoint.ends_with(if stream {
                            "/converse-stream"
                        } else {
                            "/converse"
                        }),
                        "{id}: {endpoint}"
                    );
                }
                "claude.deepseek_api" => {
                    assert_eq!(endpoint, "https://api.deepseek.com/anthropic/v1/messages")
                }
                "codex.deepseek_api" => {
                    assert_eq!(endpoint, "https://api.deepseek.com/v1/chat/completions")
                }
                "claude.nvidia" | "codex.nvidia" => assert_eq!(
                    endpoint,
                    "https://integrate.api.nvidia.com/v1/chat/completions"
                ),
                _ => {
                    let contract = execution.plan.coding_plan.as_ref().unwrap();
                    assert!(endpoint.starts_with(&contract.fixed_origin), "{id}");
                    assert!(execution
                        .guard_coding_plan_request(
                            route,
                            &request,
                            "https://other-region.invalid/v1/messages",
                            None
                        )
                        .is_err());
                }
            }
        }
    }
}

fn static_key_execution(app: AppKind, profile: &str, model: &str) -> ProviderExecution {
    let execution = typed_execution(
        app,
        profile,
        Provider {
            id: profile.into(),
            name: profile.into(),
            settings_config: json!({"apiKey":"static-fixture","env":{"ANTHROPIC_AUTH_TOKEN":"static-fixture","OPENAI_API_KEY":"static-fixture"},
            "modelMapping":{"mode":"single","upstreamModel":model}}),
            category: None,
            meta: None,
            extra: Default::default(),
        },
        &AccountStore::default(),
        1,
    );
    assert!(execution.managed_account_identity_target().is_none());
    assert!(execution.plan.coding_plan.is_none());
    execution
}

#[test]
fn nvidia_chat_keeps_model_parameters_and_terminal_usage_without_inferring_an_allowlist() {
    use crate::proxy::stream_transforms::StreamEventTransformer;
    for model in ["moonshotai/kimi-k2.5", "google/gemma-2-9b-it"] {
        let execution = static_key_execution(AppKind::Codex, "codex.nvidia", model);
        let stored = execution.runtime_stored_view();
        let request = json!({"model":"client","messages":[{"role":"user","content":"ping"}],
            "tools":[{"type":"function","function":{"name":"clock","parameters":{"type":"object"}}}],
            "response_format":{"type":"json_object"},"stream":true,"stream_options":{"include_usage":true}});
        let mut prepared = adapters::adapter_for(AppKind::Codex, ProviderType::Nvidia)
            .transform_request_for_route(
                Bytes::from(request.to_string()),
                &stored,
                ProxyRoute::CodexChatCompletions,
                None,
            )
            .unwrap();
        execution.enforce_model_policy(&mut prepared).unwrap();
        execution.finalize_request(&mut prepared).unwrap();
        let wire: Value = serde_json::from_slice(&prepared.body).unwrap();
        assert_eq!(wire["model"], model);
        for field in ["tools", "response_format", "stream_options"] {
            assert_eq!(wire[field], request[field], "{model} {field}");
        }
        let mut bridge = StreamEventTransformer::new(
            &stored,
            ProxyRoute::CodexResponses,
            prepared.responses_tool_context,
        );
        let mut output = Vec::new();
        for chunk in [
            json!({"id":"chat-fixture","model":model,"choices":[{"index":0,"delta":{"role":"assistant","content":"hello"},"finish_reason":null}]}),
            json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":7,"completion_tokens":2,"total_tokens":9,"prompt_tokens_details":{"cached_tokens":3}}}),
        ] {
            output.extend_from_slice(
                &bridge
                    .push(Bytes::from(format!("data: {chunk}\n\n")))
                    .unwrap(),
            );
        }
        output.extend_from_slice(
            &bridge
                .push(Bytes::from_static(b"data: [DONE]\n\n"))
                .unwrap(),
        );
        output.extend_from_slice(&bridge.finish().unwrap());
        let terminal = std::str::from_utf8(&output)
            .unwrap()
            .lines()
            .filter_map(|line| {
                let event = serde_json::from_str::<Value>(line.strip_prefix("data: ")?).ok()?;
                (event["type"] == "response.completed").then_some(event)
            })
            .collect::<Vec<_>>();
        assert_eq!(terminal.len(), 1);
        let metered = crate::domain::usage::store::usage_from_json(&terminal[0]["response"]);
        assert_eq!(
            (metered.total_tokens, metered.cache_read_tokens),
            (Some(9), Some(3))
        );
    }
}

#[test]
fn deepseek_api_key_preserves_native_thinking_and_tool_turns_without_filling_history() {
    for (app, id, route) in [
        (
            AppKind::Codex,
            "codex.deepseek_api",
            ProxyRoute::CodexChatCompletions,
        ),
        (
            AppKind::Claude,
            "claude.deepseek_api",
            ProxyRoute::ClaudeMessages,
        ),
    ] {
        let execution = static_key_execution(app, id, "deepseek-v4-flash");
        let stored = execution.runtime_stored_view();
        for enabled in [true, false] {
            let mut messages = if app == AppKind::Codex {
                json!([{"role":"user","content":"ask"},{"role":"assistant","content":null,
                    "tool_calls":[{"id":"call_1","type":"function","function":{"name":"clock","arguments":"{}"}}]},
                    {"role":"tool","tool_call_id":"call_1","content":"12"}])
            } else {
                json!([{"role":"user","content":"ask"},{"role":"assistant","content":[{"type":"tool_use","id":"call_1","name":"clock","input":{}}]},
                    {"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","content":"12"}]}])
            };
            if enabled {
                if app == AppKind::Codex {
                    messages[1]["reasoning_content"] = json!("fixture-history");
                } else {
                    messages[1]["content"].as_array_mut().unwrap().insert(0,json!({"type":"thinking","thinking":"fixture-history","signature":"fixture-signature"}));
                }
            }
            let input = json!({"model":"client","max_tokens":512,"messages":messages,
                "thinking":{"type":if enabled {"enabled"} else {"disabled"}},"fixture_unknown_flag":true});
            let mut request = adapters::adapter_for(app, stored.provider_type)
                .transform_request_for_route(Bytes::from(input.to_string()), &stored, route, None)
                .unwrap();
            execution.enforce_model_policy(&mut request).unwrap();
            execution.finalize_request(&mut request).unwrap();
            let wire: Value = serde_json::from_slice(&request.body).unwrap();
            for field in ["messages", "thinking", "fixture_unknown_flag"] {
                assert_eq!(wire[field], input[field], "{id} {field}");
            }
            assert_eq!(wire["model"], "deepseek-v4-flash");
        }
    }
}

#[test]
fn openrouter_keeps_the_bound_messages_or_responses_path_and_bearer() {
    for (app, id, route, path, driver, body) in [
        (
            AppKind::Claude,
            "claude.openrouter",
            ProxyRoute::ClaudeMessages,
            "messages",
            "http.anthropic_messages",
            json!({"model":"client","max_tokens":128,"messages":[{"role":"user","content":"hello"}]}),
        ),
        (
            AppKind::Codex,
            "codex.openrouter",
            ProxyRoute::CodexResponses,
            "responses",
            "http.openai_responses",
            json!({"model":"client","input":"hello","prompt_cache_key":"key-1"}),
        ),
    ] {
        let execution = static_key_execution(app, id, "provider/fixture");
        assert_eq!(execution.plan.driver_id.as_str(), driver);
        let stored = execution.runtime_stored_view();
        let mut request = adapters::adapter_for(app, stored.provider_type)
            .transform_request_for_route(Bytes::from(body.to_string()), &stored, route, None)
            .unwrap();
        execution.enforce_model_policy(&mut request).unwrap();
        execution.finalize_request(&mut request).unwrap();
        let mut endpoint = execution.resolve_endpoint(route, None, &request).unwrap();
        let mut headers = Vec::new();
        let auth = execution
            .materialize_auth(&AccountStore::default())
            .unwrap();
        execution
            .apply_auth(&mut headers, &mut endpoint, &auth)
            .unwrap();
        execution.finalize_outbound_identity(&mut headers).unwrap();
        assert_eq!(endpoint, format!("https://openrouter.ai/api/v1/{path}"));
        assert!(headers
            .iter()
            .any(|(name, value)| name.eq_ignore_ascii_case("authorization")
                && value == "Bearer static-fixture"));
        assert!(!headers.iter().any(|(name, _)| matches!(
            name.to_ascii_lowercase().as_str(),
            "chatgpt-account-id" | "x-api-key" | "originator"
        )));
        let wire: Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(wire["model"], "provider/fixture");
        assert_eq!(wire["prompt_cache_key"], body["prompt_cache_key"]);
    }
}
