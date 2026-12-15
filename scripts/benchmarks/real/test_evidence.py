"""Regression cases for incomplete and negative evidence."""

import unittest

from evidence import RATES, traffic, window, workload


def sample(kind="api", trial=1):
    seconds = 3 if trial else 1
    n = RATES[kind] * seconds

    def snapshot(t):
        return {
            "t": t,
            "data": {
                k: {"cpu_us": t * 100, "memory": 2**20, "inactive_file": 0}
                for k in ("engine", "apps", "proxy")
            },
        }

    return {
        "platform": "kaien",
        "kind": "load",
        "workload": kind,
        "trial": trial,
        "rate": RATES[kind],
        "secs": seconds,
        "elapsed_ms": 1000 * seconds,
        "valid": n,
        "scheduled": n,
        "missed": 0,
        "errors": 0,
        "start": snapshot(0),
        "end": snapshot(seconds),
        "p50_us": 320,
        "p95_us": 401,
        "p99_us": 562,
    }


def campaign():
    def event(kind, **row):
        return {"platform": "kaien", "kind": kind, **row}

    first = event("revision", revision="r1", image="a")
    return (
        [first]
        + [sample(kind, i) for i in range(11) for kind in RATES]
        + [
            event("cutover", old="r1", next="r2", held="r1"),
            event("revision", revision="r2", image="b"),
            event("retired", verified=True, revision="r1"),
            first.copy(),
            event("complete", revision="r1"),
        ]
    )


class Evidence(unittest.TestCase):
    def test_generator_misses_and_counter_resets(self):
        row = sample()
        row.update(
            rate=24000, scheduled=48000, valid=47997, errors=3, missed=2, seconds=2
        )
        for key, t in [("start", 0), ("end", 2)]:
            s = row[key]
            s.update(t=t, mem_available_kib=8192, host_busy_s=t * 4)
            del s["data"]["apps"]
            s["data"]["kaien"] = s["data"].pop("proxy")
        self.assertEqual(traffic(row)["host_cores"], 4)
        row["missed"] = 4
        with self.assertRaises(ValueError):
            traffic(row)
        row["missed"] = 2
        row["start"]["host_busy_s"] = 10
        with self.assertRaises(ValueError):
            traffic(row)

    def test_components(self):
        row = window(sample())
        self.assertEqual(row["stack_us"], 1)
        self.assertEqual(row["stack_mib"], 3)
        self.assertAlmostEqual(row["platform_us"], 1 / 3)

    def test_short_reset_missing(self):
        for key, val in (
            ("elapsed_ms", 2200),
            ("valid", 899),
            ("missed", 1),
            ("p99_us", 300),
        ):
            with self.assertRaises(ValueError):
                window({**sample(), key: val})
        row = sample()
        row["start"]["data"]["apps"]["cpu_us"] = 901
        with self.assertRaises(ValueError):
            window(row)

    def test_failed_upgrade_is_counted(self):
        rows = campaign()
        for row in rows:
            if row.get("workload") == "ws":
                row.update(
                    errors=row["scheduled"],
                    valid=0,
                    p50_us=None,
                    p95_us=None,
                    p99_us=None,
                )
        stats = workload(rows, "kaien")
        self.assertEqual(stats["ws"]["errors"], 3000)
        self.assertIsNone(stats["ws"]["p95"])
        self.assertEqual(stats["api"]["valid"], 9000)

    def test_incomplete_or_repeated_trials(self):
        rows = campaign()
        for partial in (rows[:-1], rows[1:], rows[:4] + rows[5:]):
            with self.assertRaises(ValueError):
                workload(partial, "kaien")
        rows[5] = rows[1]
        with self.assertRaises(ValueError):
            workload(rows, "kaien")

    def test_wrong_version_and_false_restore(self):
        for index, field, bad in [
            (-5, "next", "r1"),
            (-4, "image", "a"),
            (-3, "verified", False),
            (-2, "image", "b"),
        ]:
            rows = campaign()
            rows[index][field] = bad
            with self.assertRaises(ValueError):
                workload(rows, "kaien")

    def test_record_control_loss_but_reject_regression(self):
        for key in ["old", "held"]:
            rows = campaign()
            rows[-5][key] = None
            self.assertFalse(workload(rows, "original")["continuity"])
            with self.assertRaises(ValueError):
                workload(rows, "kaien")


if __name__ == "__main__":
    unittest.main()
