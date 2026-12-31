//! Offline, owner-only repair of the legacy Codex admission placeholder.
//! No network or credentials, no new inference and no manual balance updates.
//! The entire normal settlement is exercised even in the rollback-only preview.
use super::*;
use crate::domain::providers::model::{AppKind, ProviderType};
use crate::domain::sharing::router_contract::{ShareGrantManager, ShareTokenPeriod};
use crate::domain::sharing::shares::Share;
use crate::domain::usage::store::{InferenceOperation, UsageState};
use crate::domain::usage::value_pricing::{ExecutionModelPrice, ValueTokens};
use crate::logging::opaque_ref;
use serde_json::json;

fn receipt_key(reference: &str) -> String {
    format!("quota_write_repair_v1:{reference}")
}

pub(crate) fn receipt(dir: &Path, reference: &str, apply: Option<&str>) -> anyhow::Result<Value> {
    assert_committed(dir)?;
    let conn = open_database(&database_path(dir), true)?;
    let bytes: String = conn
        .query_row(
            "SELECT value FROM meta WHERE key=?1",
            [receipt_key(reference)],
            |r| r.get(0),
        )
        .context("write incident not found")?;
    let (hash, payload) = bytes.split_once(':').context("invalid repair receipt")?;
    ensure!(
        hash == sha256_hex(payload.as_bytes()),
        "repair receipt damaged"
    );
    let mut report: Value = serde_json::from_str(payload)?;
    ensure!(
        report["requestRef"] == reference && apply.is_none_or(|v| report["fingerprint"] == v),
        "receipt does not match preview"
    );
    report["status"] = json!("alreadyApplied");
    Ok(report)
}

pub(crate) fn legacy_receipt(log: &UsageLog) -> anyhow::Result<ValueTokens> {
    ensure!(
        log.provider_id == "pending-route"
            && log.provider_type == ProviderType::Codex
            && log.app == AppKind::Codex
            && log.operation == InferenceOperation::Responses
            && log.data_source.as_deref() == Some("router_share")
            && log.is_user_inference()
            && log.served_by_upstream()
            && log.stream_status.as_deref() == Some("completed")
            && log.usage_state == UsageState::Observed
            && !log.usage_estimated
            && log.attempt_count == 1
            && log.status_code == 200
            && !log.is_streaming
            && log.profile_id.is_none()
            && log.account_ref.is_none()
            && log.auth_identity_generation.is_none()
            && log.actual_model.is_none()
            && log.model.is_none()
            && log.requested_model.is_none()
            && log.reported_model_mismatch == Some(false)
            && !log.reported_model_conflict.unwrap_or(false)
            && log.reported_model.as_deref().is_some_and(|m| !m.is_empty())
            && log.reported_model_source.as_deref() == Some("sse.response.model")
            && log.effective_service_tier.is_none()
            && log.client_service_tier.is_none()
            && log.service_tier_decision.is_none()
            && log.reported_service_tier.as_deref() == Some("auto")
            && log.reported_service_tier_conflict == Some(true)
            && log.share_counter_tokens == Some(log.quota_tokens())
            && log.quota_tokens() > 0
            && log.image_summary.is_none()
            && log.image_count.is_none()
            && log.credit_usage.is_none()
            && log.media_task_id.is_none()
            && log.openai_background.is_none()
            && log.session_id.as_deref().is_some_and(|id| !id.is_empty()),
        "not the supported legacy Codex placeholder"
    );
    let resources = log
        .value_resources
        .as_ref()
        .context("no protocol receipt")?;
    resources.validate()?;
    let receipt = resources
        .codex_receipt
        .as_ref()
        .context("no driver receipt")?;
    let tokens = receipt.driver.context("missing driver tokens")?;
    ensure!(
        resources.source == "upstream.protocol"
            && !resources.estimated
            && resources.quantities.is_empty()
            && receipt.inventory_complete
            && !receipt.has_image_usage()
            && !receipt.image_called
            && !receipt.image_failed
            && receipt.reported_image_quality.is_none()
            && receipt.image_credits.is_none()
            && receipt.image_result.is_none()
            && !receipt.unattributed_shell
            && receipt.search_actions.unwrap_or(0) == 0
            && tokens.cache_write5m == 0
            && tokens.cache_write1h == 0
            && tokens.cache_write_unknown == 0
            && log.cache_creation_tokens.unwrap_or(0) == 0
            && log.cache_creation_details.is_none()
            && Some(tokens.raw_input()?) == log.raw_input_tokens
            && Some(tokens.fresh_input) == log.input_tokens
            && Some(tokens.output) == log.output_tokens
            && Some(tokens.cache_read) == log.cache_read_tokens
            && tokens.raw_input()?.checked_add(tokens.output) == Some(log.quota_tokens())
            && Some(log.quota_tokens()) == log.total_tokens,
        "driver receipt differs from Usage"
    );
    Ok(tokens)
}

/// The witness supplies a candidate only. The failed opening's digest must
/// independently prove its route, authorization generation, model, tier,
/// streaming flag and full image-tool summary for this exact request.
fn restore_route(tx: &Transaction<'_>, old: &UsageLog, share: &Share) -> anyhow::Result<UsageLog> {
    let mut stmt = tx.prepare(
        "SELECT payload_json,payload_sha256 FROM usage_records
        WHERE share_id=?1 AND created_at_ms BETWEEN ?2 AND ?3 AND archive_id IS NULL
        ORDER BY created_at_ms DESC LIMIT 128",
    )?;
    let start = to_sql_u128(old.started_at_ms)?;
    let mut rows = stmt.query(params![share.id, start.saturating_sub(600_000), start - 1])?;
    while let Some(row) = rows.next()? {
        let route = history::decode(row.get_ref(0)?.as_str()?, row.get_ref(1)?.as_str()?)?;
        if route.session_id != old.session_id
            || route.share_id != old.share_id
            || route.user_email != old.user_email
            || route.app != old.app
            || route.operation != old.operation
            || !route.served_by_upstream()
            || route.usage_state != UsageState::Observed
            || route.usage_estimated
            || route.provider_type != ProviderType::CodexOAuth
            || route.profile_id.as_deref() != Some("codex.openai_oauth")
            || route.account_ref.is_none()
            || route.auth_identity_generation.is_none()
            || !route.is_streaming
            || route.attempt_count != 1
            || route.service_tier_decision.as_deref() != Some("server_disabled")
            || route.effective_service_tier.is_some()
            || route.reported_service_tier.is_some()
            || route.reported_service_tier_conflict.unwrap_or(false)
            || route.actual_model != old.reported_model
            || route.model != old.reported_model
            || !share.bindings.iter().any(|b| {
                b.app == old.app
                    && b.provider_id == route.provider_id
                    && b.provider_type == route.provider_type
            })
        {
            continue;
        }
        let mut log = old.clone();
        log.provider_id = route.provider_id;
        log.provider_type = route.provider_type;
        log.provider_name = route.provider_name;
        log.profile_id = route.profile_id;
        log.bundle_id = route.bundle_id;
        log.family_id = route.family_id;
        log.supported_apps = route.supported_apps;
        log.auth_identity_generation = route.auth_identity_generation;
        log.account_ref = route.account_ref;
        log.model = route.model;
        log.actual_model = route.actual_model;
        log.actual_model_source = Some("verified_stream_opening".into());
        log.image_summary = route.image_summary;
        log.is_streaming = true;
        // On the original OAuth profile a disabled service tier never takes
        // pricing evidence from the generic API-key SSE parser. Preserve the
        // raw conflict on the receipt and use the frozen admission tier.
        log.reported_service_tier = None;
        log.reported_service_tier_conflict = None;
        log.service_tier_decision = Some("server_disabled".into());
        return Ok(log);
    }
    anyhow::bail!("no matching same-session OAuth route witness")
}

pub(crate) fn review(
    dir: &Path,
    id: &str,
    key: &str,
    payload: &str,
    apply: Option<&str>,
    prove: impl FnOnce(&UsageLog, &UsageLog) -> anyhow::Result<()>,
) -> anyhow::Result<Value> {
    assert_committed(dir)?;
    let mut conn = open_database(&database_path(dir), false)?;
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let old = counters::verified_tokens_in(dir, &tx, id, false)?;
    struct Admission {
        scope: String,
        epoch: String,
        window: String,
        pricing_revision: String,
        model: String,
        tariff: String,
        raw: String,
        hash: String,
    }
    let Admission { scope, epoch, window, pricing_revision, model, tariff, raw, hash } = tx.query_row(
        "SELECT a.scope,a.policy_epoch,a.window_id,a.pricing_revision,a.effective_model,
                a.frozen_tariff_json,f.fact_json,f.fact_sha256
         FROM value_quota_attempts a JOIN quota_metering_facts f USING(request_id,attempt_id,scope)
         WHERE a.request_id=?1 AND a.attempt_id='1' AND a.started_at_ms=?2 AND f.started_at_ms=?2
           AND f.quota_tokens=?3 AND f.request_count=1 AND f.usage_revision=?4 AND a.usage_revision=?4+1
           AND a.effective_tier='standard' AND a.metering_status='conservative'
           AND a.observation_sha256 LIKE 'synthetic:%' AND a.evidence_due_ms IS NOT NULL
           AND a.pending_risk_picos='0' AND a.usage_picos='0' AND a.quota_enforced=1
           AND a.settlement_version=2 AND a.compacted_at_ms IS NULL AND a.unpriced_reason IS NULL
           AND NOT EXISTS(SELECT 1 FROM market_settlement_requests WHERE request_id=?1)
           AND NOT EXISTS(SELECT 1 FROM value_async_tasks WHERE request_id=?1)
           AND NOT EXISTS(SELECT 1 FROM value_quota_receipt_corrections WHERE request_id=?1)
           AND NOT EXISTS(SELECT 1 FROM value_quota_attempts WHERE request_id=?1 AND attempt_id!='1')
           AND NOT EXISTS(SELECT 1 FROM quota_metering_facts WHERE request_id=?1 AND attempt_id!='1')
           AND NOT EXISTS(SELECT 1 FROM meta WHERE key IN
               ('value_quota_blocked:'||a.scope,'value_quota_blocked:'||a.scope||':'||a.window_id))",
        params![id, to_sql_u128(old.started_at_ms)?, old.quota_tokens(), old.usage_revision],
        |r| Ok(Admission {
            scope: r.get(0)?, epoch: r.get(1)?, window: r.get(2)?, pricing_revision: r.get(3)?,
            model: r.get(4)?, tariff: r.get(5)?, raw: r.get(6)?, hash: r.get(7)?,
        }))
        .context("no unique conservative owner settlement")?;
    let tariff = value_quota::resolve_frozen_tariff(&tx, id, "1", tariff)?;
    ensure!(sha256_hex(raw.as_bytes()) == hash, "metering fact damaged");
    let fact: Value = serde_json::from_str(&raw)?;
    let owner: value_quota::Scope = serde_json::from_str(&scope)?;
    ensure!(
        owner.key()? == scope
            && owner.entitlement_id.is_none()
            && Some(&owner.share_id) == old.share_id.as_ref()
            && Some(&owner.email) == old.user_email.as_ref()
            && old.reported_model.as_ref() == Some(&model)
            && fact["model"] == model
            && fact["tier"] == "standard"
            && fact["verified"] == true
            && fact["evidenceOnly"] == true
            && fact["outcome"] == "unknown"
            && fact["reportedModel"] == model
            && fact["observedTier"].is_null()
            && fact["tokens"].is_null()
            && fact["resources"].is_null()
            && fact["attribution"] == serde_json::to_value(&old.quota_attribution)?,
        "incompatible admission evidence"
    );
    let (data, digest): (String, String) = tx.query_row(
        "SELECT payload_json,payload_sha256 FROM shares WHERE share_id=?1",
        [&owner.share_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    ensure!(
        sha256_hex(data.as_bytes()) == digest,
        "share digest mismatch"
    );
    let share: Share = serde_json::from_str(&data)?;
    let grant = share
        .user_grants
        .get(&owner.email)
        .context("missing grant")?;
    let cycle = grant
        .account_quota_cycle
        .as_ref()
        .context("missing cycle")?;
    let attr = old
        .quota_attribution
        .as_ref()
        .context("missing attribution")?;
    ensure!(
        share.id == owner.share_id
            && share.owner_email.as_ref() == Some(&owner.email)
            && grant.active
            && grant.entitlement_id.is_none()
            && grant.manager == ShareGrantManager::Owner
            && grant.policy.token_period == ShareTokenPeriod::AccountReset
            && grant.policy.value_quota.is_some()
            && grant.value_metering.as_ref().is_some_and(|m| {
                m.quota_policy_epoch == epoch && m.value_metered_from_ms <= attr.started_at_ms
            })
            && share.router_url.as_ref() == Some(&owner.router_url)
            && cycle.value_window_id() == window
            && cycle.contains(attr.started_at_ms)
            && cycle.source_ref == attr.source_ref
            && cycle.source_epoch == attr.source_epoch
            && cycle.bucket_id == attr.bucket_id,
        "owner, policy or cycle changed"
    );
    let price: ExecutionModelPrice = serde_json::from_str(&tariff)?;
    let amount = price.price("standard", &legacy_receipt(&old)?)?.usage_picos;
    ensure!(amount > 0, "invalid frozen price");
    let mut log = restore_route(&tx, &old, &share)?;
    prove(&old, &log)?;
    let reference = opaque_ref("request", id);
    let fingerprint = sha256_hex(&serde_json::to_vec(&(
        key,
        payload,
        old.metering_digest()?,
        log.metering_digest()?,
        old.usage_revision,
        &scope,
        &epoch,
        &window,
        &pricing_revision,
        &digest,
        &hash,
        sha256_hex(tariff.as_bytes()),
        amount,
    ))?);
    ensure!(
        apply.is_none_or(|v| v == fingerprint),
        "stale repair preview"
    );
    log.usage_revision = old
        .usage_revision
        .checked_add(1)
        .context("revision overflow")?;
    log.router_export_sequence = history::next_export_sequence(&tx)?;
    log.reset_router_sync_state();
    upsert_usage_row(&tx, &log)?;
    quota::upsert_log(&tx, &log)?;
    value_quota::evidence::capture_log(&tx, &log, None)?;
    value_quota::settle_usage_log(&tx, &log)?;
    let settled = counters::verified_tokens_in(dir, &tx, id, false)?;
    counters::verify_metering(&tx, &settled, true, false)?;
    let billed: String = tx.query_row(
        "SELECT usage_picos FROM value_quota_attempts WHERE request_id=?1
         AND attempt_id='1' AND usage_revision=?2+1 AND evidence_due_ms IS NULL AND metering_status='observed'",
        params![id, log.usage_revision],
        |r| r.get(0),
    )?;
    ensure!(
        settled.quota_tokens() == old.quota_tokens()
            && settled.share_counter_tokens == old.share_counter_tokens
            && settled.metering_digest()? == log.metering_digest()?
            && billed == amount.to_string(),
        "corrected settlement did not match receipt and frozen tariff"
    );
    let mut report = json!({
        "requestRef": reference, "fingerprint": fingerprint, "status": "preview",
        "beforePicos": "0", "afterPicos": billed, "quotaTokens": old.quota_tokens(),
        "fromRevision": old.usage_revision, "toRevision": log.usage_revision,
        "beforeDigest": old.metering_digest()?, "afterDigest": log.metering_digest()?,
        "originalTier": old.reported_service_tier,
        "originalTierConflict": old.reported_service_tier_conflict,
        "admittedTier": "standard", "originalFactHash": hash,
    });
    if apply.is_none() {
        tx.rollback()?;
        return Ok(report);
    }
    report["status"] = json!("applied");
    report["recordedAtMs"] = json!(now_ms());
    let json = serde_json::to_string(&report)?;
    tx.execute(
        "INSERT INTO meta(key,value) VALUES(?1,?2)",
        params![
            receipt_key(&reference),
            format!("{}:{json}", sha256_hex(json.as_bytes()))
        ],
    )?;
    ensure!(
        tx.execute(
            "DELETE FROM meta WHERE key=?1 AND value=?2",
            params![
                format!("quota_issue:{key}"),
                format!("{}:{payload}", sha256_hex(payload.as_bytes()))
            ]
        )? == 1,
        "write incident changed"
    );
    bump_repository_generation(&tx)?;
    tx.commit()?;
    Ok(report)
}
