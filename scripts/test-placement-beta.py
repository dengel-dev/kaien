#!/usr/bin/env python3
"""Exercise the beta worksheet with synthetic responses only."""
import io
import runpy
import unittest
from pathlib import Path

beta = runpy.run_path(str(Path(__file__).with_name("placement-beta.py")))
header = ",".join(beta["FIELDS"]) + "\n"


def response(slot, **changes):
    values = dict(zip(beta["FIELDS"], (
        str(slot), "yes", "0.21.0", "new", "guided", "unaided", "12", "unaided",
        "168", "EUR", "0", "0", "none", "unasked", "no",
    ), strict=True))
    values.update(changes)
    return ",".join(values.values()) + "\n"


def report(*rows):
    return beta["summarize"](io.StringIO(header + "".join(rows)))


class Cohort(unittest.TestCase):
    def test_cost_and_requests_alone_do_not_count_as_returns(self):
        rows = [response(i, watch="requested", repeat="assisted") for i in range(1, 6)]
        self.assertFalse(report(*rows)["review_watch"])
        rows = [response(i) for i in range(1, 6)]
        self.assertFalse(report(*rows)["review_watch"])
        result = report(response(1, repeat="none", hours=""))
        self.assertEqual(result["no_return"], 1)
        self.assertEqual(result["watch_unasked"], 1)
        self.assertEqual(result["guided_sessions"], 1)

    def test_exact_threshold_and_missing_data(self):
        rows = [response(1, watch="requested"), response(2, watch="requested"),
                response(3, actual="1"), response(4, repeat="assisted"),
                response(5, first="assisted", minutes="", repeat="pending", hours="", actual="")]
        self.assertFalse(report(*rows[:4])["review_watch"])
        summary = report(*rows)
        self.assertTrue(summary["review_watch"])
        self.assertEqual(summary["unaided_within_week"], 3)
        self.assertEqual(summary["first_assisted"], 1)
        self.assertEqual(summary["repeat_assisted"], 1)
        self.assertEqual(summary["over_estimate"], 1)
        self.assertEqual(summary["missing_cost_pair"], 1)
        self.assertEqual(summary["first_time_missing"], 1)
        self.assertEqual(summary["median_first_healthy_minutes"], 12)
        self.assertNotIn("slot", summary)

    def test_late_missing_or_failed(self):
        result = report(response(1, hours="169"), response(2, hours=""),
                        response(3, repeat="failed", hours="", blocker="dns"),
                        response(4, first="failed", repeat="pending", minutes="", hours="", actual=""))
        self.assertEqual(result["unaided_within_week"], 0)
        self.assertEqual(result["healthy"], 3)
        self.assertEqual(result["blockers"], {"dns": 1})
        self.assertFalse(result["review_watch"])

    def test_fail_closed_without_echo(self):
        for rows in [(response(1), response(1)), (response(11),), (response(1, consent="no"),),
                     (response(1, blocker="private@example.org"),), (response(1, minutes="-2"),),
                     (response(1, first="failed"),), (response(1).strip() + ",private",)]:
            with self.assertRaisesRegex(ValueError, "^invalid or duplicate response at row [23]$"):
                report(*rows)
        with self.assertRaises(ValueError):
            beta["summarize"](io.StringIO("name,email\n"))
        self.assertFalse(report()["review_watch"])


if __name__ == "__main__":
    unittest.main()
