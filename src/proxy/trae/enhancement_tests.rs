fn solo_wire(event: &str, value: Value) -> String {
    format!("event: {event}\ndata: {value}\n\n")
}

fn weather_contract(choice: &str) -> TraeToolContract {
    TraeToolContract::from_payload(&json!({
        "tools":[{"type":"function","function":{"name":"Weather","parameters":{"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}}}],
        "tool_choice":choice
    })).unwrap()
}

#[test]
fn trae_queue_and_fragmented_parallel_tool_identity_placeholders() {
    let mut decoder = TraeSseDecoder::with_contract("fixture", weather_contract("required"));
    let wire = solo_wire("progress_notice", json!("Processing_fixture"))
        + &solo_wire(
            "output",
            json!({"tool_calls":[
                {"index":0,"id":"c0","type":"function","function_call":{"name":"Weather","arguments":"{\"city\":"}},
                {"index":1,"id":"c1","type":"function","function_call":{"name":"Weather","arguments":"{\"city\":"}}
            ]}),
        )
        + &solo_wire(
            "output",
            json!({"tool_calls":[
                {"index":1,"id":"","type":"","function_call":{"name":"","arguments":"\"北京\"}"}},
                {"index":0,"id":"","type":"","function_call":{"name":"","arguments":"\"南京\"}"}}
            ]}),
        )
        + &solo_wire("done", json!({"finish_reason":"stop"}));
    let mut streamed = Vec::new();
    // Includes splits inside UTF-8 scalars and inside SSE/JSON syntax.
    for byte in wire.as_bytes() {
        streamed.extend_from_slice(
            &decoder
                .push_classified(Bytes::copy_from_slice(&[*byte]))
                .unwrap(),
        );
    }
    assert!(!String::from_utf8_lossy(&streamed).contains("[DONE]"));
    decoder.finish_classified().unwrap();
    let response = decoder.into_chat_completion().unwrap();
    assert_eq!(response["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(
        response["choices"][0]["message"]["tool_calls"][1]["function"]["arguments"],
        "{\"city\":\"北京\"}"
    );
}

#[test]
fn trae_tool_completion_rejects_non_objects_truncation_and_undeclared_calls() {
    for (name, arguments, reason) in [
        ("Weather", "[]", "stop"),
        ("Weather", "null", "stop"),
        ("Weather", "{\"city\":\"x\"}", "length"),
        ("Weather", "", "length"),
        ("Weather", "{\"city\":", "stop"),
        ("Other", "{}", "stop"),
        ("Weather", "{}", "stop"),
    ] {
        let mut decoder = TraeSseDecoder::with_contract("fixture", weather_contract("auto"));
        let wire = solo_wire(
            "output",
            json!({"tool_calls":[{"index":0,"id":"c","function_call":{"name":name,"arguments":arguments}}]}),
        ) + &solo_wire("done", json!({"finish_reason":reason}));
        assert!(
            decoder
                .push_classified(Bytes::from(wire))
                .and_then(|_| decoder.finish_classified())
                .is_err(),
            "{name} / {arguments} / {reason}"
        );
    }
    let mut required = TraeSseDecoder::with_contract("fixture", weather_contract("required"));
    assert!(required
        .push_classified(Bytes::from(solo_wire("done", json!({}))))
        .is_err());
}

#[test]
fn trae_tool_history_backfills_names_without_trimming_ids_or_losing_empty_results() {
    let request = json!({"messages":[
        {"role":"developer","content":"first"}, {"role":"system","content":"second"},
        {"role":"assistant","content":null,"tool_calls":[{"id":"c","function":{"name":"Weather","arguments":"{}"}}]},
        {"role":"tool","tool_call_id":"c","content":""},
        {"role":"user","content":"continue"}
    ]});
    let payload = build_trae_payload(&request, &capability().id, &capability()).unwrap();
    assert_eq!(payload["messages"][0]["role"], "system");
    assert_eq!(payload["messages"][1]["content"][0]["text"], "second");
    assert_eq!(payload["messages"][3]["name"], "Weather");
    assert_eq!(payload["messages"][3]["content"][0]["text"], "");
    for id in [" c", "c ", "unknown"] {
        let mut invalid = request.clone();
        invalid["messages"][3]["tool_call_id"] = json!(id);
        assert!(build_trae_payload(&invalid, &capability().id, &capability()).is_err());
    }
}

#[test]
fn trae_parameter_aliases_and_constraints_have_explicit_semantics() {
    for alias in ["max_tokens", "max_completion_tokens", "max_output_tokens"] {
        let mut request =
            json!({"messages":[{"role":"user","content":"hi"}],"reasoning":{"effort":"high"}});
        request[alias] = json!(32);
        let payload = build_trae_payload(&request, &capability().id, &capability()).unwrap();
        assert_eq!(payload["max_tokens"], 32);
        assert_eq!(payload["reasoning_effort_level"], "high");
        assert!(payload.get("reasoning").is_none());
    }
    for controls in [
        json!({"max_tokens":32,"max_completion_tokens":16}),
        json!({"max_tokens":0}),
        json!({"temperature":3}),
        json!({"response_format":{"type":"json_schema","schema":{}}}),
        json!({"tool_choice":"required"}),
        json!({"reasoning_effort":"high","reasoning":{"effort":"low"}}),
    ] {
        let mut request = json!({"messages":[{"role":"user","content":"hi"}]});
        request
            .as_object_mut()
            .unwrap()
            .extend(controls.as_object().unwrap().clone());
        assert!(
            build_trae_payload(&request, &capability().id, &capability()).is_err(),
            "{controls}"
        );
    }
}

#[test]
fn trae_sse_transport_supports_multiline_data_and_all_line_endings() {
    for newline in ["\n", "\r\n", "\r"] {
        let wire = [
            "id: fixture",
            "event: output",
            "data: {",
            "data: \"response\":\"hi\"}",
            "",
            "event: done",
            "data: {}",
            "",
            "",
        ]
        .join(newline);
        let mut decoder = TraeSseDecoder::new("fixture");
        decoder.push_classified(Bytes::from(wire)).unwrap();
        decoder.finish_classified().unwrap();
        assert_eq!(
            decoder.into_chat_completion().unwrap()["choices"][0]["message"]["content"],
            "hi"
        );
    }
}

#[test]
fn trae_raw_images_and_opt_in_tool_contract_preserve_history_and_parameters() {
    let mut caps = capability();
    caps.max_mode = false;
    let request = json!({"messages":[{"role":"system","content":"first"},{"role":"developer","content":"second"},{"role":"assistant","tool_calls":[{"id":"call-1","function":{"name":"lookup","arguments":"{\"n\":1}"}}]},{"role":"tool","tool_call_id":"call-1","content":""},{"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,AA=="}}]}],"tools":[{"type":"function","function":{"name":"lookup","parameters":{"type":"object","properties":{"n":{"type":"integer"}},"required":["n"]}}}],"tool_choice":"required","max_output_tokens":128,"temperature":0.5,"top_p":0.9,"stop":"end","reasoning":{"effort":"high"}});
    assert!(build_raw_payload(&request, &caps.id, &caps, false)
        .unwrap_err()
        .contains("explicit"));
    let history_only = json!({"messages":request["messages"]});
    assert!(build_raw_payload(&history_only, &caps.id, &caps, false).is_err());
    assert!(build_raw_payload(&history_only, &caps.id, &caps, true).is_ok());
    let (body, contract) = build_raw_payload(&request, &caps.id, &caps, true).unwrap();
    assert!(body.get("function").is_none());
    assert!(body.get("config_name").is_none());
    assert!(body.get("tools").is_none());
    assert_eq!(body["parameters"]["max_tokens"], 128);
    assert_eq!(body["parameters"]["reasoning_effort_level"], "high");
    let serialized = body.to_string();
    assert!(
        serialized.contains("first")
            && serialized.contains("second")
            && serialized.contains("data:image/png")
    );
    assert!(serialized.contains("call-1"));
    let mut decoder = TraeSseDecoder::with_raw(&caps.id, contract, true);
    let text =
        "<|FunctionCallBegin|>[{\"name\":\"lookup\",\"parameters\":{\"n\":2}}]<|FunctionCallEnd|>";
    let mut emitted = String::new();
    for character in text.chars() {
        let chunk = format!("data: {}\n\n", json!({"response":character.to_string()}));
        emitted.push_str(
            std::str::from_utf8(&decoder.push_classified(Bytes::from(chunk)).unwrap()).unwrap(),
        );
    }
    decoder
        .push_classified(Bytes::from_static(b"data: [DONE]\n\n"))
        .unwrap();
    decoder.finish_classified().unwrap();
    assert!(!emitted.contains("FunctionCallBegin"));
    let result = decoder.into_chat_completion().unwrap();
    assert_eq!(result["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(
        result["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
        "{\"n\":2}"
    );
}

#[test]
fn trae_raw_truncated_or_unknown_tool_markers_never_complete() {
    for text in [
        "<|FunctionCallBegin|>[",
        "<|FunctionCallBegin|>[{\"name\":\"unknown\",\"parameters\":{}}]<|FunctionCallEnd|>",
        "<|FunctionCallBegin|>[{\"name\":\"lookup\",\"parameters\":null}]<|FunctionCallEnd|>",
    ] {
        let contract=TraeToolContract::from_payload(&json!({"tools":[{"function":{"name":"lookup","parameters":{"type":"object","properties":{}}}}]})).unwrap();
        let mut decoder = TraeSseDecoder::with_raw("model", contract, true);
        let wire = format!(
            "event: output\ndata: {}\n\nevent: done\ndata: {{}}\n\n",
            json!({"response":text})
        );
        assert!(decoder.push_classified(Bytes::from(wire)).is_err());
        assert!(!decoder.is_terminal());
    }
}

#[test]
fn trae_usage_details_and_memory_exhaustion_remain_explicit() {
    let mut decoder = TraeSseDecoder::new("model");
    decoder.push_classified(Bytes::from_static(b"event: token_usage\ndata: {\"prompt_tokens\":10,\"completion_tokens\":4,\"cache_read_input_tokens\":3,\"cache_creation_input_tokens\":2,\"reasoning_tokens\":1}\n\nevent: done\ndata: {}\n\n")).unwrap();
    decoder.finish_classified().unwrap();
    let result = decoder.into_chat_completion().unwrap();
    assert_eq!(result["usage"]["total_tokens"], 14);
    assert_eq!(result["usage"]["prompt_tokens_details"]["cached_tokens"], 3);
    assert_eq!(
        result["usage"]["completion_tokens_details"]["reasoning_tokens"],
        1
    );
    let budget = super::super::request_memory::RequestMemoryBudget::new(4096);
    {
        let mut decoder = TraeSseDecoder::new("model");
        decoder.attach_memory(Some(budget.clone())).unwrap();
        let error = decoder
            .push_classified(Bytes::from_static(
                b"event: output\ndata: {\"response\":\"hello\"}\n\n",
            ))
            .unwrap_err()
            .into_proxy_error();
        assert_eq!(error.status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    }
    assert_eq!(budget.snapshot().used_bytes, 0);
    for value in [
        json!({"prompt_tokens":-1}),
        json!({"completion_tokens":1.5}),
        json!({"prompt_tokens":1,"cache_read_input_tokens":2}),
    ] {
        let mut decoder = TraeSseDecoder::new("model");
        assert!(decoder
            .push_classified(Bytes::from(format!(
                "event: token_usage\ndata: {value}\n\n"
            )))
            .is_err());
    }
}

#[test]
fn raw_model_output_boundary_and_explicit_image_denial_match_catalog() {
    let mut caps = capability();
    caps.max_output_tokens = Some(32000);
    let image = json!({"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,AA=="}}]}],"max_tokens":32000});
    for vision in [None, Some(true), Some(false)] {
        caps.supports_images = vision;
        let result = build_raw_payload(&image, &caps.id, &caps, false);
        if vision == Some(false) {
            assert!(result.unwrap_err().contains("does not support image"));
        } else {
            assert_eq!(result.unwrap().0["parameters"]["max_tokens"], 32000);
        }
    }
    let text = json!({"messages":[{"role":"user","content":"hi"}],"max_tokens":32001});
    assert!(build_raw_payload(&text, &caps.id, &caps, false)
        .unwrap_err()
        .contains("exceeds"));
}

#[test]
fn trae_refusal_overrides_transport_authentication() {
    for (code, status) in [
        (4001, 400),
        (4008, 429),
        (4015, 403),
        (4019, 403),
        (4023, 400),
    ] {
        let e = TraeUpstreamError::from_status_body(
            401,
            &serde_json::to_vec(&json!({"error":{"code":code,"message":"private diagnostic"}}))
                .unwrap(),
        );
        assert!(!e.is_authentication_failure());
        assert_eq!(e.downstream_status().as_u16(), status);
        assert!(!e.into_proxy_error().message.contains("private diagnostic"));
    }
}

#[test]
fn trae_no_tool_identity_or_argument_before_verified_eof() {
    let mut decoder = TraeSseDecoder::with_contract("fixture", weather_contract("required"));
    let wire = solo_wire(
        "output",
        json!({"response":"now","tool_calls":[{"index":0,"id":"private-call","function_call":{"name":"Weather","arguments":"{\"city\":\"x\"}"}}]}),
    );
    let first = decoder.push_classified(Bytes::from(wire)).unwrap();
    let first = std::str::from_utf8(&first).unwrap();
    assert!(first.contains("now") && !first.contains("private-call"));
    assert!(decoder
        .push_classified(Bytes::from(solo_wire("done", json!({}))))
        .unwrap()
        .is_empty());
    let last = decoder.finish_classified().unwrap();
    assert!(std::str::from_utf8(&last).unwrap().contains("private-call"));
}

#[test]
fn trae_native_levels_are_model_specific_and_preserve_omission() {
    for raw in [false, true] {
        for disabled in [false, true] {
            let row = json!({"config_name":"Example","model_name":"Example","display_config":{"display_name":"Example","model_capability":"reasoning_model"},"reasoning_effort_config":{"support_thinking":!disabled,"options":["light","high","extra_high"],"default_level":"light"}});
            let catalog = if raw {
                super::super::trae_runtime::parse_trae_raw_catalog(&json!({"model_configs":[row]}))
            } else {
                super::super::trae_runtime::parse_trae_model_catalog(
                    &json!({"config_info_list":[row]}),
                )
            }
            .unwrap();
            let cap = &catalog.capabilities["Example"];
            for (external, native) in [
                ("low", "light"),
                ("high", "high"),
                ("xhigh", "extra_high"),
                ("medium", ""),
                ("", ""),
            ] {
                let mut request = json!({"messages":[{"role":"user","content":"ok"}]});
                if !external.is_empty() {
                    request["reasoning_effort"] = json!(external);
                }
                let payload = if raw {
                    build_raw_payload(&request, "Example", cap, false).map(|p| p.0)
                } else {
                    build_trae_payload(&request, "Example", cap)
                };
                if !external.is_empty() && (disabled || native.is_empty()) {
                    assert!(payload.is_err());
                    continue;
                }
                let payload = payload.unwrap();
                let wire = if raw {
                    &payload["parameters"]
                } else {
                    &payload
                };
                if external.is_empty() {
                    assert!(wire.get("reasoning_effort_level").is_none());
                } else {
                    assert_eq!(wire["reasoning_effort_level"], native);
                    assert_eq!(
                        wire_effort_for_diagnostics(&payload, raw).as_deref(),
                        Some(external)
                    );
                }
            }
        }
    }
}

#[test]
fn trae_embedded_and_late_usage_survives_fragmented_wire_and_missing_is_distinct() {
    for lines in [false, true] {
        for usage in [false, true] {
            let mut decoder = TraeSseDecoder::new("fixture");
            if lines {
                decoder.enable_verified_lines();
            }
            let mut frames = vec![("output", json!({"response":"片段","finish_reason":"stop"}))];
            if usage {
                frames[0].1["usage"] = json!({"prompt_tokens":7,"cache_read_input_tokens":2});
                frames.push(("token_usage", json!({"completion_tokens":0})));
            }
            let mut done = json!({});
            if usage {
                done["token_usage"] = json!({"reasoning_tokens":0});
            }
            if !lines {
                frames.push(("done", done));
            }
            let mut bytes = String::new();
            for (name, value) in frames {
                if lines {
                    bytes.push_str(&format!("data:{value}\r\n"));
                } else {
                    bytes.push_str(&solo_wire(name, value));
                }
            }
            if lines {
                bytes.push_str("data:[DONE]\n");
            }
            let mut partial = false;
            for b in bytes.bytes() {
                partial |= !decoder
                    .push_classified(Bytes::from(vec![b]))
                    .unwrap()
                    .is_empty();
            }
            assert!(partial && !decoder.is_terminal());
            decoder.finish_classified().unwrap();
            let result = decoder.into_chat_completion().unwrap();
            assert_eq!(result.get("usage").is_some(), usage);
            if usage {
                assert_eq!(result["usage"]["total_tokens"], 7);
                assert_eq!(result["usage"]["completion_tokens"], 0);
                assert_eq!(result["usage"]["prompt_tokens_details"]["cached_tokens"], 2);
            }
        }
    }
    for suffix in [
        "",
        "data:[DONE]\ndata:[DONE]\n",
        "data:[DONE]\ndata:{\"response\":\"late\"}\n",
        "data:{\"error\":\"bad\"}\n",
    ] {
        let mut decoder = TraeSseDecoder::new("fixture");
        decoder.enable_verified_lines();
        let result = decoder.push_classified(Bytes::from(format!(
            "data:{{\"response\":\"a\"}}\n{suffix}"
        )));
        assert!(result.is_err() || decoder.finish_classified().is_err());
    }
}

#[test]
fn trae_solo_images_are_inline_user_only_ordered_and_bounded() {
    use base64::Engine;
    let mut cap = capability();
    cap.solo.images = true;
    cap.supports_images = Some(true);
    let inline = |mime: &str, bytes: &[u8]| json!({"type":"image_url","image_url":{"url":format!("data:{mime};base64,{}",base64::engine::general_purpose::STANDARD.encode(bytes))}});
    let png = inline("image/png", b"\x89PNG\r\n\x1a\n0000");
    let parts = json!([png,{"type":"text","text":"describe"},inline("image/gif",b"GIF89a012345"),inline("image/jpeg",b"\xff\xd8\xff123456789"),inline("image/webp",b"RIFF1234WEBP")]);
    let valid = json!({"messages":[{"role":"user","content":parts}]});
    let result = build_trae_payload(&valid, &cap.id, &cap).unwrap();
    assert_eq!(result["messages"][0]["content"], parts);
    for request in [
        json!({"messages":[{"role":"assistant","content":[png]}]}),
        json!({"messages":[{"role":"user","content":vec![png.clone();9]}]}),
        json!({"messages":[{"role":"user","content":[inline("image/jpeg",b"GIF89a012345")]}]}),
        json!({"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"https://example.invalid/pic"}}]}]}),
        json!({"messages":[{"role":"user","content":[{"type":"image_url","image_url":{"url":"data:image/png;base64,not valid"}}]}]}),
        json!({"input":[{"type":"custom_tool_call_output","output":[png]}]}),
        json!({"messages":[{"role":"user","content":[{"type":"tool_result","content":[png]}]}]}),
    ] {
        assert!(media::validate_solo_media(&request).is_err());
    }
    let mut bytes = vec![0u8; 5 * 1024 * 1024 + 1];
    bytes[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
    let oversized = inline("image/png", &bytes);
    assert!(media::validate_solo_media(
        &json!({"messages":[{"role":"user","content":[oversized]}]})
    )
    .is_err());
    bytes.pop();
    let exact = inline("image/png", &bytes);
    assert!(media::validate_solo_media(
        &json!({"messages":[{"role":"user","content":[exact,exact]}]})
    )
    .is_ok());
    assert!(media::validate_solo_media(
        &json!({"messages":[{"role":"user","content":[exact,exact,png]}]})
    )
    .is_err());
}

#[test]
fn trae_verified_lines_reject_an_empty_response_and_defer_fragmented_calls() {
    let mut decoder = TraeSseDecoder::new("fixture");
    decoder.enable_verified_lines();
    decoder
        .push_classified(Bytes::from_static(b"data:[DONE]\n"))
        .unwrap();
    assert!(decoder.finish_classified().is_err());

    let mut decoder = TraeSseDecoder::with_contract("fixture", weather_contract("required"));
    decoder.enable_verified_lines();
    for delta in [
        json!({"tool_calls":[{"index":0,"id":"verified","function_call":{"name":"Weather","arguments":"{\"city\":"}}]}),
        json!({"tool_calls":[{"index":0,"function_call":{"arguments":"\"Shanghai\"}"}}],"finish_reason":"tool_calls"}),
        json!({"usage":{"prompt_tokens":3,"completion_tokens":2}}),
    ] {
        assert!(decoder
            .push_classified(Bytes::from(format!("data:{delta}\n")))
            .unwrap()
            .is_empty());
    }
    assert!(decoder
        .push_classified(Bytes::from_static(b"data: [DONE]\n"))
        .unwrap()
        .is_empty());
    let last = decoder.finish_classified().unwrap();
    assert!(std::str::from_utf8(&last).unwrap().contains("verified"));
    let result = decoder.into_chat_completion().unwrap();
    assert_eq!(result["usage"]["total_tokens"], 5);
    assert_eq!(
        result["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"],
        "{\"city\":\"Shanghai\"}"
    );
}

#[test]
fn trae_raw_rejects_native_call_objects_and_arrays_even_with_simulation() {
    let call =
        json!({"id":"private","function_call":{"name":"Weather","arguments":"{\"city\":\"x\"}"}});
    for simulation in [false, true] {
        for calls in [call.clone(), json!([call])] {
            let mut decoder =
                TraeSseDecoder::with_raw("fixture", weather_contract("auto"), simulation);
            let event = solo_wire("output", json!({"tool_calls":calls}));
            assert!(decoder.push_classified(Bytes::from(event)).is_err());
        }
    }
}

#[test]
fn trae_rejects_failed_and_unknown_finishes_before_releasing_tools() {
    for reason in [
        "abort",
        "aborted",
        "cancelled",
        "network_error",
        "error",
        "content_filter",
        "future_reason",
    ] {
        let mut solo = TraeSseDecoder::with_contract("fixture", weather_contract("auto"));
        let args = json!({"city":"Beijing"}).to_string();
        let tool = solo_wire(
            "output",
            json!({"tool_calls":[{"index":0,"id":"c","function_call":{"name":"Weather","arguments":args}}]}),
        );
        let pending = solo.push_classified(Bytes::from(tool)).unwrap();
        assert!(!String::from_utf8_lossy(&pending).contains("Weather"));
        let end = solo_wire("done", json!({"finish_reason":reason}));
        assert!(solo.push_classified(Bytes::from(end)).is_err());
        assert!(!solo.is_terminal());
        assert!(solo.snapshot_completion().is_err());
        let mut lines = TraeSseDecoder::new("fixture");
        lines.enable_verified_lines();
        let wire =
            format!("data: {{\"response\":\"hi\",\"finish_reason\":\"{reason}\"}}\ndata: [DONE]\n");
        assert!(lines
            .push_classified(Bytes::from(wire))
            .and_then(|_| lines.finish_classified())
            .is_err());
        for simulation in [true, false] {
            let mut raw = TraeSseDecoder::with_raw("fixture", weather_contract("auto"), simulation);
            let wire = solo_wire("output", json!({"response":"hi","finish_reason":reason}))
                + &solo_wire("done", json!({}));
            assert!(raw.push_classified(Bytes::from(wire)).is_err());
            assert!(!raw.is_terminal());
        }
    }
}

#[test]
fn trae_explicit_stop_is_distinct_from_an_omitted_reason() {
    for (first, last) in [
        ("stop", "length"),
        ("length", "stop"),
        ("tool_calls", "stop"),
    ] {
        let mut decoder = TraeSseDecoder::new("fixture");
        let wire = solo_wire("output", json!({"response":"ok","finish_reason":first}))
            + &solo_wire("done", json!({"finish_reason":last}));
        assert!(decoder.push_classified(Bytes::from(wire)).is_err());
    }
    let error = TraeUpstreamError::from_status_body(401, br#"{"code":"0000401"}"#);
    assert!(!error.is_authentication_failure());
    assert!(!error.into_proxy_error().message.contains("0000401"));
}
