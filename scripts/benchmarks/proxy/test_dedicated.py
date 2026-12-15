"""Verify the recorded OVH comparisons and the rejection paths."""
import unittest
from pathlib import Path

from report import read_run
from study import closed, deployments, profile

DATA = Path(__file__).parent / "ovh-2026-12-13"


class DedicatedEvidence(unittest.TestCase):
    def test_completed_and_interrupted_baselines(self):
        meta, summary, rows = read_run(DATA / "baseline")
        result = profile("baseline", meta, summary, rows)
        self.assertTrue(result["qualified"])
        self.assertEqual(sum(r["load"]["valid"] for r in rows), 10_800_000)
        self.assertEqual(result["rates"][5000]["pingora"]["new_sockets"], 50)
        self.assertEqual(result["rates"][5000]["pingora-pool1"]["new_sockets"], 14305)
        self.assertFalse((DATA / "interrupted" / "summary.json").exists())
        with self.assertRaises(ValueError):
            profile("baseline", meta, summary, rows[:-1])

    def test_png_isolation_and_scheduled_misses(self):
        image = profile("image", *read_run(DATA / "image"))
        self.assertTrue(image["qualified"])
        for rate in image["rates"].values():
            self.assertEqual(rate["pingora-cache"]["origin_requests"], 0)
            self.assertEqual(rate["pingora"]["origin_requests"], rate["pingora"]["scheduled"])
        stress = profile("stress", *read_run(DATA / "stress"))
        self.assertFalse(stress["qualified"])
        self.assertEqual(stress["runner_rejected"], 17)
        self.assertEqual(sum(x["missed"] for level in stress["rates"].values()
                             for x in level.values()), 8370)

    def test_closed_loop_and_worker_pair(self):
        meta, summary, rows = read_run(DATA / "closed")
        result = closed(meta, summary, rows)
        self.assertEqual(round(result["nginx"]["rps"]["median"]), 154772)
        rows[0]["load"]["valid"] -= 1
        with self.assertRaises(ValueError):
            closed(meta, summary, rows)
        meta, summary, rows = read_run(DATA / "tuning")
        result = closed(meta, summary, rows, "tuning")
        self.assertEqual(round(result["pingora-auto"]["rps"]["median"]), 107004)
        next(r for r in rows if r["name"] == "pingora-auto")["after"]["pingora"]["workers"] = 4
        with self.assertRaises(ValueError):
            closed(meta, summary, rows, "tuning")

    def test_updates_are_separate_from_initial_deployment(self):
        report = deployments(DATA / "deployments.jsonl")
        self.assertEqual(report["update_probes"], 1246)
        self.assertAlmostEqual(report["updates"]["first_s"]["median"], 1.26333, places=4)
        self.assertAlmostEqual(report["updates"]["verified_s"]["median"], 6.47391, places=4)


if __name__ == "__main__":
    unittest.main()
