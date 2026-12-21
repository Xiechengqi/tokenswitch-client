#[tokio::test]
async fn stream_check_probes_the_runtime_endpoint_of_registry_profiles() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let hits = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    let app = axum::Router::new().fallback(move || {
        let seen = seen.clone();
        async move {
            seen.fetch_add(1, Ordering::SeqCst);
            StatusCode::NOT_FOUND
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = provider_api_test_state("stream-check-runtime-endpoint");
    // OpenCode Zen is a fixed-endpoint profile: the base URL lives only in the
    // runtime plan, never in the legacy provider settings.
    let execution = install_zen_test_execution(&state, AppKind::Codex, &origin, true).await;
    let mut plan = (*execution.plan).clone();
    plan.endpoint = format!("{origin}/zen/v1");
    let mut store = state.providers_snapshot().await;
    std::sync::Arc::make_mut(&mut store.runtime_index).insert_plan_for_test(plan);
    state.replace_provider_store_for_test(store).await;
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-tokenswitch-web-user-email",
        "owner@example.com".parse().unwrap(),
    );
    let args = json!({"appType": "codex", "providerId": execution.stored.provider.id});
    let Json(result) = Box::pin(crate::api::web_invoke_compat(
        State(state.clone()),
        headers,
        Path("stream_check_provider".into()),
        Bytes::from(args.to_string()),
    ))
    .await
    .unwrap();
    assert_eq!(result["success"], true, "{result}");
    assert_eq!(result["httpStatus"], 404, "{result}");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    server.abort();
}
