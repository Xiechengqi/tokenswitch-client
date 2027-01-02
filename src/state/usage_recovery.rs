//! Track accounting incidents until we can prove the durable result. An open
//! incident is shown in diagnostics, but it never refuses an API call or a new
//! limit: both keep using the recorded usage. It only holds back edits that
//! carry the exact usage over (another unit or period, a corrected amount).
//! Successful writes to unrelated requests never clear an incident.
use super::*;
use crate::domain::sharing::router_contract::{ShareTokenPeriod, ShareUserGrant};
use crate::domain::sharing::shares::Share;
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

/// Checks before an incident is reported for review. It is still checked
/// every hour afterwards.
const RETRY_LIMIT: u32 = 6;
/// A request this old cannot still be writing its first record.
const ABANDONED_AFTER_MS: i64 = 24 * 3_600_000;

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
    // Never persist a second Usage payload or emit it in diagnostics. A live
    // stream may still need its route while the database contains admission only.
    #[serde(skip)]
    opening: Option<Arc<UsageLog>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opening_policy_digest: Option<String>,
    #[serde(skip)]
    check_reason: Option<&'static str>,
    /// The journal could not take it yet; it is written once it can.
    #[serde(skip)]
    unsaved: bool,
    /// Read from the journal of an earlier process.
    #[serde(skip)]
    loaded: bool,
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
            opening: None,
            opening_policy_digest: None,
            check_reason: None,
            unsaved: false,
            loaded: false,
            first: now,
            last: now,
            attempts: 0,
            generation: 0,
            next: (!matches!(kind, Fault::Provenance | Fault::Store))
                .then_some(now.saturating_add(5000)),
        }
    }
    fn usage(kind: Fault, log: &UsageLog) -> Self {
        let mut issue = Self::new(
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
        issue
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
    fn same_request(&self, log: &UsageLog) -> bool {
        self.request.as_ref() == Some(&log.request_id)
            && self.share == log.share_id
            && self.user == log.user_email.as_ref().map(|u| u.to_ascii_lowercase())
            && self.started == i64::try_from(log.started_at_ms).ok()
            && self.attribution == log.quota_attribution
    }

    fn matches_admission(&self, saved: &UsageLog, route: &UsageLog) -> bool {
        saved.provider_id == "pending-route"
            && saved.failure_kind.as_deref() == Some("quota_admission")
            && saved.usage_state == UsageState::Pending
            && saved.completed_at_ms == 0
            && saved.quota_tokens() == 0
            && saved.share_counter_tokens.is_none()
            && saved.is_user_inference()
            && saved.data_source == route.data_source
            && saved.app == route.app
            && saved.attempt_count == route.attempt_count
            && saved.usage_revision.checked_add(1) == Some(route.usage_revision)
            && self.same_request(saved)
            && self.same_request(route)
    }

    // Profile and tier policy affect how SSE evidence is interpreted. They
    // are not part of the legacy accounting digest, so bind them separately.
    fn opening_policy(log: &UsageLog) -> anyhow::Result<String> {
        Ok(hex::encode(Sha256::digest(serde_json::to_vec(&(
            &log.profile_id,
            &log.service_tier_decision,
            &log.client_service_tier,
            &log.requested_model,
            &log.session_id,
            &log.data_source,
        ))?)))
    }

    fn is_route_incident(&self) -> bool {
        self.kind == Fault::Write
            && self.tokens == Some(0)
            && self.revision == Some(2)
            && self.attribution.is_some()
            && self.metering_digest.is_some()
    }

    /// The failed write carried no usage and the finished record carries none
    /// either, so there is nothing left to account for. A refused request gets
    /// a fresh record with its own start time and no attribution, so only the
    /// request, Share and user have to agree.
    fn nothing_to_settle(&self, log: &UsageLog) -> bool {
        self.kind == Fault::Write
            && self.tokens == Some(0)
            && self.request.as_ref() == Some(&log.request_id)
            && self.share == log.share_id
            && self.user == log.user_email.as_ref().map(|u| u.to_ascii_lowercase())
            && self.revision.is_some_and(|v| v <= log.usage_revision)
            && log.completed_at_ms > 0
            && log.usage_state != UsageState::Pending
            && log.quota_tokens() == 0
    }

    /// Neither the failed write nor the database holds any usage, and nothing
    /// can add it: the request ended with an earlier process or long ago.
    fn abandoned(&self, now: i64) -> bool {
        self.kind == Fault::Write
            && self.tokens == Some(0)
            && (self.loaded
                || self
                    .started
                    .is_some_and(|at| now.saturating_sub(at) > ABANDONED_AFTER_MS))
    }

    fn terminal_matches(&self, log: &UsageLog) -> anyhow::Result<bool> {
        if !self.same_request(log) || self.revision.is_none_or(|v| v > log.usage_revision) {
            return Ok(false);
        }
        if self.tokens == Some(log.quota_tokens())
            && self.metering_digest.as_deref() == Some(log.metering_digest()?.as_str())
        {
            return Ok(true);
        }
        // The first record of a request only opens it. The verified later
        // record of the same request holds everything it stood for.
        if self.kind == Fault::Write
            && self.revision == Some(1)
            && self.tokens == Some(0)
            && log.usage_revision > 1
        {
            return Ok(true);
        }
        // A later revision may supersede only a proved, empty stream opening.
        // Ordinary zero-token errors, conflicting terminals and legacy issues
        // without that proof retain the exact-match rule.
        Ok(self.kind == Fault::Write
            && self.opening_policy_digest.as_deref() == Some(Self::opening_policy(log)?.as_str())
            && self.tokens == Some(0)
            && self.revision.is_some_and(|v| log.usage_revision > v)
            && (log.content_estimate()
                || (log.served_by_upstream()
                    && log.stream_status.as_deref() == Some("completed")
                    && log.usage_state == UsageState::Observed))
            && log.quota_tokens() > 0
            && log.share_counter_tokens == Some(log.quota_tokens())
            && !log.reported_model_mismatch.unwrap_or(false)
            && !log.reported_model_conflict.unwrap_or(false)
            && !log.reported_service_tier_conflict.unwrap_or(false)
            && self.metering_digest.as_deref() == Some(log.stream_opening_digest()?.as_str()))
    }
    /// Whether recorded usage of this grant may be incomplete. Diagnostics only.
    fn affects(&self, grant: Option<&ShareUserGrant>, market: bool) -> bool {
        match self.kind {
            Fault::Market => market,
            Fault::Conversion => false,
            Fault::Projection => {
                grant.is_some_and(|g| g.policy.token_period == ShareTokenPeriod::AccountReset)
            }
            Fault::Counters | Fault::Store => true,
            _ => self.same_window(grant),
        }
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

/// Offline only. The CLI holds the data-directory lock. Never let a request
/// reference select anything except one digest-checked durable write incident.
pub(crate) fn repair_share_usage(
    dir: &Path,
    request_ref: &str,
    apply: Option<&str>,
) -> anyhow::Result<Value> {
    use crate::logging::opaque_ref;
    anyhow::ensure!(
        request_ref
            .strip_prefix("request_")
            .is_some_and(|v| v.len() == 16 && v.bytes().all(|b| b.is_ascii_hexdigit())),
        "invalid request reference"
    );
    let mut target = None;
    let issues = sqlite::counters::stored_issues(dir)?;
    anyhow::ensure!(
        issues.len() <= 256,
        "too many incidents for single-request review"
    );
    for (key, payload) in issues {
        let issue: Problem = serde_json::from_str(&payload)?;
        anyhow::ensure!(issue.key() == key, "usage recovery identity mismatch");
        let Some(id) = issue.request.as_deref() else {
            continue;
        };
        if opaque_ref("request", id) != request_ref {
            continue;
        }
        anyhow::ensure!(
            target.is_none() && issue.is_route_incident() && issue.opening_policy_digest.is_none(),
            "not a unique failed route opening"
        );
        target = Some((key, payload, issue));
    }
    let Some((key, payload, issue)) = target else {
        return sqlite::usage_repair::receipt(dir, request_ref, apply);
    };
    let id = issue.request.as_deref().context("missing request")?;
    sqlite::usage_repair::review(dir, id, &key, &payload, apply, |saved, candidate| {
        anyhow::ensure!(
            issue.same_request(saved)
                && issue.same_request(candidate)
                && saved.usage_revision > 2
                && issue.metering_digest.as_deref()
                    == Some(candidate.stream_opening_digest()?.as_str()),
            "route does not match the failed opening digest"
        );
        Ok(())
    })
}

#[derive(Default)]
struct Registry {
    generation: u64,
    active: BTreeMap<String, Problem>,
}

impl Registry {
    fn due(&self, share: Option<&str>, now: i64) -> Vec<(String, Problem)> {
        let due = self.active.iter().filter(|(_, p)| match share {
            Some(id) => {
                p.matches(id, None)
                    && !matches!(p.kind, Fault::Store | Fault::Provenance | Fault::Market)
            }
            None => p.next.is_some_and(|at| at <= now),
        });
        // After a restart the receipts are only in SQLite. Replay them before
        // checking terminal evidence, even across the batch boundary.
        due.clone()
            .filter(|(_, p)| p.kind == Fault::Counters)
            .chain(due.filter(|(_, p)| p.kind != Fault::Counters))
            .take(32)
            .map(|(k, p)| (k.clone(), p.clone()))
            .collect()
    }
}

#[derive(Clone, Copy)]
pub(super) enum CounterWrite {
    Batch,
    Replay,
}

#[derive(Default)]
pub(super) struct UsageRecovery {
    registry: Mutex<Registry>,
    running: AsyncMutex<()>,
    pub(super) wakeup: Notify,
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
            let mut issue: Problem = serde_json::from_str(&payload)?;
            anyhow::ensure!(issue.key() == key, "usage recovery identity mismatch");
            issue.loaded = true;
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
    /// The normal timer may already have backed off, or exhausted all retries
    /// during a long stream. A new terminal warrants one immediate recheck.
    /// Keep the incident active until the durable evidence passes verification.
    pub(super) fn stream_completed(&self, log: &UsageLog) {
        let mut registry = self.registry();
        let Registry { generation, active } = &mut *registry;
        for issue in active.values_mut() {
            if issue.opening.is_some() && issue.same_request(log) {
                *generation += 1;
                issue.generation = *generation;
                issue.opening = None;
                issue.next = Some(now_ms_i64());
                issue.check_reason = None;
                self.wakeup.notify_one();
            }
        }
    }

    fn unsaved(&self) -> Vec<Problem> {
        self.registry()
            .active
            .values()
            .filter(|p| p.unsaved)
            .cloned()
            .collect()
    }

    /// The journal holds this incident; `false` when it is already settled.
    fn saved(&self, key: &str) -> bool {
        self.registry()
            .active
            .get_mut(key)
            .map(|p| p.unsaved = false)
            .is_some()
    }

    fn finish(&self, key: &str, generation: u64, failure: Option<&'static str>) {
        let mut registry = self.registry();
        let Some(issue) = registry
            .active
            .get_mut(key)
            .filter(|p| p.generation == generation)
        else {
            return;
        };
        if failure.is_none() {
            tracing::info!(fault=?issue.kind, attempts=issue.attempts.saturating_add(1),"verified quota recovery");
            registry.active.remove(key);
        } else {
            issue.check_reason = failure;
            issue.attempts = issue.attempts.saturating_add(1);
            issue.last = now_ms_i64();
            issue.next = match issue.attempts {
                1 => Some(issue.last + 30_000),
                2 => Some(issue.last + 120_000),
                3..=RETRY_LIMIT => Some(issue.last + 600_000),
                _ => Some(issue.last + 3_600_000),
            };
        }
    }
    fn restore_opening(&self, saved: &mut UsageLog, provider_id: &str) {
        if saved.provider_id != "pending-route" {
            return;
        }
        let registry = self.registry();
        let mut candidates = registry.active.values().filter_map(|p| {
            let route = p.opening.as_ref()?;
            p.matches_admission(saved, route).then_some(route)
        });
        if let (Some(route), None) = (candidates.next(), candidates.next()) {
            if route.provider_id == provider_id {
                saved.clone_from(route);
            }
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
    #[cfg(test)]
    pub(super) fn affects(
        &self,
        share: &str,
        user: Option<&str>,
        grant: Option<&ShareUserGrant>,
        market: bool,
    ) -> bool {
        self.registry()
            .active
            .values()
            .any(|p| p.matches(share, user) && p.affects(grant, market))
    }
    /// The exact usage of this user may be incomplete, so it cannot be carried
    /// over to another unit or period, or corrected by hand.
    pub(super) fn usage_unverified(&self, share: &str, user: Option<&str>) -> bool {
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
            if previous.manual_total_baselines.get(&share.id)
                != next.manual_total_baselines.get(&share.id)
            {
                anyhow::ensure!(!self.has_issues(&share.id), "QUOTA_LEDGER_UNAVAILABLE");
            }
            for (email, grant) in &share.user_grants {
                if !grant.active || !self.usage_unverified(&share.id, Some(email)) {
                    continue;
                }
                let old = before.user_grants.get(email);
                let carried = share_value_quota::carries_usage_over(old, &grant.policy);
                let baseline = old.is_some_and(|g| {
                    g.usage_rebase != grant.usage_rebase
                        || g.account_usage_baseline != grant.account_usage_baseline
                });
                anyhow::ensure!(!(baseline || carried), "QUOTA_LEDGER_UNAVAILABLE");
            }
        }
        Ok(())
    }

    fn issues(&self, share: &str) -> Vec<Problem> {
        self.registry()
            .active
            .values()
            .filter(|p| p.matches(share, None) && p.kind != Fault::Market)
            .cloned()
            .collect()
    }

    #[cfg(test)]
    pub(super) fn diagnostics(&self, share: &str) -> Value {
        Self::summary(&self.issues(share))
    }

    fn summary(issues: &[Problem]) -> Value {
        let status = if issues.is_empty() {
            "healthy"
        } else if issues
            .iter()
            .any(|p| p.next.is_none() || p.attempts > RETRY_LIMIT)
        {
            "needsReview"
        } else {
            "recovering"
        };
        // Never associate one request's cause with another request's timing.
        let single = if let [p] = issues { Some(p) } else { None };
        serde_json::json!({
            "status":status, "count":issues.len(),
            "firstAtMs":issues.iter().map(|i|i.first).min(),
            "lastAtMs":issues.iter().map(|i|i.last).max(),
            "nextRetryAtMs":issues.iter().filter_map(|i|i.next).min(),
            "attempts":issues.iter().map(|i|u64::from(i.attempts)).sum::<u64>(),
            "cause":single.map(|i|i.kind), "checkReason":single.and_then(|i| i.check_reason),
            "requestRef":single.and_then(|i|i.request.as_deref()).map(|id|crate::logging::opaque_ref("request",id))
        })
    }

    pub(super) fn share_diagnostics(&self, share: &Share, usage: &UsageStore) -> Value {
        let issues = self.issues(&share.id);
        let mut report = Self::summary(&issues);
        if issues.is_empty() {
            return report;
        }
        let mut owner = false;
        for (email, grant) in &share.user_grants {
            let limited = share.token_limit.is_some()
                || grant.policy.token_limit.is_some()
                || grant.policy.value_quota.is_some();
            if grant.active
                && limited
                && issues
                    .iter()
                    .any(|p| p.matches(&share.id, Some(email)) && p.affects(Some(grant), false))
            {
                owner |= share
                    .owner_email
                    .as_deref()
                    .map_or(grant.role == "owner", |id| id.eq_ignore_ascii_case(email));
            }
        }
        // Accounting incidents no longer stop any user. Older consoles still
        // read these fields.
        report["blockedUserCount"] = Value::from(0);
        report["ownerBlocked"] = Value::from(false);
        if let [issue] = issues.as_slice() {
            // A hint to preview only. The offline transaction still verifies
            // the route, cycle, tariff, scope and receipts before any change.
            if owner
                && issue.is_route_incident()
                && issue.opening_policy_digest.is_none()
                && issue.check_reason == Some("valueEvidence")
                && issue
                    .request
                    .as_deref()
                    .and_then(|id| usage.find_request(id).ok().flatten())
                    .is_some_and(|log| {
                        issue.same_request(&log)
                            && sqlite::usage_repair::legacy_receipt(&log).is_ok()
                    })
            {
                report["offlinePreview"] = Value::Bool(true);
            }
        }
        report
    }
}

impl ServerStateInner {
    /// Restore the failed route only for its HTTP stream, before parsing
    /// response evidence. Delivery ACKs and unrelated updates use durable data.
    pub(crate) async fn update_stream_usage_log_if(
        &self,
        request_id: &str,
        provider_id: &str,
        update: impl FnOnce(&mut UsageLog) -> bool,
    ) -> anyhow::Result<bool> {
        self.update_usage_log_if(request_id, |log| {
            self.usage_recovery.restore_opening(log, provider_id);
            update(log)
        })
        .await
    }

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
        if kind == Fault::Write && accounting::is_storage_error(error) {
            if let Some(older) = self.accounting.defer(log) {
                self.forget_superseded_usage(&older, log).await;
            }
        }
        let mut issue = Problem::usage(kind, log);
        let id = log.request_id.clone();
        let previous = self
            .query_usage(move |usage| usage.find_request(&id))
            .await
            .ok()
            .flatten();
        tracing::warn!(stage, request_ref=%crate::logging::opaque_ref("request",&log.request_id), saved_revision=?previous.as_ref().map(|r|r.usage_revision), saved_tokens=?previous.as_ref().map(UsageLog::quota_tokens), candidate_revision=log.usage_revision,candidate_tokens=log.quota_tokens(),"usage write did not commit");
        if kind == Fault::Write
            && stage == "commit"
            && log.usage_state == UsageState::Pending
            && log.outcome == UsageOutcome::Pending
            && log.completed_at_ms == 0
            && log.quota_tokens() == 0
            && log.share_counter_tokens.is_none()
            && previous
                .as_ref()
                .is_some_and(|saved| issue.matches_admission(saved, log))
            && log
                .stream_opening_digest()
                .is_ok_and(|d| Some(d) == issue.metering_digest)
        {
            issue.opening_policy_digest = Problem::opening_policy(log).ok();
            issue.opening = Some(Arc::new(log.clone()));
        }
        self.record_usage_problem(issue).await;
    }

    /// Every failed write of a request reports its own incident. When a newer
    /// record built on the kept one replaces it, nothing of it can be missing.
    pub(super) async fn forget_superseded_usage(&self, kept: &UsageLog, newer: &UsageLog) {
        if kept.usage_revision >= newer.usage_revision
            || kept.quota_tokens() > newer.quota_tokens()
            // An opening has no usage and may not know its route yet.
            || (kept.quota_tokens() > 0 && !kept.same_metering_owner(newer))
        {
            return;
        }
        let key = Problem::usage(Fault::Write, kept).key();
        if self.usage_recovery.registry().active.remove(&key).is_none() {
            return;
        }
        let dir = self.config_dir.clone();
        if !matches!(
            tokio::task::spawn_blocking(move || sqlite::counters::forget_issue(&dir, &key)).await,
            Ok(Ok(()))
        ) {
            tracing::warn!("a settled usage incident stays in the journal");
        }
    }

    async fn record_usage_problem(&self, mut issue: Problem) {
        issue.unsaved = true;
        self.usage_recovery.report(issue.clone());
        self.save_usage_problem(&issue).await;
    }

    async fn save_usage_problem(&self, issue: &Problem) -> bool {
        let dir = self.config_dir.clone();
        let key = issue.key();
        let row = (key.clone(), serde_json::to_string(issue));
        let saved = tokio::task::spawn_blocking(move || {
            sqlite::counters::remember_issue(&dir, &row.0, &row.1?)
        })
        .await;
        if !matches!(saved, Ok(Ok(()))) {
            tracing::warn!("a usage incident waits in memory for the journal");
            return false;
        }
        if self.usage_recovery.saved(&key) {
            return true;
        }
        // It was settled while its row was being written.
        let dir = self.config_dir.clone();
        let _ =
            tokio::task::spawn_blocking(move || sqlite::counters::forget_issue(&dir, &key)).await;
        true
    }

    /// Writes the incidents the journal could not take when they happened.
    async fn save_waiting_problems(&self) {
        for issue in self.usage_recovery.unsaved() {
            if !self.save_usage_problem(&issue).await {
                return;
            }
        }
    }

    // Hold no strong reference or stale Share snapshot across the delay.
    pub(super) fn schedule_counter_flush(&self) {
        let state = self.self_weak.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if let Some(state) = state.upgrade() {
                state.flush_share_counters().await;
            }
        });
    }

    pub(crate) async fn flush_share_counters(&self) {
        let _workspace = self.codex_workspace_rebind_transactions.lock().await;
        let _commit = self.shares_persistence.gate.lock().await;
        if let Err(error) = self.flush_share_counters_locked().await {
            tracing::error!(%error, "Share counter batch remains in the Usage journal");
            for receipt in self.shares.read().await.counters.pending() {
                self.usage_recovery.report(Problem::new(
                    Fault::Counters,
                    Some(&receipt.change.share_id),
                    None,
                    Some(&receipt.change.request_id),
                ));
            }
        }
    }

    /// The caller holds the Share gate. Every other Share writer also carries
    /// and acknowledges its snapshot's receipts, including settings edits.
    pub(super) async fn flush_share_counters_locked(&self) -> anyhow::Result<()> {
        let snapshot = {
            let shares = self.shares.read().await;
            if shares.counters.len() == 0 {
                return Ok(());
            }
            shares.clone()
        };
        let dir = self.config_dir.clone();
        tokio::task::spawn_blocking(move || sqlite::persist_shares(&dir, &snapshot)).await?
    }

    // The workspace gate is already held from before the Usage write. Replay
    // also takes it before loading the outstanding receipt.
    async fn apply_counter(
        &self,
        receipt: Receipt,
        write: Option<CounterWrite>,
    ) -> anyhow::Result<()> {
        self.try_commit_reviewed_shares(None, write, move |shares, usage, _| {
            let created = receipt.share_created_at_ms;
            let change = if write.is_some() {
                shares.counters.stage(receipt)
            } else {
                receipt.change
            };
            shares.apply_counter_change(&change, created, usage, now_ms_i64())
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
        if let Err(error) = self
            .apply_counter(receipt, sqlite.then_some(CounterWrite::Batch))
            .await
        {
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
                    self.apply_counter(receipt, Some(CounterWrite::Replay))
                        .await?;
                }
            }
            Fault::Write | Fault::Conflict | Fault::Conversion => {
                let _workspace = self.codex_workspace_rebind_transactions.lock().await;
                let _commit = self.usage_persistence.gate.lock().await;
                anyhow::ensure!(self.usage_recovery.current(p), "usage generation changed");
                {
                    // The check below refuses a request whose Share counters
                    // still wait for the next batch. Write them first.
                    let _shares = self.shares_persistence.gate.lock().await;
                    if let Err(error) = self.flush_share_counters_locked().await {
                        tracing::warn!(%error, "Share counters still wait for the next batch");
                    }
                }
                let dir = self.config_dir.clone();
                let issue = p.clone();
                let require_value = issue.kind == Fault::Conversion
                    || self
                        .shares
                        .read()
                        .await
                        .get(share)
                        .and_then(|s| s.user_grants.get(issue.user.as_deref()?))
                        // A cost that never got its evidence matters only to
                        // the allowance it was spent from.
                        .is_some_and(|g| g.policy.value_quota.is_some() && p.same_window(Some(g)));
                tokio::task::spawn_blocking(move || {
                    if issue.kind == Fault::Write {
                        let settled = match sqlite::counters::saved_request(&dir, &id)? {
                            Some(log) => issue.nothing_to_settle(&log),
                            None => issue.abandoned(now_ms_i64()),
                        };
                        if settled {
                            return sqlite::counters::forget_issue(&dir, &issue.key());
                        }
                    }
                    let log = sqlite::counters::verify_terminal(&dir, &id, require_value)?;
                    anyhow::ensure!(
                        log.share_id == issue.share
                            && log.user_email.as_ref().map(|u| u.to_ascii_lowercase())
                                == issue.user,
                        "usage ownership changed"
                    );
                    if issue.kind != Fault::Conversion {
                        anyhow::ensure!(
                            issue.terminal_matches(&log)?,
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
        self.save_waiting_problems().await;
        self.flush_deferred_usage().await;
        let now = now_ms_i64();
        let due = self.usage_recovery.registry().due(share, now);
        for (key, p) in due {
            let failure = self.verify_problem(&p).await.err().map(|error| {
                tracing::warn!(fault=?p.kind,%error,"quota check deferred");
                match error.to_string().as_str() {
                    "USD evidence pending" => "valueEvidence",
                    "conflicting usage still requires review" => "usageConflict",
                    "no observed terminal usage" => "terminalPending",
                    _ => "verification",
                }
            });
            self.usage_recovery.finish(&key, p.generation, failure);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::sharing::quota_cycle::{AccountQuotaCycle, QuotaTimeBasis};

    #[test]
    fn usage_recovery_prioritizes_counters_before_the_batch_limit() {
        // Control BTreeMap order directly, independent of the incident digests.
        for (counter_key, write_key) in [("a", "z"), ("z", "a")] {
            let mut registry = Registry::default();
            for (key, kind) in [(counter_key, Fault::Counters), (write_key, Fault::Write)] {
                registry.active.insert(
                    key.into(),
                    Problem::new(kind, Some("share"), None, Some("request")),
                );
            }
            let due = registry.due(Some("share"), 0);
            assert_eq!(
                (due[0].1.kind, due[1].1.kind),
                (Fault::Counters, Fault::Write)
            );

            // The later key now lies just outside the first 32 in key order.
            for i in 0..31 {
                let id = format!("middle-{i}");
                registry.active.insert(
                    id.clone(),
                    Problem::new(Fault::Write, Some("share"), None, Some(&id)),
                );
            }
            let due = registry.due(None, i64::MAX);
            assert_eq!(due.len(), 32);
            assert_eq!(due[0].1.kind, Fault::Counters);
        }
    }

    #[test]
    fn stale_recheck_cannot_clear_a_new_report_or_reloaded_generation() {
        let recovery = UsageRecovery::default();
        let p = Problem::new(Fault::Projection, Some("one"), None, None);
        let key = p.key();
        recovery.report(p.clone());
        let generation = recovery.registry().active[&key].generation;
        recovery.report(p.clone());
        recovery.finish(&key, generation, None);
        assert!(recovery.has_issues("one"));
        let generation = recovery.registry().active[&key].generation;
        let fresh = UsageRecovery::default();
        fresh.report(p);
        recovery.replace_from(fresh, true);
        recovery.finish(&key, generation, None);
        assert!(recovery.has_issues("one"));
        let generation = recovery.registry().active[&key].generation;
        for _ in 0..7 {
            recovery.finish(&key, generation, Some("verification"));
        }
        assert_eq!(recovery.diagnostics("one")["status"], "needsReview");
        // It is still checked again without an operator.
        assert!(recovery.diagnostics("one")["nextRetryAtMs"].is_i64());
        recovery.finish(&key, generation, None);
        assert!(!recovery.has_issues("one"));
    }

    #[test]
    fn conflict_affects_only_its_account_user_source_and_half_open_window() {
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
                recovery.affects("one", Some("me"), Some(&grant), false),
                blocked
            );
            assert!(!recovery.affects("one", Some("other"), Some(&grant), false));
            assert!(!recovery.affects("two", Some("me"), Some(&grant), false));
        }
    }
}
