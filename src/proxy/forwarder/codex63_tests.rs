const ASTRA63: &str = "gpt-6.3-astra";

#[tokio::test]
async fn codex63_share_surfaces_use_the_exact_model_and_final_effort() {
    let seen = Arc::new(StdMutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let observed = seen.clone();
    let route = axum::routing::post(
        move |headers: HeaderMap, axum::Json(body): axum::Json<Value>| {
            let seen = observed.clone();
            async move {
                let version = crate::codex_identity::configured_version();
                assert_eq!(headers["version"], version.as_str());
                assert!(headers["user-agent"]
                    .to_str()
                    .unwrap()
                    .contains(&format!("/{version} ")));
                seen.lock().unwrap().push(body);
                let completed = json!({
                    "type":"response.completed",
                    "response":{"id":"resp_astra","object":"response","model":ASTRA63,"status":"completed",
                        "output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}],
                        "usage":{"input_tokens":10,"input_tokens_details":{"audio_tokens":4},"output_tokens":2,"total_tokens":12}}
                });
                (
                    [(CONTENT_TYPE, "text/event-stream")],
                    format!("data: {completed}\n\ndata: [DONE]\n\n"),
                )
            }
        },
    );
    let upstream = axum::Router::new().route("/v1/responses", route);
    let server = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let codex = codex_wire_share("astra63-codex-wire", &endpoint, AppKind::Codex).await;
    let claude = codex_wire_share("astra63-claude-wire", &endpoint, AppKind::Claude).await;
    let audio = json!({"type":"input_audio","input_audio":{"data":"YXVkaW8=","format":"wav"}});
    let native = json!({"model":ASTRA63,"input":[{"role":"user","content":[audio]},
        {"type":"configuration_update","reasoning":{"effort":"ultra"}},
        {"type":"function_call","name":"lookup","call_id":"call_lookup","arguments":"{}"},
        {"type":"function_call_output","call_id":"call_lookup","output":"ok"}],"reasoning_effort":"low","max_tokens":32});
    for (state, path, request) in [
        (&codex, "/v1/responses", native.clone()),
        (
            &codex,
            "/v1/responses",
            json!({"model":ASTRA63,"stream":true,"input":"test","reasoning":{"effort":"ultra"}}),
        ),
        (
            &codex,
            "/v1/chat/completions",
            json!({"model":ASTRA63,"messages":[{"role":"user","content":[audio]}],"reasoning_effort":"ultra"}),
        ),
        (
            &claude,
            "/v1/messages",
            json!({"model":ASTRA63,"messages":[{"role":"user","content":"test"}],"max_tokens":32,"output_config":{"effort":"max"}}),
        ),
        (&codex, "/v1/responses/compact", native),
    ] {
        let response = codex_wire_post(
            state,
            "wire-a",
            path,
            request,
            &[("version", "9.9.9"), ("user-agent", "codex_cli_rs/9.9.9")],
        )
        .await;
        let status = response.status();
        let bytes = collect_response_body(response).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{path}: {}",
            String::from_utf8_lossy(&bytes)
        );
        let usage = state.usage_snapshot().await;
        let log = usage.logs.last().unwrap();
        assert_eq!(
            log.effective_reasoning_effort.as_deref(),
            Some("max"),
            "{path}"
        );
        assert_eq!(
            log.requested_reasoning_effort.as_deref(),
            Some(if path == "/v1/messages" {
                "max"
            } else {
                "ultra"
            }),
            "{path}"
        );
    }
    let audio = json!({"type":"input_audio","audio_url":"data:audio/wav;base64,YXVkaW8="});
    let wire = seen.lock().unwrap().clone();
    assert_eq!(wire.len(), 5);
    for body in &wire {
        assert_eq!(body["model"], ASTRA63);
        assert!(body.get("reasoning_effort").is_none());
    }
    for body in [&wire[0], &wire[4]] {
        assert_eq!(body["reasoning"]["effort"], "low");
        assert_eq!(body["input"][1]["reasoning"]["effort"], "max");
        assert_eq!(body["input"][0]["content"][0], audio);
        assert_eq!(body["input"][2]["call_id"], "call_lookup");
        assert_eq!(body["input"][3]["call_id"], "call_lookup");
        assert_eq!(body["input"][3]["output"], "ok");
    }
    assert_eq!(wire[2]["input"][0]["content"][0], audio);
    assert_eq!(wire[2]["reasoning"]["effort"], "max");
    let provider_id = "astra63-codex-wire-codex-wire-b";
    codex
        .mutate_providers_immediate(move |store| {
            let mut record = store
                .providers
                .iter()
                .find(|p| p.provider.id == provider_id)
                .unwrap()
                .clone();
            record.resource.profile_id = Some(
                crate::domain::providers::registry::ProfileId::parse("codex.openai_oauth").unwrap(),
            );
            record.resource.profile_schema_revision = Some(1);
            record.provider.settings_config["modelMapping"] =
                json!({"mode":"single","upstreamModel":ASTRA63});
            store.upsert_with_resource(record.app, record.provider, record.resource);
        })
        .await
        .unwrap();
    codex
        .override_provider_runtime_endpoint_for_test(AppKind::Codex, provider_id, endpoint)
        .await
        .unwrap();
    let denied = codex_wire_post(
        &codex,
        "wire-b",
        "/v1/responses",
        json!({"model":"gpt-5.4","input":"hi","reasoning":{"effort":"persistent"}}),
        &[],
    )
    .await;
    assert_eq!(denied.status(), StatusCode::BAD_REQUEST);
    let denied = serde_json::from_slice::<Value>(&collect_response_body(denied).await).unwrap();
    assert_eq!(
        denied["error"]["message"],
        format!("reasoning effort 'persistent' is unsupported by model '{ASTRA63}'"),
    );
    assert_eq!(seen.lock().unwrap().len(), 5);
    let accepted = codex_wire_post(
        &codex,
        "wire-b",
        "/v1/responses",
        json!({"model":"gpt-5.4","input":"hi","reasoning_effort":"ultra"}),
        &[],
    )
    .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    collect_response_body(accepted).await;
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 6);
    assert_eq!(seen[5]["model"], ASTRA63);
    assert_eq!(seen[5]["reasoning"]["effort"], "max");
    server.abort();
}

#[tokio::test]
async fn codex63_bound_turns_meter_updates_and_parent_only_on_ws_and_fallback() {
    for (behavior, transport) in [
        (CodexR6Behavior::Complete, "ws"),
        (CodexR6Behavior::Fallback, "http"),
    ] {
        let fixture =
            CodexR6Fixture::with_behavior(&format!("astra63-{transport}-efforts"), behavior).await;
        let first = json!({"type":"response.create","model":ASTRA63,"reasoning_effort":"low",
            "input":[{"role":"user","content":"hi"},{"type":"configuration_update","reasoning_effort":"ultra"}],
            "tools":[{"type":"function","name":"lookup","parameters":{"type":"object"}}],
            "parallel_tool_calls":true});
        let events = fixture
            .send_turn(None, None, None, "astra-first", first)
            .await;
        assert_eq!(
            events.last().unwrap()["type"],
            "response.completed",
            "{events:?}"
        );
        let id = events.last().unwrap()["response"]["id"].as_str().unwrap();
        let next = json!({"type":"response.create","model":ASTRA63,"previous_response_id":id,"input":"continue",
            "client_metadata":{(CODEX_RESPONSES_LITE_WS_METADATA):"true"},"parallel_tool_calls":true});
        let events = fixture
            .send_turn(None, None, None, "astra-next", next.clone())
            .await;
        let full_index = if transport == "ws" {
            assert_eq!(
                events.last().unwrap()["type"],
                "response.completed",
                "{events:?}"
            );
            let seen = fixture.observations.lock().unwrap();
            assert_eq!(seen.len(), 2);
            assert_eq!(seen[0].connection, seen[1].connection);
            assert_eq!(seen[1].body["previous_response_id"], id);
            assert_eq!(
                seen[1].body["input"],
                json!([{"type":"message","role":"user","content":[{"type":"input_text","text":"continue"}]}])
            );
            2
        } else {
            assert_eq!(
                events.last().unwrap()["error"]["code"],
                "previous_response_not_found",
                "{events:?}"
            );
            assert_eq!(events.last().unwrap()["status"], 409);
            assert_eq!(fixture.observations.lock().unwrap().len(), 1);
            1
        };
        let mut full = next;
        full.as_object_mut().unwrap().remove("previous_response_id");
        full["input"] = json!([{"role":"user","content":"hi"},{"role":"assistant","content":"ok"},{"role":"user","content":"continue"}]);
        let events = fixture
            .send_turn(None, None, None, "astra-full", full)
            .await;
        assert_eq!(
            events.last().unwrap()["type"],
            "response.completed",
            "{events:?}"
        );
        let logs = fixture.state.usage_snapshot().await.logs;
        assert_eq!(logs.len(), full_index + 1, "{transport}");
        assert_eq!(logs[0].requested_reasoning_effort.as_deref(), Some("ultra"));
        assert_eq!(logs[0].effective_reasoning_effort.as_deref(), Some("max"));
        for log in &logs[1..] {
            assert_eq!(log.requested_reasoning_effort, None);
            assert_eq!(log.effective_reasoning_effort, None);
        }
        let seen = fixture.observations.lock().unwrap();
        assert_eq!(seen.len(), full_index + 1);
        for row in seen.iter() {
            assert_eq!(row.transport, transport);
            let version = crate::codex_identity::configured_version();
            assert_eq!(row.headers["version"], version.as_str());
            assert!(row.headers["user-agent"]
                .to_str()
                .unwrap()
                .contains(&format!("/{version} ")));
            assert_eq!(row.body["model"], ASTRA63);
        }
        assert_eq!(seen[0].body["reasoning"]["effort"], "low");
        assert_eq!(seen[0].body["input"][1]["reasoning"]["effort"], "max");
        assert_eq!(seen[0].body["parallel_tool_calls"], true);
        assert!(seen[full_index].body.get("previous_response_id").is_none());
        for row in &seen[1..] {
            assert_eq!(row.body["parallel_tool_calls"], false);
            assert!(row
                .body
                .get("reasoning")
                .and_then(|v| v.get("effort"))
                .is_none());
        }
    }
}

#[tokio::test]
async fn codex63_selected_client_version_stays_paired_after_identity_finalization() {
    let (state, execution) =
        codex_bridge_test_context("astra63-version-snapshot", "http://127.0.0.1:9".into()).await;
    let mut execution = execution.with_quota_source_fence(&state.accounts_snapshot().await);
    // Simulate an in-flight execution captured before a background release sync.
    let meta = execution.stored.provider.meta.as_mut().unwrap();
    meta.codex_catalog_identity.as_mut().unwrap().client_version = "0.177.0".into();
    let mut headers = vec![
        ("version".into(), "9.9.9".into()),
        ("Version".into(), "0.180.0".into()),
        ("user-agent".into(), "codex_cli_rs/9.9.9".into()),
    ];
    execution.finalize_outbound_identity(&mut headers).unwrap();
    assert!(headers
        .iter()
        .any(|(key, v)| key == "version" && v == "0.177.0"));
    assert!(headers
        .iter()
        .any(|(key, v)| key == "user-agent" && v == "codex_cli_rs/0.177.0"));
    let version = &execution.codex_catalog_identity().unwrap().client_version;
    headers.push(("Version".into(), "0.180.0".into()));
    let req = build_codex_models_request(
        &state.http_client().await,
        "http://127.0.0.1/models?client_version=9.9.9",
        &headers,
        &HeaderMap::new(),
        version,
    )
    .unwrap()
    .build()
    .unwrap();
    assert_eq!(req.url().query(), Some("client_version=0.177.0"));
    assert_eq!(req.headers().get_all("version").iter().count(), 1);
    assert_eq!(req.headers()["version"], "0.177.0");
    assert_eq!(req.headers()["user-agent"], "codex_cli_rs/0.177.0");
}

#[tokio::test]
async fn codex63_structured_model_rejection_preserves_reason_and_final_version_without_replay() {
    let body = json!({"error":{"code":"model_not_found","subreason":"model_not_in_accessible_catalog","message":"The requested model is unavailable."}});
    let upstream = spawn_test_overflow_upstream(vec![TestOverflowReply {
        status: StatusCode::BAD_REQUEST,
        content_type: "application/json",
        body: body.to_string(),
    }])
    .await;
    let state = codex_wire_share(
        "astra63-rejected",
        &format!("http://{}", upstream.address),
        AppKind::Codex,
    )
    .await;
    let response = codex_wire_post(
        &state,
        "wire-a",
        "/v1/responses",
        json!({"model":ASTRA63,"input":"hello"}),
        &[("version", "9.9.9")],
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        serde_json::from_slice::<Value>(&collect_response_body(response).await).unwrap(),
        body
    );
    assert_eq!(upstream.requests.lock().unwrap().len(), 1);
    let logs = state.usage_snapshot().await.logs;
    assert_eq!(logs.len(), 1);
    assert_eq!(
        logs[0].failure_kind.as_deref(),
        Some("upstream_model_rejected")
    );
    let version = crate::codex_identity::configured_version();
    assert!(logs[0].error_message.as_deref().unwrap().contains(&format!(
        "client_version={version}, account_catalog=unknown"
    )));
    upstream.server.abort();
}
