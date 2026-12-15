"""Small deterministic tests without Docker, network or a running controller."""
import json
from pathlib import Path
import tempfile
import unittest

from report import compare, percentile, summarize


def fixture(platform):
    def sample(i):
        keys = ["controller", "workload", "docker", "containerd"]
        if platform == "dokploy":
            keys.extend(["postgres", "traefik"])
        unit = dict(cpu_us=50_000 * i, memory=3 * 2**20, inactive_file=2**20)
        return dict(t=i / 2, units=dict.fromkeys(keys, unit))

    def deployment(i):
        ok = dict(t=1, revision=i, code=200)
        return dict(revision=i, image_id=str(i), job=str(i), previous=dict(revision=i-1),
                    first_s=1, success_observed_s=2, confirmed_s=3, api_ack_observed_s=0.1,
                    probes=[dict(t=0.1, revision=None, code=502)] + [ok] * 5)

    counts = dict(latency_us={"200": 15}, success=15, errors={"transport": 1})
    load = dict(counts=counts, concurrency=16, seconds=15, generator_cpu_seconds=3)
    interval = dict(samples=[sample(i) for i in range(31)], load=load)
    return dict(platform=platform, cpus=4, kernel="test", docker="test", created="test",
                arch="test", ram_bytes=2**32, rounds=[dict(idle=interval, loaded=interval)] * 3,
                deployments=[deployment(i) for i in (1, 2, 3)])


class ReportTests(unittest.TestCase):
    def test_numeric_nearest_rank_and_aggregate(self):
        self.assertEqual(percentile({"100": 1, "9": 99}, .99), .009)
        for platform, size in (("kaien", 1), ("dokploy", 3)):
            row = summarize(fixture(platform))["medians_and_totals"]
            self.assertEqual(row["loaded_platform_mib"], size * 2)
            self.assertEqual(row["idle_platform_cpu_pct"], size * 10)
            self.assertEqual(row["valid"], 45)
            self.assertEqual(row["errors"], 3)
            self.assertEqual(row["deploy_errors"], 3)

    def test_requires_stable_serving(self):
        record = fixture("kaien")
        record["deployments"][0]["probes"].pop()
        with self.assertRaises(ValueError):
            summarize(record)

    def test_rejects_mismatched_images(self):
        with tempfile.TemporaryDirectory() as name:
            folder = Path(name)
            for platform in ("dokploy", "kaien"):
                record = fixture(platform)
                if platform == "kaien":
                    record["deployments"][1]["image_id"] = "different"
                (folder / f"{platform}.json").write_text(json.dumps(record))
            with self.assertRaisesRegex(ValueError, "Different images"):
                compare(folder)


if __name__ == "__main__":
    unittest.main()
