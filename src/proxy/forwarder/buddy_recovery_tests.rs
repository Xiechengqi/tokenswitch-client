#[test]
fn buddy_plain_requests_never_replay_generation_evidence_on_401() {
    run_codebuddy_async_test(async {
        for product in [ProviderType::WorkBuddyOAuth, ProviderType::CodeBuddyOAuth] {
            for route in [
                ProxyRoute::ClaudeMessages,
                ProxyRoute::CodexChatCompletions,
                ProxyRoute::CodexResponses,
            ] {
                for reply in [
                    CodeBuddyGenerationReply::Value(WorkBuddyValueReply::HttpAuthOutput),
                    CodeBuddyGenerationReply::HttpUnauthorizedWithUsage,
                ] {
                    let (address, fixture, server) =
                        spawn_codebuddy_upstream(CodeBuddySite::Cn, vec![reply]).await;
                    let state = codebuddy_test_state("buddy-plain-401");
                    let (id, _) = install_buddy_provider(
                        &state,
                        product,
                        "plain401",
                        route.app(),
                        CodeBuddySite::Cn,
                        &format!("http://{address}"),
                    )
                    .await;
                    install_codebuddy_share(
                        &state,
                        "plain-share",
                        route.app(),
                        &id,
                        "owner@example.com",
                    )
                    .await;
                    for (index, stream) in [false, true].into_iter().enumerate() {
                        let body = if route == ProxyRoute::CodexChatCompletions {
                            Bytes::from(json!({"model":"auto","messages":[{"role":"user","content":"hi"}],"stream":stream}).to_string())
                        } else {
                            surface_request(route.app(), stream).2
                        };
                        let error = super::forward_for_test_surface(
                            state.clone(),
                            route,
                            id.clone(),
                            None,
                            codebuddy_headers("plain-share", "owner@example.com", "session"),
                            body,
                        )
                        .await
                        .unwrap_err();
                        assert_eq!(error.status, StatusCode::UNAUTHORIZED);
                        assert_eq!(fixture.count(&fixture.generation_requests), index + 1);
                        assert_eq!(fixture.count(&fixture.refresh_requests), 0);
                    }
                    server.abort();
                }
            }
        }
    });
}

#[test]
fn buddy_missing_conversation_and_multiple_candidates_fail_before_generation() {
    run_codebuddy_async_test(async {
        for product in [ProviderType::WorkBuddyOAuth, ProviderType::CodeBuddyOAuth] {
            let (address, fixture, server) = spawn_codebuddy_upstream(
                CodeBuddySite::Intl,
                vec![CodeBuddyGenerationReply::Success],
            )
            .await;
            let state = codebuddy_test_state("buddy-response-parent");
            let (id, _) = install_buddy_provider(
                &state,
                product,
                "parent",
                AppKind::Codex,
                CodeBuddySite::Intl,
                &format!("http://{address}"),
            )
            .await;
            install_codebuddy_share(
                &state,
                "parent-share",
                AppKind::Codex,
                &id,
                "owner@example.com",
            )
            .await;
            for stream in [false, true] {
                for (key, value) in [
                    ("previous_response_id", json!("resp-1")),
                    ("conversation", json!({"id":"conv-1"})),
                    ("conversation", json!("conv-2")),
                    ("input", json!([{"type":"item_reference","id":"remote"}])),
                    ("n", json!(2)),
                ] {
                    let body = json!({"model":"auto","input":"next","stream":stream,(key):value});
                    let error = super::forward_for_test_surface(
                        state.clone(),
                        ProxyRoute::CodexResponses,
                        id.clone(),
                        None,
                        codebuddy_headers("parent-share", "owner@example.com", "session"),
                        Bytes::from(body.to_string()),
                    )
                    .await
                    .unwrap_err();
                    assert_eq!(error.status, StatusCode::BAD_REQUEST);
                    assert!(error.message.contains(key));
                }
            }
            assert_eq!(fixture.count(&fixture.generation_requests), 0);
            assert_eq!(fixture.count(&fixture.refresh_requests), 0);
            server.abort();
        }
    });
}

#[test]
fn buddy_bound_catalog_invalid_response_revokes_stale_and_prepared_leases() {
    run_codebuddy_async_test(async {
        for (bad, unavailable) in [
            (json!({"models":"bad"}), false),
            (json!({"models":[{"id":"unreviewed"}]}), false),
            (json!({"code":0,"error":{"code":11128}}), true),
        ] {
            let (address, fixture, server) = spawn_codebuddy_upstream(
                CodeBuddySite::Cn,
                vec![CodeBuddyGenerationReply::Success],
            )
            .await;
            let state = codebuddy_test_state("buddy-catalog-failure");
            let (id, _) = install_codebuddy_provider(
                &state,
                "catalog-failure",
                AppKind::Codex,
                CodeBuddySite::Cn,
                &format!("http://{address}"),
            )
            .await;
            let attempt = codebuddy_core03_attempt(&state, ProxyRoute::CodexResponses, &id).await;
            let execution = attempt.execution.as_ref().unwrap();
            let bound = codebuddy_provider::bound_account_identity(execution).unwrap();
            let prepare = || codebuddy_provider::prepare_runtime(&state, execution, &bound);
            let old = prepare().await.unwrap();
            state.codebuddy_runtime.mark_catalog_stale(&old.scope).await;
            fixture.config_unavailable.store(true, Ordering::SeqCst);
            *fixture.catalog_override.lock().unwrap() = Some(json!({}));
            let stale = prepare().await.unwrap();
            assert!(stale.catalog.stale);
            fixture
                .config_unavailable
                .store(unavailable, Ordering::SeqCst);
            *fixture.catalog_override.lock().unwrap() = Some(bad);
            assert!(prepare().await.is_err());
            assert!(!codebuddy_provider::runtime_is_current(&state, execution, &stale).await);
            fixture.config_unavailable.store(true, Ordering::SeqCst);
            *fixture.catalog_override.lock().unwrap() = Some(json!({}));
            assert!(prepare().await.is_err());
            assert_eq!(fixture.count(&fixture.generation_requests), 0);
            assert_eq!(fixture.count(&fixture.refresh_requests), 0);
            server.abort();
        }
    });
}

#[test]
fn buddy_late_rejection_never_rotates_the_replacement_token() {
    run_codebuddy_async_test(async {
        for product in [ProviderType::WorkBuddyOAuth, ProviderType::CodeBuddyOAuth] {
            let (address, fixture, server) = spawn_codebuddy_upstream(
                CodeBuddySite::Cn,
                vec![CodeBuddyGenerationReply::Success],
            )
            .await;
            let state = codebuddy_test_state("buddy-late-rejection");
            let (id, _) = install_buddy_provider(
                &state,
                product,
                "late",
                AppKind::Codex,
                CodeBuddySite::Cn,
                &format!("http://{address}"),
            )
            .await;
            let attempt = codebuddy_core03_attempt(&state, ProxyRoute::CodexResponses, &id).await;
            let execution = attempt.execution.as_ref().unwrap();
            let bound = codebuddy_provider::bound_account_identity(execution).unwrap();
            let old = codebuddy_provider::prepare_runtime(&state, execution, &bound)
                .await
                .unwrap();
            let rejected = crate::state::BuddyRejectedCredential {
                incarnation: old.account_incarnation,
                token_generation: old.token_refresh_generation,
            };
            let recover = |credential| {
                state.refresh_rejected_buddy_credential(
                    product,
                    &bound.account_id,
                    bound.auth_identity_generation,
                    credential,
                )
            };
            recover(rejected).await.unwrap();
            recover(rejected).await.unwrap();
            assert!(recover(crate::state::BuddyRejectedCredential {
                incarnation: rejected.incarnation + 1,
                ..rejected
            })
            .await
            .is_err());
            assert_eq!(fixture.count(&fixture.refresh_requests), 1);
            server.abort();
        }
    });
}
