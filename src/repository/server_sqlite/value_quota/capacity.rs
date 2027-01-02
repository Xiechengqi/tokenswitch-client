//! What requests through one upstream account cost at platform prices. Set
//! against the percentage the provider reports for the same window, it tells
//! the seller roughly what the account can serve.
use super::*;
use crate::domain::usage::history::UsageSelection;
use crate::domain::usage::store::{UsageLog, UsageRecordKind};

/// `None` without a price list. A request whose model has no platform price
/// counts for nothing, so the figure can only be too low.
pub(crate) fn metered(
    dir: &Path,
    router: &Scope,
    providers: &[String],
    account_ref: &str,
    (from_ms, until_ms): (i64, i64),
) -> anyhow::Result<Option<i128>> {
    let Some(snapshot) = prices(dir, router)? else {
        return Ok(None);
    };
    // A Provider is stored once per app, but its requests are only found once.
    let providers: std::collections::BTreeSet<&String> = providers.iter().collect();
    let history = super::super::history::open(dir);
    let mut total = 0_i128;
    for provider in providers {
        let selection = UsageSelection {
            from_ms: Some(u128::try_from(from_ms)?),
            to_ms: Some(u128::try_from(until_ms)?),
            provider_id: Some(provider.to_string()),
            ..Default::default()
        };
        history.visit(&selection, &mut |log| {
            if log.account_ref.as_deref() != Some(account_ref) {
                return Ok(());
            }
            total = total.saturating_add(cost(&snapshot, log));
            Ok(())
        })?;
    }
    Ok(Some(total))
}

fn prices(dir: &Path, router: &Scope) -> anyhow::Result<Option<Arc<PricingSnapshot>>> {
    let conn = open_database(&database_path(dir), true)?;
    let active: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key=?1",
            [tariff::active_key(router)],
            |r| r.get(0),
        )
        .optional()?;
    active
        .map(|revision| {
            cached_snapshot(
                &conn,
                &router.router_url,
                &router.installation_id,
                &revision,
            )
        })
        .transpose()
}

fn cost(snapshot: &PricingSnapshot, log: &UsageLog) -> i128 {
    let Some(model) = log.actual_model.as_deref().or(log.model.as_deref()) else {
        return 0;
    };
    let tier = canonical_service_tier(
        log.reported_service_tier
            .as_deref()
            .or(log.effective_service_tier.as_deref()),
    )
    .unwrap_or("standard");
    let (Some(tokens), Ok(price)) = (tokens_for_log(log), snapshot.model(model)) else {
        return 0;
    };
    price
        .price_or_highest_tier(tier, &tokens)
        .map_or(0, |priced| priced.usage_picos)
}

/// Who used an account that is rented out as a whole.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Split {
    pub own_picos: i128,
    pub own_requests: i64,
    pub renter_picos: i128,
    pub renter_requests: i64,
}

/// When each running rental began. A grant only tells when it last changed,
/// and every request changes it, so the first look is kept for as long as the
/// rental runs. `running` holds each entitlement and that first look.
pub(crate) fn rental_starts(
    dir: &Path,
    router: &Scope,
    running: &[(String, i64)],
) -> anyhow::Result<BTreeMap<String, i64>> {
    let key = format!(
        "whole_rental_starts:{}\n{}",
        router.router_url, router.installation_id
    );
    let conn = open_database(&database_path(dir), false)?;
    let known: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key=?1", [&key], |r| r.get(0))
        .optional()?;
    let known: BTreeMap<String, i64> = known
        .map(|value| serde_json::from_str(&value))
        .transpose()?
        .unwrap_or_default();
    let starts: BTreeMap<String, i64> = running
        .iter()
        .map(|(id, first)| (id.clone(), known.get(id).copied().unwrap_or(*first)))
        .collect();
    if starts != known {
        conn.execute(
            "INSERT INTO meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, serde_json::to_string(&starts)?],
        )?;
    }
    Ok(starts)
}

/// Everything on the account that did not come from the renter through the
/// rented Share is the seller's. Connection, model and health tests are
/// nobody's: the seller may always check whether the account works.
/// `account_ref` is `None` for a Provider without an account of its own.
pub(crate) fn split(
    dir: &Path,
    router: &Scope,
    providers: &[String],
    account_ref: Option<&str>,
    (share, renter): (&str, &str),
    (from_ms, until_ms): (i64, i64),
) -> anyhow::Result<Option<Split>> {
    let Some(snapshot) = prices(dir, router)? else {
        return Ok(None);
    };
    let history = super::super::history::open(dir);
    let mut found = Split::default();
    for provider in providers {
        let selection = UsageSelection {
            from_ms: Some(u128::try_from(from_ms)?),
            to_ms: Some(u128::try_from(until_ms)?),
            provider_id: Some(provider.clone()),
            ..Default::default()
        };
        history.visit(&selection, &mut |log| {
            let test = log.is_health_check
                || log.record_kind == UsageRecordKind::HealthProbe
                || log
                    .image_summary
                    .as_ref()
                    .is_some_and(|image| image.is_test);
            if test
                || account_ref.is_some_and(|account| log.account_ref.as_deref() != Some(account))
            {
                return Ok(());
            }
            let picos = cost(&snapshot, log);
            let requests = i64::from(log.is_user_inference());
            let renters = log.share_id.as_deref() == Some(share)
                && log
                    .user_email
                    .as_deref()
                    .is_some_and(|email| email.eq_ignore_ascii_case(renter));
            if renters {
                found.renter_picos = found.renter_picos.saturating_add(picos);
                found.renter_requests += requests;
            } else {
                found.own_picos = found.own_picos.saturating_add(picos);
                found.own_requests += requests;
            }
            Ok(())
        })?;
    }
    Ok(Some(found))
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
        // `p` is stored under two apps.
        let twice = ["p", "p", "q"].map(String::from);
        assert_eq!(
            metered(&dir, &scope, &twice, "account_a", window).unwrap(),
            Some(2 * 4_500_000_000)
        );
        // The same history, with the account rented out: `r1` was the renter,
        // `r2` the renter on another Share, `t1` a test by the seller.
        let mut logs = Vec::new();
        super::super::super::history::open(&dir)
            .visit(&UsageSelection::default(), &mut |log| {
                logs.push(log.clone());
                Ok(())
            })
            .unwrap();
        for (from, id, share, email, test) in [
            ("r1", "r1", "rented", "Renter@example.test", false),
            ("r2", "r2", "another", "renter@example.test", false),
            ("r1", "t1", "rented", "seller@example.test", true),
        ] {
            let mut log = logs
                .iter()
                .find(|log| log.request_id == from)
                .unwrap()
                .clone();
            log.request_id = id.into();
            log.share_id = Some(share.into());
            log.user_email = Some(email.into());
            log.is_health_check = test;
            upsert_test_usage_log(&dir, &log).unwrap();
        }
        let shared = |account: Option<&str>| {
            split(
                &dir,
                &scope,
                &providers,
                account,
                ("rented", "renter@example.test"),
                window,
            )
            .unwrap()
            .unwrap()
        };
        assert_eq!(
            shared(Some("account_a")),
            Split {
                own_picos: 4_500_000_000,
                // `r6` has no price but is still a request.
                own_requests: 2,
                renter_picos: 4_500_000_000,
                renter_requests: 1,
            }
        );
        assert_eq!(shared(None).own_requests, 3, "`r3` runs on another account");
        let starts = |running: &[(&str, i64)]| {
            let running: Vec<_> = running
                .iter()
                .map(|(id, at)| (id.to_string(), *at))
                .collect();
            let starts = rental_starts(&dir, &scope, &running).unwrap();
            starts.into_values().collect::<Vec<_>>()
        };
        assert_eq!(starts(&[("one", 10)]), [10]);
        // Requests move the grant's own time, not the start of the rental.
        assert_eq!(starts(&[("one", 90), ("two", 20)]), [10, 20]);
        assert_eq!(starts(&[("two", 95)]), [20], "`one` is over");
        assert_eq!(starts(&[("one", 99), ("two", 95)]), [99, 20]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
