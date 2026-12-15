"""Recompute all RC.5 campaigns with their original proxy and client policies."""
import json
from pathlib import Path
import unittest

from gap.goal import assess as prior_targets
from gap.parity import assess
from gap.run import report, load_mode


ROOT = Path(__file__).parent / "ovh-rc5-2026-12-13"


def read(path):
    return json.loads(path.read_text())


def rows(suite):
    return [json.loads(line) for line in (ROOT / suite / "windows.jsonl").read_text().splitlines()]


class RC5Evidence(unittest.TestCase):
    def test_matched_binaries_and_targets(self):
        for suite in ("paired", "final", "repeat"):
            path = ROOT / suite
            self.assertEqual(prior_targets(path), read(path / "goal.json"))
            result = assess(path)
            self.assertEqual(result, read(path / "parity.json"))
            self.assertEqual(result["pass"], suite != "paired")
            self.assertEqual(len(result["rounds"]), 3)
            if suite != "paired":
                self.assertTrue(result["every_round_nginx_pass"])
                medians = read(path / "summary.json")["medians"]
                control = medians["fast-rc4-page-pin-mi-default/fixed"]
                candidate = medians[result["candidate"] + "/fixed"]
                self.assertLessEqual(candidate["pss_mib"], control["pss_mib"])
        self.assertEqual(read(ROOT / "final/manifest.json")["binaries"],
                         read(ROOT / "repeat/manifest.json")["binaries"])

    def test_unrestricted_control_preserves_misses(self):
        rejected, = [r for r in rows("final-burst") if r["issues"]]
        self.assertEqual((rejected["trial"], rejected["label"]), (1, "mix"))
        load = rejected["load"]
        self.assertEqual((load["scheduled"], load["missed"], load["valid"]), (30000, 67, 29933))
        self.assertEqual((load["first_missed_seq"], load["last_missed_seq"]), (23686, 23752))
        self.assertEqual(load["failures"], {})
        for key in ("metrics", "origin"):
            count = rejected["after"][key]["requests"] - rejected["before"][key]["requests"]
            self.assertEqual(load["valid"], count)
        for row in rows("unrestricted"):
            self.assertEqual(load_mode("burst-comparison", row["name"]), "load-legacy")
            for phase in ("warmup", "load"):
                self.assertEqual(row[phase]["open_conn_cap"], 0)

    def test_all_measurements(self):
        env = read(ROOT / "environment.json")
        identities = set()
        total = 0
        for profile, suites in {
            "initial": ["reference", "initial-training", "speed"],
            "direct": ["direct-training", "direct", "paired", "paired-burst"],
            "final": ["train-join", "filters", "final", "final-burst", "repeat", "unrestricted"],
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
                self.assertEqual(s["rejected"], int(suite == "final-burst"))
                total += s["windows"]
                if m["suite"] == "train-join":
                    self.assertEqual(read(path / "checks.json")["load"], rows(suite)[0]["load"])
                    self.assertEqual(s["valid"], 20000)
        self.assertEqual(len(identities), 1)
        self.assertEqual(total, 177)
        self.assertEqual(env["cleanup"]["remaining_de1"],
                         dict(cores=0, instances=0, private_networks=0, subnets=0))
