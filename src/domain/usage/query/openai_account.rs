//! Local estimates use the currently installed reference tariff, never the Share ledger.
use super::*;
use crate::domain::providers::openai_account::PROFILE;
use crate::domain::usage::value_pricing::{
    canonical_service_tier, price_resources, PricingSnapshot, ValueTokens, PICOS_PER_USD,
};

#[derive(Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Period {
    requests: u64,
    tokens: u64,
    priced_requests: u64,
    unpriced_records: u64,
    missing_usage: u64,
    estimated_usd: Option<f64>,
    #[serde(skip)]
    picos: i128,
}

#[derive(Default, Clone, Serialize)]
pub(crate) struct LocalUsage {
    today: Period,
    month: Period,
}

fn estimate(log: &UsageLog, prices: &PricingSnapshot) -> Option<i128> {
    if log.usage_state != UsageState::Observed
        || log.usage_estimated
        || log.reported_model_conflict == Some(true)
        || log.reported_service_tier_conflict == Some(true)
    {
        return None;
    }
    let model = log
        .reported_model
        .as_deref()
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| effective_model(log));
    let price = prices.model(model).ok()?;
    let resources = log.value_resources.as_ref();
    if resources.is_some_and(|r| r.estimated || r.validate().is_err())
        || (log.image_count.unwrap_or(0) > 0 && resources.is_none())
    {
        return None;
    }
    let extras = match resources {
        Some(r) => price_resources(&price.resources, &r.quantities).ok()?,
        None => 0,
    };
    if log.processed_tokens() == 0 {
        return (extras > 0).then_some(extras);
    }
    let (cache_write5m, cache_write1h, cache_write_unknown) =
        super::super::store::CacheCreationDetails::pricing(
            log.cache_creation_details,
            log.cache_creation_tokens.unwrap_or_default(),
        )?;
    let tokens = ValueTokens {
        fresh_input: log.input_tokens?,
        output: log.output_tokens?,
        cache_read: log.cache_read_tokens.unwrap_or_default(),
        cache_write_unknown,
        cache_write5m,
        cache_write1h,
    };
    let tier = canonical_service_tier(
        log.reported_service_tier
            .as_deref()
            .or(log.effective_service_tier.as_deref()),
    )?;
    price
        .price_text_with_resources(tier, &tokens, resources)
        .ok()?
        .usage_picos
        .checked_add(extras)
}

impl Period {
    fn add(&mut self, log: &UsageLog, cost: Option<i128>) {
        self.requests += u64::from(log.is_user_inference());
        if !log.usage_estimated {
            self.tokens = self.tokens.saturating_add(log.quota_tokens());
        }
        if log.usage_state != UsageState::Observed || log.usage_estimated {
            self.missing_usage += 1;
        }
        if let Some(total) = cost.and_then(|c| self.picos.checked_add(c)) {
            self.priced_requests += u64::from(log.is_user_inference());
            self.picos = total;
            self.estimated_usd = Some(total as f64 / PICOS_PER_USD as f64);
        } else {
            self.unpriced_records += 1;
        }
    }
}

#[test]
fn local_reference_ignores_estimated_tokens() {
    let mut log = super::tests::usage_log(AppKind::Codex, "account", 1000);
    let mut period = Period::default();
    log.usage_estimated = true;
    period.add(&log, None);
    assert_eq!(
        (period.requests, period.tokens, period.missing_usage),
        (1, 0, 1)
    );
}

impl UsageStore {
    /// A single scan per reporting interval serves every card in this workspace.
    pub(crate) fn openai_account_usage(
        &self,
        month_ms: u128,
        day_ms: u128,
        now_ms: u128,
        prices: Option<&PricingSnapshot>,
    ) -> anyhow::Result<BTreeMap<String, LocalUsage>> {
        let mut report = BTreeMap::<String, LocalUsage>::new();
        let query = UsageQuery {
            from_ms: Some(month_ms),
            to_ms: Some(now_ms + 1),
            ..Default::default()
        };
        self.visit_query(&query, false, |log| {
            if log.profile_id.as_deref() != Some(PROFILE) || log.is_health_check {
                return Ok(());
            }
            let cost = prices.and_then(|p| estimate(log, p));
            let row = report.entry(log.provider_id.clone()).or_default();
            row.month.add(log, cost);
            if log.started_at_ms >= day_ms {
                row.today.add(log, cost);
            }
            Ok(())
        })?;
        Ok(report)
    }
}
