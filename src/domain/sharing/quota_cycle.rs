//! Account-owned quota periods. This module contains no I/O: callers must
//! validate the captured credential fence and durably commit the candidate
//! ledger before publishing a new period.
use std::collections::BTreeMap;

use rand::RngCore;
use serde::{Deserialize, Serialize};

pub const QUOTA_CYCLE_SCHEMA: u16 = 1;
pub const CODEX_WEEK_MS: i64 = 604_800_000;
const WINDOW_TOLERANCE_MS: u64 = 60_000;
const END_JITTER_MS: u64 = 5_000;

/// A window start inferred from `end - duration` must exceed the current
/// cycle start by more than this tolerance before it is accepted as evidence
/// of an upstream reset. Redeeming a reset credit stamps the cycle start at
/// the local receipt instant, while the upstream window anchored by that
/// redemption begins only once the provider has processed it — measured at
/// ~13s in production (receipt 19:10:32.464 vs inferred window start
/// 19:10:45.000). Genuine early resets shift the window start by hours or
/// days, so five minutes absorbs receipt-processing noise without weakening
/// detection.
pub const INFERRED_WINDOW_START_TOLERANCE_MS: i64 = 300_000;

pub fn opaque_id() -> String {
    let mut bytes = [0; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuotaSourceFence {
    pub account_incarnation: u64,
    pub identity_generation: u64,
    pub credential_generation: u64,
    pub quota_credential_generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuotaTimeBasis {
    UpstreamWindow,
    DerivedFromWindow,
    KnownNaturalBoundary,
    PublicAnnouncement,
    RedeemConfirmation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuotaWindowObservation {
    pub bucket_id: String,
    pub starts_at_ms: Option<i64>,
    pub ends_at_ms: i64,
    pub duration_ms: Option<i64>,
    pub observed_at_ms: i64,
    pub basis: QuotaTimeBasis,
}

impl QuotaWindowObservation {
    pub fn validate_end(&self) -> Result<(), &'static str> {
        if self.bucket_id.is_empty()
            || self.observed_at_ms < 0
            || self.ends_at_ms <= self.observed_at_ms
            || self
                .ends_at_ms
                .checked_sub(self.observed_at_ms)
                .is_none_or(|delay| delay > 400 * 24 * 60 * 60 * 1000)
        {
            return Err("quota_boundary_invalid");
        }
        Ok(())
    }
    pub fn start(&self) -> Result<i64, &'static str> {
        self.validate_end()?;
        let start = self
            .starts_at_ms
            .or_else(|| {
                self.duration_ms
                    .filter(|duration| *duration > 0)
                    .and_then(|duration| self.ends_at_ms.checked_sub(duration))
            })
            .ok_or("quota_boundary_unavailable")?;
        if self.bucket_id.is_empty()
            || start < 0
            || start > self.observed_at_ms
            || self.ends_at_ms <= start
            || self.ends_at_ms <= self.observed_at_ms
        {
            return Err("quota_boundary_invalid");
        }
        Ok(start)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountQuotaCycle {
    pub stream_incarnation: String,
    pub source_ref: String,
    pub source_epoch: u64,
    pub bucket_id: String,
    pub cycle_id: String,
    pub cycle_sequence: u64,
    pub cycle_revision: u64,
    pub starts_at_ms: i64,
    pub ends_at_ms: Option<i64>,
    pub basis: QuotaTimeBasis,
    pub observed_at_ms: i64,
    pub event_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AccountQuotaBaseline {
    pub source_ref: String,
    pub cycle_id: String,
    pub target_tokens: u64,
    pub usage_watermark: u64,
    pub applied_at_ms: i64,
    pub applied_by: Option<String>,
}

impl AccountQuotaCycle {
    /// Persisted USD admission key. A retroactive boundary can change the
    /// cycle containing a request without changing its source or bucket.
    pub(crate) fn value_window_id(&self) -> String {
        format!(
            "account:{}:{}:{}:{}",
            self.source_ref, self.source_epoch, self.bucket_id, self.cycle_id
        )
    }

    pub fn contains(&self, started_at_ms: i64) -> bool {
        started_at_ms >= self.starts_at_ms && self.ends_at_ms.is_none_or(|end| started_at_ms < end)
    }

    pub fn same_cycle(&self, other: &Self) -> bool {
        self.stream_incarnation == other.stream_incarnation
            && self.source_ref == other.source_ref
            && self.source_epoch == other.source_epoch
            && self.bucket_id == other.bucket_id
            && self.cycle_id == other.cycle_id
    }

    pub fn same_window(&self, other: &Self) -> bool {
        self.same_cycle(other) && self.matches_bounds(other.starts_at_ms, other.ends_at_ms)
    }

    pub(crate) fn matches_bounds(&self, start: i64, end: Option<i64>) -> bool {
        self.starts_at_ms.abs_diff(start) <= WINDOW_TOLERANCE_MS
            && match (self.ends_at_ms, end) {
                (Some(a), Some(b)) => a.abs_diff(b) <= WINDOW_TOLERANCE_MS,
                (None, None) => true,
                _ => false,
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuotaCycleSource {
    pub source_ref: String,
    pub source_epoch: u64,
    pub provider_type: String,
    pub bucket_id: String,
    pub fence: QuotaSourceFence,
    pub cycle: Option<AccountQuotaCycle>,
    #[serde(default)]
    pub next_boundary_ms: Option<i64>,
    #[serde(default)]
    pub last_observed_at_ms: i64,
    /// Earliest plausible start of a weekly window after the most recent voucher.
    /// Upstream deadlines have whole-second precision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redeemed_window_from_ms: Option<i64>,
    /// Set only while the active redemption uses its local receipt time.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub provisional_receipt_boundary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QuotaEventStatus {
    Committed,
    Historical,
    NeedsReconcile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuotaResetEvent {
    pub event_id: String,
    pub source_ref: String,
    pub bucket_id: String,
    pub effective_at_ms: i64,
    pub discovered_at_ms: i64,
    pub basis: QuotaTimeBasis,
    pub status: QuotaEventStatus,
    pub cycle_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuotaResetCorrection {
    pub event_key: String,
    pub previous_effective_at_ms: i64,
    pub effective_at_ms: i64,
    pub discovered_at_ms: i64,
    pub applied: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResetCreditStatus {
    IntentDurable,
    Dispatched,
    Unknown,
    Confirmed,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResetCreditOperation {
    pub operation_id: String,
    pub request_id: String,
    pub source_ref: String,
    pub fence: QuotaSourceFence,
    pub status: ResetCreditStatus,
    pub created_at_ms: i64,
    pub confirmed_at_ms: Option<i64>,
    pub result: Option<String>,
    #[serde(default)]
    pub credit_fingerprint: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublicResetCursor {
    pub etag: Option<String>,
    pub next_cursor: Option<String>,
    pub from_at_ms: Option<i64>,
    pub checked_at_ms: Option<i64>,
    pub retry_at_ms: Option<i64>,
    #[serde(default)]
    pub cache_query: Option<String>,
    #[serde(default)]
    pub cache_evidence: Option<String>,
    #[serde(default)]
    pub high_watermark_ms: Option<i64>,
    #[serde(default)]
    pub failures: u16,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuotaCycleLedger {
    pub schema_version: u16,
    pub stream_incarnation: String,
    /// Internal, hashed canonical identities. Never project these map keys.
    pub sources: BTreeMap<String, QuotaCycleSource>,
    pub events: BTreeMap<String, QuotaResetEvent>,
    pub operations: BTreeMap<String, ResetCreditOperation>,
    pub public_cursor: PublicResetCursor,
    /// Minimal validated announcement evidence; no untrusted text or URLs.
    #[serde(default)]
    pub public_events: BTreeMap<String, i64>,
    #[serde(default)]
    pub public_status_cursor: PublicResetCursor,
    #[serde(default)]
    pub public_status_latest: Option<String>,
    #[serde(default)]
    pub corrections: Vec<QuotaResetCorrection>,
    #[serde(default)]
    pub redeem_recovery_required: bool,
    #[serde(default)]
    pub revision: u64,
}

impl Default for QuotaCycleLedger {
    fn default() -> Self {
        Self {
            schema_version: QUOTA_CYCLE_SCHEMA,
            stream_incarnation: opaque_id(),
            sources: BTreeMap::new(),
            events: BTreeMap::new(),
            operations: BTreeMap::new(),
            public_cursor: PublicResetCursor::default(),
            public_events: BTreeMap::new(),
            revision: 0,
            public_status_cursor: PublicResetCursor::default(),
            public_status_latest: None,
            corrections: Vec::new(),
            redeem_recovery_required: false,
        }
    }
}

fn observed_week_matches(cycle: &AccountQuotaCycle, floor: i64) -> bool {
    cycle
        .ends_at_ms
        .is_some_and(|end| end.saturating_sub(CODEX_WEEK_MS) >= floor)
}

impl QuotaCycleLedger {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.schema_version != QUOTA_CYCLE_SCHEMA {
            return Err("unsupported_quota_cycle_schema");
        }
        if self.stream_incarnation.is_empty() {
            return Err("quota_stream_invalid");
        }
        let mut refs = std::collections::BTreeSet::new();
        for (identity, source) in &self.sources {
            if identity.is_empty()
                || source.source_ref.is_empty()
                || source.provider_type.is_empty()
                || source.bucket_id.is_empty()
                || source.source_epoch == 0
                || source.last_observed_at_ms < 0
                || source.redeemed_window_from_ms.is_some_and(|time| {
                    time < 0
                        || source.provider_type != "codex_oauth"
                        || source.bucket_id != "shared_weekly"
                })
                || source.next_boundary_ms.is_some_and(|time| time < 0)
                || !refs.insert(&source.source_ref)
            {
                return Err("quota_source_invalid");
            }
            if let Some(cycle) = &source.cycle {
                if cycle.stream_incarnation != self.stream_incarnation
                    || cycle.source_ref != source.source_ref
                    || cycle.source_epoch != source.source_epoch
                    || cycle.bucket_id != source.bucket_id
                    || cycle.cycle_id.is_empty()
                    || cycle.cycle_sequence == 0
                    || cycle.cycle_revision == 0
                    || cycle.starts_at_ms < 0
                    || cycle.observed_at_ms < cycle.starts_at_ms
                    || cycle
                        .ends_at_ms
                        .is_some_and(|end| end <= cycle.starts_at_ms)
                {
                    return Err("quota_cycle_invalid");
                }
                let event = self
                    .events
                    .get(&format!("{}:{}", source.source_ref, cycle.event_id))
                    .ok_or("quota_cycle_event_missing")?;
                if event.cycle_id != cycle.cycle_id
                    || event.effective_at_ms != cycle.starts_at_ms
                    || event.status == QuotaEventStatus::Historical
                {
                    return Err("quota_cycle_event_mismatch");
                }
            }
        }
        for (key, event) in &self.events {
            let source = self
                .source(&event.source_ref)
                .ok_or("quota_event_source_missing")?;
            if event.event_id.is_empty()
                || event.event_id.len() > 256
                || *key != format!("{}:{}", event.source_ref, event.event_id)
                || event.bucket_id != source.bucket_id
                || event.effective_at_ms < 0
                || event.effective_at_ms > event.discovered_at_ms
                || (event.status == QuotaEventStatus::Committed && event.cycle_id.is_empty())
                || (event.status == QuotaEventStatus::Historical && !event.cycle_id.is_empty())
            {
                return Err("quota_event_invalid");
            }
        }
        let mut corrections = std::collections::BTreeSet::new();
        let mut applied = BTreeMap::new();
        for correction in &self.corrections {
            if !self.events.contains_key(&correction.event_key)
                || correction.previous_effective_at_ms < 0
                || correction.effective_at_ms < 0
                || correction.effective_at_ms > correction.discovered_at_ms
                || correction.previous_effective_at_ms == correction.effective_at_ms
                || !corrections.insert((
                    &correction.event_key,
                    correction.previous_effective_at_ms,
                    correction.effective_at_ms,
                    correction.applied,
                ))
            {
                return Err("quota_correction_invalid");
            }
            if correction.applied
                && applied
                    .insert(&correction.event_key, correction.effective_at_ms)
                    .is_some_and(|previous| previous != correction.previous_effective_at_ms)
            {
                return Err("quota_correction_chain_invalid");
            }
        }
        if applied
            .iter()
            .any(|(key, time)| self.events[*key].effective_at_ms != *time)
        {
            return Err("quota_correction_chain_invalid");
        }
        let mut request_ids = std::collections::BTreeSet::new();
        for (key, operation) in &self.operations {
            if operation.operation_id.is_empty()
                || *key != operation.operation_id
                || operation.request_id.is_empty()
                || !request_ids.insert(&operation.request_id)
                || self.source(&operation.source_ref).is_none()
                || operation.created_at_ms < 0
                || operation
                    .confirmed_at_ms
                    .is_some_and(|time| time < operation.created_at_ms)
                || (operation.status == ResetCreditStatus::Confirmed)
                    != operation.confirmed_at_ms.is_some()
                || (matches!(
                    operation.status,
                    ResetCreditStatus::Confirmed | ResetCreditStatus::Rejected
                ) && operation.result.is_none())
            {
                return Err("quota_reset_operation_invalid");
            }
            if operation.status == ResetCreditStatus::Confirmed {
                let event = self
                    .events
                    .get(&format!(
                        "{}:redeem:{}",
                        operation.source_ref, operation.request_id
                    ))
                    .ok_or("quota_reset_receipt_event_missing")?;
                if event.basis != QuotaTimeBasis::RedeemConfirmation
                    || event.status == QuotaEventStatus::Historical
                {
                    return Err("quota_reset_receipt_event_invalid");
                }
            }
        }
        for cursor in [&self.public_cursor, &self.public_status_cursor] {
            if [
                cursor.from_at_ms,
                cursor.checked_at_ms,
                cursor.retry_at_ms,
                cursor.high_watermark_ms,
            ]
            .into_iter()
            .flatten()
            .any(|time| time < 0)
                || cursor
                    .etag
                    .as_ref()
                    .is_some_and(|etag| etag.len() > 1024 || etag.contains(['\r', '\n']))
                || cursor.next_cursor.as_ref().is_some_and(|value| {
                    value.is_empty()
                        || value.len() > 1024
                        || !value
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
                })
                || (cursor.next_cursor.is_some() && cursor.from_at_ms.is_none())
            {
                return Err("quota_public_cursor_invalid");
            }
        }
        if self.public_events.iter().any(|(id, time)| {
            id.is_empty()
                || id.len() > 64
                || *time < 0
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        }) {
            return Err("quota_public_event_invalid");
        }
        Ok(())
    }

    /// Only a freshly verified identity may register/update a fence. Token
    /// refresh generation is deliberately absent from QuotaSourceFence.
    pub fn register_source(
        &mut self,
        identity: String,
        provider_type: String,
        bucket_id: String,
        fence: QuotaSourceFence,
    ) -> Result<String, &'static str> {
        self.validate()?;
        if identity.is_empty() || bucket_id.is_empty() {
            return Err("identity_unverified");
        }
        let existed = self.sources.contains_key(&identity);
        let source = self
            .sources
            .entry(identity)
            .or_insert_with(|| QuotaCycleSource {
                source_ref: opaque_id(),
                source_epoch: 1,
                provider_type: provider_type.clone(),
                bucket_id: bucket_id.clone(),
                fence: fence.clone(),
                cycle: None,
                next_boundary_ms: None,
                last_observed_at_ms: 0,
                redeemed_window_from_ms: None,
                provisional_receipt_boundary: false,
            });
        if source.provider_type != provider_type || source.bucket_id != bucket_id {
            return Err("quota_source_scope_mismatch");
        }
        if !existed || source.fence != fence {
            source.fence = fence;
            self.revision = self
                .revision
                .checked_add(1)
                .ok_or("quota_revision_overflow")?;
        }
        Ok(source.source_ref.clone())
    }

    pub fn source(&self, source_ref: &str) -> Option<&QuotaCycleSource> {
        self.sources
            .values()
            .find(|source| source.source_ref == source_ref)
    }

    pub fn observe(
        &mut self,
        source_ref: &str,
        fence: &QuotaSourceFence,
        observation: &QuotaWindowObservation,
    ) -> Result<bool, &'static str> {
        observation.validate_end()?;
        let inferred_start = match observation.start() {
            Ok(start) => Some(start),
            Err("quota_boundary_unavailable") => None,
            Err(error) => return Err(error),
        };
        let source = self
            .sources
            .values_mut()
            .find(|s| s.source_ref == source_ref)
            .ok_or("quota_source_missing")?;
        if &source.fence != fence {
            return Err("quota_source_fence_changed");
        }
        if source.bucket_id != observation.bucket_id {
            return Err("quota_bucket_mismatch");
        }
        if observation.observed_at_ms < source.last_observed_at_ms
            || source
                .cycle
                .as_ref()
                .is_some_and(|cycle| observation.observed_at_ms < cycle.observed_at_ms)
            || source
                .redeemed_window_from_ms
                .is_some_and(|start| inferred_start.is_none_or(|seen| seen < start))
        {
            return Ok(false);
        }
        let mut provisional_cleared = false;
        if source.provisional_receipt_boundary {
            if let (Some(start), Some(cycle)) = (inferred_start, source.cycle.as_ref()) {
                if cycle.basis == QuotaTimeBasis::RedeemConfirmation {
                    if start <= cycle.starts_at_ms {
                        let event = cycle.event_id.clone();
                        source.provisional_receipt_boundary = false;
                        // A window start for the just-redeemed week, explicit
                        // or inferred from the upstream-declared duration, can
                        // refine receipt time.
                        self.apply_reset(
                            source_ref,
                            fence,
                            &event,
                            start,
                            observation.observed_at_ms,
                            QuotaTimeBasis::RedeemConfirmation,
                        )?;
                        return self.observe(source_ref, fence, observation);
                    }
                    if start
                        <= cycle
                            .starts_at_ms
                            .saturating_add(INFERRED_WINDOW_START_TOLERANCE_MS)
                    {
                        // The upstream corroborates a window beginning at or
                        // just after the receipt (redemption processing takes
                        // seconds). The conservative receipt time stands, but
                        // it is no longer provisional: nothing further can
                        // refine it, and leaving the flag set would block no
                        // code path yet misreport the boundary as unconfirmed
                        // forever.
                        source.provisional_receipt_boundary = false;
                        provisional_cleared = true;
                        self.revision = self.revision.saturating_add(1);
                    }
                }
            }
        }
        let boundary_changed = source.next_boundary_ms != Some(observation.ends_at_ms);
        let freshness_changed = source.last_observed_at_ms != observation.observed_at_ms;
        source.next_boundary_ms = Some(observation.ends_at_ms);
        source.last_observed_at_ms = observation.observed_at_ms;
        if boundary_changed || freshness_changed {
            self.revision = self.revision.saturating_add(1);
        }
        if source.cycle.is_none() {
            let Some(inferred_start) = inferred_start else {
                return Ok(boundary_changed || freshness_changed);
            };
            source.cycle = Some(AccountQuotaCycle {
                stream_incarnation: self.stream_incarnation.clone(),
                source_ref: source.source_ref.clone(),
                source_epoch: source.source_epoch,
                bucket_id: source.bucket_id.clone(),
                cycle_id: opaque_id(),
                cycle_sequence: 1,
                cycle_revision: 1,
                starts_at_ms: inferred_start,
                ends_at_ms: Some(observation.ends_at_ms),
                basis: observation.basis,
                observed_at_ms: observation.observed_at_ms,
                event_id: format!("initial:{}", observation.ends_at_ms),
            });
            let cycle = source.cycle.as_ref().expect("initialized above");
            self.events.insert(
                format!("{source_ref}:{}", cycle.event_id),
                QuotaResetEvent {
                    event_id: cycle.event_id.clone(),
                    source_ref: source_ref.into(),
                    bucket_id: source.bucket_id.clone(),
                    effective_at_ms: cycle.starts_at_ms,
                    discovered_at_ms: observation.observed_at_ms,
                    basis: observation.basis,
                    status: QuotaEventStatus::Committed,
                    cycle_id: cycle.cycle_id.clone(),
                },
            );
            self.revision = self.revision.saturating_add(1);
            return Ok(true);
        }
        let cycle = source.cycle.as_mut().expect("initialized above");
        // Once a known boundary has elapsed, advance there (not at discovery
        // time). With no recurring proof the following end remains unknown.
        let boundary = cycle
            .ends_at_ms
            .filter(|end| *end <= observation.observed_at_ms);
        if let Some(boundary) = boundary {
            self.apply_reset(
                source_ref,
                fence,
                &format!("natural:{boundary}"),
                boundary,
                observation.observed_at_ms,
                QuotaTimeBasis::KnownNaturalBoundary,
            )?;
            return self.observe(source_ref, fence, observation).map(|_| true);
        }
        // An upstream window whose start is later than the cycle start is
        // positive proof the account window rolled ahead of any known
        // boundary: with the window length declared upstream, the start
        // inferred from `end - duration` is arithmetic evidence, not a
        // heuristic. Without this check an early off-site reset is silently
        // absorbed by the end-correction branch below, which then erases the
        // evidence by moving `endsAtMs` onto the new window.
        let advance_start = if let Some(start) = observation.starts_at_ms {
            // An explicit upstream start is authoritative evidence; the
            // receipt-noise tolerance does not apply to it.
            (start > cycle.starts_at_ms).then_some(start)
        } else {
            inferred_start.filter(|start| {
                *start
                    > cycle
                        .starts_at_ms
                        .saturating_add(INFERRED_WINDOW_START_TOLERANCE_MS)
            })
        };
        if let Some(start) = advance_start {
            self.apply_reset(
                source_ref,
                fence,
                &format!("upstream:{start}"),
                start,
                observation.observed_at_ms,
                observation.basis,
            )?;
            return self.observe(source_ref, fence, observation).map(|_| true);
        }
        // Reaching here, the observation either corroborates the current
        // window or merely corrects its end inside the tolerance. A stale or
        // contradictory inference must never overwrite a confirmed early
        // reset, and never regresses it either: the freshness guards above
        // reject observations older than what advanced the cycle.
        // Keep next_boundary_ms as upstream evidence for redemption. Debounce
        // only the projected end, after checking both ways a cycle can roll.
        let changed = cycle
            .ends_at_ms
            .is_none_or(|end| end.abs_diff(observation.ends_at_ms) >= END_JITTER_MS);
        if changed {
            cycle.ends_at_ms = Some(observation.ends_at_ms);
            cycle.cycle_revision = cycle.cycle_revision.saturating_add(1);
            self.revision = self.revision.saturating_add(1);
        }
        cycle.observed_at_ms = observation.observed_at_ms;
        Ok(changed || freshness_changed || provisional_cleared)
    }

    /// Use an old projection only when its observation already belongs to the redeemed week.
    pub fn apply_redemption(
        &mut self,
        operation: &ResetCreditOperation,
        effective: i64,
        discovered: i64,
        from_receipt_time: bool,
    ) -> Result<(), &'static str> {
        let source = self
            .source(&operation.source_ref)
            .ok_or("quota_source_missing")?;
        if source.provider_type != "codex_oauth" || source.bucket_id != "shared_weekly" {
            return Err("quota_bucket_mismatch");
        }
        // A reviewed historical receipt may outlive the process which dispatched it.
        // Its durable source and identity generation were verified by reconciliation.
        let fence = source.fence.clone();
        if fence.identity_generation != operation.fence.identity_generation {
            return Err("quota_source_stale");
        }
        let earliest = operation.created_at_ms.min(effective).div_euclid(1000) * 1000;
        let effective = source
            .cycle
            .as_ref()
            .filter(|cycle| {
                from_receipt_time
                    && cycle.basis == QuotaTimeBasis::UpstreamWindow
                    && (earliest..=effective).contains(&cycle.starts_at_ms)
                    && observed_week_matches(cycle, earliest)
            })
            .map_or(effective, |cycle| cycle.starts_at_ms);
        let was_historical = source
            .cycle
            .as_ref()
            .is_some_and(|c| effective < c.starts_at_ms);
        let observed = source.last_observed_at_ms;
        let known_end = source.next_boundary_ms.filter(|end| {
            observed >= effective
                && *end > observed
                && end.saturating_sub(CODEX_WEEK_MS) >= earliest
        });
        self.apply_reset(
            &operation.source_ref,
            &fence,
            &format!("redeem:{}", operation.request_id),
            effective,
            discovered,
            QuotaTimeBasis::RedeemConfirmation,
        )?;
        if was_historical {
            // A reconciled, closed window has its own identity. Never replace the newer current pointer.
            let key = format!("{}:redeem:{}", operation.source_ref, operation.request_id);
            let same_boundary = self
                .events
                .values()
                .find(|e| {
                    e.source_ref == operation.source_ref
                        && e.effective_at_ms == effective
                        && e.status == QuotaEventStatus::Committed
                })
                .map(|e| e.cycle_id.clone());
            if let Some(event) = self
                .events
                .get_mut(&key)
                .filter(|e| e.status == QuotaEventStatus::Historical)
            {
                event.status = QuotaEventStatus::Committed;
                event.cycle_id = same_boundary.unwrap_or_else(opaque_id);
            }
        } else {
            let source = self
                .sources
                .values_mut()
                .find(|s| s.source_ref == operation.source_ref)
                .ok_or("quota_source_missing")?;
            source.redeemed_window_from_ms = Some(earliest);
            source.provisional_receipt_boundary = from_receipt_time
                && source
                    .cycle
                    .as_ref()
                    .is_some_and(|c| c.event_id == format!("redeem:{}", operation.request_id));
            source.next_boundary_ms = known_end;
            let cycle = source.cycle.as_mut().ok_or("quota_cycle_missing")?;
            if known_end != cycle.ends_at_ms
                && cycle.event_id != format!("redeem:{}", operation.request_id)
            {
                cycle.cycle_revision = cycle.cycle_revision.saturating_add(1);
            }
            cycle.ends_at_ms = known_end;
            // Freshness describes upstream evidence, separately from the time this event was discovered.
            source.last_observed_at_ms = if known_end.is_some() { observed } else { 0 };
            cycle.observed_at_ms = if known_end.is_some() {
                observed
            } else {
                effective
            };
        }
        Ok(())
    }

    pub fn apply_reset(
        &mut self,
        source_ref: &str,
        fence: &QuotaSourceFence,
        event_id: &str,
        effective_at_ms: i64,
        discovered_at_ms: i64,
        basis: QuotaTimeBasis,
    ) -> Result<bool, &'static str> {
        if event_id.is_empty()
            || event_id.len() > 256
            || effective_at_ms < 0
            || effective_at_ms > discovered_at_ms
        {
            return Err("quota_event_invalid");
        }
        let source = self
            .sources
            .values_mut()
            .find(|s| s.source_ref == source_ref)
            .ok_or("quota_source_missing")?;
        if &source.fence != fence {
            return Err("quota_source_fence_changed");
        }
        let key = format!("{source_ref}:{event_id}");
        // observe records the raw boundary before applying a reset. Only an
        // observation in the new window can seed its end for later debouncing.
        let observed_end = source.next_boundary_ms.filter(|end| {
            source.last_observed_at_ms >= effective_at_ms && *end > source.last_observed_at_ms
        });
        if source.cycle.is_none() {
            let cycle_id = opaque_id();
            source.next_boundary_ms = observed_end;
            source.cycle = Some(AccountQuotaCycle {
                stream_incarnation: self.stream_incarnation.clone(),
                source_ref: source_ref.into(),
                source_epoch: source.source_epoch,
                bucket_id: source.bucket_id.clone(),
                cycle_id: cycle_id.clone(),
                cycle_sequence: 1,
                cycle_revision: 1,
                starts_at_ms: effective_at_ms,
                ends_at_ms: observed_end,
                basis,
                observed_at_ms: discovered_at_ms,
                event_id: event_id.into(),
            });
            self.events.insert(
                key,
                QuotaResetEvent {
                    event_id: event_id.into(),
                    source_ref: source_ref.into(),
                    bucket_id: source.bucket_id.clone(),
                    effective_at_ms,
                    discovered_at_ms,
                    basis,
                    status: QuotaEventStatus::Committed,
                    cycle_id,
                },
            );
            self.revision = self.revision.saturating_add(1);
            return Ok(true);
        }
        let cycle = source.cycle.as_mut().expect("initialized above");
        // A Claude credit clears usage within the same natural week.
        let keep_week_end =
            source.provider_type == "claude_oauth" && basis == QuotaTimeBasis::RedeemConfirmation;
        let earlier_boundary = self
            .events
            .values()
            .filter(|event| {
                event.source_ref == source_ref
                    && event.status == QuotaEventStatus::Committed
                    && event.cycle_id != cycle.cycle_id
                    && event.effective_at_ms < cycle.starts_at_ms
            })
            .map(|event| event.effective_at_ms)
            .max();
        if let Some(previous) = self.events.get_mut(&key) {
            if previous.effective_at_ms == effective_at_ms {
                return Ok(false);
            }
            let applied = !(previous.cycle_id != cycle.cycle_id
                || cycle.event_id != event_id
                || effective_at_ms >= cycle.ends_at_ms.unwrap_or(i64::MAX)
                || earlier_boundary.is_some_and(|boundary| effective_at_ms <= boundary));
            let correction = QuotaResetCorrection {
                event_key: key,
                previous_effective_at_ms: previous.effective_at_ms,
                effective_at_ms,
                discovered_at_ms,
                applied,
            };
            if self.corrections.iter().any(|prior| {
                prior.event_key == correction.event_key
                    && prior.previous_effective_at_ms == correction.previous_effective_at_ms
                    && prior.effective_at_ms == correction.effective_at_ms
                    && prior.applied == correction.applied
            }) {
                return Ok(false);
            }
            self.corrections.push(correction);
            if !applied {
                previous.status = QuotaEventStatus::NeedsReconcile;
                self.revision = self.revision.saturating_add(1);
                return Ok(false);
            }
            previous.effective_at_ms = effective_at_ms;
            previous.discovered_at_ms = discovered_at_ms;
            cycle.starts_at_ms = effective_at_ms;
            if !keep_week_end && source.last_observed_at_ms < effective_at_ms {
                cycle.ends_at_ms = None;
                source.next_boundary_ms = None;
            }
            cycle.basis = basis;
            cycle.observed_at_ms = cycle.observed_at_ms.max(discovered_at_ms);
            cycle.cycle_revision = cycle.cycle_revision.saturating_add(1);
            self.revision = self.revision.saturating_add(1);
            return Ok(true);
        }
        let historical = effective_at_ms < cycle.starts_at_ms;
        let advanced = effective_at_ms > cycle.starts_at_ms;
        if advanced {
            source.provisional_receipt_boundary = false;
            cycle.cycle_id = opaque_id();
            cycle.cycle_sequence = cycle
                .cycle_sequence
                .checked_add(1)
                .ok_or("quota_sequence_overflow")?;
            cycle.cycle_revision = 1;
            cycle.starts_at_ms = effective_at_ms;
            if keep_week_end {
                cycle.ends_at_ms = cycle.ends_at_ms.filter(|end| *end > effective_at_ms);
            } else {
                cycle.ends_at_ms = observed_end;
                source.next_boundary_ms = observed_end;
            }
            cycle.basis = basis;
            cycle.observed_at_ms = discovered_at_ms;
            cycle.event_id = event_id.to_string();
        }
        self.events.insert(
            key,
            QuotaResetEvent {
                event_id: event_id.to_string(),
                source_ref: source_ref.to_string(),
                bucket_id: source.bucket_id.clone(),
                effective_at_ms,
                discovered_at_ms,
                basis,
                status: if historical {
                    QuotaEventStatus::Historical
                } else {
                    QuotaEventStatus::Committed
                },
                cycle_id: if historical {
                    String::new()
                } else {
                    cycle.cycle_id.clone()
                },
            },
        );
        self.revision = self.revision.saturating_add(1);
        Ok(advanced)
    }

    pub fn advance_due(&mut self, now_ms: i64) -> Result<bool, &'static str> {
        let due: Vec<_> = self
            .sources
            .values()
            .filter_map(|source| {
                let end = source
                    .cycle
                    .as_ref()?
                    .ends_at_ms
                    .filter(|end| *end <= now_ms)?;
                Some((source.source_ref.clone(), source.fence.clone(), end))
            })
            .collect();
        let mut changed = false;
        for (source, fence, end) in due {
            changed |= self.apply_reset(
                &source,
                &fence,
                &format!("natural:{end}"),
                end,
                now_ms,
                QuotaTimeBasis::KnownNaturalBoundary,
            )?;
        }
        Ok(changed)
    }

    pub fn advance_source_due(
        &mut self,
        source_ref: &str,
        now_ms: i64,
    ) -> Result<bool, &'static str> {
        let source = self.source(source_ref).ok_or("quota_source_missing")?;
        let Some(end) = source
            .cycle
            .as_ref()
            .and_then(|cycle| cycle.ends_at_ms)
            .or(source.next_boundary_ms)
            .filter(|end| *end <= now_ms)
        else {
            return Ok(false);
        };
        let fence = source.fence.clone();
        if source.cycle.is_none() {
            let source = self
                .sources
                .values_mut()
                .find(|source| source.source_ref == source_ref)
                .expect("resolved above");
            let event_id = format!("natural:{end}");
            let cycle_id = opaque_id();
            source.cycle = Some(AccountQuotaCycle {
                stream_incarnation: self.stream_incarnation.clone(),
                source_ref: source_ref.into(),
                source_epoch: source.source_epoch,
                bucket_id: source.bucket_id.clone(),
                cycle_id: cycle_id.clone(),
                cycle_sequence: 1,
                cycle_revision: 1,
                starts_at_ms: end,
                ends_at_ms: None,
                basis: QuotaTimeBasis::KnownNaturalBoundary,
                observed_at_ms: now_ms,
                event_id: event_id.clone(),
            });
            self.events.insert(
                format!("{source_ref}:{event_id}"),
                QuotaResetEvent {
                    event_id,
                    source_ref: source_ref.into(),
                    bucket_id: source.bucket_id.clone(),
                    effective_at_ms: end,
                    discovered_at_ms: now_ms,
                    basis: QuotaTimeBasis::KnownNaturalBoundary,
                    status: QuotaEventStatus::Committed,
                    cycle_id,
                },
            );
            source.next_boundary_ms = None;
            self.revision = self.revision.saturating_add(1);
            return Ok(true);
        }
        let changed = self.apply_reset(
            source_ref,
            &fence,
            &format!("natural:{end}"),
            end,
            now_ms,
            QuotaTimeBasis::KnownNaturalBoundary,
        )?;
        if changed {
            self.sources
                .values_mut()
                .find(|source| source.source_ref == source_ref)
                .expect("resolved above")
                .next_boundary_ms = None;
        }
        Ok(changed)
    }

    pub fn begin_redeem(
        &mut self,
        operation: ResetCreditOperation,
    ) -> Result<&ResetCreditOperation, &'static str> {
        let source = self
            .source(&operation.source_ref)
            .ok_or("quota_source_missing")?;
        if source.fence != operation.fence {
            return Err("quota_source_fence_changed");
        }
        if let Some(previous) = self.operations.get(&operation.operation_id) {
            if previous.source_ref != operation.source_ref
                || previous.request_id != operation.request_id
            {
                return Err("reset_operation_conflict");
            }
        }
        if !self.operations.contains_key(&operation.operation_id) {
            self.revision = self.revision.saturating_add(1);
        }
        Ok(self
            .operations
            .entry(operation.operation_id.clone())
            .or_insert(operation))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn initialized() -> (QuotaCycleLedger, String, QuotaSourceFence) {
        let mut ledger = QuotaCycleLedger::default();
        let fence = QuotaSourceFence {
            account_incarnation: 1,
            identity_generation: 1,
            ..Default::default()
        };
        let source = ledger
            .register_source(
                "verified-subject-workspace".into(),
                "codex_oauth".into(),
                "shared_weekly".into(),
                fence.clone(),
            )
            .unwrap();
        ledger
            .observe(
                &source,
                &fence,
                &QuotaWindowObservation {
                    bucket_id: "shared_weekly".into(),
                    starts_at_ms: Some(1_000),
                    ends_at_ms: 10_000,
                    duration_ms: None,
                    observed_at_ms: 2_000,
                    basis: QuotaTimeBasis::UpstreamWindow,
                },
            )
            .unwrap();
        (ledger, source, fence)
    }

    #[test]
    fn end_jitter_refreshes_without_moving_the_reference_end() {
        let (mut ledger, source, fence) = initialized();
        let initial = ledger.source(&source).unwrap().cycle.clone().unwrap();
        let observe = |ledger: &mut QuotaCycleLedger, now, end| {
            assert!(ledger
                .observe(
                    &source,
                    &fence,
                    &QuotaWindowObservation {
                        bucket_id: initial.bucket_id.clone(),
                        starts_at_ms: Some(initial.starts_at_ms),
                        ends_at_ms: end,
                        duration_ms: None,
                        observed_at_ms: now,
                        basis: QuotaTimeBasis::UpstreamWindow,
                    }
                )
                .unwrap());
        };
        for i in 1..=200 {
            observe(
                &mut ledger,
                2_000 + i,
                if i % 2 == 0 { 11_000 } else { 9_000 },
            );
        }
        let current = ledger.source(&source).unwrap().cycle.as_ref().unwrap();
        assert_eq!(current.ends_at_ms, initial.ends_at_ms);
        assert_eq!(current.cycle_revision, initial.cycle_revision);
        assert_eq!(current.observed_at_ms, 2_200);
        for i in 1..=6 {
            observe(&mut ledger, 2_200 + i, 10_000 + 1_000 * i);
        }
        let current = ledger.source(&source).unwrap().cycle.as_ref().unwrap();
        assert_eq!(current.ends_at_ms, Some(15_000));
        assert_eq!(current.cycle_revision, initial.cycle_revision + 1);
        assert!(ledger.advance_source_due(&source, 15_000).unwrap());
        assert_eq!(
            ledger
                .source(&source)
                .unwrap()
                .cycle
                .as_ref()
                .unwrap()
                .starts_at_ms,
            15_000
        );
    }

    #[test]
    fn window_requires_identity_and_both_bounds_within_a_minute() {
        let (ledger, source, _) = initialized();
        let initial = ledger.source(&source).unwrap().cycle.as_ref().unwrap();
        let mut other = initial.clone();
        other.cycle_revision += 1;
        other.starts_at_ms += 60_000;
        other.ends_at_ms = Some(70_000);
        assert!(initial.same_window(&other));
        other.starts_at_ms += 1;
        assert!(!initial.same_window(&other));
        other.starts_at_ms -= 1;
        other.ends_at_ms = Some(70_001);
        assert!(!initial.same_window(&other));
        other.ends_at_ms = None;
        assert!(!initial.same_window(&other));
        assert!(other.same_window(&other));
        other.ends_at_ms = initial.ends_at_ms;
        other.source_epoch += 1;
        assert!(!initial.same_window(&other));
    }

    #[test]
    fn delayed_event_is_idempotent_and_old_event_does_not_roll_back() {
        let (mut ledger, source, fence) = initialized();
        assert!(ledger
            .apply_reset(
                &source,
                &fence,
                "public:1",
                4_123,
                8_000,
                QuotaTimeBasis::PublicAnnouncement
            )
            .unwrap());
        let cycle = ledger.source(&source).unwrap().cycle.clone().unwrap();
        assert!(!ledger
            .apply_reset(
                &source,
                &fence,
                "public:1",
                4_123,
                9_000,
                QuotaTimeBasis::PublicAnnouncement
            )
            .unwrap());
        assert!(!ledger
            .apply_reset(
                &source,
                &fence,
                "old",
                3_000,
                9_000,
                QuotaTimeBasis::PublicAnnouncement
            )
            .unwrap());
        assert_eq!(
            ledger.source(&source).unwrap().cycle.as_ref().unwrap(),
            &cycle
        );
        assert!(!cycle.contains(4_122));
        assert!(cycle.contains(4_123));
    }

    #[test]
    fn redeemed_week_drops_old_deadline_corrects_receipt_time_and_survives_late_observations() {
        let (mut ledger, source, fence) = initialized();
        let op = ResetCreditOperation {
            operation_id: "credit".into(),
            request_id: "request".into(),
            source_ref: source.clone(),
            fence: fence.clone(),
            status: ResetCreditStatus::Dispatched,
            created_at_ms: 4001,
            confirmed_at_ms: None,
            result: None,
            credit_fingerprint: String::new(),
        };
        let t = 4_123;
        ledger.apply_redemption(&op, t, 6_000, true).unwrap();
        let initial = ledger.source(&source).unwrap().cycle.clone().unwrap();
        assert_eq!(
            (
                initial.starts_at_ms,
                initial.cycle_sequence,
                initial.ends_at_ms
            ),
            (t, 2, None)
        );
        let late = QuotaWindowObservation {
            bucket_id: "shared_weekly".into(),
            starts_at_ms: None,
            ends_at_ms: 10_000,
            duration_ms: Some(9_000),
            observed_at_ms: 5_000,
            basis: QuotaTimeBasis::DerivedFromWindow,
        };
        assert!(!ledger.observe(&source, &fence, &late).unwrap());
        assert!(!ledger.advance_due(11_000).unwrap());
        let current = QuotaWindowObservation {
            duration_ms: Some(CODEX_WEEK_MS),
            ends_at_ms: 4_100 + CODEX_WEEK_MS,
            observed_at_ms: 12_000,
            ..late
        };
        ledger.observe(&source, &fence, &current).unwrap();
        let after = ledger.source(&source).unwrap().cycle.clone().unwrap();
        assert!(after.same_cycle(&initial));
        // The receipt time is refined at the first corroborating observation:
        // an end-duration inference carries the same arithmetic evidence as
        // an explicit start, so the correction no longer waits for one.
        assert_eq!(after.starts_at_ms, 4_100);
        let explicit = QuotaWindowObservation {
            starts_at_ms: Some(4_100),
            observed_at_ms: 13_000,
            basis: QuotaTimeBasis::UpstreamWindow,
            ..current
        };
        ledger.observe(&source, &fence, &explicit).unwrap();
        let refined = ledger.source(&source).unwrap().cycle.clone().unwrap();
        assert_eq!(refined.starts_at_ms, 4100);
        // A corroborating explicit start must not apply the same correction twice.
        assert!(refined.same_cycle(&after) && refined.cycle_revision == after.cycle_revision);
        assert!(ledger.advance_due(4_100 + CODEX_WEEK_MS).unwrap());
        let natural = ledger.source(&source).unwrap().cycle.clone().unwrap();
        assert_eq!(natural.cycle_sequence, 3);
        let historical = ResetCreditOperation {
            request_id: "historic".into(),
            created_at_ms: 2_000,
            ..op
        };
        ledger
            .apply_redemption(&historical, 3000, 4_100 + CODEX_WEEK_MS, false)
            .unwrap();
        assert_eq!(
            ledger.source(&source).unwrap().cycle.as_ref(),
            Some(&natural)
        );
        ledger.validate().unwrap();
    }

    fn weekly(end: i64, observed: i64) -> QuotaWindowObservation {
        // Codex passive observations never carry an explicit start: the only
        // window evidence production ever sees is end plus declared duration.
        QuotaWindowObservation {
            bucket_id: "shared_weekly".into(),
            starts_at_ms: None,
            ends_at_ms: end,
            duration_ms: Some(CODEX_WEEK_MS),
            observed_at_ms: observed,
            basis: QuotaTimeBasis::DerivedFromWindow,
        }
    }

    fn redeem_operation(
        source: &str,
        fence: &QuotaSourceFence,
        created: i64,
    ) -> ResetCreditOperation {
        ResetCreditOperation {
            operation_id: format!("op-{created}"),
            request_id: format!("request-{created}"),
            source_ref: source.into(),
            fence: fence.clone(),
            status: ResetCreditStatus::Dispatched,
            created_at_ms: created,
            confirmed_at_ms: None,
            result: None,
            credit_fingerprint: String::new(),
        }
    }

    /// Replays the December 2026 production incident: a reset-credit
    /// redemption re-anchored the upstream week, an off-site reset then rolled
    /// the window days ahead of the known boundary, and the end-correction
    /// branch absorbed it without advancing the cycle. Buyer usage spanning
    /// the reset kept counting and the countdown masked the failure.
    #[test]
    fn early_offsite_reset_advances_the_cycle_on_inferred_window_start() {
        let mut ledger = QuotaCycleLedger::default();
        let fence = QuotaSourceFence {
            account_incarnation: 1,
            identity_generation: 1,
            ..Default::default()
        };
        let source = ledger
            .register_source(
                "verified-subject-workspace".into(),
                "codex_oauth".into(),
                "shared_weekly".into(),
                fence.clone(),
            )
            .unwrap();
        let w0 = 1_700_000_000_000;
        let e0 = w0 + CODEX_WEEK_MS;
        assert!(ledger
            .observe(&source, &fence, &weekly(e0, w0 + 1_000))
            .unwrap());
        let receipt = w0 + 100_000_000;
        let op = redeem_operation(&source, &fence, receipt - 1_500);
        ledger
            .apply_redemption(&op, receipt, receipt + 500, true)
            .unwrap();
        let redeemed = ledger.source(&source).unwrap().cycle.clone().unwrap();
        assert_eq!((redeemed.cycle_sequence, redeemed.ends_at_ms), (2, None));
        assert!(ledger.source(&source).unwrap().provisional_receipt_boundary);
        // The redemption re-anchors the upstream week: the first corroborating
        // observation reports a window starting moments after the receipt.
        // Receipt-processing noise inside the tolerance must not advance the
        // cycle, but it corroborates the boundary and clears the flag.
        let anchored_end = receipt + 13_000 + CODEX_WEEK_MS;
        assert!(ledger
            .observe(&source, &fence, &weekly(anchored_end, receipt + 60_000))
            .unwrap());
        let corroborated = ledger.source(&source).unwrap().clone();
        let cycle = corroborated.cycle.as_ref().unwrap();
        assert!(cycle.same_cycle(&redeemed));
        assert_eq!(cycle.starts_at_ms, receipt);
        assert_eq!(cycle.ends_at_ms, Some(anchored_end));
        assert!(!corroborated.provisional_receipt_boundary);
        // The off-site reset lands long before the anchored boundary. The new
        // observation's inferred window start proves the roll even though the
        // known end is still in the future.
        let reset = receipt + 200_000_000;
        assert!(reset < anchored_end, "the reset is early by construction");
        assert!(ledger
            .observe(
                &source,
                &fence,
                &weekly(reset + CODEX_WEEK_MS, reset + 30_000)
            )
            .unwrap());
        let advanced = ledger.source(&source).unwrap().cycle.clone().unwrap();
        assert_eq!(advanced.cycle_sequence, 3);
        assert!(!advanced.same_cycle(&corroborated.cycle.clone().unwrap()));
        assert_eq!(advanced.starts_at_ms, reset);
        assert_eq!(advanced.ends_at_ms, Some(reset + CODEX_WEEK_MS));
        assert_eq!(advanced.event_id, format!("upstream:{reset}"));
        // Usage attribution: the reset boundary is exact, so pre-reset time
        // belongs to the previous window and post-reset time to the new one.
        assert!(!advanced.contains(reset - 1));
        assert!(advanced.contains(reset));
        // A stale frame repeating the pre-reset boundary cannot regress the
        // confirmed advance or reopen the swallowed end.
        let stale = weekly(anchored_end, reset + 20_000);
        assert!(!ledger.observe(&source, &fence, &stale).unwrap());
        assert_eq!(
            ledger.source(&source).unwrap().cycle.as_ref(),
            Some(&advanced)
        );
        ledger.validate().unwrap();
    }

    #[test]
    fn natural_boundary_reset_does_not_double_advance_on_inferred_start() {
        let mut ledger = QuotaCycleLedger::default();
        let fence = QuotaSourceFence {
            account_incarnation: 1,
            identity_generation: 1,
            ..Default::default()
        };
        let source = ledger
            .register_source(
                "verified-subject-workspace".into(),
                "codex_oauth".into(),
                "shared_weekly".into(),
                fence.clone(),
            )
            .unwrap();
        let w0 = 1_700_000_000_000;
        let e0 = w0 + CODEX_WEEK_MS;
        assert!(ledger
            .observe(&source, &fence, &weekly(e0, w0 + 1_000))
            .unwrap());
        // The window rolls exactly at the known boundary: the natural path
        // advances first, and the inferred start of the same observation is
        // precisely the new cycle start, so nothing else may fire.
        assert!(ledger
            .observe(&source, &fence, &weekly(e0 + CODEX_WEEK_MS, e0 + 5_000))
            .unwrap());
        let cycle = ledger.source(&source).unwrap().cycle.clone().unwrap();
        assert_eq!(cycle.cycle_sequence, 2);
        assert_eq!(cycle.starts_at_ms, e0);
        assert_eq!(cycle.ends_at_ms, Some(e0 + CODEX_WEEK_MS));
        assert_eq!(cycle.event_id, format!("natural:{e0}"));
        ledger.validate().unwrap();
    }

    #[test]
    fn inferred_start_inside_tolerance_never_advances_but_beyond_it_always_does() {
        let mut ledger = QuotaCycleLedger::default();
        let fence = QuotaSourceFence {
            account_incarnation: 1,
            identity_generation: 1,
            ..Default::default()
        };
        let source = ledger
            .register_source(
                "verified-subject-workspace".into(),
                "codex_oauth".into(),
                "shared_weekly".into(),
                fence.clone(),
            )
            .unwrap();
        let w0 = 1_700_000_000_000;
        let e0 = w0 + CODEX_WEEK_MS;
        assert!(ledger
            .observe(&source, &fence, &weekly(e0, w0 + 1_000))
            .unwrap());
        let initial = ledger.source(&source).unwrap().cycle.clone().unwrap();
        // An end correction of a few minutes inside one window shifts the
        // inferred start within the tolerance: same cycle, new revision. The
        // observation can only arrive once the inferred window has started.
        let corrected_end = e0 + INFERRED_WINDOW_START_TOLERANCE_MS;
        assert!(ledger
            .observe(
                &source,
                &fence,
                &weekly(
                    corrected_end,
                    w0 + INFERRED_WINDOW_START_TOLERANCE_MS + 50_000
                )
            )
            .unwrap());
        let corrected = ledger.source(&source).unwrap().cycle.clone().unwrap();
        assert!(corrected.same_cycle(&initial));
        assert_eq!(corrected.ends_at_ms, Some(corrected_end));
        assert!(corrected.cycle_revision > initial.cycle_revision);
        // One millisecond beyond the tolerance the inference is a roll.
        let roll = w0 + INFERRED_WINDOW_START_TOLERANCE_MS + 1;
        assert!(ledger
            .observe(
                &source,
                &fence,
                &weekly(
                    roll + CODEX_WEEK_MS,
                    w0 + INFERRED_WINDOW_START_TOLERANCE_MS + 100_000
                )
            )
            .unwrap());
        let rolled = ledger.source(&source).unwrap().cycle.clone().unwrap();
        assert_eq!(rolled.cycle_sequence, 2);
        assert_eq!(rolled.starts_at_ms, roll);
        assert_eq!(rolled.ends_at_ms, Some(roll + CODEX_WEEK_MS));
        ledger.validate().unwrap();
    }

    /// An explicit upstream start is authoritative evidence: even a one
    /// millisecond forward move advances the cycle without any tolerance,
    /// because upstream declared the window edge directly rather than the
    /// client inferring it from end minus duration.
    #[test]
    fn explicit_window_start_advances_without_tolerance() {
        let (mut ledger, source, fence) = initialized();
        let initial = ledger.source(&source).unwrap().cycle.clone().unwrap();
        assert_eq!(initial.starts_at_ms, 1_000);
        assert!(ledger
            .observe(
                &source,
                &fence,
                &QuotaWindowObservation {
                    bucket_id: "shared_weekly".into(),
                    starts_at_ms: Some(1_001),
                    ends_at_ms: 20_000,
                    duration_ms: None,
                    observed_at_ms: 3_000,
                    basis: QuotaTimeBasis::UpstreamWindow,
                },
            )
            .unwrap());
        let advanced = ledger.source(&source).unwrap().cycle.clone().unwrap();
        assert_eq!(advanced.cycle_sequence, initial.cycle_sequence + 1);
        assert_eq!(advanced.starts_at_ms, 1_001);
        assert_eq!(advanced.ends_at_ms, Some(20_000));
        assert_eq!(advanced.event_id, "upstream:1001");
        ledger.validate().unwrap();
    }

    #[test]
    fn explicit_roll_uses_the_new_end_even_one_millisecond_apart() {
        let (mut ledger, source, fence) = initialized();
        let observation = QuotaWindowObservation {
            bucket_id: "shared_weekly".into(),
            starts_at_ms: Some(1_001),
            ends_at_ms: 10_001,
            duration_ms: None,
            observed_at_ms: 3_000,
            basis: QuotaTimeBasis::UpstreamWindow,
        };
        assert!(ledger.observe(&source, &fence, &observation).unwrap());
        let rolled = ledger.source(&source).unwrap().cycle.as_ref().unwrap();
        assert_eq!(rolled.cycle_sequence, 2);
        assert_eq!(rolled.starts_at_ms, 1_001);
        assert_eq!(rolled.ends_at_ms, Some(10_001));
        assert_eq!(rolled.cycle_revision, 1);
    }

    #[test]
    fn boundary_correction_keeps_cycle_and_increments_revision() {
        let (mut ledger, source, fence) = initialized();
        ledger
            .apply_reset(
                &source,
                &fence,
                "reset:1",
                4_000,
                8_000,
                QuotaTimeBasis::RedeemConfirmation,
            )
            .unwrap();
        let before = ledger.source(&source).unwrap().cycle.clone().unwrap();
        ledger
            .apply_reset(
                &source,
                &fence,
                "reset:1",
                4_123,
                9_000,
                QuotaTimeBasis::RedeemConfirmation,
            )
            .unwrap();
        let after = ledger.source(&source).unwrap().cycle.as_ref().unwrap();
        assert!(before.same_cycle(after));
        assert_eq!(before.cycle_sequence, after.cycle_sequence);
        assert_eq!(after.cycle_revision, before.cycle_revision + 1);
        assert_eq!(after.observed_at_ms, 9_000);
        ledger.validate().unwrap();
    }

    #[test]
    fn unknown_end_is_open_and_does_not_repeat_resets_offline() {
        let (mut ledger, source, _) = initialized();
        assert!(ledger.advance_due(12_000).unwrap());
        let cycle = ledger.source(&source).unwrap().cycle.clone().unwrap();
        assert_eq!(cycle.starts_at_ms, 10_000);
        assert_eq!(cycle.ends_at_ms, None);
        assert!(!ledger.advance_due(1_000_000).unwrap());
        assert!(cycle.contains(100_000));
    }

    #[test]
    fn identity_fence_rejects_deleted_and_recreated_account_results() {
        let (mut ledger, source, fence) = initialized();
        let mut new_fence = fence.clone();
        new_fence.account_incarnation = 2;
        assert_eq!(
            ledger.apply_reset(
                &source,
                &new_fence,
                "reset",
                5_000,
                6_000,
                QuotaTimeBasis::PublicAnnouncement
            ),
            Err("quota_source_fence_changed")
        );
        let mut restored: QuotaCycleLedger =
            serde_json::from_slice(&serde_json::to_vec(&ledger).unwrap()).unwrap();
        restored.advance_due(10_000).unwrap();
        assert_eq!(
            restored
                .source(&source)
                .unwrap()
                .cycle
                .as_ref()
                .unwrap()
                .cycle_sequence,
            2
        );
    }

    #[test]
    fn quota_freshness_changes_dynamic_revision_not_cycle_identity() {
        let (mut ledger, source, fence) = initialized();
        let before = ledger.source(&source).unwrap().cycle.clone().unwrap();
        let revision = ledger.revision;
        let observation = QuotaWindowObservation {
            bucket_id: "shared_weekly".into(),
            starts_at_ms: None,
            ends_at_ms: 10_000,
            duration_ms: Some(9_000),
            observed_at_ms: 3_000,
            basis: QuotaTimeBasis::DerivedFromWindow,
        };
        assert!(ledger.observe(&source, &fence, &observation).unwrap());
        assert!(ledger.revision > revision);
        let after = ledger.source(&source).unwrap().cycle.as_ref().unwrap();
        assert!(before.same_cycle(after));
        assert_eq!(before.cycle_revision, after.cycle_revision);
        assert_eq!(after.observed_at_ms, 3_000);
        assert!(!ledger.observe(&source, &fence, &observation).unwrap());
    }

    #[test]
    fn quota_repeated_quarantined_correction_does_not_grow_history() {
        let (mut ledger, source, fence) = initialized();
        ledger
            .apply_reset(
                &source,
                &fence,
                "first",
                4_000,
                5_000,
                QuotaTimeBasis::PublicAnnouncement,
            )
            .unwrap();
        ledger
            .apply_reset(
                &source,
                &fence,
                "second",
                6_000,
                7_000,
                QuotaTimeBasis::PublicAnnouncement,
            )
            .unwrap();
        ledger
            .apply_reset(
                &source,
                &fence,
                "first",
                6_500,
                8_000,
                QuotaTimeBasis::PublicAnnouncement,
            )
            .unwrap();
        let revision = ledger.revision;
        ledger
            .apply_reset(
                &source,
                &fence,
                "first",
                6_500,
                9_000,
                QuotaTimeBasis::PublicAnnouncement,
            )
            .unwrap();
        assert_eq!(ledger.corrections.len(), 1);
        assert_eq!(ledger.revision, revision);
        assert_eq!(
            ledger
                .source(&source)
                .unwrap()
                .cycle
                .as_ref()
                .unwrap()
                .starts_at_ms,
            6_000
        );
    }

    #[test]
    fn quota_ledger_load_rejects_missing_events_corrupt_corrections_and_cursors() {
        let (mut ledger, source, fence) = initialized();
        ledger
            .apply_reset(
                &source,
                &fence,
                "public:1",
                4_000,
                5_000,
                QuotaTimeBasis::PublicAnnouncement,
            )
            .unwrap();
        ledger
            .apply_reset(
                &source,
                &fence,
                "public:1",
                4_123,
                6_000,
                QuotaTimeBasis::PublicAnnouncement,
            )
            .unwrap();
        ledger
            .apply_reset(
                &source,
                &fence,
                "old",
                3_000,
                7_000,
                QuotaTimeBasis::PublicAnnouncement,
            )
            .unwrap();
        ledger.public_cursor.from_at_ms = Some(1_000);
        ledger.public_cursor.next_cursor = Some("page_2".into());
        let restored: QuotaCycleLedger =
            serde_json::from_slice(&serde_json::to_vec(&ledger).unwrap()).unwrap();
        restored.validate().unwrap();

        let mut broken = restored.clone();
        broken.events.remove(&format!("{source}:public:1"));
        assert_eq!(broken.validate(), Err("quota_cycle_event_missing"));
        let mut broken = restored.clone();
        broken
            .events
            .get_mut(&format!("{source}:public:1"))
            .unwrap()
            .effective_at_ms = 4_124;
        assert_eq!(broken.validate(), Err("quota_cycle_event_mismatch"));
        let mut broken = restored.clone();
        broken.corrections[0].effective_at_ms = 4_122;
        assert_eq!(broken.validate(), Err("quota_correction_chain_invalid"));
        let mut broken = restored.clone();
        broken.public_cursor.from_at_ms = None;
        assert_eq!(broken.validate(), Err("quota_public_cursor_invalid"));
        let mut broken = restored;
        broken.public_events.insert("bad/id".into(), 1_000);
        assert_eq!(broken.validate(), Err("quota_public_event_invalid"));
    }

    #[test]
    fn quota_ledger_load_checks_receipts_but_allows_old_identity_fences() {
        let (mut ledger, source, fence) = initialized();
        ledger
            .begin_redeem(ResetCreditOperation {
                operation_id: "operation".into(),
                request_id: "request".into(),
                source_ref: source.clone(),
                fence: fence.clone(),
                status: ResetCreditStatus::Dispatched,
                created_at_ms: 3_000,
                confirmed_at_ms: None,
                result: None,
                credit_fingerprint: "credit".into(),
            })
            .unwrap();
        ledger.validate().unwrap();
        ledger
            .apply_reset(
                &source,
                &fence,
                "redeem:request",
                4_000,
                4_000,
                QuotaTimeBasis::RedeemConfirmation,
            )
            .unwrap();
        let operation = ledger.operations.get_mut("operation").unwrap();
        operation.status = ResetCreditStatus::Confirmed;
        operation.confirmed_at_ms = Some(4_000);
        operation.result = Some("{}".into());
        ledger.validate().unwrap();
        // An identity refresh must not invalidate historical durable receipts.
        ledger
            .sources
            .values_mut()
            .next()
            .unwrap()
            .fence
            .account_incarnation += 1;
        ledger.validate().unwrap();
        let mut broken = ledger.clone();
        broken.operations.get_mut("operation").unwrap().result = None;
        assert_eq!(broken.validate(), Err("quota_reset_operation_invalid"));
        let mut broken = ledger;
        let mut duplicate = broken.operations["operation"].clone();
        duplicate.operation_id = "duplicate".into();
        broken.operations.insert("duplicate".into(), duplicate);
        assert_eq!(broken.validate(), Err("quota_reset_operation_invalid"));
    }
}
