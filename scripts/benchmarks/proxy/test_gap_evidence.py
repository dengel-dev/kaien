"""Independently replay NMA-3081. Never omit rejected or warmup rows."""
import gzip
import json
from pathlib import Path
import unittest

from flame import read_folded
from gap.run import RC3, SUITES, report

ROOT = Path(__file__).parent / "ovh-3081-2026-12-13"


class EvidenceTests(unittest.TestCase):
    def test_complete_replay_and_binary_identity(self):
        env = json.loads((ROOT / "environment.json").read_text())
        identities = set()
        totals = []
        for name in SUITES.keys() - RC3.keys():
            folder = ROOT / name
            manifest = json.loads((folder / "manifest.json").read_text())
            self.assertEqual(name, manifest["suite"])
            self.assertEqual(manifest["budget"], [0, 1, 2, 3])
            self.assertEqual(manifest["origin_cpus"], [4, 5, 6, 7])
            identities.add(tuple(manifest[k]["machine"] for k in ("server", "client")))
            for k, digest in manifest["binaries"].items():
                self.assertEqual(digest, env["sha256"][k])
            self.assertEqual(manifest["client"]["hashes"]["gap-probe"], env["sha256"]["gap-probe"])
            data = report(folder)
            self.assertEqual(json.loads((folder / "summary.json").read_text()), data)
            self.assertEqual(data["errors"], 0)
            if name in ("training", "train-full", "profile", "traffic-profile"):
                self.assertFalse(data["medians"])
                self.assertFalse(data["rejected"])
                continue
            totals.append(data)
            self.assertEqual(data["rejected"], {"workers": 6, "fresh": 8, "docker": 7}.get(name, 0))
            if name == "docker":
                self.assertNotIn("controller-pgo/mix", data["medians"])
            if name == "full":
                self.assertEqual(len(data["medians"]), 12)
        self.assertEqual(len(identities), 1)
        self.assertEqual(sum(d["windows"] for d in totals), 261)
        self.assertEqual(sum(d["valid"] for d in totals), 84406917)
        self.assertEqual(sum(d["late_dispatches"] for d in totals), 70838)
        self.assertEqual(sum(d["warmup"]["missed"] for d in totals), 2355)
        self.assertEqual(sum(d["warmup"]["errors"] for d in totals), 2355)

    def test_profiles_and_training(self):
        for suite, name, n in [("training", "proxy_train", 25000), ("train-full", "kaien-train", 20000)]:
            check = json.loads((ROOT / suite / "checks.json").read_text())
            self.assertEqual(check["binary"], name)
            self.assertEqual(check["load"]["valid"], n)
            self.assertEqual(check["load"]["workload"], "train")
            self.assertEqual(check["load"], json.loads((ROOT / suite / "windows.jsonl").read_text())["load"])
        for suite, counts in {
            "profile": {"rc2-peak": 4304, "rc2-short": 237, "pgo-local-peak": 4216, "pgo-local-short": 250},
            "traffic-profile": {"rc2-fixed": 413, "rc2-mix": 769, "pgo-fixed": 300, "pgo-mix": 652},
        }.items():
            for case, n in counts.items():
                with gzip.open(ROOT / suite / (case + ".folded.gz"), "rt") as f:
                    self.assertEqual(sum(read_folded(f).values()), n)
