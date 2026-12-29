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

#[tokio::test]
async fn manual_checks_skip_expired_accounts_and_probe_after_login() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let hits = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    let app = axum::Router::new().fallback(move || {
        let seen = seen.clone();
        async move {
            seen.fetch_add(1, Ordering::SeqCst);
            StatusCode::OK
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let state = provider_api_test_state("stream-check-relogin");
    let execution = install_codebuddy_execution(&state, origin.clone(), AppKind::Claude).await;
    for expired in [true, false] {
        state
            .mutate_accounts_immediate(|store| store.accounts[0].needs_relogin = expired)
            .await
            .unwrap();
        let mut plan = (*execution.plan).clone();
        plan.endpoint = origin.clone();
        let mut store = state.providers_snapshot().await;
        std::sync::Arc::make_mut(&mut store.runtime_index).insert_plan_for_test(plan);
        state.replace_provider_store_for_test(store).await;
        for command in ["stream_check_provider", "stream_check_all_providers"] {
            let mut headers = HeaderMap::new();
            headers.insert(
                "x-tokenswitch-web-user-email",
                "owner@example.com".parse().unwrap(),
            );
            let args = json!({"appType":"claude","providerId":execution.stored.provider.id});
            let Json(result) = Box::pin(crate::api::web_invoke_compat(
                State(state.clone()),
                headers,
                Path(command.into()),
                Bytes::from(args.to_string()),
            ))
            .await
            .unwrap();
            let check = if result.is_array() {
                &result[0][1]
            } else {
                &result
            };
            assert_eq!(check["success"], !expired);
            if expired {
                assert_eq!(check["errorCategory"], "auth");
                assert_eq!(check["httpStatus"], 401);
            }
        }
        assert_eq!(hits.load(Ordering::SeqCst), if expired { 0 } else { 2 });
    }
    server.abort();
}

#[tokio::test]
async fn device_repair_preserves_executable_provider_binding() {
    let state = provider_api_test_state("bound-repair");
    let execution = install_grok_reconciliation_test_provider(
        &state,
        "http://127.0.0.1:9".into(),
        "http://127.0.0.1:9".into(),
        "original",
        "fixture",
    )
    .await;
    let target = state
        .mutate_accounts_immediate(|store| {
            store.accounts[0].needs_relogin = true;
            crate::domain::accounts::login::ReauthorizationTarget {
                id: "original".into(),
                generation: 1,
                incarnation: store.account_incarnation("original").unwrap(),
                token_generation: store.accounts[0].token_refresh_generation,
            }
        })
        .await
        .unwrap();
    assert!(execution
        .materialize_auth(&state.accounts_snapshot().await)
        .is_err());
    state
        .bind_device_login(
            ProviderType::GrokOAuth,
            "repair".into(),
            "admin".into(),
            i64::MAX,
            0,
            Some(target),
        )
        .await;
    let input=serde_json::from_value(json!({"id":"original","providerType":"grok_oauth","accessToken":"fixture","profile":{"verifiedGrokClaims":{"subject":"grok-reconciliation-subject"}}})).unwrap();
    crate::api::accounts::persist_completed_device_login(
        &state,
        ProviderType::GrokOAuth,
        "repair",
        "admin",
        input,
    )
    .await
    .unwrap();
    assert!(execution
        .materialize_auth(&state.accounts_snapshot().await)
        .is_ok());
}

#[tokio::test]
async fn web_health_after_relogin_ignores_only_local_login_failures() {
    use crate::domain::health::{ProviderHealthObservation, ProviderHealthStatus};
    let state = provider_api_test_state("relogin-health");
    let app = AppKind::Claude;
    let execution =
        install_codebuddy_execution(&state, "https://example.invalid".into(), app).await;
    let provider = &execution.stored;
    let id = &provider.provider.id;
    let account_id = state.accounts_snapshot().await.accounts[0].id.clone();
    let legacy = format!("bound account {account_id} requires login");
    for (status, category, message, latency, local) in [
        (
            Some(401),
            "tokenswitch_auth_error",
            legacy.as_str(),
            None,
            true,
        ),
        (None, "auth", "Please sign in again", None, true),
        (Some(401), "auth", "Please sign in again", Some(12), false),
        (Some(403), "auth", "Access denied", Some(12), false),
    ] {
        state
            .mutate_accounts_immediate(|store| store.accounts[0].needs_relogin = true)
            .await
            .unwrap();
        state
            .record_provider_health_observation(ProviderHealthObservation {
                app,
                provider_id: id.clone(),
                provider_revision: provider.resource.revision,
                runtime_fingerprint: execution.plan.health_fingerprint(),
                status: ProviderHealthStatus::Unhealthy,
                checked_at_ms: crate::infra::time::now_ms(),
                source: "scheduled".into(),
                status_code: status,
                latency_ms: latency,
                model: None,
                error_category: Some(category.into()),
                error_message: Some(message.into()),
                transient_failure: false,
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            web_provider_health_json(&state, app, id).await.unwrap()["status"],
            "unhealthy"
        );
        state
            .mutate_accounts_immediate(|store| store.accounts[0].needs_relogin = false)
            .await
            .unwrap();
        let current = web_provider_health_json(&state, app, id).await.unwrap();
        assert_eq!(web_provider_health_list_json(&state, app).await[0], current);
        if local {
            assert_eq!(current["status"], "unknown");
            assert_eq!(current["consecutive_failures"], 0);
            assert!(current["status_code"].is_null() && current["last_failure_at"].is_null());
        } else {
            assert_eq!(current["status"], "unhealthy");
            assert_eq!(current["status_code"], status.unwrap());
        }
        assert_eq!(
            state
                .usage
                .read()
                .await
                .provider_health
                .get(app, id)
                .unwrap()
                .status,
            ProviderHealthStatus::Unhealthy
        );
    }
}
