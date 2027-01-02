//! Accounting must never decide whether the API is available. Admission waits
//! a short time for its accounting steps. A step that is slow, or fails for a
//! reason of its own, is finished later and the request goes on. The terminal
//! usage record carries everything needed to count the request afterwards.
use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;

use super::share_value_quota::ValueAttemptGuard;
use super::{now_ms_i64, AppKind, ServerStateInner, UsageLog, UsageLogContext, UsageRecordKind};
use crate::domain::usage::value_pricing::{
    ResourcePlan, RiskEstimate, ValueQuotaRejection, ValueQuotaRejectionKind,
};
use crate::repository::server_sqlite::value_quota as ledger;

const WAIT: Duration = Duration::from_secs(2);
/// Shorter waits right after a stall keep several steps from adding up.
const STALLED_WAIT: Duration = Duration::from_millis(250);
const STALL_MEMORY_MS: i64 = 10_000;
const ADMISSION_TRIES: u32 = 6;
/// Records kept in memory while the database cannot take them.
const MAX_DEFERRED: usize = 4096;
const FLUSH_BATCH: usize = 64;

#[derive(Debug, Default)]
pub(super) struct Accounting {
    stalled_until_ms: AtomicI64,
    deferred: Mutex<BTreeMap<String, UsageLog>>,
}

/// Why an accounting step of an admission ended without a result.
pub(super) enum AdmissionFailure {
    /// The request itself is not allowed.
    Refused(anyhow::Error),
    /// Bookkeeping failed; the request is still allowed.
    Accounting(anyhow::Error),
}
impl From<anyhow::Error> for AdmissionFailure {
    fn from(error: anyhow::Error) -> Self {
        Self::Accounting(error)
    }
}

pub(super) fn is_storage_error(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.is::<rusqlite::Error>() || cause.is::<std::io::Error>())
}

/// Faults of the USD ledger itself, as opposed to a used-up allowance, a
/// missing price or a revoked authorization.
fn is_accounting_fault(error: &anyhow::Error) -> bool {
    if let Some(rejection) = error.downcast_ref::<ValueQuotaRejection>() {
        return matches!(
            rejection.kind,
            ValueQuotaRejectionKind::Blocked | ValueQuotaRejectionKind::StorageBusy
        );
    }
    is_storage_error(error)
        || error.chain().any(|cause| {
            matches!(
                cause.to_string().as_str(),
                "VALUE_QUOTA_ACCOUNT_CYCLE_UNAVAILABLE"
                    | "VALUE_QUOTA_COVERAGE_INCOMPLETE"
                    | "VALUE_QUOTA_CHECKPOINT_CORRUPT"
                    | "VALUE_QUOTA_WINDOW_CONFLICT"
                    | "VALUE_QUOTA_TRIAL_ATTEMPT_MISSING"
                    | "VALUE_QUOTA_RESTORE_RECONCILIATION_REQUIRED"
                    | "Token evidence task panicked"
                    | "value quota admission task panicked"
            )
        })
}

impl Accounting {
    pub(super) fn limit(&self) -> Duration {
        if now_ms_i64() < self.stalled_until_ms.load(AtomicOrdering::Relaxed) {
            STALLED_WAIT
        } else {
            WAIT
        }
    }

    /// Only a full wait proves a new stall, so short waits cannot extend it.
    pub(super) fn timed_out(&self, step: &'static str, limit: Duration) {
        if limit == WAIT {
            self.stalled_until_ms.store(
                now_ms_i64().saturating_add(STALL_MEMORY_MS),
                AtomicOrdering::Relaxed,
            );
            tracing::warn!(step, "accounting is slow; the request goes on without it");
        }
        metrics::counter!("tokenswitch_accounting_deferred_total", "step" => step).increment(1);
    }

    fn deferred(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, UsageLog>> {
        self.deferred.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Keeps a record the database could not take. The newest revision wins;
    /// returns the older one it replaces.
    pub(super) fn defer(&self, log: &UsageLog) -> Option<UsageLog> {
        let mut deferred = self.deferred();
        if deferred
            .get(&log.request_id)
            .is_some_and(|kept| kept.usage_revision > log.usage_revision)
        {
            return None;
        }
        if deferred.len() >= MAX_DEFERRED && !deferred.contains_key(&log.request_id) {
            tracing::error!("too many usage records are waiting for the database; one is lost");
            return None;
        }
        deferred.insert(log.request_id.clone(), log.clone())
    }

    /// `saved`, or the newer record of the same request that still waits.
    pub(super) fn newest(&self, request_id: &str, saved: Option<UsageLog>) -> Option<UsageLog> {
        let waiting = self.deferred().get(request_id).cloned();
        match (saved, waiting) {
            (Some(saved), Some(waiting)) if waiting.usage_revision > saved.usage_revision => {
                Some(waiting)
            }
            (None, waiting) => waiting,
            (saved, _) => saved,
        }
    }

    /// A stored record recounts its Share contribution on every change. One
    /// that still waits here has no stored record yet, so do the same for it.
    pub(super) fn recount(&self, log: &mut UsageLog) {
        if self.deferred().get(&log.request_id).is_some_and(|kept| {
            kept.share_counter_tokens.is_some() && kept.same_metering_owner(log)
        }) {
            log.share_counter_tokens = Some(log.quota_tokens());
        }
    }

    /// `revision` is stored: the kept record is no longer needed.
    pub(super) fn settled(&self, request_id: &str, revision: u64) -> Option<UsageLog> {
        let mut deferred = self.deferred();
        if deferred.get(request_id)?.usage_revision > revision {
            return None;
        }
        deferred.remove(request_id)
    }
}

impl ServerStateInner {
    /// Runs one accounting step to its end, but waits only briefly for it.
    /// `None`: still running (or it panicked).
    pub(crate) async fn accounting_step<T: Send + 'static>(
        &self,
        step: &'static str,
        task: impl Future<Output = T> + Send + 'static,
    ) -> Option<T> {
        // Dropping the handle detaches the task: a commit is never cancelled
        // between its write and its publication.
        let task = tokio::spawn(self.track_usage_finalizer(task));
        let limit = self.accounting.limit();
        match tokio::time::timeout(limit, task).await {
            Ok(Ok(result)) => Some(result),
            Ok(Err(error)) => {
                tracing::error!(step, %error, "accounting step stopped unexpectedly");
                self.mark_quota_usage_degraded();
                None
            }
            Err(_) => {
                self.accounting.timed_out(step, limit);
                None
            }
        }
    }

    /// Give the request its metering identity and record its opening before
    /// any upstream work. Only a real refusal is an error: without the opening
    /// row, the terminal record inserts the request on its own.
    pub(crate) async fn begin_share_quota_usage(
        &self,
        app: AppKind,
        context: &mut UsageLogContext,
    ) -> anyhow::Result<()> {
        context.quota_app = Some(app);
        let (Some(share_id), Some(email)) = (context.share_id.clone(), context.user_email.as_ref())
        else {
            return Ok(());
        };
        if context.is_health_check {
            return Ok(());
        }
        // Keep this decision even if opening the durable receipt times out.
        let email = email.trim().to_ascii_lowercase();
        context.market_managed = self
            .shares
            .read()
            .await
            .get(&share_id)
            .is_some_and(|share| {
                share.user_grants.get(&email).is_some_and(|grant| {
                    grant.active_market_grant() || grant.entitlement_id.is_some()
                }) || context
                    .request_id
                    .as_ref()
                    .is_some_and(|id| share.market_requests.contains_key(id))
            });
        context.request_id.get_or_insert_with(|| {
            format!(
                "market_{}",
                crate::domain::sharing::quota_cycle::opaque_id()
            )
        });
        let started = *context
            .started_at_ms
            .get_or_insert_with(crate::infra::time::now_ms);
        if let Some(attribution) = self.share_quota_attribution(&share_id, started).await {
            context.quota_attribution = Some(attribution);
        }
        let state = self.self_weak.upgrade().context("Usage owner stopped")?;
        let opening = context.clone();
        match self
            .accounting_step("usage_opening", async move {
                state.open_share_quota_usage(app, opening).await
            })
            .await
        {
            Some(Ok(opened)) => *context = opened,
            Some(Err(AdmissionFailure::Refused(error))) => return Err(error),
            Some(Err(AdmissionFailure::Accounting(error))) => {
                tracing::warn!(%error, "usage opening was not recorded; the terminal record will count it");
            }
            None => {}
        }
        Ok(())
    }

    /// USD admission. See `admit_share_value_request_now` for the rules; this
    /// bounds the wait and lets a request pass a fault of the ledger itself.
    pub(crate) async fn admit_share_value_request(
        self: &Arc<Self>,
        context: &UsageLogContext,
        effective_model: &str,
        effective_tier: Option<&'static str>,
        estimate: RiskEstimate,
        verified_surface: bool,
        resource_plan: Option<ResourcePlan>,
    ) -> anyhow::Result<Option<ValueAttemptGuard>> {
        let Some(share_id) = context.share_id.as_deref() else {
            return Ok(None);
        };
        if context.is_health_check && share_id.starts_with("test-share:") {
            return Ok(None);
        }
        let passed = Arc::new(AtomicBool::new(false));
        let (sender, mut receiver) = tokio::sync::oneshot::channel();
        tokio::spawn({
            let (state, context, model) =
                (self.clone(), context.clone(), effective_model.to_owned());
            let passed = passed.clone();
            async move {
                let mut sender = Some(sender);
                for attempt in 1..=ADMISSION_TRIES {
                    let result = state
                        .admit_share_value_request_now(
                            &context,
                            &model,
                            effective_tier,
                            estimate,
                            verified_surface,
                            resource_plan.clone(),
                        )
                        .await;
                    let retry = result.as_ref().is_err_and(is_busy);
                    let late = match sender.take() {
                        Some(sender) => sender.send(result).err(),
                        None => Some(result),
                    };
                    match late {
                        Some(Ok(Some(guard))) if passed.load(AtomicOrdering::Acquire) => {
                            guard.leave_pending().await;
                        }
                        // Dropping the guard of an abandoned request settles
                        // it as never sent.
                        Some(Err(error)) if !retry => {
                            tracing::warn!(%error, "USD admission was refused after the request had gone on");
                        }
                        _ => {}
                    }
                    if !retry || state.is_shutting_down() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(u64::from(attempt) * 3)).await;
                }
            }
        });
        let limit = self.accounting.limit();
        match tokio::time::timeout(limit, &mut receiver).await {
            Ok(Ok(Err(error))) if is_accounting_fault(&error) => {
                tracing::warn!(%error, share_id, "USD admission has an accounting fault; the request goes on");
            }
            Ok(Ok(result)) => {
                if let (Some(id), Err(error)) = (context.request_id.as_deref(), &result) {
                    if let Some(block) =
                        crate::domain::usage::traffic::ShareBlock::from_capability_error(error)
                    {
                        self.enrich_audit_request(
                            id,
                            crate::logging::AuditRequestDetails {
                                share_block: Some(block),
                                ..Default::default()
                            },
                        );
                    }
                }
                return result;
            }
            Ok(Err(_)) => tracing::error!(share_id, "USD admission stopped unexpectedly"),
            Err(_) => self.accounting.timed_out("usd_admission", limit),
        }
        passed.store(true, AtomicOrdering::Release);
        receiver.close();
        // The answer may have arrived just after the wait ended.
        if let Ok(Ok(Some(guard))) = receiver.try_recv() {
            return Ok(Some(guard));
        }
        // Reading does not need the write lock: an allowance that is already
        // used up still refuses the request.
        if self.recorded_value_exhausted(context, share_id).await {
            return Err(ValueQuotaRejection::new(ValueQuotaRejectionKind::Exhausted).into());
        }
        Ok(None)
    }

    async fn recorded_value_exhausted(&self, context: &UsageLogContext, share_id: &str) -> bool {
        let Some(email) = context
            .user_email
            .as_ref()
            .map(|e| e.trim().to_ascii_lowercase())
        else {
            return false;
        };
        let grant = {
            let shares = self.shares.read().await;
            shares.get(share_id).and_then(|share| {
                let grant = share.user_grants.get(&email).filter(|grant| grant.active)?;
                let addons = grant
                    .entitlement_id
                    .as_ref()
                    .and_then(|id| share.market_entitlements.get(id))
                    .is_some_and(|entitlement| !entitlement.addons.is_empty());
                (!addons).then(|| grant.clone())
            })
        };
        let Some(grant) = grant else {
            return false;
        };
        let check = self.value_quota_exhausted(share_id, &email, grant, now_ms_i64());
        matches!(
            tokio::time::timeout(self.accounting.limit(), check).await,
            Ok(Some(true))
        )
    }

    /// Writes the records that could not be stored when their request ended.
    pub(crate) async fn flush_deferred_usage(&self) {
        let waiting: Vec<UsageLog> = self
            .accounting
            .deferred()
            .values()
            .take(FLUSH_BATCH)
            .cloned()
            .collect();
        for log in waiting {
            let (id, revision) = (log.request_id.clone(), log.usage_revision);
            match self.push_usage_log(log).await {
                Ok(()) => {
                    self.accounting.settled(&id, revision);
                    tracing::info!(request_ref=%crate::logging::opaque_ref("request", &id), "deferred usage recorded");
                }
                Err(error) if is_storage_error(&error) => {
                    tracing::warn!(%error, "the database still cannot take deferred usage");
                    return;
                }
                // A conflict is kept as an incident and needs a review; the
                // same record cannot succeed later.
                Err(_) => {
                    self.accounting.settled(&id, revision);
                }
            }
        }
    }

    /// A market request whose receipt could not be stored at admission gets it
    /// together with its usage, so the lease is still charged.
    pub(super) fn late_market_receipt(
        share: &mut crate::domain::sharing::shares::Share,
        log: &UsageLog,
    ) -> anyhow::Result<()> {
        if share.market_requests.contains_key(&log.request_id) {
            return Ok(());
        }
        let Some(email) = log.user_email.as_deref() else {
            return Ok(());
        };
        crate::domain::sharing::market_trials::admit(
            share,
            email,
            &log.request_id,
            i64::try_from(log.started_at_ms)?,
        )?;
        Ok(())
    }

    pub(super) async fn needs_late_market_receipt(&self, log: &UsageLog) -> bool {
        if log.record_kind != UsageRecordKind::UserInference
            || log.is_health_check
            || log.market_tokens() == 0
        {
            return false;
        }
        let (Some(share_id), Some(email)) = (log.share_id.as_deref(), log.user_email.as_deref())
        else {
            return false;
        };
        let shares = self.shares.read().await;
        shares.get(share_id).is_some_and(|share| {
            !share.market_requests.contains_key(&log.request_id)
                && share
                    .user_grants
                    .get(&email.trim().to_ascii_lowercase())
                    .filter(|grant| grant.active)
                    .and_then(|grant| grant.entitlement_id.as_ref())
                    .and_then(|id| share.market_entitlements.get(id))
                    .is_some_and(|entitlement| {
                        entitlement.active
                            && i64::try_from(log.started_at_ms)
                                .is_ok_and(|at| at >= entitlement.applied_at_ms)
                    })
        })
    }
}

fn is_busy(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<ValueQuotaRejection>()
        .is_some_and(|rejection| rejection.kind == ValueQuotaRejectionKind::StorageBusy)
        || ledger::is_storage_busy(error)
}
