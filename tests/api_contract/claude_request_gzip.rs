// The gzip switch is read from the process environment. Run this one test
// in a child so concurrently running API fixtures keep the production default.
#[tokio::test]
async fn claude_request_gzip_retries_only_encoding_rejections_on_the_same_account() {
    use std::io::Read;

    const NAME: &str = "claude_request_gzip_retries_only_encoding_rejections_on_the_same_account";
    const SWITCH: &str = "TOKENSWITCH_CLAUDE_REQUEST_GZIP";
    if std::env::var(SWITCH).as_deref() != Ok("true") {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture"])
            .env(SWITCH, "true")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let state = committed_test_state();
    let observed = Arc::new(Mutex::new(Vec::new()));
    let requests = observed.clone();
    let handler = move |uri: axum::http::Uri, headers: HeaderMap, body: Bytes| {
        let requests = requests.clone();
        async move {
            let compressed = headers.contains_key("content-encoding");
            let mut payload = Vec::new();
            if compressed {
                assert_eq!(headers["content-encoding"], "gzip");
                flate2::read::GzDecoder::new(body.as_ref())
                    .read_to_end(&mut payload)
                    .unwrap();
                assert!(body.len() < payload.len());
            } else {
                payload.extend_from_slice(&body);
            }
            let json: Value = serde_json::from_slice(&payload).unwrap();
            requests.lock().unwrap().push((headers, json.clone()));
            let count = uri.path().ends_with("/count_tokens");
            let (status, response) = if json["messages"][0]["content"]
                .as_str()
                .is_some_and(|text| text.starts_with("schema"))
            {
                (
                    StatusCode::BAD_REQUEST,
                    json!({"error":{
                        "type":"invalid_request_error", "message":"Invalid content-encoding.type"
                    }}),
                )
            } else if compressed && count {
                (
                    StatusCode::BAD_REQUEST,
                    json!({"error":{"type":"request_body_encoding_unsupported"}}),
                )
            } else if compressed {
                (StatusCode::UNSUPPORTED_MEDIA_TYPE, json!({}))
            } else if count {
                (StatusCode::OK, json!({"input_tokens":42}))
            } else {
                (
                    StatusCode::OK,
                    json!({
                        "id":"msg_gzip","type":"message","role":"assistant","model":"claude-sonnet-4-6",
                        "content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn",
                        "usage":{"input_tokens":42,"output_tokens":1}
                    }),
                )
            };
            (status, Json(response))
        }
    };
    let upstream = Router::new()
        .route("/v1/messages", post(handler.clone()))
        .route("/v1/messages/count_tokens", post(handler));
    let (proxy, server, tunnel) = spawn_fixed_endpoint_tls_mock(upstream).await;
    let id = "claude-encoding";
    state
        .mutate_accounts_immediate(|accounts| {
            let mut account = test_account_input(id, ProviderType::ClaudeOAuth);
            account.access_token = Some("local-gzip-fixture".into());
            account.refresh_token = None;
            account.profile = Some(json!({
                "credentialCapability": "access_only_setup_token",
                "accountUUID": "00000000-0000-4000-8000-000000000042"
            }));
            account.expires_at = Some(i64::MAX / 2);
            accounts.upsert(account);
        })
        .await
        .unwrap();
    let mut provider =
        legacy_claude_managed_oauth_test_provider(id, "https://api.anthropic.com", Some(id));
    provider
        .meta
        .as_mut()
        .unwrap()
        .auth_binding
        .as_mut()
        .unwrap()
        .auth_identity_generation = Some(1);
    upsert_shared_test_provider(&state, AppKind::Claude, provider).await;
    // Share setup replaces the HTTP client when it installs the test Router
    // identity. Pin the test-only loopback proxy after that configuration.
    install_fixed_endpoint_test_client(&state, proxy).await;
    let app = app_router(state);
    for (kind, path, expected) in [
        ("message", "/v1/messages", StatusCode::OK),
        ("count", "/v1/messages/count_tokens", StatusCode::OK),
        (
            "schema",
            "/v1/messages/count_tokens",
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let request = provider_share_json_request(
            Method::POST,
            path,
            AppKind::Claude,
            id,
            &format!("gzip-{kind}"),
            json!({"model":"claude-sonnet-4-6","max_tokens":16,
                   "messages":[{"role":"user","content":kind.repeat(2000)}]}),
        )
        .await;
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let result = json_body(response).await;
        assert_eq!(status, expected, "{kind}: {result}");
        if kind == "message" {
            assert_eq!(result["id"], "msg_gzip");
        } else if kind == "count" {
            assert_eq!(result["input_tokens"], 42);
        }
    }
    server.abort();
    tunnel.abort();
    let sent = observed.lock().unwrap();
    assert_eq!(sent.len(), 5);
    for i in [0, 2] {
        let (first, json) = &sent[i];
        let (second, retried) = &sent[i + 1];
        assert_eq!(first["content-encoding"], "gzip");
        assert!(!second.contains_key("content-encoding"));
        assert_eq!(first["authorization"], second["authorization"]);
        assert_eq!(first["anthropic-beta"], second["anthropic-beta"]);
        assert!(json == retried, "retry changed the finalized Claude body");
    }
    assert_eq!(sent[4].0["content-encoding"], "gzip");
}
