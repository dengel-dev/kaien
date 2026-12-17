"""Offline verifier for four.py --regression. Never combine with capacity searches."""
import json
import sys
import math
import re
from itertools import pairwise
from pathlib import Path
from four_report import check, aggregate, window, changes, release, SERVICES, finite, unique, unsigned
from density import percentile


def ordered(rows):
    samples = [r for r in rows if "start" in r and "end" in r]
    check(all(a["end"]["t"] <= b["start"]["t"] for a, b in pairwise(samples)),
          "overlapping samples")


def idle(row):
    start, end = row["start"], row["end"]
    seconds = end["t"] - start["t"]
    check(seconds >= 10, "short idle sample")
    check(start["data"].keys() == end["data"].keys() == {"kaien", "apps", "engine"},
          "wrong idle groups")
    out = {}
    for key, group in end["data"].items():
        unsigned(group, "memory", "inactive_file", "cpu_us")
        unsigned(start["data"][key], "cpu_us")
        mib = (group["memory"] - group["inactive_file"]) / 2**20
        cores = (group["cpu_us"] - start["data"][key]["cpu_us"]) / seconds / 1e6
        check(min(mib, cores) >= 0, "counter reset")
        out[key] = dict(MiB=mib, cores=cores)
    out["stack"] = {key: sum(v[key] for v in out.values()) for key in ["MiB", "cores"]}
    return out


def density_report(rows):
    check(len(rows) == 8 and all(r["platform"] == "kaien" for r in rows),
          "incomplete density run")
    before, after, warm, *traffic, end = rows
    check([before["kind"], after["kind"], warm["kind"], end["kind"]] ==
          ["always_on", "asleep", "warmup", "complete"] and end["clean"] is True,
          "incorrect phases")
    ordered(rows)
    unsigned(before, "running")
    count = before["running"] - 1
    check(1 <= count <= 100 and after["running"] == 1, "wrong application count")
    # Wake and load run concurrently. Either may write its record first.
    wake, = [r for r in traffic if r["kind"] == "wake"]
    loads = [r for r in traffic if r["kind"] == "neighbour"]
    check(len(loads) == 3, "missing neighbour windows")
    for trial, row in zip([0, 0, 1, 2], [warm, *loads]):
        check((row["rate"], row["duration"], row["trial"]) == (4000, 6, trial),
              "wrong neighbour window")
        window(row, "kaien")
    check(wake["attempts"] == count and wake["errors"] == 0 and
          sorted(r["app"] for r in wake["rows"]) == list(range(1, count + 1)),
          "incomplete wake")
    times = []
    for r in wake["rows"]:
        ms = r["milliseconds"]
        check(r["result"] == "valid" and math.isfinite(ms) and ms > 0, "failed wake")
        times.append(ms)
    stats = [percentile(times, p) for p in (50, 95, 99)]
    check(stats == wake["percentiles_ms"], "wrong cold latency")
    return dict(sleeping=count, always_on=idle(before), asleep=idle(after),
                wake_ms=stats, max_ms=max(times), warmup=aggregate([warm]),
                neighbour=aggregate(loads))


def verify(rows, target):
    ordered(rows)
    check(rows[0]["image"] != rows[1]["image"] and
          all(re.fullmatch(r"sha256:[0-9a-f]{64}", r["image"]) for r in rows[:2]),
          "invalid or repeated image")
    check(target in SERVICES and all(r['platform'] == target for r in rows), 'mixed platform')
    for i, prev in enumerate([None, 0]):
        check(rows[i]['kind'] == 'deploy' and rows[i]['trial'] == i, 'setup')
        release(rows[i], prev, i, target)
    result = {}
    i = 2
    for kind, rate, count in [('startup', 4000, 1), ('challenge', 48000, 10),
                              ('settle', 4000, 1), ('equal', 4000, 10)]:
        group = rows[i:i + count]
        check(len(group) == count, 'missing window')
        for trial, r in enumerate(group):
            check((r['kind'], r['trial'], r['duration'], r['rate']) == (kind, trial, 6, rate),
                  'wrong sample')
            window(r, target)
        result[kind] = aggregate(group)
        i += count
        if count == 10:
            check(rows[i]['kind'] == 'route' and rows[i]['phase'] == kind and
                  rows[i]['revision'] == 1, 'route unavailable')
            i += 1
    check(rows[-1]['kind'] == 'complete' and rows[-1]['clean'] is True, 'incomplete')
    result['switches'] = changes(rows[i:-1], target)
    return result


if __name__ == '__main__':
    data = {}
    for arg in sys.argv[1:]:
        rows = [json.loads(r, object_pairs_hook=unique, parse_float=finite, parse_constant=finite)
                for r in Path(arg).read_text().splitlines()]
        if rows[0]["kind"] == "always_on":
            check("density" not in data, "duplicate density run")
            data["density"] = density_report(rows)
            continue
        name = rows[0]['platform']
        check(name not in data, 'duplicate installation')
        data[name] = verify(rows, name)
    print(json.dumps(data, indent=2, allow_nan=False))
