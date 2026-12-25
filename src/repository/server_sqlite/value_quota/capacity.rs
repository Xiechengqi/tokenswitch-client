//! What requests through one upstream account cost at platform prices. Set
//! against the percentage the provider reports for the same window, it tells
//! the seller roughly what the account can serve.
use super::*;
use crate::domain::usage::history::UsageSelection;

/// `None` without a price list. A request whose model has no platform price
/// counts for nothing, so the figure can only be too low.
pub(crate) fn metered(
    dir: &Path,
    router: &Scope,
    providers: &[String],
    account_ref: &str,
    (from_ms, until_ms): (i64, i64),
) -> anyhow::Result<Option<i128>> {
    let snapshot = {
        let conn = open_database(&database_path(dir), true)?;
        let active: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key=?1",
                [tariff::active_key(router)],
                |r| r.get(0),
            )
            .optional()?;
        let Some(revision) = active else {
            return Ok(None);
        };
        cached_snapshot(
            &conn,
            &router.router_url,
            &router.installation_id,
            &revision,
        )?
    };
    let history = super::super::history::open(dir);
    let mut total = 0_i128;
    for provider in providers {
        let selection = UsageSelection {
            from_ms: Some(u128::try_from(from_ms)?),
            to_ms: Some(u128::try_from(until_ms)?),
            provider_id: Some(provider.clone()),
            ..Default::default()
        };
        history.visit(&selection, &mut |log| {
            if log.account_ref.as_deref() != Some(account_ref) {
                return Ok(());
            }
            let Some(model) = log.actual_model.as_deref().or(log.model.as_deref()) else {
                return Ok(());
            };
            let tier = canonical_service_tier(
                log.reported_service_tier
                    .as_deref()
                    .or(log.effective_service_tier.as_deref()),
            )
            .unwrap_or("standard");
            if let (Some(tokens), Ok(price)) = (tokens_for_log(log), snapshot.model(model)) {
                if let Ok(priced) = price.price_or_highest_tier(tier, &tokens) {
                    total = total.saturating_add(priced.usage_picos);
                }
            }
            Ok(())
        })?;
    }
    Ok(Some(total))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::providers::model::{AppKind, ProviderType};
    use crate::domain::usage::store::{TokenUsage, UsageLog, UsageModelMetadata};
    use crate::repository::server_sqlite::{
        activate_authority, refresh_shadow, upsert_test_usage_log, ShadowImportInput,
    };

    #[test]
    fn only_this_accounts_requests_in_the_window_count_at_platform_prices() {
        let dir = std::env::temp_dir().join(format!(
            "capacity-{}",
            crate::domain::sharing::quota_cycle::opaque_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        refresh_shadow(
            &dir,
            ShadowImportInput {
                providers: &Default::default(),
                accounts: &Default::default(),
                shares: &Default::default(),
                usage: &Default::default(),
            },
        )
        .unwrap();
        activate_authority(&dir).unwrap();
        let scope = Scope {
            router_url: "https://router.example.test".into(),
            installation_id: "client".into(),
            share_id: "daily".into(),
            email: "daily@local.invalid".into(),
            entitlement_id: None,
        };
        let now = crate::infra::time::now_ms() as i64;
        let window = (now - 100_000, now);
        let providers = ["p".to_owned(), "q".to_owned()];
        let ask = || metered(&dir, &scope, &providers, "account_a", window).unwrap();
        assert_eq!(ask(), None, "no prices yet");
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../tests/fixtures/share-value-pricing-v1.json"
        ))
        .unwrap();
        let snapshot: PricingSnapshot =
            serde_json::from_value(fixture["snapshot"].clone()).unwrap();
        let revision = snapshot.revision().unwrap();
        install_snapshot(&dir, &scope, &revision, &snapshot, 1).unwrap();
        activate_snapshot(&dir, &scope, &revision).unwrap();
        for (id, provider, account, model, at) in [
            ("r1", "p", "account_a", "text-model", now - 50_000),
            ("r2", "q", "account_a", "text-alias", now - 40_000),
            ("r3", "p", "account_b", "text-model", now - 50_000),
            ("r4", "other", "account_a", "text-model", now - 50_000),
            ("r5", "p", "account_a", "text-model", now - 200_000),
            ("r6", "p", "account_a", "no-price", now - 50_000),
        ] {
            let mut log = UsageLog::new(
                AppKind::Codex,
                provider.into(),
                provider.into(),
                ProviderType::CodexOAuth,
                200,
                1,
                UsageModelMetadata {
                    model: Some(model.into()),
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
            log.request_id = id.into();
            log.account_ref = Some(account.into());
            log.created_at_ms = at as u128;
            upsert_test_usage_log(&dir, &log).unwrap();
        }
        // Two requests of 1000 in at $3 and 100 out at $15 per million.
        assert_eq!(ask(), Some(2 * 4_500_000_000));
        let _ = std::fs::remove_dir_all(dir);
    }
}
