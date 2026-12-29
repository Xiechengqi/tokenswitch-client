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
                    CodeBuddyGenerationReply::Value(WorkBuddyValueReply::HttpAuthCredit),
                    CodeBuddyGenerationReply::Value(WorkBuddyValueReply::HttpAuthSsePreamble),
                    CodeBuddyGenerationReply::Value(WorkBuddyValueReply::ChoiceFailureWithUsage),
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
                        let failed_choice = matches!(
                            reply,
                            CodeBuddyGenerationReply::Value(
                                WorkBuddyValueReply::ChoiceFailureWithUsage
                            )
                        );
                        assert_eq!(
                            error.status,
                            if failed_choice {
                                StatusCode::BAD_REQUEST
                            } else {
                                StatusCode::UNAUTHORIZED
                            }
                        );
                        let usage = state.usage_snapshot().await;
                        let log = usage.logs.last().unwrap();
                        if failed_choice {
                            assert_eq!(log.credit_usage, Some(0.75));
                            assert_eq!(log.total_tokens, Some(3));
                        } else if matches!(
                            reply,
                            CodeBuddyGenerationReply::Value(
                                WorkBuddyValueReply::HttpAuthCredit
                                    | WorkBuddyValueReply::HttpAuthSsePreamble
                            )
                        ) {
                            assert_eq!(log.credit_usage, Some(0.25));
                        }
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
fn buddy_bad_usage_tails_keep_the_original_rejection_and_observed_credit() {
    run_codebuddy_async_test(async {
        for (tail, malformed) in [
            ("", false),
            ("data: [DONE]\n\n", false),
            ("data: {\"usage\":", true),
            ("data: {\"usage\":\n\n", true),
            ("data: [DONE]\n\ndata: {\"credit\":1}\n\n", true),
            (
                "data: {\"choices\":[{\"delta\":{\"content\":\"discard\"}}]}\n\n",
                true,
            ),
        ] {
            let mut decoder = crate::proxy::codebuddy::CodeBuddySseDecoder::default();
            decoder.enable_value_usage();
            let mut chunks =
                futures_util::stream::iter([Ok(Bytes::from_static(tail.as_bytes()))]).boxed();
            let error = super::decode_buddy_chunk(
                &mut decoder,
                &mut chunks,
                Bytes::from_static(b"data: {\"error\":{\"code\":11152},\"credit\":0.25}\n\n"),
            )
            .await
            .unwrap_err();
            let crate::proxy::codebuddy::CodeBuddySseDecodeError::Upstream(error) = error else {
                panic!("lost original Buddy rejection");
            };
            assert_eq!(error.code, Some(11152));
            assert!(!decoder.is_terminal());
            let observation = decoder.take_value_usage().unwrap().finish_with_status();
            assert_eq!(observation.parse_error, malformed);
            assert_eq!(observation.usage.credit_usage, Some(0.25));
            assert_eq!(observation.streamed_text_bytes, 0);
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
                    if key == "previous_response_id" {
                        assert_eq!(error.status, StatusCode::CONFLICT);
                        assert_eq!(error.error_code(), "previous_response_not_found");
                    } else {
                        assert_eq!(error.status, StatusCode::BAD_REQUEST);
                    }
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
