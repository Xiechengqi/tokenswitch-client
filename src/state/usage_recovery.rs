//! Keep the affected accounting surface closed until we can prove the durable
//! result. Successful writes to unrelated requests never clear an incident.
use super::*;
use crate::domain::sharing::router_contract::{ShareTokenPeriod, ShareUserGrant};
use crate::repository::server_sqlite::{self as sqlite, counters::Receipt};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Fault {
    Store,
    Write,
    Conflict,
    Provenance,
    Counters,
    Projection,
    Market,
    Conversion,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Problem {
    kind: Fault,
    share: Option<String>,
    user: Option<String>,
    request: Option<String>,
    started: Option<i64>,
    revision: Option<u64>,
    tokens: Option<u64>,
    metering_digest: Option<String>,
    attribution: Option<crate::domain::usage::quota_ledger::QuotaAttribution>,
    first: i64,
    last: i64,
    attempts: u32,
    generation: u64,
    next: Option<i64>,
}

impl Problem {
    fn new(kind: Fault, share: Option<&str>, user: Option<&str>, request: Option<&str>) -> Self {
        let now = now_ms_i64();
        Self {
            kind,
            share: share.map(str::to_owned),
            user: user.map(str::to_ascii_lowercase),
            request: request.map(str::to_owned),
            started: None,
            revision: None,
            tokens: None,
            metering_digest: None,
            attribution: None,
            first: now,
            last: now,
            attempts: 0,
            generation: 0,
            next: (!matches!(kind, Fault::Provenance | Fault::Store))
                .then_some(now.saturating_add(5000)),
        }
    }
    fn key(&self) -> String {
        let tuple = serde_json::to_vec(&(
            self.kind,
            &self.share,
            &self.user,
            &self.request,
            &self.metering_digest,
        ))
        .expect("serializable key");
        hex::encode(Sha256::digest(tuple))
    }
    fn matches(&self, share: &str, user: Option<&str>) -> bool {
        self.share.as_deref().is_none_or(|id| id == share)
            && user.is_none_or(|u| {
                self.user
                    .as_deref()
                    .is_none_or(|owner| u.eq_ignore_ascii_case(owner))
            })
    }
    fn same_window(&self, grant: Option<&ShareUserGrant>) -> bool {
        let Some(at) = self.started else { return true };
        let Some(grant) = grant else { return true };
        if grant.policy.token_period == ShareTokenPeriod::AccountReset {
            return grant.account_quota_cycle.as_ref().is_none_or(|c| {
                c.contains(at)
                    && self.attribution.as_ref().is_none_or(|a| {
                        c.source_ref == a.source_ref
                            && c.source_epoch == a.source_epoch
                            && c.bucket_id == a.bucket_id
                    })
            });
        }
        crate::domain::sharing::token_period::token_period_window(&grant.policy, now_ms_i64())
            .map(|w| w.starts_at_ms.is_none_or(|v| at >= v) && w.ends_at_ms.is_none_or(|v| at < v))
            .unwrap_or(true)
    }
}

#[derive(Default)]
struct Registry {
    generation: u64,
    active: BTreeMap<String, Problem>,
}

#[derive(Default)]
pub(super) struct UsageRecovery {
    registry: Mutex<Registry>,
    running: AsyncMutex<()>,
}

impl std::fmt::Debug for UsageRecovery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageRecovery")
            .field("active", &self.registry().active.len())
            .finish()
    }
}

impl UsageRecovery {
    pub(super) fn load(dir: &Path, market_unavailable: bool) -> anyhow::Result<Self> {
        let recovery = Self::default();
        if market_unavailable {
            recovery.report(Problem::new(Fault::Market, None, None, None));
        }
        for receipt in sqlite::counters::pending(dir)? {
            let change = receipt.change;
            let mut issue = Problem::new(
                Fault::Counters,
                Some(&change.share_id),
                None,
                Some(&change.request_id),
            );
            issue.next = Some(0);
            recovery.report(issue);
        }
        for (key, payload) in sqlite::counters::stored_issues(dir)? {
            let issue: Problem = serde_json::from_str(&payload)?;
            anyhow::ensure!(issue.key() == key, "usage recovery identity mismatch");
            recovery.report(issue);
        }
        Ok(recovery)
    }

    /// A restored database replaces the previous journal. Invalidate any
    /// checks scheduled against the former authority, even for identical IDs.
    pub(super) fn replace_from(&self, source: Self, restored: bool) {
        let mut registry = self.registry();
        registry
            .active
            .retain(|_, p| p.kind == Fault::Store || !restored);
        for (key, issue) in &source.registry().active {
            registry.generation += 1;
            let mut issue = issue.clone();
            issue.generation = registry.generation;
            registry.active.insert(key.clone(), issue);
        }
    }
    fn current(&self, issue: &Problem) -> bool {
        self.registry()
            .active
            .get(&issue.key())
            .is_some_and(|p| p.generation == issue.generation)
    }
    fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(|p| p.into_inner())
    }
    fn report(&self, mut issue: Problem) {
        let mut registry = self.registry();
        registry.generation += 1;
        if registry.active.len() >= 256 && !registry.active.contains_key(&issue.key()) {
            issue = Problem::new(Fault::Store, None, None, None);
        }
        issue.generation = registry.generation;
        let key = issue.key();
        if let Some(old) = registry.active.get(&key) {
            issue.first = old.first;
            issue.attempts = old.attempts;
            issue.next = old.next;
        }
        tracing::warn!(fault=?issue.kind, request_ref=?issue.request.as_deref().map(|id|crate::logging::opaque_ref("request",id)),
            revision=?issue.revision, candidate_tokens=?issue.tokens, "quota recovery required");
        registry.active.insert(key, issue);
    }
    fn finish(&self, key: &str, generation: u64, ok: bool) {
        let mut registry = self.registry();
        let Some(issue) = registry
            .active
            .get_mut(key)
            .filter(|p| p.generation == generation)
        else {
            return;
        };
        if ok {
            tracing::info!(fault=?issue.kind, attempts=issue.attempts+1,"verified quota recovery");
            registry.active.remove(key);
        } else {
            issue.attempts = issue.attempts.saturating_add(1);
            issue.last = now_ms_i64();
            issue.next = match issue.attempts {
                1 => Some(issue.last + 30_000),
                2 => Some(issue.last + 120_000),
                3..=6 => Some(issue.last + 600_000),
                _ => None,
            };
        }
    }
    pub(super) fn has_issues(&self, share: &str) -> bool {
        self.registry()
            .active
            .values()
            .any(|p| p.matches(share, None))
    }
    pub(super) fn global(&self) -> bool {
        self.registry().active.values().any(|p| {
            p.kind == Fault::Store
                || p.share.is_none()
                    && matches!(p.kind, Fault::Write | Fault::Conflict | Fault::Provenance)
        })
    }
    pub(super) fn blocks(
        &self,
        share: &str,
        user: Option<&str>,
        grant: Option<&ShareUserGrant>,
        market: bool,
    ) -> bool {
        self.registry().active.values().any(|p| {
            p.matches(share, user)
                && match p.kind {
                    Fault::Market => market,
                    Fault::Conversion => false,
                    Fault::Projection => grant
                        .is_some_and(|g| g.policy.token_period == ShareTokenPeriod::AccountReset),
                    Fault::Counters | Fault::Store => true,
                    _ => p.same_window(grant),
                }
        })
    }
    pub(super) fn settings_blocked(&self, share: &str, user: Option<&str>) -> bool {
        self.registry().active.values().any(|p| {
            p.matches(share, user)
                && p.kind != Fault::Market
                && (user.is_some() || p.user.is_none())
        })
    }
    pub(super) fn validate_changes(
        &self,
        previous: &ShareStore,
        next: &ShareStore,
    ) -> anyhow::Result<()> {
        if self.registry().active.is_empty() {
            return Ok(());
        }
        for share in &next.shares {
            let Some(before) = previous.get(&share.id) else {
                continue;
            };
            if before.token_limit != share.token_limit && share.token_limit.is_some()
                || previous.manual_total_baselines.get(&share.id)
                    != next.manual_total_baselines.get(&share.id)
            {
                anyhow::ensure!(!self.has_issues(&share.id), "QUOTA_LEDGER_UNAVAILABLE");
            }
            for (email, grant) in &share.user_grants {
                if !grant.active || !self.settings_blocked(&share.id, Some(email)) {
                    continue;
                }
                let old = before.user_grants.get(email);
                let policy = &grant.policy;
                let old_policy = old.filter(|g| g.active).map(|g| &g.policy);
                let changed = old_policy.is_none_or(|p| {
                    p.token_period != policy.token_period
                        || p.token_period_anchor_at_ms != policy.token_period_anchor_at_ms
                        || p.token_limit != policy.token_limit
                        || p.value_quota != policy.value_quota
                });
                let baseline = old.is_some_and(|g| {
                    g.usage_rebase != grant.usage_rebase
                        || g.account_usage_baseline != grant.account_usage_baseline
                });
                let finite = policy.token_limit.is_some() || policy.value_quota.is_some();
                anyhow::ensure!(
                    !(baseline || (changed && finite)),
                    "QUOTA_LEDGER_UNAVAILABLE"
                );
            }
        }
        Ok(())
    }

    pub(super) fn diagnostics(&self, share: &str) -> Value {
        let registry = self.registry();
        let issues: Vec<_> = registry
            .active
            .values()
            .filter(|p| p.matches(share, None) && p.kind != Fault::Market)
            .collect();
        let status = if issues.is_empty() {
            "healthy"
        } else if issues.iter().any(|p| p.next.is_none()) {
            "needsReview"
        } else {
            "recovering"
        };
        serde_json::json!({"status":status,"count":issues.len(),"firstAtMs":issues.iter().map(|i|i.first).min(),"lastAtMs":issues.iter().map(|i|i.last).max(),
            "nextRetryAtMs":issues.iter().filter_map(|i|i.next).min(),"attempts":issues.iter().map(|i|i.attempts).max().unwrap_or(0),"cause":issues.first().map(|i|i.kind)})
    }
}

impl ServerStateInner {
    pub(super) fn mark_market_recovery(&self, request: Option<&str>, share: Option<&str>) {
        self.usage_recovery
            .report(Problem::new(Fault::Market, share, None, request));
    }
    pub(super) async fn mark_conversion_recovery(
        &self,
        share: &str,
        user: &str,
        request: Option<&str>,
    ) {
        self.record_usage_problem(Problem::new(
            Fault::Conversion,
            Some(share),
            Some(user),
            request,
        ))
        .await;
    }
    pub(super) fn mark_projection_recovery(&self, share: &str) {
        self.usage_recovery
            .report(Problem::new(Fault::Projection, Some(share), None, None));
    }
    pub(crate) fn quota_usage_is_degraded(&self) -> bool {
        self.usage_recovery.global()
    }
    pub(crate) fn mark_quota_usage_degraded(&self) {
        self.usage_recovery
            .report(Problem::new(Fault::Store, None, None, None));
    }

    pub(super) async fn failed_usage(
        &self,
        log: &UsageLog,
        error: &anyhow::Error,
        stage: &'static str,
    ) {
        if log.is_health_check {
            return;
        }
        let kind = match error.to_string().as_str() {
            "quota_revision_conflict" | "stale_usage_revision" => Fault::Conflict,
            "quota_attribution_changed" | "quota_attribution_invalid" => Fault::Provenance,
            _ => Fault::Write,
        };
        let mut issue = Problem::new(
            kind,
            log.share_id.as_deref(),
            log.user_email.as_deref(),
            Some(&log.request_id),
        );
        issue.revision = Some(log.usage_revision);
        issue.started = i64::try_from(log.started_at_ms).ok();
        issue.tokens = Some(log.quota_tokens());
        issue.metering_digest = log.metering_digest().ok();
        issue.attribution = log.quota_attribution.clone();
        let id = log.request_id.clone();
        let previous = self
            .query_usage(move |usage| usage.find_request(&id))
            .await
            .ok()
            .flatten();
        tracing::warn!(stage, request_ref=%crate::logging::opaque_ref("request",&log.request_id), saved_revision=?previous.as_ref().map(|r|r.usage_revision), saved_tokens=?previous.as_ref().map(UsageLog::quota_tokens), candidate_revision=log.usage_revision,candidate_tokens=log.quota_tokens(),"usage write did not commit");
        self.record_usage_problem(issue).await;
    }

    async fn record_usage_problem(&self, issue: Problem) {
        let conversion = issue.kind == Fault::Conversion;
        self.usage_recovery.report(issue.clone());
        let dir = self.config_dir.clone();
        if !matches!(
            tokio::task::spawn_blocking(move || sqlite::counters::remember_issue(
                &dir,
                &issue.key(),
                &serde_json::to_string(&issue)?
            ))
            .await,
            Ok(Ok(()))
        ) {
            // Optional conversion evidence does not affect Token enforcement.
            if !conversion {
                self.mark_quota_usage_degraded();
            }
            tracing::error!("quota recovery journal unavailable");
        }
    }

    // The workspace gate is already held from before the Usage write. Replay
    // also takes it before loading the outstanding receipt.
    async fn apply_counter(&self, receipt: Receipt, sqlite: bool) -> anyhow::Result<()> {
        let ack = sqlite.then(|| receipt.clone());
        self.try_commit_reviewed_shares(None, ack, move |shares, usage, _| {
            shares.apply_counter_change(
                &receipt.change,
                receipt.share_created_at_ms,
                usage,
                now_ms_i64(),
            )
        })
        .await??;
        self.router_share_sync_wakeup.notify_one();
        Ok(())
    }
    pub(super) async fn publish_counter(&self, receipt: Receipt, sqlite: bool) {
        let change = &receipt.change;
        let mut issue = Problem::new(
            Fault::Counters,
            Some(&change.share_id),
            None,
            Some(&change.request_id),
        );
        if let Err(error) = self.apply_counter(receipt, sqlite).await {
            if !sqlite {
                issue.next = None;
            }
            tracing::error!(%error,"Share statistics could not be published");
            self.usage_recovery.report(issue);
        }
    }

    async fn verify_problem(self: &Arc<Self>, p: &Problem) -> anyhow::Result<()> {
        let id = p.request.clone().unwrap_or_default();
        let share = p.share.as_deref().unwrap_or_default();
        match p.kind {
            Fault::Provenance | Fault::Store => anyhow::bail!("manual integrity review required"),
            Fault::Market => {
                self.sync_market_trial_value(p.request.as_deref(), false)
                    .await?;
            }
            Fault::Projection => self.refresh_share_account_quota(share).await?,
            Fault::Counters => {
                let _workspace = self.codex_workspace_rebind_transactions.lock().await;
                let _commit = self.usage_persistence.gate.lock().await;
                anyhow::ensure!(self.usage_recovery.current(p), "counter generation changed");
                let dir = self.config_dir.clone();
                let pending =
                    tokio::task::spawn_blocking(move || sqlite::counters::outstanding(&dir, &id))
                        .await??;
                if let Some(receipt) = pending {
                    self.apply_counter(receipt, true).await?;
                }
            }
            Fault::Write | Fault::Conflict | Fault::Conversion => {
                let _workspace = self.codex_workspace_rebind_transactions.lock().await;
                let _commit = self.usage_persistence.gate.lock().await;
                anyhow::ensure!(self.usage_recovery.current(p), "usage generation changed");
                let dir = self.config_dir.clone();
                let issue = p.clone();
                let require_value = issue.kind == Fault::Conversion
                    || self
                        .shares
                        .read()
                        .await
                        .get(share)
                        .and_then(|s| s.user_grants.get(issue.user.as_deref()?))
                        .is_some_and(|g| g.policy.value_quota.is_some());
                tokio::task::spawn_blocking(move || {
                    let log = sqlite::counters::verify_terminal(&dir, &id, require_value)?;
                    anyhow::ensure!(
                        log.share_id == issue.share
                            && log.user_email.as_ref().map(|u| u.to_ascii_lowercase())
                                == issue.user,
                        "usage ownership changed"
                    );
                    if issue.kind != Fault::Conversion {
                        anyhow::ensure!(
                            issue.started == i64::try_from(log.started_at_ms).ok()
                                && log.quota_attribution == issue.attribution
                                && issue.revision.is_some_and(|v| log.usage_revision >= v)
                                && issue.tokens == Some(log.quota_tokens())
                                && issue.metering_digest.as_deref()
                                    == Some(log.metering_digest()?.as_str()),
                            "conflicting usage still requires review"
                        );
                    }
                    sqlite::counters::forget_issue(&dir, &issue.key())?;
                    Ok::<_, anyhow::Error>(())
                })
                .await??;
            }
        }
        Ok(())
    }

    pub(crate) async fn recover_usage(self: &Arc<Self>, share: Option<&str>) {
        let _run = self.usage_recovery.running.lock().await;
        let now = now_ms_i64();
        let due: Vec<_> = self
            .usage_recovery
            .registry()
            .active
            .iter()
            .filter(|(_, p)| match share {
                Some(id) => {
                    p.matches(id, None)
                        && !matches!(p.kind, Fault::Store | Fault::Provenance | Fault::Market)
                }
                None => p.next.is_some_and(|at| at <= now),
            })
            .take(32)
            .map(|(k, p)| (k.clone(), p.clone()))
            .collect();
        for (key, p) in due {
            let result = self.verify_problem(&p).await;
            if let Err(error) = &result {
                tracing::warn!(fault=?p.kind,%error,"quota check deferred");
            }
            self.usage_recovery
                .finish(&key, p.generation, result.is_ok());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::sharing::quota_cycle::{AccountQuotaCycle, QuotaTimeBasis};

    #[test]
    fn stale_recheck_cannot_clear_a_new_report_or_reloaded_generation() {
        let recovery = UsageRecovery::default();
        let p = Problem::new(Fault::Projection, Some("one"), None, None);
        let key = p.key();
        recovery.report(p.clone());
        let generation = recovery.registry().active[&key].generation;
        recovery.report(p.clone());
        recovery.finish(&key, generation, true);
        assert!(recovery.has_issues("one"));
        let generation = recovery.registry().active[&key].generation;
        let fresh = UsageRecovery::default();
        fresh.report(p);
        recovery.replace_from(fresh, true);
        recovery.finish(&key, generation, true);
        assert!(recovery.has_issues("one"));
        let generation = recovery.registry().active[&key].generation;
        for _ in 0..7 {
            recovery.finish(&key, generation, false);
        }
        assert_eq!(recovery.diagnostics("one")["status"], "needsReview");
        assert!(recovery.diagnostics("one")["nextRetryAtMs"].is_null());
        recovery.finish(&key, generation, true);
        assert!(!recovery.has_issues("one"));
    }

    #[test]
    fn conflict_blocks_only_its_account_user_source_and_half_open_window() {
        let mut grant = ShareUserGrant::default();
        grant.policy.token_period = ShareTokenPeriod::AccountReset;
        grant.account_quota_cycle = Some(AccountQuotaCycle {
            stream_incarnation: "client".into(),
            source_ref: "src".into(),
            source_epoch: 2,
            cycle_id: "cycle".into(),
            bucket_id: "weekly".into(),
            cycle_sequence: 1,
            cycle_revision: 1,
            starts_at_ms: 100,
            ends_at_ms: Some(200),
            observed_at_ms: 140,
            event_id: "event".into(),
            basis: QuotaTimeBasis::UpstreamWindow,
        });
        for (at, epoch, blocked) in [
            (99, 2, false),
            (100, 2, true),
            (199, 2, true),
            (200, 2, false),
            (110, 1, false),
        ] {
            let recovery = UsageRecovery::default();
            let mut p = Problem::new(Fault::Conflict, Some("one"), Some("me"), Some("req"));
            p.started = Some(at);
            p.attribution = Some(crate::domain::usage::quota_ledger::QuotaAttribution {
                source_ref: "src".into(),
                source_epoch: epoch,
                bucket_id: "weekly".into(),
                started_at_ms: at,
            });
            recovery.report(p);
            assert_eq!(
                recovery.blocks("one", Some("me"), Some(&grant), false),
                blocked
            );
            assert!(!recovery.blocks("one", Some("other"), Some(&grant), false));
            assert!(!recovery.blocks("two", Some("me"), Some(&grant), false));
        }
    }
}
