"""Audit completeness before emitting any performance comparisons."""
import json
from pathlib import Path
from statistics import median
import sys

from runner import VARIANTS, validate_hosts


def analyze(meta, summary, rows):
    if meta.get("profile", "baseline") != "baseline":
        raise ValueError("supplementary profiles cannot enter the baseline comparison")
    local = meta["rehearsal"]
    validate_hosts(meta["server"], meta["client"], local)
    if local != summary["rehearsal"]:
        raise ValueError("mode mismatch")
    rounds, rates, seconds = (1, [100, 500], 2) if local else (10, [1000, 5000], 30)
    if (meta["rounds"], meta["rates"], meta["seconds"]) != (rounds, rates, seconds):
        raise ValueError("unexpected workload")
    if not local and (meta["build"]["profile"] != "release" or
                      meta["build"]["sha256"] != meta["binaries"]["proxy_bench"]):
        raise ValueError("release provenance missing")
    expected = {(name, trial, rate) for name in VARIANTS
                for trial in range(rounds) for rate in rates}
    keys = {(r["name"], r["trial"], r["load"]["rate"]) for r in rows}
    if keys != expected or len(rows) != len(expected) or summary["windows"] != len(rows):
        raise ValueError("incomplete or duplicate windows")
    report = {"rehearsal": local, "windows": len(rows), "scheduled": 0, "valid": 0,
              "rejected": [], "client_busy": summary["client_busy"]}
    for row in rows:
        load = row["load"]
        count = load["scheduled"]
        report["scheduled"] += count
        report["valid"] += load["valid"]
        a, b = row["before"], row["after"]
        if (row["issues"] or load["valid"] != count or load["missed"] or load["errors"]
                or count != load["rate"] * seconds or load["seconds"] > seconds * 1.05
                or b["origin"]["requests"] - a["origin"]["requests"] != count
                or row["host_busy"] >= 0.9 or load["client_cores"] >= 1.6
                or row["proxy_end_pss_kib"] <= 0 or row["proxy_cpu_s"] < 0
                or row["warmup"]["errors"]):
            report["rejected"].append([row["name"], row["trial"], load["rate"]])
    if local or report["rejected"] or summary["rejected"] or summary["client_busy"] >= 0.9:
        return report
    report["medians_by_rate"] = {}
    for rate in rates:
        results = report["medians_by_rate"][rate] = {}
        for name in VARIANTS:
            trials = [r for r in rows if r["load"]["rate"] == rate and r["name"] == name]
            results[name] = {
                "p95_us": median(t["load"]["p95_us"] for t in trials),
                "p99_us": median(t["load"]["p99_us"] for t in trials),
                "cpu_us_per_request": median(1e6 * t["proxy_cpu_s"] / t["load"]["valid"] for t in trials),
                "end_pss_kib": median(t["proxy_end_pss_kib"] for t in trials),
                "new_origin_connections": median(t["new_sockets"] for t in trials),
            }
    return report


def read_run(path):
    return (json.loads((path / "manifest.json").read_text()),
            json.loads((path / "summary.json").read_text()),
            [json.loads(line) for line in (path / "windows.jsonl").read_text().splitlines()])


if __name__ == "__main__":
    report = analyze(*read_run(Path(sys.argv[1])))
    print(json.dumps(report, indent=2))
    if "medians_by_rate" not in report:
        sys.exit("No comparison. Rehearsal or rejected evidence.")
