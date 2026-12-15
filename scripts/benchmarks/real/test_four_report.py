"""Rehearse the operator workflow with synthetic time and a deterministic load."""

import copy
import unittest
from unittest.mock import patch

import four
import four_report
from test_four_change_report import capture
from test_qualification import deploy, trial


def simulate(target, fixed=False):
    rows = [deploy(0), deploy(1)]
    clock = -2000
    template = trial(True)[2]
    c = four.c

    def emit(kind, **fields):
        rows.append(dict(kind=kind, **fields))

    def snap(paths):
        nonlocal clock
        clock += 1
        data = copy.deepcopy(template["start"])
        data["t"] = clock
        data["data"] = {name: data["data"]["kaien"] for name in paths}
        return data

    def measure(load, paths, count, rate, secs, kind, i):
        nonlocal clock
        row = copy.deepcopy(template)
        n = rate * secs
        passed = rate <= 16000
        missed = 0 if passed else n // 2
        row.update(
            kind=kind,
            rate=rate,
            duration=secs,
            seconds=secs,
            scheduled=n,
            valid=n - missed,
            missed=missed,
            errors=missed,
            trial=i,
            start=snap(paths),
        )
        clock += secs
        row.update(end=snap(paths))
        row["paced"].update(attempted=n - missed, late_misses=missed)
        rows.append(row)
        return passed

    with (
        patch.object(c, "target", target, create=True),
        patch.object(c, "save", emit),
        patch.object(c, "progress"),
        patch.object(c, "snapshot", snap),
        patch.object(c, "measure", measure),
        patch.object(c.time, "sleep"),
        patch.object(
            c.g,
            "groups",
            return_value=four_report.SERVICES[target] | {"apps", "engine"},
        ),
        patch.object(c.g, "sample", return_value={"revision": 1}),
        patch.object(four, "generator"),
    ):
        if fixed:
            four.sustained(target, None)
        else:
            four.common(target, None)
            c.capacity(None, None, 1)
    if not fixed:
        rows.extend(capture(target))
    emit("complete", clean=True)
    for row in rows:
        row["platform"] = target
    return rows


class Series(unittest.TestCase):
    def test_fixed_soak_retains_failures(self):
        for target in four.TARGETS:
            rows = simulate(target, True)
            result = four_report.analyze(rows, target, True)
            self.assertEqual(result["challenge"]["passed"], 0)
            self.assertEqual(result["sustained"]["scheduled"], 14_400_000)
            self.assertEqual(result["sustained"]["missed"], 7_200_000)
            self.assertEqual(result["sustained"]["passed"], 0)
            rows[-3]["rate"] = 4000
            with self.assertRaises(ValueError):
                four_report.analyze(rows, target, True)

    def test_equal_load_is_not_capacity(self):
        for target in four.TARGETS:
            with self.subTest(target=target):
                result = four_report.analyze(simulate(target), target)
                self.assertEqual(result["challenge"]["passed"], 0)
                self.assertEqual(result["challenge"]["missed"], 1440000)
                self.assertEqual(result["equal"]["passed"], 10)
                self.assertEqual(result["capacity"]["confirmed"], 16000)
                self.assertEqual(result["changes"]["changes"], 30)

    def test_reject_incomplete_or_incomparable(self):
        for i, patch_row in [
            (2, {"rate": 3999}),
            (5, {"trial": 0}),
            (11, {"valid": 288000}),
            (18, {"duration": 1}),
            (22, {"platform": "compose"}),
            (-1, {"clean": False}),
        ]:
            rows = simulate("kaien")
            rows[i].update(patch_row)
            with self.subTest(index=i), self.assertRaises(ValueError):
                four_report.analyze(rows, "kaien")
        rows = simulate("kaien")
        with self.assertRaises(ValueError):
            four_report.analyze([r for r in rows if r["kind"] != "soak"], "kaien")
