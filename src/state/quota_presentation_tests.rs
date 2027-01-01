mod quota_presentation {
    use super::*;

    const ID: &str = "claude-quota";
    const PROVIDER: &str = "claude-provider";

    async fn fixture() -> ServerState {
        let state = test_state();
        state
            .mutate_accounts_immediate(|store| {
                store.upsert(
                    serde_json::from_value(json!({
                        "id":ID, "providerType":"claude_oauth", "accessToken":"fixture",
                        "tokenType":"Bearer", "expiresAt":now_ms_i64()+86_400_000,
                        "profile":{"accountUUID":"claude-quota-fixture"},
                        "quota":{"success":true,"tiers":[{"name":"seven_day","utilization":0.25}]}
                    }))
                    .unwrap(),
                )
            })
            .await
            .unwrap();
        let mut provider = active_codex_test_provider(PROVIDER, ID);
        let meta = provider.meta.as_mut().unwrap();
        meta.provider_type = Some("claude_oauth".into());
        meta.auth_binding.as_mut().unwrap().auth_provider = Some("claude_oauth".into());
        state
            .upsert_provider_command(
                AppKind::Claude,
                provider,
                Some(
                    crate::domain::providers::registry::ProfileId::parse("claude.official_oauth")
                        .unwrap(),
                ),
                None,
                None,
                BTreeMap::new(),
            )
            .await
            .unwrap()
            .unwrap();
        let mut input = router_sync_share_input(ID, PROVIDER);
        input.app = AppKind::Claude;
        input.provider_type = ProviderType::ClaudeOAuth;
        input.enabled = Some(false);
        input.status = Some("paused".into());
        input.bindings = vec![ShareBinding {
            app: AppKind::Claude,
            provider_id: PROVIDER.into(),
            provider_type: ProviderType::ClaudeOAuth,
        }];
        state
            .mutate_shares_immediate(|shares| shares.upsert(input))
            .await
            .unwrap()
            .unwrap();
        state
    }

    async fn change(state: &ServerState, used: f64, blocked: bool) -> (Account, Account) {
        state
            .mutate_accounts_immediate(|accounts| {
                let account = &mut accounts.accounts[0];
                let before = account.clone();
                let tier = &mut account.quota.as_mut().unwrap().tiers[0];
                tier.utilization = Some(used);
                tier.resets_at = Some(now_ms_i64() + 86_400_000);
                account.rate_limited_until = blocked.then(|| now_ms_i64() + 60_000);
                (before, account.clone())
            })
            .await
            .unwrap()
    }

    async fn share(state: &ServerState) -> Share {
        state.shares.read().await.get(ID).cloned().unwrap()
    }

    fn check_quota(value: &Value, percent: f64) {
        for runtime in [&value["upstreamProvider"], &value["appRuntimes"]["claude"]] {
            let tier = &runtime["quota"]["tiers"][0];
            assert_eq!(tier["utilization"], percent);
            assert!(tier["resetsAt"].is_string());
        }
    }

    #[tokio::test]
    async fn claude_header_projection_keeps_revision_but_usage_block_bumps_it() {
        let state = fixture().await;
        let initial = share(&state).await;
        let mut events = state.subscribe_events();
        let (_, after) = change(&state, 0.5, false).await;
        state.publish_claude_quota_projection_change(after);
        tokio::time::timeout(Duration::from_secs(3), async {
            while events.recv().await.unwrap().event_type != "share.changed" {}
        })
        .await
        .unwrap();
        let updated = share(&state).await;
        assert_eq!(updated.config_revision, initial.config_revision);
        check_quota(updated.runtime_snapshot.as_ref().unwrap(), 50.0);

        let (before, blocked) = change(&state, 0.75, true).await;
        assert!(state
            .refresh_account_runtime_metadata_if_changed(&before, &blocked)
            .await
            .unwrap());
        assert!(share(&state).await.config_revision > updated.config_revision);
    }

    #[tokio::test]
    async fn equal_revision_claude_quota_retries_after_disconnect_failure_and_restart() {
        use futures_util::FutureExt as _;
        let (tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
        let fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reject = fail.clone();
        let app = Router::new()
            .route("/v1/shares/prune", post(|| async { Json(json!({"ok":true})) }))
            .route("/v1/shares/descriptor-batch-sync", post(move |Json(request): Json<Value>| {
                let descriptor = request["ops"][0]["share"].clone();
                tx.send(descriptor.clone()).unwrap();
                let fail = reject.load(AtomicOrdering::SeqCst);
                async move {
                    if fail {
                        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"message":"offline"})));
                    }
                    (StatusCode::OK, Json(json!({"ok":true,"acks":[{
                        "shareId":ID,"applied":true,"descriptorGeneration":descriptor["descriptorGeneration"],
                        "descriptorFingerprint":descriptor["descriptorFingerprint"]
                    }]})))
                }
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        // Establish the first ACK after startup has bound the capacity pool.
        let state = fixture().await;
        let dir = state.config_dir.clone();
        drop(state);
        let mut state = test_state_at(dir);
        configure_registered_test_router(&state, &url, "quota-client").await;
        sync_one_share_to_router(&state, ID).await.unwrap();
        let initial = sent.try_recv().unwrap();
        for (used, restart) in [(0.5, false), (0.75, true)] {
            state
                .tunnels
                .stop(&tunnel::client_tunnel_key(), "retrying")
                .await;
            assert!(!client_control_tunnel_ready(&state).await);
            let _ = state.router_share_sync_wakeup.notified().now_or_never();
            let (before, after) = change(&state, used, false).await;
            assert!(state
                .refresh_account_runtime_metadata_if_changed(&before, &after)
                .await
                .unwrap());
            tokio::time::timeout(
                Duration::from_secs(3),
                state.router_share_sync_wakeup.notified(),
            )
            .await
            .unwrap();
            run_periodic_share_sync_retry_once(&state).await;
            assert!(sent.try_recv().is_err());
            let updated = share(&state).await;
            assert_eq!(updated.config_revision, initial["configRevision"]);
            assert_eq!(updated.router_synced_revision, updated.config_revision);
            check_quota(updated.runtime_snapshot.as_ref().unwrap(), used * 100.0);
            if restart {
                let dir = state.config_dir.clone();
                drop(state);
                state = test_state_at(dir);
                restore_enabled_share_tunnels(&state, "startup_restore").await;
            }
            let spec =
                client_tunnel_spec_id(&state, &tunnel::local_forward_addr(state.bind_addr)).await;
            state.tunnels.mock_active_client_tunnel(spec).await;
            if !restart {
                fail.store(true, AtomicOrdering::SeqCst);
                run_periodic_share_sync_retry_once(&state).await;
                fail.store(false, AtomicOrdering::SeqCst);
                check_quota(&sent.try_recv().unwrap(), used * 100.0);
                // Backfill and ordinary retries can run in the same pass.
                while let Ok(attempt) = sent.try_recv() {
                    check_quota(&attempt, used * 100.0);
                }
                assert!(share(&state).await.router_last_sync_error.is_some());
            }
            run_periodic_share_sync_retry_once(&state).await;
            let saved = sent.try_recv().unwrap();
            for key in [
                "configRevision",
                "descriptorGeneration",
                "descriptorFingerprint",
            ] {
                assert_eq!(saved[key], initial[key], "{key}");
            }
            check_quota(&saved, used * 100.0);
            assert!(share(&state).await.router_last_sync_error.is_none());
            run_periodic_share_sync_retry_once(&state).await;
            assert!(sent.try_recv().is_err());
        }
        server.abort();
    }
}
