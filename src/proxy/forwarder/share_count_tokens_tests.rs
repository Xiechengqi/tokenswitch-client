mod share_count_tokens {
    use super::*;
    use crate::domain::sharing::router_contract::{ShareTokenPeriod, ShareUserGrant};

    const SHARE: &str = "weekly";
    const USER: &str = "buyer@example.test";

    async fn weekly_claude(endpoint: String, limit: u64) -> ServerState {
        let state = signed_wire_test_state("weekly").await;
        record_share_router_capabilities(&state, 9, &["accountResetV1", "marketTrialV1"]).await;
        let provider = install_claude_oauth_forwarder_test_provider(&state, SHARE, endpoint).await;
        let now = chrono::Utc::now();
        state
            .mutate_accounts_immediate(|accounts| {
                let account = &mut accounts.accounts[0];
                account.quota_refreshed_at = Some(now.timestamp_millis());
                account.quota = Some(
                    serde_json::from_value(json!({
                        "success":true, "extraUsage":{"raw":{"seven_day":{
                            "resets_at":(now + chrono::Duration::days(5)).to_rfc3339()
                        }}}
                    }))
                    .unwrap(),
                );
            })
            .await
            .unwrap();
        let mut share =
            bound_test_share(SHARE, AppKind::Claude, ProviderType::ClaudeOAuth, &provider);
        share.tunnel_subdomain = Some(SHARE.into());
        let mut grant = ShareUserGrant {
            email: USER.into(),
            role: "shareto".into(),
            active: true,
            ..Default::default()
        };
        grant.policy.token_period = ShareTokenPeriod::AccountReset;
        grant.policy.token_limit = Some(limit);
        share.user_grants.insert(USER.into(), grant);
        state
            .mutate_shares_immediate(move |s| s.shares.push(share))
            .await
            .unwrap();
        state.refresh_share_account_quota(SHARE).await.unwrap();
        assert!(
            state.shares.read().await.get(SHARE).unwrap().user_grants[USER]
                .usage_quota
                .is_some()
        );
        state
    }

    async fn restart(state: ServerState) -> ServerState {
        state.drain_usage_finalizers().await;
        let dir = state.config_dir.clone();
        drop(state);
        let state = forwarder_test_state_at(dir);
        record_share_router_capabilities(&state, 9, &["accountResetV1", "marketTrialV1"]).await;
        state
    }

    // Same admission and concurrency permit as /v1/messages, before selecting an upstream.
    async fn admit_messages(state: &ServerState) -> Result<(), ShareInvocationRejection> {
        state
            .validate_and_acquire_share_invocation_with_value_text(
                SHARE,
                AppKind::Claude,
                Some(USER),
                current_time_ms() as i64,
                true,
            )
            .await
            .map(drop)
    }

    async fn preview(state: &ServerState) -> Value {
        let revision = state
            .shares
            .read()
            .await
            .get(SHARE)
            .unwrap()
            .config_revision;
        state
            .read_share_account_reset(SHARE, revision, Some(Default::default()))
            .await
            .unwrap()
    }

    pub(super) async fn usage_count(state: &ServerState) -> usize {
        state
            .query_usage(|usage| {
                let mut count = 0;
                usage.visit_logs(&Default::default(), |_| {
                    count += 1;
                    Ok(())
                })?;
                Ok(count)
            })
            .await
            .unwrap()
    }

    async fn count_claude(state: &ServerState) -> Response {
        codex_wire_post_as(
            state,
            SHARE,
            USER,
            "/v1/messages/count_tokens",
            json!({"model":"claude-sonnet-4-6","messages":[{"role":"user","content":"count"}]}),
            &[],
        )
        .await
    }

    #[tokio::test]
    async fn claude_count_tokens_then_restart_keeps_weekly_messages_open_without_usage() {
        let (endpoint, calls, server) = r5_timing_protocol_fixture().await;
        let state = weekly_claude(endpoint, 100).await;
        let before = usage_count(&state).await;
        let response = count_claude(&state).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["input_tokens"],
            0
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        server.abort();
        let after = usage_count(&state).await;
        let state = restart(state).await;
        admit_messages(&state).await.unwrap();
        let result = preview(&state).await;
        assert_eq!(result["complete"], true);
        assert_eq!(result["diagnostics"]["pendingRequests"], 0);
        assert_eq!(after, before);
        assert_eq!(usage_count(&state).await, before);
    }

    async fn open_request(state: &ServerState, id: &str) {
        admit_messages(state).await.unwrap();
        let mut context = UsageLogContext {
            request_id: Some(id.into()),
            share_id: Some(SHARE.into()),
            user_email: Some(USER.into()),
            ..Default::default()
        };
        state
            .begin_share_quota_usage(AppKind::Claude, &mut context)
            .await
            .unwrap();
        assert!(context.quota_attribution.is_some());
        let id = id.to_owned();
        let log = state
            .query_usage(move |usage| usage.find_request(&id))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(log.usage_state, UsageState::Pending);
    }

    async fn settle(state: &ServerState, id: &str, tokens: u64) {
        state
            .update_usage_log(id, |log| {
                log.usage_revision += 1;
                log.usage_state = UsageState::Observed;
                log.outcome = UsageOutcome::Success;
                log.failure_kind = None;
                log.status_code = 200;
                log.total_tokens = Some(tokens);
            })
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn interrupted_weekly_request_keeps_messages_open_and_counts_late_usage() {
        let state = weekly_claude("http://127.0.0.1:9".into(), 100).await;
        open_request(&state, "known").await;
        settle(&state, "known", 37).await;
        open_request(&state, "crashed").await;
        let running = preview(&state).await;
        assert_eq!(running["diagnostics"]["pendingRequests"], 0);
        let running_row = running["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["email"] == USER)
            .unwrap();
        assert_eq!(running_row["expectedTokens"], 37);
        let state = restart(state).await;
        admit_messages(&state).await.unwrap();
        let result = preview(&state).await;
        assert_eq!(result["diagnostics"]["pendingRequests"], 1);
        assert_eq!(result["complete"], true);
        let row = result["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["email"] == USER)
            .unwrap();
        assert_eq!(row["expectedTokens"], 37);
        assert!(row["reason"].is_null(), "{row}");
        {
            let usage = state.usage.read().await;
            let shares = state.shares.read().await;
            let grant = &shares.get(SHARE).unwrap().user_grants[USER];
            let cycle = grant.account_quota_cycle.as_ref().unwrap();
            assert_eq!(
                grant.usage_quota.as_ref().unwrap().effective_tokens_used,
                37
            );
            shares
                .validate_account_reset_configuration(SHARE, &usage, Some(cycle))
                .unwrap();
        }
        settle(&state, "crashed", 63).await;
        assert_eq!(
            admit_messages(&state).await.unwrap_err().reason,
            ShareRejectReason::UserExhausted
        );
        assert_eq!(preview(&state).await["diagnostics"]["pendingRequests"], 0);
    }

    #[tokio::test]
    async fn restart_preserves_exhausted_weekly_limit_with_an_unsettled_request() {
        let state = weekly_claude("http://127.0.0.1:9".into(), 100).await;
        open_request(&state, "known").await;
        open_request(&state, "crashed").await;
        settle(&state, "known", 100).await;
        let state = restart(state).await;
        assert_eq!(
            admit_messages(&state).await.unwrap_err().reason,
            ShareRejectReason::UserExhausted
        );
        assert_eq!(preview(&state).await["diagnostics"]["pendingRequests"], 1);
    }

    async fn install_trial(state: &ServerState, app: AppKind, kind: ProviderType, provider: &str) {
        use crate::domain::sharing::router_contract::ShareGrantManager;
        record_share_router_capabilities(state, 9, &["marketTrialV1"]).await;
        let mut share = bound_test_share(SHARE, app, kind, provider);
        share.tunnel_subdomain = Some(SHARE.into());
        share.user_grants.insert(
            USER.into(),
            ShareUserGrant {
                email: USER.into(),
                role: "shareto".into(),
                active: true,
                manager: ShareGrantManager::RouterShareMarket,
                entitlement_id: Some("trial".into()),
                ..Default::default()
            },
        );
        share.market_entitlements.insert(
            "trial".into(),
            serde_json::from_value(json!({
                "trialScopeId":"trial", "email":USER, "phase":"trial", "active":true,
                "trialTokenAllowance":100, "trialTokenLimit":100, "trialTokensUsed":0,
                "usageRevision":0, "appliedAtMs":1
            }))
            .unwrap(),
        );
        state
            .mutate_shares_immediate(move |s| s.shares.push(share))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn claude_and_gemini_counts_never_open_trial_receipts_or_log_errors() {
        for (app, kind, profile) in [
            (
                AppKind::Claude,
                ProviderType::Claude,
                "claude.anthropic_api_key",
            ),
            (
                AppKind::Gemini,
                ProviderType::Gemini,
                "gemini.google_api_key",
            ),
        ] {
            for code in [200, 400, 401, 429, 0] {
                let calls = Arc::new(AtomicUsize::new(0));
                let seen = calls.clone();
                let upstream = axum::Router::new().fallback(move || {
                    seen.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if code == 0 {
                            return Response::new(Body::from_stream(futures_util::stream::once(
                                async {
                                    Err::<Bytes, _>(std::io::Error::from(
                                        std::io::ErrorKind::ConnectionReset,
                                    ))
                                },
                            )));
                        }
                        let body = match (code, app) {
                            (200, AppKind::Claude) => json!({"input_tokens":7}),
                            (200, _) => json!({"totalTokens":7}),
                            _ => json!({"error":{"message":"fixture error"}}),
                        };
                        Response::builder()
                            .status(code)
                            .header(CONTENT_TYPE, "application/json")
                            .body(Body::from(body.to_string()))
                            .unwrap()
                    }
                });
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let endpoint = format!("http://{}", listener.local_addr().unwrap());
                let server =
                    tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
                let state = signed_wire_test_state("trial-count").await;
                let provider =
                    install_static_timing_provider(&state, kind, app, profile, &endpoint).await;
                // The timing fixture only installs an in-memory S1 store. SQLite needs
                // the Provider before the Share, and the writer seals the API key itself.
                let mut providers = state.providers_snapshot().await;
                providers.promote_to_s2(&state.config_dir).unwrap();
                let providers = providers.materialized_clone().unwrap();
                state
                    .mutate_providers_immediate(move |store| *store = providers)
                    .await
                    .unwrap();
                state
                    .override_provider_runtime_endpoint_for_test(app, &provider, endpoint)
                    .await
                    .unwrap();
                install_trial(&state, app, kind, &provider).await;
                let before = usage_count(&state).await;
                let response = if app == AppKind::Claude {
                    count_claude(&state).await
                } else {
                    codex_wire_post_as(
                        &state,
                        SHARE,
                        USER,
                        "/v1beta/models/fixture-model:countTokens",
                        json!({"contents":[{"parts":[{"text":"count"}]}]}),
                        &[],
                    )
                    .await
                };
                let status = response.status();
                let body = axum::body::to_bytes(response.into_body(), 8192)
                    .await
                    .unwrap();
                assert!(calls.load(Ordering::SeqCst) > 0, "{app:?} {code} {body:?}");
                if code == 0 {
                    assert!(status.is_server_error());
                } else {
                    assert_eq!(status.as_u16(), code);
                }
                if code == 200 {
                    let key = if app == AppKind::Claude {
                        "input_tokens"
                    } else {
                        "totalTokens"
                    };
                    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()[key], 7);
                }
                state.drain_usage_finalizers().await;
                assert_eq!(usage_count(&state).await, before, "{app:?} {code}");
                let shares = state.shares.read().await;
                let share = shares.get(SHARE).unwrap();
                assert!(share.market_requests.is_empty(), "{app:?} {code}");
                assert_eq!(share.user_grants[USER].usage.lifetime.requests_count, 0);
                server.abort();
            }
        }
    }
}
