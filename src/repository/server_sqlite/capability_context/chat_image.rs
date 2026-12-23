//! A chat bridge renders one driver result on the text attempt. Only that
//! rendering is exempt from the unplanned-output check, never the tool itself.
use super::*;
use crate::domain::{
    providers::model::ProviderType,
    sharing::capabilities::ShareOperation,
    usage::{
        image::SUBSCRIPTION_DEFAULT,
        store::InferenceOperation,
        value_pricing::{codex_tools, ResourceUsage},
    },
};

#[derive(Deserialize)]
struct DriverObservation {
    request_id: String,
    attempt_id: String,
    scope: value_quota::Scope,
    outcome: value_quota::ObservedOutcome,
    resources: ResourceUsage,
}

fn authorized_driver(plan: &ResourcePlan, installation: &str, binding: &str) -> bool {
    let key =
        format!("image.output/codex-v1/images-bridge/{SUBSCRIPTION_DEFAULT}/1024x1024/medium");
    plan.binding_fingerprint.as_deref() == Some(binding)
        && plan.soft_limit
        && plan.codex_tool_billing
        && plan.operations == [ShareOperation::ImageGenerate]
        && plan.quantities.len() == 1
        && plan.quantities.get(&key) == Some(&1)
        && plan.codex_tools.as_ref().is_some_and(|t| {
            t.serial_image
                && t.blocked.is_none()
                && t.surface == "images-bridge"
                && t.quantities == plan.quantities
                && t.verified_binding.as_ref()
                    == Some(&codex_tools::billing_binding(installation, binding))
        })
}

pub(super) fn verified_echo(
    conn: &Connection,
    log: &UsageLog,
    scope: &str,
    binding: &str,
    parent: &ResourcePlan,
) -> anyhow::Result<bool> {
    let Some(summary) = log.image_summary.as_ref().filter(|s| {
        s.entry == "chat"
            && s.action == "generate"
            && s.execution_mode.as_deref() == Some("bridge")
            && s.image_model.as_deref() == Some(SUBSCRIPTION_DEFAULT)
    }) else {
        return Ok(false);
    };
    let Some(usage) = log.value_resources.as_ref() else {
        return Ok(false);
    };
    let Some(image) = usage
        .codex_receipt
        .as_ref()
        .filter(|r| r.image_called && !r.image_failed && !r.has_image_usage())
        .and_then(|r| r.image_result.as_ref())
        .filter(|i| i.count == 1 && i.bytes > 0)
    else {
        return Ok(false);
    };
    if log.provider_type != ProviderType::CodexOAuth
        || !matches!(
            log.operation,
            InferenceOperation::Responses | InferenceOperation::ChatCompletions
        )
        || log.attempt_count == u32::MAX
        || log.image_count.is_some_and(|n| n > 1)
        || usage.estimated
        || usage.quantities.get("image.output") != Some(&1)
        || parent.binding_fingerprint.as_deref() != Some(binding)
        || !parent.soft_limit
        || !parent.text_tokens
        || parent.codex_tool_billing
    {
        return Ok(false);
    }
    // The driver commits before forwarding its output. The parent may still
    // be streaming. Match the same personal USD slot used at driver admission.
    let child = u32::MAX.to_string();
    let row = conn.query_row(
        "SELECT a.plan_json, d.scope, r.observation_json, r.observation_sha256
         FROM share_capability_admissions a
         JOIN value_quota_attempts d ON d.request_id=a.request_id AND d.attempt_id=?2
         JOIN value_quota_attempts p ON p.request_id=d.request_id AND p.attempt_id=?3
         JOIN value_quota_revisions r ON r.request_id=d.request_id AND r.attempt_id=d.attempt_id
           AND r.usage_revision=d.usage_revision AND r.observation_sha256=d.observation_sha256
         WHERE a.request_id=?1 AND a.attempt=?2 AND a.scope=?4 AND a.binding=?5
           AND d.scope=p.scope AND d.policy_epoch=p.policy_epoch AND d.window_id=p.window_id
           AND d.started_at_ms=p.started_at_ms AND d.pricing_revision=p.pricing_revision
           AND d.quota_enforced=1 AND p.quota_enforced=1 AND d.effective_model=?6
           AND p.effective_model=?7
           AND d.unpriced_reason IS NULL AND d.usage_revision>0
           AND d.metering_status IN ('observed','conservative') AND r.metering_status=d.metering_status",
        params![log.request_id, child, log.attempt_count.max(1).to_string(),
            scope, binding, summary.driver_model, summary.conversation_model],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?,
            r.get::<_, String>(2)?, r.get::<_, String>(3)?)),
    ).optional()?;
    let Some((plan, payer, raw, digest)) = row else {
        return Ok(false);
    };
    let (Ok(plan), Ok(observed)) = (
        serde_json::from_str::<ResourcePlan>(&plan),
        serde_json::from_str::<DriverObservation>(&raw),
    ) else {
        return Ok(false);
    };
    let who = &observed.scope;
    let admitted = serde_json::to_string(&(
        &who.router_url,
        &who.installation_id,
        &who.share_id,
        &who.email,
        log.app,
    ))?;
    Ok(admitted == scope
        && who.entitlement_id.is_none()
        && log.share_id.as_ref() == Some(&who.share_id)
        && log
            .user_email
            .as_ref()
            .is_some_and(|email| email.eq_ignore_ascii_case(&who.email))
        && serde_json::to_string(who)? == payer
        && observed.request_id == log.request_id
        && observed.attempt_id == child
        && sha256_hex(raw.as_bytes()) == digest
        && matches!(
            observed.outcome,
            value_quota::ObservedOutcome::Final | value_quota::ObservedOutcome::FinalConservative
        )
        && authorized_driver(&plan, &who.installation_id, binding)
        && !observed.resources.estimated
        && observed.resources.quantities == plan.quantities
        && observed.resources.codex_receipt.as_ref().is_some_and(|r| {
            r.inventory_complete
                && !r.image_failed
                && r.image_called
                && r.image_result.as_ref() == Some(image)
        }))
}

// Keep the original incident for audit. The exception is pinned to its full
// identity, not a Share, user or binding-wide switch.
pub(super) const ACTIVE_INCIDENTS: &str =
    "SELECT i.* FROM share_capability_incidents i WHERE NOT EXISTS (
        SELECT 1 FROM meta m WHERE i.resource='image.output'
        AND m.key='codex_chat_image_echo_v1:' || i.request_id
        AND m.value=json_array(i.scope,i.binding,i.detected_at_ms))";

pub(super) fn revoke_review(tx: &Transaction<'_>, request: &str) -> anyhow::Result<()> {
    tx.execute(
        "UPDATE meta SET value='revoked' WHERE key='codex_chat_image_echo_v1:' || ?1",
        [request],
    )?;
    Ok(())
}

/// Once per database, before new admissions or retention. A later revised
/// Usage log can re-quarantine the same request, even across restarts.
pub(in crate::repository::server_sqlite) fn review_legacy_incidents(
    conn: &mut Connection,
) -> anyhow::Result<()> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if tx.execute(
        "INSERT OR IGNORE INTO meta(key,value) VALUES('codex_chat_image_review_v1','1')",
        [],
    )? == 0
    {
        return Ok(());
    }
    {
        // Start with the small incident table. Without CROSS JOIN SQLite
        // can scan every settled attempt and its revisions on first boot.
        let mut stmt = tx.prepare(
            "SELECT i.request_id,i.scope,i.binding,i.detected_at_ms,a.plan_json,a.attempt,p.usage_revision
             FROM share_capability_incidents i
             CROSS JOIN share_capability_admissions a ON a.request_id=i.request_id
               AND a.scope=i.scope AND a.binding=i.binding
             CROSS JOIN value_quota_attempts p ON p.request_id=a.request_id AND p.attempt_id=CAST(a.attempt AS TEXT)
             CROSS JOIN value_quota_revisions v ON v.request_id=p.request_id AND v.attempt_id=p.attempt_id
               AND v.usage_revision=p.usage_revision AND v.observation_sha256=p.observation_sha256
             WHERE i.resource='image.output' AND a.attempt<>?1 AND p.metering_status='observed'
               AND json_extract(v.observation_json,'$.outcome')='final'
               AND EXISTS (SELECT 1 FROM share_capability_admissions d WHERE d.request_id=i.request_id AND d.attempt=?1)
               AND NOT EXISTS (SELECT 1 FROM share_capability_admissions x WHERE x.request_id=i.request_id
                   AND x.attempt NOT IN (a.attempt,?1))
               AND NOT EXISTS (SELECT 1 FROM value_quota_revisions r
                   WHERE r.request_id=p.request_id AND r.attempt_id=p.attempt_id
                   AND json_extract(r.observation_json,'$.resources') IS NOT NULL)"
        )?;
        let mut rows = stmt.query([u32::MAX])?;
        while let Some(row) = rows.next()? {
            let request = row.get_ref(0)?.as_str()?;
            let scope = row.get_ref(1)?.as_str()?;
            let binding = row.get_ref(2)?.as_str()?;
            let detected = row.get::<_, i64>(3)?;
            let (Ok(Some(log)), Ok(parent)) = (
                archive::request(&tx, request),
                serde_json::from_str::<ResourcePlan>(row.get_ref(4)?.as_str()?),
            ) else {
                continue;
            };
            if log.attempt_count.max(1) == row.get::<_, u32>(5)?
                && log.usage_revision.checked_add(1) == Some(row.get::<_, u64>(6)?)
                && log.created_at_ms == detected as u128
                && log.status_code == 200
                && log.stream_status.as_deref() == Some("completed")
                && log
                    .value_resources
                    .as_ref()
                    .and_then(|u| u.codex_receipt.as_ref())
                    .is_some_and(|r| r.inventory_complete)
                && verified_echo(&tx, &log, scope, binding, &parent)?
            {
                tx.execute("INSERT INTO meta(key,value) VALUES('codex_chat_image_echo_v1:' || ?1,json_array(?2,?3,?4))",
                    params![request, scope, binding, detected])?;
            }
        }
    }
    tx.commit()?;
    Ok(())
}
