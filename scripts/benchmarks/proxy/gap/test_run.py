"""Run from scripts/benchmarks/proxy with python3 -m unittest gap.test_run."""
import copy
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from gap.run import (CASES, check_load, plan, values, check, spool_config,
                     load_mode, valid_trace, validate_duration)
from runner import configure


def fixed(seconds=10):
    n = 5000 * seconds
    return dict(mode="spin", workload="fixed", rate=5000, valid=n, started=n, scheduled=n,
                errors=0, missed=0, failures={}, seconds=seconds, new_tcp=0, tls_resumed=0,
                mean_us=300, request_mean_us=290, backlog_mean_us=10, dispatch_mean_us=3,
                queue_mean_us=7, counts={"fixed": n}, client_cores=1.5, p99_us=650,
                request_p99_us=620, dispatch_p99_us=17, backlog_p99_us=30, queue_p99_us=19,
                rps=5000)


class Tests(unittest.TestCase):
    def test_private_nginx_spool_preserves_buffering(self):
        with TemporaryDirectory() as root:
            configure("10.0.0.1", Path(root))
            original = (Path(root) / "nginx.conf").read_text()
        updated = spool_config(original, "/tmp/test-spool")
        self.assertIn("proxy_temp_path /tmp/test-spool/proxy_temp;", updated)
        self.assertEqual(updated.count("/tmp/test-spool/"), 5)
        self.assertEqual(updated.replace("/tmp/test-spool/", ""), original)
        with self.assertRaises(ValueError):
            spool_config(original.replace("proxy_temp_path", "other"), "/tmp/test-spool")

    def test_accounting(self):
        self.assertFalse(check_load(fixed(), "fixed", 10))
        for key in ["missed", "valid", "scheduled", "started", "tls_resumed", "errors",
                    "rate", "mean_us", "queue_mean_us", "seconds"]:
            load = fixed()
            load[key] += 1
            self.assertTrue(check_load(load, "fixed", 10), key)

    def test_training_is_disjoint(self):
        load = dict(fixed(), workload="mix", new_tcp=5000,
                    counts=dict(json=35000, short=5000, static=10000),
                    static_sizes={str(n): 2000 for n in (512, 4096, 16384, 63716, 131072)})
        self.assertFalse(check_load(load, "mix", 10))
        self.assertTrue(check_load(load, "train", 10))
        self.assertTrue(check_load(dict(load, new_tcp=4999), "mix", 10))
        load["static_sizes"]["768"] = load["static_sizes"].pop("512")
        self.assertTrue(check_load(load, "mix", 10))

    def test_rotation_and_fresh_processes(self):
        cases = list(plan("fresh", 3))
        self.assertTrue(all(len(group) == 1 for _, _, group in cases))
        self.assertEqual(len({next(n for t, n, _ in cases if t == i) for i in range(3)}), 3)
        mixed = list(plan("mixed", 3))
        self.assertEqual(mixed[0][2], next(g for i, _, g in mixed if i == 1)[::-1])
        self.assertEqual(len(mixed[0][2]), 4)

    def test_equal_budget_and_verified_cpu(self):
        budget = [0, 1, 2, 3]
        meta = dict(budget=budget, seconds=10, suite="fresh")
        before = dict(proxy=dict(members=["100"], ticks=800, pss_kib=16384), mask=budget,
                      host=[0, 0, 0, 0], origin=dict(requests=10), metrics=None)
        after = copy.deepcopy(before)
        after["host"] = [80, 0, 0, 120]
        after["origin"]["requests"] += 50000
        after["proxy"]["ticks"] += 200
        row = dict(name="nginx", label="fixed", warmup=fixed(2), load=fixed(),
                   before=before, after=after)
        self.assertFalse(check(row, meta))
        stats = values(row, 100)
        self.assertEqual([stats[k] for k in ("cpu_us", "pss_mib", "rps_core")], [40, 16, 25000])
        after["origin"]["requests"] -= 1
        self.assertIn("origin count mismatch", check(row, meta))
        after["mask"] = [1]
        self.assertIn("CPU budget or process change", check(row, meta))
        row["warmup"]["missed"] = 1
        self.assertTrue(any("warmup" in x for x in check(row, meta)))

    def test_release_matrix_and_legacy_modes(self):
        for suffix, artifact in [("", ""), ("-fast", "-v3")]:
            for suite, versions in [("release-08", ["08"]), ("release", ["08", "09"])]:
                suite += suffix
                trials = list(plan(suite, 3))
                self.assertEqual(len(trials), 3 * 4 * (1 + len(versions)))
                names = {name for _, name, _ in trials}
                self.assertEqual({CASES[n][0] for n in names},
                                 {"nginx", *["kaien-" + version + artifact for version in versions]})
                for n in names:
                    self.assertEqual(load_mode(suite, n), "load-bounded")
                    self.assertEqual("-join-" in n, bool(suffix and n != "nginx"))
        self.assertEqual(load_mode("burst-comparison", "nginx"), "load-legacy")
        for suite in ["soak", "soak-portable", "soak-nginx", "soak-09", "soak-09-portable"]:
            (trial, name, group), = plan(suite, 1)
            self.assertEqual((trial, group, load_mode(suite, name)), (0, ["mix"], "load-trace"))
            validate_duration(suite, 900)
        for suite, seconds in [("soak", 901), ("release", 61), ("soak", 1)]:
            with self.assertRaises(ValueError):
                validate_duration(suite, seconds)

    def test_complete_transport_timing_required(self):
        load = fixed()
        load.update(slots=32, dispatch_max_us=3, queue_max_us=7, request_max_us=290)
        span = dict(seq=1, due_us=200, dispatch_us=203, begin_us=210, assigned_us=250,
                    first_byte_us=430, verified_us=500, kind="json")
        load["trace"] = dict(complete=50000, first_overflow_us=0, in_flight=[],
                             assign_mean_us=40, first_byte_mean_us=180, body_mean_us=70,
                             assign_max_us=40, first_byte_max_us=180, body_max_us=70,
                             longest={k: span for k in ("assign", "first_byte", "body",
                                                       "dispatch", "queue", "request")})
        self.assertTrue(valid_trace(load))
        for key in ["complete", "first_overflow_us", "assign_mean_us", "first_byte_mean_us",
                    "body_mean_us", "body_max_us"]:
            copy_load = copy.deepcopy(load)
            copy_load["trace"][key] += 2
            self.assertFalse(valid_trace(copy_load), key)
        load["missed"] = 1
        self.assertFalse(valid_trace(load))
        load["trace"].update(first_overflow_us=300, in_flight=[span])
        self.assertTrue(valid_trace(load))
        load["trace"]["in_flight"] = [dict(span, verified_us=290)]
        self.assertFalse(valid_trace(load))
