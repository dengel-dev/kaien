#!/usr/bin/env python3
"""Summarize a private, opt-in placement exercise. No network or data export."""
import argparse
import csv
import json
import sys
from statistics import median
from collections import Counter

LEGACY_FIELDS = "slot consent version experience view first minutes repeat hours currency estimate actual blocker watch recovery".split()
FIELDS = LEGACY_FIELDS + ["repeat_revision"]
CHOICES = {
    "slot": set(map(str, range(1, 11))),
    "consent": {"yes"},
    "version": {"0.20.0", "0.21.0", "0.22.0"},
    "experience": {"new", "experienced"},
    "view": {"guided", "developer"},
    "first": {"unaided", "assisted", "failed", "pending"},
    "repeat": {"unaided", "assisted", "failed", "pending", "none"},
    "currency": {"EUR", "USD", "GBP"},
    "blocker": {"none", "install", "capacity", "price", "review", "dns", "tls", "deploy", "other"},
    "watch": {"requested", "declined", "unasked"},
    "recovery": {"volunteer", "no", "unasked"},
    "repeat_revision": {"different", "same", "unknown"},
}
HEALTHY = {"unaided", "assisted"}
# Broad categories only; never reproduce free text or identify a participant.
BLOCKER_ACTIONS = {
    "install": "Recheck the installation steps on a disposable controller.",
    "capacity": "Review observation freshness and peak capacity inputs.",
    "price": "Clarify incremental cost inputs and unknown charges.",
    "review": "Review the approval and expected revision instructions.",
    "dns": "Recheck both names and their A and AAAA records.",
    "tls": "Check certificate readiness for both names.",
    "deploy": "Inspect deployment history before retrying.",
    "other": "Ask privately which step blocked progress; keep details out of reports.",
}
MIN_BLOCKER_COUNT = 3


def summarize(source):
    table = csv.DictReader(source, strict=True)
    legacy = table.fieldnames == LEGACY_FIELDS
    if not legacy and table.fieldnames != FIELDS:
        raise ValueError("use the exact --template header")
    slots = set()
    times = []
    times_by_assistance = {"unaided": [], "assisted": []}
    counts = Counter()
    blockers = Counter()
    for line, row in enumerate(table, 2):
        def require(condition):
            if not condition:
                raise ValueError(f"invalid or duplicate response at row {line}")

        require(None not in row and None not in row.values())
        if legacy:
            row["repeat_revision"] = "unknown"
        for field, options in CHOICES.items():
            require(row[field] in options)
        require(row["slot"] not in slots)
        slots.add(row["slot"])
        for field in ("minutes", "hours", "estimate", "actual"):
            value = row[field]
            require(not value or (value.isascii() and value.isdecimal() and len(value) <= 15))

        healthy = row["first"] in HEALTHY
        returned = row["repeat"] in HEALTHY
        require(not row["minutes"] or (healthy and int(row["minutes"]) > 0))
        require(healthy or row["repeat"] == "pending")
        require(not row["hours"] or returned)
        require(not row["actual"] or healthy)
        require(not row["hours"] or int(row["hours"]) > 0)
        require(row["repeat"] not in {"pending", "none"} or row["repeat_revision"] == "unknown")
        if row["minutes"]:
            times.append(int(row["minutes"]))
            times_by_assistance[row["first"]].append(int(row["minutes"]))
        counts["first_failed"] += row["first"] == "failed"
        counts["first_pending"] += row["first"] == "pending"
        counts["repeat_failed"] += row["repeat"] == "failed"
        counts["no_return"] += row["repeat"] == "none"
        counts["watch_unasked"] += row["watch"] == "unasked"
        counts["watch_declined"] += row["watch"] == "declined"
        counts["new_operators"] += row["experience"] == "new"
        counts["guided_sessions"] += row["view"] == "guided"
        counts["healthy"] += healthy
        counts["first_unaided"] += row["first"] == "unaided"
        counts["first_assisted"] += row["first"] == "assisted"
        counts["first_time_missing"] += healthy and not row["minutes"]
        counts["repeat_assisted"] += row["repeat"] == "assisted"
        counts["repeat_pending"] += healthy and row["repeat"] == "pending"
        counts["repeat_time_missing"] += returned and not row["hours"]
        counts["repeat_revision_unverified"] += returned and row["repeat_revision"] == "unknown"
        counts["repeat_same_revision"] += returned and row["repeat_revision"] == "same"
        counts["unaided_within_week"] += (
            row["repeat"] == "unaided" and row["repeat_revision"] == "different"
            and bool(row["hours"]) and int(row["hours"]) <= 168
        )
        counts["watch_requests"] += row["watch"] == "requested"
        counts["recovery_volunteers"] += row["recovery"] == "volunteer"
        if row["blocker"] != "none":
            blockers[row["blocker"]] += 1
        if row["estimate"] and row["actual"]:
            difference = int(row["actual"]) - int(row["estimate"])
            counts["over_estimate" if difference > 0 else "at_or_below_estimate"] += 1
        else:
            counts["missing_cost_pair"] += 1

    visible_blockers = {name: count for name, count in sorted(blockers.items())
                        if count >= MIN_BLOCKER_COUNT}
    largest_count = max(blockers.values(), default=0)
    biggest = sorted(name for name, count in visible_blockers.items() if count == largest_count)
    return {
        "operators": len(slots),
        "median_first_healthy_minutes": median(times) if times else None,
        "median_first_unaided_minutes": median(times_by_assistance["unaided"]) if times_by_assistance["unaided"] else None,
        "median_first_assisted_minutes": median(times_by_assistance["assisted"]) if times_by_assistance["assisted"] else None,
        "healthy": counts["healthy"],
        "unaided_within_week": counts["unaided_within_week"],
        "watch_requests": counts["watch_requests"],
        **counts,
        "blockers": visible_blockers,
        "biggest_observed_blockers": biggest,
        "blocker_actions": {name: BLOCKER_ACTIONS[name] for name in biggest},
        "blocker_details_withheld": sum(count for name, count in blockers.items() if name not in visible_blockers),
        "review_watch": counts["healthy"] >= 5 and counts["unaided_within_week"] >= 3
                        and counts["watch_requests"] >= 2,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    args = parser.add_mutually_exclusive_group(required=True)
    args.add_argument("--template", action="store_true")
    args.add_argument("--summary", action="store_true", help="read private CSV from stdin")
    options = parser.parse_args()
    if options.template:
        print(",".join(FIELDS))
    else:
        try:
            print(json.dumps(summarize(sys.stdin), indent=2, sort_keys=True))
        except (ValueError, csv.Error, UnicodeError) as error:
            sys.exit(str(error) if type(error) is ValueError else "invalid CSV encoding or structure")
