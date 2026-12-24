/// Upstream that accepts one Key and records every path it was asked for.
async fn draft_check_upstream() -> (String, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let upstream = Router::new().fallback(move |request: Request<Body>| {
        let record = record.clone();
        async move {
            let path = request.uri().path().to_owned();
            record.lock().unwrap().push(path.clone());
            let authorized = request.headers().get("authorization")
                == Some(&axum::http::HeaderValue::from_static("Bearer custom-shared-key"));
            if path.starts_with("/bare") && path.ends_with("/models") {
                return (StatusCode::NOT_FOUND, Json(json!({"error":"no directory"})));
            }
            if !authorized {
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({"error":{"message":"bad key custom-shared-key"}})),
                );
            }
            if path.ends_with("/models") {
                return (
                    StatusCode::OK,
                    Json(json!({"object":"list","data":[
                        {"id":"vendor-large","object":"model"},
                        {"id":"vendor-small","object":"model","display_name":"Small"}
                    ]})),
                );
            }
            (
                StatusCode::OK,
                Json(json!({"id":"resp_1","object":"response","status":"completed","model":"vendor-large",
                    "output":[{"type":"message","id":"msg_1","status":"completed","role":"assistant",
                        "content":[{"type":"output_text","text":"ok","annotations":[]}]}],
                    "usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}})),
            )
        }
    });
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    (origin, seen)
}

fn draft_check_bundle(id: &str, origin: &str) -> Value {
    let mut draft = custom_shared_bundle_draft(id);
    draft["surfaces"][0]["endpoint"] = json!(origin);
    draft["surfaces"][1]["endpoint"] = json!(format!("{origin}/v1"));
    draft
}

#[tokio::test]
async fn unsaved_bundle_check_reads_models_per_app_and_leaves_no_trace() {
    let state = test_state();
    let app = app_router(state.clone());
    let token = setup_and_login(&app, &state).await;
    let (origin, seen) = draft_check_upstream().await;
    let file = state.config_dir.join("providers.json");
    let before = std::fs::read(&file).ok();
    let input = json!({"bundle":draft_check_bundle("draft-check", &origin)});

    let anonymous = app
        .clone()
        .oneshot(json_request(
            Method::POST,
            "/api/provider-bundles/check-draft",
            input.clone(),
            None,
        ))
        .await
        .unwrap();
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    assert!(seen.lock().unwrap().is_empty());

    let response = app
        .clone()
        .oneshot(json_request(
            Method::POST,
            "/api/provider-bundles/check-draft",
            input.clone(),
            Some(&token),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let checked = json_body(response).await;
    assert_eq!(checked["probe"], "models");
    let results = checked["results"].as_array().unwrap();
    assert_eq!(results.len(), 2, "{checked}");
    for result in results {
        assert_eq!(result["outcome"], "success", "{checked}");
        assert_eq!(result["upstreamChecked"], true);
        assert_eq!(result["models"].as_array().unwrap().len(), 2);
    }
    assert!(!checked.to_string().contains("custom-shared-key"));

    // One App can be checked on its own, over the invoke bridge too.
    let mut one = input.clone();
    one["app"] = json!("codex");
    let (status, invoked) = custom_share_api(
        &app,
        &token,
        Method::POST,
        "/web-api/invoke/check_provider_bundle_draft",
        one,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{invoked}");
    assert_eq!(invoked["results"].as_array().unwrap().len(), 1);
    assert_eq!(invoked["results"][0]["app"], "codex");
    assert_eq!(invoked["results"][0]["models"][0]["id"], "vendor-large");

    assert_eq!(before, std::fs::read(&file).ok());
    assert!(providers_snapshot(&state).await.providers.is_empty());
}

#[tokio::test]
async fn unsaved_bundle_check_reports_why_an_upstream_failed() {
    let state = test_state();
    let app = app_router(state.clone());
    let token = setup_and_login(&app, &state).await;
    let (origin, _) = draft_check_upstream().await;
    let check = |draft: Value, extra: Value| {
        let (app, token) = (app.clone(), token.clone());
        async move {
            let mut input = json!({"bundle":draft,"app":"codex"});
            for (key, value) in extra.as_object().unwrap() {
                input[key] = value.clone();
            }
            let (status, body) = custom_share_api(
                &app,
                &token,
                Method::POST,
                "/api/provider-bundles/check-draft",
                input,
            )
            .await;
            // A rejected upstream Key must not read as an expired Console login.
            assert_eq!(status, StatusCode::OK, "{body}");
            assert!(!body.to_string().contains("custom-shared-key"), "{body}");
            body["results"][0].clone()
        }
    };

    let mut wrong_key = draft_check_bundle("draft-wrong-key", &origin);
    wrong_key["surfaces"][1]["credentialPatches"]["/settingsConfig/apiKey"]["value"] =
        json!("rejected-key");
    let result = check(wrong_key, json!({})).await;
    assert_eq!(result["outcome"], "auth", "{result}");
    assert_eq!(result["statusCode"], 401);
    assert_eq!(result["upstreamChecked"], true);

    // No directory says nothing about the Key; a real request does.
    let mut bare = draft_check_bundle("draft-no-directory", &origin);
    bare["surfaces"][1]["endpoint"] = json!(format!("{origin}/bare/v1"));
    let result = check(bare.clone(), json!({})).await;
    assert_eq!(result["outcome"], "unsupported", "{result}");
    assert_eq!(result["statusCode"], 404);
    let result = check(bare, json!({"probe":"request","model":"vendor-large"})).await;
    assert_eq!(result["outcome"], "success", "{result}");
    assert_eq!(result["model"], "vendor-large");
    assert_eq!(result["upstreamChecked"], true);

    let closed = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let mut unreachable = draft_check_bundle("draft-unreachable", &origin);
    unreachable["surfaces"][1]["endpoint"] = json!(format!("http://127.0.0.1:{port}/v1"));
    let result = check(unreachable, json!({})).await;
    assert_eq!(result["outcome"], "network", "{result}");
    assert_eq!(result["upstreamChecked"], false);
    assert!(providers_snapshot(&state).await.providers.is_empty());
}

#[tokio::test]
async fn editing_check_uses_kept_credentials_without_changing_the_saved_bundle() {
    let state = test_state();
    let app = app_router(state.clone());
    let token = setup_and_login(&app, &state).await;
    let (origin, seen) = draft_check_upstream().await;
    let id = "draft-check-edit";
    let (status, saved) = custom_share_api(
        &app,
        &token,
        Method::POST,
        "/api/provider-bundles",
        custom_shared_bundle_draft(id),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let before = std::fs::read(state.config_dir.join("providers.json")).unwrap();

    let mut edit = draft_check_bundle(id, &origin);
    edit.as_object_mut().unwrap().remove("clientRequestId");
    edit["expectedRevision"] = json!(1);
    for index in [0, 1] {
        edit["surfaces"][index]["credentialPatches"] =
            json!({"/settingsConfig/apiKey":{"action":"keep"}});
    }
    let (status, checked) = custom_share_api(
        &app,
        &token,
        Method::POST,
        "/api/provider-bundles/check-draft",
        json!({"bundle":edit}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{checked}");
    for result in checked["results"].as_array().unwrap() {
        assert_eq!(result["outcome"], "success", "{checked}");
    }
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert_eq!(
        before,
        std::fs::read(state.config_dir.join("providers.json")).unwrap()
    );
}
