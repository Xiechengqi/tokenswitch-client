//! A process-wide admission policy for the explicit, single-seller Alpine profile.
//! Units are estimates of concurrent transient working sets in MiB. The resident
//! byte ledger still accounts for actual owners. Neither is the process RSS.
pub(crate) mod pressure;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const PROFILE: &str = "TOKENSWITCH_RESOURCE_PROFILE";
pub(crate) const MIB: usize = 1024 * 1024;
pub(crate) const REQUEST_BYTES: usize = 12 * MIB;
pub(crate) const PROCESS_BYTES: usize = 24 * MIB;
pub(crate) const EVENT_BYTES: usize = 256 * 1024;
const TRANSIENT: u32 = 20;

fn parse(value: &str) -> anyhow::Result<bool> {
    match value.trim() {
        "" | "default" => Ok(false),
        "alpine-128" => Ok(true),
        _ => anyhow::bail!("{PROFILE} must be default or alpine-128"),
    }
}

fn mode() -> &'static Result<bool, String> {
    static VALUE: OnceLock<Result<bool, String>> = OnceLock::new();
    VALUE.get_or_init(|| match std::env::var(PROFILE) {
        Ok(v) => parse(&v).map_err(|e| e.to_string()),
        Err(std::env::VarError::NotPresent) => Ok(false),
        Err(_) => Err(format!("invalid {PROFILE}")),
    })
}

pub fn validate() -> anyhow::Result<bool> {
    mode().clone().map_err(anyhow::Error::msg)
}

pub(crate) fn enabled() -> bool {
    matches!(mode(), Ok(true))
}

pub(crate) fn cap(value: usize, ceiling: usize) -> usize {
    if enabled() {
        value.min(ceiling)
    } else {
        value
    }
}

// Older configurations can contain a different Argon2 memory parameter.
// Never replace it with the default cost or allocate beyond this profile.
pub(crate) fn fits_hash(hash: &str) -> bool {
    argon2::password_hash::PasswordHash::new(hash)
        .ok()
        .and_then(|parsed| parsed.params.get_decimal("m"))
        .is_none_or(|kib| kib <= TRANSIENT * 1024)
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Work {
    Inference,
    Password,
    Dashboard,
    Maintenance,
    Background,
    Control,
}

impl Work {
    fn units(self) -> u32 {
        match self {
            Self::Inference => (REQUEST_BYTES / MIB) as u32,
            Self::Password | Self::Maintenance => TRANSIENT,
            Self::Dashboard | Self::Background => 4,
            Self::Control => 2,
        }
    }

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

#[derive(Debug)]
pub(crate) struct Permit {
    _units: OwnedSemaphorePermit,
    kind: Work,
}

impl Drop for Permit {
    fn drop(&mut self) {
        metrics::gauge!("tokenswitch_edge_active", "work" => self.kind.name()).decrement(1.0);
    }
}

fn pool() -> &'static Arc<Semaphore> {
    static POOL: OnceLock<Arc<Semaphore>> = OnceLock::new();
    POOL.get_or_init(|| Arc::new(Semaphore::new(TRANSIENT as usize)))
}

fn claim(slots: &Arc<Semaphore>, kind: Work) -> Result<Permit, Busy> {
    let units = slots
        .clone()
        .try_acquire_many_owned(kind.units())
        .map_err(|_| Busy)?;
    metrics::gauge!("tokenswitch_edge_active", "work" => kind.name()).increment(1.0);
    Ok(Permit {
        _units: units,
        kind,
    })
}

pub(crate) fn start(kind: Work) -> Result<Option<Permit>, Busy> {
    if !enabled() {
        return Ok(None);
    }
    pressure::check(kind)?;
    // An exact, signed, bodyless control read must be possible during SSE or
    // password work. Two slots match the upper bound on simultaneous bridges.
    static CONTROL: OnceLock<Arc<Semaphore>> = OnceLock::new();
    let slots = if matches!(kind, Work::Control) {
        CONTROL.get_or_init(|| Arc::new(Semaphore::new(4)))
    } else {
        pool()
    };
    claim(slots, kind).map(Some).inspect_err(|_| {
        metrics::counter!("tokenswitch_edge_rejected_total", "work" => kind.name()).increment(1);
    })
}

/// Only a single login may queue. Tokio's FIFO queue then holds off subsequent
/// transfers until this job can start, without interrupting an established SSE.
pub(crate) async fn password() -> Result<Option<Permit>, Busy> {
    if !enabled() {
        return Ok(None);
    }
    static WAITER: Semaphore = Semaphore::const_new(1);
    let _waiting = WAITER.try_acquire().map_err(|_| Busy)?;
    let units = tokio::time::timeout(
        Duration::from_millis(1500),
        pool().clone().acquire_many_owned(TRANSIENT),
    )
    .await
    .map_err(|_| Busy)?
    .map_err(|_| Busy)?;
    let kind = Work::Password;
    pressure::check(kind)?;
    metrics::gauge!("tokenswitch_edge_active", "work" => kind.name()).increment(1.0);
    Ok(Some(Permit {
        _units: units,
        kind,
    }))
}

/// One waiting task for each fixed scheduler, never one per account.
/// Acquiring before the cycle avoids an unbounded backlog of cloned targets.
pub(crate) async fn background() -> Option<(tokio::sync::SemaphorePermit<'static>, Permit)> {
    if !enabled() {
        return None;
    }
    static SLOT: Semaphore = Semaphore::const_new(1);
    let slot = SLOT
        .acquire()
        .await
        .expect("background semaphore is never closed");
    let mut delay_ms = 250;
    loop {
        if let Ok(Some(permit)) = start(Work::Background) {
            return Some((slot, permit));
        }
        tokio::time::sleep(Duration::from_millis(
            delay_ms + rand::random::<u64>() % 250,
        ))
        .await;
        delay_ms = (delay_ms * 2).min(5000);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_profile_enables_limits() {
        assert!(!parse("").unwrap());
        assert!(!parse("default").unwrap());
        assert!(parse("alpine-128").unwrap());
        assert!(parse("alpine").is_err());
    }

    #[test]
    fn existing_hash_cannot_allocate_more_than_the_entire_login_slot() {
        let hash = crate::test_support::fixture_password_hash();
        assert!(fits_hash(&hash));
        assert!(!fits_hash(&hash.replace("m=19456,", "m=65536,")));
    }

    #[test]
    fn one_inference_can_coexist_with_a_query_but_not_a_password() {
        let pool = Arc::new(Semaphore::new(TRANSIENT as usize));
        let transfer = claim(&pool, Work::Inference).unwrap();
        assert!(claim(&pool, Work::Inference).is_err());
        let query = claim(&pool, Work::Dashboard).unwrap();
        let background = claim(&pool, Work::Background).unwrap();
        assert_eq!(pool.available_permits(), 0);
        drop(transfer);
        assert!(claim(&pool, Work::Password).is_err());
        drop((query, background));
        let maintenance = claim(&pool, Work::Maintenance).unwrap();
        assert!(claim(&pool, Work::Inference).is_err());
        drop(maintenance);
        assert_eq!(pool.available_permits(), TRANSIENT as usize);
    }
}
