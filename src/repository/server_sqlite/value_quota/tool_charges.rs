//! Soft-limit allocation is part of the existing settlement transaction. The
//! ordinary quota checkpoint and Router watermark contain only the user's debit.
use super::*;
use crate::domain::usage::value_pricing::{
    codex_tools::HostedToolReceipt, price_resources, ResourcePlan,
};

pub(super) fn admit(
    tx: &Transaction<'_>,
    a: &Admission<'_>,
    resources: i128,
    text: i128,
    hosted: bool,
) -> anyhow::Result<()> {
    let quote = resources
        .checked_add(text)
        .context("tool quote overflow")?
        .to_string();
    tx.execute(
        "INSERT INTO value_quota_tool_charges(request_id,attempt_id,window_json,limit_picos,quoted_picos,missing_tool_picos,text_bound_picos,evidence_json)
         VALUES(?1,?2,?3,?4,?5,?5,?6,?7)",
        params![a.request_id,a.attempt_id,serde_json::to_string(a.window)?,a.quota.limit_picos()?.to_string(),quote,text.to_string(),hosted.then_some("{}")],
    )?;
    Ok(())
}

pub(super) fn debit(
    tx: &Transaction<'_>,
    request: &str,
    attempt: &str,
    old: &AttemptStateRow,
    gross: i128,
) -> anyhow::Result<i128> {
    let row: Option<(String,String,String,Option<String>)> = tx.query_row(
        "SELECT window_json,limit_picos,gross_picos,debit_ceiling_picos FROM value_quota_tool_charges WHERE request_id=?1 AND attempt_id=?2",
        params![request,attempt], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
    let Some((window, limit, previous_gross, ceiling)) = row else {
        return Ok(gross);
    };
    let previous = unsigned_decimal(&old.5)?;
    let additional = (gross - unsigned_decimal(&previous_gross)?).max(0);
    let debit = if additional == 0 {
        gross.min(previous)
    } else {
        let window: Window = serde_json::from_str(&window)?;
        let scope: Scope = serde_json::from_str(&old.0)?;
        let used =
            unsigned_decimal(&status_with_coverage_in(tx, &scope, &window, false)?.used_picos)?;
        let available = (unsigned_decimal(&limit)? - used).max(0);
        previous
            .checked_add(additional.min(available))
            .context("tool debit overflow")?
    };
    let debit = match ceiling.as_deref() {
        Some(maximum) => debit.min(unsigned_decimal(maximum)?),
        None => debit,
    };
    tx.execute("UPDATE value_quota_tool_charges SET gross_picos=?3,debit_ceiling_picos=COALESCE(debit_ceiling_picos,?4) WHERE request_id=?1 AND attempt_id=?2",
        params![request,attempt,gross.to_string(),(debit<gross).then(||debit.to_string())])?;
    Ok(debit)
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ToolEvidence {
    quantities: BTreeMap<String, u64>,
    receipt: HostedToolReceipt,
}

/// Merge cumulative evidence dimension by dimension. A repeated partial
/// receipt cannot add the missing bound to a previous conservative estimate.
pub(super) fn update_evidence(
    tx: &Transaction<'_>,
    o: &Observation<'_>,
    plan: &ResourcePlan,
    tariff: &ExecutionModelPrice,
    model_matches: bool,
) -> anyhow::Result<()> {
    let Some((raw,bound))=tx.query_row(
        "SELECT evidence_json,text_bound_picos FROM value_quota_tool_charges WHERE request_id=?1 AND attempt_id=?2 AND evidence_json IS NOT NULL",
        params![o.request_id,o.attempt_id],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()? else{return Ok(())};
    let mut evidence: ToolEvidence = serde_json::from_str(&raw)?;
    if let Some(resources) = o
        .resources
        .as_ref()
        .filter(|r| model_matches && !r.estimated)
    {
        let receipt = resources.codex_receipt.as_ref();
        if receipt.is_some_and(|r| r.inventory_complete) {
            evidence.quantities = resources.quantities.clone();
            evidence.receipt.inventory_complete = true;
        } else if !evidence.receipt.inventory_complete {
            for (key, count) in &resources.quantities {
                let old = evidence.quantities.entry(key.clone()).or_default();
                *old = (*old).max(*count);
            }
        }
        if let Some(r) = receipt {
            evidence.receipt.image_usage_reported = r.image_usage_reported
                || (!r.inventory_complete && evidence.receipt.image_usage_reported);
            if r.driver.is_some() {
                evidence.receipt.driver = r.driver;
            }
            if r.inventory_complete || r.image_tokens.is_some() {
                evidence.receipt.image_tokens = r.image_tokens;
            }
            if r.search_actions.is_some() {
                evidence.receipt.search_actions = r.search_actions;
            }
        }
    }
    let text = match evidence.receipt.driver.filter(|_| plan.text_tokens) {
        Some(tokens) => {
            crate::domain::usage::value_pricing::codex_tools::price_driver(
                tariff,
                o.effective_tier,
                &tokens,
            )?
            .usage_picos
        }
        None => 0,
    };
    let verified = price_resources(&tariff.resources, &evidence.quantities)?
        .checked_add(text)
        .context("tool usage overflow")?;
    let missing = plan
        .quantities
        .iter()
        .map(|(key, limit)| {
            let remaining = if evidence.receipt.inventory_complete {
                0
            } else {
                limit.saturating_sub(evidence.quantities.get(key).copied().unwrap_or(0))
            };
            (key.clone(), remaining)
        })
        .collect();
    let text_missing = if plan.text_tokens && evidence.receipt.driver.is_none() {
        unsigned_decimal(&bound)?
    } else {
        0
    };
    let missing = price_resources(&tariff.resources, &missing)?
        .checked_add(text_missing)
        .context("tool estimate overflow")?;
    tx.execute("UPDATE value_quota_tool_charges SET evidence_json=?3,verified_picos=?4,missing_tool_picos=?5 WHERE request_id=?1 AND attempt_id=?2",
        params![o.request_id,o.attempt_id,serde_json::to_string(&evidence)?,verified.to_string(),missing.to_string()])?;
    Ok(())
}

pub(super) fn unconfirmed_amount(
    tx: &Transaction<'_>,
    request: &str,
    attempt: &str,
    verified: i128,
    previous: i128,
    expired: bool,
) -> anyhow::Result<i128> {
    let row = tx
        .query_row(
            "SELECT gross_picos,verified_picos,missing_tool_picos,evidence_json IS NOT NULL
         FROM value_quota_tool_charges WHERE request_id=?1 AND attempt_id=?2",
            params![request, attempt],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, bool>(3)?,
                ))
            },
        )
        .optional()?;
    let Some((gross, known, missing, hosted)) = row else {
        return Ok(verified.max(previous));
    };
    if !hosted {
        return Ok(verified.max(unsigned_decimal(&gross)?));
    }
    let actual = unsigned_decimal(&known)?.max(verified);
    if expired {
        actual
            .checked_add(unsigned_decimal(&missing)?)
            .context("tool estimate overflow")
    } else {
        Ok(actual)
    }
}
