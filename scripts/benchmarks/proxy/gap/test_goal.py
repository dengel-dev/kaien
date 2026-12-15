import unittest
from unittest.mock import patch

from gap.goal import evaluate
from gap.run import check_cold, load_mode


class GoalTests(unittest.TestCase):
    def test_only_negative_control_uses_inflight_gate(self):
        self.assertEqual(load_mode("cold", "rc2-limited"), "load")
        self.assertEqual(load_mode("cold", "rc2-burst"), "load-legacy")
        self.assertEqual(load_mode("burst-fast", "fast"), "load-legacy")
        for suite in ("full", "fresh", "tune", "verify-fast", "bounded"):
            self.assertEqual(load_mode(suite, "fast"), "load-bounded")

    def test_median_and_every_round_have_distinct_verdicts(self):
        rows = [dict(name="fast", label="peak", rps=v) for v in (119999, 120000, 120001)]
        rows += [dict(name="fast", label="fixed", cpu_us=v) for v in (39, 40, 41)]
        with patch("gap.goal.values", side_effect=lambda r, _: r):
            verdict = evaluate(rows, 100, "fast")
            self.assertTrue(verdict["median_pass"])
            self.assertFalse(verdict["every_round_pass"])
            rows[1]["rps"] -= .01
            self.assertFalse(evaluate(rows, 100, "fast")["median_pass"])
            with self.assertRaises(ValueError):
                evaluate(rows[:-1], 100, "fast")

    def test_compact_uses_full_precision_fixed_pss_and_latency(self):
        name = "fast-small-default"
        rows = [dict(name=name, label="peak", rps=120000, pss_mib=27)] * 3
        rows += [dict(name=name, label="fixed", cpu_us=40, p99_us=600, pss_mib=20)
                 for _ in range(3)]
        with patch("gap.goal.values", side_effect=lambda r, _: r):
            self.assertTrue(evaluate(rows, 100, name)["every_round_pass"])
            for key, threshold in (("pss_mib", 20), ("p99_us", 600), ("cpu_us", 40)):
                rows[-1][key] += .0001
                verdict = evaluate(rows, 100, name)
                self.assertTrue(verdict["median_pass"])
                self.assertFalse(verdict["every_round_pass"])
                rows[-2][key] += .0001
                self.assertFalse(evaluate(rows, 100, name)["median_pass"])
                rows[-2][key] = rows[-1][key] = threshold
            rows[-1]["pss_mib"] = 0
            with self.assertRaises(ValueError):
                evaluate(rows, 100, name)

    def test_warmup_and_coverage_are_externally_counted(self):
        def stats(n):
            return dict(origin=dict(requests=n), metrics=dict(requests=n, fast_http1=True,
                        fast_http1_requests=n, responses_5xx=0, proxy_errors=0, cache_hits=0))
        def load():
            return dict(valid=10, started=10, scheduled=10, errors=0, missed=0,
                        last_missed_seq=-1, first_missed_seq=-1, open_conn_cap=8,
                        acquisition_limit=0, slots=32)
        row = dict(name="fast", label="fixed", cold=stats(1), before=stats(11), after=stats(21),
                   warmup=load(), load=load())
        meta = dict(suite="verify-fast")
        self.assertEqual(check_cold(row, meta), [])
        row["cold"]["origin"]["requests"] += 1
        row["after"]["metrics"]["fast_http1_requests"] -= 1
        row["warmup"]["open_conn_cap"] = 16
        row["warmup"]["missed"] = 1
        self.assertEqual(len(check_cold(row, meta)), 4)
