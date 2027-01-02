//! Startup ceilings. These are continuous functions of usable capacity; no
//! distro name, build flag, or benchmark setting is involved.
use super::{pressure, MIB};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default)]
struct Overrides {
    memory_mib: Option<usize>,
    workers: Option<usize>,
    inflight: Option<usize>,
}

fn ceiling(name: &str) -> Result<Option<usize>, String> {
    match std::env::var(name) {
        Err(std::env::VarError::NotPresent) => Ok(None),
        Ok(s) if s.trim().is_empty() => Ok(None),
        v => v
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .filter(|n| *n > 0)
            .map(Some)
            .ok_or_else(|| format!("{name} must be a positive integer")),
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub memory_mib: usize,
    pub workers: usize,
    pub inflight: usize,
    pub transient: u32,
    pub inference_mib: u32,
    pub process_bytes: usize,
    pub request_bytes: usize,
    pub body_bytes: usize,
    pub event_bytes: usize,
    pub bridges: usize,
    pub control: usize,
    pub background: usize,
    pub password_workers: usize,
    pub report_bytes: usize,
    pub reports: usize,
}

/// Client Web has long-lived subscribers as well as short control reads.
/// These are transport ceilings only, never inference or work permissions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WebCapacity {
    pub short: usize,
    pub events: usize,
    pub dedicated: usize,
}

impl WebCapacity {
    pub fn total(self) -> usize {
        1 + self.short + self.events + self.dedicated // one signed probe
    }
}

impl Limits {
    pub fn web_capacity(&self, constrained: bool) -> WebCapacity {
        let extra = if constrained {
            0
        } else {
            (self.control + 4).min(32) - 6
        };
        let events = 2 + (extra + 1) / 4;
        let dedicated = 1 + extra / 4;
        WebCapacity {
            short: 5 + extra - events - dedicated,
            events,
            dedicated,
        }
    }

    fn new(memory_mib: usize, cpus: usize, caps: Overrides) -> Self {
        let memory_mib = memory_mib.min(caps.memory_mib.unwrap_or(usize::MAX)).max(1);
        // Keep an irreducible working set for the OS, executable and Client.
        // A smaller host still has to pass the live headroom checks.
        let spare = memory_mib.saturating_sub(128).min(1 << 20);
        let workers = cpus
            .min(caps.workers.unwrap_or(usize::MAX))
            .min(1 + spare / 96)
            .max(1);
        let transient = (20 + spare * 3 / 8) as u32;
        // Small requests are largely I/O-bound. Charge transport overhead
        // here and proportional body costs below, keeping eight MiB for
        // queries and background work at the nominal small-request limit.
        let inference_mib = 12usize.saturating_sub(spare / 6).max(2);
        let inflight = (1 + spare / 5)
            .min(workers * 16)
            .min((transient as usize - 8) / inference_mib)
            .min(caps.inflight.unwrap_or(usize::MAX));
        let request_mib = (12 + spare / 10).min(1024);
        let body_mib = (1 + spare / 32).min(256);
        let control = (2 + spare / 128).min(32);
        Self {
            memory_mib,
            workers,
            inflight,
            transient,
            inference_mib: inference_mib as u32,
            process_bytes: (24 + spare * 3 / 8).saturating_mul(MIB),
            request_bytes: request_mib * MIB,
            body_bytes: body_mib * MIB,
            event_bytes: (256 + spare * 16).min(128 * 1024) * 1024,
            bridges: (inflight * 2).clamp(2, 512),
            control,
            background: (1 + spare / 192).min(workers).min(8),
            password_workers: (1 + spare / 128).min(workers).min(8),
            report_bytes: (1 + spare / 64).min(64) * MIB,
            // One dashboard plus the two home reports can share a single scan.
            reports: (control * 2).clamp(8, 32),
        }
    }
    // Do not reserve an entire request budget for every tiny prompt. The
    // raw body, decoding and normalization are also individually charged
    // to both logical ledgers as they grow. Unknown lengths use the limit.
    pub(super) fn inference_cost(&self, wire: usize) -> u32 {
        if wire > self.body_bytes {
            return u32::MAX;
        }
        let scaled = (2 + wire.saturating_mul(10) / MIB).min(self.request_bytes / MIB);
        self.inference_mib.max(scaled as u32)
    }

    // The runtime's thread count is fixed. A live quota reduction narrows
    // admissions until the quota recovers, never enlarging startup ceilings.
    pub(super) fn current(&self, observed: pressure::Sample) -> Self {
        let memory = observed.memory.map_or(self.memory_mib, |bytes| {
            usize::try_from(bytes / MIB as u64)
                .unwrap_or(usize::MAX)
                .min(self.memory_mib)
        });
        let cpus = observed.cpus.unwrap_or(self.workers).min(self.workers);
        if memory == self.memory_mib && cpus == self.workers {
            return *self;
        }
        let mut live = Self::new(
            memory,
            cpus,
            Overrides {
                inflight: Some(self.inflight),
                ..Default::default()
            },
        );
        live.process_bytes = live.process_bytes.min(self.process_bytes);
        live
    }

    fn detect() -> Result<Self, String> {
        let caps = Overrides {
            memory_mib: ceiling("TOKENSWITCH_MEMORY_LIMIT_MB")?,
            workers: ceiling("TOKENSWITCH_MAX_WORKERS")?,
            inflight: ceiling("TOKENSWITCH_MAX_INFLIGHT")?,
        };
        let observed = pressure::sample(false);
        let memory = observed
            .memory
            .map(|n| usize::try_from(n / MIB as u64).unwrap_or(usize::MAX))
            .unwrap_or(256);
        let mut result = Self::new(memory, observed.cpus.unwrap_or(1), caps);
        if let Some(mib) = std::env::var("TOKENSWITCH_PROCESS_MEMORY_BUDGET_MB")
            .ok()
            .filter(|raw| !raw.trim().is_empty())
            .map(|raw| raw.trim().parse::<usize>())
            .transpose()
            .map_err(|_| "TOKENSWITCH_PROCESS_MEMORY_BUDGET_MB must be a nonnegative integer")?
            .filter(|n| *n > 0)
        {
            result.process_bytes = result.process_bytes.min(mib.saturating_mul(MIB));
        }
        Ok(result)
    }
}

static LIMITS: OnceLock<Result<Limits, String>> = OnceLock::new();

pub(super) fn initialized() -> Option<&'static Limits> {
    LIMITS.get()?.as_ref().ok()
}

fn detected() -> &'static Result<Limits, String> {
    LIMITS.get_or_init(Limits::detect)
}

pub fn worker_threads() -> anyhow::Result<usize> {
    detected()
        .as_ref()
        .map(|l| l.workers)
        .map_err(|s| anyhow::Error::msg(s.clone()))
}

pub(crate) fn limits() -> &'static Limits {
    detected()
        .as_ref()
        .expect("resource ceilings must be validated before startup")
}

#[cfg(test)]
mod tests {
    #[test]
    fn web_capacity_preserves_work_limits_and_one_probe() {
        for (mib, control, short, events, dedicated) in [
            (128, 2, 2, 2, 1),
            (256, 3, 3, 2, 1),
            (512, 5, 4, 3, 1),
            (1024, 9, 6, 4, 2),
            (2048, 17, 10, 6, 4),
        ] {
            let l = Limits::new(mib, 1, Overrides::default());
            let web = l.web_capacity(false);
            assert_eq!(
                (l.control, web.short, web.events, web.dedicated),
                (control, short, events, dedicated)
            );
            assert_eq!(web.total(), control + 4);
            assert_eq!(l.web_capacity(true).total(), 6);
        }
        assert_eq!(
            Limits::new(65536, 32, Overrides::default())
                .web_capacity(false)
                .total(),
            32
        );
    }

    use super::*;

    #[test]
    fn live_quota_reductions_only_shrink_admission() {
        let base = Limits::new(
            2048,
            8,
            Overrides {
                inflight: Some(24),
                ..Default::default()
            },
        );
        let mut observed = pressure::Sample {
            cpus: Some(1),
            ..Default::default()
        };
        assert_eq!(base.current(observed).inflight, 16);
        observed.memory = Some(100 * MIB as u64);
        let low = base.current(observed);
        assert_eq!((low.workers, low.inflight, low.transient), (1, 1, 20));
        assert_eq!(low.reports, 8);
        observed.memory = Some(8192 * MIB as u64);
        observed.cpus = Some(32);
        let back = base.current(observed);
        assert_eq!(
            (back.memory_mib, back.workers, back.inflight),
            (2048, 8, 24)
        );
    }

    #[test]
    fn live_cpu_affinity_changes_recover_only_to_startup_capacity() {
        let base = Limits::new(2048, 4, Overrides::default());
        for (cpus, workers) in [(4, 4), (1, 1), (2, 2), (4, 4), (6, 4)] {
            let live = base.current(pressure::Sample {
                cpus: Some(cpus),
                ..Default::default()
            });
            assert_eq!((live.workers, live.inflight), (workers, workers * 16));
            assert_eq!(live.process_bytes, base.process_bytes);
        }
    }

    #[test]
    fn small_and_large_prompts_compete_for_the_same_working_bytes() {
        for memory in 80..4096 {
            let l = Limits::new(memory, 8, Overrides::default());
            assert!(l.inflight * l.inference_cost(8192) as usize + 8 <= l.transient as usize);
            assert!(l.inference_cost(l.body_bytes) >= l.inference_cost(MIB));
            assert_eq!(l.inference_cost(usize::MAX), u32::MAX);
        }
        let small = Limits::new(128, 1, Overrides::default());
        assert_eq!(small.inference_cost(8192), 12);
        let larger = Limits::new(210, 1, Overrides::default());
        assert_eq!((larger.inflight, larger.inference_cost(8192)), (16, 2));
        assert_eq!(larger.inference_cost(MIB), 12);
    }

    #[test]
    fn scales_with_capacity_but_never_widens_an_operator_cap() {
        let mut last = None;
        for memory in [96, 128, 256, 512, 1024, 2048, 8192, 65536, usize::MAX] {
            let l = Limits::new(memory, 16, Overrides::default());
            assert!(l.workers <= 16 && l.inflight <= l.workers * 16);
            assert!(l.body_bytes <= l.request_bytes && l.request_bytes <= l.process_bytes);
            if let Some((prev, slots)) = last {
                assert!(prev <= l.process_bytes && slots <= l.inflight);
            }
            last = Some((l.process_bytes, l.inflight));
        }
        let tiny = Limits::new(128, 16, Overrides::default());
        assert_eq!(
            (tiny.workers, tiny.inflight, tiny.bridges, tiny.transient),
            (1, 1, 2, 20)
        );
        assert_eq!(
            (tiny.body_bytes, tiny.request_bytes, tiny.process_bytes),
            (MIB, 12 * MIB, 24 * MIB)
        );
        let capped = Limits::new(
            8192,
            16,
            Overrides {
                memory_mib: Some(512),
                workers: Some(2),
                inflight: Some(3),
            },
        );
        assert_eq!(
            (capped.memory_mib, capped.workers, capped.inflight),
            (512, 2, 3)
        );
        assert_eq!(Limits::new(512, 1, Overrides::default()).workers, 1);
    }
}
