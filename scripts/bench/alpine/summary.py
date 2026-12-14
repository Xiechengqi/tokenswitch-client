"""Check the short Alpine runs. The output does not certify a minimum VPS size."""
import argparse
import csv
import json
import re
from pathlib import Path
from statistics import median


def require(value, message):
    if not value:
        raise ValueError(message)


def delta(values):
    if any(n < 0 for n in values):
        return None
    require(all(a <= b for a, b in zip(values, values[1:])), "counter reset")
    return values[-1] - values[0]


def rate_summary(events, posts):
    plans = [e for e in events if e["stage"] == "rate_plan"]
    sent = [e for e in events if e["stage"] == "rate_sent"]
    if not plans and not sent:
        return None  # Non-rate probes and historical runs without dispatch times.
    require(len(plans) == 1, "missing or duplicate rate plan")
    slots, interval = plans[0]["slots"], plans[0]["interval_ms"]
    require(all(type(v) is int and v > 0 for v in (slots, interval)), "invalid rate plan")
    require(len(sent) == len(posts) == slots, "incomplete rate telemetry")
    step = interval * 1000
    previous = last_slot = -1
    covered = extra = late = lag = 0
    for index, event in enumerate(sent):
        start = event["start_us"]
        require(type(event["index"]) is int and event["index"] == index, "invalid rate index")
        require(type(start) is int and start >= previous and start >= index * step,
                "invalid rate timestamp")
        slot = start // step
        if slot >= slots:
            late += 1
        elif slot == last_slot:
            extra += 1
        else:
            covered += 1
        lag = max(lag, start - index * step)
        previous, last_slot = start, slot
    return {
        "slots": slots, "interval_ms": interval, "sent": len(sent),
        "missed_slots": slots - covered, "extra_in_slots": extra,
        "after_window": late, "max_start_lag_ms": lag / 1000,
    }


def reconcile(events):
    verified = [event for event in events if event["stage"] == "verified"]
    require(len(verified) == 1 and events[-1] == verified[0], "missing final verification")
    end = verified[0]
    posts = [e for e in events if e["stage"] == "post"]
    good = [e for e in posts if e["code"] == 200]
    require(len(good) == end["upstream"] == end["after"] - end["before"],
            "upstream, client and usage totals disagree")
    require(all(p["code"] in (200, 413, 503) for p in posts), "unexpected status")
    ready = [e for e in events if e["stage"] == "ready"]
    require(len(ready) == 1, "missing startup or unexpected restart")
    start = ready[0]
    require(start == events[0], "invalid readiness order")
    if "resource_policy" in start:
        require(start["resource_policy"] == "adaptive" and "profile" not in start, "resource policy")
        limits = {k: start[k] for k in ("memory_bytes", "workers", "inflight", "body_bytes")}
        require(all(type(v) is int and v > 0 for v in limits.values()), "invalid ceilings")
        policy = "adaptive"
        body = limits["body_bytes"]
        single = limits["inflight"] == 1
    else:
        # Historical short measurements remain readable, never release evidence.
        require(type(start["profile"]) is bool, "invalid legacy profile")
        single = start["profile"]
        limits = {}
        policy = "legacy-alpine-128" if single else "legacy-default"
        body = 1048576 if single else None
    require(all(type(e.get("ms", 0)) is int and e.get("ms", 0) >= 0 for e in events),
            "invalid elapsed time")
    require(all(type(end[k]) is int and end[k] >= 0 for k in ("before", "after", "upstream")),
            "invalid verification counts")
    require(sum(e["stage"] == "login" for e in events) == 1, "login check missing")
    require(all(type(e["bytes"]) is int and e["bytes"] > 0 for e in posts), "invalid body size")
    for event in posts:
        too_large = body is not None and event["bytes"] > body
        require(too_large == (event["code"] == 413), "wrong body-limit result")
        if event["code"] == 503:
            require(single and event["bytes"] <= body, "unplanned capacity rejection")
    busy = [e for e in events if e["stage"] == "busy_login"]
    if busy:
        require(len(busy) == 2 and all(e["code"] == 503 and e["ms"] < 2000 for e in busy),
                "login overload did not resolve within 2 seconds")
    pages = [e["sha256"] for e in events if e["stage"] == "page"]
    panels = [e for e in events if e["stage"] == "dashboard"]
    require(len(panels) >= 2 and panels[0]["rows"] == end["before"]
            and panels[-1]["rows"] == end["after"], "dashboard count mismatch")
    if pages:
        require(len(pages) == len(panels) and all(re.fullmatch("[0-9a-f]{64}", p) for p in pages),
                "incomplete request ID digests")
    if busy:
        require(sum(e["stage"] == "control" for e in events) == 8, "incomplete login controls")
    rate = rate_summary(events, posts)
    return {
        **({"rate": rate} if rate is not None else {}),
        "resource_policy": policy, "limits": limits,
        "before": end["before"], "after": end["after"], "ok": len(good),
        "upstream": end["upstream"], "ready_ms": ready[0]["ms"],
        "login_ms": next(e["ms"] for e in events if e["stage"] == "login"),
        "dashboard_ms": [e["ms"] for e in panels],
        "control_ms": [e["ms"] for e in events if e["stage"] == "control"],
        "busy_login_ms": [e["ms"] for e in busy],
        "413": sum(e["code"] == 413 for e in posts),
        "503": sum(e["code"] == 503 for e in posts),
        "rejection_max_ms": max((e["ms"] for e in posts if e["code"] != 200), default=None),
        "first_page": pages[0] if pages else None,
        "last_page": pages[-1] if pages else None,
    }


def window_max(rows, name, window_ms, scale):
    """Largest full trailing window. Never extrapolate a short run."""
    if any(row[name] < 0 for row in rows):
        return None
    peak = None
    left = 0
    for right, row in enumerate(rows):
        if row["ms"] - rows[left]["ms"] < window_ms:
            continue
        while left + 1 < right and row["ms"] - rows[left + 1]["ms"] >= window_ms:
            left += 1
        value = (row[name] - rows[left][name]) * scale / (row["ms"] - rows[left]["ms"])
        peak = value if peak is None else max(value, peak)
    return round(peak, 4) if peak is not None else None


def summarize_samples(rows, ready_ms, legacy_ticks=None, *, probe_elapsed_ms=None):
    require(len(rows) > 1, "missing process telemetry")
    hz = rows[0].get("ticks_per_sec", legacy_ticks)
    require(hz and hz > 0, "missing USER_HZ")
    require(all(row.get("ticks_per_sec", hz) == hz for row in rows), "USER_HZ changed")
    times = [row["ms"] for row in rows]
    elapsed = delta(times)
    require(elapsed and elapsed > 0, "invalid clock")
    avail = [r["avail"] for r in rows]
    require(min(avail) >= 0, "MemAvailable unavailable")
    anon = [r["anon"] for r in rows]
    idle = [r["anon"] for r in rows if ready_ms + 150 <= r["ms"] < ready_ms + 430]
    ticks = delta([r["cpu_ticks"] for r in rows])
    require(ticks is not None, "missing process CPU sample")
    oom = delta([r["cg_oom_kill"] for r in rows])
    require(oom in (None, 0), "cgroup OOM kill")
    psi = delta([r["cg_full_us"] for r in rows])
    swap = [r.get("process_swap_kib", -1) for r in rows]
    group_swap = [r["cg_swap_bytes"] for r in rows]
    interval = rows[0].get("interval_ms", 20)
    require(interval > 0 and all(r.get("interval_ms", interval) == interval for r in rows),
            "invalid sampling interval")
    require(times[0] >= 0 and all(a < b for a, b in zip(times, times[1:])), "clock did not advance")
    # The sampler and the final probe event share a monotonic origin.
    # Historical probes cannot establish whether the last samples were lost.
    threshold = max(100, 2 * interval)
    gap = times[0]
    gaps = int(gap > threshold)
    for a, b in zip(times, times[1:]):
        gap = max(gap, b - a)
        gaps += int(b - a > threshold)
    if probe_elapsed_ms is not None:
        require(type(probe_elapsed_ms) is int and probe_elapsed_ms >= 0
                and times[-1] <= probe_elapsed_ms + threshold, "invalid probe end time")
        tail = probe_elapsed_ms - times[-1]
        gap = max(gap, tail)
        gaps += int(tail > threshold)
    return {
        "elapsed_ms": elapsed, "samples": len(rows), "gap_max_ms": gap,
        "missing_telemetry": gaps > 0,
        "monitor_gaps": gaps if probe_elapsed_ms is not None else None,
        "anon_peak_kib": max(anon), "idle_anon_kib": median(idle) if idle else None,
        "hwm_kib": max(r["hwm"] for r in rows), "available_min_kib": min(avail),
        "cpu_ms": round(1000 * ticks / hz, 2), "cpu_pct": round(100000 * ticks / hz / elapsed, 3),
        "cg_oom_kill_delta": oom, "cg_full_pct": round(psi / (10 * elapsed), 4) if psi is not None else None,
        "cpu_5min_max_pct": window_max(rows, "cpu_ticks", 300000, 100000 / hz),
        "full_60s_max_pct": window_max(rows, "cg_full_us", 60000, 0.1),
        "cg_swap_change_bytes": group_swap[-1] - group_swap[0] if min(group_swap) >= 0 else None,
        "client_swap_peak_kib": max(swap) if min(swap) >= 0 else None,
        "fd_first": rows[0].get("fd_count"), "fd_last": rows[-1].get("fd_count"),
    }


def run(directory, legacy_ticks=None):
    result = {}
    for part in ("live", "restart"):
        with (directory / (part + ".jsonl")).open() as fp:
            events = [json.loads(line) for line in fp]
        item = reconcile(events)
        with (directory / (part + ".csv")).open() as fp:
            rows = [{key: int(val) for key, val in row.items()} for row in csv.DictReader(fp)]
        item.update(summarize_samples(rows, item["ready_ms"], legacy_ticks,
                                      probe_elapsed_ms=events[-1].get("probe_elapsed_ms")))
        result[part] = item
    live, restart = result["live"], result["restart"]
    require(live["resource_policy"] == restart["resource_policy"]
            and live["limits"] == restart["limits"], "resource policy changed across restart")
    require(live["after"] == restart["before"] == restart["after"], "restart lost a revision")
    require(live["last_page"] == restart["first_page"], "request IDs changed on restart")
    require(live["last_page"] is not None or (legacy_ticks and "ticks_per_sec" not in rows[0]),
            "missing request ID check")
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("--legacy-ticks", type=int, help="only for pre-USER_HZ measurements")
    args = parser.parse_args()
    files = [path for pattern in ("live.jsonl", "live.csv", "restart.jsonl", "restart.csv")
             for path in args.root.rglob(pattern)]
    require(files, "no Alpine measurements")
    runs = {}
    errors = {}
    for directory in sorted({path.parent for path in files}):
        name = str(directory.relative_to(args.root))
        try:
            runs[name] = run(directory, args.legacy_ticks)
        except (KeyError, ValueError, StopIteration, OSError, TypeError) as err:
            errors[name] = str(err) or type(err).__name__
    print(json.dumps({"runs": runs, "errors": errors}, indent=2))
    raise SystemExit(1 if errors else 0)


if __name__ == "__main__":
    main()
