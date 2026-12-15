"""Offline checks for deployment cohorts and one-app fixed-load samples."""

import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "dedicated"))
import itertools

from report import check, evaluate, read, release, summary, trials

RATES = {"ssr": 40, "api": 300, "db": 200, "ws": 100}
ARMS = ["before", "after", "shutdown", "dokploy-shutdown"]
SYSTEMS = ["original", "kaien", "dokploy", "compose", "coolify", "dokku"]


def deployments(rows, platform):
    check(
        all(r["platform"] == platform for r in rows)
        and rows[-1].get("clean")
        and rows[-1]["kind"] == "complete",
        "incomplete workflow",
    )

    def group(kind):
        return [r for r in rows if r["kind"] == kind]

    images = {}
    warm = group("deploy")
    trials(warm, 11)
    errors = 0
    prev = None
    for i, r in enumerate(warm):
        rev = (i - 1) % 3 + 1 if i else 0
        e = release(r, prev, rev, platform)
        if i:
            errors += e
        check(images.setdefault(rev, r["image"]) == r["image"], "changed image")
        prev = rev
    (drill,) = group("drill")
    for key, src, dst in [("bad", 1, 2), ("restore", 2, 1)]:
        release(drill[key], src, dst, platform)
        check(drill[key]["image"] == images[dst], "wrong recovery")
    builds = group("git")
    agents = group("agent")
    trials(builds)
    trials(agents)
    for i, r in enumerate(builds):
        v = 2 + i % 2
        release(r["deploy"], prev, v, platform)
        check(
            r["deploy"]["image"] == r["image"]
            and r["total_s"] >= r["delivery_s"] >= r["deploy"]["terminal"],
            "wrong deploy",
        )
        prev = v
    (base,) = group("baseline")
    check(base["verified"]["runtime"] == base["image"], "wrong baseline")
    jobs = {base["verified"]["job"]}
    for r in agents:
        check(
            r["prior"] == base["image"] == r["restored"]["runtime"]
            and r["image"] == r["promoted"]["runtime"]
            and r["prior"] != r["image"]
            and min(
                r["stage_s"], r["promoted"]["elapsed_s"], r["restored"]["elapsed_s"]
            )
            > 0
            and r["clean"],
            "wrong promotion",
        )
        jobs.update([r["preview_job"], r["promoted"]["job"], r["restored"]["job"]])
    check(len(jobs) == 31 and all(jobs), "duplicate jobs")
    (negative,) = group("blocked")
    check(
        negative["reason"] == "worker" and negative["prior"] == base["image"],
        "missing failure",
    )
    check(
        all(len({r["commit"] for r in seq}) == 10 for seq in [builds, agents]),
        "duplicate change",
    )
    return {
        "warm_ids": list(images.values()),
        "clean_commits": [r["commit"] for r in builds],
        "agent_commits": [r["commit"] for r in agents],
        "errors": errors,
        "probes": sum(len(r["probes"]) for r in warm[1:]),
        "warm": {
            k: summary([r[k] for r in warm[1:]]) for k in ("first", "ready", "terminal")
        },
        "git_s": summary([r["total_s"] for r in builds]),
        "preview_s": summary([r["stage_s"] for r in agents]),
        "promote_s": summary([r["promoted"]["elapsed_s"] for r in agents]),
        "recover_s": summary([r["restored"]["elapsed_s"] for r in agents]),
    }


def window(row):
    rate = RATES[row["workload"]]
    duration = 3 if row["trial"] else 1
    n = row["valid"]
    check(
        row["rate"] == rate
        and row["secs"] == duration
        and n >= 0
        and 0 <= row["missed"] <= row["errors"]
        and n + row["errors"] == row["scheduled"] == duration * rate,
        "wrong denominator",
    )
    a, b = row["start"], row["end"]
    check(
        b["t"] - a["t"] >= row["elapsed_ms"] / 1000 - 0.01 >= duration - 0.04,
        "short CPU sample",
    )
    da, db = a["data"], b["data"]
    check(set(da) == set(db) and set(da) > {"apps", "engine"}, "missing CPU counters")
    cpu = {k: db[k]["cpu_us"] - v["cpu_us"] for k, v in da.items()}
    mem = {k: (v["memory"] - v["inactive_file"]) / 2**20 for k, v in db.items()}
    check(min(cpu.values()) >= 0 and min(mem.values()) >= 0, "counter reset")
    platform = sum(cpu.values()) - cpu["apps"] - cpu["engine"]
    if not n:
        check(
            all(row[k] is None for k in ("p50_us", "p95_us", "p99_us")),
            "latency without replies",
        )
    if n:
        check(
            0 <= row["p50_us"] <= row["p95_us"] <= row["p99_us"], "invalid percentiles"
        )
    return {
        "platform_us": platform / n if n else None,
        "stack_us": sum(cpu.values()) / n if n else None,
        "stack_mib": sum(mem.values()),
        "p50": row["p50_us"],
        "p95": row["p95_us"],
        "p99": row["p99_us"],
    }


def workload(rows, name):
    check(
        all(r["platform"] == ("kaien" if name == "original" else name) for r in rows),
        "wrong system",
    )
    check(
        rows[-1]["kind"] == "complete" and rows[-1]["revision"] == "r1",
        "missing final verification",
    )
    revisions = [r for r in rows if r["kind"] == "revision"]
    hold = name in ["original", "kaien"]
    check(
        [r["revision"] for r in revisions] == (["r1", "r2", "r1"] if hold else ["r1"]),
        "missing version",
    )
    check(revisions[-1]["image"] == revisions[0]["image"], "wrong restore")
    out = {"image": revisions[0]["image"]}
    if hold:
        (cutover,) = [r for r in rows if r["kind"] == "cutover"]
        check(
            cutover["next"] == "r2"
            and any(r["kind"] == "retired" and r["verified"] for r in rows),
            "missing cutover",
        )
        (retired,) = [r for r in rows if r["kind"] == "retired"]
        check(
            retired["revision"] == "r1"
            and revisions[0]["image"] != revisions[1]["image"]
            and rows.index(cutover)
            < rows.index(revisions[1])
            < rows.index(retired)
            < len(rows) - 2,
            "stale or reordered cutover",
        )
        out["continuity"] = cutover["old"] == cutover["held"] == "r1"
        check(name == "original" or out["continuity"], "lost an in-flight request")
        out["cutover"] = cutover
        out["candidate"] = revisions[1]["image"]
    records = [r for r in rows if r["kind"] == "load"]
    check(len(records) == 44, "missing samples")
    for k in RATES:
        block = [r for r in records if r["workload"] == k]
        trials(block, 11)
        windows = [window(r) for r in block][1:]
        values = {}
        for key in windows[0]:
            data = [w[key] for w in windows if w[key] is not None]
            values[key] = summary(data) if data else None
        values.update(
            {
                key: sum(r[key] for r in block[1:])
                for key in ("valid", "scheduled", "missed", "errors")
            }
        )
        out[k] = values
    return out


def traffic(row):
    check(
        row["rate"] == 24000
        and row["valid"] + row["errors"] == row["scheduled"] == 48000
        and 0 <= row["missed"] <= row["errors"]
        and 1.95 <= row["seconds"] <= 6,
        "invalid burst window",
    )
    a, b = row["start"], row["end"]
    dt = b["t"] - a["t"]
    check(dt >= row["seconds"] - 0.01 and dt <= row["seconds"] + 0.5, "timing gap")
    check(
        set(a["data"]) == set(b["data"]) == {"engine", "kaien"},
        "missing controller counters",
    )
    if row["valid"]:
        check(
            0 <= row["p50_us"] <= row["p95_us"] <= row["p99_us"],
            "invalid burst latency",
        )
    fields = {
        "host_cores": (b["host_busy_s"] - a["host_busy_s"]) / dt,
        "available_mib": b["mem_available_kib"] / 1024,
        "p95_us": row.get("p95_us"),
        "p99_us": row.get("p99_us"),
    }
    for k, item in b["data"].items():
        fields[k + "_cores"] = (item["cpu_us"] - a["data"][k]["cpu_us"]) / 1e6 / dt
        fields[k + "_mib"] = (item["memory"] - item["inactive_file"]) / 2**20
    check(all(v is None or v >= 0 for v in fields.values()), "burst counter reset")
    return fields


def burst(rows):
    check(
        all(r["platform"] == "kaien" for r in rows)
        and rows[0]["kind"] == "initial"
        and rows[-1]["kind"] == "complete",
        "incomplete burst",
    )
    check(
        rows[-1]["containers"]
        == rows[-1]["active"]
        == rows[0]["containers"]
        == rows[0]["active"]
        == 2,
        "leftover containers",
    )
    release(rows[0]["deploy"], None, 1, "kaien")
    out = {
        "retained": rows[-1]["retained"],
        "untagged": rows[-1]["untagged"],
        "delta_layer_bytes": rows[-1]["layer_bytes"] - rows[0]["layer_bytes"],
    }
    check(0 <= out["untagged"] <= out["retained"] <= 30, "wrong inventory")
    for phase in ["warm", "steady", "switch", "build", "settled"]:
        obs = [r for r in rows if r["kind"] == "traffic" and r["phase"] == phase]
        check(
            obs
            and all(
                x["end"]["t"] <= y["start"]["t"] <= x["end"]["t"] + 0.5
                for x, y in itertools.pairwise(obs)
            ),
            "missing traffic",
        )
        trials(obs, {"warm": 1, "steady": 10, "settled": 10}.get(phase, len(obs)))
        stats = [traffic(r) for r in obs]
        metrics = {
            k: sum(r[k] for r in obs)
            for k in ("valid", "errors", "missed", "scheduled")
        }
        for k in stats[0]:
            vals = [r[k] for r in stats if r[k] is not None]
            metrics[k] = summary(vals) if vals else None
        metrics["windows"] = len(obs)
        out[phase] = metrics
        if phase not in ["switch", "build"]:
            continue
        kind = "switch" if phase == "switch" else "change"
        group = [r for r in rows if r["kind"] == kind]
        trials(group, 10 if kind == "switch" else 30)
        prev = 1
        errors = 0
        for i, r in enumerate(group):
            revision = 2 - i % 2 if kind == "switch" else 1 + (i + 1) % 3
            errors += release(r["deploy"], prev, revision, "kaien")
            prev = revision
            if kind == "change":
                check(
                    r["image"] == r["deploy"]["image"]
                    and r["origin_s"] == group[0]["origin_s"]
                    and r["wait_s"] >= (group[i - 1]["finish_s"] if i else 0)
                    and r["finish_s"] >= r["wait_s"] + r["deploy"]["terminal"],
                    "wrong change",
                )
                start = r["origin_s"] + r["wait_s"]
                end = r["origin_s"] + r["finish_s"]
            else:
                start, end = r["start_s"], r["end_s"]
            check(
                obs[0]["start"]["t"] <= start < end <= obs[-1]["end"]["t"] + 0.02,
                "uncovered deployment",
            )
        metrics["probe_errors"] = errors
        metrics["terminal_s"] = summary([r["deploy"]["terminal"] for r in group])
        if kind == "change":
            check(
                all(len({r[k] for r in group}) == 30 for k in ("image", "commit")),
                "reused changes",
            )
            out["commits"] = [r["commit"] for r in group]
            out["finish_s"] = summary([r["finish_s"] for r in group])
            out["queue_s"] = summary([r["wait_s"] for r in group])
            out["service_s"] = summary([r["finish_s"] - r["wait_s"] for r in group])
    return out


def static(folder, prefix):
    peak = {}
    for n in ["original", "kaien"]:
        rows = read(folder, prefix + "-" + n)
        check(rows[-1]["kind"] == "verified", "unverified throughput")
        check(
            all(r["platform"] == "kaien" for r in rows) and rows[-1]["rate"] == 48000,
            "wrong static fixture",
        )
        initial = [r for r in rows if r["kind"] == "deploy"]
        trials(initial, 2)
        release(initial[0], None, 0, "kaien")
        release(initial[1], 0, 1, "kaien")
        evaluate([r for r in rows if r["kind"] == "warm"], "warm", 4000)
        peak[n] = {
            phase: evaluate([r for r in rows if r["kind"] == phase], phase, 48000)
            for phase in ("confirm", "soak")
        }
        check(
            rows[-1]["confirmed"] == peak[n]["confirm"]["pass"]
            and bool(rows[-1]["soak"]) == bool(peak[n]["soak"]["pass"]),
            "inconsistent verdict",
        )
    return peak


def analyze(folder):
    arms = {
        n: deployments(
            read(folder, n), "dokploy" if n.startswith("dokploy") else "kaien"
        )
        for n in ARMS
    }
    for key in ["warm_ids", "clean_commits"]:
        check(
            all(a[key] == arms["before"][key] for a in arms.values()), "unequal inputs"
        )
    for a, b in [("before", "after"), ("shutdown", "dokploy-shutdown")]:
        check(arms[a]["agent_commits"] == arms[b]["agent_commits"], "unmatched source")
    systems = {n: workload(read(folder, "real-" + n), n) for n in SYSTEMS}
    check(len({s["image"] for s in systems.values()}) == 1, "workload image changed")
    check(
        systems["original"]["candidate"] == systems["kaien"]["candidate"],
        "unequal cutover images",
    )
    peak = static(folder, "peak")
    reverse = static(folder, "reverse")
    bursts = {k: burst(read(folder, "burst-" + k)) for k in peak}
    check(
        bursts["original"]["commits"] == bursts["kaien"]["commits"],
        "unmatched burst commits",
    )
    return {
        "bursts": bursts,
        "deployments": arms,
        "applications": systems,
        "static": peak,
        "reverse": reverse,
    }


if __name__ == "__main__":
    folder = Path(sys.argv[1])
    print(json.dumps(analyze(folder), indent=2, sort_keys=True, allow_nan=False))
