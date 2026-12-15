"""Verify the four-platform campaign's changes-under-load segment only.

Traffic rates divide by measured client seconds. CPU counters span server
snapshots. Neither denominator silently includes gaps between windows.
Platform excludes Docker and ephemeral workloads. Host includes both.
"""

import hashlib
import itertools
import math
import re
from collections import Counter
from statistics import median

from evidence import release
from qualification import check, unsigned, verify_pacing

SERVICES = {
    "compose": {"bench-caddy"},
    "kaien": {"kaien"},
    "dokploy": {"dokploy", "dokploy-postgres", "dokploy-traefik"},
    "coolify": {
        "coolify",
        "coolify-db",
        "coolify-proxy",
        "coolify-redis",
        "coolify-sentinel",
    },
}
HASHES = {
    str(v): hashlib.sha256(
        f"benchmark-release-{v:04d}:{0:01000d}\n".encode()
    ).hexdigest()
    for v in range(1, 4)
}


def finite(*values):
    check(
        all(type(x) in (float, int) and math.isfinite(x) and x >= 0 for x in values),
        "invalid counter or time",
    )


def traffic(row, previous, revision):
    unsigned(
        row,
        "trial",
        "revision",
        "previous",
        "count",
        "rate",
        "duration",
        "scheduled",
        "valid",
        "errors",
        "missed",
    )
    check(
        row["previous"] == previous and row["revision"] == revision,
        "wrong revision pair",
    )
    check(
        (row["count"], row["rate"], row["duration"]) == (1, 4000, 2)
        and row["scheduled"] == row["valid"] + row["errors"] == 8000,
        "wrong offered load",
    )
    finite(row["seconds"], row["client_cores"])
    check(2 <= row["seconds"] <= 6, "client timing")
    verify_pacing(row)
    d = row["paced"]
    wanted = {str(v): HASHES[str(v)] for v in (previous, revision)}
    counts = d["revisions"]
    check(
        d["revision_sha256"] == wanted and counts.keys() == wanted.keys(),
        "unexpected response references",
    )
    unsigned(counts, *wanted)
    check(sum(counts.values()) == row["valid"], "revision counts")
    percentiles = ("p50_us", "p95_us", "p99_us")
    if row["valid"]:
        unsigned(row, *percentiles)
        check(row["p50_us"] <= row["p95_us"] <= row["p99_us"], "invalid latency")
    else:
        check(not any(k in row for k in percentiles), "latency without replies")


def summarize(rows, services):
    total = {
        k: sum(r[k] for r in rows)
        for k in ("scheduled", "valid", "missed", "errors", "seconds")
    }
    total.update(
        {
            k: sum(r["paced"][k] for r in rows)
            for k in (
                "transport_errors",
                "invalid_responses",
                "late_misses",
                "queue_misses",
            )
        }
    )
    revisions = Counter()
    memory = []
    cpu = Counter()
    host = span = 0
    for row in rows:
        revisions.update(row["paced"]["revisions"])
        start, end = row["start"], row["end"]
        dt = end["t"] - start["t"]
        check(dt >= row["seconds"] - 0.01, "short sample")
        span += dt
        for sample in (start, end):
            finite(sample["t"], sample["host_busy_s"])
            unsigned(sample, "mem_available_kib")
            check(sample["data"].keys() == services | {"engine"}, "unexpected cgroups")
            for item in sample["data"].values():
                unsigned(item, "cpu_us", "memory", "inactive_file")
        busy = end["host_busy_s"] - start["host_busy_s"]
        check(busy >= 0, "host CPU reset")
        host += busy
        for key, b in end["data"].items():
            used = b["cpu_us"] - start["data"][key]["cpu_us"]
            check(used >= 0, "cgroup CPU reset")
            cpu[key] += used
        mib = (
            sum(
                end["data"][k]["memory"] - end["data"][k]["inactive_file"]
                for k in services
            )
            / 2**20
        )
        check(mib >= 0, "negative working memory")
        memory.append(mib)
    valid = total["valid"]
    platform = sum(cpu[k] for k in services)
    replies = [r for r in rows if r["valid"]]
    return dict(
        **total,
        windows=len(rows),
        failed_attempts=total["errors"] - total["missed"],
        valid_rps=valid / total["seconds"],
        client_cores=sum(r["client_cores"] * r["seconds"] for r in rows)
        / total["seconds"],
        p95_us=median(r["p95_us"] for r in replies) if replies else None,
        p99_us=median(r["p99_us"] for r in replies) if replies else None,
        worst_p99_us=max((r["p99_us"] for r in replies), default=None),
        windows_with_replies=len(replies),
        revision_counts=dict(revisions),
        platform_us=platform / valid if valid else None,
        platform_cores=platform / 1e6 / span,
        platform_mib=median(memory),
        peak_mib=max(memory),
        host_cores=host / span,
        engine_cores=cpu["engine"] / 1e6 / span,
        snapshot_s=span,
        available_mib_min=min(r["end"]["mem_available_kib"] for r in rows) / 1024,
        gap_s=sum(b["start"]["t"] - a["end"]["t"] for a, b in itertools.pairwise(rows)),
        max_gap_s=max(
            b["start"]["t"] - a["end"]["t"] for a, b in itertools.pairwise(rows)
        ),
    )


def change(row, trial, target, windows):
    prev, rev = 1 + trial % 3, 1 + (trial + 1) % 3
    unsigned(row, "trial", "previous", "revision", "verification_retries")
    check(
        (row["trial"], row["previous"], row["revision"]) == (trial, prev, rev),
        "wrong change",
    )
    dep = row["deploy"]
    check(
        re.fullmatch("[0-9a-f]{40}", row["commit"])
        and row["verified_commit"] == row["commit"],
        "Git verification",
    )
    check(
        re.fullmatch("sha256:[0-9a-f]{64}", row["image"])
        and row["image"] == dep["image"],
        "build identity",
    )
    unsigned(dep, "previous", "revision")
    for probe in dep["probes"]:
        if probe["revision"] is not None:
            unsigned(probe, "revision")
    errors = release(dep, prev, rev, target)
    start, end = row["start_s"], row["end_s"]
    stages = [row[k] for k in ("clone_s", "build_s", "push_s", "delivery_s")]
    finite(
        *stages,
        start,
        end,
        row["total_s"],
        dep["terminal"],
        *(p["t"] for p in dep["probes"]),
    )
    check(
        windows[0]["start"]["t"] <= start < windows[0]["end"]["t"]
        and start < end <= windows[-1]["end"]["t"],
        "change outside traffic",
    )
    check(
        math.isclose(end - start, row["total_s"], abs_tol=1e-6)
        and min(stages) > 0
        and sum(stages) <= row["total_s"] + 1e-6
        and max(dep["terminal"], dep["probes"][-1]["t"]) <= row["delivery_s"] + 1e-6,
        "inconsistent change timing",
    )
    return errors


def verify(rows, target):
    """Raise for incomplete evidence; retain all observed errors in valid captures."""
    check(
        target in SERVICES and all(r["platform"] == target for r in rows),
        "wrong target",
    )
    phase_rows = {"steady": [], "build": [], "settled": []}
    changes = []
    errors = 0
    i = 0
    prior_end = 0

    def consume(phase, trial=None):
        nonlocal i, prior_end
        group = []
        prev, rev = (1, 1) if trial is None else (1 + trial % 3, 1 + (trial + 1) % 3)
        while (
            i < len(rows) and rows[i]["kind"] == "traffic" and rows[i]["phase"] == phase
        ):
            row = rows[i]
            check(
                row["change"] == trial and row["trial"] == len(group),
                "missing or repeated traffic",
            )
            if trial is not None:
                unsigned(row, "change")
            traffic(row, prev, rev)
            check(row["start"]["t"] >= prior_end, "overlapping windows")
            prior_end = row["end"]["t"]
            group.append(row)
            i += 1
        check(
            len(group) > 0 if trial is not None else len(group) == 5,
            "incomplete traffic",
        )
        phase_rows[phase].extend(group)
        return group

    consume("steady")
    for trial in range(30):
        windows = consume("build", trial)
        check(i < len(rows) and rows[i]["kind"] == "change", "incomplete change")
        errors += change(rows[i], trial, target, windows)
        changes.append(rows[i])
        i += 1
    consume("settled")
    check(
        i == len(rows) - 1 and rows[i]["kind"] == "changes_done",
        "missing or extra records",
    )
    done = rows[i]
    unsigned(done, "changes", "revision", "verification_retries")
    elapsed = changes[-1]["end_s"] - changes[0]["start_s"]
    check(
        done["changes"] == 30
        and done["revision"] == 1
        and all(done[k] == changes[-1][k] for k in ("commit", "image"))
        and math.isclose(elapsed, done["elapsed_s"], abs_tol=1e-6),
        "final identity or timing",
    )
    commits = [r["commit"] for r in changes]
    images = [r["image"] for r in changes]
    check(len(set(commits)) == len(set(images)) == 30, "repeated change")
    return dict(
        changes=30,
        commits=commits,
        images=images,
        elapsed_s=elapsed,
        active_s=sum(r["total_s"] for r in changes),
        median_s=median(r["total_s"] for r in changes),
        delivery_s=median(r["delivery_s"] for r in changes),
        ready_s=median(r["deploy"]["ready"] for r in changes),
        verification_retries=sum(r["verification_retries"] for r in changes)
        + done["verification_retries"],
        probe_errors=errors,
        probes=sum(len(r["deploy"]["probes"]) for r in changes),
        **{
            phase: summarize(group, SERVICES[target])
            for phase, group in phase_rows.items()
        },
    )
