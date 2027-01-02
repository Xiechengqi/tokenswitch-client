// Included in state::tests, exercising real SQLite authority and HTTP sync.
mod daily_quota_tests {
    use super::*;
    use crate::domain::sharing::router_contract::{
        ShareGrantManager, ShareTokenPeriod, ShareUserGrant,
    };
    use crate::repository::server_sqlite::{self, value_quota as ledger};

    const DAY: i64 = 86_400_000;

    #[derive(Clone, Default)]
    struct MockRouter {
        /// `[entitlement, day, usedPicos]` of every item received.
        items: Arc<TokioMutex<Vec<Value>>>,
        policies: Arc<TokioMutex<Vec<Value>>>,
        answer: Arc<TokioMutex<Value>>,
        refuse_day: Arc<std::sync::atomic::AtomicI64>,
    }

    async fn statements(
        AxumState(mock): AxumState<MockRouter>,
        Json(request): Json<Value>,
    ) -> Json<Value> {
        assert!(request["signature"].as_str().is_some_and(|s| !s.is_empty()));
        let refuse = mock.refuse_day.load(AtomicOrdering::SeqCst);
        let mut answers = Vec::new();
        for item in request["items"].as_array().unwrap() {
            mock.items.lock().await.push(json!([
                item["entitlementId"],
                item["day"],
                item["usedPicos"]
            ]));
            let ok = item["day"] != refuse;
            answers.push(json!({"entitlementId":item["entitlementId"],"day":item["day"],"ok":ok,"retry":!ok,"error":null}));
        }
        Json(json!({"items":answers}))
    }

    async fn pricing(
        AxumState(mock): AxumState<MockRouter>,
        Json(request): Json<Value>,
    ) -> Json<Value> {
        mock.policies
            .lock()
            .await
            .push(request["supportedTariffPolicies"].clone());
        Json(mock.answer.lock().await.clone())
    }

    /// Knows every rental but the one of `yearly`.
    async fn self_use(
        AxumState(mock): AxumState<MockRouter>,
        Json(request): Json<Value>,
    ) -> Json<Value> {
        assert!(request["signature"].as_str().is_some_and(|s| !s.is_empty()));
        let mut answers = Vec::new();
        for item in request["items"].as_array().unwrap() {
            mock.items.lock().await.push(item.clone());
            answers.push(json!({"entitlementId":item["entitlementId"],"day":item["day"],
                "ok":item["entitlementId"] == "whole","countedPicos":"0","allowancePicos":"5000000000000"}));
        }
        Json(json!({"items":answers}))
    }

    async fn capacity(
        AxumState(mock): AxumState<MockRouter>,
        Json(request): Json<Value>,
    ) -> Json<Value> {
        assert!(request["signature"].as_str().is_some_and(|s| !s.is_empty()));
        let items = request["items"].as_array().unwrap().clone();
        mock.items.lock().await.extend(items);
        Json(json!({"kept":1}))
    }

    async fn setup(
        installation: &str,
    ) -> (
        ServerState,
        MockRouter,
        ledger::Scope,
        String,
        tokio::task::JoinHandle<()>,
    ) {
        let mock = MockRouter::default();
        mock.refuse_day.store(-1, AtomicOrdering::SeqCst);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/v1/shares/daily-statements", post(statements))
            .route("/v1/shares/value-pricing/fetch", post(pricing))
            .route("/v1/shares/self-use", post(self_use))
            .route("/v1/shares/daily-capacity", post(capacity))
            .with_state(mock.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let state = test_state();
        server_sqlite::activate_authority(&state.config_dir).unwrap();
        configure_registered_test_router(&state, &format!("http://{address}"), installation).await;
        let config = state.config_snapshot().await;
        state
            .record_router_quota_capability(
                &config,
                client::RouterShareCapabilities {
                    share_contract_version: 13,
                    capabilities: vec!["usdEquivalentQuotaV1".into(), "dailyQuotaV1".into()],
                },
            )
            .await;
        let scope = ledger::Scope {
            router_url: config.router_api_base().unwrap().into(),
            installation_id: installation.into(),
            share_id: "daily-share".into(),
            email: "buyer@example.test".into(),
            entitlement_id: Some("contract".into()),
        };
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/share-value-pricing-v1.json"
        ))
        .unwrap();
        let snapshot: crate::domain::usage::value_pricing::PricingSnapshot =
            serde_json::from_value(fixture["snapshot"].clone()).unwrap();
        let revision = snapshot.revision().unwrap();
        ledger::install_snapshot(&state.config_dir, &scope, &revision, &snapshot, 1).unwrap();
        ledger::activate_snapshot(&state.config_dir, &scope, &revision).unwrap();
        (state, mock, scope, revision, server)
    }

    /// One request, metered when `used` and still in flight otherwise.
    fn spend(
        state: &ServerState,
        scope: &ledger::Scope,
        revision: &str,
        id: &str,
        (metered_from_ms, at): (i64, i64),
        used: bool,
    ) {
        let day = at.div_euclid(DAY) * DAY;
        let model = {
            let fixture: Value = serde_json::from_str(include_str!(
                "../../../tests/fixtures/share-value-pricing-v1.json"
            ))
            .unwrap();
            let models = fixture["snapshot"]["models"].as_object().unwrap().clone();
            models
                .iter()
                .find(|(_, price)| {
                    price["rates"]["standard/base"]["input"]
                        .as_str()
                        .is_some_and(|rate| rate != "0")
                })
                .map(|(name, _)| name.clone())
                .unwrap()
        };
        let quota = crate::domain::usage::value_pricing::ValueQuota {
            unpriced_usage: Default::default(),
            limit_usd_micros: "30000000".into(),
            tariff_policy_id: "api-equivalent-v1".into(),
        };
        let window = ledger::Window {
            account: None,
            id: format!("Day:{day}:{}", day + DAY),
            starts_at_ms: day,
            ends_at_ms: Some(day + DAY),
            metered_from_ms,
        };
        ledger::admit(
            &state.config_dir,
            &ledger::Admission {
                attribution: None,
                resource_plan: None,
                enforce: true,
                scope,
                window: &window,
                policy_epoch: "epoch",
                quota: &quota,
                pricing_revision: revision,
                request_id: id,
                attempt_id: "1",
                effective_model: &model,
                effective_tier: "standard",
                started_at_ms: at,
                estimate: crate::domain::usage::value_pricing::RiskEstimate {
                    input_tokens: 1_000,
                    output_tokens: 1_000,
                },
                parallel_limit: Some(10),
            },
        )
        .unwrap();
        if used {
            let tokens = crate::domain::usage::value_pricing::ValueTokens {
                fresh_input: 900,
                output: 900,
                ..Default::default()
            };
            assert!(
                ledger::observe_attempt_tokens(&state.config_dir, id, "1", tokens, false).unwrap()
            );
        }
    }

    async fn sent(mock: &MockRouter) -> Vec<(i64, bool)> {
        mock.items
            .lock()
            .await
            .drain(..)
            .map(|item| (item[1].as_i64().unwrap(), item[2] != "0"))
            .collect()
    }

    #[tokio::test]
    async fn every_finished_day_is_stated_once_even_after_the_contract_ended() {
        let (state, mock, scope, revision, server) = setup("daily-statements").await;
        let dir = state.config_dir.clone();
        let today = now_ms_i64().div_euclid(DAY);
        let start = (today - 3) * DAY + 3_600_000;
        ledger::begin_coverage(&dir, &scope, start).unwrap();
        spend(&state, &scope, &revision, "first", (start, start + 1), true);
        spend(
            &state,
            &scope,
            &revision,
            "third",
            (start, (today - 1) * DAY),
            true,
        );
        // The contract was running three days ago and is gone by now.
        ledger::daily::track(
            &dir,
            &scope,
            &[ledger::daily::Running {
                scope: scope.clone(),
                metered_from_ms: start,
            }],
            start,
        )
        .unwrap();
        mock.refuse_day.store(today - 2, AtomicOrdering::SeqCst);
        state.send_daily_statements().await.unwrap();
        // A day without use is stated too, and a refusal keeps the later day.
        assert_eq!(
            sent(&mock).await,
            [(today - 3, true), (today - 2, false), (today - 1, true)]
        );
        mock.refuse_day.store(-1, AtomicOrdering::SeqCst);
        state.send_daily_statements().await.unwrap();
        assert_eq!(sent(&mock).await, [(today - 2, false), (today - 1, true)]);
        state.send_daily_statements().await.unwrap();
        assert!(sent(&mock).await.is_empty(), "accepted days are not resent");

        // The last day waits for its request, then ends the contract's record.
        let tomorrow = (today + 1) * DAY;
        spend(
            &state,
            &scope,
            &revision,
            "last",
            (start, today * DAY + 1),
            false,
        );
        assert!(ledger::daily::due(&dir, &scope, tomorrow, 64)
            .unwrap()
            .is_empty());
        ledger::settle_attempt_outcome(&dir, "last", "1", ledger::AttemptOutcome::NotSent).unwrap();
        let due = ledger::daily::due(&dir, &scope, tomorrow, 64).unwrap();
        assert_eq!((due.len(), due[0].day), (1, today));
        assert_eq!(due[0].used_picos, "0");
        ledger::daily::settled(&dir, &scope, &[(scope.clone(), today)]).unwrap();
        assert!(ledger::daily::due(&dir, &scope, tomorrow + 9 * DAY, 64)
            .unwrap()
            .is_empty());
        server.abort();
    }

    #[tokio::test]
    async fn owner_priced_models_are_refused_for_daily_quota_from_the_next_heartbeat() {
        let (state, mock, scope, revision, server) = setup("daily-owner-priced").await;
        let dir = state.config_dir.clone();
        let config = state.config_snapshot().await;
        let refused = |model: &str| {
            ledger::daily::refuse_owner_priced(&dir, &scope, &revision, model, "standard").is_err()
        };
        let model = {
            let fixture: Value = serde_json::from_str(include_str!(
                "../../../tests/fixtures/share-value-pricing-v1.json"
            ))
            .unwrap();
            let models = fixture["snapshot"]["models"].as_object().unwrap().clone();
            models.keys().next().unwrap().clone()
        };
        assert!(!refused(&model));
        *mock.answer.lock().await =
            json!({"unchanged":true,"revision":revision,"ownerPricedModels":[model]});
        state.sync_share_value_pricing(&config).await.unwrap();
        assert_eq!(
            mock.policies.lock().await.last().unwrap(),
            &json!(["dailyQuotaV1"])
        );
        assert!(refused(&model));
        assert!(refused(&format!("{model}[1m]")), "aliases of it as well");
        assert!(!refused("another-model"));
        // The platform took the price over.
        *mock.answer.lock().await =
            json!({"unchanged":true,"revision":revision,"ownerPricedModels":[]});
        state.sync_share_value_pricing(&config).await.unwrap();
        assert!(!refused(&model));
        server.abort();
    }

    #[test]
    fn only_daily_quota_may_run_ten_requests_at_once() {
        let mut grant: ShareUserGrant = serde_json::from_value(json!({
            "email":"buyer@example.test","active":true,"entitlementId":"contract",
            "policy":{"tokenPeriod":"day","parallelLimit":9,"dailyQuota":true,
                "valueQuota":{"limitUsdMicros":"90000000","tariffPolicyId":"api-equivalent-v1"}}}))
        .unwrap();
        grant.manager = ShareGrantManager::RouterShareMarket;
        assert_eq!(grant.policy.token_period, ShareTokenPeriod::Day);
        assert_eq!(grant.effective_parallel_limit(), Some(9));
        grant.policy.parallel_limit = Some(50);
        assert_eq!(grant.effective_parallel_limit(), Some(10));
        grant.policy.daily_quota = false;
        assert_eq!(grant.effective_parallel_limit(), Some(4));
        assert!(serde_json::to_value(&grant).unwrap()["policy"]
            .get("dailyQuota")
            .is_none());
    }

    #[tokio::test]
    async fn the_account_behind_a_share_is_weighed_against_its_reported_percentage() {
        use super::super::share_value_quota::capacity::reading;
        let now = now_ms_i64();
        let account = |tiers: Value, refreshed: i64| -> crate::domain::accounts::store::Account {
            serde_json::from_value(json!({"id":"a","providerType":"codex_oauth",
                "quotaRefreshedAt":refreshed,"quota":{"success":true,"tiers":tiers}}))
            .unwrap()
        };
        let week = |used: f64, ends: i64| {
            json!([{"name":"five_hour","utilization":0.9,"resetsAt":now+1000},
            {"name":"seven_day","utilization":used,"resetsAt":ends}])
        };
        let found = reading(&account(week(0.4, now + 3 * DAY), now - 10), now).unwrap();
        assert_eq!((found.days, found.from_ms), (7, now - 4 * DAY));
        assert!((found.used - 0.4).abs() < 1e-9);
        let percent = reading(&account(week(40.0, now + 3 * DAY), now - 10), now).unwrap();
        assert!((percent.used - 0.4).abs() < 1e-9);
        // Too little used, a window that is over, a reading from before it.
        assert!(reading(&account(week(0.02, now + 3 * DAY), now), now).is_none());
        assert!(reading(&account(week(0.4, now - 1), now - 10), now).is_none());
        assert!(reading(&account(week(0.4, now + 3 * DAY), now - 5 * DAY), now).is_none());
    }

    #[tokio::test]
    async fn an_account_used_by_two_apps_is_metered_once_and_only_for_a_router_that_knows() {
        let (state, mock, _, _, server) = setup("account-meter").await;
        let now = now_ms_i64();
        let account: crate::domain::accounts::store::Account = serde_json::from_value(json!({
            "id":"a","providerType":"codex_oauth","authIdentityGeneration":1,
            "accessToken":"managed-access-token","quotaRefreshedAt":now - 1000,
            "quota":{"success":true,"tiers":[
                {"name":"seven_day","utilization":40.0,"resetsAt":now + 3 * DAY}]}}))
        .unwrap();
        state
            .replace_account_store_for_test(AccountStore {
                accounts: vec![account],
                ..Default::default()
            })
            .await;
        let stored = |app: AppKind, id: &str| {
            let mut provider = test_provider(id, id);
            provider.meta = Some(ProviderMeta {
                auth_binding: Some(AuthBinding {
                    source: Some(MANAGED_ACCOUNT_AUTH_BINDING_SOURCE.to_string()),
                    auth_provider: Some("codex_oauth".to_string()),
                    account_id: Some("a".to_string()),
                    auth_identity_generation: Some(1),
                }),
                ..Default::default()
            });
            StoredProvider {
                app,
                provider,
                provider_type: ProviderType::CodexOAuth,
                provider_type_id: "codex_oauth".to_string(),
                resource: ProviderResourceMetadata::default(),
            }
        };
        state
            .replace_provider_store_for_test(ProviderStore {
                providers: vec![
                    stored(AppKind::Claude, "p"),
                    stored(AppKind::Codex, "p"),
                    stored(AppKind::Codex, "q"),
                ],
                ..Default::default()
            })
            .await;
        let mut offered = share("metered", true, true, "active");
        offered.provider_id = "p".into();
        offered.provider_type = ProviderType::CodexOAuth;
        state
            .mutate_shares(|store| store.shares.push(offered))
            .await;
        for provider in ["p", "q"] {
            let mut log = UsageLog::new(
                AppKind::Codex,
                provider.into(),
                provider.into(),
                ProviderType::CodexOAuth,
                200,
                1,
                UsageModelMetadata {
                    model: Some("text-model".into()),
                    ..Default::default()
                },
                TokenUsage {
                    raw_input_tokens: Some(1000),
                    input_tokens: Some(1000),
                    output_tokens: Some(100),
                    total_tokens: Some(1100),
                    ..Default::default()
                },
            );
            log.request_id = format!("request-{provider}");
            log.account_ref = Some(crate::logging::opaque_ref("account", "a"));
            log.created_at_ms = (now - 60_000) as u128;
            server_sqlite::upsert_test_usage_log(&state.config_dir, &log).unwrap();
        }
        // A Router that keeps the old figures would take the corrected one
        // for private use of a rented account.
        state.send_daily_capacity().await.unwrap();
        assert!(mock.items.lock().await.is_empty());
        let config = state.config_snapshot().await;
        state
            .record_router_quota_capability(
                &config,
                client::RouterShareCapabilities {
                    share_contract_version: 13,
                    capabilities: vec![
                        "usdEquivalentQuotaV1".into(),
                        "dailyQuotaV1".into(),
                        "accountMeterV2".into(),
                    ],
                },
            )
            .await;
        state.send_daily_capacity().await.unwrap();
        let items = mock.items.lock().await.clone();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["shareId"], "metered");
        assert_eq!(items[0]["meteredPicos"], "9000000000");
        assert_eq!(items[0]["usedMilli"], 400);
        assert_eq!(items[0]["windowDays"], 7);
        assert_eq!(items[0]["meter"], 2);
        server.abort();
    }

    #[tokio::test]
    async fn the_use_of_a_rented_account_is_reported_and_shown_to_the_seller() {
        use super::super::share_value_quota::whole::windows;
        let (state, mock, _, _, server) = setup("whole-share").await;
        let grant = |id: &str, quota: bool| -> ShareUserGrant {
            let mut grant: ShareUserGrant = serde_json::from_value(json!({
                "email":"renter@example.test","active":true,"entitlementId":id,"policy":{}}))
            .unwrap();
            grant.manager = ShareGrantManager::RouterShareMarket;
            if quota {
                grant.policy = serde_json::from_value(json!({"tokenPeriod":"day","dailyQuota":true,
                    "valueQuota":{"limitUsdMicros":"30000000","tariffPolicyId":"api-equivalent-v1"}}))
                .unwrap();
            }
            grant
        };
        assert!(grant("whole", false).is_unmetered_rental());
        assert!(!grant("daily", true).is_unmetered_rental());
        let shares = [
            ("a", "whole", false),
            ("b", "yearly", false),
            ("c", "daily", true),
        ]
        .map(|(id, entitlement, quota)| {
            let mut share = share(id, true, true, "active");
            share
                .user_grants
                .insert("renter@example.test".into(), grant(entitlement, quota));
            share
        });
        state
            .mutate_shares(|store| store.shares.extend(shares))
            .await;
        // An older Router does not take the report.
        state.send_self_use().await.unwrap();
        assert!(mock.items.lock().await.is_empty());
        let config = state.config_snapshot().await;
        state
            .record_router_quota_capability(
                &config,
                client::RouterShareCapabilities {
                    share_contract_version: 13,
                    capabilities: vec![
                        "usdEquivalentQuotaV1".into(),
                        "dailyQuotaV1".into(),
                        "wholeShareV1".into(),
                    ],
                },
            )
            .await;
        state.send_self_use().await.unwrap();
        let today = now_ms_i64().div_euclid(DAY);
        let items = mock.items.lock().await.clone();
        let sent: std::collections::BTreeSet<_> = items
            .iter()
            .filter(|item| item["day"] == today)
            .map(|item| item["entitlementId"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(sent, ["whole", "yearly"].map(String::from).into());
        assert!(items
            .iter()
            .all(|item| item["selfPicos"] == "0" && item["renterRequests"] == 0));
        assert_eq!(
            state.whole_rental("a").await.unwrap()["allowancePicos"],
            "5000000000000"
        );
        assert!(state.whole_rental("b").await.is_none(), "not a whole Share");
        // The rental is over.
        state
            .mutate_shares(|store| store.shares.iter_mut().for_each(|s| s.user_grants.clear()))
            .await;
        state.send_self_use().await.unwrap();
        assert!(state.whole_rental("a").await.is_none());

        let now = now_ms_i64();
        let account: crate::domain::accounts::store::Account =
            serde_json::from_value(json!({"id":"a","providerType":"codex_oauth",
                "quota":{"success":true,"tiers":[
                    {"name":"five_hour","utilization":0.9,"resetsAt":now - 1},
                    {"name":"seven_day","utilization":41.5,"resetsAt":now + DAY}]}}))
            .unwrap();
        assert_eq!(
            windows(&account, now),
            [
                json!({"name":"five_hour","usedMilli":0,"resetsAtMs":null}),
                json!({"name":"seven_day","usedMilli":415,"resetsAtMs":now + DAY}),
            ]
        );
        server.abort();
    }
}
