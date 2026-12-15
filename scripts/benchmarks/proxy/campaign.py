"""Dedicated Linux ingress experiment. See README.md for the isolated fixture."""
import argparse
from collections import defaultdict
from contextlib import nullcontext
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import socket
from statistics import median
import subprocess as sp
from tempfile import TemporaryDirectory
import time

from runner import INVENTORY, busy, configure, process, receive, snapshot, validate_hosts

SUITES = ("sweep", "matched", "builds", "image")
FOLLOWUP = ("fresh", "efficiency", "scale")
WORKERS = (2, 4, 6, 8, 12, 16)
PROXIES = ("proxy_bench", "caddy", "traefik", "nginx")
WARMUP = 3
RATES = {"closed": None, "scheduled": 5000, "png": 1500}


def physical_first(topology):
    """Keep package identifiers, since core IDs can repeat across sockets."""
    groups = defaultdict(list)
    for cpu, package, core in sorted(topology):
        groups[package, core].append(cpu)
    if len(groups) < 8:
        raise ValueError("need eight physical cores")
    ordered = [cpu for _, cpu in sorted(
        (sibling, cpu) for group in groups.values() for sibling, cpu in enumerate(group))]
    return ordered, len(groups)


def topology_of(cpus):
    rows = []
    for cpu in cpus:
        path = Path(f"/sys/devices/system/cpu/cpu{cpu}/topology")
        rows.append([cpu, int((path / "physical_package_id").read_text()),
                     int((path / "core_id").read_text())])
    return rows


def mask(cpus):
    return ["taskset", "-c", ",".join(map(str, cpus))] if cpus else []


def pin_workers(pid, cpus):
    # pingora-proxy 0.9.1 http_proxy_service uses "Pingora HTTP Proxy Service".
    # Linux comm truncates to 15 bytes. Do not silently substitute process affinity.
    directory = Path(f"/proc/{pid}/task")
    names = {int(p.name): (p / "comm").read_text().strip() for p in directory.iterdir()}
    workers = sorted(t for t, name in names.items() if name.startswith("Pingora HTTP"))
    if len(workers) != len(cpus):
        raise RuntimeError(f"expected {len(cpus)} proxy threads, found {list(names.values())}")
    for tid, cpu in zip(workers, cpus):
        os.sched_setaffinity(tid, {cpu})
    return workers


def validate_options(suites, variants):
    if not suites or len(set(suites)) != len(suites) or not set(suites) <= set(SUITES + FOLLOWUP):
        raise ValueError("expected distinct suites from " + ",".join(SUITES))
    if (len(variants) > 16 or len(set(variants)) != len(variants) or
            any(not re.fullmatch(r"proxy_[A-Za-z0-9._-]+", v) or v in ("proxy_base", "proxy_bench")
                for v in variants)):
        raise ValueError("use distinct additional proxy_* executable names")
    if variants and "builds" not in suites:
        raise ValueError("include the builds suite to compare extra executables")


def cases(suite, variants):
    if suite in ("efficiency", "fresh"):
        return [(name, name, 4, "budget", False)
                for name in ("proxy_base", "proxy_bench", "proxy_pgo", "proxy_pgo_mimalloc")]
    if suite == "scale":
        return [(f"{n}-{name}", name, n, "normal", False)
                for n in (4, 6, 8, 12) for name in ("proxy_pgo", "proxy_pgo_mimalloc")]
    if suite == "sweep":
        return [(f"{n}-{kind}", "proxy_bench", n, kind, False)
                for n in WORKERS for kind in ("normal", "pinned")]
    if suite == "builds":
        binaries = ["proxy_base", "proxy_bench", *variants]
    else:
        binaries = PROXIES
    result = [(name, name, 4, "budget", False) for name in binaries]
    if suite == "image":
        result.extend((name + "-cache", name, 4, "budget", True) for name in ("proxy_bench", "nginx"))
    return result


def modes(suite):
    if suite == "fresh":
        return ["scheduled"]
    if suite in ("efficiency", "scale"):
        return ["closed"]
    if suite == "image":
        return ["png"]
    if suite == "sweep":
        return ["closed"]
    return ["closed", "scheduled"]


def command_for(ip, out, commands, binary, workers, cached, pin, cache_dir):
    settings = {}
    if binary.startswith("proxy_"):
        cmd = ["./" + binary, ip]
        settings.update(KAIEN_PROXY_WORKERS=str(workers), KAIEN_PROXY_KEEPALIVE_POOL="128",
                        KAIEN_PROXY_IDLE_SECS="30")
        if cached:
            settings["KAIEN_PROXY_CACHE_ASSETS"] = "app.test/logo.png"
    elif binary == "nginx":
        cmd = commands[binary].copy()
        if cached:
            # One file, fresh tmpfs directory per run. Match the exact public URL.
            config = (out / "nginx.conf").read_text().replace(
                "http {", f"http {{\n    proxy_cache_path {cache_dir} keys_zone=assets:1m max_size=16m;")
            config = config.replace("location / {", "location = /logo.png {\n"
                                    "            proxy_cache assets;\n"
                                    "            proxy_cache_lock on;")
            cmd[-1] = str(out / "nginx-cache.conf")
            Path(cmd[-1]).write_text(config)
    else:
        cmd = commands[binary]
        settings["GOMAXPROCS"] = str(workers)
    return mask(pin) + cmd, settings


def check_window(row, seconds, budget):
    issues = []
    warm, result = row["warmup"], row["load"]
    a, b = row["before"], row["after"]
    rate = RATES[row["mode"]]
    if warm["errors"] or not warm["valid"]:
        issues.append("warmup failure")
    if result["errors"] or not result["valid"]:
        issues.append("invalid or unstarted requests")
    if rate:
        if result["missed"]:
            issues.append("missed starts")
        if (result["rate"] != rate or result["scheduled"] != rate * seconds or
                result["valid"] + result["errors"] != result["scheduled"] or
                result["missed"] > result["errors"]):
            issues.append("invalid scheduled counts")
    elif result["slots"] != 64:
        issues.append("wrong concurrency")
    if result["client_cores"] >= (1.6 if rate else 9.6) or not seconds <= result["seconds"] <= seconds * 1.05:
        issues.append("client pressure or overrun")
    if row["host_busy"] >= .9:
        issues.append("host saturated")
    if row["proxy_cpu_s"] <= 0 or row["origin_cpu_s"] < 0 or b["proxy"]["pss_kib"] <= 0:
        issues.append("invalid CPU sample")
    if budget and any(x != budget for x in (row["cpu_mask"], row["end_mask"])):
        issues.append("unexpected process affinity")
    if row["pins"] and (row["pins"] != row["end_pins"] or len(row["pins"]) != row["workers"]):
        issues.append("worker binding changed")
    requests = b["origin"]["requests"] - a["origin"]["requests"]
    if requests != (0 if row["cached"] else result["valid"]):
        issues.append("origin count mismatch")
    if row["cached"] and not a["origin"]["requests"]:
        issues.append("missing cache fill")
    if row["binary"].startswith("proxy_"):
        stats = b["pingora"]
        if not stats["available"] or stats["workers"] != row["workers"] or stats["keepalive_pool"] != 128:
            issues.append("proxy settings mismatch")
        if any(stats[k] != a["pingora"][k] for k in ("responses_5xx", "proxy_errors")):
            issues.append("proxy errors")
        if row["cached"] and stats["cache_hits"] - a["pingora"]["cache_hits"] != result["valid"]:
            issues.append("incomplete cache hits")
    return issues


def measure(ip, remote, log, origin, proxy, settings, seconds, cpus, tids, mode, details, ticks):
    rate = RATES[mode]
    args = ["./rate", ip, "18443"] if rate else ["./load", ip]
    if mode == "png":
        args.append("image")
    with process(remote + args, log) as load:
        if receive(load) != "ready":
            raise RuntimeError("load client unavailable")
        warm = receive(load, f"1000 {WARMUP}" if rate else str(WARMUP))
        affinity = sorted(os.sched_getaffinity(proxy.pid))
        stats = details["binary"].startswith("proxy_")
        a = snapshot(proxy, origin, stats)
        result = receive(load, f"{rate} {seconds}" if rate else str(seconds), seconds + 15)
        b = snapshot(proxy, origin, stats)
        end = sorted(os.sched_getaffinity(proxy.pid))
        end_pins = [sorted(os.sched_getaffinity(t)) for t in tids]
    row = dict(details, mode=mode, settings=settings, warmup=warm, before=a, after=b, load=result,
               cpu_mask=affinity, end_mask=end, pins=[[c] for c in cpus] if tids else [],
               end_pins=end_pins, host_busy=busy(a["host"], b["host"]))
    for label, key in [("proxy", "proxy_cpu_s"), ("origin_cpu", "origin_cpu_s")]:
        if a[label]["members"] != b[label]["members"]:
            raise RuntimeError(f"{label} process group changed")
        row[key] = (b[label]["ticks"] - a[label]["ticks"]) / ticks
    row["issues"] = check_window(row, seconds, sorted(cpus))
    return row


def run_case(ip, remote, out, commands, topology, suite, case, trial, seconds, ticks):
    name, binary, workers, policy, cached = case
    ordered, physical = physical_first(topology)
    cpus = ordered[:workers] if policy != "normal" else []
    # In budget runs, leave all SMT siblings idle and isolate the origin from the proxy.
    origin_cpus = ordered[4:physical] if policy == "budget" else []
    log = out / "errors.log"
    area = TemporaryDirectory(dir="/dev/shm", prefix="kaien-") if cached and binary == "nginx" else nullcontext()
    cmd_origin = mask(origin_cpus) + ["./origin"] + (["image"] if suite == "image" else [])
    with area as cache_dir, process(cmd_origin, log) as origin:
        if receive(origin) != "ready":
            raise RuntimeError("origin unavailable")
        cmd, settings = command_for(ip, out, commands, binary, workers, cached, cpus, cache_dir)
        with process(cmd, log, XDG_CONFIG_HOME=str(out / "config"),
                     XDG_DATA_HOME=str(out / "data"), **settings) as proxy:
            time.sleep(1)
            if proxy.poll() is not None:
                raise RuntimeError(f"{name} exited, inspect {log}")
            with socket.create_connection((ip, 18443), timeout=1):
                pass
            tids = pin_workers(proxy.pid, cpus) if policy == "pinned" else []
            origin_mask = sorted(os.sched_getaffinity(origin.pid))
            if origin_cpus and origin_mask != sorted(origin_cpus):
                raise RuntimeError("invalid origin affinity")
            details = dict(name=name, binary=binary, suite=suite, trial=trial, workers=workers,
                           cached=cached, origin_mask=origin_mask, command=cmd)
            for mode in modes(suite)[::1 if trial % 2 == 0 else -1]:
                yield measure(ip, remote, log, origin, proxy, settings, seconds, cpus, tids, mode, details, ticks)


def summarize(meta, rows):
    """Check all declared groups before publishing medians. Keep rejected counts visible."""
    validate_options(meta["suites"], meta["variants"])
    if meta["seconds"] not in (3, 15) or not 1 <= meta["rounds"] <= 10:
        raise ValueError("invalid study duration")
    expected = {(suite, case[0], mode, trial): case
                for suite in meta["suites"] for case in cases(suite, meta["variants"])
                for mode in modes(suite) for trial in range(meta["rounds"])}
    ordered, physical = physical_first(meta["topology"])
    groups = defaultdict(list)
    for row in rows:
        key = row["suite"], row["name"], row["mode"], row["trial"]
        if key not in expected:
            raise ValueError(f"duplicate or unexpected trial {key}")
        _, binary, workers, policy, cached = expected.pop(key)
        cpus = ordered[:workers] if policy != "normal" else []
        if (row["binary"], row["workers"], row["cached"]) != (binary, workers, cached):
            raise ValueError(f"settings mismatch {key}")
        if row["pins"] != ([[x] for x in cpus] if policy == "pinned" else []):
            raise ValueError(f"pinning mismatch {key}")
        if policy == "normal" and (row["cpu_mask"] != sorted(ordered) or row["end_mask"] != sorted(ordered)):
            raise ValueError("normal sweep unexpectedly restricted")
        if row["origin_mask"] != sorted(ordered[4:physical] if policy == "budget" else ordered):
            raise ValueError("invalid origin mask")
        a, b = row["before"], row["after"]
        for field, attr in [("proxy", "proxy_cpu_s"), ("origin_cpu", "origin_cpu_s")]:
            for sample in (a[field], b[field]):
                if sample["ticks"] != sample["user_ticks"] + sample["system_ticks"]:
                    raise ValueError("CPU tick sum mismatch")
            delta = b[field]["ticks"] - a[field]["ticks"]
            if a[field]["members"] != b[field]["members"] or row[attr] != delta / meta["clock_ticks"]:
                raise ValueError(f"invalid CPU counter {key}")
        if row["host_busy"] != busy(a["host"], b["host"]):
            raise ValueError("invalid host CPU")
        if row["issues"] != check_window(row, meta["seconds"], sorted(cpus)):
            raise ValueError(f"rejection mismatch {key}")
        groups["/".join(key[:3])].append(row)
    if expected:
        raise ValueError(f"missing trials {list(expected)[:3]}")

    summary = {"windows": len(rows), "rejected": sum(bool(r["issues"]) for r in rows), "groups": {}}
    for name, group in groups.items():
        stats = {"failed_windows": sum(bool(r["issues"]) for r in group),
                 "origin_requests": sum(r["after"]["origin"]["requests"] - r["before"]["origin"]["requests"]
                                        for r in group)}
        for key in ("valid", "errors", "missed"):
            stats[key] = sum(r["load"].get(key, 0) for r in group)
        stats["response_failures"] = stats["errors"] - stats["missed"]
        summary["groups"][name] = stats
        if stats["failed_windows"]:
            continue
        samples = defaultdict(list)
        for row in group:
            data = row["load"]
            valid, elapsed = data["valid"], data["seconds"]
            samples["rps"].append(valid / elapsed)
            samples["cpu_us"].append(row["proxy_cpu_s"] * 1e6 / valid)
            for part in ("user", "system"):
                key = part + "_ticks"
                ticks = row["after"]["proxy"][key] - row["before"]["proxy"][key]
                samples[part + "_us"].append(ticks / meta["clock_ticks"] * 1e6 / valid)
            samples["proxy_cores"].append(row["proxy_cpu_s"] / elapsed)
            samples["rps_per_core"].append(valid / row["proxy_cpu_s"])
            samples["proxy_origin_us"].append((row["proxy_cpu_s"] + row["origin_cpu_s"]) * 1e6 / valid)
            samples["pss_mib"].append(row["after"]["proxy"]["pss_kib"] / 1024)
            for key in ("p95_us", "p99_us"):
                samples[key].append(data[key])
        stats["median"] = {key: round(median(values), 3) for key, values in samples.items()}
        stats["range"] = {key: [round(min(values), 3), round(max(values), 3)]
                          for key, values in samples.items()}
    return summary


def report(out, save=False):
    meta = json.loads((out / "manifest.json").read_text())
    validate_hosts(meta["server"], meta["client"], False)
    if (meta["build"]["profile"] != "release" or meta["build"]["sha256"] != meta["binaries"]["proxy_bench"]
            or meta["rates"] != RATES or meta["warmup"] != WARMUP
            or sorted(x[0] for x in meta["topology"]) != meta["server"]["affinity"]):
        raise ValueError("campaign manifest mismatch")
    rows = list(map(json.loads, (out / "windows.jsonl").read_text().splitlines()))
    result = summarize(meta, rows)
    if save:
        (out / "summary.json").write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    elif json.loads((out / "summary.json").read_text()) != result:
        raise ValueError("summary mismatch")
    print(f"{result['windows']} windows, {result['rejected']} rejected")
    print("suite/proxy/load                              valid missed failed origin"
          "       req/s   CPU us   cores  PSS MiB  p99 us")
    for group, stats in sorted(result["groups"].items()):
        label = (f"{group:<42} {stats['valid']:>8} {stats['missed']:>5} "
                 f"{stats['response_failures']:>5} {stats['origin_requests']:>8}")
        if stats["failed_windows"]:
            print(label, "inconclusive")
        else:
            m = stats["median"]
            print(label, f"{m['rps']:>9.0f} {m['cpu_us']:>8.2f} {m['proxy_cores']:>6.2f}"
                         f" {m['pss_mib']:>8.2f} {m['p99_us']:>7.1f}")
    if result["rejected"]:
        raise SystemExit(2)


def run(args):
    addr = ipaddress.IPv4Address(args.ip)
    if not any(addr in ipaddress.ip_network(n) for n in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")):
        raise ValueError("private IPv4 required")
    if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]*", args.client):
        raise ValueError("expected SSH alias")
    out = args.out.resolve()
    if not re.fullmatch(r"[/A-Za-z0-9._-]+", str(out)):
        raise ValueError("use a simple fixture path")
    suites = args.suite.split(",")
    validate_options(suites, args.variant)
    remote = ["ssh", "-oStrictHostKeyChecking=yes", "-oBatchMode=yes", "-oConnectTimeout=5",
              args.client, "cd kaien-probe &&"]
    inventory = INVENTORY.replace("'rate'", "'rate','load','logo.png'")
    server, client = [json.loads(sp.check_output(prefix + ["python3", "-"], text=True, timeout=15,
                                                input=inventory)) for prefix in [[], remote]]
    validate_hosts(server, client, False)
    if (server["architecture"] != client["architecture"] or len(client["affinity"]) < 12 or
            (set(suites).intersection(("sweep", "scale")) and len(server["affinity"]) < max(WORKERS))):
        raise ValueError("need matching architectures, 12 client CPUs, 16 server CPUs for sweep")
    if Path("body").read_bytes() != bytes(1024) or Path("logo.png").stat().st_size != 63716:
        raise ValueError("wrong fixture")
    topology = topology_of(server["affinity"])
    physical_first(topology)
    binaries = {"origin", "proxy_bench"} | {c[1] for suite in suites for c in cases(suite, args.variant)}
    hashes = {p: hashlib.sha256(Path(p).read_bytes()).hexdigest() for p in sorted(binaries)}
    build = json.loads(Path("release.json").read_text())
    if build["profile"] != "release" or hashes["proxy_bench"] != build["sha256"]:
        raise ValueError("incorrect release binary")
    out.mkdir(mode=0o700)
    commands = configure(args.ip, out)
    nginx = out / "nginx.conf"
    nginx.write_text(nginx.read_text().replace("worker_processes auto;", "worker_processes 4;"))
    ticks = os.sysconf("SC_CLK_TCK")
    meta = dict(server=server, client=client, topology=topology, suites=suites, variants=args.variant,
                build=build, binaries=hashes, clock_ticks=ticks, rounds=args.rounds, seconds=args.seconds,
                warmup=WARMUP, closed_slots=64, scheduled_slots=32, rates=RATES)
    (out / "manifest.json").write_text(json.dumps(meta, indent=2, sort_keys=True) + "\n")
    with (out / "windows.jsonl").open("x") as raw:
        for suite in suites:
            variants = cases(suite, args.variant)
            for trial in range(args.rounds):
                offset = trial % len(variants)
                for case in variants[offset:] + variants[:offset]:
                    for row in run_case(args.ip, remote, out, commands, topology, suite, case,
                                        trial, args.seconds, ticks):
                        print(json.dumps(row, sort_keys=True), file=raw, flush=True)
                        print(suite, row["name"], row["mode"], trial, row["load"]["valid"],
                              row["issues"], flush=True)
    report(out, save=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ip")
    parser.add_argument("--client")
    parser.add_argument("--suite", default=",".join(SUITES))
    parser.add_argument("--variant", action="append", default=[])
    parser.add_argument("--rounds", type=int, choices=range(1, 11), default=2)
    parser.add_argument("--seconds", type=int, choices=(3, 15), default=15)
    parser.add_argument("--report", action="store_true")
    parser.add_argument("out", type=Path)
    options = parser.parse_args()
    if options.report:
        report(options.out)
    elif not options.ip or not options.client:
        parser.error("--ip and --client required")
    else:
        run(options)
