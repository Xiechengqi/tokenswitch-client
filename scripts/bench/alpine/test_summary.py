import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from release import DAY, DURATIONS, ZERO, check, stage_result, verify_file
from summary import delta, reconcile, summarize_samples


def report(stage):
    return {
        "start_s": 1, "end_s": DURATIONS[stage] + 1, "observed_s": DURATIONS[stage],
        **dict.fromkeys(ZERO, 0), "full_60s_max_pct": 1, "full_day_max_pct": 0.5,
        "control_p95_ms": 500, "idle_growth_kib_per_day": 256, "available_min_kib": 16384,
        "disk_days_after_reserve": 7, "stable_resources": True, "wal_reclaimed": True,
        "all_backups_verified": True, "idle_cpu_pct": 2, "normal_attempts": 6600,
        "normal_successes": 6600, "upstream_successes": 6600, "metered": 6600, "acknowledged": 6600,
        "extra_ttft_p95_ms": 250, "verified_backups": 2, "mixed_scenarios": True,
        "growth_7d_kib": 2048, "min_daily_attempts": 200, "fault_recovery_verified": True,
        "growth_30d_kib": 4096, "retention_verified": True, "continuous_s": 30 * DAY,
        "restart_restore_upgrade": True,
    }


def environment(name):
    return {
        "environment": name, "os": "Alpine 3", "cores": 1, "ram_mib": 128, "disk_mib": 1024,
        "router_ssh_tls": True, "provider_refresh": True, "short_matrix": True,
        "reconciled_after_restore": True, "rate_cpu_pct": 40, "rate_cpu_5min_max_pct": 70,
        "ready_6000_max_ms": 5000, "trade_6000_max_ms": 30000, "rate_seconds": 900,
        "rate_successes": 900, **{stage: report(stage) for stage in DURATIONS},
    }


class Acceptance(unittest.TestCase):
    def test_release_checks_missing_or_short_runs(self):
        manifest = {"binary_sha256": "a" * 64, "profile": "alpine-128", "apps": ["claude"],
                    "environments": [environment("A"), environment("B")]}
        check(manifest)
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "report.json"
            path.write_text(json.dumps(manifest))
            with self.assertRaises(KeyError):
                verify_file(path)
        manifest["environments"].pop()
        with self.assertRaises(ValueError):
            check(manifest)
        for name in DURATIONS:
            with self.subTest(stage=name), self.assertRaises(ValueError):
                stage_result(name, dict(report(name), end_s=DURATIONS[name]))

    def test_rejects_false_success_and_missing_evidence(self):
        for key, invalid in [
            ("oom_kills", 1), ("duplicate_dispatches", 1), ("lost_usage", 1), ("unmatched_acks", 1),
            ("false_successes", 1), ("full_60s_max_pct", 1.01), ("available_min_kib", 16383),
            ("monitor_gaps", 1), ("idle_growth_kib_per_day", 257), ("growth_30d_kib", 4097),
            ("acknowledged", 6599), ("normal_attempts", 6700), ("extra_ttft_p95_ms", float("nan")),
            ("normal_successes", True), ("stable_resources", "false"), ("swap_out_bytes", 1),
        ]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                stage_result("window", {**report("window"), key: invalid})
        incomplete = report("mixed")
        del incomplete["unmatched_acks"]
        with self.assertRaises(KeyError):
            stage_result("mixed", incomplete)

    def test_transactions(self):
        events = [{"stage": "ready", "profile": True, "ms": 90}, {"stage": "login", "ms": 50},
                  {"stage": "dashboard", "rows": 1, "ms": 5},
                  {"stage": "post", "bytes": 1048576, "code": 200, "ms": 10},
                  {"stage": "post", "bytes": 1048577, "code": 413, "ms": 3},
                  {"stage": "dashboard", "rows": 2, "ms": 4},
                  {"stage": "verified", "upstream": 1, "before": 1, "after": 2}]
        self.assertEqual(reconcile(events)["413"], 1)
        for key, invalid in [("upstream", 0), ("upstream", 2), ("after", 3)]:
            with self.assertRaises(ValueError):
                reconcile(events[:-1] + [{**events[-1], key: invalid}])
        events[4]["bytes"] = 1048576
        with self.assertRaises(ValueError):
            reconcile(events)

    def test_telemetry(self):
        rows = [dict(ms=i * 1000, ticks_per_sec=250, interval_ms=1000, avail=32000,
                     anon=100, hwm=12000, cpu_ticks=i * 25, cg_oom_kill=0,
                     cg_full_us=i * 10000, cg_swap_bytes=0) for i in range(301)]
        result = summarize_samples(rows, 0)
        self.assertEqual(result["cpu_pct"], 10)
        self.assertEqual(result["cpu_5min_max_pct"], 10)
        self.assertEqual(result["full_60s_max_pct"], 1)
        self.assertIsNone(summarize_samples(rows[:30], 0)["full_60s_max_pct"])
        self.assertTrue(summarize_samples(rows[:4] + rows[8:], 0)["missing_telemetry"])
        with self.assertRaises(ValueError):
            delta([2, 6, 3])
        for key, invalid in [("cg_oom_kill", 1), ("cpu_ticks", 1), ("ticks_per_sec", 0)]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                summarize_samples(rows[:-1] + [{**rows[-1], key: invalid}], 0)


if __name__ == "__main__":
    unittest.main()
