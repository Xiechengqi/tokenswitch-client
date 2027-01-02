async fn assert_context_usage(state: &ServerState, account: Option<&str>) {
    use crate::domain::usage::traffic::{classify, failure_class, FailureClass, Traffic};
    state.drain_usage_finalizers().await;
    let usage = state.usage_snapshot().await;
    assert_eq!(usage.logs.len(), 1);
    let log = &usage.logs[0];
    assert_eq!(log.failure_kind.as_deref(), Some(context_length::CODE));
    assert_eq!(log.attempt_count, 1);
    assert_eq!(failure_class(log), Some(FailureClass::Rejected));
    // This is the traffic signal shared by the home page failure streak and alerts.
    assert_eq!(classify(log), Traffic::Ignore);
    if let Some(id) = account {
        let account = state.find_account_by_id(id).await.unwrap();
        assert!(account.rate_limited_until.is_none());
        assert!(account.last_refresh_error.is_none());
    }
}

#[tokio::test]
async fn context_length_http_matrix_and_compact() {
    let cases = [
        (
            400,
            json!({"error":{"code":"context_length_exceeded","message":"Input exceeds the context window","keep":true}}),
        ),
        (
            400,
            json!({"error":{"code":"invalid_request_error","message":"This model's maximum context length is 131072 tokens. However, you requested 132000 tokens."}}),
        ),
        (
            400,
            json!({"error":{"code":"1261","message":"Prompt exceeds max length"}}),
        ),
        (
            400,
            json!({"message":"Your request exceeded model token limit: 262144 (requested: 270012)"}),
        ),
        (
            400,
            json!({"error":"Range of input length should be [1, 129024]"}),
        ),
        (
            400,
            json!({"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210012 tokens > 200000 maximum"}}),
        ),
        (
            400,
            json!({"error":{"code":400,"status":"INVALID_ARGUMENT","message":"The input token count (270012) exceeds the maximum number of tokens allowed (262144)"}}),
        ),
        (
            422,
            json!({"detail":"Input is too long for requested model"}),
        ),
        (
            413,
            json!({"error":{"message":"prompt is too long: 21 tokens > 20 maximum"}}),
        ),
    ];
    for (index, (status, body)) in cases.into_iter().enumerate() {
        let message = body["error"]["message"]
            .as_str()
            .or(body["error"].as_str())
            .or(body["message"].as_str())
            .or(body["detail"].as_str())
            .unwrap();
        for (route, stream) in [
            (ProxyRoute::CodexResponses, false),
            (ProxyRoute::CodexResponses, true),
            (ProxyRoute::CodexResponsesCompact, false),
        ] {
            let original = format!(" {body}\n");
            let upstream = spawn_test_overflow_upstream(vec![TestOverflowReply {
                status: StatusCode::from_u16(status).unwrap(),
                content_type: "application/json",
                body: original.clone(),
            }])
            .await;
            let name = format!("context-http-{index}-{route:?}-{stream}");
            let (state, mut execution) =
                codex_bridge_test_context(&name, format!("http://{}", upstream.address)).await;
            set_test_overflow_compact(&mut execution, false);
            let request = json!({"model":"gpt-5.4","input":[{"role":"user","content":"hello"}],"stream":stream});
            let response = forward_with_attempt(
                state.clone(),
                route,
                None,
                HeaderMap::new(),
                Bytes::from(request.to_string()),
                ForwardAttemptContext {
                    execution: Some(execution),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{name}");
            let bytes = collect_response_body(response).await;
            if index == 0 {
                assert_eq!(bytes.as_slice(), original.as_bytes());
            } else {
                let actual: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(
                    actual,
                    json!({"error":{"type":"invalid_request_error","param":"input","code":"context_length_exceeded","message":message}}),
                    "{name}"
                );
            }
            assert_eq!(upstream.requests.lock().unwrap().len(), 1);
            assert_context_usage(&state, Some(&format!("{name}-account"))).await;
            upstream.server.abort();
        }
    }
}

#[tokio::test]
async fn context_length_responses_sse_and_buffered_aggregation() {
    for stream in [true, false] {
        let name = if stream {
            "context-sse"
        } else {
            "context-aggregate"
        };
        let upstream = spawn_test_overflow_upstream(vec![TestOverflowReply {
            status: StatusCode::OK,
            content_type: "text/event-stream",
            body: concat!(
                "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_57\"}}\n\n",
                "event: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"id\":\"resp_57\",\"status\":\"failed\",\"error\":{\"code\":\"1261\",\"message\":\"Prompt exceeds max length\"}}}\n\n"
            ).into()
        }]).await;
        let (state, mut execution) =
            codex_bridge_test_context(name, format!("http://{}", upstream.address)).await;
        set_test_overflow_compact(&mut execution, false);
        let response = forward_with_attempt(
            state.clone(),
            ProxyRoute::CodexResponses,
            None,
            HeaderMap::new(),
            test_overflow_request_body(stream),
            ForwardAttemptContext {
                execution: Some(execution),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(response.status().as_u16(), if stream { 200 } else { 400 });
        let bytes = collect_response_body(response).await;
        let value = if stream {
            let events = r8_sse_payloads(&bytes);
            let last = events.last().unwrap();
            assert_eq!(last["type"], "response.failed");
            assert_eq!(last["response"]["id"], "resp_57");
            last["response"].clone()
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        assert_eq!(
            value["error"],
            context_length::error("Prompt exceeds max length")
        );
        assert_eq!(upstream.requests.lock().unwrap().len(), 1);
        assert_context_usage(&state, Some(&format!("{name}-account"))).await;
        upstream.server.abort();
    }
}

#[tokio::test]
async fn context_length_websocket_post_bridge_before_first_frame() {
    let name = "context-post-wrapped";
    let fixture = CodexR6Fixture::bridged(
        name,
        script(0, |_| {
            vec![(
                0,
                json!({
                    "type":"error", "status":422,
                    "error":{"code":"1261","message":"Prompt exceeds max length"}
                }),
            )]
        }),
    )
    .await;
    let response = fixture
        .post(fixture.post_headers("req_post_overflow"), native_create())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = collect_response_body(response).await;
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["error"],
        context_length::error("Prompt exceeds max length")
    );
    assert_eq!(fixture.observations.lock().unwrap().len(), 1);
    assert_context_usage(&fixture.state, Some(&format!("{name}-account"))).await;
}

#[tokio::test]
async fn context_length_websocket_and_http_fallback_never_replay() {
    for handshake in [0, 503] {
        let name = format!("context-ws-{handshake}");
        let behavior = script(handshake, |id| {
            vec![
                script_created(id),
                (
                    0,
                    json!({"type":"response.output_text.delta","delta":"before"}),
                ),
                (
                    0,
                    json!({"type":"response.failed","response":{"id":id,"status":"failed","error":{"code":"1261","message":"Prompt exceeds max length"}}}),
                ),
            ]
        });
        let fixture = CodexR6Fixture::with_behavior(&name, behavior).await;
        let events = fixture.turn(None, None, &name).await;
        let last = events.last().unwrap();
        assert_eq!(last["type"], "response.failed");
        assert_eq!(
            last["response"]["error"],
            context_length::error("Prompt exceeds max length")
        );
        assert_eq!(fixture.observations.lock().unwrap().len(), 1);
        assert_context_usage(&fixture.state, Some(&format!("{name}-account"))).await;
    }
}
