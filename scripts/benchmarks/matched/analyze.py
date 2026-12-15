"""Validate all evidence before emitting any comparison."""

import json
import math
import statistics
import sys
from pathlib import Path


def check(ok, message):
    if not ok:
        raise ValueError(message)


def summary(values):
    return [round(f(values), 3) for f in (statistics.median, min, max)]


def builders(rows, shared=False):
    pairs = {}
    for x in rows:
        k = x["kind"], x["trial"]
        arm = x["mode"]
        pair = pairs.setdefault(k, {})
        check(
            arm in ("app", "revision") and arm not in pair, "duplicate or unknown arm"
        )
        pair[arm] = x
        stages = [
            x[key + "_s"] for key in ("prepare", "build_export", "import", "start")
        ]
        check(
            all(t > 0 for t in stages) and math.isclose(sum(stages), x["total_s"]),
            "timing mismatch",
        )
        dep = "6.0.0" if k[0] == "dependency" else "7.0.0"
        check(x["body"] == f"{k[0]}-{k[1]}-{dep}", "wrong revision or dependency")
    check(
        set(pairs)
        == {("seed", 0)}
        | {(kind, i) for i in range(1, 11) for kind in ("edit", "dependency")},
        "incomplete trial set",
    )
    for pair in pairs.values():
        check(len(pair) == 2, "missing pair")
        a, b = pair.values()
        check(
            a["plan_hash"] == b["plan_hash"] and (a["tree"] == b["tree"]) == shared,
            "invalid cache comparison",
        )
    result = {"seeds_s": {a: x["total_s"] for a, x in pairs["seed", 0].items()}}
    for kind in ("edit", "dependency"):
        group = [pairs[kind, i] for i in range(1, 11)]
        delta = [p["app"]["total_s"] - p["revision"]["total_s"] for p in group]
        result[kind] = {
            "app_wins": sum(d < 0 for d in delta),
            "paired_delta_s": summary(delta),
        }
        for arm in ("revision", "app"):
            result[kind][arm] = {
                key: summary([p[arm][key] for p in group])
                for key in (
                    "prepare_s",
                    "build_export_s",
                    "import_s",
                    "start_s",
                    "total_s",
                    "cached",
                )
            }
    return result


def release(row, previous, expected, platform):
    check(
        row["revision"] == expected and row["previous"] == previous, "wrong transition"
    )
    check(row["runtime"] == row["image"] or platform == "dokku", "image mismatch")
    probes = row["probes"]
    times = [x["t"] for x in probes]
    check(times == sorted(times) and row["terminal"] > 0, "bad timeline")
    hits = [x["code"] == 200 and x["revision"] == expected for x in probes]
    check(
        len(hits) >= 5 and all(hits[-5:]) and times[hits.index(True)] == row["first"],
        "missing proof",
    )
    start = len(hits) - 5
    while start and hits[start - 1]:
        start -= 1
    check(times[start + 4] == row["ready"], "wrong stable timestamp")
    return sum(
        x["code"] != 200 or x["revision"] not in (expected, previous) for x in probes
    )


def load_window(row):
    start, end = row["start"], row["end"]
    a, b = start["data"], end["data"]
    check(
        a.keys() == b.keys() and set(a) > {"apps", "engine"} and end["t"] > start["t"],
        "missing units",
    )
    valid = row["valid"]
    check(
        0 <= row["missed"] <= row["errors"]
        and valid >= 0
        and row.get("duration", 1) in (1, 2, 6, 300)
        and valid + row["errors"]
        == row["scheduled"]
        == row["rate"] * row.get("duration", 1)
        and row["seconds"] >= row.get("duration", 1) * 0.97,
        "bad counts",
    )
    check(end["t"] - start["t"] >= row["seconds"] * 0.97, "short CPU window")
    cpu = {k: b[k]["cpu_us"] - a[k]["cpu_us"] for k in a}
    memory = {k: (b[k]["memory"] - b[k]["inactive_file"]) / (1024**2) for k in b}
    check(min(cpu.values()) >= 0 and min(memory.values()) >= 0, "counter reset")
    for d in (cpu, memory):
        d["stack"] = sum(d.values())
        d["platform"] = d["stack"] - d["apps"] - d["engine"]
    if valid:
        check(0 <= row["p50_us"] <= row["p95_us"] <= row["p99_us"], "invalid latency")
    return {
        "valid": valid,
        "errors": row["errors"],
        "missed": row["missed"],
        "client_cores": row["client_cores"],
        "pass": valid >= row["scheduled"] * 0.999
        and row.get("p95_us", math.inf) <= 20000,
        **{p: row.get(p) for p in ("p50_us", "p95_us", "p99_us")},
        **{k + "_us": v / valid if valid else None for k, v in cpu.items()},
        **{k + "_MiB": v for k, v in memory.items()},
    }


def platform(rows):
    (name,) = {r["platform"] for r in rows}
    deploy = [r for r in rows if r["kind"] == "deploy"]
    check([r["trial"] for r in deploy] == list(range(11)), "missing deployment")
    previous = None
    errors = []
    ids = {}
    for i, r in enumerate(deploy):
        rev = (i - 1) % 3 + 1 if i else 0
        errors.append(release(r, previous, rev, name))
        check(ids.setdefault(rev, r["image"]) == r["image"], "inconsistent image")
        previous = rev
    check(len(set(ids.values())) == 4, "image did not change")
    (drill,) = [r for r in rows if r["kind"] == "drill"]
    release(drill["bad"], 1, 2, name)
    release(drill["restore"], 2, 1, name)
    check(
        drill["restore"]["image"] == ids[1] and drill["bad"]["image"] == ids[2],
        "wrong recovery target",
    )
    result = {
        "platform": name,
        "deploy": {
            k: summary([r[k] for r in deploy[1:]])
            for k in ("first", "ready", "terminal")
        },
        "old_after_first": [
            sum(
                p["revision"] == r["previous"] and p["t"] > r["first"]
                for p in r["probes"]
            )
            for r in deploy[1:]
        ],
        "handover_errors": sum(errors[1:]),
        "handover_probes": sum(len(r["probes"]) for r in deploy[1:]),
        "recovery_s": round(drill["recovery_s"], 3),
        "images": ids,
    }
    for count in (1, 10):
        samples = [r for r in rows if r.get("count") == count]
        status = [
            r["kind"]
            for r in samples
            if r["kind"] in ("failed_end", "verified", "recovered")
        ]
        check(status in (["verified"], ["failed_end", "recovered"]), "unverified block")
        result[f"{count}-end"] = status
        (idle,) = [r for r in samples if r["kind"] == "idle"]
        result[f"{count}-idle_MiB"] = {
            k: round((v["memory"] - v["inactive_file"]) / 2**20, 2)
            for k, v in idle["end"]["data"].items()
        }
        for rate in (250, 1000, 4000):
            group = [r for r in samples if r["kind"] == "load" and r["rate"] == rate]
            check(
                [r["trial"] for r in group] == list(range(10)), "incomplete load group"
            )
            windows = [load_window(r) for r in group]
            stats = {}
            for key in windows[0]:
                values = [w[key] for w in windows]
                stats[key] = (
                    sum(values)
                    if key in ("pass", "valid", "errors", "missed")
                    else (None if None in values else summary(values))
                )
            result[f"{count}-{rate}"] = stats
    return result


def previews(rows):
    check(len(rows) == 13 and rows[-1] == {"clean": True}, "preview run incomplete")
    check(
        rows[-2]["actions"] == ["cutover_reverted", "recovery_verified"]
        and rows[-2]["post_switch_failure_s"] > 0,
        "missing failed worker recovery",
    )
    base, *trials = rows[:-2]
    check([x["trial"] for x in rows[:-2]] == list(range(11)), "preview count")
    for field in ("commit", "image"):
        check(len({x[field] for x in rows[:-2]}) == 11, "reused candidate")
    for x in rows[:-2]:
        check(
            x["checks"] == dict.fromkeys(("runtime", "worker", "route"), "passed"),
            "missing worker or route evidence",
        )
    check(
        all(x["restored"] == base["image"] for x in trials), "recovery target mismatch"
    )
    result = {
        "post_switch_failure_s": rows[-2]["post_switch_failure_s"],
        "seed_stage_s": base["stage_s"],
    }
    for field in ("stage_s", "review_s", "promote_s", "recovery_s"):
        values = [x[field] for x in trials]
        check(min(values) > 0, "invalid timing")
        result[field] = summary(values)
    return result


def analyze(path):
    rows = [json.loads(line) for line in path.read_text().splitlines()]
    if "stage_s" in rows[0]:
        return previews(rows)
    return (
        builders(rows, path.stem == "pilot")
        if rows[0]["kind"] == "seed"
        else platform(rows)
    )


if __name__ == "__main__":
    data = [analyze(Path(path)) for path in sys.argv[1:]]
    check(
        len({tuple(d["images"].values()) for d in data if "images" in d}) <= 1,
        "unmatched images",
    )
    print(json.dumps(data, indent=2, sort_keys=True))
