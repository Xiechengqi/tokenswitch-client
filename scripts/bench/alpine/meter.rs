use std::{
    env, fs,
    io::Write,
    thread,
    time::{Duration, Instant},
};

fn field(s: &str, k: &str) -> i64 {
    s.lines()
        .find_map(|l| l.strip_prefix(k)?.split_whitespace().next()?.parse().ok())
        .unwrap_or(-1)
}
fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default()
}
// Measure the process's actual unified hierarchy, including when the
// probe is run in a systemd scope. Missing counters stay unknown.
fn group(pid: &str) -> Option<std::path::PathBuf> {
    let membership = read(&format!("/proc/{pid}/cgroup"));
    let relative = membership
        .lines()
        .find_map(|line| line.strip_prefix("0::/"))?;
    let mut root = std::path::PathBuf::from("/sys/fs/cgroup");
    for component in std::path::Path::new(relative).components() {
        let std::path::Component::Normal(name) = component else {
            return None;
        };
        root.push(name);
    }
    Some(root)
}

// Samples are stored in whole milliseconds. When reading counters
// exhausts the interval, a zero sleep can produce two equal timestamps.
// Keep the real elapsed time, including overruns and scheduler delays.
fn sample_pause(interval_ms: u64, elapsed: Duration) -> Duration {
    Duration::from_millis(interval_ms)
        .saturating_sub(elapsed)
        .max(Duration::from_millis(1))
}

pub(super) fn start(t: Instant) {
    let Ok(pid) = env::var("SERVER_PID") else {
        return;
    };
    let path = env::var("SAMPLES").unwrap();
    let mut out = fs::File::create_new(path).unwrap();
    let interval = env::var("SAMPLE_MS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20u64);
    thread::spawn(move || {
        writeln!(out,"ms,avail,rss,anon,file,hwm,threads,cpu_ticks,cg_bytes,cg_swap_bytes,cg_oom_kill,cg_full_us,swap_free,process_swap_kib,fd_count,ticks_per_sec,interval_ms").unwrap();
        // Linux exposes /proc/<pid>/stat in USER_HZ. Query the actual ABI.
        let ticks_per_sec = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        assert!(ticks_per_sec > 0 && interval > 0);
        let cgroup = group(&pid);
        let counter = |name: &str| {
            cgroup
                .as_ref()
                .and_then(|dir| fs::read_to_string(dir.join(name)).ok())
                .unwrap_or_default()
        };
        let number = |name| counter(name).trim().parse::<i64>().unwrap_or(-1);
        loop {
            let tick = Instant::now();
            let status = read(&format!("/proc/{pid}/status"));
            if status.is_empty() {
                break;
            }
            let stat = read(&format!("/proc/{pid}/stat"));
            let Some((_, counters)) = stat.rsplit_once(") ") else {
                break;
            };
            let mut fields = counters.split_whitespace().skip(11);
            let cpu = fields
                .next()
                .and_then(|n| n.parse::<i64>().ok())
                .zip(fields.next().and_then(|n| n.parse::<i64>().ok()))
                .map_or(-1, |(u, s)| u + s);
            let fds = fs::read_dir(format!("/proc/{pid}/fd"))
                .map_or(-1, |entries| entries.count() as i64);
            let mem = read("/proc/meminfo");
            let events = counter("memory.events");
            let pressure = counter("memory.pressure");
            let full = pressure
                .lines()
                .find(|l| l.starts_with("full "))
                .and_then(|l| l.split_once("total="))
                .and_then(|(_, t)| t.parse::<i64>().ok())
                .unwrap_or(-1);
            let row = format!(
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
                t.elapsed().as_millis(),
                field(&mem, "MemAvailable:"),
                field(&status, "VmRSS:"),
                field(&status, "RssAnon:"),
                field(&status, "RssFile:"),
                field(&status, "VmHWM:"),
                field(&status, "Threads:"),
                cpu,
                number("memory.current"),
                number("memory.swap.current"),
                field(&events, "oom_kill "),
                full,
                field(&mem, "SwapFree:"),
                field(&status, "VmSwap:"),
                fds,
                ticks_per_sec,
                interval
            );
            out.write_all(row.as_bytes()).unwrap();
            // Count the cost of reading counters in this interval. A slow
            // iteration must leave a real timestamp gap, never a backfill.
            thread::sleep(sample_pause(interval, tick.elapsed()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{sample_pause, Duration};

    #[test]
    fn sample_pause_keeps_distinct_millisecond_ticks_after_slow_reads() {
        let ms = Duration::from_millis;
        assert_eq!(sample_pause(20, ms(3)), ms(17));
        assert_eq!(sample_pause(20, Duration::from_micros(19_999)), ms(1));
        assert_eq!(sample_pause(20, ms(20)), ms(1));
        assert_eq!(sample_pause(20, ms(125)), ms(1));
        assert_eq!(sample_pause(1, ms(1)), ms(1));
    }
}
