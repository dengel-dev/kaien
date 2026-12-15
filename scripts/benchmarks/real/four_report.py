"""Recompute the four-platform matched series from all eight installations."""

import argparse
import hashlib
import itertools
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "dedicated"))
from report import density, release, summary

from four_change_report import SERVICES
from four_change_report import verify as changes
from qualification import check, finite, load_window, unique, unsigned, verify_pacing

TARGETS = ("compose", "kaien", "dokploy", "coolify")
ORDER = [x + "1" for x in TARGETS] + [x + "2" for x in reversed(TARGETS)]
EXTRA = ["dokploy3", "compose3", "coolify3", "kaien3"]
LABELS = {
    "compose": "Compose + Caddy",
    "kaien": "Kaien",
    "dokploy": "Dokploy",
    "coolify": "Coolify",
}


def window(row, target):
    unsigned(row, "trial", "rate", "duration", "missed", "valid", "scheduled", "errors")
    check(
        row["count"] == 1 and row["duration"] <= row["seconds"] <= row["duration"] + 4,
        "wrong window",
    )
    check(
        row["end"]["data"].keys() == SERVICES[target] | {"apps", "engine"},
        "unexpected platform services",
    )
    check("revisions" not in row["paced"], "multiple accepted bodies outside changes")
    verify_pacing(row)
    data = load_window(row)
    check(
        data["pass"]
        == (
            row["valid"] * 1000 >= row["scheduled"] * 999
            and row.get("p95_us", 20001) <= 20000
        ),
        "threshold mismatch",
    )
    return data


def aggregate(rows):
    stats = [load_window(r) for r in rows]
    valid = sum(r["valid"] for r in rows)
    result = {
        "valid": valid,
        "scheduled": sum(r["scheduled"] for r in rows),
        "passed": sum(r["pass"] for r in stats),
        "windows": len(rows),
        "missed": sum(r["missed"] for r in rows),
        "failed_attempts": sum(r["errors"] - r["missed"] for r in rows),
        "rps": valid / sum(r["seconds"] for r in rows),
    }
    for k in (
        "platform_us",
        "platform_MiB",
        "host_us",
        "p50_us",
        "p95_us",
        "p99_us",
        "client_cores",
        "stack_us",
        "stack_MiB",
    ):
        if k == "host_us":
            values = [
                (r["end"]["host_busy_s"] - r["start"]["host_busy_s"]) * 1e6 / r["valid"]
                for r in rows
                if r["valid"]
            ]
        else:
            values = [r[k] for r in stats if r[k] is not None]
        result[k] = summary(values) if values else [None] * 3
    return result


def analyze(rows, target, fixed=False):
    check(
        all(r["platform"] == target for r in rows)
        and rows[-1]["kind"] == "complete"
        and rows[-1]["clean"] is True,
        "incomplete run",
    )
    for i, prev in enumerate([None, 0]):
        r = rows[i]
        check(
            r["kind"] == "deploy"
            and r["trial"] == i
            and re.fullmatch("sha256:[0-9a-f]{64}", r["image"]),
            "invalid fixture",
        )
        release(r, prev, i, target)
    check(rows[0]["image"] != rows[1]["image"], "same fixture")
    samples = [r for r in rows if "start" in r and "end" in r]
    check(
        all(a["end"]["t"] <= b["start"]["t"] for a, b in itertools.pairwise(samples)),
        "overlap",
    )
    if fixed:
        check(
            [r["kind"] for r in rows[2:]]
            == ["startup"] + ["challenge"] * 10 + ["sustained", "route", "complete"],
            "incomplete fixed series",
        )
        for i, r in enumerate(rows[2:-2]):
            check(
                r["rate"] == (4000 if i == 0 else 48000)
                and r["duration"] == (300 if i == 11 else 6)
                and r["trial"] == (i - 1 if 1 <= i <= 10 else 0),
                "changed fixed window",
            )
            window(r, target)
        check(
            rows[-2]["phase"] == "sustained" and rows[-2]["revision"] == 1, "route lost"
        )
        return {
            "images": [r["image"] for r in rows[:2]],
            "start": rows[2]["start"]["t"],
            "end": rows[-3]["end"]["t"],
            "route_retries": [rows[-2]["retries"]],
            "startup": aggregate(rows[2:3]),
            "challenge": aggregate(rows[3:13]),
            "sustained": aggregate(rows[13:14]),
        }
    expected = (
        ["startup"]
        + ["challenge"] * 10
        + ["route", "settle"]
        + ["equal"] * 10
        + ["route"]
    )
    common = rows[2:26]
    check([r["kind"] for r in common] == expected, "missing common windows")
    report = {
        "images": [r["image"] for r in rows[:2]],
        "start": common[0]["start"]["t"],
    }
    for kind in ("startup", "settle", "challenge", "equal"):
        block = [r for r in common if r["kind"] == kind]
        for i, r in enumerate(block):
            check(
                r["duration"] == 6
                and r["trial"] == i
                and r["rate"] == (48000 if kind == "challenge" else 4000),
                "unequal load",
            )
            window(r, target)
        report[kind] = aggregate(block)
    routes = [r for r in common if r["kind"] == "route"]
    check(
        [r["phase"] for r in routes] == ["challenge", "equal"]
        and all(r["revision"] == 1 for r in routes),
        "route lost",
    )
    report["route_retries"] = [r["retries"] for r in routes]
    split = next(i for i, r in enumerate(rows) if r["kind"] == "traffic")
    capacity = rows[26:split]
    check(
        capacity[0]["kind"] == "idle"
        and capacity[-1]["kind"] == "bracket"
        and all(r["count"] == 1 for r in capacity),
        "one application required",
    )
    check(
        capacity[0]["end"]["data"].keys() == SERVICES[target] | {"engine", "apps"},
        "wrong idle services",
    )
    for r in capacity:
        if r["kind"] in ("warm", "fixed", "search", "confirm", "soak"):
            window(r, target)
        else:
            check(
                r["kind"] in ("idle", "bracket", "verified", "recovered", "failed_end"),
                "unexpected capacity record",
            )
    report["capacity"] = density(capacity, 1)
    report["changes"] = changes(rows[split:-1], target)
    report["end"] = samples[-1]["end"]["t"]
    return report


def collect(folder, order=None):
    if order is None:
        order = (
            ORDER + EXTRA
            if any((folder / (name + ".jsonl")).exists() for name in EXTRA)
            else ORDER
        )
    trials = {}
    binaries = {}
    last = -1
    for name in order:
        check(name in ORDER + EXTRA, "unknown run")
        stem = folder / name
        raw = stem.with_suffix(".jsonl").read_bytes()
        rows = [
            json.loads(
                line,
                object_pairs_hook=unique,
                parse_float=finite,
                parse_constant=finite,
            )
            for line in raw.splitlines()
        ]
        trial = analyze(rows, name[:-1], name in EXTRA)
        digests = stem.with_suffix(".sha256").read_text().splitlines()
        for binary, line in zip(("probe", "kaien"), digests, strict=True):
            digest, file = line.split()
            check(
                file == binary and re.fullmatch("[a-f0-9]{64}", digest), "bad manifest"
            )
            check(binaries.setdefault(binary, digest) == digest, "binary changed")
        check(trial["start"] > last, "duplicate or out of order trial")
        last = trial["end"]
        if trials:
            first = next(iter(trials.values()))
            check(first["images"] == trial["images"], "different base images")
            check(
                name in EXTRA
                or first["changes"]["commits"] == trial["changes"]["commits"],
                "different Git sequence",
            )
        trial["sha256"] = hashlib.sha256(raw).hexdigest()
        trials[name] = trial
    return {"order": order, "binaries": binaries, "trials": trials}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--single", choices=ORDER + EXTRA)
    args = parser.parse_args()
    print(
        json.dumps(
            collect(args.folder, [args.single] if args.single else None),
            indent=2,
            sort_keys=True,
            allow_nan=False,
        )
    )
