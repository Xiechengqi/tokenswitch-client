//! One admission controller for all Client installations. Static ceilings
//! bound queues and retained bytes. Pressure can only narrow new admissions;
//! leases already issued survive a capacity change through stream completion.
mod limits;
pub(crate) mod pressure;

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(crate) use limits::limits;
pub use limits::worker_threads;
pub(crate) const MIB: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Work {
    Inference,
    Password,
    Dashboard,
    Maintenance,
    Background,
    Control,
}

impl Work {
    fn name(self) -> &'static str {
        match self {
            Self::Inference => "inference",
            Self::Password => "password",
            Self::Dashboard => "dashboard",
            Self::Maintenance => "maintenance",
            Self::Background => "background",
            Self::Control => "control",
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Client is busy with another memory-intensive operation")]
pub(crate) struct Busy;

// A WebSocket keeps its memory permit between turns. Track work separately
// and remember even requests that finish between scheduler polls.
static MODEL_ACTIVITY: Mutex<(usize, Option<Instant>)> = Mutex::new((0, None));

pub(crate) fn model_activity() -> (usize, Duration) {
    let mut activity = MODEL_ACTIVITY.lock().unwrap();
    let idle = if activity.0 == 0 {
        activity.1.get_or_insert_with(Instant::now).elapsed()
    } else {
        Duration::ZERO
    };
    (activity.0, idle)
}

#[derive(Debug)]
pub(crate) struct ModelRequest(());

impl ModelRequest {
    pub(crate) fn start() -> Self {
        MODEL_ACTIVITY.lock().unwrap().0 += 1;
        Self(())
    }
}

impl Drop for ModelRequest {
    fn drop(&mut self) {
        let mut activity = MODEL_ACTIVITY.lock().unwrap();
        activity.0 -= 1;
        if activity.0 == 0 {
            activity.1 = Some(Instant::now());
        }
    }
}

#[derive(Debug)]
pub(crate) struct Permit {
    _units: OwnedSemaphorePermit,
    _slot: OwnedSemaphorePermit,
    kind: Work,
    request: Mutex<Option<ModelRequest>>,
}

impl Permit {
    pub(crate) fn upgraded_to_websocket(&self) {
        self.request.lock().unwrap().take();
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        metrics::gauge!("tokenswitch_edge_active","work"=>self.kind.name()).decrement(1.0);
    }
}

struct Pools {
    working: Arc<Semaphore>,
    control: Arc<Semaphore>,
    slots: [Arc<Semaphore>; 6],
    password_queue: Semaphore,
    password_admission: tokio::sync::RwLock<()>,
}

impl limits::Limits {
    fn slots(&self) -> [usize; 6] {
        [
            self.inflight,
            self.password_workers,
            self.reports,
            1,
            self.background,
            self.control,
        ]
    }
}

impl Pools {
    fn new(l: &limits::Limits) -> Self {
        Self {
            working: Arc::new(Semaphore::new(l.transient as usize)),
            control: Arc::new(Semaphore::new(l.control * 2)),
            slots: l.slots().map(|n| Arc::new(Semaphore::new(n))),
            password_queue: Semaphore::new(l.password_workers),
            password_admission: tokio::sync::RwLock::new(()),
        }
    }
}

fn pools() -> &'static Pools {
    static POOLS: OnceLock<Pools> = OnceLock::new();
    POOLS.get_or_init(|| Pools::new(limits()))
}

pub(crate) fn current() -> limits::Limits {
    limits().current(pressure::sample(false))
}

pub(crate) fn web_capacity() -> limits::WebCapacity {
    let sample = pressure::sample(false);
    limits().current(sample).web_capacity(sample.constrained())
}

static WEB_EVENTS: OnceLock<Semaphore> = OnceLock::new();
static WEB_DEDICATED: OnceLock<Semaphore> = OnceLock::new();

pub(crate) fn web_stream(events: bool) -> Option<tokio::sync::SemaphorePermit<'static>> {
    let max = limits().web_capacity(false);
    let live = web_capacity();
    let (pool, ceiling, allowed) = if events {
        (&WEB_EVENTS, max.events, live.events)
    } else {
        (&WEB_DEDICATED, max.dedicated, live.dedicated)
    };
    let pool = pool.get_or_init(|| Semaphore::new(ceiling));
    pool.try_acquire()
        .ok()
        .filter(|_| ceiling - pool.available_permits() <= allowed)
}

/// A live shrink may leave more streaming bodies than the new limit.
/// Count those already issued, or even the signed probe cannot get through
/// to tell the Router about the reduced budget. Never exceed startup limits.
pub(crate) fn web_bridge_limit() -> usize {
    let max = limits().web_capacity(false);
    let live = web_capacity();
    let used = |pool: &OnceLock<Semaphore>, ceiling: usize| {
        pool.get().map_or(0, |s| ceiling - s.available_permits())
    };
    let total = 1
        + live.short
        + live.events.max(used(&WEB_EVENTS, max.events))
        + live.dedicated.max(used(&WEB_DEDICATED, max.dedicated));
    total.min(max.total())
}

// Keep the old Web aggregate allowance even though more streams may be open.
// The Share pool retains its own independent packet limit.
pub(crate) fn web_backlog() -> isize {
    let l = current();
    (bridge_backlog() * (l.control + l.control.div_ceil(2)) as isize)
        .min((l.process_bytes / 4) as isize)
}

pub(crate) fn bridge_backlog() -> isize {
    let l = current();
    // Bound the total queued payload across both SSH lanes, including
    // channels waiting for a bridge. Reserve a separate packet allowance.
    let fair = l.process_bytes / (3 * (l.bridges + l.control));
    (l.body_bytes.min(fair.clamp(MIB, 8 * MIB)) + 64 * 1024) as isize
}

pub(crate) fn publish_limits() {
    publish_capacity(limits());
    metrics::gauge!("tokenswitch_client_web_bridge_limit")
        .set(limits().web_capacity(false).total() as f64);
}

fn publish_capacity(l: &limits::Limits) {
    metrics::gauge!("tokenswitch_resource_effective_memory_bytes")
        .set(l.memory_mib as f64 * MIB as f64);
    metrics::gauge!("tokenswitch_resource_workers").set(l.workers as f64);
    metrics::gauge!("tokenswitch_resource_inflight_limit").set(l.inflight as f64);
    metrics::gauge!("tokenswitch_resource_process_budget_bytes").set(l.process_bytes as f64);
    metrics::gauge!("tokenswitch_resource_body_limit_bytes").set(l.body_bytes as f64);
    metrics::gauge!("tokenswitch_resource_working_budget_bytes")
        .set(f64::from(l.transient) * MIB as f64);
}

fn admit(
    last: &mut Option<Instant>,
    now: Instant,
    kind: Work,
    s: pressure::Sample,
    required: u64,
) -> bool {
    // Preserve the 16 MiB OS floor as well as all committed work. A small
    // excursion past the PSI target must not instantly remove another
    // eight MiB from every admission. Reach that margin at 5% full stalls.
    let extra = ((s.full - 1.0) * 2.0).clamp(0.0, 8.0);
    let reserve = ((16.0 + extra) * MIB as f64).ceil() as u64;
    let Some(free) = s.available else {
        return !cfg!(target_os = "linux") || !matches!(kind, Work::Password | Work::Maintenance);
    };
    let need = required.saturating_add(reserve);
    if free < need {
        *last = Some(now);
        return false;
    }
    // Recheck a login after a short quiescent interval. Do not let a single
    // dip add another four MiB to every login for the next minute.
    let cooldown = if kind == Work::Password {
        Duration::from_millis(200)
    } else {
        Duration::from_secs(60)
    };
    if last.is_some_and(|at| s.full >= 5.0 || now.saturating_duration_since(at) < cooldown)
        && free < need.saturating_add(4 * MIB as u64)
    {
        return false;
    }
    *last = None;
    true
}

fn headroom(kind: Work, s: pressure::Sample) -> bool {
    static LOW: [Mutex<Option<Instant>>; 6] = [const { Mutex::new(None) }; 6];
    let p = pools();
    let l = limits();
    // A burst can claim several slots during one sampling interval. Account
    // for all promised working sets, even before the first page is touched.
    let used = if kind == Work::Control {
        (l.control * 2).saturating_sub(p.control.available_permits())
    } else {
        (l.transient as usize).saturating_sub(p.working.available_permits())
    };
    let live = l.current(s);
    let index = kind as usize;
    let active = l.slots()[index].saturating_sub(p.slots[index].available_permits());
    let capacity = if kind == Work::Control {
        live.control * 2
    } else {
        live.transient as usize
    };
    let allowed = active <= live.slots()[index]
        && used <= capacity
        && admit(
            &mut LOW[kind as usize].lock().unwrap_or_else(|e| e.into_inner()),
            Instant::now(),
            kind,
            s,
            used as u64 * MIB as u64,
        );
    metrics::gauge!("tokenswitch_edge_low_memory","work"=>kind.name())
        .set(u8::from(!allowed) as f64);
    allowed
}

fn rejected(kind: Work, pressure: bool) -> Busy {
    if pressure {
        metrics::counter!("tokenswitch_edge_pressure_deferrals_total","work"=>kind.name())
            .increment(1);
    } else {
        metrics::counter!("tokenswitch_edge_rejected_total","work"=>kind.name()).increment(1);
    }
    Busy
}

fn grant(kind: Work, units: OwnedSemaphorePermit, slot: OwnedSemaphorePermit) -> Permit {
    metrics::gauge!("tokenswitch_edge_active","work"=>kind.name()).increment(1.0);
    Permit {
        request: Mutex::new((kind == Work::Inference).then(ModelRequest::start)),
        _units: units,
        _slot: slot,
        kind,
    }
}

pub(crate) fn start(kind: Work) -> Result<Permit, Busy> {
    start_with_body(kind, 0)
}

pub(crate) fn start_with_body(kind: Work, wire_bytes: usize) -> Result<Permit, Busy> {
    let observed = pressure::sample(false);
    let l = limits().current(observed);
    let p = pools();
    let pool = if kind == Work::Control {
        &p.control
    } else {
        &p.working
    };
    let cost = match kind {
        Work::Inference => l.inference_cost(wire_bytes),
        Work::Maintenance => 20,
        Work::Background | Work::Dashboard => 4,
        Work::Control => 2,
        Work::Password => return Err(Busy),
    };
    if cost > l.transient {
        return Err(rejected(kind, false));
    }
    let slot = p.slots[kind as usize]
        .clone()
        .try_acquire_owned()
        .map_err(|_| rejected(kind, false))?;
    let units = pool
        .clone()
        .try_acquire_many_owned(cost)
        .map_err(|_| rejected(kind, false))?;
    if !headroom(kind, observed) {
        return Err(rejected(kind, true));
    }
    Ok(grant(kind, units, slot))
}

// Verification must use the stored Argon2 parameters. A credential change
// may also generate a new hash, so reserve at least the library default.
pub(crate) fn password_cost(hash: Option<&str>) -> u32 {
    let default = argon2::Params::default().m_cost();
    hash.and_then(|s| argon2::password_hash::PasswordHash::new(s).ok())
        .and_then(|p| p.params.get_decimal("m"))
        .unwrap_or(default)
        .max(default)
        .div_ceil(1024)
        + 1
}

pub(crate) async fn password(cost: u32) -> Result<Permit, Busy> {
    if cost < password_cost(None) || cost > limits().transient {
        return Err(rejected(Work::Password, false));
    }
    admit_password(pools(), cost, || {
        headroom(Work::Password, pressure::sample(true))
    })
    .await
}

async fn admit_password(p: &Pools, cost: u32, ready: impl Fn() -> bool) -> Result<Permit, Busy> {
    let kind = Work::Password;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
    // Immediately runnable hashes use worker capacity, not waiting places.
    // A pending exclusive guard prevents arrivals from bypassing the queue.
    // Roll back both reservations before waiting if the live budget shrank.
    let try_now = || {
        let _checking = p.password_admission.try_read().ok()?;
        let slot = p.slots[kind as usize].clone().try_acquire_owned().ok()?;
        let units = p.working.clone().try_acquire_many_owned(cost).ok()?;
        ready().then(|| grant(kind, units, slot))
    };
    if let Some(permit) = try_now() {
        return Ok(permit);
    }
    let _waiter = p
        .password_queue
        .try_acquire()
        .map_err(|_| rejected(kind, false))?;
    // Only the queue head may keep reservations across retries. Release the
    // guard before hashing so admitted work can still run in parallel.
    let (_turn, slot, units) = tokio::time::timeout_at(deadline, async {
        let turn = p.password_admission.write().await;
        let slot = p.slots[kind as usize]
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Busy)?;
        let units = p
            .working
            .clone()
            .acquire_many_owned(cost)
            .await
            .map_err(|_| Busy)?;
        Ok::<_, Busy>((turn, slot, units))
    })
    .await
    .map_err(|_| rejected(kind, false))??;
    // Retain the slot while waiting. A new request must not continually
    // consume the headroom released by the job we just waited for.
    let mut retry = Duration::from_millis(25);
    loop {
        if ready() {
            return Ok(grant(kind, units, slot));
        }
        if tokio::time::Instant::now() + retry >= deadline {
            return Err(rejected(kind, true));
        }
        tokio::time::sleep(retry).await;
        retry = (retry * 2).min(Duration::from_millis(150));
    }
}

pub(crate) async fn background() -> Permit {
    let mut delay_ms = 250;
    loop {
        let s = pressure::sample(false);
        // Delay optional work under contention. Always give it a chance
        // after backoff; hard admission checks remain in force.
        if (s.cpu < 40. && s.io < 5. && !s.constrained()) || delay_ms >= 5000 {
            if let Ok(permit) = start(Work::Background) {
                return permit;
            }
        }
        tokio::time::sleep(Duration::from_millis(
            delay_ms + rand::random::<u64>() % 250,
        ))
        .await;
        delay_ms = (delay_ms * 2).min(5000);
    }
}

pub(crate) fn constrained() -> bool {
    pressure::sample(false).constrained()
}

pub(crate) fn history_cache_bytes() -> usize {
    let s = pressure::sample(false);
    let bytes = (limits().current(s).memory_mib.saturating_mul(4)).clamp(512, 8192) * 1024;
    if s.constrained() {
        bytes / 2
    } else {
        bytes
    }
}

pub(crate) fn database_cache_kib() -> i32 {
    let s = pressure::sample(false);
    if s.constrained() {
        256
    } else {
        (limits().current(s).memory_mib.saturating_mul(4)).clamp(512, 4096) as i32
    }
}

/// Allow twice the current database cache for the WAL, leaving headroom
/// for concurrent writes before SQLite's automatic checkpoint.
pub(crate) fn share_wal_target_bytes() -> u64 {
    (database_cache_kib().clamp(256, 1024) as u64) * 2 * 1024
}

#[cfg(target_os = "linux")]
pub(crate) fn backup_copy_chunk(bytes: u64) -> Option<u64> {
    let sample = pressure::sample(false);
    copy_chunk(bytes, limits().current(sample).memory_mib, sample)
}

#[cfg(target_os = "linux")]
fn copy_chunk(bytes: u64, memory_mib: usize, sample: pressure::Sample) -> Option<u64> {
    let mib = MIB as u64;
    let budget = (memory_mib as u64).saturating_mul(mib);
    let available = sample.available.unwrap_or(budget).min(budget);
    // A copy can populate both source and destination caches. Leave
    // small files alone and scale the advice interval with usable RAM.
    if bytes < (available / 2).max(8 * mib) {
        return None;
    }
    let step_mib = if sample.constrained() {
        1
    } else {
        memory_mib.div_ceil(64).clamp(2, 8)
    };
    Some(step_mib as u64 * mib)
}

pub(crate) fn price_snapshots() -> usize {
    if constrained() {
        1
    } else {
        (current().memory_mib / 128).clamp(1, 32)
    }
}

pub(crate) fn websocket_cache() -> usize {
    if constrained() {
        0
    } else {
        (current().memory_mib.saturating_sub(128) / 8).min(512)
    }
}

pub(crate) fn sync_plan() -> (usize, Duration) {
    let s = pressure::sample(false);
    if s.io >= 5. || s.constrained() {
        return (16, Duration::from_millis(250));
    }
    let page = (limits().current(s).memory_mib / 8).clamp(16, 100);
    (page, Duration::from_millis(3200 / page as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn backup_advice_scales_with_budget_and_pressure() {
        let mib = MIB as u64;
        let quiet = pressure::Sample::default();
        let pressure = pressure::Sample {
            available: Some(20 * mib),
            ..quiet
        };
        assert_eq!(copy_chunk(128 * mib, 1024, quiet), None);
        assert_eq!(copy_chunk(128 * mib, 128, quiet), Some(2 * mib));
        assert_eq!(copy_chunk(128 * mib, 256, quiet), Some(4 * mib));
        assert_eq!(copy_chunk(2048 * mib, 4096, quiet), Some(8 * mib));
        assert_eq!(copy_chunk(128 * mib, 1024, pressure), Some(mib));
        assert_eq!(copy_chunk(1024, 128, pressure), None);
    }

    fn password_pools() -> Pools {
        let mut capacity = *limits();
        capacity.password_workers = 4;
        capacity.transient = 80;
        Pools::new(&capacity)
    }

    #[tokio::test]
    async fn queued_logins_do_not_reserve_each_others_live_capacity() {
        let p = password_pools();
        let slots = &p.slots[Work::Password as usize];
        // Four workers at boot. Only one worker and 20 MiB remain now.
        let ready = || slots.available_permits() == 3 && p.working.available_permits() == 60;
        let running = admit_password(&p, 20, ready).await.unwrap();
        let mut next = Box::pin(admit_password(&p, 20, ready));
        let mut last = Box::pin(admit_password(&p, 20, ready));
        assert!(futures_util::poll!(&mut next).is_pending());
        assert!(futures_util::poll!(&mut last).is_pending());
        assert_eq!(slots.available_permits(), 2);
        assert_eq!(p.working.available_permits(), 40);
        drop(running);
        drop(next.await.unwrap());
        drop(last.await.unwrap());
        assert_eq!(p.working.available_permits(), 80);
        assert_eq!(slots.available_permits(), 4);
        assert_eq!(p.password_queue.available_permits(), 4);
    }

    #[tokio::test]
    async fn cancelled_waiters_release_the_turn_and_hash_jobs_still_overlap() {
        let p = password_pools();
        let mut head = Box::pin(admit_password(&p, 20, || false));
        let mut cancelled = Box::pin(admit_password(&p, 20, || true));
        let mut next = Box::pin(admit_password(&p, 20, || true));
        assert!(futures_util::poll!(&mut head).is_pending());
        assert!(futures_util::poll!(&mut cancelled).is_pending());
        assert!(futures_util::poll!(&mut next).is_pending());
        assert_eq!(p.working.available_permits(), 60);
        drop(cancelled);
        drop(head);
        let first = next.await.unwrap();
        let second = admit_password(&p, 20, || true).await.unwrap();
        assert_eq!(p.working.available_permits(), 40);
        assert_eq!(p.password_queue.available_permits(), 4);
        drop((first, second));
        assert_eq!(p.working.available_permits(), 80);
    }

    #[tokio::test]
    async fn immediate_hash_checks_leave_the_full_waiting_queue_available() {
        use futures_util::FutureExt;
        let mut capacity = *limits();
        capacity.password_workers = 2;
        capacity.transient = 40;
        let p = Pools::new(&capacity);
        let slots = &p.slots[Work::Password as usize];
        // Poll a simultaneous arrival while the first worker is checking
        // live pressure. Both checks must fit before either hash completes.
        let first = admit_password(&p, 20, || {
            let _other = admit_password(&p, 20, || true)
                .now_or_never()
                .expect("free worker must be available")
                .unwrap();
            assert_eq!(slots.available_permits(), 0);
            assert_eq!(p.password_queue.available_permits(), 2);
            true
        })
        .await
        .unwrap();
        let second = admit_password(&p, 20, || true).await.unwrap();
        let mut head = Box::pin(admit_password(&p, 20, || true));
        let mut tail = Box::pin(admit_password(&p, 20, || true));
        assert!(futures_util::poll!(&mut head).is_pending());
        assert!(futures_util::poll!(&mut tail).is_pending());
        assert!(admit_password(&p, 20, || true)
            .now_or_never()
            .unwrap()
            .is_err());
        drop(first);
        let next = head.await.unwrap();
        assert!(futures_util::poll!(&mut tail).is_pending());
        drop(second);
        drop((next, tail.await.unwrap()));
        assert_eq!(p.working.available_permits(), 40);
        assert_eq!(slots.available_permits(), 2);
        assert_eq!(p.password_queue.available_permits(), 2);
    }

    #[tokio::test]
    async fn blocked_single_worker_keeps_one_waiter_even_without_a_running_hash() {
        use futures_util::FutureExt;
        let mut capacity = *limits();
        capacity.password_workers = 1;
        capacity.transient = 20;
        let p = Pools::new(&capacity);
        let inference = p.working.try_acquire_many(12).unwrap();
        let mut waiting = Box::pin(admit_password(&p, 20, || true));
        assert!(futures_util::poll!(&mut waiting).is_pending());
        assert!(admit_password(&p, 20, || true)
            .now_or_never()
            .unwrap()
            .is_err());
        drop(waiting);
        assert_eq!(p.working.available_permits(), 8);
        drop(inference);
        drop(admit_password(&p, 20, || true).await.unwrap());
        assert_eq!(p.working.available_permits(), 20);
    }

    #[test]
    fn admission_respects_hysteresis_without_perpetually_deferring_logins() {
        let start = Instant::now();
        let mut last = None;
        let mut attempt = |ms, kind, cost, mib, full| {
            admit(
                &mut last,
                start + Duration::from_millis(ms),
                kind,
                pressure::Sample {
                    available: Some(mib * MIB as u64),
                    full,
                    ..Default::default()
                },
                cost * MIB as u64,
            )
        };
        assert!(!attempt(0, Work::Password, 20u64, 35u64, 0.));
        assert!(!attempt(199, Work::Password, 20, 36, 0.));
        assert!(attempt(200, Work::Password, 20, 36, 0.));
        assert!(!attempt(300, Work::Password, 20, 37, 1.74));
        assert!(attempt(500, Work::Password, 20, 39, 1.74));
        assert!(attempt(600, Work::Inference, 12, 35, 1.37));
        assert!(!attempt(700, Work::Password, 20, 43, 5.));
        assert!(!attempt(600_000, Work::Password, 20, 47, 5.));
        assert!(attempt(600_001, Work::Password, 20, 48, 5.));
        assert!(!attempt(600_002, Work::Inference, 12, 27, 0.));
        assert!(!attempt(659_999, Work::Inference, 12, 28, 0.));
        assert!(attempt(660_002, Work::Inference, 12, 28, 0.));
        assert!(!attempt(660_003, Work::Maintenance, 20, 35, 0.));
        assert!(!attempt(800_000, Work::Maintenance, 20, 43, 5.));
    }

    #[test]
    fn stored_argon_cost_rounds_up_and_never_reduces_the_default() {
        let hash = crate::test_support::fixture_password_hash();
        let cost = |m: u32| password_cost(Some(&hash.replace("m=19456,", &format!("m={m},"))));
        assert_eq!(password_cost(None), 20);
        assert_eq!(cost(8), 20);
        assert_eq!(cost(19456), 20);
        assert_eq!(cost(19457), 21);
        assert_eq!(cost(65536), 65);
        assert_eq!(cost(u32::MAX), 4194305);
    }
}
