"""Recompute all RC.3 comparisons, including failed cold-start controls."""
import json
from pathlib import Path
import unittest

from gap.goal import assess
from gap.run import report


ROOT = Path(__file__).parent / "ovh-rc3-2026-12-13"


class RC3Evidence(unittest.TestCase):
    def test_matched_goals_and_cold_bursts(self):
        for name, passed in (("confirm", False), ("pinned", True)):
            result = assess(ROOT / name)
            self.assertEqual(result, json.loads((ROOT / name / "goal.json").read_text()))
            self.assertEqual(result["median_pass"], passed)
            self.assertEqual(result["every_round_pass"], passed)
        final = report(ROOT / "pinned")
        self.assertEqual(final["valid"], 16577594)
        self.assertEqual(final["warmup"]["valid"], 2191776)
        for directory in ("pinned", "pinned-burst", "bounded"):
            s = report(ROOT / directory)
            self.assertEqual((s["rejected"], s["errors"], s["warmup"]["errors"]), (0, 0, 0))
        for name, cap in [("pinned", 8), ("pinned-burst", 0)]:
            for line in (ROOT / name / "windows.jsonl").read_text().splitlines():
                row = json.loads(line)
                if row["name"] != "fast-pin-mi-default":
                    continue
                self.assertEqual(row["after"]["pins"], [[0], [1], [2], [3]])
                if row["label"] == "fixed":
                    self.assertEqual(row["warmup"]["open_conn_cap"], cap)
                    if cap:
                        self.assertEqual(row["warmup"]["new_tcp"], cap)
                    else:
                        self.assertGreater(row["warmup"]["new_tcp"], 8)

    def test_complete_replay(self):
        env = json.loads((ROOT / "environment.json").read_text())
        identities = set()
        trials = []
        for name in ("cold", "bounded", "initial-training", "tune", "train-fast",
                     "cross", "placement", "confirm", "confirm-burst", "pinned", "pinned-burst"):
            path = ROOT / name
            manifest = json.loads((path / "manifest.json").read_text())
            self.assertEqual(manifest["budget"], [0, 1, 2, 3])
            self.assertEqual(manifest["origin_cpus"], [4, 5, 6, 7])
            identities.add(tuple(manifest[k]["machine"] for k in ("server", "client")))
            hashes = env["initial_sha256" if name in ("initial-training", "tune") else "sha256"]
            for binary, sha in manifest["binaries"].items():
                self.assertEqual(hashes[binary], sha)
            self.assertEqual(manifest["client"]["hashes"]["gap-probe"],
                             hashes["gap-old" if name == "cold" else "gap-probe"])
            result = report(path)
            self.assertEqual(result, json.loads((path / "summary.json").read_text()))
            if manifest["suite"] == "train-fast":
                check = json.loads((path / "checks.json").read_text())
                self.assertEqual(check["load"]["workload"], "train")
                self.assertEqual((result["valid"], result["rejected"]), (20000, 0))
                continue
            self.assertEqual(result["rejected"], {"cold": 8, "confirm-burst": 1}.get(name, 0))
            trials.append(result)
        self.assertEqual(len(identities), 1)
        self.assertEqual(sum(r["windows"] for r in trials), 174)
        self.assertEqual(sum(r["valid"] for r in trials), 60754288)
        self.assertEqual(sum(r["errors"] for r in trials), 0)
        self.assertEqual(sum(r["warmup"]["missed"] for r in trials), 1381)
        self.assertEqual(sum(r["warmup"]["errors"] for r in trials), 1381)
