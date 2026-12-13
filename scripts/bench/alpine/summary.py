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
    edge = ready[0]["profile"]
    require(type(edge) is bool and ready[0] == events[0], "invalid profile or readiness")
    require(all(type(e.get("ms", 0)) is int and e.get("ms", 0) >= 0 for e in events),
            "invalid elapsed time")
    require(all(type(end[k]) is int and end[k] >= 0 for k in ("before", "after", "upstream")),
            "invalid verification counts")
    require(sum(e["stage"] == "login" for e in events) == 1, "login check missing")
    require(all(type(e["bytes"]) is int and e["bytes"] > 0 for e in posts), "invalid body size")
    for event in posts:
        too_large = edge and event["bytes"] > 1048576
        require(too_large == (event["code"] == 413), "wrong body-limit result")
        if event["code"] == 503:
            require(edge and event["bytes"] <= 1048576, "unplanned capacity rejection")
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
    return {
        "profile": "alpine-128" if edge else "default",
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


def summarize_samples(rows, ready_ms, legacy_ticks=None):
    require(len(rows) > 1, "missing process telemetry")
    hz = rows[0].get("ticks_per_sec", legacy_ticks)
    require(hz and hz > 0, "missing USER_HZ")
    require(all(row.get("ticks_per_sec", hz) == hz for row in rows), "USER_HZ changed")
    times = [row["ms"] for row in rows]
    gap = max(b - a for a, b in zip(times, times[1:]))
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
    require(all(a < b for a, b in zip(times, times[1:])), "clock did not advance")
    return {
        "elapsed_ms": elapsed, "samples": len(rows), "gap_max_ms": gap,
        "missing_telemetry": gap > max(100, 2 * interval) or times[0] > max(100, 2 * interval),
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
        item.update(summarize_samples(rows, item["ready_ms"], legacy_ticks))
        result[part] = item
    live, restart = result["live"], result["restart"]
    require(live["profile"] == restart["profile"], "profile changed across restart")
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
