"""Evaluate the matched full-controller goal from the raw dedicated trial."""
import argparse
import json
import math
from pathlib import Path
from statistics import median

from gap.run import COMPACT, report, values


def evaluate(rows, ticks, name):
    def samples(label):
        return [values(r, ticks) for r in rows if r["name"] == name and r["label"] == label]

    peak, fixed = samples("peak"), samples("fixed")
    if len(peak) != len(fixed) or len(peak) < 3:
        raise ValueError("need at least three paired rounds")
    rates = [x["rps"] for x in peak]
    costs = [x["cpu_us"] for x in fixed]
    verdict = dict(candidate=name, rounds=len(rates),
                peak_rps=median(rates), fixed_cpu_us=median(costs),
                slowest_rps=min(rates), highest_cpu_us=max(costs),
                median_pass=median(rates) >= 120000 and median(costs) <= 40,
                every_round_pass=min(rates) >= 120000 and max(costs) <= 40)
    if name in COMPACT:
        # Keep the original process-group PSS metric. Post-window smaps
        # and the peak-load PSS are diagnostics, never substitutions.
        sizes = [x["pss_mib"] for x in fixed]
        tails = [x["p99_us"] for x in fixed]
        peak_sizes = [x["pss_mib"] for x in peak]
        for group in (rates, costs, sizes, tails, peak_sizes):
            if not all(math.isfinite(x) and x > 0 for x in group):
                raise ValueError("invalid verification metric")
        verdict.update(fixed_pss_mib=median(sizes), highest_fixed_pss_mib=max(sizes),
                       peak_load_pss_mib=median(peak_sizes), fixed_p99_us=median(tails))
        verdict["median_pass"] &= median(sizes) <= 20 and median(tails) <= 600
        verdict["every_round_pass"] &= max(sizes) <= 20 and max(tails) <= 600
    return verdict


def assess(out):
    manifest = json.loads((out / "manifest.json").read_text())
    suite = manifest["suite"]
    if not suite.startswith("verify-") or manifest["seconds"] < 10:
        raise ValueError("use a complete verification suite with >=10 second windows")
    if (len(manifest["budget"]) != 4 or
            set(manifest["budget"]).intersection(manifest["origin_cpus"])):
        raise ValueError("need matched, isolated four-core budgets")
    summary = report(out)
    if summary["rejected"] or summary["errors"] or summary["warmup"]["errors"]:
        raise ValueError("rejected windows or incomplete load")
    name = suite.removeprefix("verify-")
    rows = [json.loads(x) for x in (out / "windows.jsonl").read_text().splitlines()]
    return evaluate(rows, manifest["ticks"], name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    result = assess(parser.parse_args().out)
    print(json.dumps(result, indent=2, sort_keys=True))
    if not result["median_pass"]:
        raise SystemExit(1)
