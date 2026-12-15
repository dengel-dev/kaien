"""Reconcile scheduled starts in a verified four-platform evidence directory."""

import argparse
import hashlib
import json
from pathlib import Path

import four_report as four
from qualification import check, verify, verify_pacing

ORDER = ("earlier1", "matched1", "timed1", "timed2", "matched2", "earlier2")
HEADROOM = ("timed41", "timed51", "timed61", "timed62", "timed52", "timed42")
TIMED_HASH = "3e5e60c7fe666e2820384ae3b4b1bab6d2587df8e03068ec96b81674d1b380e2"
PINNED = {
    "earlier-probe": "e91e7b68ace56d86d62cb3702bb8a6f5b949f852e3e7510055560820384640cb",
    "matched-probe": "fdae4f7cb9a08d57f47eefa33e6ed4d690a4d537c620570dc2150b598e318520",
    "inline-kaien": "60c34b42b75fcff5c5043ef629a6f0e982be86e9a903519ab373326d4cc5ad2e",
}


def explain(row):
    verify_pacing(row)
    d = row["paced"]
    span = d["queue_capacity"] * 1_000_000_000 // row["rate"]
    # max_wake_us truncates. A reported 2666 us cannot rule out 2666666 ns.
    before_cutoff = (d["max_wake_us"] + 1) * 1000 <= span
    enqueue = d.get(
        "enqueue_expired", 0 if before_cutoff or not d["late_misses"] else None
    )
    late = d["late_misses"]
    attempts = d["attempted"]
    check(row["errors"] == row["scheduled"] - row["valid"], "wrong total")
    result = {
        "scheduled": row["scheduled"],
        "duration_s": row["seconds"],
        "valid_per_second": row["valid"] / row["seconds"],
        "valid": row["valid"],
        "attempted": attempts,
        "failed_attempts": attempts - row["valid"],
        "queue_full": d["queue_misses"],
        "expired": late,
        "cutoff_ns": span,
        "enqueue_expired": enqueue,
        "dispatch_expired": None if enqueue is None else late - enqueue,
        "dispatched_at_least_1ms_late": d["late_1ms"],
        "max_wake_us": d["max_wake_us"],
        "max_accepted_dispatch_us": d["max_dispatch_us"],
        "dials": d["dials"],
        "p95_us": row.get("p95_us"),
        "p99_us": row.get("p99_us"),
    }
    if "exchange_ns" in d and attempts:
        result.update(
            mean_busy_workers=d["exchange_ns"] / 1e9 / row["seconds"],
            mean_dispatch_wait_us=d["dispatch_wait_ns"] / 1000 / attempts,
            mean_exchange_us=d["exchange_ns"] / 1000 / attempts,
            exchange_over_span=d["exchange_over_span"],
            longest_exchange_ns=d["longest_exchange_ns"],
        )
    return result


def collect(folder):
    evidence = four.collect(folder, four.ORDER + four.EXTRA)
    results = {}
    for arm in evidence["order"]:
        raw = (folder / (arm + ".jsonl")).read_bytes()
        check(
            hashlib.sha256(raw).hexdigest() == evidence["trials"][arm]["sha256"],
            "changed evidence",
        )
        results[arm] = [
            dict(kind=r["kind"], trial=r["trial"], **explain(r))
            for r in map(json.loads, raw.splitlines())
            if r.get("rate") == 48000
            and r["kind"] in ("challenge", "confirm", "soak", "sustained")
        ]
    return {"binaries": evidence["binaries"], "windows": results}


def crossover(folder, workers=False, *, headroom=False):
    results = {}
    pins = PINNED.copy()
    previous = -1
    images = None
    order = ORDER + (("timed61", "timed41", "timed62") if workers else ())
    if headroom:
        order = HEADROOM
        pins = {"inline-kaien": PINNED["inline-kaien"], "timed-probe": TIMED_HASH}
    for arm in order:
        stem = folder / (arm + "-inline")
        probe = arm.rstrip("0123456789") + "-probe"
        lines = stem.with_suffix(".sha256").read_text().splitlines()
        for expected, line in zip((probe, "inline-kaien"), lines, strict=True):
            digest, name = line.split()
            check(
                name == expected
                and len(digest) == 64
                and all(c in "0123456789abcdef" for c in digest)
                and pins.setdefault(name, digest) == digest,
                "unexpected executable",
            )
        raw = stem.with_suffix(".jsonl").read_bytes()
        report = verify(raw, client="paced")
        samples = list(map(json.loads, raw.splitlines()))[2:-1]
        check(samples[0]["start"]["t"] > previous, "trials out of order")
        previous = samples[-1]["end"]["t"]
        if images is None:
            images = report["images"]
        expected_workers = int(arm[-2]) if arm[-2].isdigit() else None
        check(
            images == report["images"] and report["workers"] == expected_workers,
            "different fixture",
        )
        check(
            all(
                ("exchange_ns" in row["paced"]) == arm.startswith("timed")
                for row in samples
            ),
            "wrong timing mode",
        )
        for row, detail in zip(samples, report["windows"], strict=True):
            detail["starts"] = explain(row)
        results[arm] = report
    check(len(set(pins.values())) == (2 if headroom else 4), "duplicate executable")
    return {"binaries": pins, "trials": results}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--crossover", action="store_true")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--workers", action="store_true")
    mode.add_argument("--headroom", action="store_true")
    args = parser.parse_args()
    print(
        json.dumps(
            crossover(args.folder, args.workers, headroom=args.headroom)
            if args.crossover or args.workers or args.headroom
            else collect(args.folder),
            indent=2,
            sort_keys=True,
        )
    )
