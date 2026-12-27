// Exercise the production preparation facade and native send boundary with a
// loopback upstream. No fabricated caller binding or timing-based barrier.
async fn buddy_r6_prepared_catalog_change_sends_no_generation(change: &str) {
    for product in [ProviderType::CodeBuddyOAuth, ProviderType::WorkBuddyOAuth] {
        for site in [CodeBuddySite::Intl, CodeBuddySite::Cn] {
            for app in [AppKind::Claude, AppKind::Codex] {
                let (address, fixture, server) =
                    spawn_codebuddy_upstream(site, vec![CodeBuddyGenerationReply::Success]).await;
                let name = format!("r6-buddy-{product:?}-{site:?}-{app:?}-{change}");
                let state = codebuddy_test_state(&name);
                let (id, _) = install_buddy_provider(
                    &state,
                    product,
                    &name,
                    app,
                    site,
                    &format!("http://{address}"),
                )
                .await;
                let route = match app {
                    AppKind::Claude => ProxyRoute::ClaudeMessages,
                    AppKind::Codex => ProxyRoute::CodexResponses,
                    AppKind::Gemini => ProxyRoute::Gemini,
                };
                let attempt = codebuddy_core03_attempt(&state, route, &id).await;
                let execution = attempt.execution.as_ref().unwrap();
                let bound = codebuddy_provider::bound_account_identity(execution).unwrap();
                let runtime = codebuddy_provider::prepare_runtime(&state, execution, &bound)
                    .await
                    .unwrap();
                let canonical = codebuddy_provider::CanonicalRequest {
                    requested_model: site_model(site).to_string(),
                    body: json!({
                        "model":site_model(site),
                        "messages":[{"role":"user","content":"hello"}],
                        "tools":[{"type":"function","function":{"name":"lookup","parameters":{"type":"object"}}}],
                        "reasoning_effort":"low",
                    }),
                };
                let generation =
                    codebuddy_provider::prepare_generation(&runtime, &canonical, None).unwrap();
                assert_eq!(
                    generation.payload["reasoning_effort"], "high",
                    "the bound catalog default is authoritative"
                );
                let mut replacement = (*runtime.catalog).clone();
                match change {
                    "empty" => {
                        replacement.enabled_models.clear();
                        replacement.preferred_models.clear();
                    }
                    "tools" => {
                        replacement
                            .capabilities
                            .get_mut(site_model(site))
                            .unwrap()
                            .supports_tools = false
                    }
                    "default" => {
                        replacement
                            .capabilities
                            .get_mut(site_model(site))
                            .unwrap()
                            .default_reasoning_effort = Some("low".to_string())
                    }
                    _ => unreachable!(),
                }
                state
                    .codebuddy_runtime
                    .insert_catalog(
                        runtime.scope.clone(),
                        replacement,
                        crate::infra::time::now_ms().min(i64::MAX as u128) as i64,
                    )
                    .await;
                let mut usage = StreamUsageAccumulator::default();
                let result = super::send_codebuddy_generation(
                    &state,
                    execution,
                    &runtime,
                    &generation.payload,
                    None,
                    None,
                    &mut usage,
                    (None, None),
                )
                .await;
                assert_eq!(fixture.count(&fixture.generation_requests), 0,
                    "an old prepared {change} grant reached the upstream: {product:?}/{site:?}/{app:?}");
                match result {
                    Err(CodeBuddyForwardAttemptError::Proxy(error)) => {
                        assert_eq!(error.status, StatusCode::CONFLICT)
                    }
                    _ => panic!("catalog replacement must reject the old prepared request"),
                }
                assert_eq!(fixture.count(&fixture.refresh_requests), 0);
                if change == "default" {
                    let fresh = codebuddy_provider::prepare_runtime(&state, execution, &bound)
                        .await
                        .unwrap();
                    let generation =
                        codebuddy_provider::prepare_generation(&fresh, &canonical, None).unwrap();
                    assert_eq!(generation.payload["reasoning_effort"], "low");
                    let result = super::send_codebuddy_generation(
                        &state,
                        execution,
                        &fresh,
                        &generation.payload,
                        None,
                        None,
                        &mut usage,
                        (None, None),
                    )
                    .await;
                    assert!(
                        result.is_ok(),
                        "a newly prepared current snapshot must remain usable"
                    );
                    assert_eq!(fixture.count(&fixture.generation_requests), 1);
                    assert_eq!(
                        fixture.generation_observations()[0].body["reasoning_effort"],
                        "low"
                    );
                }
                server.abort();
            }
        }
    }
}

#[test]
fn buddy_r6_prepared_empty_catalog_is_fenced_before_native_send() {
    run_codebuddy_async_test(buddy_r6_prepared_catalog_change_sends_no_generation(
        "empty",
    ));
}

#[test]
fn buddy_r6_prepared_tool_permission_is_fenced_before_native_send() {
    run_codebuddy_async_test(buddy_r6_prepared_catalog_change_sends_no_generation(
        "tools",
    ));
}

#[test]
fn buddy_r6_prepared_default_change_is_fenced_before_native_send() {
    run_codebuddy_async_test(buddy_r6_prepared_catalog_change_sends_no_generation(
        "default",
    ));
}

#[test]
fn buddy_conversation_ignores_client_request_id_and_prefers_bound_session() {
    let mut headers = HeaderMap::new();
    headers.insert("x-client-request-id", "nonce".parse().unwrap());
    assert!(super::buddy_session_id(&headers, b"{}").is_none());
    headers.insert("session-id", "thread-a".parse().unwrap());
    assert_eq!(
        super::buddy_session_id(&headers, b"{}").as_deref(),
        Some("thread-a")
    );
    let body = br#"{"prompt_cache_key":"body-session"}"#;
    assert_eq!(
        super::buddy_session_id(&headers, body).as_deref(),
        Some("body-session")
    );
    headers.insert("x-tokenswitch-session-id", "explicit".parse().unwrap());
    assert_eq!(
        super::buddy_session_id(&headers, body).as_deref(),
        Some("explicit")
    );
}

#[test]
fn buddy_cooldown_is_per_principal_and_model_and_fences_prepared_sends() {
    run_codebuddy_async_test(async {
        let site = CodeBuddySite::Cn;
        let (address, fixture, server) =
            spawn_codebuddy_upstream(site, vec![CodeBuddyGenerationReply::Success]).await;
        let state = codebuddy_test_state("buddy-cooldown");
        let (id, _) = install_buddy_provider(
            &state,
            ProviderType::WorkBuddyOAuth,
            "cooldown",
            AppKind::Codex,
            site,
            &format!("http://{address}"),
        )
        .await;
        let attempt = codebuddy_core03_attempt(&state, ProxyRoute::CodexResponses, &id).await;
        let execution = attempt.execution.as_ref().unwrap();
        let bound = codebuddy_provider::bound_account_identity(execution).unwrap();
        let mut runtime = codebuddy_provider::prepare_runtime(&state, execution, &bound)
            .await
            .unwrap();
        let original = runtime.conversation_scope();
        let mut clone = runtime.clone();
        clone.token_refresh_generation += 1;
        assert_eq!(original, clone.conversation_scope());
        for change in 0..6 {
            let mut other = runtime.clone();
            match change {
                0 => other.provider_type = ProviderType::CodeBuddyOAuth,
                1 => other.profile.site = CodeBuddySite::Intl,
                2 => other.account_id.push('x'),
                3 => other.auth_identity_generation += 1,
                4 => other.account_incarnation += 1,
                _ => other.profile.uid.push('x'),
            }
            assert_ne!(original, other.conversation_scope());
        }
        let catalog = crate::proxy::codebuddy_runtime::parse_buddy_model_catalog(
            &json!({"models":[
                {"id":"default","supportsReasoning":false},{"id":"hy3","supportsReasoning":false}
            ]}),
            runtime.provider_type,
            site,
        )
        .unwrap();
        let cache = &state.codebuddy_runtime;
        let fresh = cache
            .insert_catalog(
                runtime.scope.clone(),
                catalog,
                crate::infra::time::now_ms() as i64,
            )
            .await;
        let bind = |instance| {
            cache.with_activity(
                fresh.clone(),
                runtime.provider_type,
                &runtime.profile,
                &runtime.account_id,
                runtime.auth_identity_generation,
                instance,
            )
        };
        runtime.catalog = bind(runtime.account_incarnation);
        let canonical = codebuddy_provider::CanonicalRequest {
            requested_model: "auto".into(),
            body: json!({"messages":[{"role":"user","content":"test"}]}),
        };
        let prepared = codebuddy_provider::prepare_generation(&runtime, &canonical, None).unwrap();
        assert_eq!(prepared.model_id, "default");
        use crate::proxy::codebuddy::CodeBuddyUpstreamError as Error;
        let started = std::time::Instant::now();
        let mut error = Error::from_status_body(429, br#"{"code":6004}"#);
        error.retry_after_seconds = Some(90);
        runtime.observe_generation(
            "default",
            std::time::Instant::now(),
            "before_commit",
            Some(&error),
        );
        runtime.observe_generation("default", started, "aggregate", None);
        assert_eq!(
            runtime.catalog.observation("default").unwrap().outcome,
            "rate_limited"
        );
        assert!(bind(runtime.account_incarnation + 1)
            .cooldown("default")
            .is_none());
        assert!(bind(runtime.account_incarnation)
            .cooldown("default")
            .is_some());
        let mut usage = StreamUsageAccumulator::default();
        let result = super::send_codebuddy_generation(
            &state,
            execution,
            &runtime,
            &prepared.payload,
            None,
            None,
            &mut usage,
            (None, None),
        )
        .await;
        assert!(
            matches!(result,Err(CodeBuddyForwardAttemptError::Proxy(e)) if e.status==StatusCode::TOO_MANY_REQUESTS && e.retry_after_seconds().is_some())
        );
        assert_eq!(fixture.count(&fixture.generation_requests), 0);
        assert_eq!(
            codebuddy_provider::prepare_generation(&runtime, &canonical, None)
                .unwrap()
                .model_id,
            "hy3"
        );
        for (body, expected) in [
            (br#"{"code":11133}"#.as_slice(), "permission_denied"),
            (br#"{"code":11140}"#, "generation_restricted"),
        ] {
            runtime.observe_generation(
                "hy3",
                std::time::Instant::now(),
                "stream",
                Some(&Error::from_status_body(403, body)),
            );
            assert!(runtime.catalog.cooldown("hy3").is_none());
            assert_eq!(
                runtime.catalog.observation("hy3").unwrap().outcome,
                expected
            );
        }
        runtime.observe_generation(
            "hy3",
            std::time::Instant::now(),
            "stream",
            Some(&Error::from_status_body(403, br#"{"code":11102}"#)),
        );
        assert!(cache
            .catalog(&runtime.scope, crate::infra::time::now_ms() as i64)
            .await
            .is_none());
        assert!(codebuddy_provider::prepare_generation(&runtime, &canonical, None).is_err());
        runtime.observe_generation(
            "default",
            std::time::Instant::now(),
            "stream",
            Some(&Error::from_status_body(429, br#"{"scope":"account"}"#)),
        );
        assert!(runtime.catalog.cooldown("other").is_some());
        assert!(bind(runtime.account_incarnation + 1)
            .cooldown("other")
            .is_none());
        server.abort();
    });
}
