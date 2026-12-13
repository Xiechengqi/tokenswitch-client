//! Linux reports reclaimable file cache in both MemAvailable and cgroup
//! memory.current. Compare working sets, never add these two estimates.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::{Busy, Work, MIB};

pub(crate) fn cgroup_v2_path(mount_root: &Path, cgroup: &str) -> Option<PathBuf> {
    let relative = cgroup.lines().find_map(|line| {
        let mut fields = line.splitn(3, ':');
        let hierarchy = fields.next()?;
        let controllers = fields.next()?;
        let path = fields.next()?;
        (hierarchy == "0" && controllers.is_empty()).then_some(path)
    })?;
    let mut resolved = mount_root.to_path_buf();
    for component in Path::new(relative).components() {
        match component {
            std::path::Component::RootDir => {}
            std::path::Component::Normal(value) => resolved.push(value),
            _ => return None,
        }
    }
    Some(resolved)
}

fn value(text: &str, name: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        (parts.next()? == name).then(|| parts.next()?.parse().ok())?
    })
}

pub(crate) fn available_bytes() -> Option<u64> {
    value(&fs::read_to_string("/proc/meminfo").ok()?, "MemAvailable:")?.checked_mul(1024)
}

fn full_avg60(data: &str) -> Option<f64> {
    data.lines().find_map(|line| {
        line.strip_prefix("full ")?
            .split_whitespace()
            .find_map(|v| v.strip_prefix("avg60=")?.parse().ok())
    })
}

fn constraints(root: &Path, current: &Path, mut available: u64) -> (u64, f64) {
    let mut pressure = None;
    for dir in current.ancestors().take_while(|dir| dir.starts_with(root)) {
        // Prefer the process scope. Global host PSI can include other VPSs.
        if pressure.is_none() {
            pressure = fs::read_to_string(dir.join("memory.pressure"))
                .ok()
                .and_then(|v| full_avg60(&v));
        }
        let Ok(limit) = fs::read_to_string(dir.join("memory.max")) else {
            continue;
        };
        if limit.trim() == "max" {
            continue;
        }
        let read = |name: &str| fs::read_to_string(dir.join(name)).ok();
        let used = read("memory.current").and_then(|v| v.trim().parse::<u64>().ok());
        let (Ok(limit), Some(used)) = (limit.trim().parse::<u64>(), used) else {
            return (0, 0.0);
        };
        let inactive = read("memory.stat")
            .and_then(|v| value(&v, "inactive_file"))
            .filter(|n| *n <= used)
            .unwrap_or_default();
        available = available.min(limit.saturating_sub(used - inactive));
    }
    (available, pressure.unwrap_or_default())
}

fn enough(work: Work, free: u64, full: f64, was_low: bool) -> bool {
    // Retain 16 MiB after the estimated new allocation. During a sustained
    // stall increase the reserve. Recently low workers have a recovery margin.
    let reserve = 16 + work.units() + if full > 1.0 { 8 } else { 0 } + if was_low { 4 } else { 0 };
    free >= reserve as u64 * MIB as u64
}

// A brief dip can leave a 128 MiB machine permanently between the admission
// and recovery thresholds. Only an actual shortfall renews this extra margin.
fn admit(
    last_shortfall: &mut Option<Instant>,
    now: Instant,
    work: Work,
    free: u64,
    full: f64,
) -> bool {
    if !enough(work, free, full, false) {
        *last_shortfall = Some(now);
        return false;
    }
    let recovering = last_shortfall.is_some_and(|since| {
        full > 1.0 || now.saturating_duration_since(since) < Duration::from_secs(60)
    });
    if recovering && !enough(work, free, full, true) {
        return false;
    }
    *last_shortfall = None;
    true
}

pub(super) fn check(work: Work) -> Result<(), Busy> {
    static LAST_SHORTFALL: [Mutex<Option<Instant>>; Work::Control as usize + 1] =
        [const { Mutex::new(None) }; Work::Control as usize + 1];
    let root = Path::new("/sys/fs/cgroup");
    let current = fs::read_to_string("/proc/self/cgroup")
        .ok()
        .and_then(|data| cgroup_v2_path(root, &data))
        .unwrap_or_else(|| root.to_path_buf());
    let (free, full) = constraints(root, &current, available_bytes().unwrap_or_default());
    let allowed = {
        let mut last = LAST_SHORTFALL[work as usize]
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        admit(&mut last, Instant::now(), work, free, full)
    };
    metrics::gauge!("tokenswitch_edge_headroom_bytes").set(free as f64);
    metrics::gauge!("tokenswitch_edge_memory_full_avg60").set(full);
    metrics::gauge!("tokenswitch_edge_low_memory", "work" => work.name())
        .set(u8::from(!allowed) as f64);
    if !allowed {
        metrics::counter!("tokenswitch_edge_pressure_deferrals_total","work" => work.name())
            .increment(1);
        return Err(Busy);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserve_tracks_work_and_hysteresis() {
        let mb = MIB as u64;
        assert!(!enough(Work::Inference, 28 * mb - 1, 0., false));
        assert!(enough(Work::Inference, 28 * mb, 0., false));
        assert!(!enough(Work::Inference, 28 * mb, 0., true));
        assert!(!enough(Work::Password, 36 * mb, 1.1, false));
        assert!(enough(Work::Password, 48 * mb, 1.1, true));
        assert_eq!(value("MemAvailable: 456 kB", "MemAvailable:"), Some(456));
    }

    #[test]
    fn retries_with_enough_memory_do_not_extend_recovery_forever() {
        let mut last = None;
        let start = Instant::now();
        let mut attempt = |seconds: u64, mib: u64, full: f64| {
            admit(
                &mut last,
                start + Duration::from_secs(seconds),
                Work::Password,
                mib * MIB as u64,
                full,
            )
        };
        assert!(!attempt(0, 35, 0.0));
        assert!(!attempt(59, 39, 0.0));
        assert!(attempt(60, 36, 0.0));
        assert!(!attempt(61, 35, 0.0));
        assert!(!attempt(120, 35, 0.0));
        assert!(!attempt(121, 39, 0.0));
        assert!(attempt(122, 40, 0.0));
        assert!(attempt(123, 36, 0.0));
    }

    #[test]
    fn elapsed_time_never_waives_the_real_budget_or_sustained_stall_margin() {
        let start = Instant::now();
        let mut last = Some(start);
        let later = start + Duration::from_secs(600);
        let mb = MIB as u64;
        assert!(!admit(&mut last, later, Work::Password, 47 * mb, 1.1));
        assert!(admit(&mut last, later, Work::Password, 48 * mb, 1.1));
        assert!(!admit(
            &mut last,
            later,
            Work::Maintenance,
            36 * mb - 1,
            0.0
        ));
        let later = later + Duration::from_secs(600);
        assert!(!admit(
            &mut last,
            later,
            Work::Maintenance,
            36 * mb - 1,
            0.0
        ));
        assert!(!admit(
            &mut last,
            later,
            Work::Maintenance,
            44 * mb - 1,
            1.1
        ));
    }

    #[test]
    fn ancestor_clamps_working_set_and_uses_local_psi() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let child = root.join("child");
        fs::create_dir_all(&child).unwrap();
        fs::write(root.join("memory.max"), "100").unwrap();
        fs::write(root.join("memory.current"), "90").unwrap();
        fs::write(root.join("memory.stat"), "inactive_file 40").unwrap();
        fs::write(root.join("memory.pressure"), "full avg60=8.0").unwrap();
        fs::write(
            child.join("memory.pressure"),
            "some avg60=23\nfull avg10=9 avg60=0.1",
        )
        .unwrap();
        fs::write(child.join("memory.max"), "max").unwrap();
        assert_eq!(constraints(&root, &child, 80), (50, 0.1));
        fs::remove_file(root.join("memory.current")).unwrap();
        assert_eq!(constraints(&root, &child, 80).0, 0);
        fs::remove_dir_all(root).unwrap();
    }
}
