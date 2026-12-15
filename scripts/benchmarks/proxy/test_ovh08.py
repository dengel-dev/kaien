"""Replay the complete 0.8 measurements, including rejected-window checks."""
from contextlib import redirect_stdout
import gzip
from io import StringIO
import json
from pathlib import Path
import unittest

from campaign import report
from flame import read_folded

ARCHIVE = Path(__file__).parent / "ovh-08-2026-12-13"


class DedicatedEvidence(unittest.TestCase):
    def test_compare_and_replay(self):
        env = json.loads((ARCHIVE / "environment.json").read_text())
        identities = set()
        total = 0
        for suite, windows in {"smoke": 30, "main": 78, "builds": 48, "followup": 48}.items():
            folder = ARCHIVE / suite
            with redirect_stdout(StringIO()):
                report(folder)
            summary = json.loads((folder / "summary.json").read_text())
            self.assertEqual((summary["windows"], summary["rejected"]), (windows, 0))
            meta = json.loads((folder / "manifest.json").read_text())
            self.assertEqual(meta["seconds"], 3 if suite == "smoke" else 15)
            self.assertEqual(meta["rounds"], 1 if suite == "smoke" else 3)
            identities.add(tuple(meta[h]["machine"] for h in ("server", "client")))
            for binary, digest in meta["binaries"].items():
                self.assertEqual(env["sha256"][binary], digest)
            for group in summary["groups"].values():
                self.assertEqual((group["response_failures"], group["missed"]), (0, 0))
                if suite != "smoke":
                    total += group["valid"]
        self.assertEqual(len(identities), 1)
        self.assertEqual(total, 151843243)

    def test_samples_and_training(self):
        for run in ("base4", "rc4", "rc16", "training"):
            checks = json.loads((ARCHIVE / run / "checks.json").read_text())
            self.assertEqual(checks["load"]["errors"], 0)
            self.assertGreater(checks["load"]["valid"], 0)
        for run, count in (("base4", 4652), ("rc4", 4658), ("rc16", 10444)):
            with gzip.open(ARCHIVE / run / "cpu.folded.gz", "rt") as f:
                self.assertEqual(sum(read_folded(f).values()), count)


if __name__ == "__main__":
    unittest.main()
