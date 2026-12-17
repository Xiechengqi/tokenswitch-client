#[tokio::test]
async fn antigravity_retirement_migrates_file_and_sqlite_stores_and_old_backups() {
    for committed in [false, true] {
        verify_antigravity_upgrade(committed).await;
    }
}

async fn verify_antigravity_upgrade(committed: bool) {
    let initial = test_state_with_store_authority(IpAddr::V4(Ipv4Addr::LOCALHOST), committed);
    let app = app_router(initial.clone());
    let _ = setup_and_login(&app, &initial).await;
    configure_share_router_identity(&initial).await;
    let config_dir = initial.config_dir.clone();
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let kinds = [
        (ProviderType::AntigravityOAuth, "gemini.antigravity_oauth"),
        (ProviderType::AgyOAuth, "gemini.antigravity_cli"),
    ];
    for (kind, profile) in kinds {
        let id = kind.as_str();
        let mut input = test_account_input(id, kind);
        input.expires_at = Some(i64::MAX / 2);
        input.raw =
            Some(json!({"clientSecret":"retired-secret-fixture","projectId":"prior-project"}));
        initial
            .mutate_accounts_immediate(|accounts| {
                accounts.upsert(input);
            })
            .await
            .unwrap();
        let settings_config = json!({
            "baseUrl": origin,
            "env": {"GOOGLE_GEMINI_BASE_URL": origin},
            "modelCatalog": {"prior-model": {}}
        });
        let provider = Provider {
            id: id.into(),
            name: id.into(),
            category: None,
            settings_config,
            meta: Some(ProviderMeta {
                provider_type: Some(id.into()),
                auth_binding: Some(AuthBinding {
                    source: Some("managed_account".into()),
                    auth_provider: Some(id.into()),
                    account_id: Some(id.into()),
                    auth_identity_generation: Some(1),
                }),
                ..Default::default()
            }),
            extra: Default::default(),
        };
        initial
            .mutate_providers_immediate(move |providers| {
                providers.upsert_with_resource(
                    AppKind::Gemini,
                    provider,
                    ProviderResourceMetadata {
                        profile_id: Some(ProfileId::parse(profile).unwrap()),
                        profile_schema_revision: Some(if kind == ProviderType::AntigravityOAuth {
                            2
                        } else {
                            1
                        }),
                        revision: 3,
                        ..Default::default()
                    },
                );
            })
            .await
            .unwrap();
        initial
            .mutate_shares_immediate(|shares| {
                let mut input = test_share_input_for_app(id, AppKind::Gemini, id, kind);
                input.enabled = Some(true);
                input.status = Some("active".into());
                input.bindings = vec![ShareBinding {
                    app: AppKind::Gemini,
                    provider_id: id.into(),
                    provider_type: kind,
                }];
                shares.upsert(input).unwrap();
                shares.apply_capacity_pool_ids(&BTreeMap::from([(
                    id.into(),
                    format!("prior-pool-{id}"),
                )]));
                if kind == ProviderType::AntigravityOAuth {
                    // Old single-interface Shares recorded only the primary Provider.
                    shares
                        .shares
                        .iter_mut()
                        .find(|share| share.id == id)
                        .unwrap()
                        .bindings
                        .clear();
                }
            })
            .await
            .unwrap();
        let mut log = share_user_quota_log(id, "owner@example.com", 17);
        log.app = AppKind::Gemini;
        log.provider_type = kind;
        log.provider_id = id.into();
        log.account_ref = Some(id.into());
        log.profile_id = Some(profile.into());
        initial.push_usage_log(log).await.unwrap();
    }
    for (share_id, ordinary_id, retired_id, ordinary_enabled) in [
        ("mixed", "ordinary", "antigravity-mixed", true),
        (
            "mixed-disabled",
            "ordinary-disabled",
            "antigravity-disabled",
            false,
        ),
    ] {
        let ordinary = claude_api_key_test_provider(ordinary_id, &origin);
        initial
            .mutate_providers_immediate(move |providers| {
                providers.upsert(AppKind::Claude, ordinary);
                let mut stored = providers
                    .providers
                    .iter()
                    .find(|item| item.provider.id == "antigravity_oauth")
                    .unwrap()
                    .clone();
                stored.provider.id = retired_id.into();
                providers.upsert_with_resource(AppKind::Gemini, stored.provider, stored.resource);
            })
            .await
            .unwrap();
        initial
            .mutate_shares_immediate(|shares| {
                let mut mixed = test_share_input_for_app(
                    share_id,
                    AppKind::Gemini,
                    retired_id,
                    ProviderType::AntigravityOAuth,
                );
                mixed.bindings = vec![
                    ShareBinding {
                        app: AppKind::Gemini,
                        provider_id: retired_id.into(),
                        provider_type: ProviderType::AntigravityOAuth,
                    },
                    ShareBinding {
                        app: AppKind::Claude,
                        provider_id: ordinary_id.into(),
                        provider_type: ProviderType::Claude,
                    },
                ];
                mixed.enabled = Some(true);
                mixed.status = Some("active".into());
                if !ordinary_enabled {
                    mixed.enabled_apps = Some([AppKind::Gemini].into_iter().collect());
                }
                shares.upsert(mixed).unwrap();
            })
            .await
            .unwrap();
    }
    let backup = initial
        .create_consistent_backup(Some("retirement upgrade fixture".into()))
        .await
        .unwrap();
    initial
        .mutate_shares_immediate(|store| {
            let leased = store
                .shares
                .iter_mut()
                .find(|item| item.id == "agy_oauth")
                .unwrap();
            leased
                .pending_market_termination_acks
                .insert("revoke-ack".into(), "termination".into());
        })
        .await
        .unwrap();
    tokenswitch_client::state::stop_client_tunnel(&initial).await;
    let stopped = Arc::downgrade(&initial);
    drop(app);
    drop(initial);
    tokio::time::timeout(Duration::from_secs(5), async {
        while stopped.strong_count() != 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("old instance must release its data directory before restart");
    let state = load_test_state(IpAddr::V4(Ipv4Addr::LOCALHOST), config_dir);
    let app = app_router(state.clone());
    let token = login_test_admin(&app).await;
    // An older Router can still send a signed request to a Share retained
    // for settlement. Retirement must block it before any upstream access.
    let leased = state
        .mutate_shares(|store| store.get("agy_oauth").unwrap().clone())
        .await;
    assert!(leased
        .pending_market_termination_acks
        .contains_key("revoke-ack"));
    assert_eq!(leased.capacity_pool_id, "prior-pool-agy_oauth");
    let request = json_request(Method::GET, "/v1beta/models", Value::Null, None);
    let response = app
        .clone()
        .oneshot(router_ingress_request(request, Some("agy_oauth"), "agy_oauth").await)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::GONE);
    let in_flight = state
        .share_in_flight
        .try_acquire("agy_oauth", None)
        .unwrap();
    state
        .mutate_shares_immediate(|store| {
            let leased = store
                .shares
                .iter_mut()
                .find(|item| item.id == "agy_oauth")
                .unwrap();
            leased.pending_market_termination_acks.clear();
        })
        .await
        .unwrap();
    state.reload_persistent_stores().await.unwrap();
    assert!(
        state
            .mutate_shares(|store| store.get("agy_oauth").is_some())
            .await
    );
    drop(in_flight);
    tokenswitch_client::state::spawn_periodic_share_sync_retry(state.clone());
    state
        .record_share_invocation_result("mixed", None, 0, now_ms() as i64)
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while state.find_account_by_id("agy_oauth").await.is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("periodic cleanup should remove settled Antigravity records");
    assert_antigravity_migrated(&state, &kinds).await;
    for (kind, _) in kinds {
        let id = kind.as_str();
        for (path, payload) in [
            ("/api/accounts/login/start", json!({"providerType":id})),
            (
                "/api/accounts",
                json!({"providerType":id,"id":"unexpected","accessToken":"injected-token"}),
            ),
            (
                "/web-api/invoke/auth_start_login",
                json!({"authProvider":id}),
            ),
            (
                "/web-api/invoke/auth_submit_oauth_code",
                json!({"authProvider":id,"code":"expired-fixture-code"}),
            ),
            ("/web-api/invoke/auth_check_agy_project", json!({})),
            ("/web-api/invoke/auth_open_agy_project", json!({})),
        ] {
            let response = app
                .clone()
                .oneshot(json_request(Method::POST, path, payload, Some(&token)))
                .await
                .unwrap();
            let status = response.status();
            let body = json_body(response).await;
            assert_eq!(status, StatusCode::GONE, "{path}: {body}");
            assert!(
                body.to_string()
                    .contains("tokenswitch_antigravity_oauth_retired"),
                "{path}: {body}"
            );
        }
        let request = json_request(Method::GET, "/v1beta/models", Value::Null, None);
        let response = app
            .clone()
            .oneshot(router_ingress_request(request, Some(id), id).await)
            .await
            .unwrap();
        assert!(response.status().is_client_error());
    }
    state.restore_backup_command(backup.id).await.unwrap();
    assert_antigravity_migrated(&state, &kinds).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
}

async fn assert_antigravity_migrated(state: &ServerState, kinds: &[(ProviderType, &str)]) {
    let usage = state.usage_snapshot().await;
    assert_eq!(usage.logs.len(), 2);
    let providers = state.providers_snapshot().await;
    assert_eq!(providers.providers.len(), 2);
    assert!(providers
        .providers
        .iter()
        .all(|stored| stored.provider_type == ProviderType::Claude));
    let ordinary = tokenswitch_client::domain::providers::registry::ProviderKey::new(
        AppKind::Claude,
        "ordinary",
    )
    .unwrap();
    assert_eq!(
        state
            .reveal_provider_credential_command(&ordinary, "/settingsConfig/env/ANTHROPIC_API_KEY")
            .await
            .unwrap()
            .unwrap(),
        "sk-local-secret"
    );
    for (kind, profile) in kinds {
        let id = kind.as_str();
        assert!(state.find_account_by_id(id).await.is_none());
        assert!(state
            .provider_runtime_plan(AppKind::Gemini, id)
            .await
            .is_none());
        assert!(usage.logs.iter().any(|entry| entry.provider_type == *kind
            && entry.profile_id.as_deref() == Some(*profile)
            && entry.account_ref.as_deref() == Some(id)));
    }
    state
        .mutate_shares(|shares| {
            for (kind, _) in kinds {
                let id = kind.as_str();
                assert!(shares.get(id).is_none());
                assert!(shares
                    .pending_router_deletes
                    .iter()
                    .any(|pending| pending.share_id == id));
            }
            let mixed = shares.get("mixed").unwrap();
            assert!(mixed.enabled);
            assert_eq!(mixed.bindings.len(), 1);
            assert_eq!(mixed.bindings[0].provider_id, "ordinary");
            assert_eq!(mixed.provider_id, "ordinary");
            assert!(mixed
                .binding_history
                .iter()
                .any(
                    |binding| binding.previous_provider_id.as_deref() == Some("antigravity-mixed")
                ));
            let disabled = shares.get("mixed-disabled").unwrap();
            assert!(!disabled.enabled);
            assert_eq!(disabled.status, "paused");
            assert_eq!(disabled.bindings.len(), 1);
            assert_eq!(disabled.provider_id, "ordinary-disabled");
        })
        .await;
}
