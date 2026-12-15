"""One private dedicated pair, warmed 64-slot closed-loop throughput."""
import argparse
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import socket
import subprocess as sp
import time

from runner import (INVENTORY, VARIANTS, busy, configure, elapsed_cpu, process,
                    receive, snapshot, validate_hosts)


def run(ip, client, out, tuning=False):
    addr = ipaddress.IPv4Address(ip)
    if not any(addr in ipaddress.ip_network(n) for n in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")):
        raise ValueError("private IPv4 required")
    if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]*", client):
        raise ValueError("expected SSH alias")
    remote = ["ssh", "-oStrictHostKeyChecking=yes", "-oBatchMode=yes", "-oConnectTimeout=5",
              client, "cd kaien-probe &&"]
    hosts = [json.loads(sp.check_output(prefix + ["python3", "-"], text=True, timeout=15,
                                        input=INVENTORY.replace("'rate'", "'load'")))
             for prefix in [[], remote]]
    validate_hosts(*hosts, False)
    if len(hosts[1]["affinity"]) < 12:
        raise ValueError("client needs twelve CPUs")
    hashes = {p: hashlib.sha256(Path(p).read_bytes()).hexdigest()
              for p in ["origin", "proxy_bench", "nginx", "traefik", "caddy"]}
    build = json.loads(Path("release.json").read_text())
    if build["profile"] != "release" or hashes["proxy_bench"] != build["sha256"]:
        raise ValueError("incorrect build")
    out.mkdir(mode=0o700)
    log = out / "errors.log"
    commands = configure(ip, out)
    variants = ["pingora", "pingora-auto"] if tuning else VARIANTS[:4]
    manifest = dict(server=hosts[0], client=hosts[1], profile="tuning" if tuning else "closed", build=build,
                    binaries=hashes, commands=commands, clock_ticks=os.sysconf("SC_CLK_TCK"),
                    slots=64, rounds=4, seconds=15, warmup=3)
    (out / "manifest.json").write_text(json.dumps(manifest, indent=2, sort_keys=True))
    rejected = 0
    with process(["./origin"], log) as origin, (out / "windows.jsonl").open("x") as raw:
        if receive(origin) != "ready":
            raise RuntimeError("origin unavailable")
        for i in range(4):
            offset = i % len(variants)
            for name in variants[offset:] + variants[:offset]:
                settings = {}
                if name.startswith("pingora"):
                    settings = dict(KAIEN_PROXY_WORKERS="auto" if name.endswith("auto") else "4", KAIEN_PROXY_KEEPALIVE_POOL="128",
                                    KAIEN_PROXY_IDLE_SECS="30")
                with process(commands[name.split("-")[0]], log, XDG_CONFIG_HOME=str(out / "config"),
                             XDG_DATA_HOME=str(out / "data"), **settings) as proxy:
                    time.sleep(1)
                    if proxy.poll() is not None:
                        raise RuntimeError(name)
                    with socket.create_connection((ip, 18443), timeout=1):
                        pass
                    with process(remote + ["./load", ip], log) as load:
                        if receive(load) != "ready":
                            raise RuntimeError("client unavailable")
                        warm = receive(load, "3")
                        a = snapshot(proxy, origin, settings)
                        result = receive(load, "15")
                        b = snapshot(proxy, origin, settings)
                        issues = []
                        if warm["errors"] or result["errors"] or not result["valid"]:
                            issues.append("invalid response")
                        if b["origin"]["requests"] - a["origin"]["requests"] != result["valid"]:
                            issues.append("origin count mismatch")
                        if result["client_cores"] >= 9.6 or result["seconds"] > 15.75:
                            issues.append("client pressure or overrun")
                        cpu = elapsed_cpu(a, b, "proxy")
                        origin_cpu = elapsed_cpu(a, b, "origin_cpu")
                        host_busy = busy(a["host"], b["host"])
                        if host_busy >= .9:
                            issues.append("host saturated")
                        row = dict(name=name, trial=i, settings=settings, warmup=warm, before=a,
                                   after=b, load=result, proxy_cpu_s=cpu, origin_cpu_s=origin_cpu,
                                   host_busy=host_busy, issues=issues)
                        print(json.dumps(row), file=raw, flush=True)
                        print(name, i, round(result["rps"]), issues, flush=True)
                        rejected += bool(issues)
    (out / "summary.json").write_text(json.dumps(dict(windows=4*len(variants), rejected=rejected), indent=2))
    if rejected:
        raise SystemExit("rejected windows")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--ip", required=True)
    parser.add_argument("--client", required=True)
    parser.add_argument("--tuning", action="store_true")
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    run(args.ip, args.client, args.out.resolve(), args.tuning)
