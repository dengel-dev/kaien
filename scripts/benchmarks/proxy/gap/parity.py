"""Replay full-controller parity against the same campaign's RC.4 and nginx."""
import argparse
import json
import math
from pathlib import Path
from statistics import median

from gap import goal
from gap.run import CASES, values


RC4 = "fast-rc4-page-pin-mi-default"
# Archived controller from ovh-rc4-2026-12-13/final/manifest.json.
RC4_SHA256 = "0c62088215d2f839bf41a2c56b1178afffb8f70d5ccc9f44a0d3317c4aa91f07"


def ratios(metrics):
    return {
        "peak_vs_nginx": metrics["candidate_peak_rps"] / metrics["nginx_peak_rps"],
        "peak_vs_rc4": metrics["candidate_peak_rps"] / metrics["rc4_peak_rps"],
        "fixed_cpu_vs_rc4": metrics["candidate_fixed_cpu_us"] / metrics["rc4_fixed_cpu_us"],
    }


def assess(out):
    manifest = json.loads((out / "manifest.json").read_text())
    count = manifest["rounds"]
    if count < 3 or manifest["seconds"] != 15 or len(set(manifest["origin_cpus"])) != 4:
        raise ValueError("need at least three paired 15-second rounds and four origin cores")
    # goal.assess replays run.report, including the complete schedule, physical
    # CPU masks, both hosts, rejection accounting, cold starts and load checks.
    targets = goal.assess(out)
    candidate = targets["candidate"]
    if "fixed_pss_mib" not in targets or candidate in (RC4, "nginx"):
        raise ValueError("expected a compact full-controller candidate")
    binaries = manifest["binaries"]
    if binaries.get(CASES[RC4][0]) != RC4_SHA256:
        raise ValueError("expected the archived RC.4 controller")
    if len({binaries[CASES[name][0]] for name in (candidate, RC4, "nginx")}) != 3:
        raise ValueError("need three distinct binaries")

    samples = {}
    for line in (out / "windows.jsonl").read_text().splitlines():
        row = json.loads(line)
        key = row["trial"], row["name"], row["label"]
        if key in samples:
            raise ValueError("duplicate comparison window")
        # A supplied rate cannot stand in for observed completions.
        for phase in ("warmup", "load"):
            load = row[phase]
            if load["rps"] != load["valid"] / load["seconds"]:
                raise ValueError("rate inconsistent with verified replies")
        samples[key] = values(row, manifest["ticks"])
    if set(samples) != {(i, name, label) for i in range(count)
                        for name in (candidate, RC4, "nginx")
                        for label in ("fixed", "peak", "mix", "short")}:
        raise ValueError("incomplete matched comparison")

    rounds = []
    for i in range(count):
        metrics = {
            "candidate_peak_rps": samples[i, candidate, "peak"]["rps"],
            "nginx_peak_rps": samples[i, "nginx", "peak"]["rps"],
            "rc4_peak_rps": samples[i, RC4, "peak"]["rps"],
            "candidate_fixed_cpu_us": samples[i, candidate, "fixed"]["cpu_us"],
            "rc4_fixed_cpu_us": samples[i, RC4, "fixed"]["cpu_us"],
            "candidate_fixed_pss_mib": samples[i, candidate, "fixed"]["pss_mib"],
            "candidate_fixed_p99_us": samples[i, candidate, "fixed"]["p99_us"],
        }
        if not all(math.isfinite(x) and x > 0 for x in metrics.values()):
            raise ValueError("invalid comparison metric")
        rounds.append(dict(trial=i, metrics=metrics, ratios=ratios(metrics)))
    # Compare medians of unrounded observations, not the median of ratios.
    medians = {k: median(r["metrics"][k] for r in rounds) for k in rounds[0]["metrics"]}
    checks = {
        "prior_targets_every_round": targets["every_round_pass"],
        "nginx_peak_parity": medians["candidate_peak_rps"] >= medians["nginx_peak_rps"],
        "rc4_peak_retained": medians["candidate_peak_rps"] >= medians["rc4_peak_rps"],
        "rc4_fixed_cpu_retained": medians["candidate_fixed_cpu_us"] <= medians["rc4_fixed_cpu_us"],
    }
    return {
        "candidate": candidate,
        "checks": checks,
        "pass": all(checks.values()),
        "every_round_nginx_pass": all(r["metrics"]["candidate_peak_rps"] >=
                                      r["metrics"]["nginx_peak_rps"] for r in rounds),
        "medians": medians,
        "ratios": ratios(medians),
        "rounds": rounds,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    try:
        result = assess(parser.parse_args().out)
    except (OSError, KeyError, TypeError, ValueError, ZeroDivisionError) as error:
        result = {"pass": False, "error": str(error)}
    print(json.dumps(result, indent=2, sort_keys=True, allow_nan=False))
    if not result["pass"]:
        raise SystemExit(1)
