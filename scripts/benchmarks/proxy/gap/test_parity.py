import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from gap.parity import RC4, RC4_SHA256, assess
from gap.run import CASES


CANDIDATE = "fast-page-pin-mi-default"


def window(trial, name, label):
    def load(seconds):
        rps = 150000 if label == "peak" else 5000
        return dict(rps=rps, seconds=seconds, valid=rps * seconds, p99_us=350,
                    request_p99_us=260, dispatch_p99_us=0, backlog_p99_us=100,
                    queue_p99_us=100, request_mean_us=200, backlog_mean_us=50, client_cores=1)
    return dict(trial=trial, name=name, label=label, warmup=load(2), load=load(15),
                before=dict(proxy=dict(ticks=0)), after=dict(proxy=dict(ticks=255, pss_kib=19456)))


class ParityTests(unittest.TestCase):
    def setUp(self):
        self.meta = dict(suite="verify-" + CANDIDATE, ticks=100, seconds=15, rounds=3,
                         budget=[0, 1, 2, 3], origin_cpus=[4, 5, 6, 7],
                         binaries={"kaien-rc4": RC4_SHA256, "kaien-trained": "1" * 64, "nginx": "2" * 64})
        self.rows = [window(i, name, label) for i in range(3)
                     for name in (CANDIDATE, RC4, "nginx")
                     for label in ("fixed", "peak", "mix", "short")]
        self.summary = dict(rejected=0, errors=0, warmup=dict(errors=0))

    def replay(self):
        # The full run.report replay is covered by the dedicated evidence tests.
        # Keep the actual CPU, PSS and rate arithmetic for these boundary cases.
        with TemporaryDirectory() as root, patch("gap.goal.report", return_value=self.summary), \
                patch.dict(CASES, {RC4: ("kaien-rc4", 4, True)}):
            path = Path(root)
            (path / "manifest.json").write_text(json.dumps(self.meta))
            (path / "windows.jsonl").write_text("".join(json.dumps(r) + "\n" for r in self.rows))
            return assess(path)

    def peak(self, name, rates):
        peaks = [r["load"] for r in self.rows if r["name"] == name and r["label"] == "peak"]
        for load, rate in zip(peaks, rates, strict=True):
            load.update(valid=rate * 15, rps=rate)

    def test_equal_medians_do_not_require_each_round_to_win(self):
        self.assertTrue(self.replay()["every_round_nginx_pass"])
        self.peak("nginx", [149000, 151000, 150000])
        result = self.replay()
        self.assertTrue(result["pass"])
        self.assertFalse(result["every_round_nginx_pass"])
        self.assertEqual(result["ratios"]["peak_vs_nginx"], 1)
        self.assertEqual(result["rounds"][0]["ratios"]["peak_vs_nginx"], 150000 / 149000)

    def test_compare_raw_medians_not_a_majority_of_wins(self):
        self.peak(CANDIDATE, [150000, 159000, 165000])
        self.peak("nginx", [149000, 169000, 160000])
        result = self.replay()
        self.assertFalse(result["pass"])
        self.assertFalse(result["checks"]["nginx_peak_parity"])
        self.assertEqual(result["ratios"]["peak_vs_nginx"], 159000 / 160000)

    def test_preserve_rc4_cpu_and_throughput(self):
        self.peak(RC4, [150001] * 3)
        self.assertFalse(self.replay()["checks"]["rc4_peak_retained"])
        self.peak(RC4, [150000] * 3)
        for row in self.rows:
            if row["name"] == RC4 and row["label"] == "fixed":
                row["after"]["proxy"]["ticks"] -= 1
        self.assertFalse(self.replay()["pass"])

    def test_single_memory_regression_fails_even_with_nginx_parity(self):
        self.rows[0]["after"]["proxy"]["pss_kib"] = 20 * 1024 + 1
        result = self.replay()
        self.assertTrue(result["every_round_nginx_pass"])
        self.assertFalse(result["pass"])

    def test_invalid_campaign_rejected(self):
        for key, value in [("seconds", 14), ("rounds", 2), ("budget", [0, 1, 2]),
                           ("origin_cpus", [2, 3, 4, 5])]:
            with patch.dict(self.meta, {key: value}), self.assertRaises(ValueError):
                self.replay()
        with patch.dict(self.summary, rejected=1), self.assertRaises(ValueError):
            self.replay()
        with patch.dict(self.meta["binaries"], {"kaien-rc4": "3" * 64}), self.assertRaises(ValueError):
            self.replay()
        with patch.dict(self.rows[1]["load"], rps=155000), self.assertRaises(ValueError):
            self.replay()
        self.rows.pop()
        with self.assertRaises(ValueError):
            self.replay()
