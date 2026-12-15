"""Synthetic load, evidence mutations and independent accounting checks."""

import copy
import json
import unittest

from four_change_report import HASHES, SERVICES, verify
from test_qualification import trial


def capture(target):
    rows = []
    template = trial(True)[2]
    clock = 0

    def window(phase, n, prev=1, rev=1, change=None):
        nonlocal clock
        row = copy.deepcopy(template)
        row.update(
            platform=target,
            kind="traffic",
            phase=phase,
            trial=n,
            change=change,
            previous=prev,
            revision=rev,
            scheduled=8000,
            valid=8000,
            duration=2,
            seconds=2,
        )
        row["paced"].update(
            attempted=8000,
            revisions={str(prev): 0, str(rev): 8000},
            revision_sha256={str(v): HASHES[str(v)] for v in (prev, rev)},
        )
        for field, t in (("start", clock), ("end", clock + 2)):
            row[field].update(
                t=t,
                host_busy_s=t * 3,
                mem_available_kib=8192,
                data={
                    k: {
                        "cpu_us": int(t * 400000),
                        "memory": 3 << 20,
                        "inactive_file": 1 << 20,
                    }
                    for k in SERVICES[target] | {"engine"}
                },
            )
        rows.append(row)
        clock += 2.125

    for j in range(5):
        window("steady", j)
    for i in range(30):
        prev, rev = 1 + i % 3, 1 + (i + 1) % 3
        start = clock + 0.125
        if not i:
            origin = start
        window("build", 0, prev, rev, i)
        if i == 0:
            window("build", 1, prev, rev, i)
        end = clock - 0.25
        commit, image = f"{i:040x}", f"sha256:{i:064x}"
        probes = [{"code": 200, "t": t / 10, "revision": rev} for t in range(1, 6)]
        if i == 0:
            probes.insert(0, {"code": 502, "t": 0.01, "revision": None})
        dep = {
            "revision": rev,
            "previous": prev,
            "probes": probes,
            "first": 0.1,
            "ready": 0.5,
            "terminal": 0.3,
            "image": image,
            "runtime": image,
        }
        rows.append(
            {
                "kind": "change",
                "platform": target,
                "trial": i,
                "revision": rev,
                "previous": prev,
                "commit": commit,
                "image": image,
                "verified_commit": commit,
                "deploy": dep,
                "verification_retries": 1 if i == 0 else 0,
                "clone_s": 0.1,
                "build_s": 0.5,
                "push_s": 0.1,
                "delivery_s": 0.8,
                "start_s": start,
                "end_s": end,
                "total_s": end - start,
            }
        )
    for j in range(5):
        window("settled", j)
    rows.append(
        {
            "kind": "changes_done",
            "platform": target,
            "changes": 30,
            "elapsed_s": end - origin,
            "revision": 1,
            "commit": commit,
            "image": image,
            "verification_retries": 1,
        }
    )
    return rows


class Changes(unittest.TestCase):
    def test_platforms(self):
        for target in SERVICES:
            data = verify(capture(target), target)
            json.dumps(data, allow_nan=False)
            with self.subTest(target=target):
                self.assertEqual(data["median_s"], 1.75)
                self.assertEqual(data["active_s"], 30 * 1.75 + 2.125)
                self.assertEqual(data["elapsed_s"], 31 * 2.125 - 0.375)
                self.assertEqual(data["verification_retries"], 2)
                self.assertEqual(data["probe_errors"], 1)
                self.assertEqual(data["probes"], 151)
                phase = data["build"]
                self.assertEqual(phase["windows"], 31)
                self.assertEqual(phase["valid_rps"], 4000)
                self.assertEqual(phase["gap_s"], 30 * 0.125)
                self.assertEqual(phase["host_cores"], 3)
                self.assertEqual(phase["platform_us"], 100 * len(SERVICES[target]))
                self.assertEqual(phase["platform_mib"], 2 * len(SERVICES[target]))
                self.assertEqual(phase["valid"], sum(phase["revision_counts"].values()))

    def test_traffic_errors_do_not_become_probe_failures(self):
        rows = capture("kaien")
        row = rows[5]
        row.update(valid=7993, missed=3, errors=7)
        row["paced"].update(
            attempted=7997,
            invalid_responses=3,
            transport_errors=1,
            late_misses=2,
            queue_misses=1,
            revisions={"1": 100, "2": 7893},
        )
        result = verify(rows, "kaien")
        build = result["build"]
        self.assertEqual(build["scheduled"], 31 * 8000)
        self.assertEqual(build["failed_attempts"], 4)
        self.assertEqual(build["missed"], 3)
        self.assertEqual(build["revision_counts"]["1"], 80100)
        self.assertEqual(result["probe_errors"], 1)

    def test_no_replies(self):
        rows = capture("kaien")
        for r in rows[:5]:
            r.update(valid=0, errors=8000)
            r["paced"].update(transport_errors=8000, revisions={"1": 0})
            for k in ("p50_us", "p95_us", "p99_us"):
                del r[k]
        phase = verify(rows, "kaien")["steady"]
        self.assertEqual(phase["failed_attempts"], 40000)
        self.assertIsNone(phase["p95_us"])
        self.assertIsNone(phase["platform_us"])

    def test_fail_closed(self):
        for i, k, v in [
            (0, "phase", "build"),
            (5, "change", 1),
            (5, "trial", 1),
            (5, "scheduled", 1),
            (5, "previous", 3),
            (5, "seconds", 9),
            (7, "verified_commit", "wrong"),
            (7, "image", "sha256:" + "a" * 64),
            (7, "start_s", 0),
            (7, "delivery_s", 0.1),
            (7, "total_s", 9),
            (-1, "elapsed_s", 0),
            (-1, "changes", 29),
            (-1, "revision", 3),
        ]:
            rows = capture("kaien")
            rows[i][k] = v
            with self.subTest(i=i, k=k), self.assertRaises(ValueError):
                verify(rows, "kaien")

    def test_tampering(self):
        rows = capture("kaien")
        for bad in (
            rows[1:],
            rows[:-1],
            rows + rows[-1:],
            rows[:6] + rows[7:],
            rows[1:] + rows[:1],
        ):
            with self.assertRaises(ValueError):
                verify(bad, "kaien")
        for k in ("revisions", "revision_sha256"):
            rows = capture("kaien")
            del rows[5]["paced"][k]["1"]
            with self.assertRaises(ValueError):
                verify(rows, "kaien")
        rows = capture("kaien")
        rows[9]["commit"] = rows[9]["verified_commit"] = rows[7]["commit"]
        with self.assertRaisesRegex(ValueError, "repeated change"):
            verify(rows, "kaien")
        rows = capture("kaien")
        rows[5]["end"]["data"]["kaien"]["cpu_us"] = 0
        with self.assertRaisesRegex(ValueError, "CPU reset"):
            verify(rows, "kaien")
