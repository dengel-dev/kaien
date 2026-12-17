"""Run in the private Linux fixture with python3 -m gap.run. See README.md."""
import argparse
from collections import defaultdict
from contextlib import contextmanager
import hashlib
import json
import math
import os
from pathlib import Path
import socket
from statistics import median
import subprocess as sp
import tempfile
import time

from campaign import mask, physical_first, pin_workers, topology_of
from runner import INVENTORY, busy, configure, process, receive, sample, validate_hosts
from gap.controller import _origin, _private, controller

# Binary, worker count, work stealing. All have the same four physical CPUs available.
CASES = {
    "direct": ("gap-probe", 4, True),
    "nginx": ("nginx", 4, True),
    "rc1": ("proxy_base", 4, True),
    "rc2": ("proxy_bench", 4, True),
    "train": ("proxy_train", 4, True),
    "local": ("proxy_bench", 4, False),
    "pgo": ("proxy_pgo", 4, True),
    "pgo-local": ("proxy_pgo", 4, False),
    "pgo-default": ("proxy_pgo", 4, True),
    "rc2-default": ("proxy_bench", 4, True),
    "pgo-fat": ("proxy_pgo_fat", 4, True),
    "pgo-fat-default": ("proxy_pgo_fat", 4, True),
    "pgo-one": ("proxy_pgo", 1, True),
    "pgo-two": ("proxy_pgo", 2, True),
    "pgo-mi": ("proxy_pgo_mimalloc", 4, True),
    "pgo-local-mi": ("proxy_pgo_mimalloc", 4, False),
    "train-full": ("kaien-train", 4, True),
    "controller-trained": ("kaien-trained", 4, True),
    "controller": ("kaien", 4, True),
    "controller-pgo": ("kaien-pgo", 4, True),
    "controller-local": ("kaien-pgo", 4, False),
}
# All new controller comparisons use the existing Docker fixture.
CASES.update({
    "rc2-full": ("kaien-rc2", 4, True),
    "rc2-one": ("kaien-rc2", 1, True),
    "rc2-two": ("kaien-rc2", 2, True),
    "rc2-burst": ("kaien-rc2", 2, True),
    "rc2-limited": ("kaien-rc2", 2, True),
    "train-fast": ("kaien-train", 4, True),
    "fast-pin-default": ("kaien-trained", 4, True),
    "fast-pin-mi-default": ("kaien-trained", 4, True),
    "fast-local-pin-default": ("kaien-trained", 4, False),
    "fast-local-pin-mi-default": ("kaien-trained", 4, False),
    "fast-je-default": ("kaien-trained", 4, True),
    "fast-local-je-default": ("kaien-trained", 4, False),
    "fast": ("kaien-trained", 4, True),
    "fast-default": ("kaien-trained", 4, True),
    "fast-local-default": ("kaien-trained", 4, False),
    "fast-mi-default": ("kaien-trained", 4, True),
    "fast-local-mi-default": ("kaien-trained", 4, False),
})
RC3 = {
    "bounded": (["rc2-one", "rc2-two", "rc2-full"], ["fixed", "mix"]),
    "placement": (["fast-pin-default", "fast-pin-mi-default", "fast-local-pin-default",
                   "fast-local-pin-mi-default", "fast-je-default", "fast-local-je-default"],
                  ["fixed", "peak"]),
    "cold": (["rc2-burst", "rc2-limited"], ["fixed"]),
    "train-fast": (["train-fast"], ["training"]),
    "tune": (["fast", "fast-default", "fast-local-default", "fast-mi-default",
              "fast-local-mi-default"], ["fixed", "peak"]),
}
for candidate in RC3["tune"][0] + RC3["placement"][0]:
    RC3["verify-" + candidate] = (["nginx", "rc2-full", candidate], ["fixed", "peak", "mix", "short"])
    RC3["burst-" + candidate] = ([candidate], ["fixed", "mix"])

# Keep prior suites reproducible. Compare the archived RC.3 controller
# to the compact build with the same probe, origin, CPU set and route.
PREVIOUS = "fast-prev-pin-mi-default"
CASES[PREVIOUS] = ("kaien-rc3", 4, True)
CASES["fast-prev-local-default"] = ("kaien-rc3", 4, False)
RC3["footprint"] = ([PREVIOUS, "fast-prev-local-default"], ["fixed", "peak"])
COMPACT = {
    "fast-small-default": True,
    "fast-small-pin-default": True,
    "fast-small-local-default": False,
    "fast-small-local-pin-default": False,
}
RC3["memory"] = (list(COMPACT), ["fixed", "peak"])
PAGES = ["fast-page-pin-mi-default", "fast-page-pin-mi-lean-default",
         "fast-page-pin-je-lean-default", "fast-page-pin-default"]
RC3["pages"] = (PAGES, ["fixed", "peak"])
COMPACT.update(dict.fromkeys(PAGES, True))
for candidate, stealing in COMPACT.items():
    CASES[candidate] = ("kaien-trained", 4, stealing)
    RC3["verify-" + candidate] = (["nginx", PREVIOUS, candidate], ["fixed", "peak", "mix", "short"])
    RC3["burst-" + candidate] = ([candidate], ["fixed", "mix"])

# Match the archived RC.4 executable and process policy. The candidate
# and controls share the origin, TLS, physical CPU budget and load plans.
RC4 = "fast-rc4-page-pin-mi-default"
CASES[RC4] = ("kaien-rc4", 4, True)
RC3["reference"] = (["nginx", RC4], ["fixed", "peak"])
CASES["fast-join-train"] = ("kaien-train", 4, True)
RC3["train-join"] = (["fast-join-train"], ["training"])
RC5 = {
    "fast-v5-join-page-pin-mi-default": True,
    "fast-v5-join-page-local-pin-mi-default": False,
    "fast-v5-page-pin-mi-default": True,
    "fast-v5-page-local-pin-mi-default": False,
}
RC3["speed"] = (list(RC5), ["fixed", "peak"])
COMPACT.update(RC5)
for candidate, stealing in RC5.items():
    CASES[candidate] = ("kaien-trained", 4, stealing)
    RC3["verify-" + candidate] = (["nginx", RC4, candidate], ["fixed", "peak", "mix", "short"])
    RC3["burst-" + candidate] = ([candidate], ["fixed", "mix"])

# Unrestricted control with identical fixed and mixed arrivals across
# all three servers. Leave the scored verification mode unchanged.
RC3["burst-comparison"] = (["nginx", RC4, "fast-v5-join-page-pin-mi-default"], ["fixed", "mix"])

# Compare actual release artifacts separately. Portable uses the default
# relay settings. Optimized uses the exact RC.5 runtime policy.
PORTABLE = ["release-08-default", "release-09-default"]
OPTIMIZED = ["fast-08-join-page-pin-mi-default", "fast-09-join-page-pin-mi-default"]
for version, portable, optimized in zip(("08", "09"), PORTABLE, OPTIMIZED, strict=True):
    CASES[portable] = ("kaien-" + version, 4, True)
    CASES[optimized] = ("kaien-" + version + "-v3", 4, True)
for suffix, names in [("", PORTABLE), ("-fast", OPTIMIZED)]:
    RC3["release-08" + suffix] = (["nginx", names[0]], ["fixed", "peak", "mix", "short"])
    RC3["release" + suffix] = (["nginx", *names], ["fixed", "peak", "mix", "short"])

# Current working build. Keep separate from every published release suite.
CASES["fast-dev-join-page-pin-mi-default"] = ("kaien-trained", 4, True)
CASES["portable-dev"] = ("kaien-portable", 4, True)
RC3["candidate"] = (
    ["nginx", "fast-dev-join-page-pin-mi-default", "portable-dev"], ["fixed", "peak"]
)

SOAK = {"soak": OPTIMIZED[0], "soak-portable": PORTABLE[0], "soak-nginx": "nginx",
        "soak-09": OPTIMIZED[1], "soak-09-portable": PORTABLE[1]}
for suite, server in SOAK.items():
    RC3[suite] = ([server], ["mix"])

LOAD = dict(fixed="spin fixed 5000", sleep="sleep fixed 5000", peak="closed fixed 0",
            mix="spin mix 5000", short="spin short 500", train="spin train 2500",
            training="spin train 1000")
SUITES = {
    "training": (["train"], ["train"]),
    "clock": (["direct", "nginx", "rc1", "rc2"], ["sleep", "fixed"]),
    "fresh": (["nginx", "rc1", "rc2", "local", "pgo", "pgo-local", "pgo-mi",
               "pgo-local-mi"], ["fixed", "peak"]),
    "extra": (["nginx", "rc2-default", "pgo", "pgo-default", "pgo-fat", "pgo-fat-default"],
              ["fixed", "peak"]),
    "workers": (["pgo-one", "pgo-two", "pgo"], ["fixed"]),
    "mixed": (["nginx", "rc1", "rc2", "pgo", "pgo-local"], ["peak", "mix", "short", "fixed"]),
    "train-full": (["train-full"], ["training"]),
    "full": (["nginx", "controller-pgo", "controller-trained"], ["fixed", "peak", "mix", "short"]),
    "docker": (["nginx", "controller", "controller-pgo", "controller-local"],
               ["fixed", "mix", "peak", "short"]),
    "traffic-profile": (["rc2", "pgo"], ["fixed", "mix"]),
    "profile": (["rc2", "pgo-local"], ["peak", "short"]),
}


SUITES.update(RC3)
DOCKER = {"docker", "train-full", "full", *RC3}
UNTIMED = {"training", "train-full", "train-fast", "train-join", "profile", "traffic-profile"}


def load_mode(suite, name):
    if suite in SOAK:
        return "load-trace"
    if name == "rc2-burst" or suite.startswith("burst-"):
        return "load-legacy"
    # The four-permit experiment is a negative control only. Never let
    # it replace the TCP cap for ordinary scheduled measurements.
    if suite == "cold" and name == "rc2-limited":
        return "load"
    return "load-bounded"


def plan(suite, rounds):
    names, loads = SUITES[suite]
    for trial in range(rounds):
        start = trial * max(1, len(names) // rounds) % len(names)
        for name in names[start:] + names[:start]:
            order = loads[::1 if trial % 2 == 0 else -1]
            for group in ([order] if suite == "mixed" else [[x] for x in order]):
                yield trial, name, group


def check_load(load, label, seconds):
    issues = []
    mode, kind, rate = LOAD[label].split()
    n = load["valid"]
    if (load["mode"], load["workload"], load["rate"]) != (mode, kind, int(rate)):
        issues.append("load mismatch")
    if (not n or load["errors"] or load["missed"] or load["failures"] or
            n != load["started"] or n != load["scheduled"] or
            (int(rate) and n != int(rate) * seconds) or
            not seconds * .99 <= load["seconds"] <= seconds * 1.05):
        issues.append("failed, missed or incomplete load")
    if load["client_cores"] >= 11 or load["tls_resumed"]:
        issues.append("client saturation or TLS resumption")
    expected = {"json": 70, "short": 10, "static": 20} if kind == "mix" else (
        {"json": 50, "short": 20, "static": 30} if kind == "train" else None)
    if expected:
        sizes = ([512, 4096, 16384, 63716, 131072] if kind == "mix"
                 else [768, 2048, 8192, 32768, 98304])
        if (load["counts"] != {k: v * n // 100 for k, v in expected.items()} or
                load["static_sizes"] != {str(k): expected["static"] * n // 500 for k in sizes}):
            issues.append("traffic mix mismatch")
    elif load["counts"] != {kind: n}:
        issues.append("wrong workload")
    if load["new_tcp"] < load["counts"].get("short", 0):
        issues.append("missing handshakes")
    if n and (abs(load["mean_us"] - load["request_mean_us"] - load["backlog_mean_us"]) > .001 or
              abs(load["backlog_mean_us"] - load["dispatch_mean_us"] - load["queue_mean_us"]) > .001):
        issues.append("timing mismatch")
    return issues


def check(row, meta):
    a, b = row["before"], row["after"]
    result, label = row["load"], row["label"]
    issues = check_load(result, label, meta["seconds"])
    issues.extend("warmup " + s for s in check_load(row["warmup"], label, 2))
    if (a["proxy"]["members"] != b["proxy"]["members"] or
            a["mask"] != meta["budget"] or b["mask"] != meta["budget"] or
            b["proxy"]["ticks"] <= a["proxy"]["ticks"]):
        issues.append("CPU budget or process change")
    if busy(a["host"], b["host"]) >= .9:
        issues.append("host saturated")
    if b["origin"]["requests"] - a["origin"]["requests"] != result["valid"]:
        issues.append("origin count mismatch")
    if b["metrics"] is not None:
        m = b["metrics"]
        binary, workers, stealing = CASES[row["name"]]
        if (m["workers"] != workers or m["keepalive_pool"] != 128 or
                m.get("work_stealing", True) != stealing or
                m["idle_timeout_seconds"] != (None if row["name"].endswith("-default") else 30) or
                (binary.startswith("proxy_") and binary != "proxy_base" and
                 m["benchmark_routes"] != (3076 if meta["suite"] in ("training", "mixed", "profile", "traffic-profile") else 1))):
            issues.append("settings mismatch")
        if (m["requests"] - a["metrics"]["requests"] != result["valid"] or
                any(m[k] != a["metrics"][k] for k in ("responses_5xx", "proxy_errors"))):
            issues.append("proxy accounting")
    if meta["suite"] in RC3:
        issues.extend(check_cold(row, meta))
    return issues


def valid_trace(load):
    # Every verified response must contribute to all three transport
    # stages. Missing observations cannot turn a failed window into a pass.
    trace = load.get("trace")
    if not trace or not load["valid"] or trace.get("complete") != load["valid"]:
        return False
    stages = ("assign", "first_byte", "body")
    keys = ("due_us", "dispatch_us", "begin_us", "assigned_us", "first_byte_us", "verified_us")
    try:
        means = [trace[k + "_mean_us"] for k in stages]
        if (not all(math.isfinite(x) and x >= 0 for x in means) or
                not math.isclose(sum(means), load["request_mean_us"], abs_tol=.001)):
            return False
        overflow = trace["first_overflow_us"]
        if (overflow > 0) != bool(load["missed"]):
            return False
        blocked = trace["in_flight"]
        if len(blocked) > load["slots"] or any(
                not s["begin_us"] <= overflow <= s["verified_us"] for s in blocked):
            return False
        worst = trace["longest"]
        for span in [*worst.values(), *blocked]:
            times = [span[k] for k in keys]
            if (not 0 <= span["seq"] < load["scheduled"] or
                    times[0] != span["seq"] * 1000000 // load["rate"] or times != sorted(times)):
                return False
        for stage, left, right in zip(("dispatch", "queue", *stages, "request"),
                                      (*keys[:-1], "begin_us"), (*keys[1:], "verified_us"), strict=True):
            maximum = (trace if stage in stages else load)[stage + "_max_us"]
            # Offsets and individual intervals are truncated independently.
            if worst[stage][right] - worst[stage][left] - maximum not in (0, 1):
                return False
    except (TypeError, KeyError, ZeroDivisionError):
        return False
    return True


def check_cold(row, meta):
    issues = []
    name, label = row["name"], row["label"]
    if "-pin-" in name and any(row[stage]["pins"] != [[cpu] for cpu in meta["budget"]]
                               for stage in ("cold", "before", "after")):
        issues.append("worker pin mismatch")
    mode = load_mode(meta["suite"], name)
    reusable = label not in ("peak", "short")
    expected = 4 if reusable and mode == "load" else 0
    cap = 8 if reusable and mode == "load-bounded" else 0
    for phase, start, end in [("warmup", "cold", "before"), ("load", "before", "after")]:
        x, a, b = row[phase], row[start], row[end]
        if mode == "load-trace" and not valid_trace(x):
            issues.append(phase + " incomplete stage timing")
        if (x["acquisition_limit"] != expected or x.get("open_conn_cap", 0) != cap or
                x["slots"] != (64 if label == "peak" else 32)):
            issues.append(phase + " client settings mismatch")
        if (x["scheduled"] != x["started"] + x["missed"] or
                x["errors"] != x["scheduled"] - x["valid"] or
                (x["missed"] == 0) != (x["first_missed_seq"] == x["last_missed_seq"] == -1)):
            issues.append(phase + " invalid miss accounting")
        if b["origin"]["requests"] - a["origin"]["requests"] != x["valid"]:
            issues.append(phase + " origin count mismatch")
        if name == "nginx":
            continue
        m, old = b["metrics"], a["metrics"]
        if (m["requests"] - old["requests"] != x["valid"] or
                any(m[k] != old[k] for k in ("responses_5xx", "proxy_errors", "cache_hits"))):
            issues.append(phase + " controller accounting")
        if name in PORTABLE and any(snap.get("fast_http1") is not False for snap in (m, old)):
            issues.append(phase + " unexpected relay mode")
        if (name in RC5 or name in OPTIMIZED or name in PORTABLE or name == "fast-join-train") and any(
                snap.get("coalesce") is not ("-join-" in name) for snap in (m, old)):
            issues.append(phase + " coalescing setting mismatch")
        if name.startswith("fast") or name == "train-fast":
            if (not m.get("fast_http1") or
                    m["fast_http1_requests"] - old["fast_http1_requests"] != x["valid"]):
                issues.append(phase + " fast path coverage")
    return issues


def stats(proxy, origin, binary):
    metrics = (receive(proxy, "stats") if binary.startswith("proxy_") else
               proxy.metrics() if binary.startswith("kaien") else None)
    return dict(proxy=sample(proxy.pid), metrics=metrics, mask=sorted(os.sched_getaffinity(proxy.pid)),
                pins=[sorted(os.sched_getaffinity(tid)) for tid in getattr(proxy, "pinned", [])],
                host=list(map(int, Path("/proc/stat").read_text().splitlines()[0].split()[1:9])),
                origin=receive(origin, "stats"))


def spool_config(data, root):
    paths = ("client_body", "proxy", "fastcgi", "uwsgi", "scgi")
    for kind in paths:
        prefix = f"{kind}_temp_path "
        if data.count(prefix) != 1:
            raise ValueError(f"expected a single {kind} spool")
        data = data.replace(prefix, prefix + str(root) + "/")
    return data


def wait_for_listener(proxy, name, ip):
    for _ in range(100):
        if proxy.poll() is not None:
            raise RuntimeError(f"{name} exited during startup")
        try:
            with socket.create_connection((ip, 18443), timeout=.2):
                break
        except OSError:
            time.sleep(.05)
    else:
        raise TimeoutError(name)
    time.sleep(.2)


@contextmanager
def serve(name, ip, out, meta):
    binary, workers, stealing = CASES[name]
    cpus = meta["budget"]
    if binary.startswith("kaien"):
        with controller(ip, workers=workers, cpus=cpus, binary=binary,
                        work_stealing=stealing, fast=name.startswith("fast") or name == "train-fast",
                        default_idle=name.endswith("-default"), mimalloc="-mi-" in name,
                        jemalloc="-je-" in name, small_pages="-page-" in name,
                        lean="-lean-" in name, coalesce="-join-" in name) as proxy:
            if "-pin-" in name:
                proxy.pinned = pin_workers(proxy.pid, cpus)
            yield proxy
        return
    env = {}
    if name == "nginx":
        cmd = configure(ip, out)["nginx"]
        conf = out / "nginx.conf"
        data = conf.read_text().replace("worker_processes auto;", "worker_processes 4;")
        if meta["suite"] in DOCKER:
            data = data.replace("127.0.0.1:19000", _origin()[1] + ":19000")
            # The root master drops privileges for workers. The evidence
            # tree stays private. nginx creates and owns the child spool
            # directory inside a fresh, traversable parent for this window.
            with tempfile.TemporaryDirectory(prefix="kaien-spool-", dir="/tmp") as root:
                os.chmod(root, 0o711)
                conf.write_text(spool_config(data, root))
                with process(mask(cpus) + cmd, out / "errors.log") as proxy:
                    wait_for_listener(proxy, name, ip)
                    yield proxy
            return
        conf.write_text(data)
    elif name == "direct":
        cmd = ["./gap-probe", "direct", ip]
    else:
        cmd = ["./" + binary, ip]
        expanded = meta["suite"] in ("training", "mixed", "profile", "traffic-profile")
        env = dict(KAIEN_PROXY_WORKERS=str(workers), KAIEN_PROXY_KEEPALIVE_POOL="128",
                   KAIEN_PROXY_IDLE_SECS="" if name.endswith("-default") else "30", KAIEN_PROXY_WORK_STEALING=str(int(stealing)),
                   KAIEN_BENCH_ROUTES=str(int(expanded)))
    with process(mask(cpus) + cmd, out / "errors.log", **env) as proxy:
        if name == "direct":
            if receive(proxy) != "ready":
                raise RuntimeError("direct server unavailable")
            time.sleep(.2)
        else:
            wait_for_listener(proxy, name, ip)
        yield proxy
        if name == "train":
            proxy.stdin.close()
            if proxy.wait(timeout=30):
                raise RuntimeError("instrumentation flush failed")

def measure(meta, out, remote, ip, trial, name, label, proxy, origin, position):
    binary = CASES[name][0]
    seconds = meta["seconds"]
    mode = load_mode(meta["suite"], name)
    with process(remote + ["./gap-probe", mode, ip], out / "errors.log") as load:
        if receive(load) != "ready":
            raise RuntimeError("load generator unavailable")
        cold = stats(proxy, origin, binary) if meta["suite"] in RC3 else None
        warm = receive(load, LOAD[label] + " 2")
        before = stats(proxy, origin, binary)
        perf = None
        if meta["suite"] in ("profile", "traffic-profile"):
            path = out / (name + "-" + label + ".data")
            perf = sp.Popen(["sudo", "-n", "perf", "record", "-e", "cpu-clock", "-F", "99",
                             "--call-graph", "dwarf,8192", "-p", str(proxy.pid),
                             "-o", str(path), "--", "sleep", str(seconds - 1)])
        result = receive(load, f"{LOAD[label]} {seconds}", seconds + 15)
        after = stats(proxy, origin, binary)
        if perf and perf.wait(timeout=10):
            raise RuntimeError("perf failed")
    row = dict(name=name, label=label, trial=trial, position=position, warmup=warm,
               before=before, after=after, load=result)
    if cold is not None:
        row["cold"] = cold
    if binary.startswith("kaien"):
        # Read after both timed snapshots. nginx uses multiple processes
        # and a master-only sample would be misleading.
        from gap.memory import breakdown
        row["memory"] = breakdown(proxy.pid)
    row["issues"] = check(row, meta)
    return row


def values(row, ticks):
    a, b = [row[k]["proxy"] for k in ("before", "after")]
    load = row["load"]
    cpu = (b["ticks"] - a["ticks"]) / ticks
    keys = ("rps", "p99_us", "request_p99_us", "dispatch_p99_us", "backlog_p99_us",
            "queue_p99_us", "request_mean_us", "backlog_mean_us", "client_cores")
    return dict(cpu_us=1e6 * cpu / load["valid"], rps_core=load["valid"] / cpu,
                pss_mib=b["pss_kib"] / 1024, **{k: load[k] for k in keys})


def report(out):
    meta = json.loads((out / "manifest.json").read_text())
    rows = [json.loads(x) for x in (out / "windows.jsonl").read_text().splitlines()]
    expected = [(i, n, label, pos) for i, n, labels in plan(meta["suite"], meta["rounds"])
                for pos, label in enumerate(labels)]
    if not expected or expected != [(r["trial"], r["name"], r["label"], r["position"]) for r in rows]:
        raise ValueError("incomplete or reordered campaign")
    validate_hosts(meta["server"], meta["client"], False)
    if meta["budget"] != physical_first(meta["topology"])[0][:4]:
        raise ValueError("physical budget mismatch")
    groups = defaultdict(list)
    for r in rows:
        if check(r, meta) != r["issues"]:
            raise ValueError("inconsistent exclusions")
        groups[r["name"] + "/" + r["label"]].append(r)
    results = {}
    for key, group in sorted(groups.items()):
        if any(r["issues"] for r in group) or meta["suite"] in UNTIMED:
            continue
        samples = [values(r, meta["ticks"]) for r in group]
        results[key] = {k: round(median(x[k] for x in samples), 3) for k in samples[0]}

    def totals(phase):
        return {k: sum(r[phase][k] for r in rows)
                for k in ("valid", "scheduled", "late_dispatches", "missed", "errors")}

    return dict(windows=len(rows), rejected=sum(bool(r["issues"]) for r in rows),
                medians=results, warmup=totals("warmup"), **totals("load"))


def validate_duration(suite, seconds):
    limit = 900 if suite in SOAK else 60
    if not 2 <= seconds <= limit:
        raise ValueError(f"{suite} requires 2 to {limit} seconds")


def run(args):
    suite, ip = args.suite, _private(args.ip)
    validate_duration(suite, args.seconds)
    if suite in UNTIMED and args.rounds != 1:
        raise ValueError("profiles require a single round")
    docker = suite in DOCKER
    if (os.geteuid() == 0) != docker:
        raise ValueError("use sudo only for the Docker suite")
    out = args.out.resolve()
    out.mkdir(mode=0o700)
    remote = (["runuser", "-u", "debian", "--"] if docker else []) + [
        "ssh", "-oStrictHostKeyChecking=yes", "-oBatchMode=yes", "-oConnectTimeout=5",
        "probe", "cd kaien-probe &&"]
    inventory = INVENTORY.replace("'rate'", "'gap-probe'")
    server, client = [json.loads(sp.check_output(prefix + ["python3", "-"], text=True, timeout=15,
                                                input=inventory)) for prefix in [[], remote]]
    validate_hosts(server, client, False)
    if len(client["affinity"]) < 12 or server["model"] != client["model"]:
        raise ValueError("need matching CPU models and 12 load CPUs")
    topology = topology_of(server["affinity"])
    ordered, _ = physical_first(topology)
    binaries = {CASES[n][0] for n in SUITES[suite][0]}
    if any("-je-" in n for n in SUITES[suite][0]):
        binaries.add("/lib/x86_64-linux-gnu/libjemalloc.so.2")
    if any("-mi-" in n for n in SUITES[suite][0]):
        binaries.add("/lib/x86_64-linux-gnu/libmimalloc.so.3")
    if "proxy_pgo_mimalloc" in binaries:
        binaries.add("mimalloc.sha256")
    meta = dict(server=server, client=client, topology=topology, budget=ordered[:4],
                origin_cpus=ordered[4:8], ticks=os.sysconf("SC_CLK_TCK"), suite=suite,
                seconds=args.seconds, rounds=args.rounds,
                binaries={b: hashlib.sha256(Path(b).read_bytes()).hexdigest() for b in sorted(binaries)})
    if docker and "nginx" in SUITES[suite][0]:
        meta["nginx_spool"] = "isolated"
    (out / "manifest.json").write_text(json.dumps(meta, indent=2, sort_keys=True) + "\n")
    cmd = mask(ordered[4:8]) + ["./gap-probe", "origin"]
    if docker:
        cmd = ["docker", "run", "--rm", "--pull=never", "--name", "kaien-gap-origin",
               "-i", "--network", "kaien", "--cpuset-cpus=" + mask(ordered[4:8])[-1],
               "kaien-gap-app:local", "container"]
    with (out / "windows.jsonl").open("x") as raw, process(cmd, out / "errors.log") as origin:
        if receive(origin) != "ready":
            raise RuntimeError("origin unavailable")
        try:
            for trial, name, labels in plan(suite, args.rounds):
                with serve(name, ip, out, meta) as proxy:
                    for position, label in enumerate(labels):
                        row = measure(meta, out, remote, ip, trial, name, label, proxy,
                                      proxy if name == "direct" else origin, position)
                        print(json.dumps(row, separators=(",", ":")), file=raw, flush=True)
                        print(trial, name, label, row["issues"] or
                              {k: round(v, 2) for k, v in values(row, meta["ticks"]).items()
                               if k in ("rps", "cpu_us", "p99_us", "pss_mib")}, flush=True)
        finally:
            if docker and origin.poll() is None:
                sp.run(["docker", "stop", "-t", "2", "kaien-gap-origin"], check=True, timeout=15)
    summary = report(out)
    (out / "summary.json").write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
    if summary["rejected"]:
        raise SystemExit("inspect rejected windows")
    if suite in ("training", "train-full", "train-fast", "train-join"):
        (out / "checks.json").write_text(json.dumps(dict(binary=CASES[name][0], load=row["load"]),
                                                   indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ip")
    parser.add_argument("--suite", choices=SUITES)
    parser.add_argument("--seconds", type=int, default=10, help="2-60 seconds, up to 900 in soak suites")
    parser.add_argument("--rounds", type=int, choices=range(1, 11), default=3)
    parser.add_argument("--report", action="store_true")
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    if args.report:
        print(json.dumps(report(args.out), indent=2, sort_keys=True))
    elif not args.ip or not args.suite:
        parser.error("run needs --ip and --suite")
    else:
        run(args)
