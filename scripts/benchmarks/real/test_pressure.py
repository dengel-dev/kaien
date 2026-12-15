"""Fail closed on mismatched load, missing scheduling data or biased timing."""

import tempfile
import unittest
from pathlib import Path

from pressure_report import diagnostic, lease_cost, order, prime_row, server


def metric(n):
    return {"n": n, "p50": 1, "p95": 2, "p99": 3, "max": 4} if n else {"n": 0}


def row():
    d = {
        "pacer": "sleep",
        "mode": "single",
        "trace_every": 251,
        "attempted": 999,
        "transport_errors": 1,
        "invalid_responses": 0,
        "wake_us": metric(1000),
        "queue_us": metric(999),
        "request_us": metric(998),
        "ttfb_us": metric(4),
        "wire_us": metric(4),
        "miss_wake_us": metric(1),
        "miss_inflight": metric(1),
        "sleep_wake_us": metric(100),
        "misses_late_1ms": 1,
        "misses_queue_span": 0,
        "misses_all_busy": 1,
        "peak_inflight": 128,
        "network": {"rx_bytes": 100},
    }
    return {"scheduled": 1000, "missed": 1, "valid": 998, "diagnostics": d}


class PressureTests(unittest.TestCase):
    def test_handshake_or_reuse_failure(self):
        r = {
            "kind": "prime",
            "primed": True,
            "scheduled": 128,
            "valid": 128,
            "distinct": 128,
            "held": 128,
            "open_after": 128,
            "fresh": 110,
            "reused": 18,
            "errors": 0,
            "retries": 0,
            "invalid_responses": 0,
            "transport_errors": 0,
            "seconds": 0.1,
        }
        prime_row(r)
        for k, bad in [
            ("valid", 127),
            ("held", 126),
            ("retries", 1),
            ("fresh", 111),
            ("primed", False),
        ]:
            with self.assertRaises(ValueError):
                prime_row({**r, k: bad})

    def test_denominators(self):
        r = row()
        diagnostic(r, "sleep")
        for field in (
            "queue_us",
            "wake_us",
            "miss_inflight",
            "miss_wake_us",
            "request_us",
            "wire_us",
        ):
            bad = row()
            bad["diagnostics"][field]["n"] += 1
            with self.assertRaises(ValueError):
                diagnostic(bad, "sleep")

    def test_pacing_and_transport(self):
        for key, value in [
            ("pacer", "spin"),
            ("mode", "burst"),
            ("transport_errors", 0),
            ("network", None),
            ("peak_inflight", 129),
            ("misses_all_busy", 2),
            ("misses_queue_span", 2),
        ]:
            bad = row()
            bad["diagnostics"][key] = value
            with self.assertRaises(ValueError):
                diagnostic(bad, "sleep")

    def test_host_accounting(self):
        start = {"t": 1, "net": {"tx_bytes": 100}, "tcp": {"ListenDrops": 10}}
        end = {
            "t": 3,
            "net": {"tx_bytes": 2000100},
            "tcp": {"ListenDrops": 12},
            "rss_kib": 3072,
            "high_kib": 4096,
        }
        r = {
            "start": start,
            "end": end,
            "runtime_ns": 5000000,
            "wait_ns": 1000000,
            "tasks": 4,
            "slices": 300,
        }
        result = server(r)
        self.assertEqual(
            (
                result["rss_mib"],
                result["wait_ms_s"],
                result["tx_mbps"],
                result["ListenDrops"],
            ),
            (3, 0.5, 8, 2),
        )
        end["tcp"]["ListenDrops"] = 9
        with self.assertRaises(ValueError):
            server(r)

    def test_crossover(self):
        s = order()
        self.assertEqual(len(set(s)), 12)
        self.assertEqual(
            [x.split()[1] for x in s[:3]], [x.split()[1] for x in reversed(s[3:6])]
        )

    def test_manual_benchmark(self):
        with tempfile.TemporaryDirectory() as work:
            p = Path(work) / "lease.txt"
            rows = [
                f"lease_sample {workers} {trial} {mode} {workers * 100000 * (1 if trial else 300)}"
                for workers in (1, 8)
                for trial in range(11)
                for mode in range(3)
            ]
            p.write_text("\n".join(rows))
            self.assertEqual(lease_cost(p)["8"]["inline"], [1, 1, 1])
            p.write_text("\n".join(rows[1:]))
            with self.assertRaises(ValueError):
                lease_cost(p)
