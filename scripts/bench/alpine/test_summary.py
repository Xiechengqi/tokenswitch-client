import json
from hashlib import sha256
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
        "rate_successes": 900, "rate_missed_slots": 0, "rate_monitor_gaps": 0,
        "price_activated": True,
        **{stage: report(stage) for stage in DURATIONS},
    }


class Acceptance(unittest.TestCase):
    def test_release_checks_missing_or_short_runs(self):
        manifest = {"binary_sha256": sha256(b"candidate").hexdigest(), "resource_policy": "adaptive", "apps": ["claude"],
                    "environments": [environment("A"), environment("B")]}
        check(manifest)
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "report.json"
            path.write_text(json.dumps(manifest))
            binary = Path(tmp) / "client"
            binary.write_bytes(b"candidate")
            with self.assertRaises(KeyError):
                verify_file(path, binary)
            for case in manifest["environments"]:
                raw = Path(tmp) / case["environment"]
                raw.write_bytes(case["environment"].encode())
                case.update(raw_file=raw.name, raw_sha256=sha256(raw.read_bytes()).hexdigest())
            path.write_text(json.dumps(manifest))
            verify_file(path, binary)
            binary.write_bytes(b"old-client")
            with self.assertRaisesRegex(ValueError, "candidate binary"):
                verify_file(path, binary)
            with self.assertRaisesRegex(ValueError, "resource policy"):
                check({**manifest, "profile": "alpine-128"})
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

    def test_release_requires_full_rate_window_and_price_activation(self):
        a = environment("A")
        manifest = {"binary_sha256": "b" * 64, "resource_policy": "adaptive", "apps": ["claude"],
                    "environments": [a, environment("B")]}
        for field, invalid in [("rate_seconds", 1800), ("rate_successes", 901),
                               ("rate_missed_slots", 1), ("rate_missed_slots", False),
                               ("rate_monitor_gaps", 3), ("rate_monitor_gaps", None),
                               ("rate_monitor_gaps", False), ("price_activated", False)]:
            with self.subTest(field=field), self.assertRaises(ValueError):
                check({**manifest, "environments": [{**a, field: invalid}, environment("B")]})
        for field in ("rate_missed_slots", "rate_monitor_gaps", "price_activated"):
            incomplete = a.copy()
            del incomplete[field]
            with self.subTest(field=field), self.assertRaises(KeyError):
                check({**manifest, "environments": [incomplete, environment("B")]})

    def test_rate_counts_late_posts_without_filling_empty_slots(self):
        def events(starts):
            rows = [
                {"stage": "ready", "resource_policy": "adaptive", "memory_bytes": 128 * 1048576,
                 "body_bytes": 1048576, "workers": 1, "inflight": 1, "ms": 130},
                {"stage": "login", "ms": 70}, {"stage": "dashboard", "rows": 1, "ms": 10},
                {"stage": "rate_plan", "slots": 4, "interval_ms": 1000},
            ]
            for index, start in enumerate(starts):
                rows.append({"stage": "post", "bytes": 32768, "code": 200, "ms": 10})
                rows.append({"stage": "rate_sent", "index": index, "start_us": start})
            rows.extend([{"stage": "dashboard", "rows": 5, "ms": 12},
                         {"stage": "verified", "before": 1, "after": 5, "upstream": 4}])
            return rows
        on_time = events([0, 1000000, 2000000, 3000000])
        self.assertEqual(reconcile(on_time)["rate"]["missed_slots"], 0)
        late = events([100, 2738000, 2800000, 4000000])
        result = reconcile(late)
        self.assertEqual(result["ok"], 4)
        self.assertEqual(result["rate"], {
            "slots": 4, "interval_ms": 1000, "sent": 4, "missed_slots": 2,
            "extra_in_slots": 1, "after_window": 1, "max_start_lag_ms": 1738.0,
        })
        for index, field, value in [(3, "slots", 5), (3, "interval_ms", 0),
                                    (5, "index", False), (7, "index", 0),
                                    (7, "start_us", -1), (9, "start_us", 900000)]:
            bad = [dict(row) for row in on_time]
            bad[index][field] = value
            with self.subTest(field=field), self.assertRaises(ValueError):
                reconcile(bad)
        for index in (3, 7):
            with self.assertRaises(ValueError):
                reconcile(on_time[:index] + on_time[index+1:])

    def test_transactions(self):
        events = [{"stage": "ready", "profile": True, "ms": 90}, {"stage": "login", "ms": 50},
                  {"stage": "dashboard", "rows": 1, "ms": 5},
                  {"stage": "post", "bytes": 1048576, "code": 200, "ms": 10},
                  {"stage": "post", "bytes": 1048577, "code": 413, "ms": 3},
                  {"stage": "dashboard", "rows": 2, "ms": 4},
                  {"stage": "verified", "upstream": 1, "before": 1, "after": 2}]
        self.assertEqual(reconcile(events)["413"], 1)
        self.assertEqual(reconcile(events)["resource_policy"], "legacy-alpine-128")
        events[0] = {"stage": "ready", "resource_policy": "adaptive", "ms": 90, "workers": 1,
                     "inflight": 1, "memory_bytes": 120 * 1048576, "body_bytes": 1048576}
        self.assertEqual(reconcile(events)["413"], 1)
        for name, value in [("body_bytes", 4 * 1048576), ("workers", False), ("inflight", 0)]:
            with self.assertRaises(ValueError):
                reconcile([{**events[0], name: value}] + events[1:])
        for key, invalid in [("upstream", 0), ("upstream", 2), ("after", 3)]:
            with self.assertRaises(ValueError):
                reconcile(events[:-1] + [{**events[-1], key: invalid}])
        events[4]["bytes"] = 1048576
        with self.assertRaises(ValueError):
            reconcile(events)

    def test_monitor_gaps_include_first_sample_and_truncated_tail(self):
        def check_times(times, elapsed):
            rows = [dict(ms=t, ticks_per_sec=100, interval_ms=100, avail=32000,
                         anon=500, hwm=1024, cpu_ticks=i, cg_oom_kill=0,
                         cg_full_us=0, cg_swap_bytes=0) for i, t in enumerate(times)]
            return summarize_samples(rows, 0, probe_elapsed_ms=elapsed)
        complete = check_times([200, 400, 600], 800)
        self.assertEqual(complete["monitor_gaps"], 0)
        self.assertFalse(complete["missing_telemetry"])
        gaps = check_times([201, 436, 646, 900, 1000], 1201)
        self.assertEqual(gaps["monitor_gaps"], 5)
        self.assertEqual(gaps["gap_max_ms"], 254)
        self.assertTrue(gaps["missing_telemetry"])
        self.assertTrue(check_times([0, 100, 200], 500)["missing_telemetry"])
        self.assertIsNone(check_times([0, 100, 200], None)["monitor_gaps"])
        for bad_end in (-1, False, 0.5, 10):
            with self.subTest(end=bad_end), self.assertRaises(ValueError):
                check_times([0, 100, 300], bad_end)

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
