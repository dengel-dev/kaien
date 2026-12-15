"""Audit dedicated profiles separately. Never silently omit a failed trial."""
import hashlib
import json
from pathlib import Path
from statistics import median
import sys

from report import analyze, read_run
from runner import VARIANTS, validate_hosts

PROFILES = {
    "baseline": (VARIANTS, 10, [1000, 5000], 30),
    "image": (VARIANTS[:4] + ["pingora-cache"], 5, [500, 1500], 10),
    "stress": (VARIANTS[:4], 3, [10000, 20000, 40000], 10),
}


def distribution(values):
    sample = list(values)
    return dict(min=min(sample), median=median(sample), max=max(sample))


def audit_window(row, seconds):
    issues = set(row["issues"])
    load = row["load"]
    count = load["scheduled"]
    if count != load["rate"] * seconds or load["valid"] + load["errors"] != count:
        raise ValueError("inconsistent load totals")
    if load["errors"] or load["missed"] or row["warmup"]["errors"]:
        issues.add("incomplete")
    if not (seconds * .99 <= load["seconds"] <= seconds * 1.05):
        issues.add("duration")
    if load["client_cores"] >= 1.6 or row["host_busy"] >= .9:
        issues.add("pressure")
    a, b = row["before"], row["after"]
    requests = b["origin"]["requests"] - a["origin"]["requests"]
    if row["name"] == "pingora-cache":
        if requests or b["pingora"]["cache_hits"] - a["pingora"]["cache_hits"] != count:
            issues.add("cache")
    elif requests != count:
        issues.add("origin")
    if b["origin"]["connections"] - a["origin"]["connections"] != row["new_sockets"]:
        raise ValueError("socket count mismatch")
    if row["name"].startswith("pingora"):
        if not b["pingora"]["available"]:
            issues.add("proxy unavailable")
        for key in ["proxy_errors", "responses_5xx"]:
            if b["pingora"][key] != a["pingora"][key]:
                issues.add("proxy errors")
    if (row["proxy_end_pss_kib"] <= 0 or row["proxy_cpu_s"] <= 0
            or a["proxy"]["members"] != b["proxy"]["members"]):
        issues.add("resource sample")
    return sorted(issues)


def profile(name, meta, summary, rows):
    variants, rounds, rates, seconds = PROFILES[name]
    if (meta["rehearsal"] or summary["rehearsal"] or meta.get("profile", "baseline") != name
            or meta["rounds"] != rounds or meta["rates"] != rates or meta["seconds"] != seconds):
        raise ValueError("wrong mode or workload")
    validate_hosts(meta["server"], meta["client"], False)
    if meta["build"]["profile"] != "release" or meta["build"]["sha256"] != meta["binaries"]["proxy_bench"]:
        raise ValueError("wrong build")
    if name == "image":
        logo = Path(__file__).resolve().parents[3] / "ui/static/dengel-logo.png"
        if hashlib.sha256(logo.read_bytes()).hexdigest() != meta["client"]["hashes"]["logo.png"]:
            raise ValueError("unexpected image")
    expected = {(proxy, rate, trial) for proxy in variants for rate in rates for trial in range(rounds)}
    actual = {(r["name"], r["load"]["rate"], r["trial"]) for r in rows}
    if expected != actual or len(expected) != len(rows) or len(rows) != summary["windows"]:
        raise ValueError("incomplete or duplicate evidence")
    if summary["rejected"] != sum(bool(r["issues"]) for r in rows):
        raise ValueError("rejection count mismatch")
    out = {"windows": len(rows), "runner_rejected": summary["rejected"], "rates": {}}
    for rate in rates:
        level = out["rates"][rate] = {}
        for proxy in variants:
            group = [r for r in rows if r["load"]["rate"] == rate and r["name"] == proxy]
            rejected = {r["trial"]: problems for r in group if (problems := audit_window(r, seconds))}
            entry = level[proxy] = dict(
                rejected=rejected,
                scheduled=sum(r["load"]["scheduled"] for r in group),
                valid=sum(r["load"]["valid"] for r in group),
                missed=sum(r["load"]["missed"] for r in group),
                origin_requests=sum(r["after"]["origin"]["requests"] - r["before"]["origin"]["requests"] for r in group),
                new_sockets=sum(r["new_sockets"] for r in group),
                max_client_cores=max(r["load"]["client_cores"] for r in group),
            )
            if rejected or summary["client_busy"] >= .9:
                continue
            entry.update(
                p50_us=distribution(r["load"]["p50_us"] for r in group),
                p95_us=distribution(r["load"]["p95_us"] for r in group),
                p99_us=distribution(r["load"]["p99_us"] for r in group),
                cpu_us=distribution(1e6 * r["proxy_cpu_s"] / r["load"]["valid"] for r in group),
                end_pss_mib=distribution(r["proxy_end_pss_kib"] / 1024 for r in group),
            )
    out["qualified"] = summary["client_busy"] < .9 and not any(
        item["rejected"] for group in out["rates"].values() for item in group.values()
    )
    if name == "baseline" and "medians_by_rate" not in analyze(meta, summary, rows):
        out["qualified"] = False
    return out


def closed(meta, summary, rows, name="closed"):
    """Report simultaneous-request throughput apart from scheduled latency."""
    if (meta["profile"], meta["slots"], meta["rounds"], meta["seconds"], meta["warmup"]) != (
            name, 64, 4, 15, 3):
        raise ValueError("unexpected concurrency or durations")
    validate_hosts(meta["server"], meta["client"], False)
    variants = ["pingora", "pingora-auto"] if name == "tuning" else VARIANTS[:4]
    expected = {(proxy, i) for proxy in variants for i in range(4)}
    if (len(rows) != len(expected) or summary["windows"] != len(expected)
            or {(r["name"], r["trial"]) for r in rows} != expected):
        raise ValueError("missing or duplicate throughput windows")
    if meta["build"]["profile"] != "release" or meta["build"]["sha256"] != meta["binaries"]["proxy_bench"]:
        raise ValueError("wrong release")
    for row in rows:
        a, b, load = row["before"], row["after"], row["load"]
        if row["name"].startswith("pingora"):
            workers = len(meta["server"]["affinity"]) if row["name"] == "pingora-auto" else 4
            if (b["pingora"]["workers"] != min(workers, 64)
                    or b["pingora"]["cache_assets"] != 0
                    or b["pingora"]["keepalive_pool"] != 128):
                raise ValueError("unexpected worker, cache or pool configuration")
        if (row["issues"] or load["slots"] != 64 or load["errors"] or row["warmup"]["errors"]
                or load["client_cores"] >= 9.6 or row["host_busy"] >= .9
                or b["origin"]["requests"] - a["origin"]["requests"] != load["valid"]
                or load["valid"] <= 0 or not 15 <= load["seconds"] <= 15.75
                or abs(load["valid"] / load["seconds"] - load["rps"]) > 0.01):
            raise ValueError("unqualified throughput window")
    if summary["rejected"]:
        raise ValueError("rejected throughput run")
    result = {}
    for proxy in variants:
        group = [r for r in rows if r["name"] == proxy]
        entry = result[proxy] = {
            metric: distribution(r["load"][metric] for r in group)
            for metric in ("rps", "p95_us", "p99_us", "client_cores")
        }
        entry["cpu_us"] = distribution(1e6 * r["proxy_cpu_s"] / r["load"]["valid"] for r in group)
        entry["proxy_cores"] = distribution(r["proxy_cpu_s"] / r["load"]["seconds"] for r in group)
        entry["end_pss_mib"] = distribution(r["after"]["proxy"]["pss_kib"] / 1024 for r in group)
    return result


def deployments(path):
    rows = [json.loads(line) for line in path.read_text().splitlines()]
    if ([r["revision"] for r in rows] != list(range(11))
            or len({r["image"] for r in rows}) != 11):
        raise ValueError("expected an initial deployment and ten distinct image updates")
    for row in rows:
        if (row["bad"] or row["samples"] < 5
                or not 0 <= row["accepted_s"] <= row["first_s"] <= row["stable_s"]
                or row["verified_s"] != max(row["stable_s"], row["terminal_s"])):
            raise ValueError("inconsistent deployment evidence")
    return {"initial_s": rows[0]["verified_s"], "update_probes": sum(r["samples"] for r in rows[1:]),
            "updates": {key: distribution(r[key] for r in rows[1:]) for key in
                        ["publish_s", "accepted_s", "first_s", "stable_s", "terminal_s", "verified_s"]}}


if __name__ == "__main__":
    data = {}
    identity = None
    for name in (*PROFILES, "closed", "tuning"):
        args = read_run(Path(sys.argv[1]) / name)
        meta = args[0]
        fingerprint = (meta["server"]["machine"], meta["client"]["machine"], meta["build"],
                       [meta["binaries"][k] for k in ("nginx", "traefik", "caddy")])
        if identity and identity != fingerprint:
            raise ValueError("hosts or proxy binaries changed between profiles")
        identity = fingerprint
        if name == "baseline":
            baseline_origin = meta["binaries"]["origin"]
        if name in ("closed", "tuning"):
            if meta["binaries"]["origin"] != baseline_origin:
                raise ValueError("different closed-loop origin")
            try:
                data[name] = closed(*args, name=name)
            except ValueError as exc:
                data[name] = {"qualified": False, "reason": str(exc)}
        else:
            data[name] = profile(name, *args)
    deploy_path = Path(sys.argv[1]) / "deployments.jsonl"
    if deploy_path.is_file():
        data["deployments"] = deployments(deploy_path)
    print(json.dumps(data, indent=2, sort_keys=True))
