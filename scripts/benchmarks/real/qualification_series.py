"""Recompute both controls and both independent 48k/s trials from the raw series."""

import argparse
import json
import re
import sys
from pathlib import Path

from qualification import check, verify

ORDER = ("original1", "paced1", "paced2", "original2")


def collect(folder):
    trials = {}
    binaries = {}
    last = -1
    for name in ORDER:
        client = name[:-1]
        stem = folder / (name + "-inline")
        lines = stem.with_suffix(".sha256").read_text().splitlines()
        check(len(lines) == 2, "expected client and controller hashes")
        probe = "probe" if client == "original" else "paced-probe"
        for binary, line in zip((probe, "inline-kaien"), lines, strict=True):
            digest, file = line.split()
            check(
                file == binary and re.fullmatch("[a-f0-9]{64}", digest), "bad manifest"
            )
            check(binaries.setdefault(binary, digest) == digest, "binary changed")
        raw = stem.with_suffix(".jsonl").read_bytes()
        trial = verify(raw, client=client)
        rows = [json.loads(line) for line in raw.splitlines()]
        check(rows[2]["start"]["t"] > last, "overlapping or reordered installations")
        last = rows[-2]["end"]["t"]
        if trials:
            first = trials[ORDER[0]]
            check(first["images"] == trial["images"], "different workload")
            check(first["workers"] == trial["workers"], "worker setting changed")
        trials[name] = trial

    check(len(set(binaries.values())) == 3, "identical binaries")
    return {
        "order": list(ORDER),
        "binaries": binaries,
        "trials": trials,
        **{
            client + "_qualified": all(trials[client + i]["qualified"] for i in "12")
            for client in ("original", "paced")
        },
    }


def table(series):
    print("""# Kaien at 48,000 scheduled TLS requests per second

Same controller and application images throughout. Each fresh installation
starts with 4,000/s for six seconds. No additional ramp or pool setup.
Ten six-second windows and one 300-second window must each return at least
99.9% correct responses with p95 at most 20 ms. Latency includes delay
from scheduled start. Every missed slot counts against the scheduled total.

| Client | Short passes | Short misses | Short failed attempts | Long passes | Long misses | Long failed attempts |
|---|---:|---:|---:|---:|---:|---:|""")
    for name in ORDER:
        t = series["trials"][name]
        short = t["windows"][1:-1]
        soak = t["windows"][-1]
        print(
            f"| {name} | {t['confirmed']}/10 | {sum(r['missed'] for r in short)} | "
            f"{sum(r['failed_attempts'] for r in short)} | {int(t['soak'])}/1 | "
            f"{soak['missed']} | {soak['failed_attempts']} |"
        )
    print("""
## Five-minute server and generator measurements

CPU is controller cgroup time divided by valid replies. Working memory
excludes inactive file pages. RSS is process resident memory. Client cores
are on the separate generator host, including the cost of pacing.

| Client | p95 ms | p99 ms | CPU us/valid | Working MiB | RSS MiB | Client cores |
|---|---:|---:|---:|---:|---:|---:|""")
    for name in ORDER:
        row = series["trials"][name]["windows"][-1]
        values = [row[k] for k in ("kaien_us", "kaien_MiB", "rss_mib", "client_cores")]
        print(
            f"| {name} | {latency(row)} | "
            + " | ".join("-" if v is None else f"{v:.3f}" for v in values)
            + " |"
        )
    print("""
## All windows

Warmup is reported separately from qualification. The new client uses
two independent scheduling loops and one persistent connection per worker.
Both clients have at most 128 workers. The new client additionally drops
and counts slots delayed by a full queue span. Dials are only recorded by
the new client. A dash indicates missing data.""")
    for name in ORDER:
        print(f"""
### {name}

| Window | Valid | Scheduled | Missed | Failed attempts | p95 ms | p99 ms | Dials | Passed |
|---|---:|---:|---:|---:|---:|---:|---:|---|""")
        for i, row in enumerate(series["trials"][name]["windows"]):
            title = str(i) if row["kind"] == "confirm" else row["kind"]
            print(
                f"| {title} | {row['valid']} | {row['scheduled']} | {row['missed']} | "
                f"{row['failed_attempts']} | {latency(row)} | "
                f"{row.get('paced', {}).get('dials', '-')} | {'yes' if row['pass'] else 'no'} |"
            )


def latency(row):
    return " | ".join(
        "-" if row[k] is None else f"{row[k] / 1000:.3f}" for k in ("p95_us", "p99_us")
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--markdown", action="store_true")
    args = parser.parse_args()
    result = collect(args.folder)
    if args.markdown:
        table(result)
    else:
        print(json.dumps(result, indent=2, sort_keys=True, allow_nan=False))
    sys.exit(0 if result["paced_qualified"] else 1)
