"""Recompute the published benchmark tables from the two raw JSON records."""
import argparse
import hashlib
import json
import math
from pathlib import Path
from statistics import median


def require(value, message):
    if not value:
        raise ValueError(message)


def read(path):
    return json.loads(path.read_text())


def resources(window, names):
    samples = window["samples"]
    elapsed = samples[-1]["t"] - samples[0]["t"]
    require(elapsed > 0, "Empty resource interval")
    def total(sample, key):
        return sum(sample["units"][name][key] for name in names)

    cpu = total(samples[-1], "cpu_us") - total(samples[0], "cpu_us")
    require(cpu >= 0, "CPU counter reset")
    memory = [total(s, "memory") - total(s, "inactive_file") for s in samples]
    return dict(cpu_pct=cpu / (elapsed * 10_000), mib=sum(memory) / len(memory) / 2**20)


def percentile(histogram, p):
    target = math.ceil(sum(histogram.values()) * p)
    for us, count in sorted((int(k), v) for k, v in histogram.items()):
        target -= count
        if target <= 0:
            return us / 1000
    raise ValueError("Empty latency histogram")


def summarize(raw):
    name = raw["platform"]
    require(name in ("kaien", "dokploy"), "Unexpected platform")
    units = ["controller"] if name == "kaien" else ["controller", "postgres", "traefik"]
    require(len(raw["rounds"]) == 3, "Incomplete benchmark")
    deployments = raw["deployments"]
    require([d["revision"] for d in deployments] == [1, 2, 3], "Missing revision")
    require(len({d["image_id"] for d in deployments}) == 3, "Image reused")
    require(len({d["job"] for d in deployments}) == 3, "Job reused")
    rows = []
    for trial in raw["rounds"]:
        idle, loaded = trial["idle"], trial["loaded"]
        for window in (idle, loaded):
            require(len(window["samples"]) == 31 and 15 <= window["samples"][-1]["t"] < 16,
                    "Unexpected measurement duration")
        load = loaded["load"]
        require(load["concurrency"] == 16 and 15 <= load["seconds"] < 18, "Unexpected load")
        counts = load["counts"]
        histogram = counts["latency_us"]
        require(sum(histogram.values()) == counts["success"], "Incomplete latency data")
        row = dict(rps=counts["success"] / load["seconds"],
                   errors=sum(counts["errors"].values()), valid=counts["success"],
                   client_cpu_pct=100 * load["generator_cpu_seconds"] / load["seconds"])
        row.update({f"p{p}_ms": percentile(histogram, p / 100) for p in (50, 95, 99)})
        for phase in ("idle", "loaded"):
            for label, components in (("platform", units), ("app", ["workload"]),
                                      ("engine", ["docker", "containerd"])):
                for metric, value in resources(trial[phase], components).items():
                    row[f"{phase}_{label}_{metric}"] = value
        rows.append(row)
    summary = {k: median(r[k] for r in rows) for k in rows[0]}
    for k in ("errors", "valid"):
        summary[k] = sum(r[k] for r in rows)
    deploy_errors = 0
    for d in deployments:
        target = d["revision"]
        require(d["previous"]["revision"] == target - 1, "Previous revision missing")
        def valid(probe):
            return probe["code"] == 200 and probe["revision"] == target
        first = next(p["t"] for p in d["probes"] if valid(p))
        require(first == d["first_s"] and len(d["probes"]) >= 5 and
                all(valid(p) for p in d["probes"][-5:]) and d["success_observed_s"] <= d["confirmed_s"],
                "Missing stable deployment")
        deploy_errors += sum(p["code"] != 200 or p["revision"] not in (target - 1, target)
                             for p in d["probes"])
    summary["deploy_errors"] = deploy_errors
    summary["deploy_probes"] = sum(len(d["probes"]) for d in deployments)
    for k in ("first_s", "api_ack_observed_s", "success_observed_s", "confirmed_s"):
        summary[k] = median(d[k] for d in deployments)
    return dict(medians_and_totals=summary, rounds=rows,
                deployments=[{k: row[k] for k in ("revision", "image_id", "first_s",
                                                   "success_observed_s", "confirmed_s",
                                                   "api_ack_observed_s")} for row in deployments])


def compare(folder):
    pair = [read(folder / f"{name}.json") for name in ("dokploy", "kaien")]
    left, right = pair
    require([row["platform"] for row in pair] == ["dokploy", "kaien"], "Mismatched platforms")
    for field in ("cpus", "ram_bytes", "kernel", "arch", "docker"):
        require(left[field] == right[field], f"Different {field}")
    require([d["image_id"] for d in left["deployments"]] ==
            [d["image_id"] for d in right["deployments"]], "Different images")
    result = {}
    for row in pair:
        name = row["platform"]
        stats = summarize(row)
        stats["raw_sha256"] = hashlib.sha256((folder / f"{name}.json").read_bytes()).hexdigest()
        stats["environment"] = {key: row[key] for key in
                                ("arch", "cpus", "kernel", "ram_bytes", "created", "docker")}
        result[name] = stats
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, nargs="?", default=Path("."))
    print(json.dumps(compare(parser.parse_args().directory), indent=2, sort_keys=True))
