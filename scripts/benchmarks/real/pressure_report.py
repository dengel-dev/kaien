"""Offline checks for matched 48k/s runs and isolated lease measurements."""

import json
import random
import sys
from pathlib import Path

from evidence import burst, check, evaluate, read, release, summary, trials, workload

VARIANTS = ["base", "prior", "inline"]
ARMS = ["diagnostic1", "diagnostic2", "control", "spin"]


def order():
    rng = random.Random(3144)
    variants = VARIANTS.copy()
    rows = []
    for arm in ARMS:
        if arm == "diagnostic2":
            variants.reverse()
        else:
            rng.shuffle(variants)
        rows.extend(f"{arm} {v}" for v in variants)
    return rows


def histogram(h, n):
    check(h["n"] == n, "bad sample count")
    if n:
        check(0 <= h["p50"] <= h["p95"] <= h["p99"] <= h["max"], "bad percentile")
    else:
        check(set(h) == {"n"}, "latency without data")


def diagnostic(row, pacer, mode="single"):
    d = row["diagnostics"]
    missed = row["missed"]
    n = row["scheduled"] - missed
    check(
        d["mode"] == mode and d["pacer"] == pacer and d["trace_every"] == 251,
        "changed client",
    )
    check(
        d["attempted"] == n
        and d["transport_errors"] + d["invalid_responses"] + row["valid"] == n
        and min(d["invalid_responses"], d["transport_errors"]) >= 0,
        "wrong attempts",
    )
    for k, count in [
        ("wake_us", row["scheduled"]),
        ("queue_us", n),
        ("miss_wake_us", missed),
        ("miss_inflight", missed),
        ("request_us", row["valid"]),
    ]:
        histogram(d[k], count)
    check(
        0 <= d["wire_us"]["n"] <= d["ttfb_us"]["n"] <= (n + 250) // 251,
        "wrong trace count",
    )
    for k in ("ttfb_us", "wire_us", "sleep_wake_us"):
        histogram(d[k], d[k]["n"])
    check(
        0 <= d["peak_inflight"] <= 128
        and d["miss_inflight"].get("max", 0) <= 128
        and 0 <= d["misses_all_busy"] <= missed
        and 0 <= d["misses_queue_span"] <= d["misses_late_1ms"] <= missed,
        "wrong saturation",
    )
    check(d["network"] and min(d["network"].values()) >= 0, "missing network data")
    return d


def server(row):
    a, b = row["start"], row["end"]
    span = b["t"] - a["t"]
    check(
        span > 0
        and row["runtime_ns"] > 0
        and row["tasks"] > 0
        and row["wait_ns"] >= 0
        and row["slices"] > 0,
        "invalid scheduling",
    )
    out = {
        "rss_mib": b["rss_kib"] / 1024,
        "rss_high_mib": b["high_kib"] / 1024,
        "wait_ms_s": row["wait_ns"] / 1e6 / span,
        "run_ms_s": row["runtime_ns"] / 1e6 / span,
    }
    for namespace in ("net", "tcp"):
        for key, value in b[namespace].items():
            out[key] = value - a[namespace][key]
    check(
        min(out.values()) >= 0
        and 0 < out["rss_mib"] <= out["rss_high_mib"]
        and out["tx_bytes"] > 0,
        "host counter reset",
    )
    out["tx_mbps"] = out["tx_bytes"] * 8 / 1e6 / span
    return out


def pressure(rows, arm):
    check(
        [r["kind"] for r in rows]
        == ["deploy"] * 2 + ["warm"] + ["confirm"] * 10 + ["soak", "verified"]
        and all(r["platform"] == "kaien" for r in rows),
        "missing or repeated row",
    )
    trials(rows[:2], 2)
    for i, r in enumerate(rows[:2]):
        release(r, 0 if i else None, i, "kaien")
    result = {"images": [r["image"] for r in rows[:2]]}
    for phase in ("warm", "confirm", "soak"):
        samples = [r for r in rows if r["kind"] == phase]
        v = evaluate(samples, phase, 4000 if phase == "warm" else 48000)
        hosts = [server(r) for r in samples]
        for k in hosts[0]:
            data = [r[k] for r in hosts]
            v[k] = (
                summary(data) if k.endswith(("_mib", "_ms_s", "_mbps")) else sum(data)
            )
        if arm == "control":
            check(all("diagnostics" not in r for r in samples), "wrong control")
        else:
            ds = [diagnostic(r, "spin" if arm == "spin" else "sleep") for r in samples]
            for k in (
                "misses_late_1ms",
                "misses_queue_span",
                "misses_all_busy",
                "attempted",
                "transport_errors",
                "invalid_responses",
            ):
                v[k] = sum(d[k] for d in ds)
            for k in (
                "wake_us",
                "sleep_wake_us",
                "miss_wake_us",
                "miss_inflight",
                "queue_us",
                "request_us",
                "ttfb_us",
                "wire_us",
            ):
                for p in ("p50", "p95", "p99", "max"):
                    data = [d[k][p] for d in ds if d[k]["n"]]
                    v[k + "_" + p] = summary(data) if data else None
        result[phase] = v
    check(
        rows[-1]["rate"] == 48000
        and rows[-1]["confirmed"] == result["confirm"]["pass"]
        and rows[-1]["soak"] is bool(result["soak"]["pass"]),
        "inconsistent qualification",
    )
    result["qualified"] = (
        result["confirm"]["pass"] == 10 and result["soak"]["pass"] == 1
    )
    return result


def lease_cost(path):
    samples = {}
    for line in path.read_text().splitlines():
        prefix, *parts = line.split()
        n, trial, mode, elapsed = map(int, parts)
        key = (n, trial, mode)
        check(
            prefix == "lease_sample" and key not in samples and elapsed > 0,
            "invalid timing",
        )
        samples[key] = elapsed / (n * 100000)
    check(len(samples) == 66, "incomplete timings")
    return {
        str(n): {
            key: summary([samples[n, i, j] for i in range(1, 11)])
            for j, key in enumerate(["resolve", "secondary_lookup", "inline"])
        }
        for n in (1, 8)
    }


def prime_row(r):
    check(
        r["kind"] == "prime"
        and r["primed"] is True
        and r["valid"]
        == r["scheduled"]
        == r["held"]
        == r["distinct"]
        == r["open_after"]
        == 128
        and r["reused"] + r["fresh"] == 128
        and min(r["fresh"], r["reused"]) >= 0
        and r["errors"]
        == r["retries"]
        == r["invalid_responses"]
        == r["transport_errors"]
        == 0
        and r["seconds"] > 0,
        "incomplete TLS pool",
    )


def pool(rows, label):
    prime = label.startswith("primed")
    if prime:
        prime_row(rows[3])
    measurement = [r for r in rows if r["kind"] != "prime"]
    check(len(measurement) == len(rows) - int(prime), "unexpected prime command")
    result = pressure(measurement, "diagnostic1")
    ramp = measurement[3]
    d = ramp["diagnostics"]
    check(
        ("primed_reused" in d) == prime
        and 0 <= d.get("primed_reused", 0) <= 128
        and d["fresh_dials"] >= 0,
        "wrong pool mode",
    )
    result.update(
        prime=rows[3] if prime else None,
        ramp_missed=ramp["missed"],
        ramp_errors=ramp["errors"],
        ramp_dials=d["fresh_dials"],
        ramp_reused=d.get("primed_reused"),
        ramp_p95_us=ramp.get("p95_us"),
    )
    return result


def worker_run(rows, label):
    check(
        rows[-1]["workers"] == (4 if label.startswith("four") else 6),
        "wrong worker setting",
    )
    result = pressure(rows, "control")
    for phase in ("confirm", "soak"):
        samples = [r for r in rows if r["kind"] == phase]
        result[phase]["busiest_pct"] = summary(
            [r["busiest_ns"] / 1e7 / (r["end"]["t"] - r["start"]["t"]) for r in samples]
        )
        check(
            0
            < result[phase]["busiest_pct"][1]
            <= result[phase]["busiest_pct"][2]
            <= 101,
            "invalid busiest thread",
        )
    result["ramp_missed"] = rows[3]["missed"]
    return result


def analyze(folder):
    check((folder / "order").read_text().splitlines() == order(), "unexpected order")
    results = {}
    for pair in order():
        arm, variant = pair.split()
        key = arm + "-" + variant
        results[key] = pressure(read(folder, key), arm)
    check(len({tuple(v["images"]) for v in results.values()}) == 1, "changed workload")
    pools = {
        label: pool(read(folder, label + "-inline"), label)
        for label in ["ordinary1", "primed1", "primed2", "ordinary2"]
    }
    check(
        all(
            v["images"] == results["diagnostic1-base"]["images"] for v in pools.values()
        ),
        "pool images changed",
    )
    workers = {
        label: worker_run(read(folder, label + "-inline"), label)
        for label in ["four1", "six1", "six2", "four2"]
    }
    check(
        all(
            v["images"] == results["diagnostic1-base"]["images"]
            for v in workers.values()
        ),
        "worker images changed",
    )
    bursts = {}
    apps = {}
    for variant in ["prior", "inline"]:
        rows = read(folder, "burst-" + variant)
        for r in rows:
            if r["kind"] == "traffic":
                diagnostic(r, "sleep", "burst")
        bursts[variant] = burst(rows)
        apps[variant] = workload(read(folder, "real-" + variant), "kaien")
    check(
        bursts["prior"]["commits"] == bursts["inline"]["commits"],
        "different Git inputs",
    )
    check(
        all(apps["prior"][k] == apps["inline"][k] for k in ("image", "candidate")),
        "changed application",
    )
    return {
        "runs": results,
        "pool": pools,
        "workers": workers,
        "lease_ns": lease_cost(folder / "lease.txt"),
        "bursts": bursts,
        "apps": apps,
    }


if __name__ == "__main__":
    print(
        json.dumps(
            analyze(Path(sys.argv[1])), allow_nan=False, indent=2, sort_keys=True
        )
    )
