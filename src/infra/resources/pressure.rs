//! Read-only Linux pressure sensors. File cache is counted once, within the
//! scope where the limit applies. Never sum the host and cgroup headrooms.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::MIB;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Sample {
    pub memory: Option<u64>,
    pub available: Option<u64>,
    pub cpus: Option<usize>,
    pub full: f64,
    pub io: f64,
    pub cpu: f64,
}

fn lower<T: Ord>(slot: &mut Option<T>, value: T) {
    if slot.as_ref().is_none_or(|old| value < *old) {
        *slot = Some(value);
    }
}

fn value(text: &str, name: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        (parts.next()? == name).then(|| parts.next()?.parse().ok())?
    })
}

fn group_path(root: &Path, cgroup: &str, controller: &str) -> Option<PathBuf> {
    let path = cgroup.lines().find_map(|line| {
        let mut fields = line.splitn(3, ':');
        let hierarchy = fields.next()?;
        let controllers = fields.next()?;
        let path = fields.next()?;
        let matches = if controller.is_empty() {
            hierarchy == "0" && controllers.is_empty()
        } else {
            controllers.split(',').any(|entry| entry == controller)
        };
        matches.then_some(path)
    })?;
    let mut resolved = root.to_path_buf();
    for component in Path::new(path).components() {
        match component {
            std::path::Component::RootDir => {}
            std::path::Component::Normal(value) => resolved.push(value),
            _ => return None,
        }
    }
    Some(resolved)
}

pub(crate) fn cgroup_v2_path(root: &Path, cgroup: &str) -> Option<PathBuf> {
    group_path(root, cgroup, "")
}

fn psi(path: &Path, kind: &str, metric: &str) -> Option<f64> {
    let data = fs::read_to_string(path).ok()?;
    data.lines().find_map(|line| {
        line.strip_prefix(kind)?
            .split_whitespace()
            .find_map(|field| field.strip_prefix(metric)?.parse::<f64>().ok())
            .filter(|v| (0.0..=100.0).contains(v))
    })
}

fn number(dir: &Path, name: &str) -> Option<u64> {
    fs::read_to_string(dir.join(name)).ok()?.trim().parse().ok()
}

// Root cgroups and systems without a memory controller legitimately omit
// these files. Do not interpret inaccessible or malformed limits as "max".
fn memory_limit(dir: &Path, name: &str) -> Option<u64> {
    match fs::read_to_string(dir.join(name)) {
        Ok(s) if s.trim() == "max" => None,
        Ok(s) => Some(s.trim().parse().unwrap_or(0)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(0),
    }
}

// Never mix a hierarchy's inactive pages with just the leaf's dirty pages.
// A partial sample cannot establish that any of the pages are clean.
fn clean_inactive(stat: &str, used: u64, legacy: bool) -> Option<u64> {
    let (inactive, dirty, writeback) = if !legacy {
        ("inactive_file", "file_dirty", "file_writeback")
    } else if stat.lines().any(|line| line.starts_with("total_")) {
        ("total_inactive_file", "total_dirty", "total_writeback")
    } else {
        ("inactive_file", "dirty", "writeback")
    };
    Some(
        value(stat, inactive)
            .filter(|n| *n <= used)?
            .saturating_sub(value(stat, dirty)?)
            .saturating_sub(value(stat, writeback)?),
    )
}

impl Sample {
    fn memory_group(&mut self, dir: &Path, legacy: bool) {
        let (limit, usage) = if legacy {
            (
                memory_limit(dir, "memory.limit_in_bytes").filter(|n| *n < 1 << 60),
                "memory.usage_in_bytes",
            )
        } else {
            // memory.high can cause direct reclaim well before memory.max.
            let hard = memory_limit(dir, "memory.max");
            let high = memory_limit(dir, "memory.high");
            (hard.into_iter().chain(high).min(), "memory.current")
        };
        let Some(limit) = limit else { return };
        lower(&mut self.memory, limit);
        let Some(used) = number(dir, usage) else {
            lower(&mut self.available, 0);
            return;
        };
        let reclaimable = fs::read_to_string(dir.join("memory.stat"))
            .ok()
            .and_then(|stat| clean_inactive(&stat, used, legacy))
            .unwrap_or_default();
        lower(
            &mut self.available,
            limit.saturating_sub(used - reclaimable),
        );
    }

    fn cpu_group(&mut self, dir: &Path, legacy: bool) {
        let (quota, period) = if legacy {
            (
                number(dir, "cpu.cfs_quota_us"),
                number(dir, "cpu.cfs_period_us"),
            )
        } else {
            let Ok(raw) = fs::read_to_string(dir.join("cpu.max")) else {
                return;
            };
            let mut fields = raw.split_whitespace();
            (
                fields.next().and_then(|v| v.parse().ok()),
                fields.next().and_then(|v| v.parse().ok()),
            )
        };
        if let (Some(quota), Some(period)) = (quota, period) {
            if quota > 0 && period > 0 {
                lower(
                    &mut self.cpus,
                    usize::try_from(quota.div_ceil(period)).unwrap_or(usize::MAX),
                );
            }
        }
    }

    fn read(procfs: &Path, root: &Path, parallelism: usize) -> Self {
        let mem = fs::read_to_string(procfs.join("meminfo")).unwrap_or_default();
        let mut sample = Sample {
            cpus: Some(parallelism),
            memory: value(&mem, "MemTotal:").and_then(|n| n.checked_mul(1024)),
            available: value(&mem, "MemAvailable:")
                .or_else(|| value(&mem, "MemFree:"))
                .and_then(|n| n.checked_mul(1024)),
            ..Default::default()
        };
        let groups = fs::read_to_string(procfs.join("self/cgroup")).unwrap_or_default();
        let current = cgroup_v2_path(root, &groups).unwrap_or_else(|| root.to_path_buf());
        let (mut full, mut io, mut cpu) = (None, None, None);
        for dir in current.ancestors().take_while(|dir| dir.starts_with(root)) {
            full = full.or_else(|| psi(&dir.join("memory.pressure"), "full ", "avg60="));
            io = io.or_else(|| psi(&dir.join("io.pressure"), "full ", "avg10="));
            cpu = cpu.or_else(|| psi(&dir.join("cpu.pressure"), "some ", "avg10="));
            sample.memory_group(dir, false);
            sample.cpu_group(dir, false);
        }
        for controller in ["memory", "cpu"] {
            let mut base = root.join(controller);
            if controller == "cpu" && !base.exists() {
                base = root.join("cpu,cpuacct");
            }
            if let Some(path) = group_path(&base, &groups, controller) {
                for dir in path.ancestors().take_while(|dir| dir.starts_with(&base)) {
                    if controller == "cpu" {
                        sample.cpu_group(dir, true);
                    } else {
                        sample.memory_group(dir, true);
                    }
                }
            }
        }
        sample.full = full
            .or_else(|| psi(&procfs.join("pressure/memory"), "full ", "avg60="))
            .unwrap_or_default();
        sample.io = io
            .or_else(|| psi(&procfs.join("pressure/io"), "full ", "avg10="))
            .unwrap_or_default();
        sample.cpu = cpu
            .or_else(|| psi(&procfs.join("pressure/cpu"), "some ", "avg10="))
            .unwrap_or_default();
        sample
    }

    pub(super) fn constrained(&self) -> bool {
        self.full > 1.0
            || self.available.is_some_and(|free| {
                free < (32 * MIB) as u64 || self.memory.is_some_and(|total| free < total / 12)
            })
    }
}

// Cache syscall-heavy observations across requests. Password admission can
// explicitly refresh after the previous user has dropped their work permit.
pub(super) fn sample(fresh: bool) -> Sample {
    static LAST: Mutex<Option<(Instant, Sample)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, s)) = *last {
        if !fresh && at.elapsed() < Duration::from_millis(250) {
            return s;
        }
    }
    // A cpuset can shrink independently of cpu.max. Recheck affinity only
    // on a cache miss, and only if admission can use more than one CPU.
    let parallelism = match super::limits::initialized() {
        Some(ceilings) if ceilings.workers == 1 => 1,
        _ => std::thread::available_parallelism().map_or(1, usize::from),
    };
    let s = Sample::read(Path::new("/proc"), Path::new("/sys/fs/cgroup"), parallelism);
    // Publish only changes. The initial sample precedes both the runtime
    // and the metrics recorder, so it must not re-enter limit detection.
    if let Some(ceilings) = super::limits::initialized() {
        let previous = last
            .map(|(_, sample)| ceilings.current(sample))
            .unwrap_or(*ceilings);
        let live = ceilings.current(s);
        if previous.process_bytes != live.process_bytes {
            crate::infra::resident_memory::resize_process_budget(live.process_bytes);
        }
        if previous.memory_mib != live.memory_mib || previous.workers != live.workers {
            super::publish_capacity(&live);
        }
    }
    *last = Some((Instant::now(), s));
    drop(last);
    if let Some(free) = s.available {
        metrics::gauge!("tokenswitch_edge_headroom_bytes").set(free as f64);
    }
    metrics::gauge!("tokenswitch_edge_memory_full_avg60").set(s.full);
    metrics::gauge!("tokenswitch_resource_io_full_avg10").set(s.io);
    metrics::gauge!("tokenswitch_resource_cpu_some_avg10").set(s.cpu);
    s
}

pub(crate) fn available_bytes() -> Option<u64> {
    sample(true).available
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(groups: &str, check: impl FnOnce(&Path, &Path)) {
        let base = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let procfs = base.join("proc");
        let root = base.join("cgroup");
        for path in [procfs.join("self"), procfs.join("pressure"), root.clone()] {
            fs::create_dir_all(path).unwrap();
        }
        fs::write(procfs.join("self/cgroup"), groups).unwrap();
        fs::write(
            procfs.join("meminfo"),
            "MemTotal: 8192 kB\nMemAvailable: 1024 kB\n",
        )
        .unwrap();
        check(&procfs, &root);
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn affinity_and_quota_can_each_limit_live_admission() {
        fixture("0::/tenant\n", |procfs, root| {
            let tenant = root.join("tenant");
            fs::create_dir(&tenant).unwrap();
            fs::write(tenant.join("cpu.max"), "600000 100000").unwrap();
            for cpus in [4, 1, 2, 4, 8] {
                let observed = Sample::read(procfs, root, cpus);
                assert_eq!(observed.cpus, Some(cpus.min(6)));
            }
            fs::write(root.join("cpu.max"), "100000 100000").unwrap();
            assert_eq!(Sample::read(procfs, root, 4).cpus, Some(1));
        });
    }

    #[test]
    fn incomplete_or_inconsistent_file_counters_never_add_headroom() {
        for stat in [
            "inactive_file 40\nfile_dirty 2",
            "inactive_file 40\nfile_dirty bad\nfile_writeback 5",
            "inactive_file 90\nfile_dirty 0\nfile_writeback 0",
        ] {
            assert_eq!(clean_inactive(stat, 60, false), None);
        }
        let local = "inactive_file 40\ndirty 3\nwriteback 5";
        assert_eq!(clean_inactive(local, 60, true), Some(32));
        let mixed = format!("{local}\ntotal_inactive_file 50\ntotal_dirty 7");
        assert_eq!(clean_inactive(&mixed, 60, true), None);
        let total = format!("{mixed}\ntotal_writeback 11");
        assert_eq!(clean_inactive(&total, 60, true), Some(32));
    }

    #[test]
    fn ancestor_clamps_working_set_and_uses_local_psi() {
        fixture("0::/tenant/child\n", |procfs, root| {
            let tenant = root.join("tenant");
            let child = tenant.join("child");
            fs::create_dir_all(&child).unwrap();
            fs::write(tenant.join("memory.max"), "100").unwrap();
            fs::write(tenant.join("memory.high"), "95").unwrap();
            fs::write(tenant.join("memory.current"), "90").unwrap();
            fs::write(
                tenant.join("memory.stat"),
                "inactive_file 40\nfile_dirty 10\nfile_writeback 5",
            )
            .unwrap();
            fs::write(tenant.join("cpu.max"), "50000 100000").unwrap();
            fs::write(tenant.join("memory.pressure"), "full avg60=8.0").unwrap();
            fs::write(
                child.join("memory.pressure"),
                "some avg60=23\nfull avg10=9 avg60=0.1",
            )
            .unwrap();
            fs::write(child.join("memory.max"), "max").unwrap();
            fs::write(child.join("cpu.max"), "250000 100000").unwrap();
            fs::write(procfs.join("pressure/io"), "full avg10=3.25").unwrap();
            let s = Sample::read(procfs, root, 8);
            assert_eq!(
                (s.memory, s.available, s.cpus),
                (Some(95), Some(30), Some(1))
            );
            assert_eq!((s.full, s.io), (0.1, 3.25));
            fs::write(tenant.join("memory.stat"), "inactive_file 999").unwrap();
            assert_eq!(Sample::read(procfs, root, 8).available, Some(5));
            fs::remove_file(tenant.join("memory.current")).unwrap();
            assert_eq!(Sample::read(procfs, root, 8).available, Some(0));
            fs::write(tenant.join("memory.max"), "unreadable").unwrap();
            assert_eq!(Sample::read(procfs, root, 8).memory, Some(0));
        });
    }

    #[test]
    fn legacy_controllers_ignore_unlimited_values_and_account_for_dirty_pages() {
        fixture("2:cpu,cpuacct:/a\n3:memory:/b\n", |procfs, root| {
            let memory = root.join("memory/b");
            let cpu = root.join("cpu,cpuacct/a");
            fs::create_dir_all(&cpu).unwrap();
            fs::create_dir_all(&memory).unwrap();
            fs::write(
                root.join("memory/memory.limit_in_bytes"),
                "9223372036854771712",
            )
            .unwrap();
            fs::write(memory.join("memory.limit_in_bytes"), "80").unwrap();
            fs::write(memory.join("memory.usage_in_bytes"), "60").unwrap();
            fs::write(
                memory.join("memory.stat"),
                "total_inactive_file 40\ntotal_dirty 15\ntotal_writeback 5",
            )
            .unwrap();
            fs::write(cpu.join("cpu.cfs_quota_us"), "150000").unwrap();
            fs::write(cpu.join("cpu.cfs_period_us"), "100000").unwrap();
            let s = Sample::read(procfs, root, 8);
            assert_eq!(
                (s.memory, s.available, s.cpus),
                (Some(80), Some(40), Some(2))
            );
        });
    }

    #[test]
    fn no_controller_uses_physical_memory_and_rejects_path_traversal() {
        fixture("0::/../outside\n", |procfs, root| {
            assert!(cgroup_v2_path(root, "0::/../outside").is_none());
            fs::write(procfs.join("pressure/cpu"), "some avg10=NaN").unwrap();
            let s = Sample::read(procfs, root, 8);
            assert_eq!((s.memory, s.available), (Some(8 << 20), Some(1 << 20)));
            assert_eq!(s.cpu, 0.);
            assert!(s.constrained());
        });
    }
}
