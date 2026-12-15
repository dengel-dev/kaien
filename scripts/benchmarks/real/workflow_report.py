"""Verify workflow checkpoints and separate script and agent timings."""

import json
import math
import re
import sys
from pathlib import Path

from qualification import check, finite, unique
from usability import PLATFORMS

STAGES = [
    "installed",
    "first",
    "git",
    "postgres",
    "broken",
    "diagnose",
    "restore",
    "candidate",
    "check",
    "rollback",
    "verify",
]


def positive(item):
    return type(item) in (float, int) and math.isfinite(item) and item > 0


def trial(platform, rows):
    check([r["stage"] for r in rows] == STAGES, "missing or repeated operation")
    check(
        all(r["platform"] == platform and "failure" not in r for r in rows),
        "failed or mixed platforms",
    )
    data = {r["stage"]: r for r in rows}
    install = data["installed"]["clock"]
    check(positive(install), "invalid install time")
    for r in rows[1:]:
        check(
            re.fullmatch("sha256:[a-f0-9]{64}", r["image"])
            and re.fullmatch("[a-f0-9]{40}", r["commit"]),
            "missing identity",
        )
        check(
            positive(r["elapsed_s"])
            and type(r["config_writes"]) is int
            and r["config_writes"] >= 0,
            "invalid timing or config",
        )
    check(
        positive(data["git"]["push_s"])
        and data["git"]["push_s"] <= data["git"]["elapsed_s"],
        "invalid push time",
    )
    changes = ("first", "git", "broken", "candidate")
    for field in ("commit", "image"):
        check(len({data[k][field] for k in changes}) == 4, "reused release")
        for stage, baseline in (
            ("postgres", "git"),
            ("diagnose", "broken"),
            ("restore", "git"),
            ("check", "candidate"),
            ("rollback", "git"),
            ("verify", "git"),
        ):
            check(data[stage][field] == data[baseline][field], "wrong runtime")
    for stage, work in (("diagnose", 503), ("check", 200), ("verify", 200)):
        check(
            data[stage]["health"] == 200 and data[stage]["work"] == work,
            "wrong workload",
        )

    def elapsed(*names):
        return sum(data[k]["elapsed_s"] for k in names)

    return {
        "source": [data[k]["commit"] for k in changes],
        "install_s": install,
        "first_s": install + elapsed("first"),
        "git_s": elapsed("git"),
        "push_s": data["git"]["push_s"],
        "database_s": elapsed("postgres"),
        "detect_restore_s": elapsed("diagnose", "restore"),
        "deploy_verify_s": elapsed("candidate", "check"),
        "undo_verify_s": elapsed("rollback", "verify"),
        "config_writes": sum(r["config_writes"] for r in rows[1:]),
    }


def collect(folder):
    results = {}
    source = None
    for p in PLATFORMS:
        for i in ("1", "2"):
            f = folder / f"ux-{p}{i}.jsonl"
            rows = [
                json.loads(
                    line,
                    object_pairs_hook=unique,
                    parse_constant=finite,
                    parse_float=finite,
                )
                for line in f.read_bytes().splitlines()
            ]
            run = trial(p, rows)
            if source is None:
                source = run["source"]
            check(source == run["source"], "changed Git sequence")
            results[p + i] = run
    return results


if __name__ == "__main__":
    print(json.dumps(collect(Path(sys.argv[1])), indent=2, sort_keys=True))
