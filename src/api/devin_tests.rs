use prost::Message;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::domain::devin::{self, wire};

const DEVIN_SWE_21_FIXTURE: &[u8] = b"\x0a\x19\x0a\x07SWE-2.1\x28\x01\xb2\x01\x0bswe-2-1-low\x0a\x19\x0a\x07SWE-2.1\x28\x01\xb2\x01\x0bswe-2-1-max";

#[derive(Default)]
struct DevinFixture {
    requests: Mutex<Vec<wire::ChatRequest>>,
    unavailable: std::sync::atomic::AtomicBool,
    catalog: Mutex<Bytes>,
    status: Mutex<Bytes>,
    catalog_requests: AtomicUsize,
    catalog_unavailable: AtomicBool,
}

fn connect_frame(flag: u8, protobuf: &[u8]) -> Bytes {
    let mut response = Vec::with_capacity(5 + protobuf.len());
    response.push(flag);
    response.extend((protobuf.len() as u32).to_be_bytes());
    response.extend_from_slice(protobuf);
    Bytes::from(response)
}

fn text_frame(text: &'static [u8]) -> Bytes {
    connect_frame(
        0,
        &wire::ChatFrame {
            text: vec![Bytes::from_static(text)],
            ..Default::default()
        }
        .encode_to_vec(),
    )
}

async fn install_devin_fixture(state: &ServerState, origin: &str) -> String {
    install_devin_fixture_with_settings(
        state,
        origin,
        json!({"modelMapping":{"mode":"passthrough"}}),
    )
    .await
}

async fn install_devin_fixture_with_settings(
    state: &ServerState,
    origin: &str,
    settings: Value,
) -> String {
    configure_test_router(state).await;
    let mut config = state.config_snapshot().await;
    config.router.url = Some("http://127.0.0.1:9".into());
    config.owner.email = Some("owner@example.com".into());
    state.replace_config(config).await.unwrap();
    crate::repository::server_sqlite::activate_authority(&state.config_dir).unwrap();

    let account_id = devin::account_id("devin-user", "devin-org");
    let input = serde_json::from_value(json!({
        "id":account_id,
        "providerType":"devin_oauth",
        "accessToken":"devin-session-token$fixture",
        "profile":{"userId":"devin-user","organizationId":"devin-org",
            "sub":account_id,"deviceFingerprint":"a".repeat(732)},
        "raw":{"testDevinRpcOrigin":origin},
    }))
    .unwrap();
    state
        .mutate_accounts_immediate(|accounts| accounts.upsert(input))
        .await
        .unwrap();
    for app in [AppKind::Claude, AppKind::Codex] {
        let provider_id = format!("devin-{}", app.as_str());
        let stored_id = provider_id.clone();
        let bound_id = account_id.clone();
        let settings = settings.clone();
        state
            .mutate_providers_immediate(move |providers| {
                providers.upsert_with_resource(
                    app,
                    serde_json::from_value(json!({
                        "id":stored_id,
                        "name":"Devin fixture",
                        "settingsConfig":settings,
                        "meta":{
                            "providerType":"devin_oauth",
                            "authBinding":{"source":"managed_account","authProvider":"devin_oauth",
                                "accountId":bound_id,"authIdentityGeneration":1}
                        }
                    }))
                    .unwrap(),
                    crate::domain::providers::store::ProviderResourceMetadata {
                        profile_id: Some(
                            ProfileId::parse(format!("{}.devin_oauth", app.as_str())).unwrap(),
                        ),
                        profile_schema_revision: Some(1),
                        revision: 1,
                        ..Default::default()
                    },
                )
            })
            .await
            .unwrap();
        configure_test_share_binding(
            state,
            &format!("share-devin-{}", app.as_str()),
            app,
            provider_id,
            ProviderType::DevinOAuth,
        )
        .await;
    }
    account_id
}

async fn serve_devin_fixture() -> (String, Arc<DevinFixture>, tokio::task::JoinHandle<()>) {
    // Repeated field 1, containing label(1), multimodal(5), and UID(22).
    serve_devin_fixture_with_catalog(
        b"\x0a\x15\x0a\x05SWE-2\x28\x01\xb2\x01\x09swe-2-low\x0a\x16\x0a\x05SWE-2\x28\x01\xb2\x01\x0aswe-2-high",
        &["swe-2-high"],
    ).await
}

async fn serve_devin_fixture_with_catalog(
    catalog: &'static [u8],
    expected_uids: &'static [&'static str],
) -> (String, Arc<DevinFixture>, tokio::task::JoinHandle<()>) {
    let observations = Arc::new(DevinFixture {
        catalog: Mutex::new(Bytes::from_static(catalog)),
        // Day 50%, week 0%, both windows present.
        status: Mutex::new(Bytes::from_static(b"\x0a\x06\x6a\x04\x70\x32\x78\x00")),
        ..Default::default()
    });
    let shared_catalog = observations.clone();
    let shared_status = observations.clone();
    let shared = observations.clone();
    let routes = Router::new()
        .route(devin::CATALOG_PATH, post(move |headers: HeaderMap, body: Bytes| {
            let shared = shared_catalog.clone();
            async move {
                assert_eq!(headers["authorization"], "Basic devin-session-token$fixture-devin-session-token$fixture");
                assert_eq!(headers["content-type"], "application/proto");
                let metadata = wire::MetadataRequest::decode(body).unwrap().metadata;
                assert_eq!(metadata.fingerprint, "a".repeat(732));
                shared.catalog_requests.fetch_add(1, Ordering::Relaxed);
                if shared.catalog_unavailable.load(Ordering::Relaxed) {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                shared.catalog.lock().unwrap().clone().into_response()
            }
        }))
        .route(devin::STATUS_PATH, post(move |headers: HeaderMap| {
            let shared = shared_status.clone();
            async move {
                assert!(headers["authorization"].to_str().unwrap().contains("$fixture"));
                shared.status.lock().unwrap().clone()
            }
        }))
        .route(devin::CHAT_PATH, post(move |headers: HeaderMap, body: Bytes| {
            let shared = shared.clone();
            async move {
                assert_eq!(headers["authorization"], "Basic devin-session-token$fixture-devin-session-token$fixture");
                assert_eq!(headers["content-type"], "application/connect+proto");
                assert_eq!(body[0], 0);
                assert_eq!(u32::from_be_bytes(body[1..5].try_into().unwrap()) as usize, body.len()-5);
                let decoded = wire::ChatRequest::decode(body.slice(5..)).unwrap();
                assert_eq!(decoded.metadata.session_token, "devin-session-token$fixture");
                assert!(expected_uids.contains(&decoded.model_uid.as_str()), "{}", decoded.model_uid);
                let token_limit = decoded.completion.max_tokens;
                let control = decoded.prompts.last().and_then(|prompt| prompt.text.as_deref()).unwrap_or_default().to_owned();
                let patch = decoded.tools.iter().any(|tool| tool.name.contains("apply_patch"))
                    && !decoded.prompts.iter().any(|prompt| prompt.source == 4);
                shared.requests.lock().unwrap().push(decoded);
                if control == "retry" && !shared.unavailable.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                if control == "unauthorized" {
                    return StatusCode::UNAUTHORIZED.into_response();
                }
                let mut frames = Vec::new();
                if patch {
                    frames.push(text_frame(b"Preparing a change."));
                    let call = wire::ChatFrame {
                        calls: vec![wire::ToolDelta { id:"devin/call".into(), name:"tokenswitch_apply_patch".into(),
                            arguments:Bytes::from_static(br#"{"operation":{"type":"create_file","path":"example.txt","diff":"+example"}}"#),
                            ..Default::default()
                        }],
                        stop: 10,
                        ..Default::default()
                    };
                    frames.push(connect_frame(0, &call.encode_to_vec()));
                } else if control == "task-output" {
                    frames.push(connect_frame(0, &wire::ChatFrame {
                        calls: vec![wire::ToolDelta {
                            id: "devin/task-output".into(),
                            name: "TaskOutput".into(),
                            arguments: Bytes::from_static(br#"{"task_id":"fixture-task"}"#),
                            ..Default::default()
                        }],
                        stop: 10,
                        ..Default::default()
                    }.encode_to_vec()));
                } else if control == "signed-thinking" {
                    frames.push(connect_frame(0, &wire::ChatFrame {
                        thinking: vec![Bytes::from_static(b"Reviewing the request.")],
                        ..Default::default()
                    }.encode_to_vec()));
                    frames.push(text_frame(b"hello"));
                    frames.push(connect_frame(0, &wire::ChatFrame {
                        signature: vec![Bytes::from_static(b"fixture-signature")],
                        signature_type: "anthropic".into(),
                        stop: 2,
                        ..Default::default()
                    }.encode_to_vec()));
                } else if control == "partial-tool" {
                    frames.push(connect_frame(0, &wire::ChatFrame {
                        calls: vec![wire::ToolDelta { id:"partial".into(), name:"write_note".into(),
                            arguments:Bytes::from_static(br#"{"note":"#),
                            ..Default::default()
                        }],
                        stop: 3,
                        ..Default::default()
                    }.encode_to_vec()));
                } else {
                    let (stop, output_tokens) = if token_limit == 1 {
                        frames.push(text_frame(b"h"));
                        (3, 1)
                    } else {
                        frames.push(text_frame(b"hello \xe4\xbd"));
                        frames.push(text_frame(b"\xa0"));
                        (2, 2)
                    };
                    if control != "truncate" {
                        frames.push(connect_frame(0, &wire::ChatFrame {
                            stop,
                            usage: vec![wire::WireUsage { prompt:vec![5],completion:Some(output_tokens),
                                cache_read:Some(3), cache_write:vec![1], ..Default::default() }],
                            ..Default::default()
                        }.encode_to_vec()));
                    }
                }
                if control == "trailer-error" {
                    frames.push(connect_frame(2, br#"{"error":{"code":"resource_exhausted","message":"quota"}}"#));
                } else if control != "truncate" {
                    frames.push(connect_frame(2, b"{}"));
                }
                if control == "trailing-data" {
                    frames.push(text_frame(b"invalid trailing text"));
                }
                let chunks = frames.into_iter().flat_map(|bytes| {
                    let first = bytes.slice(..3);
                    let second = bytes.slice(3..);
                    [Ok::<_, std::convert::Infallible>(first), Ok(second)]
                }).collect::<Vec<_>>();
                Response::builder().header("content-type", "application/connect+proto")
                    .body(Body::from_stream(futures_util::stream::iter(chunks))).unwrap()
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    (origin, observations, server)
}

async fn call_devin(
    state: &ServerState,
    app: AppKind,
    path: &str,
    body: Value,
    status: StatusCode,
) -> String {
    let req = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let share_id = format!("share-devin-{}", app.as_str());
    let req = router_ingress_request(req, "devin-test", Some(&share_id)).await;
    let response = app_router(state.clone()).oneshot(req).await.unwrap();
    let actual = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert_eq!(actual, status, "{text}");
    text
}

fn devin_events(body: &str) -> Vec<Value> {
    body.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|line| *line != "[DONE]")
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test]
async fn devin_model_picker_refresh_reads_exact_uids_for_the_selected_account() {
    let state = catalog_test_state("devin-model-picker");
    let (origin, upstream, server) =
        serve_devin_fixture_with_catalog(DEVIN_SWE_21_FIXTURE, &[]).await;
    let account_id = install_devin_fixture(&state, &origin).await;
    state
        .push_session(Session {
            token: "catalog-admin".into(),
        })
        .await;
    let request = |generation, force_refresh, authenticated| {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/web-api/invoke/fetch_devin_account_models")
            .header("content-type", "application/json");
        if authenticated {
            request = request.header("authorization", "Bearer catalog-admin");
        }
        request
            .body(Body::from(
                json!({
                    "accountId": account_id,
                    "authIdentityGeneration": generation,
                    "forceRefresh": force_refresh,
                })
                .to_string(),
            ))
            .unwrap()
    };
    request_json(&state, request(1, false, false), StatusCode::UNAUTHORIZED).await;
    request_json(&state, request(2, true, true), StatusCode::CONFLICT).await;
    for _ in 0..2 {
        let value = request_json(&state, request(1, false, true), StatusCode::OK).await;
        assert_eq!(
            value["models"],
            json!([
                {"id":"swe-2-1-low","displayName":"SWE-2.1","effort":"low"},
                {"id":"swe-2-1-max","displayName":"SWE-2.1","effort":"max"},
            ])
        );
        assert_eq!(value["source"], devin::catalog::LIVE_SOURCE);
        assert_eq!(value["stale"], false);
        assert!(!value.to_string().contains("$fixture"));
    }
    assert_eq!(upstream.catalog_requests.load(Ordering::Relaxed), 1);
    upstream.catalog_unavailable.store(true, Ordering::Relaxed);
    let fallback = request_json(&state, request(1, true, true), StatusCode::OK).await;
    assert_eq!(fallback["source"], devin::catalog::STATIC_SOURCE);
    assert_eq!(fallback["stale"], true);
    let still_live = request_json(&state, request(1, false, true), StatusCode::OK).await;
    assert_eq!(still_live["source"], devin::catalog::LIVE_SOURCE);
    assert_eq!(still_live["models"][1]["id"], "swe-2-1-max");
    upstream.catalog_unavailable.store(false, Ordering::Relaxed);
    *upstream.catalog.lock().unwrap() = Bytes::new();
    let empty = request_json(&state, request(1, true, true), StatusCode::OK).await;
    assert_eq!(empty["models"], json!([]));
    assert_eq!(empty["stale"], false);
    assert_eq!(upstream.catalog_requests.load(Ordering::Relaxed), 3);
    assert!(upstream.requests.lock().unwrap().is_empty());
    server.abort();
}

#[tokio::test]
async fn devin_quota_refresh_replaces_the_displayed_plan_period() {
    let state = catalog_test_state("devin-plan-period");
    let (origin, upstream, server) = serve_devin_fixture().await;
    let account_id = install_devin_fixture(&state, &origin).await;
    let shares = state.shares.read().await;
    let share_revisions = [AppKind::Claude, AppKind::Codex].map(|app| {
        let id = format!("share-devin-{}", app.as_str());
        let revision = shares.get(&id).unwrap().config_revision;
        (app, id, revision)
    });
    drop(shares);
    state
        .push_session(Session {
            token: "quota-admin".into(),
        })
        .await;
    let request = |command| {
        Request::builder()
            .method(Method::POST)
            .uri(format!("/web-api/invoke/{command}"))
            .header("content-type", "application/json")
            .header("authorization", "Bearer quota-admin")
            .body(Body::from(
                json!({
                    "accountId": account_id,
                    "authProvider": "devin_oauth",
                    "authIdentityGeneration": 1,
                    "force": true,
                })
                .to_string(),
            ))
            .unwrap()
    };

    // Status response with Pro, two plan timestamps, and two full quota windows.
    let first_period = b"\x0a\x1d\x6a\x1b\x0a\x05\x12\x03Pro\
        \x12\x06\x08\x80\x9c\xb8\xd8\x06\x1a\x06\x08\x80\xd9\xdb\xd9\x06\x70\x64\x78\x64";
    let renewed_period = b"\x0a\x1d\x6a\x1b\x0a\x05\x12\x03Pro\
        \x12\x06\x08\x80\xd9\xdb\xd9\x06\x1a\x06\x08\x80\x96\xff\xda\x06\x70\x64\x78\x64";
    let inverted_period = b"\x0a\x1d\x6a\x1b\x0a\x05\x12\x03Pro\
        \x12\x06\x08\x80\xd9\xdb\xd9\x06\x1a\x06\x08\x80\x9c\xb8\xd8\x06\x70\x64\x78\x64";
    let missing_period = b"\x0a\x0d\x6a\x0b\x0a\x05\x12\x03Pro\x70\x64\x78\x64";

    for (fixture, start, end) in [
        (
            first_period.as_slice(),
            Some("2026-12-01T00:00:00Z"),
            Some("2027-01-01T00:00:00Z"),
        ),
        (
            renewed_period.as_slice(),
            Some("2027-01-01T00:00:00Z"),
            Some("2027-02-01T00:00:00Z"),
        ),
        (
            inverted_period.as_slice(),
            Some("2027-01-01T00:00:00Z"),
            None,
        ),
        (missing_period.as_slice(), None, None),
    ] {
        *upstream.status.lock().unwrap() = Bytes::from_static(fixture);
        let refreshed = request_json(&state, request("refresh_oauth_quota"), StatusCode::OK).await;
        let cached = request_json(&state, request("get_cached_oauth_quota"), StatusCode::OK).await;
        for response in [refreshed, cached] {
            let quota = &response["quota"];
            assert_eq!(quota["success"], true);
            assert_eq!(quota["credentialMessage"], "Pro");
            assert_eq!(quota["tiers"][0]["utilization"].as_f64(), Some(0.0));
            assert_eq!(quota["tiers"][1]["utilization"].as_f64(), Some(0.0));
            assert_eq!(quota["subscription"]["periodStartAt"].as_str(), start);
            assert_eq!(quota["subscription"]["periodEndAt"].as_str(), end);
            assert!(quota["subscription"]["expiresAt"].is_null());
        }
        let shares = state.shares.read().await;
        for (app, id, revision) in &share_revisions {
            let share = shares.get(id).unwrap();
            assert_eq!(share.config_revision, *revision);
            let snapshot = share.runtime_snapshot.as_ref().unwrap();
            for provider in [
                &snapshot["upstreamProvider"],
                &snapshot["appRuntimes"][app.as_str()],
                &snapshot["appProviders"][app.as_str()][0],
            ] {
                assert_eq!(provider["quota"]["plan"], "Pro");
                assert_eq!(provider["quota"]["planPeriodEndAt"].as_str(), end);
                assert!(provider["quota"].get("subscriptionPeriodEnd").is_none());
                assert!(provider.get("subscriptionExpiresAt").is_none());
            }
        }
    }
    server.abort();
}

#[tokio::test]
async fn devin_default_models_route_admin_tests_and_share_probes_to_their_own_uids() {
    use crate::api::provider_health_scheduler::{probe_provider_and_record, ProviderProbeTarget};
    use crate::domain::providers::runtime::{ProviderHealthCheckConfig, RuntimeModelPolicy};

    let state = catalog_test_state("devin-default-models");
    let (origin, upstream, server) =
        serve_devin_fixture_with_catalog(DEVIN_SWE_21_FIXTURE, &["swe-2-1-low", "swe-2-1-max"])
            .await;
    install_devin_fixture_with_settings(&state, &origin, json!({})).await;
    for (app, path, body) in [
        (
            AppKind::Claude,
            "/v1/messages",
            json!({
                "model":"swe-2-1-low", "messages":[{"role":"user","content":"ping"}], "max_tokens":32
            }),
        ),
        (
            AppKind::Codex,
            "/v1/responses",
            json!({
                "model":"swe-2-1-low", "input":"ping", "max_output_tokens":1, "stream":true
            }),
        ),
    ] {
        let provider_id = format!("devin-{}", app.as_str());
        let plan = state
            .provider_runtime_plan(app, &provider_id)
            .await
            .unwrap();
        assert_eq!(
            plan.model_policy,
            RuntimeModelPolicy::Single {
                upstream_model: "swe-2-1-max".into()
            }
        );
        assert_eq!(plan.test_model.as_deref(), Some("swe-2-1-low"));
        let stored = crate::api::providers::resolve_provider_by_key(&state, app, &provider_id)
            .await
            .unwrap();
        let config = ProviderHealthCheckConfig::default();
        let manual = probe_provider_and_record(
            &state,
            &stored,
            &config,
            "tokenswitch-manual",
            ProviderProbeTarget::TestModel,
        )
        .await
        .unwrap();
        assert!(manual.result.success, "{:?}", manual.result);
        assert_eq!(manual.result.model_used, "swe-2-1-low");
        assert!(manual.snapshot.is_none());
        let health = probe_provider_and_record(
            &state,
            &stored,
            &config,
            "tokenswitch-scheduled",
            ProviderProbeTarget::ShareRoute,
        )
        .await
        .unwrap();
        assert!(health.result.success, "{:?}", health.result);
        assert_eq!(health.result.model_used, "swe-2-1-max");
        assert!(health.snapshot.is_some());
        let body = call_devin(&state, app, path, body, StatusCode::OK).await;
        if app == AppKind::Codex {
            let events = devin_events(&body);
            let terminal = events.last().unwrap();
            assert_eq!(terminal["type"], "response.incomplete", "{body}");
            assert_eq!(
                terminal["response"]["incomplete_details"]["reason"],
                "max_output_tokens"
            );
            assert_eq!(terminal["response"]["usage"]["output_tokens"], 1);
        }
    }
    let requests = upstream.requests.lock().unwrap();
    let models_and_limits: Vec<_> = requests
        .iter()
        .map(|request| (request.model_uid.as_str(), request.completion.max_tokens))
        .collect();
    assert_eq!(
        models_and_limits,
        [
            ("swe-2-1-low", 1),
            ("swe-2-1-max", 1),
            ("swe-2-1-max", 32),
            ("swe-2-1-low", 1),
            ("swe-2-1-max", 1),
            ("swe-2-1-max", 1),
        ]
    );
    server.abort();
}

#[tokio::test]
async fn devin_signed_usd_requests_settle_the_selected_uid_and_enforce_the_limit() {
    use crate::clients::router::client::RouterShareCapabilities;
    use crate::domain::usage::value_pricing::{
        PricingSnapshot, UnpricedUsage, ValueQuota, TARIFF_POLICY,
    };
    use crate::repository::server_sqlite::value_quota as ledger;

    let state = catalog_test_state("devin-usd");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let config = state.config_snapshot().await;
    state
        .record_router_quota_capability(
            &config,
            RouterShareCapabilities {
                share_contract_version: 12,
                capabilities: vec![
                    "usdEquivalentQuotaV1".into(),
                    "quotaUnitConversionV1".into(),
                ],
            },
        )
        .await;

    let scope = ledger::Scope {
        router_url: config.router_api_base().unwrap().into(),
        installation_id: TEST_INSTALLATION_ID.into(),
        share_id: "share-devin-codex".into(),
        email: "owner@example.com".into(),
        entitlement_id: None,
    };
    let fixture: Value = serde_json::from_str(include_str!(
        "../../tests/fixtures/share-value-pricing-v1.json"
    ))
    .unwrap();
    let mut pricing: PricingSnapshot = serde_json::from_value(fixture["snapshot"].clone()).unwrap();
    pricing
        .exact_aliases
        .insert("swe-2-high".into(), "text-model".into());
    let revision = pricing.revision().unwrap();
    let now = crate::infra::time::now_ms() as i64;
    ledger::install_snapshot(&state.config_dir, &scope, &revision, &pricing, now).unwrap();
    ledger::activate_snapshot(&state.config_dir, &scope, &revision).unwrap();
    let share = state
        .shares
        .read()
        .await
        .get(&scope.share_id)
        .unwrap()
        .clone();
    let grant = &share.user_grants[&scope.email];
    let mut policy = grant.policy.clone();
    policy.value_quota = Some(ValueQuota {
        limit_usd_micros: "60".into(),
        tariff_policy_id: TARIFF_POLICY.into(),
        unpriced_usage: UnpricedUsage::Reject,
    });
    let preview = state
        .preview_share_value_quota(
            &share.id,
            share.config_revision,
            [(scope.email.clone(), policy.clone())].into(),
        )
        .await
        .unwrap();
    assert_eq!(preview["ready"], true, "{preview}");
    let patch = serde_json::from_value(json!({
        "editContext": {
            "operationId": "devin-usd-fixture",
            "expectedConfigRevision": share.config_revision
        },
        "userGrantEdits": {
            (&scope.email): {"expectedRevision": grant.revision, "policy": policy}
        },
        "userQuotaConversions": {
            (&scope.email): {"credential": preview["rows"][0]["conversionCredential"]}
        }
    }))
    .unwrap();
    state
        .apply_share_settings_patch_immediate(&share.id, patch)
        .await
        .unwrap()
        .unwrap();

    for stream in [false, true] {
        call_devin(
            &state,
            AppKind::Codex,
            "/v1/responses",
            json!({
                "model":"auto","input":"metered generation","max_output_tokens":32,"stream":stream
            }),
            StatusCode::OK,
        )
        .await;
    }
    let breakdown = state
        .value_quota_breakdown(&scope.share_id, &scope.email)
        .await
        .unwrap();
    assert_eq!(breakdown["rows"][0]["model"], "swe-2-high", "{breakdown}");
    assert_eq!(breakdown["rows"][0]["attempts"], 2, "{breakdown}");
    assert_eq!(
        breakdown["status"]["observedPicos"], "103800000",
        "{breakdown}"
    );
    assert_eq!(breakdown["status"]["pendingRiskPicos"], "0", "{breakdown}");

    let error = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"auto","input":"exhausted generation","max_output_tokens":32
        }),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert!(error.contains("value_quota_exhausted"), "{error}");
    assert_eq!(upstream.requests.lock().unwrap().len(), 2);
    server.abort();
}

#[tokio::test]
async fn devin_signed_shares_use_account_catalog_and_generate_on_each_surface() {
    let state = catalog_test_state("devin-surfaces");
    let (origin, upstream, server) = serve_devin_fixture().await;
    let account = install_devin_fixture(&state, &origin).await;
    let listing = signed_catalog_get(
        &state,
        "share-devin-codex",
        "/v1/models?app=codex",
        StatusCode::OK,
    )
    .await;
    assert_eq!(listing["source"], "devin_cli_model_configs");
    let row = listing["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "devin/swe-2")
        .unwrap();
    assert_eq!(row["reasoningEfforts"], json!(["low", "high"]));
    assert!(!listing.to_string().contains("$fixture"));
    for (app, path, input) in [
        (
            AppKind::Claude,
            "/v1/messages",
            json!({"messages":[{"role":"user","content":"ping"}],"max_tokens":32}),
        ),
        (
            AppKind::Codex,
            "/v1/responses",
            json!({"input":"ping","max_output_tokens":32}),
        ),
        (
            AppKind::Codex,
            "/v1/chat/completions",
            json!({"messages":[{"role":"user","content":"ping"}],"max_tokens":32}),
        ),
    ] {
        for streamed in [false, true] {
            let mut input = input.clone();
            input["model"] = json!("devin/swe-2");
            input["stream"] = json!(streamed);
            let body = call_devin(&state, app, path, input, StatusCode::OK).await;
            if streamed {
                let events = devin_events(&body);
                match path {
                    "/v1/messages" => assert_eq!(
                        events
                            .iter()
                            .filter(|event| event["type"] == "message_stop")
                            .count(),
                        1,
                        "{body}"
                    ),
                    "/v1/responses" => assert_eq!(
                        events
                            .iter()
                            .filter(|event| event["type"] == "response.completed")
                            .count(),
                        1,
                        "{body}"
                    ),
                    _ => assert_eq!(body.matches("data: [DONE]").count(), 1, "{body}"),
                }
                assert!(body.contains("你"), "{body}");
            } else {
                assert!(body.contains("hello 你"), "{body}");
                let value: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(
                    value["usage"]["output_tokens"]
                        .as_u64()
                        .or_else(|| value["usage"]["completion_tokens"].as_u64()),
                    Some(2)
                );
            }
        }
    }
    let account = state.find_account_by_id(&account).await.unwrap();
    let quota = crate::clients::oauth::quota::refresh_account_quota(
        &state.http_client().await,
        &account,
        crate::infra::time::now_ms() as i64,
        true,
        60_000,
        3_000,
    )
    .await
    .unwrap();
    let crate::clients::oauth::quota::QuotaRefreshResult::Updated { update, .. } = quota else {
        panic!("missing quota update")
    };
    assert_eq!(update.quota.unwrap().tiers[1].utilization, Some(1.0));
    assert_eq!(upstream.requests.lock().unwrap().len(), 6);
    server.abort();
}

#[tokio::test]
async fn devin_responses_can_replay_one_binding_and_compact() {
    let state = catalog_test_state("devin-replay");
    let (origin, upstream, server) = serve_devin_fixture().await;
    let account_id = install_devin_fixture(&state, &origin).await;
    let first = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","input":"first","stream":false}),
        StatusCode::OK,
    )
    .await;
    let first: Value = serde_json::from_str(&first).unwrap();
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","previous_response_id":first["id"],"input":"second"}),
        StatusCode::OK,
    )
    .await;
    {
        let requests = upstream.requests.lock().unwrap();
        let prompts = &requests[1].prompts;
        assert_eq!(prompts.len(), 3);
        assert_eq!(prompts[0].text.as_deref(), Some("first"));
        assert_eq!(prompts[1].text.as_deref(), Some("hello 你"));
    }
    let compacted = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses/compact",
        json!({"model":"devin/swe-2","input":"some conversation"}),
        StatusCode::OK,
    )
    .await;
    let compacted: Value = serde_json::from_str(&compacted).unwrap();
    assert_eq!(compacted["object"], "response.compaction");
    let capsule = &compacted["output"][0];
    assert_eq!(capsule["type"], "compaction");
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","input":[capsule,{"role":"user","content":"continue"}]}),
        StatusCode::OK,
    )
    .await;
    assert!(upstream.requests.lock().unwrap().last().unwrap().prompts[0]
        .text
        .as_deref()
        .unwrap()
        .contains("hello 你"));
    state
        .mutate_accounts_immediate(|store| {
            let account = store
                .accounts
                .iter_mut()
                .find(|entry| entry.id == account_id)
                .unwrap();
            account.token_refresh_generation += 1;
        })
        .await
        .unwrap();
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2","previous_response_id":first["id"],"input":"stale continuation"
        }),
        StatusCode::CONFLICT,
    )
    .await;
    assert_eq!(upstream.requests.lock().unwrap().len(), 4);
    server.abort();
}

#[tokio::test]
async fn devin_trailer_failure_never_retries_after_stream_output_or_marks_success() {
    let state = catalog_test_state("devin-errors");
    let (origin, upstream, server) = serve_devin_fixture().await;
    let id = install_devin_fixture(&state, &origin).await;
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","input":"retry"}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(upstream.requests.lock().unwrap().len(), 2);
    for command in ["truncate", "trailing-data"] {
        let body = call_devin(
            &state,
            AppKind::Codex,
            "/v1/responses",
            json!({"model":"devin/swe-2","input":command,"stream":true}),
            StatusCode::OK,
        )
        .await;
        assert_eq!(body.matches("event: response.failed").count(), 1, "{body}");
        assert!(!body.contains("response.completed"), "{body}");
    }
    let body = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","input":"trailer-error","stream":true}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(body.matches("event: response.failed").count(), 1, "{body}");
    assert!(!body.contains("response.completed"), "{body}");
    assert_eq!(upstream.requests.lock().unwrap().len(), 5);
    assert!(state
        .find_account_by_id(&id)
        .await
        .unwrap()
        .rate_limited_until
        .is_some());
    state
        .mutate_accounts_immediate(|store| {
            store
                .accounts
                .iter_mut()
                .find(|account| account.id == id)
                .unwrap()
                .rate_limited_until = None;
        })
        .await
        .unwrap();
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","input":"unauthorized"}),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    assert!(state.find_account_by_id(&id).await.unwrap().needs_relogin);
    assert_eq!(upstream.requests.lock().unwrap().len(), 6);
    server.abort();
}

#[tokio::test]
async fn devin_signed_reasoning_preserves_claude_block_order_and_original_history() {
    let state = catalog_test_state("devin-signed-thinking");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let body = call_devin(
        &state,
        AppKind::Claude,
        "/v1/messages",
        json!({
            "model":"devin/swe-2","max_tokens":64,"stream":true,
            "messages":[{"role":"user","content":"signed-thinking"}]
        }),
        StatusCode::OK,
    )
    .await;
    let events = devin_events(&body);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["content_block"]["type"] == "thinking")
            .count(),
        1
    );
    let signature_index = events
        .iter()
        .position(|event| event["delta"]["type"] == "signature_delta")
        .unwrap();
    let signature_event = &events[signature_index];
    assert_eq!(events[signature_index + 1]["type"], "content_block_stop");
    assert_eq!(
        events[signature_index + 1]["index"],
        signature_event["index"]
    );
    assert_eq!(events[signature_index + 2]["content_block"]["type"], "text");
    call_devin(&state, AppKind::Claude, "/v1/messages", json!({
        "model":"devin/swe-2","max_tokens":64,
        "messages":[
            {"role":"user","content":"signed-thinking"},
            {"role":"assistant","content":[
                {"type":"thinking","thinking":"Reviewing the request.","signature":signature_event["delta"]["signature"]},
                {"type":"text","text":"hello"}
            ]},
            {"role":"user","content":"continue"}
        ]
    }), StatusCode::OK).await;
    assert!(upstream.requests.lock().unwrap()[1]
        .prompts
        .iter()
        .any(|prompt| {
            prompt.signature == b"fixture-signature" && prompt.signature_type == "anthropic"
        }));

    let response = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2","input":"signed-thinking"
        }),
        StatusCode::OK,
    )
    .await;
    let mut response: Value = serde_json::from_str(&response).unwrap();
    let mut reasoning = response["output"][0].take();
    reasoning["summary"] = json!([{"type":"summary_text","text":"client-supplied summary"}]);
    call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2","input":[reasoning,{"role":"user","content":"continue"}]
        }),
        StatusCode::OK,
    )
    .await;
    assert!(upstream.requests.lock().unwrap()[3]
        .prompts
        .iter()
        .any(|prompt| {
            prompt.thinking == "Reviewing the request." && prompt.signature == b"fixture-signature"
        }));
    server.abort();
}

#[tokio::test]
async fn devin_incomplete_tools_are_omitted_from_chat_and_responses() {
    let state = catalog_test_state("devin-partial-tool");
    let (origin, _, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let chat = call_devin(
        &state,
        AppKind::Codex,
        "/v1/chat/completions",
        json!({
            "model":"devin/swe-2","messages":[{"role":"user","content":"partial-tool"}],
            "tools":[{"type":"function","function":{"name":"write_note"}}]
        }),
        StatusCode::OK,
    )
    .await;
    let chat: Value = serde_json::from_str(&chat).unwrap();
    assert_eq!(chat["choices"][0]["finish_reason"], "length");
    assert!(chat["choices"][0]["message"].get("tool_calls").is_none());

    let responses = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2","input":"partial-tool","stream":true,
            "tools":[{"type":"function","name":"write_note"}]
        }),
        StatusCode::OK,
    )
    .await;
    let events = devin_events(&responses);
    assert!(events
        .iter()
        .all(|event| event["type"] != "response.output_item.added"));
    let incomplete = events
        .iter()
        .find(|event| event["type"] == "response.incomplete")
        .unwrap();
    assert_eq!(incomplete["response"]["output"], json!([]));
    server.abort();
}

#[tokio::test]
async fn devin_authorization_is_admin_bound_single_use_and_replaceable() {
    let state = catalog_test_state("devin-oauth-flow");
    let first = crate::clients::oauth::devin::DevinAuthorization::new_manual();
    let id = first.state().to_owned();
    state
        .start_devin_login("owner-one".into(), first, None, 1_000)
        .await;
    assert!(state
        .take_devin_authorization("owner-two", &id, 1_001)
        .await
        .is_none());
    assert!(state
        .take_devin_authorization("owner-one", &id, 1_001)
        .await
        .is_some());
    assert!(state
        .take_devin_authorization("owner-one", &id, 1_001)
        .await
        .is_none());
    let next = crate::clients::oauth::devin::DevinAuthorization::new_manual();
    let next_id = next.state().to_owned();
    state
        .start_devin_login("owner-one".into(), next, None, 1_002)
        .await;
    assert!(state
        .close_devin_login("owner-one", &id, 1_003)
        .await
        .is_none());
    assert!(state
        .take_devin_authorization("owner-one", &next_id, 301_002)
        .await
        .is_none());
}

#[tokio::test]
async fn devin_apply_patch_round_trips_through_builtin_responses_tools() {
    let state = catalog_test_state("devin-apply-patch");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let body = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2","input":"plan a fixture change",
            "tools":[{"type":"apply_patch"}],"stream":true,
        }),
        StatusCode::OK,
    )
    .await;
    let events = devin_events(&body);
    let terminal = events
        .iter()
        .find(|event| event["type"] == "response.completed")
        .unwrap();
    let response = &terminal["response"];
    let patch = response["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "apply_patch_call")
        .unwrap();
    assert_eq!(patch["operation"]["path"], "example.txt");
    call_devin(&state, AppKind::Codex, "/v1/responses", json!({
        "model":"devin/swe-2","previous_response_id":response["id"],"tools":[{"type":"apply_patch"}],
        "input":[{"type":"apply_patch_call_output","call_id":patch["call_id"],"status":"completed","output":"done"}]
    }), StatusCode::OK).await;
    let requests = upstream.requests.lock().unwrap();
    assert!(requests[1]
        .prompts
        .iter()
        .any(|p| p.source == 4 && p.result_id == "devin/call"));
    assert!(requests[1]
        .prompts
        .iter()
        .any(|p| p.calls.iter().any(|call| call.id == "devin/call")));
    server.abort();
}

#[tokio::test]
async fn devin_task_output_round_trips_with_compatible_description() {
    let state = catalog_test_state("devin-task-output");
    let (origin, upstream, server) = serve_devin_fixture().await;
    install_devin_fixture(&state, &origin).await;
    let description = "Retrieves task output. Takes a task_id parameter identifying the task.";
    let parameters = json!({
        "type":"object",
        "properties":{
            "task_id":{"type":"string"},
            "block":{"type":"boolean"},
            "timeout":{"type":"number"},
        },
        "required":["task_id"],
        "additionalProperties":false,
    });
    let tools = json!([
        {"type":"function","name":"TaskOutput","description":description,"parameters":parameters},
        {"type":"function","name":"inspect_task","description":description,"parameters":parameters},
    ]);
    let user_item = json!({"role":"user","content":"task-output"});
    let body = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({"model":"devin/swe-2","input":[user_item],"tools":tools,"store":false,"stream":true}),
        StatusCode::OK,
    )
    .await;
    let events = devin_events(&body);
    let terminal = events
        .iter()
        .find(|event| event["type"] == "response.completed")
        .unwrap();
    let call = terminal["response"]["output"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["type"] == "function_call")
        .unwrap();
    assert_eq!(call["name"], "TaskOutput");
    let args: Value = serde_json::from_str(call["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(args, json!({"task_id":"fixture-task"}));
    assert!(events.iter().any(
        |event| event["type"] == "response.function_call_arguments.done"
            && event["arguments"] == call["arguments"]
    ));

    let follow_up = call_devin(
        &state,
        AppKind::Codex,
        "/v1/responses",
        json!({
            "model":"devin/swe-2","tools":tools,"store":false,"stream":true,
            "input":[user_item,call,{"type":"function_call_output","call_id":call["call_id"],"output":"fixture output"}],
        }),
        StatusCode::OK,
    )
    .await;
    assert!(devin_events(&follow_up)
        .iter()
        .any(|event| event["type"] == "response.completed"));

    let requests = upstream.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for request in requests.iter() {
        let [task_output, other] = request.tools.as_slice() else {
            panic!("expected both declared tools");
        };
        assert_eq!(task_output.name, "TaskOutput");
        assert_eq!(
            task_output.description,
            "Retrieves task output. Takes a taskId parameter identifying the task."
        );
        let wire_schema: Value = serde_json::from_slice(&task_output.parameters).unwrap();
        assert_eq!(wire_schema, parameters);
        assert_eq!(other.name, "inspect_task");
        assert_eq!(other.description, description);
    }
    let prompts = &requests[1].prompts;
    assert!(prompts.iter().flat_map(|prompt| &prompt.calls).any(|call| {
        call.id == "devin/task-output"
            && call.name == "TaskOutput"
            && serde_json::from_str::<Value>(&call.arguments).unwrap() == args
    }));
    assert!(prompts.iter().any(|prompt| prompt.source == 4
        && prompt.result_id == "devin/task-output"
        && prompt.text.as_deref() == Some("fixture output")));
    server.abort();
}
