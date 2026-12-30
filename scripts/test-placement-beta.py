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
        "168", "EUR", "0", "0", "none", "unasked", "no", "different",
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
        result = report(response(1, repeat="none", hours="", repeat_revision="unknown"))
        self.assertEqual(result["no_return"], 1)
        self.assertEqual(result["watch_unasked"], 1)
        self.assertEqual(result["guided_sessions"], 1)

    def test_exact_threshold_and_missing_data(self):
        rows = [response(1, watch="requested"), response(2, watch="requested"),
                response(3, actual="1"), response(4, repeat="assisted"),
                response(5, first="assisted", minutes="", repeat="pending", hours="", actual="", repeat_revision="unknown")]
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
                        response(4, first="failed", repeat="pending", minutes="", hours="", actual="", repeat_revision="unknown"))
        self.assertEqual(result["unaided_within_week"], 0)
        self.assertEqual(result["healthy"], 3)
        self.assertEqual(result["blockers"], {})
        self.assertEqual(result["blocker_details_withheld"], 1)
        self.assertFalse(result["review_watch"])

    def test_legacy_versions_are_readable_but_revision_needs_attestation(self):
        for version in ("0.20.0", "0.21.0", "0.22.0"):
            self.assertEqual(report(response(1, version=version))["healthy"], 1)
        rows = [response(i, watch="requested") for i in range(1, 6)]
        old_csv = ",".join(beta["LEGACY_FIELDS"]) + "\n" + "".join(
            row.rsplit(",", 1)[0] + "\n" for row in rows)
        result = beta["summarize"](io.StringIO(old_csv))
        self.assertEqual(result["healthy"], 5)
        self.assertEqual(result["repeat_revision_unverified"], 5)
        self.assertEqual(result["unaided_within_week"], 0)
        self.assertFalse(result["review_watch"])

    def test_gate_requires_different_revision_and_explicit_request(self):
        rows = [response(i, watch="requested") for i in range(1, 6)]
        self.assertTrue(report(*rows)["review_watch"])
        self.assertFalse(report(*[row.replace("requested", "unasked") for row in rows])["review_watch"])
        self.assertFalse(report(*[row.replace("requested", "declined") for row in rows])["review_watch"])
        result = report(*[row.replace("different", "same") for row in rows])
        self.assertFalse(result["review_watch"])
        self.assertEqual(result["repeat_same_revision"], 5)
        self.assertFalse(report(*[row.replace("different", "unknown") for row in rows])["review_watch"])
        self.assertFalse(report(*[row.replace(",168,", ",169,") for row in rows])["review_watch"])
        self.assertTrue(report(*[row.replace(",168,", ",1,") for row in rows])["review_watch"])

    def test_private_blockers_time_assistance_and_withdrawal(self):
        rows = [response(1, blocker="dns", watch="requested", minutes="8"),
                response(2, blocker="dns", watch="requested", minutes="16"),
                response(3, blocker="dns", first="assisted", minutes="30"),
                response(4, blocker="tls"), response(5)]
        result = report(*rows)
        self.assertEqual(result["blockers"], {"dns": 3})
        self.assertEqual(result["biggest_observed_blockers"], ["dns"])
        self.assertIn("dns", result["blocker_actions"])
        self.assertEqual(result["blocker_details_withheld"], 1)
        self.assertEqual(result["median_first_unaided_minutes"], 12)
        self.assertEqual(result["median_first_assisted_minutes"], 30)
        self.assertEqual(result["first_unaided"], 4)
        self.assertTrue(result["review_watch"])
        withdrawn = report(*rows[1:])
        self.assertEqual(withdrawn["operators"], 4)
        self.assertFalse(withdrawn["review_watch"])
        self.assertEqual(withdrawn["biggest_observed_blockers"], [])
        self.assertEqual(withdrawn["blockers"], {})
        self.assertEqual(withdrawn["blocker_actions"], {})

    def test_tied_blockers_and_unknown_times_stay_explicit(self):
        rows = [response(i, blocker="dns" if i <= 3 else "tls", minutes="")
                for i in range(1, 7)]
        result = report(*rows)
        self.assertEqual(result["biggest_observed_blockers"], ["dns", "tls"])
        self.assertEqual(set(result["blocker_actions"]), {"dns", "tls"})
        self.assertEqual(result["first_time_missing"], 6)
        self.assertIsNone(result["median_first_healthy_minutes"])
        self.assertIsNone(result["median_first_unaided_minutes"])
        self.assertIsNone(result["median_first_assisted_minutes"])

    def test_recovery_volunteering_is_not_completed_drill_or_watch_consent(self):
        result = report(response(1, recovery="volunteer"))
        self.assertEqual(result["recovery_volunteers"], 1)
        self.assertEqual(result["watch_requests"], 0)
        self.assertNotIn("recovery_completed", result)
        self.assertFalse(result["review_watch"])

    def test_fail_closed_without_echo(self):
        for rows in [(response(1), response(1)), (response(11),), (response(1, consent="no"),),
                     (response(1, blocker="private@example.org"),), (response(1, minutes="-2"),), (response(1, minutes="0"),),
                     (response(1, hours="0"),), (response(1, repeat_revision="private"),),
                     (response(1, watch="interested"),), (response(1, consent=" yes"),),
                     (response(1, repeat="pending", hours=""),),
                     (response(1, first="failed"),), (response(1).strip() + ",private",)]:
            with self.assertRaisesRegex(ValueError, "^invalid or duplicate response at row [23]$"):
                report(*rows)
        with self.assertRaises(ValueError):
            beta["summarize"](io.StringIO("name,email\n"))
        self.assertFalse(report()["review_watch"])


if __name__ == "__main__":
    unittest.main()
