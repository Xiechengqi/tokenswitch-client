//! Suppress redundant background projections only. Always compare the final
//! negotiated wire descriptor. The durable outbox still owns retries and ACKs.
use super::*;
use crate::domain::usage::value_pricing::{unsigned_decimal, PICOS_PER_MICRO};
use std::sync::atomic::{AtomicU64, Ordering};

const SCAN: Duration = Duration::from_secs(2);
const COUNTERS: Duration = Duration::from_secs(15);
const RUNTIME: Duration = Duration::from_secs(60);
const KEEPALIVE: Duration = Duration::from_secs(180);

#[derive(Clone, Debug)]
struct Signature {
    important: [u8; 32],
    counts: [u8; 32],
    expiries: Vec<Option<i64>>,
}

impl Signature {
    fn changed(&self, other: &Self) -> bool {
        self.important != other.important
            || self.expiries.len() != other.expiries.len()
            || self
                .expiries
                .iter()
                .zip(&other.expiries)
                .any(|(a, b)| match (a, b) {
                    (Some(a), Some(b)) if *a > 0 && *b > 0 => a.abs_diff(*b) > 120_000,
                    _ => a != b,
                })
    }
}

#[derive(Default)]
struct Split {
    counts: Vec<Value>,
    availability: Vec<bool>,
    expiries: Vec<Option<i64>>,
}

// Removing a field must not reorder any of its neighbours. serde_json uses
// preserve_order here. A missing optional counter still has a slot of its own.
fn take(v: &mut Value, key: &str) -> Option<Value> {
    v.as_object_mut()?.shift_remove(key)
}

impl Split {
    fn count(&mut self, v: &mut Value, keys: &[&str]) {
        self.counts
            .extend(keys.iter().map(|k| take(v, k).unwrap_or_default()));
    }

    fn provider(&mut self, p: &mut Value, now_ms: i64) -> Option<()> {
        let expiry = match take(p, "subscriptionRemainingMs") {
            Some(v) => {
                let ms = v.as_i64()?;
                Some(if ms <= 0 { 0 } else { now_ms.checked_add(ms)? })
            }
            None => None,
        };
        self.expiries.push(expiry);
        self.availability
            .push(p["quotaPercent"].as_f64().is_some_and(|v| v >= 100.0));
        self.count(p, &["quotaPercent"]);
        if let Some(h) = p.get_mut("health") {
            self.count(
                h,
                &[
                    "requests",
                    "successes",
                    "failures",
                    "successRate",
                    "avgLatencyMs",
                    "lastRequestAtMs",
                ],
            );
        }
        if let Some(q) = p.get_mut("quota") {
            take(q, "queriedAt");
            self.count(q, &["activityCost"]);
            if let Some(u) = q.get_mut("providerUsage") {
                take(u, "collectedAt");
                self.count(
                    u,
                    &[
                        "usageToday",
                        "usage7Days",
                        "usageThisMonth",
                        "usageTotal",
                        "requestCount",
                    ],
                );
            }
            if let Some(tiers) = q.get_mut("tiers").and_then(Value::as_array_mut) {
                for tier in tiers {
                    self.availability
                        .push(tier["utilization"].as_f64().is_some_and(|u| u >= 100.0));
                    self.availability.push(
                        tier["used"]
                            .as_f64()
                            .zip(tier["limit"].as_f64())
                            .is_some_and(|(used, limit)| limit > 0.0 && used >= limit),
                    );
                    self.count(tier, &["utilization", "used"]);
                }
            }
        }
        Some(())
    }

    fn grant(&mut self, g: &mut Value) {
        take(g, "updatedAtMs");
        if let Some(cycle) = g.get_mut("accountQuotaCycle") {
            take(cycle, "observedAtMs");
        }
        if let Some(limit) = g["policy"]["tokenLimit"].as_u64() {
            let period = match g["policy"]["tokenPeriod"].as_str() {
                Some("sevenDays" | "thirtyDays" | "billingMonth") => "anchored",
                other => other.unwrap_or("lifetime"),
            };
            // Supply checks usageQuota first. Legacy readers and rentals can
            // also consult the current policy bucket directly.
            for used in [
                &g["usageQuota"]["effectiveTokensUsed"],
                &g["usage"][period]["tokensUsed"],
            ] {
                self.availability
                    .push(used.as_u64().is_some_and(|n| n >= limit));
            }
        }
        if let Some(usage) = g.get_mut("usage") {
            for period in ["lifetime", "day", "week", "calendarMonth", "anchored"] {
                if let Some(bucket) = usage.get_mut(period) {
                    self.count(bucket, &["tokensUsed", "requestsCount"]);
                }
            }
        }
        if let Some(q) = g.get_mut("usageQuota") {
            self.count(
                q,
                &[
                    "effectiveTokensUsed",
                    "observedTokensUsed",
                    "observedRequestsCount",
                    "usageWatermark",
                ],
            );
        }
    }

    fn entitlements(&mut self, states: &mut serde_json::Map<String, Value>) -> Option<()> {
        let mut totals = BTreeMap::<&str, (u64, i128)>::new();
        let used = |e: &Value| {
            Some((
                e["trialTokensUsed"].as_u64()?,
                unsigned_decimal(e["trialValueUsedPicos"].as_str().unwrap_or("0")).ok()?,
            ))
        };
        for e in states.values() {
            let (tokens, picos) = used(e)?;
            let sum = totals.entry(e["trialScopeId"].as_str()?).or_default();
            sum.0 = sum.0.checked_add(tokens)?;
            sum.1 = sum.1.checked_add(picos)?;
        }
        for e in states.values() {
            let (tokens, picos) = used(e)?;
            let (all_tokens, all_picos) = totals[e["trialScopeId"].as_str()?];
            self.availability
                .push(e["trialTokenLimit"].as_u64().is_some_and(|n| tokens >= n));
            self.availability.push(
                e["trialTokenAllowance"]
                    .as_u64()
                    .is_some_and(|n| all_tokens >= n),
            );
            for (key, spent) in [
                ("trialValueLimitUsdMicros", picos),
                ("trialValueAllowanceUsdMicros", all_picos),
            ] {
                if let Some(limit) = e[key].as_str() {
                    self.availability
                        .push(spent >= unsigned_decimal(limit).ok()?.checked_mul(PICOS_PER_MICRO)?);
                }
            }
        }
        for e in states.values_mut() {
            self.count(
                e,
                &["trialTokensUsed", "trialValueUsedPicos", "usageRevision"],
            );
            if let Some(packs) = e.get_mut("addons").and_then(Value::as_array_mut) {
                for p in packs {
                    self.availability.push(
                        unsigned_decimal(p["used"].as_str()?).ok()?
                            >= unsigned_decimal(p["amount"].as_str()?).ok()?,
                    );
                    self.count(p, &["used"]);
                }
            }
        }
        Some(())
    }
}

// Exact paths only. In particular, never recursively strip a name from
// modelProbe.body, user policies, arbitrary provider data or future fields.
fn summarize(mut wire: Value, now_ms: i64) -> Option<Signature> {
    let mut split = Split::default();
    let limit = wire["tokenLimit"].as_i64()?;
    split
        .availability
        .push(limit >= 0 && wire["tokensUsed"].as_i64()?.max(0) >= limit);
    split.count(&mut wire, &["tokensUsed", "requestsCount"]);
    if let Some(grants) = wire.get_mut("userGrants") {
        for g in grants.as_object_mut()?.values_mut() {
            split.grant(g);
        }
    }
    if let Some(states) = wire.get_mut("marketEntitlements") {
        split.entitlements(states.as_object_mut()?)?;
    }
    if let Some(p) = wire.get_mut("upstreamProvider") {
        split.provider(p, now_ms)?;
    }
    for app in ["claude", "codex", "gemini"] {
        if let Some(p) = wire.get_mut("appRuntimes")?.get_mut(app) {
            split.provider(p, now_ms)?;
        }
        if let Some(providers) = wire.get_mut("appProviders")?.get_mut(app) {
            for p in providers.as_array_mut()? {
                split.provider(p, now_ms)?;
            }
        }
        if let Some(a) = wire.get_mut("appAvailability")?.get_mut(app) {
            split.count(a, &["successRate", "avgLatencyMs"]);
        }
        if let Some(models) = wire.get_mut("modelHealth")?.get_mut(app) {
            for m in models.as_array_mut()? {
                take(m, "checkedAt");
                // The market distinguishes a degraded model from three
                // consecutive failures even with an unchanged last status.
                if let Some(recent) = m.get("recentResults").and_then(Value::as_array) {
                    let failures = recent.iter().filter(|v| *v == "failed").count();
                    split.availability.extend([
                        failures != 0,
                        recent.iter().any(|v| v == "degraded"),
                        failures >= 3 && failures == recent.len(),
                    ]);
                }
                split.count(m, &["latencyMs", "recentResults"]);
            }
        }
    }
    Some(Signature {
        important: Sha256::digest(serde_json::to_vec(&(wire, split.availability)).ok()?).into(),
        counts: Sha256::digest(serde_json::to_vec(&split.counts).ok()?).into(),
        expiries: split.expiries,
    })
}

fn signature(d: &ShareDescriptor, now_ms: i64) -> Option<Signature> {
    summarize(serde_json::to_value(d).ok()?, now_ms)
}

// A reconnect may replace the Router lease within the same local actor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Target {
    router: String,
    installation: String,
    generation: u64,
    lease_generation: u64,
    connection: Option<String>,
    share_tunnel: Option<(u64, u64, Option<String>)>,
    epoch: u64,
}

impl Target {
    async fn current(state: &ServerState, config: &ServerConfig) -> Self {
        let epoch = state.share_sync_gate.epoch.load(Ordering::Acquire);
        let status = state
            .tunnels
            .status(&tunnel::client_tunnel_key())
            .await
            .unwrap_or_default();
        Self {
            router: config.router_api_base().unwrap_or_default().into(),
            installation: config
                .registered_router_identity()
                .map(|i| i.installation_id.clone())
                .unwrap_or_default(),
            generation: status.generation,
            lease_generation: status.router_active_generation,
            connection: status.connection_id,
            share_tunnel: None,
            epoch,
        }
    }

    async fn for_share(&self, state: &ServerState, id: &str) -> Self {
        let status = state.tunnels.status(&tunnel::share_tunnel_key(id)).await;
        Self {
            share_tunnel: status
                .map(|s| (s.generation, s.router_active_generation, s.connection_id)),
            ..self.clone()
        }
    }
}

#[derive(Debug)]
struct Ack {
    target: Target,
    sent: Instant,
    refreshed: Option<Instant>,
    signature: Signature,
    due: Option<Instant>,
}

#[derive(Debug, Default)]
struct History {
    shares: BTreeMap<String, Ack>,
    next_scan: Option<(Target, Instant)>,
    wake: Option<Instant>,
}

impl History {
    fn wake_at(&mut self, at: Instant) {
        self.wake = Some(self.wake.map_or(at, |old| old.min(at)));
    }
}

#[derive(Debug, Default)]
pub(super) struct Gate {
    history: Mutex<History>,
    epoch: AtomicU64,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Skip,
    Send,
    Refresh,
}

impl Gate {
    pub(super) fn invalidate(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut h) = self.history.try_lock() {
            *h = History::default();
        }
    }

    pub(super) fn delay(&self, now: Instant) -> Duration {
        let tick = Duration::from_secs(30);
        let Ok(h) = self.history.try_lock() else {
            return SCAN;
        };
        h.wake
            .map_or(tick, |at| at.saturating_duration_since(now).min(tick))
    }

    // A registration, prune or offline pass can return before the ordinary
    // scan. Consume the expired timer even then, so it cannot spin the loop.
    pub(super) fn consume_timer(&self) {
        if let Ok(mut h) = self.history.try_lock() {
            if h.wake.is_some_and(|at| at <= Instant::now()) {
                h.wake = None;
            }
        }
    }

    fn begin(&self, target: &Target, now: Instant) -> bool {
        let Ok(mut h) = self.history.try_lock() else {
            return true;
        };
        if let Some((last, at)) = &h.next_scan {
            if last == target && now < *at {
                let at = *at;
                h.wake_at(at);
                return false;
            }
        }
        h.next_scan = Some((target.clone(), now + SCAN));
        h.wake = None;
        true
    }

    fn decide(&self, id: &str, target: &Target, sig: &Signature, now: Instant) -> Action {
        let Ok(mut h) = self.history.try_lock() else {
            return Action::Refresh;
        };
        let Some(last) = h.shares.get_mut(id) else {
            return Action::Refresh;
        };
        if last.target != *target || last.signature.changed(sig) || now >= last.sent + KEEPALIVE {
            return Action::Refresh;
        }
        let due = last.sent
            + if last.signature.counts == sig.counts {
                KEEPALIVE
            } else {
                COUNTERS
            };
        if now >= due {
            return if last.refreshed.is_none_or(|at| now >= at + RUNTIME) {
                Action::Refresh
            } else {
                Action::Send
            };
        }
        last.due = Some(due);
        h.wake_at(due);
        Action::Skip
    }

    fn action(&self, target: &Target, op: &ShareSyncOperation, pending: bool) -> Action {
        if pending || op.claude_limit_recovery.is_some() {
            return Action::Refresh;
        }
        let Some(d) = &op.share else {
            return Action::Refresh;
        };
        let Some(sig) = signature(d, now_ms_i64()) else {
            return Action::Refresh;
        };
        self.decide(&d.share_id, target, &sig, Instant::now())
    }

    fn ack(&self, id: &str, target: &Target, sig: Option<Signature>, now: Instant) {
        let Ok(mut h) = self.history.try_lock() else {
            self.invalidate();
            return;
        };
        let previous = h.shares.remove(id);
        if let Some(signature) = sig {
            let refreshed = previous
                .filter(|a| a.target == *target)
                .and_then(|a| a.refreshed);
            h.shares.insert(
                id.into(),
                Ack {
                    signature,
                    sent: now,
                    target: target.clone(),
                    refreshed,
                    due: Some(now + KEEPALIVE),
                },
            );
            h.wake_at(now + KEEPALIVE);
        }
    }

    pub(super) fn refreshed(&self, id: &str, now: Instant) {
        if let Ok(mut h) = self.history.try_lock() {
            if let Some(entry) = h.shares.get_mut(id) {
                entry.refreshed = Some(now);
            }
        }
    }
}

impl ServerStateInner {
    pub(crate) fn reset_share_sync_gate(&self) {
        self.share_sync_gate.invalidate();
        self.router_share_sync_wakeup.notify_one();
    }
}

// Capture identity and wall time before I/O. Use only the operations the
// Router acknowledged, never a newer projection read back from the store.
pub(super) struct Attempt {
    revision: u64,
    sent: Vec<(String, Target, Option<Signature>)>,
}

impl Attempt {
    pub(super) async fn start(
        state: &ServerState,
        config: &ServerConfig,
        ops: &[ShareSyncOperation],
    ) -> Self {
        let revision = state.shares_persistence.revision.load(Ordering::Acquire);
        let target = Target::current(state, config).await;
        let now = now_ms_i64();
        let mut sent = Vec::with_capacity(ops.len());
        for d in ops.iter().filter_map(|op| op.share.as_ref()) {
            let target = target.for_share(state, &d.share_id).await;
            sent.push((d.share_id.clone(), target, signature(d, now)));
        }
        Self { revision, sent }
    }

    pub(super) fn accepted(self, state: &ServerState) {
        let now = Instant::now();
        let gate = &state.share_sync_gate;
        for (id, target, sig) in self.sent {
            if target.epoch == gate.epoch.load(Ordering::Acquire) {
                gate.ack(&id, &target, sig, now);
            }
        }
        if state.shares_persistence.revision.load(Ordering::Acquire) != self.revision {
            state.router_share_sync_wakeup.notify_one();
        }
    }
}

// The ordinary scan is coalesced, but an already scheduled deadline and
// durable pending/error work must not wait behind that coalescing window.
async fn candidates(state: &ServerState, target: &Target) -> BTreeSet<String> {
    let gate = &state.share_sync_gate;
    let now = Instant::now();
    let scan = gate.begin(target, now);
    let account_reset_supported = state.router_supports_account_reset().await;
    let shares = state.shares.read().await;
    let mut history = gate.history.try_lock().ok();
    let ids: BTreeSet<_> = shares
        .shares
        .iter()
        .filter(|share| !shares.has_pending_router_delete_for_share(&share.id))
        .filter(|share| {
            if shares.descriptor_projection_pending(share) || share.router_last_sync_error.is_some()
            {
                return true;
            }
            let eligible = share.uses_account_reset()
                || (account_reset_supported
                    && share
                        .user_grants
                        .values()
                        .any(|grant| grant.account_reset_capability.is_some()));
            eligible
                && (scan
                    || history.as_ref().is_none_or(|h| {
                        h.shares
                            .get(&share.id)
                            .and_then(|a| a.due)
                            .is_some_and(|at| at <= now)
                    }))
        })
        .map(|share| share.id.clone())
        .collect();
    if let Some(h) = &mut history {
        if scan {
            h.shares.retain(|id, _| ids.contains(id));
        }
        for id in &ids {
            if let Some(entry) = h.shares.get_mut(id) {
                entry.due = None;
            }
        }
        // A due-only pass must retain the next peer's deadline.
        if let Some(next) = h
            .shares
            .values()
            .filter_map(|a| a.due)
            .filter(|at| *at > now)
            .min()
        {
            h.wake_at(next);
        }
    }
    ids
}

// A malformed local descriptor must not prevent building its peers either.
async fn build(state: &ServerState, ids: &BTreeSet<String>) -> Vec<ShareSyncOperation> {
    match build_router_share_upsert_ops_with_policy(state, ids, true).await {
        Ok(ops) => return ops,
        Err(error) => tracing::warn!(%error, "periodic Share projection failed"),
    }
    let mut ops = Vec::new();
    if ids.len() > 1 {
        for id in ids {
            let one = BTreeSet::from([id.clone()]);
            match build_router_share_upsert_ops_with_policy(state, &one, true).await {
                Ok(batch) => ops.extend(batch),
                Err(error) => {
                    tracing::warn!(%error, share_id = %id, "periodic Share projection failed")
                }
            }
        }
    }
    ops
}

pub(super) async fn sync(state: &ServerState, config: &ServerConfig) {
    let target = Target::current(state, config).await;
    let ids = candidates(state, &target).await;
    if ids.is_empty() {
        return;
    }
    let (refresh, retry) = {
        let _sync = state.lock_router_share_sync().await;
        let config = state.config_snapshot().await;
        if !config.has_registered_router_identity()
            || Target::current(state, &config).await != target
        {
            state.router_share_sync_wakeup.notify_one();
            return;
        }
        let built = build(state, &ids).await;
        if state.share_sync_gate.epoch.load(Ordering::Acquire) != target.epoch {
            state.router_share_sync_wakeup.notify_one();
            return;
        }
        let pending = {
            let store = state.shares.read().await;
            store
                .shares
                .iter()
                .filter(|s| {
                    store.descriptor_projection_pending(s) || s.router_last_sync_error.is_some()
                })
                .map(|s| s.id.clone())
                .collect::<BTreeSet<_>>()
        };
        let mut refresh = BTreeSet::new();
        let mut ops = Vec::with_capacity(built.len());
        for op in built {
            let Some(d) = &op.share else { continue };
            let target = target.for_share(state, &d.share_id).await;
            match state
                .share_sync_gate
                .action(&target, &op, pending.contains(&d.share_id))
            {
                Action::Skip => continue,
                Action::Send => (),
                Action::Refresh => {
                    refresh.insert(d.share_id.clone());
                }
            }
            ops.push(op);
        }
        if ops.is_empty() {
            return;
        }
        let http = state.http_client().await;
        let mut retry = Vec::new();
        for batch in ops.chunks(ROUTER_SHARE_SYNC_BATCH_SIZE) {
            match push_router_share_operations(state, &http, &config, batch.to_vec()).await {
                Ok(outcome) => {
                    mark_router_share_upserts_synced_with_outcome(state, &config, batch, outcome)
                        .await;
                }
                Err(error) => {
                    for share in batch.iter().filter_map(|op| op.share.as_ref()) {
                        refresh.remove(&share.share_id);
                        if batch.len() > 1 {
                            retry.push(share.share_id.clone());
                        }
                    }
                    if batch.len() == 1 {
                        mark_router_share_upserts_failed(state, &config, batch, error.to_string())
                            .await;
                        tracing::warn!(%error, "periodic Router Share sync failed");
                    }
                }
            }
        }
        (refresh, retry)
    };
    // Each retry rebuilds the current descriptor under its own lock, so a
    // waiting save can proceed between retries. It also owns its refresh.
    for share_id in retry {
        if let Err(error) = sync_share_to_router_with_runtime_refresh(state, &share_id).await {
            tracing::warn!(%share_id, %error, "periodic router share sync retry failed");
        }
    }
    // Readiness may itself need to sync. Never hold router_share_sync here.
    futures_util::stream::iter(refresh)
        .for_each_concurrent(4, |id| async move {
            if let Err(error) = refresh_after_sync(state, &id).await {
                tracing::warn!(share_id = %id, %error, "periodic Router Share refresh failed");
            }
        })
        .await;
}

#[cfg(test)]
mod tests {
    use super::super::tests::{
        configure_registered_test_router, router_sync_share_input, test_state,
    };
    use super::*;
    use crate::domain::sharing::quota_cycle_source::provider_capability;
    use crate::domain::sharing::router_contract::{
        ShareAppProvider, ShareProviderHealth, ShareTokenPeriod, ShareUpstreamQuota,
        ShareUpstreamQuotaTier, ShareUserGrant, ShareUserQuotaView,
    };
    use axum::{http::StatusCode, routing::post, Json, Router};
    use serde_json::json;

    async fn periodic_test_router(
        app: Router,
        installation: &str,
    ) -> (ServerState, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let state = test_state();
        configure_registered_test_router(&state, &url, installation).await;
        (state, server)
    }

    async fn set_router_account_reset(state: &ServerState, supported: bool) {
        state
            .record_router_quota_capability(
                &state.config_snapshot().await,
                client::RouterShareCapabilities {
                    share_contract_version: if supported { 8 } else { 7 },
                    capabilities: if supported {
                        vec!["accountResetV1".into()]
                    } else {
                        vec![]
                    },
                },
            )
            .await;
        // The one-time capability backfill is separate from periodic scans.
        state
            .router_provider_identity_sync_pending
            .store(false, Ordering::Release);
        assert_eq!(state.router_supports_account_reset().await, supported);
    }

    fn insert_paused_share<'a>(store: &'a mut ShareStore, id: &str) -> &'a mut Share {
        let mut input = router_sync_share_input(id, &format!("provider-{id}"));
        input.enabled = Some(false);
        input.status = Some("paused".into());
        store.upsert(input).unwrap();
        store.shares.iter_mut().find(|s| s.id == id).unwrap()
    }

    fn acknowledge_projection(store: &mut ShareStore, id: &str) {
        let (generation, fingerprint) = store
            .prepare_descriptor_projection(id, "fp".into())
            .unwrap();
        let revision = store.get(id).unwrap().config_revision;
        assert!(store.mark_router_descriptor_sync(
            id,
            generation,
            &fingerprint,
            revision,
            None,
            Ok(1)
        ));
    }

    fn descriptor() -> Value {
        let mut d = ShareDescriptor {
            share_id: "busy".into(),
            token_limit: 100,
            share_status: "active".into(),
            ..Default::default()
        };
        d.bindings.insert(AppKind::Codex, "p1".into());
        d.user_grants.insert(
            "buyer".into(),
            ShareUserGrant {
                active: true,
                usage_quota: Some(ShareUserQuotaView::default()),
                ..Default::default()
            },
        );
        d.user_grants.get_mut("buyer").unwrap().policy.token_limit = Some(50);
        d.app_providers.codex.push(ShareAppProvider {
            enabled: true,
            available: Some(true),
            health: Some(ShareProviderHealth {
                healthy: true,
                ..Default::default()
            }),
            quota: Some(ShareUpstreamQuota {
                status: "ok".into(),
                tiers: vec![ShareUpstreamQuotaTier {
                    label: "5h".into(),
                    used: Some(1.0),
                    limit: Some(20.0),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            ..Default::default()
        });
        serde_json::to_value(d).unwrap()
    }

    fn account_quota_cycle() -> Value {
        json!({
            "streamIncarnation": "stream", "sourceRef": "source", "sourceEpoch": 1,
            "bucketId": "shared_weekly", "cycleId": "one", "cycleSequence": 1,
            "cycleRevision": 1, "startsAtMs": 0, "endsAtMs": 604_800_000,
            "basis": "upstreamWindow", "observedAtMs": 1, "eventId": "event"
        })
    }

    fn sig(v: &Value) -> Signature {
        summarize(v.clone(), 0).unwrap()
    }

    fn assert_urgent(before: &Value, after: &Value) {
        let gate = Gate::default();
        let target = Target::default();
        let now = Instant::now();
        gate.ack("busy", &target, Some(sig(before)), now);
        assert_eq!(
            gate.decide("busy", &target, &sig(after), now),
            Action::Refresh
        );
    }

    #[test]
    fn idle_shares_repeat_every_three_minutes_for_fifteen_minutes() {
        let gate = Gate::default();
        let target = Target::default();
        let start = Instant::now();
        let mut last = start;
        let mut sent = 0;
        let d = sig(&descriptor());
        for s in 0..=900 {
            let now = start + Duration::from_secs(s);
            let action = gate.decide("busy", &target, &d, now);
            if s % 180 == 0 {
                assert_eq!(action, Action::Refresh);
                assert!(now - last <= Duration::from_secs(210));
                gate.ack("busy", &target, Some(d.clone()), now);
                last = now;
                sent += 1;
            } else {
                assert_eq!(action, Action::Skip, "{s}");
            }
        }
        assert_eq!(sent, 6);
    }

    #[test]
    fn burst_coalesces_and_delivers_last_count_without_waking_peers() {
        let gate = Gate::default();
        let target = Target::default();
        let mut busy = descriptor();
        let quiet = sig(&busy);
        let start = Instant::now();
        for id in ["busy", "quiet"] {
            gate.ack(id, &target, Some(quiet.clone()), start);
        }
        gate.refreshed("busy", start);
        let mut sent = Vec::new();
        for s in 1..=60 {
            let now = start + Duration::from_secs(s);
            // No new invocation on any of the four deadlines.
            if s % 15 != 0 {
                busy["tokensUsed"] = json!(s);
                busy["requestsCount"] = json!(s);
            } else {
                assert_eq!(gate.delay(now), Duration::ZERO);
                assert!(gate.begin(&target, now));
            }
            let current = sig(&busy);
            let action = gate.decide("busy", &target, &current, now);
            assert_eq!(gate.decide("quiet", &target, &quiet, now), Action::Skip);
            if action != Action::Skip {
                assert_eq!(
                    action,
                    if s == 60 {
                        Action::Refresh
                    } else {
                        Action::Send
                    }
                );
                gate.ack("busy", &target, Some(current), now);
                sent.push((s, busy["tokensUsed"].as_u64().unwrap()));
            }
        }
        assert_eq!(sent, [(15, 14), (30, 29), (45, 44), (60, 59)]);
    }

    #[test]
    fn ordinary_wakeups_coalesce_for_two_seconds() {
        let gate = Gate::default();
        let target = Target::default();
        let start = Instant::now();
        assert!(gate.begin(&target, start));
        for ms in [1, 200, 1999] {
            let now = start + Duration::from_millis(ms);
            assert!(!gate.begin(&target, now));
            assert_eq!(gate.delay(now), Duration::from_millis(2000 - ms));
        }
        assert!(gate.begin(&target, start + Duration::from_secs(2)));
    }

    #[test]
    fn grant_add_edit_disable_revoke_each_sync_and_repeat() {
        let mut d = descriptor();
        let grant = d["userGrants"]
            .as_object_mut()
            .unwrap()
            .remove("buyer")
            .unwrap();
        let mut edited = grant.clone();
        edited["role"] = json!("buyer");
        let mut disabled = edited.clone();
        disabled["active"] = json!(false);
        for grant in [grant, edited, disabled, Value::Null] {
            let gate = Gate::default();
            let target = Target::default();
            let now = Instant::now();
            gate.ack("busy", &target, Some(sig(&d)), now);
            if grant.is_null() {
                d["userGrants"].as_object_mut().unwrap().remove("buyer");
            } else {
                d["userGrants"]["buyer"] = grant;
            }
            let after = sig(&d);
            assert_eq!(gate.decide("busy", &target, &after, now), Action::Refresh);
            gate.ack("busy", &target, Some(after.clone()), now);
            assert_eq!(
                gate.decide("busy", &target, &after, now + Duration::from_secs(180)),
                Action::Refresh
            );
        }
    }

    #[test]
    fn disable_binding_period_and_actionable_status_bypass_counters() {
        let d = descriptor();
        for (path, value) in [
            ("/shareStatus", json!("paused")),
            ("/bindings/codex", json!("another")),
            ("/userGrants/buyer/usage/day/startedAtMs", json!(86400000)),
            ("/userGrants/buyer/usageQuota/period", json!("day")),
            ("/appProviders/codex/0/enabled", json!(false)),
            ("/appProviders/codex/0/available", json!(false)),
            ("/appProviders/codex/0/health/healthy", json!(false)),
            ("/appProviders/codex/0/quota/status", json!("failed")),
        ] {
            let mut next = d.clone();
            *next.pointer_mut(path).unwrap() = value;
            assert_urgent(&d, &next);
        }
        let mut next = d.clone();
        next["userGrants"]["buyer"]["accountQuotaCycle"] = account_quota_cycle();
        let mut cycle = next.clone();
        cycle["userGrants"]["buyer"]["accountQuotaCycle"]["cycleId"] = json!("two");
        assert_urgent(&next, &cycle);
        let mut next = cycle.clone();
        let mut capability = provider_capability(ProviderType::CodexOAuth);
        capability.sync_status = "needs_attention".into();
        next["userGrants"]["buyer"]["accountResetCapability"] = json!(capability);
        assert_urgent(&cycle, &next);
    }

    #[test]
    fn exhaustion_and_recovery_are_immediate_at_each_limit() {
        let d = descriptor();
        for (path, limit) in [
            ("/tokensUsed", 100),
            ("/userGrants/buyer/usageQuota/effectiveTokensUsed", 50),
            ("/userGrants/buyer/usage/lifetime/tokensUsed", 50),
            ("/appProviders/codex/0/quota/tiers/0/utilization", 100),
            ("/appProviders/codex/0/quota/tiers/0/used", 20),
        ] {
            let mut below = d.clone();
            *below.pointer_mut(path).unwrap() = json!(limit - 1);
            assert_eq!(sig(&below).important, sig(&d).important, "{path}");
            let mut full = below.clone();
            *full.pointer_mut(path).unwrap() = json!(limit);
            assert_urgent(&below, &full);
            assert_urgent(&full, &below);
        }
    }

    #[test]
    fn trials_and_packs_distinguish_usage_from_spent_or_uncertain() {
        let mut d = descriptor();
        d["marketEntitlements"] = json!({
            "a": {
                "rentalV2": true, "trialScopeId": "s", "email": "buyer@example.com",
                "phase": "paid", "active": true, "appliedAtMs": 2, "paidStartedAtMs": 2,
                "trialTokenAllowance": 10, "trialTokenLimit": 10, "trialTokensUsed": 4,
                "usageRevision": 3, "usageUncertain": false,
                "addons": [{
                    "base": "50", "period": "day", "id": "pack", "unit": "tokens",
                    "amount": "50", "periodStartMs": 2, "endMs": 86_400_002,
                    "appliedMs": 3, "used": "3", "settled": false
                }]
            },
            "b": {
                "trialScopeId": "s", "email": "buyer@example.com",
                "phase": "trial", "active": false, "appliedAtMs": 1,
                "trialTokenAllowance": 10, "trialTokenLimit": 8, "trialTokensUsed": 4,
                "usageRevision": 1, "usageUncertain": false
            },
            "usd": {
                "trialScopeId": "u", "email": "usd@example.com",
                "phase": "trial", "active": true, "appliedAtMs": 1,
                "trialTokensUsed": 0, "usageRevision": 1, "usageUncertain": false,
                "trialValueAllowanceUsdMicros": "2", "trialValueLimitUsdMicros": "1",
                "trialValueUsedPicos": "10"
            }
        });
        for (path, low, full) in [
            ("/marketEntitlements/a/trialTokensUsed", json!(5), json!(6)),
            ("/marketEntitlements/b/trialTokensUsed", json!(5), json!(8)),
            (
                "/marketEntitlements/a/addons/0/used",
                json!("49"),
                json!("50"),
            ),
            (
                "/marketEntitlements/usd/trialValueUsedPicos",
                json!("999999"),
                json!("1000000"),
            ),
        ] {
            let mut next = d.clone();
            *next.pointer_mut(path).unwrap() = low;
            assert_eq!(sig(&next).important, sig(&d).important);
            assert_ne!(sig(&next).counts, sig(&d).counts);
            *next.pointer_mut(path).unwrap() = full;
            assert_urgent(&d, &next);
            assert_urgent(&next, &d);
        }
        let mut next = d.clone();
        next["marketEntitlements"]["a"]["usageUncertain"] = json!(true);
        assert_urgent(&d, &next);
    }

    #[test]
    fn statistics_and_optional_counters_do_not_change_the_important_digest() {
        let d = descriptor();
        let mut next = d.clone();
        let p = &mut next["appProviders"]["codex"][0];
        p["quota"]["activityCost"] = json!("0.07");
        p["health"]["requests"] = json!(141);
        p["health"]["avgLatencyMs"] = json!(31);
        p["health"]["successRate"] = json!(0.98);
        p["quotaPercent"] = json!(52);
        next["userGrants"]["buyer"]["usageQuota"]["usageWatermark"] = json!(23);
        assert_eq!(sig(&d).important, sig(&next).important);
        assert_ne!(sig(&d).counts, sig(&next).counts);
        next["appProviders"]["codex"][0]["health"]["lastStatusCode"] = json!(401);
        assert_urgent(&d, &next);
    }

    #[test]
    fn recent_failures_change_availability_even_when_last_status_is_unchanged() {
        let mut d = descriptor();
        d["modelHealth"]["codex"] = json!([{
            "appType": "codex", "requestedModel": "gpt-5", "actualModel": "gpt-5",
            "status": "failed", "recentResults": ["failed", "success"],
            "latencyMs": 30, "checkedAt": 1, "source": "tokenswitch-scheduled",
            "providerId": "p1", "providerName": "Codex"
        }]);
        let mut next = d.clone();
        next["modelHealth"]["codex"][0]["recentResults"] = json!(["failed", "failed", "success"]);
        assert_eq!(sig(&d).important, sig(&next).important);
        assert_ne!(sig(&d).counts, sig(&next).counts);
        next["modelHealth"]["codex"][0]["recentResults"] = json!(["failed", "failed", "failed"]);
        assert_urgent(&d, &next);
        assert_urgent(&next, &d);
    }

    #[tokio::test(start_paused = true)]
    async fn periodic_scans_and_stale_deadlines_skip_ineligible_shares() {
        for supported in [true, false] {
            let requests = Arc::new(AtomicU64::new(0));
            let count = requests.clone();
            let app = Router::new().fallback(move || {
                count.fetch_add(1, Ordering::Relaxed);
                async { StatusCode::BAD_REQUEST }
            });
            let (state, server) = periodic_test_router(app, "inst-idle").await;
            set_router_account_reset(&state, supported).await;
            assert!(client_control_tunnel_ready(&state).await);
            state
                .mutate_shares(|store| {
                    let share = insert_paused_share(store, "idle");
                    if !supported {
                        share
                            .user_grants
                            .values_mut()
                            .next()
                            .unwrap()
                            .account_reset_capability =
                            Some(provider_capability(ProviderType::CodexOAuth));
                    }
                    assert!(!share.uses_account_reset());
                    acknowledge_projection(store, "idle");
                })
                .await;

            run_periodic_share_sync_retry_once(&state).await;
            // A previously scheduled deadline falls inside the coalescing window.
            let target = Target::current(&state, &state.config_snapshot().await).await;
            state.share_sync_gate.ack(
                "idle",
                &target,
                Some(sig(&descriptor())),
                Instant::now() - KEEPALIVE,
            );
            for elapsed in [Duration::ZERO, SCAN, COUNTERS, KEEPALIVE, KEEPALIVE] {
                tokio::time::advance(elapsed).await;
                run_periodic_share_sync_retry_once(&state).await;
            }
            assert_eq!(requests.load(Ordering::Relaxed), 0, "supported={supported}");
            let store = state.shares.read().await;
            let share = store.get("idle").unwrap();
            assert!(!store.descriptor_projection_pending(share));
            assert!(share.router_last_sync_error.is_none());
            server.abort();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn deadlines_inside_a_coalesced_window_wake_only_due_shares() {
        let state = test_state();
        state
            .mutate_shares(|store| {
                for id in ["first", "second"] {
                    let share = insert_paused_share(store, id);
                    share
                        .user_grants
                        .values_mut()
                        .next()
                        .unwrap()
                        .policy
                        .token_period = ShareTokenPeriod::AccountReset;
                    acknowledge_projection(store, id);
                }
            })
            .await;
        let gate = &state.share_sync_gate;
        let target = Target::default();
        let mut d = descriptor();
        let now = Instant::now();
        for (id, offset) in [("first", 0), ("second", 500)] {
            gate.ack(
                id,
                &target,
                Some(sig(&d)),
                now + Duration::from_millis(offset),
            );
        }
        tokio::time::advance(Duration::from_secs(14)).await;
        assert_eq!(candidates(&state, &target).await.len(), 2);
        d["tokensUsed"] = json!(1);
        for id in ["first", "second"] {
            assert_eq!(
                gate.decide(id, &target, &sig(&d), Instant::now()),
                Action::Skip
            );
        }
        for (id, ms) in [("first", 1000), ("second", 500)] {
            assert_eq!(gate.delay(Instant::now()), Duration::from_millis(ms));
            tokio::time::advance(Duration::from_millis(ms)).await;
            gate.consume_timer();
            assert_eq!(
                candidates(&state, &target).await,
                BTreeSet::from([id.into()])
            );
        }
    }

    #[test]
    fn countdown_compares_absolute_expiry_and_clocks_do_not_trigger() {
        let mut d = descriptor();
        let provider =
            json!({"kind": "codex_oauth", "app": "codex", "subscriptionRemainingMs": 600_000});
        d["upstreamProvider"] = provider.clone();
        d["appRuntimes"]["codex"] = provider;
        d["userGrants"]["buyer"]["accountQuotaCycle"] = account_quota_cycle();
        let gate = Gate::default();
        let target = Target::default();
        let now = Instant::now();
        gate.ack("busy", &target, Some(sig(&d)), now);
        d["appRuntimes"]["codex"]["subscriptionRemainingMs"] = json!(590_000);
        d["userGrants"]["buyer"]["accountQuotaCycle"]["observedAtMs"] = json!(2);
        d["userGrants"]["buyer"]["updatedAtMs"] = json!(2);
        d["appProviders"]["codex"][0]["quota"]["queriedAt"] = json!(2);
        for (ms, expected) in [
            (590_000, Action::Skip),
            (710_000, Action::Skip),
            (710_001, Action::Refresh),
            (469_999, Action::Refresh),
            (0, Action::Refresh),
        ] {
            d["upstreamProvider"]["subscriptionRemainingMs"] = json!(ms);
            let current = summarize(d.clone(), 10_000).unwrap();
            assert_eq!(gate.decide("busy", &target, &current, now), expected);
        }
    }

    #[test]
    fn every_non_excluded_wire_field_is_urgent_even_inside_provider_payloads() {
        fn walk(root: &Value, path: String, v: &Value) {
            match v {
                Value::Object(fields) => {
                    for (k, child) in fields {
                        walk(root, format!("{path}/{k}"), child);
                    }
                    let mut extended = root.clone();
                    extended.pointer_mut(&path).unwrap()["futureField"] = json!(42);
                    assert_ne!(sig(root).important, sig(&extended).important, "{path}");
                }
                Value::Array(items) if !items.is_empty() => {
                    for (i, child) in items.iter().enumerate() {
                        walk(root, format!("{path}/{i}"), child);
                    }
                }
                _ => {
                    let mut changed = root.clone();
                    *changed.pointer_mut(&path).unwrap() = json!("changed");
                    let counter = matches!(
                        path.as_str(),
                        "/tokensUsed"
                            | "/requestsCount"
                            | "/appProviders/codex/0/quota/tiers/0/used"
                            | "/appProviders/codex/0/quota/tiers/0/utilization"
                            | "/appProviders/codex/0/health/requests"
                            | "/appProviders/codex/0/health/successes"
                            | "/appProviders/codex/0/health/failures"
                            | "/userGrants/buyer/updatedAtMs"
                            | "/userGrants/buyer/usageQuota/effectiveTokensUsed"
                            | "/userGrants/buyer/usageQuota/observedTokensUsed"
                            | "/userGrants/buyer/usageQuota/observedRequestsCount"
                    ) || (path.starts_with("/userGrants/buyer/usage/")
                        && (path.ends_with("/tokensUsed") || path.ends_with("/requestsCount")));
                    if !counter {
                        let before = sig(root);
                        assert!(
                            summarize(changed, 0).is_none_or(|s| s.important != before.important),
                            "{path}"
                        );
                    }
                }
            }
        }
        let mut d = descriptor();
        let mut probe = crate::domain::providers::runtime::build_provider_model_probe(
            AppKind::Codex,
            ProviderType::Codex,
            "gpt-5",
            "ping",
            true,
            "fp",
        );
        probe.body["tokensUsed"] = json!(1);
        probe.body["updatedAtMs"] = json!(2);
        d["appProviders"]["codex"][0]["modelProbe"] = json!(probe);
        walk(&d, String::new(), &d);
    }

    #[test]
    fn identity_changes_restart_and_unavailable_lock_fail_open() {
        let d = sig(&descriptor());
        let now = Instant::now();
        let gate = Gate::default();
        let old = Target::default();
        gate.ack("busy", &old, Some(d.clone()), now);
        assert_eq!(gate.decide("busy", &old, &d, now), Action::Skip);
        for changed in [
            Target {
                router: "other".into(),
                ..old.clone()
            },
            Target {
                installation: "other".into(),
                ..old.clone()
            },
            Target {
                generation: 2,
                ..old.clone()
            },
            Target {
                lease_generation: 2,
                ..old.clone()
            },
            Target {
                share_tunnel: Some((1, 2, None)),
                ..old.clone()
            },
            Target {
                connection: Some("new".into()),
                ..old.clone()
            },
        ] {
            assert_eq!(gate.decide("busy", &changed, &d, now), Action::Refresh);
        }
        assert_eq!(
            Gate::default().decide("busy", &old, &d, now),
            Action::Refresh
        );
        let _held = gate.history.lock().unwrap();
        assert_eq!(gate.decide("busy", &old, &d, now), Action::Refresh);
    }

    #[test]
    fn only_the_sent_snapshot_can_be_confirmed() {
        let now = Instant::now();
        let gate = Gate::default();
        let target = Target::default();
        let mut d = descriptor();
        let sent = sig(&d);
        // No ACK yet, so retry the entire operation.
        assert_eq!(gate.decide("busy", &target, &sent, now), Action::Refresh);
        d["shareStatus"] = json!("paused");
        gate.ack("busy", &target, Some(sent), now);
        assert_eq!(gate.decide("busy", &target, &sig(&d), now), Action::Refresh);
        gate.ack("busy", &target, Some(sig(&d)), now);
        gate.refreshed("busy", now);
        d["requestsCount"] = json!(1);
        assert_eq!(gate.decide("busy", &target, &sig(&d), now), Action::Skip);
        assert_eq!(
            gate.decide("busy", &target, &sig(&d), now + Duration::from_secs(15)),
            Action::Send
        );
    }

    #[tokio::test]
    async fn identical_live_restore_and_reload_forget_all_acknowledgements() {
        let state = test_state();
        let backup = state.create_consistent_backup(None).await.unwrap();
        let now = Instant::now();
        let target = Target::default();
        let d = sig(&descriptor());
        for restore in [true, false] {
            for id in ["one", "two"] {
                state.share_sync_gate.ack(id, &target, Some(d.clone()), now);
                assert_eq!(
                    state.share_sync_gate.decide(id, &target, &d, now),
                    Action::Skip
                );
            }
            if restore {
                state
                    .restore_backup_command(backup.id.clone())
                    .await
                    .unwrap();
            } else {
                state.reload_persistent_stores().await.unwrap();
            }
            for id in ["one", "two"] {
                assert_eq!(
                    state.share_sync_gate.decide(id, &target, &d, now),
                    Action::Refresh
                );
            }
        }
    }

    #[tokio::test]
    async fn periodic_batch_isolates_rejection_and_retries_only_failed_or_pending_shares() {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        let sync = move |Json(body): Json<Value>| {
            let log = log.clone();
            async move {
                let ops = body["ops"].as_array().unwrap();
                let ids = ops
                    .iter()
                    .map(|op| op["share"]["shareId"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>();
                let mut log = log.lock().unwrap();
                let reject = log.len() < 4 && ids.iter().any(|id| id == "bad");
                log.push(ids);
                if reject {
                    return (StatusCode::BAD_REQUEST, Json(json!({"message":"refused"})));
                }
                let acks: Vec<_> = ops.iter().map(|op| {
                    let d = &op["share"];
                    json!({"shareId":d["shareId"],"descriptorGeneration":d["descriptorGeneration"],
                        "descriptorFingerprint":d["descriptorFingerprint"], "applied":true})
                }).collect();
                (StatusCode::OK, Json(json!({"ok":true, "acks":acks})))
            }
        };
        let app = Router::new().route("/v1/shares/descriptor-batch-sync", post(sync));
        let (state, server) = periodic_test_router(app, "inst-periodic").await;
        state
            .mutate_shares_immediate(|store| {
                for id in ["bad", "good"] {
                    insert_paused_share(store, id);
                }
            })
            .await
            .unwrap();
        run_periodic_share_sync_retry_once(&state).await;
        {
            let store = state.shares.read().await;
            assert!(store.get("bad").unwrap().router_last_sync_error.is_some());
            assert!(!store.descriptor_projection_pending(store.get("good").unwrap()));
        }
        // A rejected single-item batch stays failed until the next pass.
        run_periodic_share_sync_retry_once(&state).await;
        assert_eq!(requests.lock().unwrap().len(), 4);
        assert!(state
            .shares
            .read()
            .await
            .get("bad")
            .unwrap()
            .router_last_sync_error
            .is_some());
        run_periodic_share_sync_retry_once(&state).await;
        assert!(state
            .shares
            .read()
            .await
            .get("bad")
            .unwrap()
            .router_last_sync_error
            .is_none());
        state
            .mutate_shares_immediate(|store| {
                store
                    .shares
                    .iter_mut()
                    .find(|s| s.id == "good")
                    .unwrap()
                    .config_revision += 1;
            })
            .await
            .unwrap();
        run_periodic_share_sync_retry_once(&state).await;
        run_periodic_share_sync_retry_once(&state).await;
        let log = requests.lock().unwrap();
        assert_eq!(log[0].len(), 2);
        assert_eq!(
            log[1..3].iter().flatten().collect::<BTreeSet<_>>(),
            log[0].iter().collect()
        );
        assert_eq!(log[3], ["bad"]);
        assert_eq!(log[4], ["bad"]);
        assert_eq!(log[5], ["good"]);
        assert_eq!(log.len(), 6);
        server.abort();
    }

    #[tokio::test]
    async fn save_can_sync_between_individual_retries_after_batch_failure() {
        let (tx, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(Notify::new());
        let wait = release.clone();
        let app = Router::new().route(
            "/v1/shares/batch-sync",
            post(move |Json(body): Json<Value>| {
                let wait = wait.clone();
                let ids = body["ops"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|op| op["share"]["shareId"].as_str().unwrap().to_owned())
                    .collect::<Vec<_>>();
                let batch = ids.len() > 1;
                let first = ids == ["first"];
                tx.send(ids).unwrap();
                async move {
                    if batch {
                        return StatusCode::BAD_REQUEST;
                    }
                    if first {
                        wait.notified().await;
                    }
                    StatusCode::OK
                }
            }),
        );
        let (state, server) = periodic_test_router(app, "inst-lock").await;
        state
            .mutate_shares_immediate(|store| {
                insert_paused_share(store, "first");
                insert_paused_share(store, "second");
            })
            .await
            .unwrap();
        let worker = state.clone();
        let retry = tokio::spawn(async move { run_periodic_share_sync_retry_once(&worker).await });
        tokio::time::timeout(Duration::from_secs(10), async {
            assert_eq!(requests.recv().await.unwrap(), ["first", "second"]);
            assert_eq!(requests.recv().await.unwrap(), ["first"]);
            state
                .mutate_shares_immediate(|store| {
                    assert!(store
                        .shares
                        .iter()
                        .all(|s| s.router_last_sync_error.is_none()));
                    insert_paused_share(store, "manual");
                })
                .await
                .unwrap();
            // Poll once to queue this save on the FIFO mutex before the first ACK.
            let save = sync_share_after_save(&state, "manual", false);
            tokio::pin!(save);
            assert!(save.as_mut().now_or_never().is_none());
            release.notify_one();
            save.await.unwrap();
            retry.await.unwrap();
            assert_eq!(requests.try_recv().unwrap(), ["manual"]);
            assert_eq!(requests.try_recv().unwrap(), ["second"]);
            assert!(requests.try_recv().is_err());
        })
        .await
        .unwrap();
        server.abort();
    }

    #[test]
    fn recovery_proof_and_unreadable_summary_always_send() {
        let gate = Gate::default();
        let target = Target::default();
        let d = ShareDescriptor::default();
        gate.ack(
            "",
            &target,
            Some(sig(&serde_json::to_value(&d).unwrap())),
            Instant::now(),
        );
        let op = ShareSyncOperation {
            kind: "upsert".into(),
            share_id: None,
            share: Some(d),
            claude_limit_recovery: Some(
                crate::domain::sharing::router_contract::ClaudeLimitRecovery {
                    provider_id: "p".into(),
                    binding: "b".into(),
                    reset_at_ms: 1,
                    queried_at_ms: 2,
                    five_hour: true,
                    seven_day: false,
                },
            ),
        };
        assert_eq!(gate.action(&target, &op, false), Action::Refresh);
        gate.ack("", &target, None, Instant::now());
        assert_eq!(
            gate.decide("", &target, &sig(&descriptor()), Instant::now()),
            Action::Refresh
        );
    }

    #[tokio::test]
    async fn change_during_ack_is_sent_again_even_at_the_same_revision() {
        let release = Arc::new(Notify::new());
        let wait = release.clone();
        let (tx, mut observed) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new().route(
            "/v1/shares/batch-sync",
            post(move |Json(body): Json<Value>| {
                let wait = wait.clone();
                tx.send(body["ops"][0]["share"]["tokensUsed"].clone())
                    .unwrap();
                async move {
                    wait.notified().await;
                    Json(json!({"ok":true}))
                }
            }),
        );
        let (state, server) = periodic_test_router(app, "inst-race").await;
        set_router_account_reset(&state, true).await;
        state
            .mutate_shares_immediate(|store| {
                let mut input = router_sync_share_input("race", "provider-race");
                input.enabled = Some(false);
                input.status = Some("paused".into());
                input.token_limit = Some(10);
                store.upsert(input).unwrap();
                store.shares[0]
                    .user_grants
                    .values_mut()
                    .next()
                    .unwrap()
                    .account_reset_capability = Some(provider_capability(ProviderType::CodexOAuth));
            })
            .await
            .unwrap();
        let _ = state.router_share_sync_wakeup.notified().now_or_never();
        let worker = state.clone();
        let flight = tokio::spawn(async move { sync_one_share_to_router(&worker, "race").await });
        assert_eq!(observed.recv().await.unwrap(), json!(0));
        state
            .mutate_shares_immediate(|store| store.shares[0].tokens_used = 10)
            .await
            .unwrap();
        release.notify_one();
        flight.await.unwrap().unwrap();
        assert!(state
            .router_share_sync_wakeup
            .notified()
            .now_or_never()
            .is_some());
        release.notify_one();
        run_periodic_share_sync_retry_once(&state).await;
        assert_eq!(observed.try_recv().unwrap(), json!(10));
        server.abort();
    }
}
