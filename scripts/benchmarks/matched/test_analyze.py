import unittest

import analyze


class Evidence(unittest.TestCase):
    def test_bad_release(self):
        r = {
            "previous": 1,
            "revision": 2,
            "image": "input",
            "runtime": "input",
            "terminal": 1,
            "first": 1,
            "ready": 5,
            "probes": [{"code": 200, "revision": 2, "t": t} for t in range(1, 6)],
        }
        self.assertEqual(analyze.release(r, 1, 2, "kaien"), 0)
        for override in (
            {"runtime": "other"},
            {"ready": 4},
            {"previous": None},
            {"probes": r["probes"][:-1]},
        ):
            with self.assertRaises(ValueError):
                analyze.release({**r, **override}, 1, 2, "kaien")
        r["probes"][-1]["revision"] = 1
        with self.assertRaises(ValueError):
            analyze.release(r, 1, 2, "kaien")

    def test_cpu_and_missed_requests(self):
        def snapshot(t):
            return {
                "t": t,
                "data": {
                    k: {"cpu_us": t * 1000, "memory": 2**21, "inactive_file": 2**20}
                    for k in ("apps", "engine", "caddy")
                },
            }

        r = {
            "start": snapshot(0),
            "end": snapshot(1),
            "rate": 1000,
            "seconds": 1,
            "client_cores": 1,
            "scheduled": 1000,
            "valid": 998,
            "missed": 2,
            "errors": 2,
            "p50_us": 100,
            "p95_us": 200,
            "p99_us": 250,
        }
        w = analyze.load_window(r)
        self.assertFalse(w["pass"])
        self.assertEqual(w["stack_MiB"], 3)
        self.assertAlmostEqual(w["platform_us"], 1000 / 998)
        with self.assertRaises(ValueError):
            analyze.load_window({**r, "errors": 0})
        r.update(valid=0, errors=1000)
        self.assertIsNone(analyze.load_window(r)["stack_us"])

    def test_preview_requires_recovery_proof(self):
        rows = [
            {
                "trial": i,
                "commit": str(i),
                "image": str(i),
                "checks": dict.fromkeys(("runtime", "worker", "route"), "passed"),
                "stage_s": 3,
                "review_s": 1,
                "promote_s": 1,
                "recovery_s": 1,
                "restored": "0",
            }
            for i in range(11)
        ]
        rows.extend(
            [
                {
                    "post_switch_failure_s": 1,
                    "actions": ["cutover_reverted", "recovery_verified"],
                },
                {"clean": True},
            ]
        )
        self.assertEqual(analyze.previews(rows)["stage_s"], [3, 3, 3])
        for i, bad in [
            (1, {"restored": "other"}),
            (2, {"checks": {"route": "passed"}}),
            (-2, {"actions": ["cutover_reverted"]}),
            (-1, {"clean": False}),
        ]:
            with self.assertRaises(ValueError):
                analyze.previews(
                    [
                        dict(r, **bad) if j == i % len(rows) else r
                        for j, r in enumerate(rows)
                    ]
                )

    def test_pairing(self):
        rows = []
        for i in range(11):
            for kind in ["seed"] if not i else ["edit", "dependency"]:
                for arm in ("revision", "app"):
                    dep = "6.0.0" if kind == "dependency" else "7.0.0"
                    rows.append(
                        {
                            "mode": arm,
                            "kind": kind,
                            "trial": i,
                            "body": f"{kind}-{i}-{dep}",
                            "tree": arm,
                            "plan_hash": "same",
                            "cached": 1,
                            "build_export_s": 1,
                            "import_s": 1,
                            "prepare_s": 1,
                            "start_s": 1,
                            "total_s": 4,
                        }
                    )
        self.assertEqual(analyze.builders(rows)["edit"]["app_wins"], 0)
        for bad in (
            rows[:-1],
            rows + rows[:1],
            rows[1:] + [{**rows[0], "plan_hash": "other"}],
        ):
            with self.assertRaises(ValueError):
                analyze.builders(bad)
        with self.assertRaises(ValueError):
            analyze.builders(rows, True)


if __name__ == "__main__":
    unittest.main()
