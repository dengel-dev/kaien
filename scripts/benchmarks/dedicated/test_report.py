import copy
import unittest

import report


def load(rate=1000, duration=6):
    def snap(t):
        return {
            "t": t,
            "host_busy_s": t / 2,
            "data": {
                k: {"cpu_us": t * 1000, "memory": 2**21, "inactive_file": 2**20}
                for k in ("apps", "engine", "edge")
            },
        }

    n = rate * duration
    return {
        "count": 1,
        "kind": "confirm",
        "trial": 0,
        "rate": rate,
        "seconds": duration,
        "duration": duration,
        "scheduled": n,
        "valid": n,
        "missed": 0,
        "errors": 0,
        "client_cores": 0.1,
        "p50_us": 120,
        "p95_us": 20000,
        "p99_us": 30000,
        "start": snap(0),
        "end": snap(duration),
    }


def samples():
    records = [
        {"kind": "idle", "count": 1, "end": load()["start"]},
        dict(load(4000), kind="warm"),
    ]
    for phase, r, d in [
        ("fixed", 250, 1),
        ("fixed", 1000, 1),
        ("fixed", 4000, 1),
        ("confirm", 4000, 6),
        ("soak", 4000, 300),
    ]:
        records.extend(
            dict(load(r, d), trial=i, kind=phase)
            for i in range(1 if phase == "soak" else 10)
        )
    return records + [
        {"kind": "verified", "count": 1},
        {
            "count": 1,
            "kind": "bracket",
            "short_pass": [250, 1000, 4000],
            "short_fail": [],
            "confirmed": 4000,
        },
    ]


class Data(unittest.TestCase):
    def test_denominator(self):
        block = [
            dict(load(), trial=i, missed=6, errors=6, valid=5994) for i in range(10)
        ]
        m = report.evaluate(block, "confirm", 1000)
        self.assertEqual(m["pass"], 10)
        self.assertEqual(m["valid"], 59940)
        self.assertEqual(m["errors"], 60)
        self.assertEqual(m["platform_MiB"][0], 1)
        self.assertEqual(m["stack_MiB"][0], 3)
        self.assertEqual(m["platform_us"][0], 1.001)
        block[0].update(missed=7, errors=7, valid=5993)
        block[1].update(p95_us=20001)
        self.assertEqual(report.evaluate(block, "confirm", 1000)["pass"], 8)
        block[2].update(seconds=1)
        with self.assertRaises(ValueError):
            report.evaluate(block, "confirm", 1000)

    def test_confirmation(self):
        records = samples()
        self.assertEqual(report.density(records, 1)["confirmed"], 4000)
        for index, changes in [
            (-3, {"p95_us": 20001}),
            (-4, {"p95_us": 20001}),
            (-4, {"trial": 0}),
            (-3, {"seconds": 2}),
            (-2, {"kind": "failed_end"}),
        ]:
            altered = copy.deepcopy(records)
            altered[index].update(changes)
            with self.assertRaises(ValueError):
                report.density(altered, 1)
        with self.assertRaises(ValueError):
            report.density(records[:4] + records[5:], 1)

    def test_clocks(self):
        with self.assertRaises(ValueError):
            report.evaluate(
                [dict(load(), trial=i, end=load(duration=1)["end"]) for i in range(10)],
                "confirm",
                1000,
            )

    def test_repeat(self):
        def deployed(i):
            return {
                "kind": "deploy",
                "trial": i,
                "revision": i,
                "previous": None if i == 0 else 0,
                "terminal": 2,
                "first": 1,
                "ready": 5,
                "runtime": str(i),
                "image": str(i),
                "probes": [{"t": j, "code": 200, "revision": i} for j in range(1, 6)],
            }

        system = {"name": "kaien", "images": {0: "0", 1: "1"}}
        data = [deployed(0), deployed(1), dict(load(4000), kind="warm")]
        data.extend(dict(load(4000), trial=i) for i in range(10))
        data.append({"kind": "verified", "rate": 4000, "confirmed": 10, "soak": None})
        data = [dict(r, platform="kaien") for r in data]
        self.assertEqual(report.followup(data, system, 4000, False, True)["run"], "cpu")
        with self.assertRaises(ValueError):
            report.followup(data, system, 4000, False)
        data.insert(-1, dict(load(4000, 300), kind="soak", platform="kaien"))
        data[-1]["soak"] = True
        self.assertEqual(
            report.followup(data, system, 4000, False)["loads"][-1]["pass"], 1
        )
        for i, changes in [
            (0, {"runtime": "x", "image": "x"}),
            (-2, {"p95_us": 30000}),
            (-1, {"confirmed": 9}),
            (-4, {"count": 10}),
        ]:
            altered = copy.deepcopy(data)
            altered[i].update(changes)
            with self.assertRaises(ValueError):
                report.followup(altered, system, 4000, False)
