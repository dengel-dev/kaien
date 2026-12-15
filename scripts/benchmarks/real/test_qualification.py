"""Mutation tests for the single-trial admission decision."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from qualification import verify


def record(kind, **fields):
    return {"platform": "kaien", "kind": kind, **fields}


def deploy(revision):
    image = "sha256:" + str(revision) * 64
    probes = [{"t": t, "revision": revision, "code": 200} for t in range(1, 6)]
    return record(
        "deploy",
        trial=revision,
        revision=revision,
        previous=0 if revision else None,
        image=image,
        runtime=image,
        probes=probes,
        first=1,
        ready=5,
        terminal=6,
    )


def sample(t):
    return {
        "t": t,
        "host_busy_s": t * 5,
        "data": {
            k: {"memory": 1024, "inactive_file": 5, "cpu_us": t * 1000}
            for k in ("engine", "apps", "kaien")
        },
        "net": {"tx_bytes": t * 70_000_000},
        "tcp": {"ListenDrops": 0},
        "rss_kib": 1000,
        "high_kib": 1200,
    }


def window(kind, index, t):
    rate = 4000 if kind == "warm" else 48000
    duration = 300 if kind == "soak" else 6
    total = duration * rate
    return record(
        kind,
        trial=index,
        count=1,
        rate=rate,
        duration=duration,
        seconds=duration,
        scheduled=total,
        valid=total,
        errors=0,
        missed=0,
        client_cores=2.1,
        p50_us=120,
        p95_us=270,
        p99_us=395,
        start=sample(t),
        end=sample(t + duration),
        runtime_ns=1000,
        wait_ns=1,
        slices=20,
        tasks=8,
    )


def trial(paced=False):
    rows = [deploy(0), deploy(1), window("warm", 0, 0)]
    rows.extend(window("confirm", i, 6 + 6 * i) for i in range(10))
    rows.append(window("soak", 0, 66))
    if paced:
        for r in rows[2:]:
            r["paced"] = {
                "workers": 128,
                "queue_capacity": 128,
                "lanes": 2,
                "body_sha256": "cc5915c05c13faa41db712a9750e7e7620672bfdb08c8ce03454a0dfd91de199",
                "attempted": r["scheduled"],
                "invalid_responses": 0,
                "transport_errors": 0,
                "connections_used": 128,
                "connections_open": 128,
                "dials": 128 if r["kind"] == "warm" else 0,
                "queue_misses": 0,
                "late_misses": 0,
                "max_wake_us": 35,
                "max_dispatch_us": 66,
                "late_1ms": 0,
            }
    rows.append(record("verified", confirmed=10, soak=True, workers=4, rate=48000))
    return rows


def encode(rows):
    return b"\n".join(json.dumps(r).encode() for r in rows)


class Qualification(unittest.TestCase):
    def test_worker_count_is_bounded(self):
        rows = trial(True)
        rows[-1]["workers"] = 5
        self.assertEqual(verify(encode(rows), "paced")["workers"], 5)
        for invalid in [True, "5", 5.0, 3, 7]:
            rows[-1]["workers"] = invalid
            with self.assertRaisesRegex(ValueError, "worker count"):
                verify(encode(rows), "paced")

    def test_inclusive_threshold_and_missed_slots(self):
        for errors in (288, 289):
            rows = trial()
            rows[3].update(
                valid=288000 - errors,
                missed=errors - 1,
                errors=errors,
                p95_us=20000,
                p99_us=21000,
            )
            rows[-1]["confirmed"] = 10 if errors == 288 else 9
            report = verify(encode(rows), "original")
            self.assertEqual(report["qualified"], errors == 288)
            self.assertEqual(len(report["windows"]), 12)
            self.assertEqual(report["windows"][1]["failed_attempts"], 1)
            self.assertEqual(report["windows"][1]["attempted"], 288001 - errors)

    def test_soak_gate(self):
        rows = trial()
        rows[-2].update(p95_us=20001, p99_us=22000)
        with self.assertRaises(ValueError):
            verify(encode(rows))
        rows[-1]["soak"] = False
        report = verify(encode(rows))
        self.assertEqual(report["confirmed"], 10)
        self.assertFalse(report["qualified"])

    def test_count_identity_and_sequence(self):
        for i, patch in [
            (0, {"runtime": "sha256:" + "2" * 64}),
            (1, {"revision": 2}),
            (1, {"image": "fake", "runtime": "fake"}),
            (2, {"rate": 48000}),
            (3, {"scheduled": 287999, "valid": 287999}),
            (4, {"duration": 5}),
            (4, {"trial": 0}),
            (4, {"valid": 287990, "missed": 10}),
            (4, {"seconds": 5.95}),
            (4, {"start": sample(11)}),
            (5, {"missed": False}),
            (5, {"p95_us": float("nan")}),
            (6, {"count": 2}),
            (6, {"client_cores": float("inf")}),
            (-1, {"confirmed": 9}),
            (-1, {"soak": 1}),
        ]:
            rows = trial()
            rows[i].update(patch)
            with self.subTest(i=i, patch=patch), self.assertRaises(ValueError):
                verify(encode(rows))
        rows = trial()
        rows[3]["end"]["net"]["tx_bytes"] = (
            rows[3]["start"]["net"]["tx_bytes"] + 287999 * 1024
        )
        with self.assertRaisesRegex(ValueError, "insufficient transmitted"):
            verify(encode(rows))

    def test_missing_extra_or_duplicated_windows(self):
        rows = trial()
        for bad in (
            rows[:-1],
            rows[1:],
            rows[:3] + rows[4:],
            rows[:5] + rows[4:],
            rows[:4] + [rows[3]] + rows[5:],
        ):
            with self.assertRaises(ValueError):
                verify(encode(bad))
        with self.assertRaisesRegex(ValueError, "duplicate JSON"):
            verify(
                encode(rows).replace(
                    b'"confirmed": 10', b'"confirmed": 2, "confirmed": 10'
                )
            )

    def test_paced_details(self):
        rows = trial(True)
        self.assertTrue(verify(encode(rows), "paced")["qualified"])
        with self.assertRaises(ValueError):
            verify(encode(rows), "original")
        for field, bad in [
            ("body_sha256", "0" * 64),
            ("attempted", 287999),
            ("dials", 0),
            ("queue_misses", 1),
            ("late_misses", 1),
            ("transport_errors", 1),
            ("invalid_responses", 1),
            ("max_dispatch_us", 32000),
            ("workers", 129),
            ("connections_used", 129),
        ]:
            rows = trial(True)
            rows[2 if field == "dials" else 3]["paced"][field] = bad
            with self.subTest(field=field), self.assertRaises(ValueError):
                verify(encode(rows))
        rows = trial(True)
        del rows[-2]["paced"]
        with self.assertRaises(ValueError):
            verify(encode(rows))

    def test_cli_exit_codes(self):
        script = Path(__file__).with_name("qualification.py")
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "trial.jsonl"
            rows = trial()
            for code in (0, 1, 2):
                if code == 1:
                    rows[3].update(p95_us=21000, p99_us=22000)
                    rows[-1]["confirmed"] = 9
                if code == 2:
                    rows.pop()
                path.write_bytes(encode(rows))
                result = subprocess.run(
                    [sys.executable, "-B", script, path],
                    capture_output=True,
                    check=False,
                )
                self.assertEqual(result.returncode, code, result.stderr)
                self.assertEqual(json.loads(result.stdout)["qualified"], code == 0)
