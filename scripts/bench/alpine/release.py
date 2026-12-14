"""Check independently collected Alpine acceptance reports, never short probes alone.

A report is a reviewed aggregate. Its attachment digest binds it to the raw
measurements. The check does not authenticate the reviewer or measure uptime.
"""
import argparse
from hashlib import sha256
import json
from math import isfinite
from pathlib import Path
import re
import sys

from summary import require

DAY = 86400
DURATIONS = {"idle": DAY, "mixed": DAY, "week": 7 * DAY, "window": 33 * DAY}
ZERO = ("oom_kills", "unexpected_exits", "hangs", "duplicate_dispatches",
        "false_successes", "lost_usage", "duplicate_usage", "unmatched_acks",
        "monitor_gaps", "unexplained_retries", "swap_in_bytes", "swap_out_bytes")
CEILINGS = {"full_60s_max_pct": 1, "full_day_max_pct": 0.5, "control_p95_ms": 500,
            "idle_growth_kib_per_day": 256}


def number(report, key):
    value = report[key]
    require(type(value) in (int, float) and isfinite(value) and value >= 0, key)
    return value


def count(report, key):
    value = number(report, key)
    require(type(value) is int, key)
    return value


def limits(report, thresholds):
    for key, maximum in thresholds.items():
        require(number(report, key) <= maximum, key)


def stage_result(stage, report):
    start = count(report, "start_s")
    stop = count(report, "end_s")
    require(stop - start >= DURATIONS[stage], f"{stage} duration")
    require(count(report, "observed_s") >= stop - start, "incomplete coverage")
    for key in ZERO:
        require(count(report, key) == 0, key)
    limits(report, CEILINGS)
    require(number(report, "available_min_kib") >= 16384, "headroom")
    require(number(report, "disk_days_after_reserve") >= 7, "disk")
    for key in ("stable_resources", "wal_reclaimed", "all_backups_verified"):
        require(report[key] is True, key)
    if stage == "idle":
        limits(report, {"idle_cpu_pct": 2})
    else:
        attempts = count(report, "normal_attempts")
        successes = count(report, "normal_successes")
        require(0 < successes <= attempts and successes * 1000 >= attempts * 999, "success ratio")
        require(successes == count(report, "upstream_successes") == count(report, "metered")
                == count(report, "acknowledged"), "reconciliation")
        limits(report, {"extra_ttft_p95_ms": 250})
    if stage == "mixed":
        require(count(report, "verified_backups") >= 2 and report["mixed_scenarios"] is True,
                "mixed workload")
    if stage in ("week", "window"):
        limits(report, {"growth_7d_kib": 2048})
        require(count(report, "min_daily_attempts") >= 200 and attempts >= 200 * (DURATIONS[stage] // DAY),
                "daily workload")
    if stage == "week":
        require(report["fault_recovery_verified"] is True, "fault recovery")
    if stage == "window":
        limits(report, {"growth_30d_kib": 4096})
        require(report["retention_verified"] is True, "32-day retention")
        require(count(report, "continuous_s") <= stop - start, "continuous uptime")


def check(report):
    require(re.fullmatch("[0-9a-f]{64}", report["binary_sha256"]), "binary digest")
    require(report.get("resource_policy") == "adaptive" and "profile" not in report, "resource policy")
    require(report["apps"] and set(report["apps"]) <= {"claude", "codex", "gemini"}, "App scope")
    identities, uninterrupted, recovery = set(), set(), set()
    for machine in report["environments"]:
        name = machine["environment"]
        require(isinstance(name, str) and name.strip() and name not in identities, "environment")
        identities.add(name)
        require(machine["os"].startswith("Alpine ") and count(machine, "cores") == 1
                and 0 < count(machine, "ram_mib") <= 128 and count(machine, "disk_mib") > 0, "VPS")
        for key in ("router_ssh_tls", "provider_refresh", "price_activated",
                    "short_matrix", "reconciled_after_restore"):
            require(machine[key] is True, key)
        limits(machine, {"rate_cpu_pct": 40, "rate_cpu_5min_max_pct": 70,
                         "ready_6000_max_ms": 5000, "trade_6000_max_ms": 30000})
        # Exactly one success per scheduled second. Catch-up bursts can
        # reproduce the aggregate count without covering all time slots.
        require(count(machine, "rate_successes") == count(machine, "rate_seconds") >= 900
                and count(machine, "rate_missed_slots") == 0, "rate workload")
        require(count(machine, "rate_monitor_gaps") == 0, "rate telemetry")
        for stage in DURATIONS:
            stage_result(stage, machine[stage])
        window = machine["window"]
        if window["continuous_s"] >= 30 * DAY:
            uninterrupted.add(name)
        if window["restart_restore_upgrade"] is True:
            recovery.add(name)
    require(len(identities) >= 2, "two independent environments")
    require(any(a != b for a in uninterrupted for b in recovery), "separate recovery and uptime runs")


def file_digest(path):
    digest = sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def verify_file(path, binary):
    report = json.loads(path.read_text())
    check(report)
    require(binary.is_file() and binary.stat().st_size and file_digest(binary) == report["binary_sha256"],
            "candidate binary digest")
    for machine in report["environments"]:
        evidence = (path.parent / machine["raw_file"]).resolve(strict=True)
        require(evidence.is_relative_to(path.parent.resolve()) and evidence.is_file()
                and evidence.stat().st_size, "missing raw evidence")
        require(file_digest(evidence) == machine["raw_sha256"], "raw evidence digest")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    try:
        verify_file(args.manifest, args.binary)
    except (KeyError, ValueError, TypeError, AttributeError, OSError, OverflowError) as exc:
        sys.exit(f"Alpine acceptance incomplete or failed ({exc})")
    print("Alpine acceptance report meets the declared thresholds")
