// Included in ledger tests. CI only; no live model or network access.
fn resource_fixture() -> (Connection, Scope, Window, ValueQuota, String) {
    let (mut conn, scope, window, mut quota, old) = setup();
    let json: String = conn
        .query_row(
            "SELECT payload_json FROM value_pricing_snapshots WHERE revision=?1",
            [&old],
            |r| r.get(0),
        )
        .unwrap();
    let mut snapshot: PricingSnapshot = serde_json::from_str(&json).unwrap();
    snapshot.schema_version = 2;
    snapshot.tariff_policy_id = crate::domain::usage::value_pricing::RESOURCE_TARIFF_POLICY.into();
    snapshot.models.get_mut("model").unwrap().resources = BTreeMap::from([
        ("image.output".into(), "1000000000".into()),
        ("video.output_millisecond".into(), "1000000".into()),
        ("audio.input_token".into(), "2000000".into()),
    ]);
    let revision = snapshot.revision().unwrap();
    let tx = conn.transaction().unwrap();
    install_in_tx(&tx, &scope, &revision, &snapshot, 1).unwrap();
    tx.commit().unwrap();
    quota.tariff_policy_id = crate::domain::usage::value_pricing::RESOURCE_TARIFF_POLICY.into();
    (conn, scope, window, quota, revision)
}
fn resource_admission<'a>(
    scope: &'a Scope,
    window: &'a Window,
    quota: &'a ValueQuota,
    revision: &'a str,
    request: &'a str,
    resource: (&str, u64),
    text: bool,
) -> Admission<'a> {
    Admission {
        attribution: None,
        policy_epoch: "epoch",
        resource_plan: Some(crate::domain::usage::value_pricing::ResourcePlan {
            codex_tools: None,
            soft_limit: false,
            codex_tool_billing: false,
            openai_public: false,
            public_model: None,
            public_features: vec![],
            socket_parent: false,
            text_output_only: false,
            gemini_image_input: false,
            invalid_reason: None,
            policy_revision: None,
            previous_response_id: None,
            binding_fingerprint: None,
            continuation: false,
            operations: Vec::new(),
            quantities: BTreeMap::from([(resource.0.into(), resource.1)]),
            requires_v2: true,
            text_tokens: text,
        }),
        enforce: true,
        scope,
        window,
        quota,
        pricing_revision: revision,
        request_id: request,
        attempt_id: "1",
        effective_model: "model",
        effective_tier: "standard",
        started_at_ms: 1,
        estimate: RiskEstimate {
            input_tokens: 100,
            output_tokens: 100,
        },
        parallel_limit: Some(4),
    }
}
fn market_scope(scope: &Scope) -> Scope {
    Scope {
        entitlement_id: Some("contract".into()),
        ..scope.clone()
    }
}
#[test]
fn resource_admission_refuses_market_missing_prices_and_v1_before_any_attempt() {
    let (mut conn, owner, window, quota, revision) = resource_fixture();
    let scope = market_scope(&owner);
    let tx = conn.transaction().unwrap();
    // Owner-managed: an unpriced resource is an explicit $0 attempt.
    admit_in_tx(
        &tx,
        &resource_admission(
            &owner,
            &window,
            &quota,
            &revision,
            "owner-bad",
            ("tool.web_search", 1),
            true,
        ),
    )
    .unwrap();
    assert_eq!(
        tx.query_row(
            "SELECT unpriced_reason FROM value_quota_attempts WHERE request_id='owner-bad'",
            [],
            |r| r.get::<_, Option<String>>(0)
        )
        .unwrap()
        .as_deref(),
        Some("resource_unpriced")
    );
    let bad = resource_admission(
        &scope,
        &window,
        &quota,
        &revision,
        "bad",
        ("tool.web_search", 1),
        true,
    );
    let error = admit_in_tx(&tx, &bad).unwrap_err();
    assert_eq!(
        error.downcast_ref::<PriceRejection>().unwrap().reason_code,
        "resource_unpriced"
    );
    let old = ValueQuota {
        tariff_policy_id: "api-equivalent-v1".into(),
        ..quota.clone()
    };
    let valid = resource_admission(
        &scope,
        &window,
        &old,
        &revision,
        "old",
        ("image.output", 1),
        false,
    );
    assert!(admit_in_tx(&tx, &valid)
        .unwrap_err()
        .to_string()
        .contains("RESOURCE_POLICY_REQUIRED"));
    assert_eq!(
        tx.query_row(
            "SELECT count(*) FROM value_quota_attempts WHERE request_id!='owner-bad'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}
#[test]
fn media_observation_revises_a_bound_once_and_retains_facts_after_compaction() {
    use crate::domain::usage::store::{InferenceOperation, RequestKind};
    let (mut conn, scope, window, quota, revision) = resource_fixture();
    let tx = conn.transaction().unwrap();
    let a = resource_admission(
        &scope,
        &window,
        &quota,
        &revision,
        "image",
        ("image.output/1024x1024/high", 3),
        false,
    );
    admit_in_tx(&tx, &a).unwrap();
    settle_outcome_in_tx(&tx, "image", "1", AttemptOutcome::Unknown, true).unwrap();
    assert_eq!(
        status_in_tx(&tx, &scope, &window)
            .unwrap()
            .pending_risk_picos,
        "3000000000"
    );
    let mut log = log_for(&scope, "image");
    log.operation = InferenceOperation::ImageGeneration;
    log.request_kind = RequestKind::Image;
    log.image_count = Some(2);
    log.usage_revision = 1;
    log.attempt_count = 1;
    assert!(settle_log_in_tx(&tx, &log, false).unwrap());
    assert!(!settle_log_in_tx(&tx, &log, false).unwrap());
    assert_eq!(
        status_in_tx(&tx, &scope, &window).unwrap().used_picos,
        "2000000000"
    );
    compact_in_tx(&tx, 2, 3).unwrap();
    assert!(read_attempt_meta(&tx, "image", "1").unwrap().is_some());
    log.image_count = Some(1);
    log.usage_revision += 1;
    assert!(settle_log_in_tx(&tx, &log, false).unwrap());
    assert_eq!(
        status_in_tx(&tx, &scope, &window).unwrap().used_picos,
        "1000000000"
    );
}
#[test]
fn estimated_resources_keep_the_bound_until_trusted_evidence_arrives() {
    use crate::domain::usage::{
        store::{InferenceOperation, RequestKind},
        value_pricing::{ResourceUsage, RESOURCE_ESTIMATE_VERSION},
    };
    let (mut conn, scope, window, quota, revision) = resource_fixture();
    let tx = conn.transaction().unwrap();
    admit_in_tx(
        &tx,
        &resource_admission(
            &scope,
            &window,
            &quota,
            &revision,
            "estimated-image",
            ("image.output", 3),
            false,
        ),
    )
    .unwrap();
    let mut log = log_for(&scope, "estimated-image");
    log.operation = InferenceOperation::ImageGeneration;
    log.request_kind = RequestKind::Image;
    log.attempt_count = 1;
    for (revision, count, estimated, expected) in [
        (1, 1, true, "0"),
        (2, 5, true, "0"),
        (3, 1, false, "1000000000"),
    ] {
        log.usage_revision = revision;
        log.value_resources = Some(ResourceUsage {
            codex_receipt: None,
            response_id: None,
            quantities: BTreeMap::from([("image.output".into(), count)]),
            source: "upstream.protocol".into(),
            estimated,
            version: RESOURCE_ESTIMATE_VERSION.into(),
        });
        assert!(settle_log_in_tx(&tx, &log, false).unwrap());
        let status = status_in_tx(&tx, &scope, &window).unwrap();
        assert_eq!(status.used_picos, expected);
        assert_eq!(
            status.metering_status,
            if estimated { "pending" } else { "observed" }
        );
    }
}
#[test]
fn unexpected_unpriced_market_resources_retain_risk_and_fence_only_their_window() {
    use crate::domain::usage::{
        store::{InferenceOperation, RequestKind},
        value_pricing::{ResourceUsage, RESOURCE_ESTIMATE_VERSION},
    };
    let (mut conn, owner, window, quota, revision) = resource_fixture();
    let scope = market_scope(&owner);
    let tx = conn.transaction().unwrap();
    tx.execute(
        "INSERT INTO value_quota_coverage(scope,collected_from_ms) VALUES(?1,0)",
        [scope.key().unwrap()],
    )
    .unwrap();
    admit_in_tx(
        &tx,
        &resource_admission(
            &scope,
            &window,
            &quota,
            &revision,
            "unexpected-resource",
            ("image.output", 1),
            false,
        ),
    )
    .unwrap();
    let mut log = log_for(&scope, "unexpected-resource");
    log.operation = InferenceOperation::ImageGeneration;
    log.request_kind = RequestKind::Image;
    log.attempt_count = 1;
    log.value_resources = Some(ResourceUsage {
        codex_receipt: None,
        response_id: None,
        quantities: BTreeMap::from([("tool.web_search".into(), 1)]),
        source: "upstream.protocol".into(),
        estimated: false,
        version: RESOURCE_ESTIMATE_VERSION.into(),
    });
    super::super::upsert_usage_row(&tx, &log).unwrap();
    settle_usage_log_isolated(&tx, &log).unwrap();
    assert_eq!(
        tx.query_row(
            "SELECT value FROM meta WHERE key=?1",
            [block_key(&scope.key().unwrap(), &window.id)],
            |r| r.get::<_, String>(0),
        )
        .unwrap(),
        "settlement_requires_reconcile"
    );
    let attempt = read_attempt_row(&tx, "unexpected-resource", "1")
        .unwrap()
        .unwrap();
    assert_eq!(attempt.7, "1000000000");
    assert_eq!(attempt.8, "pending");
    // The open review is for the owner; the next request still goes on.
    admit_in_tx(
        &tx,
        &resource_admission(
            &scope,
            &window,
            &quota,
            &revision,
            "after-block",
            ("image.output", 1),
            false,
        ),
    )
    .unwrap();
    let other = Scope {
        email: "other@example.com".into(),
        ..scope.clone()
    };
    tx.execute(
        "INSERT INTO value_quota_coverage(scope,collected_from_ms) VALUES(?1,0)",
        [other.key().unwrap()],
    )
    .unwrap();
    admit_in_tx(
        &tx,
        &resource_admission(
            &other,
            &window,
            &quota,
            &revision,
            "other-resource",
            ("image.output", 1),
            false,
        ),
    )
    .unwrap();
}
#[test]
fn unexpected_unpriced_owner_resources_charge_priced_dimensions_with_a_reason() {
    use crate::domain::usage::{
        store::{InferenceOperation, RequestKind},
        value_pricing::{ResourceUsage, RESOURCE_ESTIMATE_VERSION},
    };
    let (mut conn, scope, window, quota, revision) = resource_fixture();
    let tx = conn.transaction().unwrap();
    admit_in_tx(
        &tx,
        &resource_admission(
            &scope,
            &window,
            &quota,
            &revision,
            "owner-resource",
            ("image.output", 1),
            false,
        ),
    )
    .unwrap();
    let mut log = log_for(&scope, "owner-resource");
    log.operation = InferenceOperation::ImageGeneration;
    log.request_kind = RequestKind::Image;
    log.attempt_count = 1;
    log.image_count = Some(1);
    log.value_resources = Some(ResourceUsage {
        codex_receipt: None,
        response_id: None,
        quantities: BTreeMap::from([("tool.web_search".into(), 1)]),
        source: "upstream.protocol".into(),
        estimated: false,
        version: RESOURCE_ESTIMATE_VERSION.into(),
    });
    assert!(!settle_usage_log_isolated(&tx, &log).unwrap());
    assert!(!window_blocked(&tx, &scope.key().unwrap(), &window.id).unwrap());
    let row: (String, String, Option<String>) = tx
        .query_row(
            "SELECT usage_picos,metering_status,unpriced_reason FROM value_quota_attempts WHERE request_id='owner-resource'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    // The priced image is charged; the unpriced search counts as $0.
    assert_eq!(row.0, "1000000000");
    assert_ne!(row.1, "pending");
    assert_eq!(row.2.as_deref(), Some("resource_unpriced"));
}
#[test]
fn pending_log_does_not_disarm_body_terminal_settlement() {
    let (mut conn, scope, window, quota, revision) = setup();
    let tx = conn.transaction().unwrap();
    let mut a = resource_admission(
        &scope,
        &window,
        &quota,
        &revision,
        "cancel",
        ("image.output", 1),
        true,
    );
    a.resource_plan = None;
    admit_in_tx(&tx, &a).unwrap();
    let mut log = log_for(&scope, "cancel");
    log.attempt_count = 1;
    log.is_streaming = true;
    log.stream_status = Some("pending".into());
    log.input_tokens = Some(10);
    log.output_tokens = Some(0);
    settle_log_in_tx(&tx, &log, false).unwrap();
    assert!(settle_outcome_in_tx(&tx, "cancel", "1", AttemptOutcome::Unknown, true).unwrap());
    let status = status_in_tx(&tx, &scope, &window).unwrap();
    assert_eq!(status.pending_risk_picos, "190000000");
    assert_eq!(status.metering_status, "pending");
    assert_eq!(status.used_picos, "10000000");
}
#[test]
fn muse_original_media_receipt_settles_each_reserved_attempt_once() {
    use crate::domain::{
        providers::model::ProviderType,
        usage::{
            store::{InferenceOperation, RequestKind},
            value_pricing::{ResourceUsage, RESOURCE_ESTIMATE_VERSION},
        },
    };
    for (operation, kind, resource, count, cost) in [
        (
            InferenceOperation::ImageGeneration,
            RequestKind::Image,
            "image.output",
            1,
            "1000000000",
        ),
        (
            InferenceOperation::VideoGeneration,
            RequestKind::Video,
            "video.output_millisecond",
            3750,
            "3750000000",
        ),
    ] {
        let (mut conn, scope, window, quota, revision) = resource_fixture();
        let tx = conn.transaction().unwrap();
        admit_in_tx(
            &tx,
            &resource_admission(
                &scope,
                &window,
                &quota,
                &revision,
                "generation",
                (resource, count * 2),
                false,
            ),
        )
        .unwrap();
        resource_tasks::attach_task_in_tx(&tx, "generation", "1", "muse-job", i64::MAX).unwrap();
        tx.commit().unwrap();

        let tx = conn.transaction().unwrap();
        let mut log = log_for(&scope, "generation");
        log.provider_type = ProviderType::MuseWeb;
        log.operation = operation;
        log.request_kind = kind;
        log.attempt_count = 1;
        log.media_task_id = Some("muse-job".into());
        log.media_status = Some("completed".into());
        log.usage_revision = 1;
        log.value_resources = Some(ResourceUsage {
            codex_receipt: None,
            response_id: None,
            quantities: BTreeMap::from([(resource.into(), count)]),
            source: "muse_web_result".into(),
            estimated: false,
            version: RESOURCE_ESTIMATE_VERSION.into(),
        });
        let task_status = || {
            tx.query_row(
                "SELECT status FROM value_async_tasks WHERE task_id='muse-job'",
                [],
                |r| r.get::<_, String>(0),
            )
            .unwrap()
        };
        let mut foreign = log.clone();
        foreign.user_email = Some("foreign@example.test".into());
        assert!(settle_usage_log(&tx, &foreign).is_err());
        assert_eq!(task_status(), "pending");
        for _ in 0..2 {
            settle_usage_log(&tx, &log).unwrap();
            assert_eq!(task_status(), "completed");
            assert_eq!(status_in_tx(&tx, &scope, &window).unwrap().used_picos, cost);
        }
    }
}

#[test]
fn async_task_polling_survives_reopen_deduplicates_and_preserves_original_owner() {
    use crate::domain::usage::store::{InferenceOperation, RequestKind};
    let (mut conn, scope, window, quota, revision) = resource_fixture();
    {
        let tx = conn.transaction().unwrap();
        admit_in_tx(
            &tx,
            &resource_admission(
                &scope,
                &window,
                &quota,
                &revision,
                "generation",
                ("video.output_millisecond", 10000),
                false,
            ),
        )
        .unwrap();
        tx.execute("INSERT INTO value_async_tasks VALUES(?1,'task','generation','1','pending',9223372036854775807,NULL)",[scope.key().unwrap()]).unwrap();
        tx.commit().unwrap();
    }
    let path = std::env::temp_dir().join(format!(
        "value-task-{}-{}.sqlite",
        std::process::id(),
        crate::domain::sharing::quota_cycle::opaque_id()
    ));
    conn.execute("VACUUM INTO ?1", [path.to_str().unwrap()])
        .unwrap();
    drop(conn);
    let mut conn = Connection::open(&path).unwrap();
    let tx = conn.transaction().unwrap();
    assert!(
        sweep_candidates(&tx, 100, 10).unwrap().is_empty(),
        "live async work remains reserved after restart"
    );
    let mut poll = log_for(&scope, "poll-1");
    poll.operation = InferenceOperation::VideoStatus;
    poll.request_kind = RequestKind::Video;
    poll.media_task_id = Some("task".into());
    poll.parent_request_id = Some("generation".into());
    poll.media_status = Some("completed".into());
    poll.video_duration_seconds = Some(2);
    let mut foreign = poll.clone();
    foreign.user_email = Some("foreign@example.test".into());
    assert!(resource_tasks::observe_task_in_tx(&tx, &foreign).is_err());
    // A failed task with partial duration is still an unknown outcome. Its
    // request bound remains until a trustworthy terminal success revises it.
    let mut failed = poll.clone();
    failed.media_status = Some("failed".into());
    assert!(resource_tasks::observe_task_in_tx(&tx, &failed).unwrap());
    assert_eq!(
        status_in_tx(&tx, &scope, &window).unwrap().used_picos,
        "2000000000"
    );
    assert_eq!(
        status_in_tx(&tx, &scope, &window)
            .unwrap()
            .pending_risk_picos,
        "8000000000"
    );
    assert!(resource_tasks::observe_task_in_tx(&tx, &poll).unwrap());
    assert!(!resource_tasks::observe_task_in_tx(&tx, &poll).unwrap());
    assert_eq!(
        status_in_tx(&tx, &scope, &window).unwrap().used_picos,
        "2000000000"
    );
    assert_eq!(
        tx.query_row("SELECT count(*) FROM value_quota_attempts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    let mut stale_failure = poll.clone();
    stale_failure.media_status = Some("failed".into());
    assert!(!resource_tasks::observe_task_in_tx(&tx, &stale_failure).unwrap());
    assert_eq!(
        status_in_tx(&tx, &scope, &window).unwrap().used_picos,
        "2000000000"
    );
    tx.commit().unwrap();
    drop(conn);
    let _ = std::fs::remove_file(path);
}

#[test]
fn capability_response_identity_without_quantities_keeps_resource_risk_until_observed() {
    use crate::domain::usage::value_pricing::ResourceUsageObserver;
    let (mut conn, scope, window, quota, revision) = resource_fixture();
    let tx = conn.transaction().unwrap();
    admit_in_tx(
        &tx,
        &resource_admission(
            &scope,
            &window,
            &quota,
            &revision,
            "identity-only",
            ("image.output", 3),
            false,
        ),
    )
    .unwrap();
    let mut observer = ResourceUsageObserver::default();
    observer.observe(&serde_json::json!({"id":"response-identity","status":"completed"}));
    let mut log = log_for(&scope, "identity-only");
    log.attempt_count = 1;
    log.effective_service_tier = Some("standard".into());
    log.value_resources = observer.usage();
    assert!(settle_log_in_tx(&tx, &log, false).unwrap());
    let status = status_in_tx(&tx, &scope, &window).unwrap();
    assert_eq!(status.used_picos, "0");
    assert_eq!(status.pending_risk_picos, "3000000000");
    assert_eq!(status.metering_status, "pending");
    log.usage_revision += 1;
    log.image_count = Some(1);
    assert!(settle_log_in_tx(&tx, &log, false).unwrap());
    assert_eq!(
        status_in_tx(&tx, &scope, &window).unwrap().used_picos,
        "1000000000"
    );
}

#[test]
fn capability_partial_prices_charge_known_text_and_resources_independently() {
    use crate::domain::usage::value_pricing::{ResourceUsage, RESOURCE_ESTIMATE_VERSION};
    let (mut conn, scope, window, quota, revision) = resource_fixture();
    let tx = conn.transaction().unwrap();
    let mut admission = resource_admission(
        &scope,
        &window,
        &quota,
        &revision,
        "partial-prices",
        ("image.output", 1),
        true,
    );
    admission
        .resource_plan
        .as_mut()
        .unwrap()
        .quantities
        .insert("tool.web_search".into(), 8);
    admit_in_tx(&tx, &admission).unwrap();
    let mut log = unpriced_log(&scope, "partial-prices", "model", Some((10, 2)));
    log.effective_service_tier = Some("standard".into());
    log.value_resources = Some(ResourceUsage {
        codex_receipt: None,
        response_id: None,
        quantities: BTreeMap::from([("image.output".into(), 2), ("tool.web_search".into(), 1)]),
        source: "upstream.protocol".into(),
        estimated: false,
        version: RESOURCE_ESTIMATE_VERSION.into(),
    });
    settle_log_in_tx(&tx, &log, false).unwrap();
    let (amount, _, reason) = attempt_state(&tx, "partial-prices");
    assert_eq!(amount, "2012000000"); // 12 text tokens plus two priced images.
    assert_eq!(reason.as_deref(), Some("resource_unpriced"));
    assert!(!settle_log_in_tx(&tx, &log, false).unwrap());
}

#[test]
fn capability_resource_price_survives_a_missing_text_tariff() {
    let (mut conn, scope, window, quota, old) = resource_fixture();
    let json: String = conn
        .query_row(
            "SELECT payload_json FROM value_pricing_snapshots WHERE revision=?1",
            [old],
            |r| r.get(0),
        )
        .unwrap();
    let mut snapshot: PricingSnapshot = serde_json::from_str(&json).unwrap();
    snapshot.models.get_mut("model").unwrap().rates.clear();
    let revision = snapshot.revision().unwrap();
    let tx = conn.transaction().unwrap();
    install_in_tx(&tx, &scope, &revision, &snapshot, 2).unwrap();
    let admission = resource_admission(
        &scope,
        &window,
        &quota,
        &revision,
        "resource-only-price",
        ("image.output", 2),
        true,
    );
    assert_eq!(
        admit_in_tx(&tx, &admission).unwrap().reserved_picos,
        2_000_000_000
    );
    let mut log = unpriced_log(&scope, "resource-only-price", "model", Some((10, 2)));
    log.image_count = Some(1);
    log.effective_service_tier = Some("standard".into());
    settle_log_in_tx(&tx, &log, false).unwrap();
    let (amount, status, reason) = attempt_state(&tx, "resource-only-price");
    assert_eq!(amount, "1000000000");
    assert_eq!(status, "conservative");
    assert!(reason.is_some());
}

const SEARCH_PRICE: &str = "tool.web_search/codex-v1/http/web_search";
const TEST_BINDING: &str = "fixture-binding";

fn hosted_fixture(
    key: &str,
    rate: &str,
    limit: &str,
) -> (Connection, Scope, Window, ValueQuota, String) {
    use crate::domain::usage::value_pricing::codex_tools::verification_key;
    let (mut conn, scope, w, mut quota, revision) = resource_fixture();
    quota.limit_usd_micros = limit.into();
    let json: String = conn
        .query_row(
            "SELECT payload_json FROM value_pricing_snapshots WHERE revision=?1",
            [revision],
            |r| r.get(0),
        )
        .unwrap();
    let mut snapshot: PricingSnapshot = serde_json::from_str(&json).unwrap();
    let prices = &mut snapshot.models.get_mut("model").unwrap().resources;
    prices.insert(key.into(), rate.into());
    prices.insert(verification_key(TEST_BINDING, key), "0".into());
    let id = snapshot.revision().unwrap();
    let tx = conn.transaction().unwrap();
    install_in_tx(&tx, &scope, &id, &snapshot, 1).unwrap();
    tx.commit().unwrap();
    (conn, scope, w, quota, id)
}

fn hosted_admission<'a>(
    scope: &'a Scope,
    w: &'a Window,
    quota: &'a ValueQuota,
    revision: &'a str,
    id: &'a str,
    key: &str,
    n: u64,
) -> Admission<'a> {
    let mut a = resource_admission(scope, w, quota, revision, id, (key, n), false);
    let plan = a.resource_plan.as_mut().unwrap();
    plan.codex_tool_billing = true;
    plan.codex_tools = Some(
        crate::domain::usage::value_pricing::codex_tools::HostedToolRequest {
            verified_binding: Some(TEST_BINDING.into()),
            ..Default::default()
        },
    );
    a
}

fn hosted_observation<'a>(
    scope: &'a Scope,
    id: &'a str,
    rev: u64,
    key: &str,
    count: u64,
    complete: bool,
) -> Observation<'a> {
    use crate::domain::usage::value_pricing::{
        codex_tools::HostedToolReceipt, ResourceUsage, RESOURCE_ESTIMATE_VERSION,
    };
    Observation {
        request_id: id,
        attempt_id: "1",
        scope,
        effective_model: "model",
        effective_tier: "standard",
        reported_model: None,
        observed_tier: None,
        usage_revision: rev,
        synthetic: false,
        tokens: Some(Default::default()),
        resources: Some(ResourceUsage {
            source: "upstream.protocol".into(),
            version: RESOURCE_ESTIMATE_VERSION.into(),
            response_id: None,
            quantities: BTreeMap::from([(key.into(), count)]),
            estimated: false,
            codex_receipt: Some(HostedToolReceipt {
                inventory_complete: complete,
                ..Default::default()
            }),
        }),
        outcome: if complete {
            ObservedOutcome::Final
        } else {
            ObservedOutcome::Interrupted
        },
    }
}

fn tool_amounts(tx: &Transaction<'_>, id: &str) -> (String, String) {
    tx.query_row("SELECT t.gross_picos,a.usage_picos FROM value_quota_tool_charges t JOIN value_quota_attempts a USING(request_id,attempt_id) WHERE request_id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?))).unwrap()
}

#[test]
fn hosted_image_usage_without_an_output_waits_then_estimates_and_accepts_a_correction() {
    use crate::domain::usage::value_pricing::ResourceUsageObserver;
    let key = "image.output/codex-v1/http/gpt-image-2/1024x1024/medium";
    let (mut conn, scope, window, quota, revision) = hosted_fixture(key, "200000000000", "30000");
    let tx = conn.transaction().unwrap();
    let id = "missing-image";
    admit_in_tx(
        &tx,
        &hosted_admission(&scope, &window, &quota, &revision, id, key, 1),
    )
    .unwrap();
    let mut observer = ResourceUsageObserver::default();
    observer.observe(&serde_json::json!({"response":{"tool_usage":{"image_gen":{"images":1}}}}));
    assert!(observer.has_positive_usage());
    let terminal = serde_json::json!({"type":"response.completed","response":{"output":[],"usage":{"input_tokens":0,"output_tokens":0}}});
    observer.observe(&terminal);
    let mut log = unpriced_log(&scope, id, "model", Some((0, 0)));
    log.value_resources = observer.usage();
    settle_log_in_tx(&tx, &log, false).unwrap();
    assert_eq!(attempt_state(&tx, id).1, "pending");
    assert_eq!(tool_amounts(&tx, id), ("0".into(), "0".into()));
    settle_outcome_in_tx(&tx, id, "1", AttemptOutcome::Unknown, false).unwrap();
    assert_eq!(
        tool_amounts(&tx, id),
        ("200000000000".into(), "30000000000".into())
    );

    let mut corrected = ResourceUsageObserver::default();
    corrected.observe(&terminal);
    log.value_resources = corrected.usage();
    log.usage_revision += 1;
    settle_log_in_tx(&tx, &log, false).unwrap();
    assert_eq!(attempt_state(&tx, id).1, "observed");
    assert_eq!(tool_amounts(&tx, id), ("0".into(), "0".into()));
}

#[test]
fn hosted_value_quota_spends_remaining_once_and_never_collects_absorbed_usage_after_a_raise() {
    let key = "image.output/codex-v1/images/gpt-image-2/1024x1024/medium";
    let (mut conn, scope, w, quota, rev) = hosted_fixture(key, "200000000000", "30000");
    let raised = ValueQuota {
        limit_usd_micros: "1030000".into(),
        ..quota.clone()
    };
    let tx = conn.transaction().unwrap();
    let a = hosted_admission(&scope, &w, &quota, &rev, "edit", key, 1);
    assert_eq!(admit_in_tx(&tx, &a).unwrap().reserved_picos, 30_000_000_000);
    assert_eq!(
        admit_in_tx(
            &tx,
            &Admission {
                request_id: "busy",
                ..a.clone()
            }
        )
        .unwrap_err()
        .downcast_ref::<ValueQuotaRejection>()
        .unwrap()
        .kind,
        ValueQuotaRejectionKind::Busy
    );
    let receipt = hosted_observation(&scope, "edit", 1, key, 1, true);
    assert!(settle_in_tx(&tx, &receipt).unwrap());
    assert!(!settle_in_tx(&tx, &receipt).unwrap());
    assert_eq!(
        tool_amounts(&tx, "edit"),
        ("200000000000".into(), "30000000000".into())
    );
    assert_eq!(
        admit_in_tx(
            &tx,
            &Admission {
                request_id: "empty",
                ..a.clone()
            }
        )
        .unwrap_err()
        .downcast_ref::<ValueQuotaRejection>()
        .unwrap()
        .kind,
        ValueQuotaRejectionKind::Exhausted
    );
    let used = unsigned_decimal(&status_in_tx(&tx, &scope, &w).unwrap().used_picos).unwrap();
    assert_eq!(raised.limit_picos().unwrap() - used, 1_000_000_000_000);
    assert!(settle_in_tx(
        &tx,
        &Observation {
            usage_revision: 2,
            ..receipt.clone()
        }
    )
    .unwrap());
    assert_eq!(tool_amounts(&tx, "edit").1, "30000000000");
    compact_in_tx(&tx, 2, 3).unwrap();
    let evidence: String = tx
        .query_row(
            "SELECT evidence_json FROM value_quota_tool_charges WHERE request_id='edit'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&evidence).unwrap()["quantities"][key],
        1
    );
}

#[test]
fn hosted_value_quota_partial_receipts_expire_once_and_late_receipts_refund_only_real_debits() {
    let (mut conn, scope, w, q, rev) = hosted_fixture(SEARCH_PRICE, "10000000000", "30000");
    let tx = conn.transaction().unwrap();
    let a = hosted_admission(&scope, &w, &q, &rev, "search", SEARCH_PRICE, 20);
    admit_in_tx(&tx, &a).unwrap();
    let partial = hosted_observation(&scope, "search", 1, SEARCH_PRICE, 1, false);
    assert!(settle_in_tx(&tx, &partial).unwrap());
    assert_eq!(tool_amounts(&tx, "search").0, "10000000000");
    settle_outcome_in_tx(&tx, "search", "1", AttemptOutcome::Unknown, false).unwrap();
    assert_eq!(
        tool_amounts(&tx, "search"),
        ("200000000000".into(), "30000000000".into())
    );
    let stale = hosted_observation(&scope, "search", 2, SEARCH_PRICE, 0, false);
    settle_in_tx(&tx, &stale).unwrap();
    assert_eq!(tool_amounts(&tx, "search").0, "200000000000");
    settle_in_tx(
        &tx,
        &hosted_observation(&scope, "search", 3, SEARCH_PRICE, 8, true),
    )
    .unwrap();
    assert_eq!(
        tool_amounts(&tx, "search"),
        ("80000000000".into(), "30000000000".into())
    );
    let correction: (String, String) = tx.query_row(
        "SELECT before_picos,after_picos FROM value_quota_receipt_corrections WHERE request_id='search' AND to_revision=3",
        [], |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap();
    assert_eq!(correction, ("30000000000".into(), "30000000000".into()));
    settle_in_tx(
        &tx,
        &hosted_observation(&scope, "search", 4, SEARCH_PRICE, 1, true),
    )
    .unwrap();
    assert_eq!(
        tool_amounts(&tx, "search"),
        ("10000000000".into(), "10000000000".into())
    );
    settle_in_tx(
        &tx,
        &hosted_observation(&scope, "search", 5, SEARCH_PRICE, 0, true),
    )
    .unwrap();
    assert_eq!(tool_amounts(&tx, "search"), ("0".into(), "0".into()));
}

#[test]
fn hosted_replay_check_starts_with_tool_charges_for_one_request() {
    let (conn, scope, ..) = setup();
    let mut query = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {AMBIGUOUS_TOOL_ATTEMPT}"))
        .unwrap();
    let plan = query
        .query_map(params!["replay", scope.key().unwrap()], |row| {
            row.get::<_, String>(3)
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let mut searches = plan.iter().filter(|step| step.starts_with("SEARCH "));
    for (table, key) in [
        ("SEARCH t ", "(request_id=?)"),
        ("SEARCH a ", "(request_id=? AND attempt_id=?)"),
        (
            "SEARCH r ",
            "(request_id=? AND attempt_id=? AND usage_revision=?)",
        ),
    ] {
        assert!(
            searches
                .next()
                .is_some_and(|step| step.starts_with(table) && step.contains(key)),
            "{plan:?}"
        );
    }
}

#[test]
fn hosted_value_quota_requires_exact_price_and_binding_before_send_and_gates_replay() {
    let (mut conn, scope, w, q, rev) = hosted_fixture(SEARCH_PRICE, "10000000000", "30000");
    let tx = conn.transaction().unwrap();
    let a = hosted_admission(&scope, &w, &q, &rev, "replay", SEARCH_PRICE, 1);
    let mut wrong = a.clone();
    wrong
        .resource_plan
        .as_mut()
        .unwrap()
        .codex_tools
        .as_mut()
        .unwrap()
        .verified_binding = Some("other".into());
    assert!(admit_in_tx(&tx, &wrong)
        .unwrap_err()
        .to_string()
        .contains("not verified"));
    wrong.resource_plan.as_mut().unwrap().quantities =
        BTreeMap::from([(SEARCH_PRICE.replace("/http/", "/ws/"), 1)]);
    assert!(admit_in_tx(&tx, &wrong)
        .unwrap_err()
        .downcast_ref::<PriceRejection>()
        .is_some());
    admit_in_tx(&tx, &a).unwrap();
    let retry = Admission {
        attempt_id: "2",
        ..a.clone()
    };
    assert!(admit_in_tx(&tx, &retry)
        .unwrap_err()
        .to_string()
        .contains("replay"));
    settle_outcome_in_tx(&tx, "replay", "1", AttemptOutcome::NotSent, true).unwrap();
    admit_in_tx(&tx, &retry).unwrap();
    settle_outcome_in_tx(&tx, "replay", "2", AttemptOutcome::Unknown, false).unwrap();
    assert!(admit_in_tx(
        &tx,
        &Admission {
            attempt_id: "3",
            ..a
        }
    )
    .unwrap_err()
    .to_string()
    .contains("replay"));
}

#[test]
fn overlapping_hosted_and_plain_attempts_allocate_the_same_window_once() {
    let (mut conn, scope, w, q, rev) = hosted_fixture(SEARCH_PRICE, "10000000000", "30000");
    let tx = conn.transaction().unwrap();
    let a = hosted_admission(&scope, &w, &q, &rev, "one", SEARCH_PRICE, 1);
    admit_in_tx(&tx, &a).unwrap();
    let mut plain = resource_admission(&scope, &w, &q, &rev, "text", (SEARCH_PRICE, 0), true);
    plain.resource_plan.as_mut().unwrap().quantities.clear();
    plain.resource_plan.as_mut().unwrap().soft_limit = true;
    admit_in_tx(&tx, &plain).unwrap();
    settle_in_tx(
        &tx,
        &hosted_observation(&scope, "one", 1, SEARCH_PRICE, 2, true),
    )
    .unwrap();
    let o = Observation {
        resources: None,
        tokens: Some(ValueTokens {
            output: 20_000,
            ..Default::default()
        }),
        ..hosted_observation(&scope, "text", 1, SEARCH_PRICE, 0, true)
    };
    settle_in_tx(&tx, &o).unwrap();
    assert_eq!(
        tool_amounts(&tx, "text"),
        ("20000000000".into(), "10000000000".into())
    );
    assert_eq!(
        status_in_tx(&tx, &scope, &w).unwrap().used_picos,
        "30000000000"
    );
}

#[test]
fn openai_public_images_require_the_exact_variant_and_a_positive_tariff() {
    let (mut conn, scope, window, quota, old) = resource_fixture();
    let raw: String = conn
        .query_row(
            "SELECT payload_json FROM value_pricing_snapshots WHERE revision=?1",
            [&old],
            |r| r.get(0),
        )
        .unwrap();
    let mut snapshot: PricingSnapshot = serde_json::from_str(&raw).unwrap();
    let flare = "gpt-image-2.6-flare";
    let sibling = "gpt-image-2.6-sunburst";
    let key = "image.output/1024x1024/medium";
    let mut model = snapshot.models["model"].clone();
    model.resources = BTreeMap::from([(key.to_string(), "1000000000".into())]);
    snapshot.models.insert(flare.into(), model);
    snapshot.exact_aliases.insert(sibling.into(), flare.into());
    let revision = snapshot.revision().unwrap();
    let tx = conn.transaction().unwrap();
    install_in_tx(&tx, &scope, &revision, &snapshot, 2).unwrap();
    let mut a = resource_admission(
        &scope,
        &window,
        &quota,
        &revision,
        "openai-public-image",
        (key, 1),
        false,
    );
    a.resource_plan.as_mut().unwrap().openai_public = true;
    a.effective_model = sibling;
    let err = admit_in_tx(&tx, &a).unwrap_err();
    assert_eq!(
        err.downcast_ref::<PriceRejection>().unwrap().reason_code,
        "model_unpriced"
    );
    a.effective_model = flare;
    admit_in_tx(&tx, &a).unwrap();
    a.request_id = "openai-unpriced-size";
    a.resource_plan.as_mut().unwrap().quantities =
        BTreeMap::from([("image.output/1024x1024/high".into(), 1)]);
    let err = admit_in_tx(&tx, &a).unwrap_err();
    assert_eq!(
        err.downcast_ref::<PriceRejection>().unwrap().reason_code,
        "resource_unpriced"
    );
}

#[test]
fn public_tool_price_must_exist_even_for_a_permissive_owner() {
    let (mut conn, scope, window, quota, revision) = resource_fixture();
    let tx = conn.transaction().unwrap();
    let mut admission = resource_admission(
        &scope,
        &window,
        &quota,
        &revision,
        "public-key",
        ("tool.web_search", 1),
        true,
    );
    admission.resource_plan.as_mut().unwrap().openai_public = true;
    assert!(admit_in_tx(&tx, &admission).is_err());
    let count: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM value_quota_attempts WHERE request_id='public-key'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn market_daily_search_debits_observed_calls_once_and_stops_at_the_daily_limit() {
    use crate::domain::usage::value_pricing::ResourceUsageObserver;
    for key in [
        SEARCH_PRICE,
        "tool.web_search/codex-v1/ws/web_search",
        "tool.web_search",
    ] {
        let hosted = key != "tool.web_search";
        let (rate, limit) = if hosted {
            ("30000000000", "60000")
        } else {
            ("10000000000", "20000")
        };
        let (mut conn, owner, window, quota, rev) = hosted_fixture(key, rate, limit);
        let scope = market_scope(&owner);
        conn.execute(
            "INSERT INTO value_quota_coverage(scope,collected_from_ms) VALUES(?1,0)",
            [scope.key().unwrap()],
        )
        .unwrap();
        let tx = conn.transaction().unwrap();
        let a = if hosted {
            hosted_admission(&scope, &window, &quota, &rev, "daily", key, 2)
        } else {
            resource_admission(&scope, &window, &quota, &rev, "daily", (key, 8), false)
        };
        assert_eq!(
            admit_in_tx(&tx, &a).unwrap().reserved_picos,
            quota.limit_picos().unwrap()
        );
        let mut observer = ResourceUsageObserver::default();
        if hosted {
            observer.observe(&serde_json::json!({"type":"response.completed","response":{"output":[
                {"type":"web_search_call","id":"a","status":"completed","action":{"type":"search"}},
                {"type":"web_search_call","id":"b","status":"completed","action":{"type":"search"}}
            ]}}));
        } else {
            observer.observe(
                &serde_json::json!({"usage":{"server_tool_use":{"web_search_requests":2}}}),
            );
        }
        let raw = observer.usage().unwrap();
        let mut receipt = hosted_observation(&scope, "daily", 1, key, 2, true);
        receipt.resources = Some(if hosted {
            raw.codex_receipt
                .as_ref()
                .unwrap()
                .quantities(&raw, a.resource_plan.as_ref().unwrap())
        } else {
            raw
        });
        assert_eq!(receipt.resources.as_ref().unwrap().quantities[key], 2);
        assert!(settle_in_tx(&tx, &receipt).unwrap());
        assert!(!settle_in_tx(&tx, &receipt).unwrap());
        assert_eq!(
            status_with_coverage_in(&tx, &scope, &window, false)
                .unwrap()
                .used_picos,
            quota.limit_picos().unwrap().to_string()
        );
        let next = Admission {
            request_id: "next",
            ..a
        };
        assert_eq!(
            admit_in_tx(&tx, &next)
                .unwrap_err()
                .downcast_ref::<ValueQuotaRejection>()
                .unwrap()
                .kind,
            ValueQuotaRejectionKind::Exhausted
        );
    }
}
