// Drive the public signed Share routes against the same bound loopback OAuth account.
async fn codex_wire_share(name: &str, endpoint: &str, app: AppKind) -> ServerState {
    codex_wire_share_configured(name, endpoint, app, |_| {}).await
}

async fn codex_wire_share_configured(
    name: &str,
    endpoint: &str,
    app: AppKind,
    configure: fn(&mut crate::domain::providers::model::Provider),
) -> ServerState {
    let state = signed_wire_test_state(name).await;
    let (state, execution) =
        codex_bridge_test_context_with_state(state, name, endpoint.to_owned()).await;
    let providers = ["wire-a", "wire-b"].map(|share| {
        let mut provider = execution.stored.provider.clone();
        provider.id = format!("{name}-{}-{share}", app.as_str());
        configure(&mut provider);
        provider
    });
    let dir = state.config_dir.clone();
    let ids = providers.each_ref().map(|p| p.id.clone());
    state
        .try_mutate_providers_immediate(move |store| {
            for p in providers {
                store.upsert(app, p);
            }
            store.promote_to_s2(&dir)
        })
        .await
        .unwrap()
        .unwrap();
    for (share, provider_id) in ["wire-a", "wire-b"].into_iter().zip(ids) {
        state
            .override_provider_runtime_endpoint_for_test(app, &provider_id, endpoint.to_owned())
            .await
            .unwrap();
        let input = serde_json::from_value(json!({
            "id":share, "app":app.as_str(), "providerId":provider_id, "providerType":"codex_oauth",
            "ownerEmail":"owner@example.test","userGrants":{"guest@example.test":{"email":"guest@example.test","role":"user","active":true}}, "enabled":true,"status":"active","autoStart":true,
            "tunnelSubdomain":share,"freeAccess":false,"previousResponseCacheEnabled":false,
            "bindings":[{"app":app.as_str(),"providerId":provider_id,"providerType":"codex_oauth"}]
        }))
        .unwrap();
        state
            .mutate_shares_immediate(move |shares| shares.upsert(input).unwrap())
            .await
            .unwrap();
    }
    state
}

async fn signed_wire_test_state(name: &str) -> ServerState {
    let state = forwarder_test_state(name);
    let mut config = state.config_snapshot().await;
    config.router.domain = Some("router.test".into());
    config.router.url = Some("http://127.0.0.1:9".into());
    config.router.identity = Some(crate::domain::settings::config::RouterIdentity {
        installation_id: "wire-fixture".into(),
        public_key: "fixture".into(),
        private_key: "fixture".into(),
        control_secret: Some("wire-control".into()),
    });
    state.replace_config(config).await.unwrap();
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();
    state
}

async fn codex_wire_post(
    state: &ServerState,
    share: &str,
    path: &str,
    body: Value,
    extra: &[(&'static str, &'static str)],
) -> Response {
    codex_wire_post_as(state, share, "owner@example.test", path, body, extra).await
}

async fn codex_wire_post_as(
    state: &ServerState,
    share: &str,
    email: &str,
    path: &str,
    body: Value,
    extra: &[(&'static str, &'static str)],
) -> Response {
    let body = serde_json::to_vec(&body).unwrap();
    let mut request = axum::http::Request::post(path);
    request.headers_mut().unwrap().extend(signed_share_post(
        "wire-control",
        "wire-fixture",
        share,
        share,
        email,
        path,
        &body,
    ));
    for &(key, value) in extra {
        request = request.header(key, value);
    }
    send_fixture_request(state, request.body(Body::from(body)).unwrap()).await
}

async fn grant_wire_search(state: &ServerState, app: AppKind, name: &str) {
    use crate::domain::sharing::capabilities::{
        OperationBinding, ShareCapabilityPolicy, ShareOperation,
    };
    record_share_router_capabilities(state, 14, &["shareGrantCapabilitiesV1"]).await;
    let plan = state
        .providers_snapshot()
        .await
        .runtime_plan(app, &format!("{name}-{}-wire-a", app.as_str()))
        .unwrap();
    state
        .mutate_shares_immediate(move |store| {
            let share = store.shares.iter_mut().find(|s| s.id == "wire-a").unwrap();
            let fingerprint = crate::domain::sharing::capability_intent::grant_binding_fingerprint(
                share, app, &plan,
            );
            let owner = share.user_grants.get_mut("owner@example.test").unwrap();
            owner.policy.allowed_operations = Some(vec![ShareOperation::WebSearch]);
            share.grant_capabilities = Some(BTreeMap::from([(
                owner.email.clone(),
                ShareCapabilityPolicy {
                    allowed_operations: vec![ShareOperation::WebSearch],
                    operation_bindings: BTreeMap::from([(
                        ShareOperation::WebSearch,
                        vec![OperationBinding {
                            app: app.as_str().into(),
                            fingerprint,
                        }],
                    )]),
                    ..Default::default()
                },
            )]));
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn hosted_search_signed_http_prices_original_receipts_before_protocol_translation() {
    let item = json!({"type":"web_search_call","id":"ws_one","status":"completed","action":{"type":"search","query":"sample"}});
    for (app, path, stream, chat_options) in [
        (AppKind::Claude, "/v1/messages", true, false),
        (AppKind::Codex, "/v1/chat/completions", false, false),
        (AppKind::Codex, "/v1/chat/completions", true, true),
        (AppKind::Codex, "/v1/responses", false, false),
    ] {
        let mut terminal = codex_r6_completed("resp_search");
        terminal["response"]["output"]
            .as_array_mut()
            .unwrap()
            .insert(0, item.clone());
        let events = [
            json!({"type":"response.created","response":{"id":"resp_search","model":"gpt-5.4","status":"in_progress"}}),
            json!({"type":"response.output_item.done","output_index":0,"item":item}),
            terminal,
        ];
        let upstream = spawn_test_overflow_upstream(vec![TestOverflowReply {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: events.iter().map(|e| format!("data: {e}\n\n")).collect(),
        }])
        .await;
        let state =
            codex_wire_share("billed-wire", &format!("http://{}", upstream.address), app).await;
        let provider = format!("billed-wire-{}-wire-a", app.as_str());
        let scope = install_hosted_search_fixture(
            &state,
            "wire-billed",
            app,
            &provider,
            "gpt-5.4",
            "http",
            None,
        )
        .await;
        let mut request =
            json!({"model":"gpt-5.4", "stream":stream, "tools":[{"type":"web_search"}]});
        if path == "/v1/responses" {
            request["input"] = json!("search");
            // Only the canonical executed variant has a verified price here.
            request["tools"][0]["type"] = json!("web_search_preview_2025_03_11");
        } else {
            request["messages"] = json!([{"role":"user","content":"search"}]);
            if app == AppKind::Claude {
                request["tools"] = json!([{"name":"web_search","type":"web_search_20250305"}]);
                request["max_tokens"] = json!(64);
            } else if chat_options {
                request.as_object_mut().unwrap().remove("tools");
                request["web_search_options"] = json!({"search_context_size":"low","user_location":{"type":"approximate","approximate":{"country":"US"}}});
                request["max_tool_calls"] = json!(1);
            }
        }
        let response =
            codex_wire_post_as(&state, "wire-billed", &scope.email, path, request, &[]).await;
        let status = response.status();
        let body = collect_response_body(response).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{path}: {}",
            String::from_utf8_lossy(&body)
        );
        let report = state
            .value_quota_breakdown(&scope.share_id, &scope.email)
            .await
            .unwrap();
        assert_eq!(
            report["rows"][0]["confirmedPicos"], "10000000000",
            "{path}: {report}"
        );
        assert_eq!(
            report["rows"][0]["absorbedPicos"], "3000000",
            "{path}: {report}"
        );
        let sent = upstream.requests.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].body["tools"][0]["type"], "web_search");
        assert_eq!(
            sent[0].body["max_tool_calls"],
            if chat_options { 1 } else { 2 }
        );
        if chat_options {
            assert_eq!(
                sent[0].body["tools"][0]["user_location"],
                json!({"type":"approximate","country":"US"})
            );
            assert_eq!(sent[0].body["tools"][0]["search_context_size"], "low");
        }
    }
}

#[tokio::test]
async fn hosted_file_search_only_charges_the_approved_index_on_the_signed_route() {
    let app = AppKind::Codex;
    let path = "/v1/responses";
    let mut terminal = codex_r6_completed("resp_files");
    terminal["response"]["output"].as_array_mut().unwrap().push(
        json!({"type":"file_search_call","id":"fs_one","status":"completed","queries":["sample"]}),
    );
    let upstream = spawn_test_overflow_upstream(vec![TestOverflowReply {
        status: StatusCode::OK,
        content_type: "text/event-stream",
        body: format!("data: {terminal}\n\n"),
    }])
    .await;
    let state = codex_wire_share("indexed", &format!("http://{}", upstream.address), app).await;
    let scope = install_hosted_search_fixture(
        &state,
        "wire-indexed",
        app,
        "indexed-codex-wire-a",
        "gpt-5.4",
        "http",
        Some("vs_owner"),
    )
    .await;
    let request = |store| json!({"model":"gpt-5.4","input":"search","tools":[{"type":"file_search","vector_store_ids":[store]}]});
    let rejected = codex_wire_post_as(
        &state,
        &scope.share_id,
        &scope.email,
        path,
        request("vs_unpriced"),
        &[],
    )
    .await;
    assert!(!rejected.status().is_success());
    assert!(upstream.requests.lock().unwrap().is_empty());
    let response = codex_wire_post_as(
        &state,
        &scope.share_id,
        &scope.email,
        path,
        request("vs_owner"),
        &[],
    )
    .await;
    let status = response.status();
    let body = collect_response_body(response).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let report = state
        .value_quota_breakdown(&scope.share_id, &scope.email)
        .await
        .unwrap();
    assert_eq!(
        report["rows"][0]["confirmedPicos"], "10000000000",
        "{report}"
    );
    assert_eq!(report["rows"][0]["absorbedPicos"], "3000000", "{report}");
    let sent = upstream.requests.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(
        sent[0].body["tools"][0]["vector_store_ids"],
        json!(["vs_owner"])
    );
}

#[tokio::test]
async fn codex_wire_search_preserves_limits_and_local_functions() {
    let item = json!({"type":"web_search_call","id":"ws_one","status":"completed","action":{"type":"search","query":"sample","sources":[{"type":"url","url":"https://example.test/p","title":"source"}]}});
    let events = [
        json!({"type":"response.created","response":{"id":"resp_search","model":"gpt-6.2-sol","status":"in_progress"}}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.completed","response":{"id":"resp_search","status":"completed","output":[item],"usage":{"input_tokens":3,"output_tokens":2}}}),
    ];
    let reply = TestOverflowReply {
        status: StatusCode::OK,
        content_type: "text/event-stream",
        body: events
            .iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect(),
    };
    let upstream = spawn_test_overflow_upstream(vec![reply.clone(), reply]).await;
    let state = codex_wire_share(
        "search-wire",
        &format!("http://{}", upstream.address),
        AppKind::Claude,
    )
    .await;
    let request = json!({"model":"gpt-6.2-sol","max_tokens":64,"messages":[{"role":"user","content":"search"}],
        "tools":[{"name":"web_search_local","input_schema":{"type":"object","properties":{}}},
                 {"type":"web_search_20250305","name":"research","allowed_domains":["example.test"],"user_location":{"type":"approximate","country":"US"}}],
        "tool_choice":{"type":"tool","name":"research"}});
    for (field, value) in [
        ("max_uses", json!(1)),
        ("blocked_domains", json!(["example.test"])),
    ] {
        let mut restricted = request.clone();
        restricted["tools"][1][field] = value;
        let response = codex_wire_post(&state, "wire-a", "/v1/messages", restricted, &[]).await;
        let status = response.status();
        let bytes = collect_response_body(response).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        assert!(String::from_utf8_lossy(&bytes).contains(field));
    }
    let denied = codex_wire_post(&state, "wire-b", "/v1/messages", request.clone(), &[]).await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    grant_wire_search(&state, AppKind::Claude, "search-wire").await;
    for stream in [false, true] {
        let mut req = request.clone();
        req["stream"] = json!(stream);
        let response = codex_wire_post(&state, "wire-a", "/v1/messages", req, &[]).await;
        let status = response.status();
        let bytes = collect_response_body(response).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        let blocks: Vec<Value> = if stream {
            r8_sse_payloads(&bytes)
                .into_iter()
                .filter_map(|event| event.get("content_block").cloned())
                .collect()
        } else {
            serde_json::from_slice::<Value>(&bytes).unwrap()["content"]
                .as_array()
                .unwrap()
                .clone()
        };
        assert!(
            blocks
                .iter()
                .any(|b| b["type"] == "server_tool_use" && b["name"] == "research"),
            "{blocks:?}"
        );
        assert!(
            blocks.iter().any(|b| b["type"] == "web_search_tool_result"
                && b["content"][0]["url"] == "https://example.test/p"),
            "{blocks:?}"
        );
    }
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let wire = &requests[0].body;
    assert!(wire["include"]
        .as_array()
        .unwrap()
        .contains(&json!("web_search_call.action.sources")));
    assert_eq!(wire["tools"][0]["type"], "function");
    assert_eq!(wire["tools"][0]["name"], "web_search_local");
    assert_eq!(
        wire["tools"][1]["filters"]["allowed_domains"],
        json!(["example.test"])
    );
    assert_eq!(wire["tools"][1]["user_location"]["country"], "US");
    assert_eq!(wire["tool_choice"], json!({"type":"web_search"}));
    upstream.server.abort();
}

#[tokio::test]
async fn codex_wire_structured_output_preserves_business_keys() {
    let schema = json!({"type":"object","properties":{"minLength":{"type":"string","maxLength":32}},
        "required":["minLength"],"$defs":{"maxLength":{"type":"string"}},
        "examples":[{"minLength":"business data"}],"additionalProperties":false});
    for (app, route) in [
        (AppKind::Claude, "/v1/messages"),
        (AppKind::Codex, "/v1/chat/completions"),
        (AppKind::Codex, "/v1/responses"),
    ] {
        let upstream = spawn_test_overflow_upstream(vec![summary_success_reply()]).await;
        let state = codex_wire_share(
            &format!("schema-wire-{}", route.split('/').next_back().unwrap()),
            &format!("http://{}", upstream.address),
            app,
        )
        .await;
        let format = json!({"type":"json_schema","schema":schema,"name":"answer","strict":false,"description":"response"});
        let mut body = json!({"model":"gpt-6.2-sol","max_tokens":64,"messages":[{"role":"user","content":"answer"}]});
        match route {
            "/v1/messages" => body["output_config"] = json!({"format":format}),
            "/v1/chat/completions" => {
                let mut descriptor = format.clone();
                descriptor.as_object_mut().unwrap().remove("type");
                body["response_format"] = json!({"type":"json_schema","json_schema":descriptor});
            }
            _ => body = json!({"model":"gpt-6.2-sol","input":"answer","text":{"format":format}}),
        }
        let response = codex_wire_post(&state, "wire-a", route, body, &[]).await;
        let status = response.status();
        let bytes = collect_response_body(response).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        let requests = upstream.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        let mut expected = format;
        expected["schema"]["properties"]["minLength"]
            .as_object_mut()
            .unwrap()
            .remove("maxLength");
        assert_eq!(
            requests[0].body.pointer("/text/format"),
            Some(&expected),
            "{route}"
        );
        upstream.server.abort();
    }
}

#[tokio::test]
async fn codex_wire_policy_feedback_is_scoped_to_one_signed_request() {
    let upstream = spawn_test_overflow_upstream(vec![
        TestOverflowReply {
            status: StatusCode::FORBIDDEN,
            content_type: "application/json",
            body: json!({"error":{"type":"invalid_request_error","code":"cyber_policy"}}).to_string(),
        },
        TestOverflowReply {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: "data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"content_policy_violation\"},\"usage\":{\"total_tokens\":12}}}\n\n".into(),
        },
        summary_success_reply(),
    ]).await;
    let state = codex_wire_share(
        "wire-policy",
        &format!("http://{}", upstream.address),
        AppKind::Codex,
    )
    .await;
    for (share, expected, reason) in [
        ("wire-a", StatusCode::FORBIDDEN, Some("cyber_policy")),
        (
            "wire-a",
            StatusCode::BAD_REQUEST,
            Some("content_policy_violation"),
        ),
        ("wire-b", StatusCode::OK, None),
    ] {
        let response = codex_wire_post(
            &state,
            share,
            "/v1/responses",
            json!({"model":"gpt-6.2-sol","input":"hello","stream":false}),
            &[],
        )
        .await;
        assert_eq!(response.status(), expected);
        assert_eq!(
            response
                .headers()
                .get("x-tokenswitch-internal-policy")
                .and_then(|v| v.to_str().ok()),
            reason
        );
        assert!(!response.headers().contains_key("retry-after"));
        let _ = collect_response_body(response).await;
    }
    assert_eq!(upstream.requests.lock().unwrap().len(), 3);
    upstream.server.abort();
}

#[tokio::test]
async fn codex_wire_subscription_limit_cools_both_shares_after_one_generation() {
    let upstream = spawn_test_overflow_upstream(vec![TestOverflowReply {status:StatusCode::BAD_REQUEST,content_type:"application/json",
        body:json!({"error":{"type":"invalid_request_error","code":"subscription_sharing_usage_limit_exceeded","message":"subscription window","resets_in_seconds":300,"retry_after":2,"retry_after_ms":2000}}).to_string()}]).await;
    let state = codex_wire_share(
        "sharing-limit",
        &format!("http://{}", upstream.address),
        AppKind::Codex,
    )
    .await;
    for share in ["wire-a", "wire-b"] {
        let response = codex_wire_post(
            &state,
            share,
            "/v1/responses",
            json!({"model":"gpt-6.2-sol","input":"hello"}),
            &[],
        )
        .await;
        let status = response.status();
        let retry = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        let bytes = collect_response_body(response).await;
        assert_eq!(
            status,
            StatusCode::TOO_MANY_REQUESTS,
            "{share}: {}",
            String::from_utf8_lossy(&bytes)
        );
        assert!(
            retry.is_some_and(|n| (298..=300).contains(&n)),
            "{share}: {retry:?}"
        );
        if share == "wire-a" {
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["error"]["code"], codex::SHARING_LIMIT);
            assert_eq!(body["error"]["type"], "rate_limit_error");
            assert_eq!(body["error"]["retry_after"].as_u64(), retry);
            assert_eq!(
                body["error"]["retry_after_ms"].as_u64(),
                retry.map(|seconds| seconds * 1000)
            );
        }
    }
    assert_eq!(upstream.requests.lock().unwrap().len(), 1);
    upstream.server.abort();
}

#[tokio::test]
async fn codex_wire_pairs_oauth_cache_hints_without_changing_the_caller_key() {
    for (app, path) in [
        (AppKind::Codex, "/v1/responses"),
        (AppKind::Codex, "/v1/chat/completions"),
        (AppKind::Claude, "/v1/messages"),
    ] {
        let upstream = spawn_test_overflow_upstream(vec![summary_success_reply(); 2]).await;
        let name = format!("hints-wire-{}", path.rsplit('/').next().unwrap());
        let state = codex_wire_share(&name, &format!("http://{}", upstream.address), app).await;
        let native = path == "/v1/responses";
        for explicit in [false, true] {
            let mut body = json!({"model":"gpt-6.2-sol","prompt_cache_key":"caller:key"});
            let mut msg = json!({"role":"user","content":"prompt_cache_breakpoint in user text"});
            if explicit {
                body["prompt_cache_options"] = json!({"mode":"explicit"});
                body["prompt_cache_breakpoint"] = json!({"mode":"explicit"});
                msg["prompt_cache_breakpoint"] = json!(true);
            }
            if app == AppKind::Claude {
                body["max_tokens"] = json!(1024);
            }
            body[if native { "input" } else { "messages" }] = json!([msg]);
            let res = codex_wire_post(&state, "wire-a", path, body, &[]).await;
            let status = res.status();
            let bytes = collect_response_body(res).await;
            assert_eq!(
                status,
                StatusCode::OK,
                "{path}: {}",
                String::from_utf8_lossy(&bytes)
            );
        }
        let requests = upstream.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        for (index, request) in requests.iter().enumerate() {
            let wire = &request.body;
            assert_eq!(wire["prompt_cache_key"], "caller:key", "{path}");
            for key in ["prompt_cache_options", "prompt_cache_breakpoint"] {
                assert_eq!(
                    wire.get(key).is_some(),
                    native && index == 1,
                    "{path} {key}"
                );
            }
            assert!(wire["input"]
                .to_string()
                .contains("prompt_cache_breakpoint in user text"));
            assert!(wire["input"][0].get("prompt_cache_breakpoint").is_none());
        }
        upstream.server.abort();
    }
}

#[test]
fn codex_compact_preserves_caller_keys_and_business_fields_across_replay() {
    for explicit in [false, true] {
        let mut raw = json!({"model":"gpt-5.5","prompt_cache_key":"caller:key",
            "input":[{"type":"message","role":"user","content":[{"type":"input_text","text":"keep","prompt_cache_breakpoint":true}]},
                {"type":"function_call","name":"f","call_id":"call-1","arguments":"{\"prompt_cache_breakpoint\":7}"}]});
        if explicit {
            raw["prompt_cache_options"] = json!({"mode":"explicit"});
            raw["prompt_cache_breakpoint"] = json!(true);
        }
        let once = normalize_codex_oauth_compact_body_bytes(&Bytes::from(raw.to_string())).unwrap();
        let twice = normalize_codex_oauth_compact_body_bytes(&once).unwrap();
        let wire: Value = serde_json::from_slice(&once).unwrap();
        assert_eq!(wire, serde_json::from_slice::<Value>(&twice).unwrap());
        assert_eq!(wire["prompt_cache_key"], "caller:key");
        assert_eq!(wire["prompt_cache_options"], raw["prompt_cache_options"]);
        assert_eq!(
            wire["prompt_cache_breakpoint"],
            raw["prompt_cache_breakpoint"]
        );
        assert!(wire["input"][0]["content"][0]
            .get("prompt_cache_breakpoint")
            .is_none());
        assert_eq!(wire["input"][1]["arguments"], raw["input"][1]["arguments"]);
    }
}

#[tokio::test]
async fn codex_wire_scopes_sessions_and_preserves_explicit_keys() {
    let upstream = spawn_test_overflow_upstream(vec![summary_success_reply(); 6]).await;
    let state = codex_wire_share(
        "sessions-wire",
        &format!("http://{}", upstream.address),
        AppKind::Codex,
    )
    .await;
    for (share, email, session, trace, explicit) in [
        (
            "wire-a",
            "owner@example.test",
            Some("thread:one"),
            "trace-1",
            false,
        ),
        (
            "wire-a",
            "owner@example.test",
            Some("thread:one"),
            "trace-2",
            false,
        ),
        (
            "wire-b",
            "owner@example.test",
            Some("thread:one"),
            "trace-1",
            false,
        ),
        (
            "wire-a",
            "guest@example.test",
            Some("thread:one"),
            "trace-1",
            false,
        ),
        (
            "wire-a",
            "owner@example.test",
            Some("thread:two"),
            "trace-1",
            true,
        ),
        ("wire-a", "owner@example.test", None, "", false),
    ] {
        let mut body = json!({"model":"gpt-6.2-sol","input":"hello"});
        if explicit {
            body["prompt_cache_key"] = json!("caller:key");
        }
        let mut headers = vec![];
        if let Some(seed) = session {
            headers.push(("session-id", seed));
        }
        if !trace.is_empty() {
            headers.push(("x-client-request-id", trace));
        }
        let response =
            codex_wire_post_as(&state, share, email, "/v1/responses", body, &headers).await;
        let status = response.status();
        let bytes = collect_response_body(response).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
    }
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 6);
    let key = |index: usize| requests[index].body["prompt_cache_key"].as_str().unwrap();
    assert_eq!(key(0).len(), 64);
    assert_eq!(key(0), key(1));
    assert_ne!(key(0), key(2));
    assert_ne!(key(0), key(3));
    assert_eq!(key(4), "caller:key");
    assert!(requests[5].body.get("prompt_cache_key").is_none());
    upstream.server.abort();
}

#[test]
fn codex_wire_call_pairing_rejects_ambiguous_and_orphaned_results() {
    let a = json!({"type":"function","function":{"name":"fn","arguments":"{}"}});
    let b = json!({"id":"call_0","type":"custom","custom":{"name":"run","input":"a\nb"}});
    let result = json!({"role":"tool","content":"a"});
    let assistant = |calls: Value| json!({"role":"assistant","tool_calls":calls});
    let convert = |messages: Value| {
        super::super::transforms::openai_chat_to_codex_oauth_responses(
            &json!({"model":"gpt-6.2-sol","messages":messages}),
        )
    };
    let out=convert(json!([assistant(json!([a])),result,assistant(json!([b])),{"role":"user","content":"later"},{"role":"tool","tool_call_id":"call_0","content":"done"}])).unwrap();
    assert_eq!(out["input"][0]["call_id"], "call_1");
    assert_eq!(out["input"][1]["call_id"], "call_1");
    assert_eq!(out["input"][4]["type"], "custom_tool_call_output");
    for invalid in [
        json!([assistant(json!([a, b])), result]),
        json!([assistant(json!([a])),{"role":"user","content":"later"},result]),
        json!([assistant(json!([b])),result,{"role":"tool","tool_call_id":"call_0","content":"duplicate"}]),
        json!([assistant(json!([b])),{"role":"user","content":"later"},assistant(json!([b]))]),
        json!([{"role":"tool","tool_call_id":"unknown","content":"unpaired"}]),
    ] {
        assert!(convert(invalid.clone()).is_err(), "{invalid}");
    }
    let legacy=convert(json!([{"role":"assistant","function_call":{"name":"legacy","arguments":"{}"}},{"role":"function","name":"legacy","content":"done"}])).unwrap();
    assert_eq!(legacy["input"][0]["call_id"], legacy["input"][1]["call_id"]);
}

#[tokio::test]
async fn codex_wire_chat_custom_round_trips_both_transports_and_next_turn() {
    let name = format!("team.{}", "工具".repeat(24));
    let raw = "line one\n工具";
    let grammar = json!({"type":"grammar","grammar":{"syntax":"lark","definition":"start: /.+/" }});
    let declarations = json!([{"type":"custom","custom":{"name":name,"format":grammar,"description":"script"}},{"type":"function","function":{"name":name,"parameters":{"type":"object","properties":{}}}},{"type":"function","function":{"name":"legal"}}]);
    let mut request = json!({"model":"gpt-6.2-sol","messages":[{"role":"user","content":"do it"}],"tools":declarations,"tool_choice":{"type":"custom","custom":{"name":name}}});
    let normalized =
        super::super::transforms::openai_chat_to_codex_oauth_responses(&request).unwrap();
    let alias = normalized["tools"][0]["name"].as_str().unwrap();
    let function_alias = normalized["tools"][1]["name"].as_str().unwrap();
    assert_ne!(alias, function_alias);
    for wire in [alias, function_alias] {
        assert!(
            wire.len() <= 64
                && wire
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        );
    }
    let item = json!({"type":"custom_tool_call","id":"ctc_test","call_id":"call_test","name":alias,"input":raw,"status":"completed"});
    let fn_item = json!({"type":"function_call","id":"fc_test","call_id":"call_func","name":function_alias,"arguments":"{}","status":"completed"});
    let mut added = item.clone();
    added["input"] = json!("");
    added["status"] = json!("in_progress");
    let events = [
        json!({"type":"response.created","response":{"id":"resp_tools","model":"gpt-6.2-sol","status":"in_progress"}}),
        json!({"type":"response.output_item.added","output_index":0,"item":added}),
        json!({"type":"response.custom_tool_call_input.delta","output_index":0,"item_id":"ctc_test","delta":"line one\n"}),
        json!({"type":"response.custom_tool_call_input.done","output_index":0,"item_id":"ctc_test","input":raw}),
        json!({"type":"response.output_item.done","output_index":0,"item":item}),
        json!({"type":"response.output_item.done","output_index":1,"item":fn_item}),
        json!({"type":"response.completed","response":{"id":"resp_tools","model":"gpt-6.2-sol","object":"response","status":"completed","output":[item,fn_item],"usage":{"input_tokens":7,"output_tokens":4,"total_tokens":11}}}),
    ];
    let reply = TestOverflowReply {
        status: StatusCode::OK,
        content_type: "text/event-stream",
        body: events.iter().map(|v| format!("data: {v}\n\n")).collect(),
    };
    let upstream =
        spawn_test_overflow_upstream(vec![reply.clone(), reply, summary_success_reply()]).await;
    let state = codex_wire_share(
        "tools-wire",
        &format!("http://{}", upstream.address),
        AppKind::Codex,
    )
    .await;
    let mut orphan = request.clone();
    orphan["messages"] = json!([{"role":"tool","tool_call_id":"never-declared","content":"oops"}]);
    let refused = codex_wire_post(&state, "wire-a", "/v1/chat/completions", orphan, &[]).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert!(upstream.requests.lock().unwrap().is_empty());
    let mut history = None;
    for stream in [false, true] {
        request["stream"] = json!(stream);
        request["stream_options"] = json!({"include_usage":true});
        let response = codex_wire_post(
            &state,
            "wire-a",
            "/v1/chat/completions",
            request.clone(),
            &[],
        )
        .await;
        let status = response.status();
        let bytes = collect_response_body(response).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        if stream {
            let frames = r8_sse_payloads(&bytes);
            let calls = frames
                .iter()
                .filter_map(|v| v.pointer("/choices/0/delta/tool_calls/0"))
                .collect::<Vec<_>>();
            let custom = calls
                .iter()
                .filter_map(|v| v.pointer("/custom/input").and_then(Value::as_str))
                .collect::<Vec<_>>();
            assert_eq!(custom.concat(), raw, "{frames:?}");
            assert!(custom.contains(&"line one\n"), "{frames:?}");
            assert_eq!(
                calls
                    .iter()
                    .filter(|v| v["type"] == "custom" && v["custom"]["name"] == name)
                    .count(),
                1
            );
            assert_eq!(
                calls
                    .iter()
                    .filter(|v| v["type"] == "function" && v["function"]["name"] == name)
                    .count(),
                1
            );
            assert_eq!(
                frames
                    .iter()
                    .filter(|v| v.pointer("/choices/0/finish_reason") == Some(&json!("tool_calls")))
                    .count(),
                1
            );
            assert_eq!(frames.iter().filter(|v| v["usage"].is_object()).count(), 1);
        } else {
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let msg = &body["choices"][0]["message"];
            assert_eq!(
                msg["tool_calls"][0],
                json!({"id":"call_test","type":"custom","custom":{"name":name,"input":raw}})
            );
            assert_eq!(msg["tool_calls"][1]["function"]["name"], name);
            history = Some(msg.clone());
        }
    }
    request["stream"] = json!(false);
    request["messages"] = json!([{"role":"user","content":"do it"},history.unwrap(),{"role":"tool","tool_call_id":"call_func","content":"fn ok"},{"role":"user","content":"later"},{"role":"tool","tool_call_id":"call_test","content":"custom ok"}]);
    let response = codex_wire_post(&state, "wire-a", "/v1/chat/completions", request, &[]).await;
    let status = response.status();
    let bytes = collect_response_body(response).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let wire = &requests[2].body;
    assert_eq!(wire["tools"][0]["format"], grammar);
    assert_eq!(wire["tools"][2]["name"], "legal");
    assert_eq!(wire["tool_choice"], json!({"type":"custom","name":alias}));
    let items = wire["input"].as_array().unwrap();
    assert!(items
        .iter()
        .any(|v| v["type"] == "custom_tool_call" && v["name"] == alias && v["input"] == raw));
    assert!(items.iter().any(|v| v["type"] == "custom_tool_call_output"
        && v["call_id"] == "call_test"
        && v["output"] == "custom ok"));
    assert!(items
        .iter()
        .any(|v| v["type"] == "function_call_output" && v["call_id"] == "call_func"));
    upstream.server.abort();
}

#[tokio::test]
async fn codex_wire_ws_and_fallback_share_scope_but_apply_their_own_schema_rules() {
    let (state, execution) =
        codex_bridge_test_context("wire-ws-schema", "http://127.0.0.1:9".into()).await;
    let mut ctx = UsageLogContext {
        share_id: Some("same".into()),
        user_email: Some("Owner@Example.Test".into()),
        ..Default::default()
    };
    let seed = Some("thread:one");
    let derived = codex_scoped_cache_key(&execution, &ctx, seed).unwrap();
    ctx.user_email = Some(" owner@example.test ".into());
    assert_eq!(
        codex_scoped_cache_key(&execution, &ctx, seed).as_ref(),
        Some(&derived)
    );
    ctx.share_id = Some("other".into());
    assert_ne!(
        codex_scoped_cache_key(&execution, &ctx, seed).as_ref(),
        Some(&derived)
    );
    ctx.share_id = None;
    assert!(codex_scoped_cache_key(&execution, &ctx, seed).is_none());
    let template = json!({"model":"gpt-6-astra","input":"text","client_metadata":{CODEX_RESPONSES_LITE_WS_METADATA:"true"},
        "tools":[{"type":"web_search","external_web_access":false}],"text":{"format":{"type":"json_schema","name":"shape","schema":{
        "type":"object","properties":{"maxLength":{"type":"string","minLength":1}},"default":{"maxLength":"value"}}}}});
    for explicit in [None, Some("explicit:body")] {
        let mut body = template.clone();
        if let Some(key) = explicit {
            body["prompt_cache_key"] = json!(key);
            body["prompt_cache_options"] = json!({"mode":"explicit"});
            body["prompt_cache_breakpoint"] = json!(true);
            body["text"]["format"]["schema"]["properties"]["prompt_cache_breakpoint"] =
                json!({"type":"string"});
        }
        let intent = super::super::codex_request_policy::extract_intent(&body);
        let (frame, _) = prepare_codex_responses_websocket_request(
            Some(&derived),
            TungsteniteMessage::Text(json!({"type":"response.create","response":body}).to_string()),
            &execution.runtime_stored_view(),
            false,
            None,
            &intent,
            None,
        )
        .await
        .unwrap();
        let ws = responses_websocket_http_body(&frame).unwrap();
        let target = prepare_codex_http_fallback_target(
            &state,
            &execution,
            &ws,
            Some(&derived),
            None,
            &intent,
        )
        .await
        .unwrap();
        let http: Value = serde_json::from_slice(&target.body).unwrap();
        for wire in [&ws, &http] {
            assert_eq!(wire["prompt_cache_key"], explicit.unwrap_or(&derived));
            assert_eq!(
                wire.get("prompt_cache_options").is_some(),
                explicit.is_some()
            );
            assert_eq!(
                wire.get("prompt_cache_breakpoint").is_some(),
                explicit.is_some()
            );
            assert_eq!(
                wire.pointer("/text/format/schema/properties/prompt_cache_breakpoint")
                    .is_some(),
                explicit.is_some()
            );
            assert_eq!(
                wire.pointer("/text/format/schema/default/maxLength"),
                Some(&json!("value"))
            );
            assert_eq!(
                wire.pointer("/text/format/schema/properties/maxLength/type"),
                Some(&json!("string"))
            );
            assert_eq!(
                wire.pointer("/tools/0/external_web_access"),
                Some(&json!(false))
            );
        }
        assert_eq!(
            ws.pointer("/text/format/schema/properties/maxLength/minLength"),
            Some(&json!(1))
        );
        assert!(http
            .pointer("/text/format/schema/properties/maxLength/minLength")
            .is_none());
    }
}

#[test]
fn codex_wire_api_key_chat_schema_keeps_the_openai_constraints() {
    let adapter = adapters::adapter_for(AppKind::Codex, ProviderType::Codex);
    let schema = json!({"type":"string","minLength":1});
    let source = json!({"model":"client-model","messages":[{"role":"user","content":"hi"}],"response_format":{"type":"json_schema","json_schema":{"name":"result","strict":false,"schema":schema}},"text":{"verbosity":"low"}});
    for format in ["openai_responses", "openai_chat"] {
        let stored = stored_provider(
            AppKind::Codex,
            ProviderType::Codex,
            json!({"apiFormat":format}),
            None,
        );
        let request = adapter
            .transform_request_for_route(
                Bytes::from(source.to_string()),
                &stored,
                ProxyRoute::CodexChatCompletions,
                None,
            )
            .unwrap();
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        if format == "openai_chat" {
            assert_eq!(body["response_format"], source["response_format"]);
        } else {
            assert_eq!(
                body["text"],
                json!({"verbosity":"low","format":{"type":"json_schema","name":"result","strict":false,"schema":schema}})
            );
        }
    }
}

#[test]
fn codex_wire_session_and_limit_parsers_ignore_lookalikes() {
    let mut headers = HeaderMap::new();
    headers.insert("session-id", HeaderValue::from_static("bad seed"));
    headers.insert("x-session-id", HeaderValue::from_static("session-ok"));
    headers.insert(
        "x-client-request-id",
        HeaderValue::from_static("trace-only"),
    );
    assert_eq!(
        codex_oauth_session_id_from_request(&headers, b"{}").as_deref(),
        Some("session-ok")
    );
    headers.insert("session-id", HeaderValue::from_static("opaque:child"));
    assert_eq!(
        codex_oauth_session_id_from_request(&headers, b"{}").as_deref(),
        Some("opaque:child")
    );
    let mut upstream_headers = vec![("x-client-request-id", "trace-only".into())];
    append_codex_oauth_session_headers(&mut upstream_headers, Some("scoped-key"));
    let traces: Vec<_> = upstream_headers
        .iter()
        .filter(|(name, _)| *name == "x-client-request-id")
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(traces, ["trace-only"]);
    let lookalike = json!({"error":{"code":"invalid_argument","type":"invalid_request_error","message":codex::SHARING_LIMIT,"details":{"code":codex::SHARING_LIMIT}}});
    assert_eq!(
        codex::effective_http_status(StatusCode::BAD_REQUEST, lookalike.to_string().as_bytes()),
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn codex_wire_images_stream_shares_the_account_window() {
    let event = json!({"type":"response.failed","response":{"status":"failed","error":{"type":"invalid_request_error","code":codex::SHARING_LIMIT,"message":"quota exhausted","resets_in_seconds":91}}});
    let upstream = spawn_test_overflow_upstream(vec![TestOverflowReply {
        status: StatusCode::OK,
        content_type: "text/event-stream",
        body: format!("data: {event}\n\n"),
    }])
    .await;
    let state = codex_hosted_image_share(
        "wire-image-limit",
        format!("http://{}", upstream.address),
        HostedImageAccess::Explicit,
    )
    .await;
    let request = json!({"model":"gpt-image-2","prompt":"draw a tree","stream":true});
    let response =
        codex_hosted_image_request(&state, "/v1/images/generations", request.clone(), false).await;
    let status = response.status();
    let bytes = collect_response_body(response).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let frames = r8_sse_payloads(&bytes);
    assert!(
        frames
            .iter()
            .any(|v| v["error"]["code"] == codex::SHARING_LIMIT && v["error"]["retry_after"] == 91),
        "{frames:?}"
    );
    let response =
        codex_hosted_image_request(&state, "/v1/images/generations", request, false).await;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(upstream.requests.lock().unwrap().len(), 1);
    upstream.server.abort();
}

#[test]
fn codex_wire_chat_allowed_tools_maps_every_typed_selector() {
    let source = json!({"messages":[],"tools":[{"type":"function","function":{"name":"team.run"}},{"type":"custom","name":"team.run","format":{"type":"text"}}],"tool_choice":{"type":"allowed_tools","allowed_tools":{"mode":"required","tools":[{"type":"custom","custom":{"name":"team.run"}},{"type":"function","function":{"name":"team.run"}}]}}});
    let output = super::super::transforms::openai_chat_to_codex_oauth_responses(&source).unwrap();
    assert_eq!(
        output["tool_choice"],
        json!({"type":"allowed_tools","mode":"required","tools":[{"type":"custom","name":output["tools"][1]["name"]},{"type":"function","name":output["tools"][0]["name"]}]})
    );
}

#[tokio::test]
async fn codex_wire_estimates_and_strict_rejections_never_start_a_generation() {
    for app in [AppKind::Claude, AppKind::Codex] {
        let upstream = spawn_test_overflow_upstream(vec![]).await;
        let state =
            codex_wire_share("count-wire", &format!("http://{}", upstream.address), app).await;
        let (path, body) = if app == AppKind::Claude {
            (
                "/v1/messages/count_tokens",
                json!({"model":"gpt-5.4","messages":[{"role":"user","content":"中文测试"}]}),
            )
        } else {
            (
                "/v1/responses/input_tokens",
                json!({"model":"gpt-5.4","input":"中文测试"}),
            )
        };
        let result = codex_wire_post(&state, "wire-a", path, body, &[]).await;
        let status = result.status();
        let estimated = result.headers().get("x-tokenswitch-token-count").cloned();
        let value: Value = serde_json::from_slice(&collect_response_body(result).await).unwrap();
        assert_eq!(status, StatusCode::OK, "{value}");
        assert_eq!(estimated.unwrap(), "estimated");
        assert_eq!(value["estimation_method"], "openai_o200k_base_local");
        assert!(value["input_tokens"].as_u64().unwrap() > 3);
        if app == AppKind::Codex {
            let result = codex_wire_post(
                &state,
                "wire-a",
                "/v1/responses",
                json!({"model":"gpt-5.4","input":"x","store":true,"temperature":0.1}),
                &[("x-codex-strict-compatibility", "true")],
            )
            .await;
            assert_eq!(result.status(), StatusCode::BAD_REQUEST);
            let value: Value =
                serde_json::from_slice(&collect_response_body(result).await).unwrap();
            assert_eq!(value["error"]["code"], "unsupported_feature");
            assert_eq!(
                value["error"]["details"]["fields"],
                json!(["temperature", "store"])
            );
            let result = codex_wire_post(
                &state,
                "wire-a",
                "/v1/responses",
                json!({"model":"gpt-5.4","input":"continue","previous_response_id":"missing"}),
                &[],
            )
            .await;
            assert_eq!(result.status(), StatusCode::CONFLICT);
            let value: Value =
                serde_json::from_slice(&collect_response_body(result).await).unwrap();
            assert_eq!(value["error"]["code"], "previous_response_not_found");
            assert_eq!(value["error"]["param"], "previous_response_id");
        }
        assert!(upstream.requests.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn codex_native_effort_preflight_needs_a_live_authorized_binding() {
    let state = codex_wire_share("effort-early", "http://127.0.0.1:9", AppKind::Codex).await;
    let mut ctx = UsageLogContext {
        share_id: Some("wire-a".into()),
        user_email: Some("owner@example.test".into()),
        ..Default::default()
    };
    let headers = HeaderMap::new();
    let body = br#"{"model":"test-early","input":"ping","reasoning":{"effort":"none"}}"#;
    preflight_codex_effort(&state, &headers, body, &ctx)
        .await
        .unwrap();
    let (execution, _) = select_share_execution(
        &state.providers_snapshot().await,
        &state.shares.read().await.clone(),
        &state.accounts_snapshot().await,
        AppKind::Codex,
        "wire-a",
    )
    .unwrap();
    crate::proxy::codex_models::update_manifest_models(&execution.runtime_stored_view(),
        br#"{"models":[{"slug":"test-early","supported_reasoning_levels":[{"effort":"low"}],"supports_reasoning_effort_updates":true}]}"#);
    let err = preflight_codex_effort(&state, &headers, body, &ctx)
        .await
        .unwrap_err();
    assert_eq!(err.status, StatusCode::BAD_REQUEST);
    assert!(err.message.contains("none"));
    assert!(state.usage_snapshot().await.logs.is_empty());
    preflight_codex_effort(
        &state,
        &headers,
        br#"{"model":"test-early","previous_response_id":"resp_1","reasoning":{"effort":"none"}}"#,
        &ctx,
    )
    .await
    .unwrap();
    ctx.user_email = Some("ungranted@example.test".into());
    preflight_codex_effort(&state, &headers, body, &ctx)
        .await
        .unwrap();
}

#[tokio::test]
async fn codex_native_websocket_bridge_obeys_disabled_provider_setting() {
    let state =
        codex_wire_share_configured("ws-disabled", "http://127.0.0.1:9", AppKind::Codex, |p| {
            p.meta.get_or_insert_default().codex_websocket_enabled = Some(false);
        })
        .await;
    let response = codex_wire_post(
        &state,
        "wire-a",
        "/v1/responses",
        json!({"model":"gpt-6.2-sol","input":"hi","stream":true}),
        &[("x-tokenswitch-responses-websocket", "1")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::UPGRADE_REQUIRED);
}

#[tokio::test]
async fn codex_native_created_precedes_content_and_settles_once() {
    codex_native_delayed_stream(false).await;
}

#[tokio::test]
async fn codex_native_created_then_overload_is_not_replayed() {
    codex_native_delayed_stream(true).await;
}

async fn codex_native_delayed_stream(fail: bool) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let release = Arc::new(tokio::sync::Notify::new());
    let upstream_release = release.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let app = axum::Router::new().route("/v1/responses", axum::routing::post(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        let gate = upstream_release.clone();
        async move {
            let stream = async_stream::stream! {
                yield Ok::<_,std::io::Error>(Bytes::from_static(b"data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_wire\",\"status\":\"in_progress\",\"model\":\"gpt-6.2-sol\"}}\n\n"));
                gate.notified().await;
                if fail {
                    yield Ok(Bytes::from_static(b"data: {\"type\":\"response.failed\",\"response\":{\"id\":\"resp_wire\",\"status\":\"failed\",\"error\":{\"code\":\"server_is_overloaded\",\"message\":\"busy\"}}}\n\n"));
                    return;
                }
                yield Ok(Bytes::from_static(b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_wire\",\"status\":\"completed\",\"model\":\"gpt-6.2-sol\",\"output\":[],\"usage\":{\"input_tokens\":3,\"output_tokens\":1,\"total_tokens\":4}}}\n\n"));
            };
            ([(CONTENT_TYPE,"text/event-stream")],Body::from_stream(stream))
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let name = if fail {
        "created-overload"
    } else {
        "created-first"
    };
    let state = codex_wire_share(name, &endpoint, AppKind::Codex).await;
    let mut stream = tokio::time::timeout(Duration::from_secs(8), async {
        let response = codex_wire_post(
            &state,
            "wire-a",
            "/v1/responses",
            json!({"model":"gpt-6.2-sol","input":"hello","stream":true}),
            &[],
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let mut stream = response.into_body().into_data_stream();
        let mut seen = String::new();
        while !seen.contains("response.created") {
            seen.push_str(&String::from_utf8_lossy(
                &stream.next().await.unwrap().unwrap(),
            ));
        }
        assert!(!seen.contains("hello"));
        stream
    })
    .await
    .expect("must release created without waiting for the first text");
    release.notify_one();
    let mut tail = String::new();
    tokio::time::timeout(Duration::from_secs(8), async {
        while let Some(chunk) = stream.next().await {
            tail.push_str(&String::from_utf8_lossy(&chunk.unwrap()));
        }
    })
    .await
    .expect("committed response should finish without another upstream call");
    server.abort();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let usage = state.usage_snapshot().await;
    assert_eq!(usage.logs.len(), 1);
    let log = &usage.logs[0];
    if fail {
        assert!(tail.contains("response.failed"), "{tail}");
        assert!(!tail.contains("response.completed"));
        assert_ne!(
            log.outcome,
            crate::domain::usage::store::UsageOutcome::Pending
        );
        return;
    }
    assert_eq!(log.total_tokens, Some(4));
    assert!(log.first_token_ms.is_some());
    assert_eq!(log.reported_model.as_deref(), Some("gpt-6.2-sol"));
    assert_eq!(
        log.reported_model_source.as_deref(),
        Some("sse.response.model")
    );
}
