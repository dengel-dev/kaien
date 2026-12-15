"""Replay dedicated RC.4 comparisons offline, including the failed control."""
import json
from pathlib import Path
import unittest

from gap.goal import assess
from gap.run import PREVIOUS, report


ROOT = Path(__file__).parent / "ovh-rc4-2026-12-13"


def read(path):
    return json.loads(path.read_text())


def rows(path):
    return [json.loads(line) for line in (path / "windows.jsonl").read_text().splitlines()]


class RC4Evidence(unittest.TestCase):
    def test_matched_goals(self):
        for name in ("compact", "final"):
            goal = assess(ROOT / name)
            self.assertEqual(goal, read(ROOT / name / "goal.json"))
            self.assertTrue(goal["every_round_pass"])
            self.assertEqual(read(ROOT / name / "manifest.json")["nginx_spool"], "isolated")
        summary = report(ROOT / "final")
        self.assertEqual((summary["valid"], summary["warmup"]["valid"]), (19960162, 2601216))
        medians = summary["medians"]
        name = "fast-page-pin-mi-default"
        for key in ("cpu_us", "pss_mib"):
            self.assertLess(medians[name + "/fixed"][key], medians[PREVIOUS + "/fixed"][key])
        self.assertGreater(medians[name + "/peak"]["rps"], medians[PREVIOUS + "/peak"]["rps"])
        for suite, cap in [("final", 8), ("final-burst", 0)]:
            fixed = [r for r in rows(ROOT / suite) if r["name"] == name and r["label"] == "fixed"]
            self.assertEqual(len(fixed), 3)
            for r in fixed:
                self.assertEqual(r["warmup"]["open_conn_cap"], cap)
                self.assertGreaterEqual(r["warmup"]["new_tcp"], 8 if cap else 9)
                self.assertLessEqual(r["memory"]["pss_kib"], r["memory"]["rss_kib"])
                self.assertEqual(r["after"]["pins"], [[0], [1], [2], [3]])

    def test_rejected_nginx_bodies_are_preserved(self):
        with self.assertRaises(ValueError):
            assess(ROOT / "matched")
        rejected, = [r for r in rows(ROOT / "matched") if r["issues"]]
        self.assertEqual((rejected["name"], rejected["label"]), ("nginx", "mix"))
        self.assertEqual(rejected["warmup"]["failures"], {"body": 6})
        self.assertEqual(rejected["load"]["failures"], {"body": 4})

    def test_complete_replay(self):
        env = read(ROOT / "environment.json")
        identities = set()
        count = 0
        for profile, suites in {
            "initial": ["footprint", "initial-training", "memory", "pages"],
            "ordered": ["ordered"],
            "dynamic": ["dynamic-training", "dynamic", "matched", "matched-burst",
                        "compact", "compact-burst"],
            "final": ["train-fast", "static", "final", "final-burst"],
        }.items():
            hashes = env["sha256"][profile]
            for suite in suites:
                path = ROOT / suite
                m = read(path / "manifest.json")
                identities.add(tuple(m[k]["machine"] for k in ("server", "client")))
                self.assertEqual(m["budget"], [0, 1, 2, 3])
                self.assertEqual(m["origin_cpus"], [4, 5, 6, 7])
                for binary, sha in m["binaries"].items():
                    self.assertEqual(hashes[binary], sha)
                self.assertEqual(m["client"]["hashes"]["gap-probe"], hashes["gap-probe"])
                s = report(path)
                self.assertEqual(s, read(path / "summary.json"))
                self.assertEqual(s["rejected"], int(suite == "matched"))
                self.assertEqual(s["missed"] + s["warmup"]["missed"], 0)
                count += s["windows"]
                if m["suite"] == "train-fast":
                    self.assertEqual(read(path / "checks.json")["load"], rows(path)[0]["load"])
                    self.assertEqual(s["valid"], 20000)
        self.assertEqual(len(identities), 1)
        self.assertEqual(count, 181)
        self.assertEqual(env["cleanup"]["remaining_de1"],
                         dict(cores=0, instances=0, private_networks=0, subnets=0))
