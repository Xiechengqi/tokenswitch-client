//! Explicit owner review of the old completed-upstream/disconnected-body bug.
//! We never infer a baseline from a partial history, charge the original
//! requests again, or modify a quota window, monetary ledger or request count.
use super::*;
use crate::domain::sharing::router_contract::{ShareGrantManager, ShareTokenPeriod};
use crate::domain::usage::{history::UsageSelection, store::USAGE_DETAIL_RETENTION_MS};
use crate::repository::server_sqlite as sqlite;
use serde_json::json;

#[derive(Default)]
struct Totals {
    known: u64,
    interrupted: u64,
}

fn check(
    dir: &Path,
    shares: &ShareStore,
    usage: &UsageStore,
    id: &str,
    revision: u64,
    now: i64,
) -> anyhow::Result<(Value, BTreeMap<String, u64>)> {
    let share = shares.get(id).context("Share not found")?;
    anyhow::ensure!(share.config_revision == revision, "QUOTA_CYCLE_CONFLICT");
    let hold = |reason: &str| Ok((json!({"status":"blocked","reason":reason}), BTreeMap::new()));
    if !sqlite::is_committed(dir)?
        || share.created_at_ms == 0
        || (now as u128).saturating_sub(share.created_at_ms) >= USAGE_DETAIL_RETENTION_MS
    {
        return hold("coverage");
    }
    if shares
        .manual_total_baselines
        .get(id)
        .is_some_and(|entry| entry.0 == share.created_at_ms)
        || !share.market_entitlements.is_empty()
    {
        return hold("baseline");
    }
    if usage.quota_ledger.integrity_error.is_some()
        || usage
            .quota_ledger
            .recovery_required
            .values()
            .any(|a| shares.quota_cycle_sources.get(id) == Some(&a.source_ref))
        || sqlite::counters::pending(dir)?
            .iter()
            .any(|r| r.change.share_id == id)
    {
        return hold("unresolved");
    }
    let mut by_user: BTreeMap<String, Totals> = BTreeMap::new();
    let mut requests = Vec::new();
    let mut unresolved = false;
    let mut total = 0u64;
    usage.visit_logs(
        &UsageSelection {
            share_id: Some(id.to_owned()),
            is_health_check: Some(false),
            from_ms: Some(share.created_at_ms),
            ..Default::default()
        },
        |log| {
            let tokens = log.quota_tokens();
            if log.usage_state == UsageState::Pending {
                unresolved = true;
                return Ok(());
            }
            if tokens == 0 {
                return Ok(());
            }
            total = total.checked_add(tokens).context("counter overflow")?;
            let email = log
                .user_email
                .as_deref()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let row = by_user.entry(email.clone()).or_default();
            if log.share_counter_tokens.is_none()
                && log.is_user_inference()
                && log.is_streaming
                && log.provider_type == ProviderType::CodexOAuth
                && log.usage_state == UsageState::Interrupted
                && log.status_code == 200
                && !log.usage_estimated
                && matches!(
                    log.stream_status.as_deref(),
                    Some("completed" | "client_cancelled")
                )
                && matches!(
                    log.failure_kind.as_deref(),
                    Some("client_cancelled" | "downstream_cancelled")
                )
            {
                let Some(grant) = share.user_grants.get(&email) else {
                    unresolved = true;
                    return Ok(());
                };
                if requests.len() >= 256
                    || log.router_synced_usage_revision != Some(log.usage_revision)
                    || log.started_at_ms < grant.created_at_ms
                    || share.market_requests.contains_key(&log.request_id)
                    || sqlite::counters::verify_historical(
                        dir,
                        log,
                        grant.policy.value_quota.is_some(),
                    )
                    .is_err()
                {
                    unresolved = true;
                    return Ok(());
                }
                row.interrupted = row
                    .interrupted
                    .checked_add(tokens)
                    .context("counter overflow")?;
                requests.push((
                    log.request_id.clone(),
                    log.usage_revision,
                    email,
                    tokens,
                    log.metering_digest()?,
                ));
            } else {
                row.known = row.known.checked_add(tokens).context("counter overflow")?;
            }
            Ok(())
        },
    )?;
    if unresolved {
        return hold("unresolved");
    }
    let mut changes = BTreeMap::new();
    for (email, totals) in by_user.into_iter().filter(|(_, r)| r.interrupted > 0) {
        let grant = &share.user_grants[&email];
        if grant.manager == ShareGrantManager::RouterShareMarket
            || grant.entitlement_id.is_some()
            || grant.usage_rebase.is_some()
            || grant.account_usage_baseline.is_some()
            || grant
                .usage_quota
                .is_some_and(|q| q.manual_offset_tokens != 0)
            || grant.policy.token_period != ShareTokenPeriod::AccountReset
        {
            return hold("baseline");
        }
        let saved = grant.usage.lifetime.tokens_used;
        if saved == totals.known {
            changes.insert(email, totals.interrupted);
        } else if totals.known.checked_add(totals.interrupted) != Some(saved) {
            return hold("mismatch");
        }
    }
    let delta = changes
        .values()
        .try_fold(0u64, |sum, value| sum.checked_add(*value))
        .context("counter overflow")?;
    if share.tokens_used.checked_add(delta) != Some(total) {
        return hold("mismatch");
    }
    if delta == 0 {
        return Ok((
            json!({"status":"matched","deltaTokens":0,"requests":0}),
            changes,
        ));
    }
    requests.retain(|(_, _, user, _, _)| changes.contains_key(user));
    requests.sort_unstable();
    let fingerprint = hex::encode(Sha256::digest(serde_json::to_vec(&(
        id,
        share.created_at_ms,
        revision,
        share.tokens_used,
        total,
        &changes,
        &requests,
    ))?));
    Ok((
        json!({"status":"ready","requests":requests.len(),"users":changes.len(),"deltaTokens":delta,"beforeTokens":share.tokens_used,"afterTokens":total,"fingerprint":fingerprint}),
        changes,
    ))
}

impl ServerStateInner {
    pub(crate) async fn review_share_counters(
        self: &Arc<Self>,
        id: String,
        revision: u64,
        apply: Option<String>,
        operator: &str,
    ) -> anyhow::Result<Value> {
        let state = self.clone();
        let dir = self.config_dir.clone();
        self.flush_share_counters().await;
        // Scan retained history on a read snapshot. A busy Client must not
        // hold the global write gates for the duration of a historical audit.
        // Validate both publication sequences under the commit gates below.
        let version = |state: &ServerStateInner| {
            (
                state
                    .usage_persistence
                    .revision
                    .load(std::sync::atomic::Ordering::Acquire),
                state
                    .shares_persistence
                    .revision
                    .load(std::sync::atomic::Ordering::Acquire),
            )
        };
        let before = version(self);
        let snapshot = self.shares.read().await.clone();
        let share = snapshot.get(&id).context("Share not found")?;
        if let Some(expected) = &apply {
            if let Some(receipt) = snapshot.counter_repair_receipts.get(&id).filter(|r| {
                r["fingerprint"].as_str() == Some(expected)
                    && r["createdAtMs"] == json!(share.created_at_ms)
            }) {
                return Ok(receipt.clone());
            }
        }
        if self.usage_recovery.has_issues(&id) {
            return Ok(json!({"status":"blocked","reason":"unresolved"}));
        }
        let target = id.clone();
        let (mut preview, changes) = self
            .query_usage(move |usage| {
                check(&dir, &snapshot, usage, &target, revision, now_ms_i64())
            })
            .await?;
        if let Some(expected) = apply {
            let actor = crate::logging::opaque_ref("operator", operator);
            return tokio::spawn(self.track_usage_finalizer(async move {
                let guard = state.clone();
                let result = state
                    .try_mutate_share_quota_immediate(
                        move |shares, _, now| -> anyhow::Result<Value> {
                            let share = shares.get(&id).context("Share not found")?;
                            let created = share.created_at_ms;
                            if let Some(receipt) =
                                shares.counter_repair_receipts.get(&id).filter(|r| {
                                    r["fingerprint"] == expected
                                        && r["createdAtMs"] == json!(created)
                                })
                            {
                                return Ok(receipt.clone());
                            }
                            anyhow::ensure!(
                                !guard.usage_recovery.has_issues(&id),
                                "QUOTA_LEDGER_UNAVAILABLE"
                            );
                            anyhow::ensure!(
                                version(&guard) == before
                                    && share.config_revision == revision
                                    && preview["beforeTokens"] == json!(share.tokens_used)
                                    && preview["status"] == "ready"
                                    && preview["fingerprint"] == expected,
                                "COUNTER_PREVIEW_STALE"
                            );
                            let share = shares
                                .shares
                                .iter_mut()
                                .find(|s| s.id == id)
                                .context("Share not found")?;
                            for (user, delta) in changes {
                                let grant =
                                    share.user_grants.get_mut(&user).context("grant changed")?;
                                let lifetime = &mut grant.usage.lifetime;
                                lifetime.tokens_used = lifetime
                                    .tokens_used
                                    .checked_add(delta)
                                    .context("counter overflow")?;
                            }
                            share.tokens_used = preview["afterTokens"]
                                .as_u64()
                                .context("counter overflow")?;
                            if share
                                .token_limit
                                .is_some_and(|limit| share.tokens_used >= limit)
                            {
                                share.enabled = false;
                                share.status = "exhausted".into();
                            }
                            if let Some(runtime) = share
                                .runtime_snapshot
                                .as_mut()
                                .and_then(Value::as_object_mut)
                            {
                                runtime.insert("tokensUsed".into(), json!(share.tokens_used));
                                runtime.insert("shareStatus".into(), json!(share.status));
                            }
                            preview["status"] = json!("applied");
                            preview["createdAtMs"] = json!(created);
                            preview["appliedAtMs"] = json!(now);
                            preview["operatorRef"] = json!(actor);
                            shares.counter_repair_receipts.insert(id, preview.clone());
                            Ok(preview)
                        },
                    )
                    .await??;
                state.router_share_sync_wakeup.notify_one();
                Ok(result)
            }))
            .await?;
        }
        Ok(preview)
    }
}
