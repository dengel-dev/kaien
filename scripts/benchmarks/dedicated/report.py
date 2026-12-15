"""Generate auditable, offline comparisons from the five hardware runs."""

import csv
import json
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "matched"))
from analyze import check, load_window, release, summary

ORDER = ["compose", "kaien", "dokploy", "coolify", "dokku"]
LABELS = {
    "kaien": "Kaien 0.9.0 candidate",
    "compose": "Compose + Caddy",
    "dokploy": "Dokploy",
    "coolify": "Coolify",
    "dokku": "Dokku",
}
DENSITIES = (1, 10, 50)


def read(folder, name):
    return [
        json.loads(line)
        for line in (folder / (name + ".jsonl")).read_text().splitlines()
    ]


def trials(rows, count=10):
    check(
        [x["trial"] for x in rows] == list(range(count)),
        "missing, reordered or duplicate trials",
    )


def metrics(rows, *names):
    return {key: summary([r[key] for r in rows]) for key in names}


def evaluate(block, phase, rate):
    trials(block, 1 if phase in ("soak", "warm") else 10)
    windows = []
    for r in block:
        check(
            r["rate"] == rate
            and r["duration"] == {"soak": 300, "confirm": 6, "warm": 6}.get(phase, 1),
            "incorrect duration",
        )
        check(r["seconds"] <= r["duration"] + 4, "client stalled")
        m = load_window(r)
        busy = r["end"]["host_busy_s"] - r["start"]["host_busy_s"]
        check(busy >= 0, "host reset")
        m["host_us"] = busy * 1e6 / m["valid"] if m["valid"] else None
        m["verified_rps"] = m["valid"] / r["seconds"]
        m["elapsed_s"] = r["seconds"]
        windows.append(m)
    result = {
        k: sum(w[k] for w in windows) for k in ("pass", "valid", "errors", "missed")
    }
    result.update(windows=len(windows), phase=phase, rate=rate)
    for k in windows[0]:
        if k not in result:
            vals = [w[k] for w in windows if w[k] is not None]
            result[k] = summary(vals) if vals else None
    return result


def density(rows, count):
    records = [x for x in rows if x.get("count") == count]
    check(records and records[-1]["kind"] == "bracket", "missing bracket")
    check(records[-2]["kind"] in ("verified", "recovered"), "no healthy final probe")
    for i, r in enumerate(records):
        if r["kind"] == "failed_end":
            check(records[i + 1]["kind"] == "recovered", "failed recovery")
    (idle,) = [x for x in records if x["kind"] == "idle"]
    units = {
        k: (v["memory"] - v["inactive_file"]) / 2**20
        for k, v in idle["end"]["data"].items()
    }
    check(min(units.values()) >= 0, "negative idle memory")
    units["stack"] = sum(units.values())
    units["platform"] = units["stack"] - units["apps"] - units["engine"]
    groups = defaultdict(list)
    for x in records:
        if x["kind"] in ("fixed", "search", "confirm", "soak", "warm"):
            groups[(x["kind"], x["rate"])].append(x)
    for key in [("fixed", 250), ("fixed", 1000), ("fixed", 4000), ("warm", 4000)]:
        check(key in groups, "missing load rate")
    out = {}
    for (phase, rate), block in groups.items():
        out[(phase, rate)] = evaluate(block, phase, rate)
    good, bad = [], []
    for (phase, rate), m in out.items():
        if phase in ("fixed", "search"):
            (good if m["pass"] == 10 else bad).append(rate)
    bracket = records[-1]
    check(
        sorted(good) == bracket["short_pass"] and sorted(bad) == bracket["short_fail"],
        "invalid envelope",
    )
    qualified = []
    for rate in good:
        if out.get(("confirm", rate), {}).get("pass") == 10 and (
            count != 1 or out.get(("soak", rate), {}).get("pass") == 1
        ):
            qualified.append(rate)
    confirmed = max(qualified, default=None)
    check(bracket["confirmed"] == confirmed, "invalid confirmation")
    return {
        "count": count,
        "idle": {k: round(v, 3) for k, v in units.items()},
        "confirmed": confirmed,
        "burst_pass": sorted(good),
        "burst_fail": sorted(bad),
        "recovered": sum(r["kind"] == "recovered" for r in records),
        "loads": list(out.values()),
    }


def analyze(name, rows):
    check(rows[-1].get("clean") and rows[-1]["kind"] == "complete", "incomplete run")
    check(all(r["platform"] == name for r in rows), "wrong fixture")
    by = defaultdict(list)
    for x in rows:
        by[x["kind"]].append(x)
    deploy = by["deploy"]
    trials(deploy, 11)
    images = {}
    errors = 0
    prev = None
    for i, row in enumerate(deploy):
        rev = (i - 1) % 3 + 1 if i else 0
        err = release(row, prev, rev, name)
        if i:
            errors += err
        check(images.setdefault(rev, row["image"]) == row["image"], "changed image")
        prev = rev
    check(len(set(images.values())) == 4, "missing distinct images")
    (drill,) = by["drill"]
    release(drill["bad"], 1, 2, name)
    release(drill["restore"], 2, 1, name)
    check(
        drill["bad"]["image"] == images[2] and drill["restore"]["image"] == images[1],
        "wrong rollback",
    )
    trials(by["git"])
    prev = 1
    for i, r in enumerate(by["git"]):
        rev = 2 + i % 2
        release(r["deploy"], prev, rev, name)
        check(
            r["deploy"]["image"] == r["image"]
            and r["total_s"] >= r["delivery_s"] >= r["deploy"]["terminal"],
            "clean identity or timing mismatch",
        )
        prev = rev
    (baseline,) = by["baseline"]
    trials(by["agent"])
    for row in by["agent"]:
        check(row["prior"] == baseline["image"] and row["clean"], "missing prior")
        check(
            row["restored"]["runtime"] == baseline["verified"]["runtime"]
            or name == "dokku",
            "wrong restored runtime",
        )
        check(
            row["promoted"]["runtime"] == row["image"] or name == "dokku",
            "wrong live image",
        )
        check(
            len({row["preview_job"], row["promoted"]["job"], row["restored"]["job"]})
            == 3,
            "reused job",
        )
    (broken,) = by["blocked"]
    check(
        broken["reason"] == "worker" and broken["prior"] == baseline["image"],
        "failed worker not blocked",
    )
    for key in ("git", "agent"):
        check(len({r["commit"] for r in by[key]}) == 10, "repeated change")
    git = metrics(by["git"], "clone_s", "build_s", "push_s", "delivery_s", "total_s")
    for metric in ("first", "ready", "terminal"):
        git[metric] = summary(
            [r["total_s"] - r["delivery_s"] + r["deploy"][metric] for r in by["git"]]
        )
    return {
        "name": name,
        "images": images,
        "commits": {k: [r["commit"] for r in by[k]] for k in ("git", "agent")},
        "deploy": metrics(deploy[1:], "first", "ready", "terminal"),
        "handover_errors": errors,
        "probes": sum(len(r["probes"]) for r in deploy[1:]),
        "restore_s": drill["recovery_s"],
        "git": git,
        "agent": {
            "stage_s": summary([r["stage_s"] for r in by["agent"]]),
            **{
                k: summary([r[k]["elapsed_s"] for r in by["agent"]])
                for k in ("promoted", "restored")
            },
        },
        "densities": [density(rows, count) for count in DENSITIES],
    }


def native(rows):
    runs = [r for r in rows if "trial" in r]
    trials(runs, 11)
    check(
        len({r["commit"] for r in runs}) == 11
        and len({r["image"] for r in runs}) == 11,
        "reused preview",
    )
    check(
        all(set(r["checks"].values()) == {"passed"} for r in runs),
        "failed verification",
    )
    check(all(r["restored"] == runs[0]["image"] for r in runs[1:]), "wrong rollback")
    check(
        {r["blocked"] for r in rows if "blocked" in r}
        == {"bad-job", "bad-route", "migration"},
        "missing negative",
    )
    check(
        any(r.get("mcp") for r in rows) and rows[-1].get("clean"),
        "missing MCP or cleanup",
    )
    (late,) = [r for r in rows if "actions" in r]
    check(
        late["actions"] == ["cutover_reverted", "recovery_verified"],
        "missing late recovery",
    )
    return dict(
        **metrics(runs[1:], "stage_s", "review_s", "promote_s", "recovery_s"),
        late=late["post_switch_failure_s"],
    )


def followup(rows, system, rate, drained, cpu=False):
    name = system["name"]
    check(all(r["platform"] == name for r in rows), "wrong recheck platform")
    expected = ["deploy"] * 2 + ["warm"] + ["confirm"] * 10 + ([] if cpu else ["soak"])
    size = len(expected)
    check([r["kind"] for r in rows[:size]] == expected, "incomplete recheck")
    check(all(r["kind"] == "failed_end" for r in rows[size:-1]), "unexpected recovery")
    trials(rows[:2], 2)
    for i, r in enumerate(rows[:2]):
        release(r, 0 if i else None, i, name)
        check(r["image"] == system["images"][i], "different recheck image")
    check(all(r["count"] == 1 for r in rows[2:size]), "wrong app count")
    warm = evaluate(rows[2:3], "warm", rate if drained else 4000)
    confirm = evaluate(rows[3:13], "confirm", rate)
    loads = [warm, confirm]
    if not cpu:
        loads.append(evaluate(rows[13:14], "soak", rate))
    end = rows[-1]
    check(
        end["kind"] == "verified"
        and end["rate"] == rate
        and end["confirmed"] == confirm["pass"]
        and end["soak"] is (None if cpu else bool(loads[-1]["pass"])),
        "recheck mismatch",
    )
    return {
        "name": name,
        "drained": drained,
        "rate": rate,
        "loads": loads,
        "rechecks": len(rows) - size - 1,
        "run": "cpu" if cpu else ("drain" if drained else "follow"),
    }


def export(folder):
    results = [analyze(n, read(folder, n)) for n in ORDER]
    for k in ("images", "commits"):
        check(all(r[k] == results[0][k] for r in results), "different inputs: " + k)
    result = {"platforms": results, "kaien_native": native(read(folder, "native"))}
    result["rechecks"] = []
    result["cpu"] = []
    for system in reversed(results):
        source = system["name"] + "-cpu"
        if (folder / (source + ".jsonl")).exists():
            result["cpu"].append(
                followup(read(folder, source), system, 4000, False, True)
            )
    for system in results:
        name = system["name"]
        rates = [d["confirmed"] or 0 for d in system["densities"]]
        for suffix, rate, drained in [
            ("-follow", max(rates), False),
            ("-drain-250", 250, True),
            ("-drain-500", 500, True),
        ]:
            if (folder / (name + suffix + ".jsonl")).exists():
                check(drained or rate > rates[0], "no higher target")
                result["rechecks"].append(
                    followup(read(folder, name + suffix), system, rate, drained)
                )
    (folder / "summary.json").write_text(
        json.dumps(result, indent=2, sort_keys=True, allow_nan=False) + "\n"
    )
    flat = []
    for r in results + result["rechecks"] + result["cpu"]:
        for d in r.get("densities", [r]):
            for m in d["loads"]:
                item = {
                    "platform": r["name"],
                    "apps": d.get("count", 1),
                    "run": r.get("run", "main"),
                    "target": r.get("rate"),
                }
                for key, val in m.items():
                    if isinstance(val, list):
                        item.update(
                            {
                                key + "_" + k: v
                                for k, v in zip(
                                    ("median", "min", "max"), val, strict=True
                                )
                            }
                        )
                    else:
                        item[key] = val
                flat.append(item)
    with (folder / "loads.csv").open("w", newline="") as f:
        writer = csv.DictWriter(
            f, fieldnames=sorted({k for item in flat for k in item})
        )
        writer.writeheader()
        writer.writerows(flat)
    return result


if __name__ == "__main__":
    export(Path(sys.argv[1]))
