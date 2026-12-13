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
fn number(name: &str) -> i64 {
    read(&format!("/sys/fs/cgroup/{name}"))
        .trim()
        .parse()
        .unwrap_or(-1)
}

pub(super) fn start() {
    let Ok(pid) = env::var("SERVER_PID") else {
        return;
    };
    let path = env::var("SAMPLES").unwrap();
    let mut out = fs::File::create_new(path).unwrap();
    let interval = env::var("SAMPLE_MS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(20u64);
    let t = Instant::now();
    thread::spawn(move || {
        writeln!(out,"ms,avail,rss,anon,file,hwm,threads,cpu_ticks,cg_bytes,cg_swap_bytes,cg_oom_kill,cg_full_us,swap_free,process_swap_kib,fd_count,ticks_per_sec,interval_ms").unwrap();
        // Linux exposes /proc/<pid>/stat in USER_HZ. Query the actual ABI.
        let ticks_per_sec = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        assert!(ticks_per_sec > 0 && interval > 0);
        loop {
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
            let events = read("/sys/fs/cgroup/memory.events");
            let pressure = read("/sys/fs/cgroup/memory.pressure");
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
            thread::sleep(Duration::from_millis(interval));
        }
    });
}
