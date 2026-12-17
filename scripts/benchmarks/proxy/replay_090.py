"""Recompute the public comparison using the scorer for live campaigns."""
import csv
import json
from pathlib import Path
from statistics import median

from gap.run import report, values

ROOT = Path(__file__).with_name("release-090")


def replay_candidate():
    """Check all 36 values in the two 14 December website series."""
    root = ROOT.with_name("candidate-090")
    metrics = {
        "Verified requests/s at 64 slots": ("peak", "rps", 0),
        "CPU µs per request at 5,000/s": ("fixed", "cpu_us", 2),
        "Proportional memory (MiB) at 5,000/s": ("fixed", "pss_mib", 2),
        "Scheduled p99 (µs) at 5,000/s": ("fixed", "p99_us", 0),
        "p99 (µs) at 64 slots": ("peak", "p99_us", 0),
        "Proportional memory (MiB) at 64 slots": ("peak", "pss_mib", 2),
    }
    expected = {}
    for suite, template in (("portable", "release-{}-default"),
                            ("optimized", "fast-{}-join-page-pin-mi-default")):
        path = root / suite
        result = report(path)
        ticks = json.loads((path / "manifest.json").read_text())["ticks"]
        raw = [json.loads(line) for line in (path / "windows.jsonl").read_text().splitlines()]
        if result["rejected"] or result["windows"] != 36:
            raise ValueError(f"{suite}: invalid candidate campaign")
        for system, name in (("nginx 1.26.3", "nginx"),
                             ("Kaien 0.9.0 candidate", template.format("09")),
                             ("Kaien 0.8.0 candidate", template.format("08"))):
            for metric, (phase, field, digits) in metrics.items():
                key = (suite.title() + " · 0.9 and 0.8", system, metric)
                # Round once, before the release scorer rounds to three decimals.
                samples = [values(row, ticks)[field] for row in raw
                           if (row["name"], row["label"]) == (name, phase)]
                if len(samples) != 3:
                    raise ValueError(f"Expected three trials for {key}")
                expected[key] = round(median(samples), digits)
    with (root / "measurements.csv").open(newline="", encoding="utf-8") as src:
        for row in csv.DictReader(src):
            key = row["study"], row["system"], row["measurement"]
            if row["date"] != "2026-12-14" or expected.pop(key, None) != float(row["value"]):
                raise ValueError(f"Candidate CSV differs from raw results for {key}")
    if expected:
        raise ValueError(f"Missing candidate rows: {list(expected)}")
    print("14 December candidate: all 36 website measurements match.")


def replay():
    comparisons = []
    for suite, name in (("portable", "release-09-default"),
                        ("optimized", "fast-09-join-page-pin-mi-default")):
        path = ROOT / suite
        raw = [json.loads(line) for line in (path / "windows.jsonl").read_text().splitlines()]
        summary = report(path)
        if summary["rejected"] or summary["windows"] != 36:
            raise ValueError(f"{suite}: invalid campaign")
        for server in ("nginx", name):
            for label in ("fixed", "peak"):
                runs = [r for r in raw if (r["name"], r["label"]) == (server, label)]
                stats = summary["medians"][server + "/" + label]
                fields = ("rps", "cpu_us", "pss_mib", "p99_us", "request_p99_us",
                          "dispatch_p99_us", "backlog_p99_us", "queue_p99_us")
                row = dict(suite=suite, server="nginx" if server == "nginx" else "0.9.0",
                           test=label, windows=len(runs), **{key: stats[key] for key in fields},
                           p95_us=median(r["load"]["p95_us"] for r in runs))
                for phase in ("warmup", "load"):
                    for key in ("scheduled", "valid", "errors", "missed", "late_dispatches"):
                        row[f"{phase}_{key}"] = sum(r[phase][key] for r in runs)
                comparisons.append({key: str(value) for key, value in row.items()})
    with (ROOT / "nginx-090.csv").open(newline="") as src:
        if comparisons != list(csv.DictReader(src)):
            raise ValueError("published nginx comparison differs from raw results")
    print("15 December release: all 8 published rows match the two 36-window campaigns.")
    for case, warmup, timed in (("rejected/default09", 160, 0),
                                ("rejected/sustained09", 0, 116),
                                ("rejected/repeat09", 0, 236),
                                ("soak09", 0, 0), ("soak09-fast", 0, 0), ("nginx300", 0, 0)):
        result = report(ROOT / case)
        observed = result["warmup"]["missed"], result["missed"], result["rejected"]
        if observed != (warmup, timed, int(bool(warmup or timed))):
            raise ValueError(f"{case}: unexpected warmup misses, timed misses or rejections {observed}")
        print(f"{case}: {warmup} warmup and {timed} timed starts missed")


if __name__ == "__main__":
    replay_candidate()
    replay()
