"""Diagnostic profiles on isolated synthetic fixtures only. Never time a ranked window with perf."""
import argparse
from collections import Counter
import ipaddress
import json
from pathlib import Path
import re
import subprocess as sp
import time
import sys

from runner import process, receive


def stacks(lines):
    # perf script -F comm,pid,event,ip,sym,dso. Keep symbols, discard addresses and paths.
    counts = Counter()
    stack = []
    for line in lines:
        if not line.strip():
            if stack:
                counts[tuple(reversed(stack))] += 1
            stack.clear()
            continue
        frame = re.match(r"^\s*([0-9a-f]+)\s+(.+)\s+\(([^()]*)\)\s*$", line)
        if frame:
            symbol = re.sub(r"\+0x[0-9a-f]+$|::h[0-9a-f]{16}$", "", frame[2].strip())
            symbol = re.sub(r"0x[0-9a-f]{6,}", "address", symbol)
            symbol = re.sub(r"\[[0-9a-f]{16}\]", "", symbol)
            if len(symbol) > 200:
                symbol = symbol[:96] + "..." + symbol[-101:]
            domain = "kernel " if "kernel" in frame[3] else ""
            stack.append(domain + symbol.replace(";", ","))
    if stack:
        counts[tuple(reversed(stack))] += 1
    return counts


def run(ip, client, binary, out, workers):
    if not any(ipaddress.IPv4Address(ip) in ipaddress.ip_network(net)
               for net in ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")):
        raise ValueError("private IPv4 required")
    if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]*", client):
        raise ValueError("SSH alias required")
    out.mkdir(mode=0o700)
    log = out / "diagnostic.log"
    remote = ["ssh", "-oStrictHostKeyChecking=yes", "-oBatchMode=yes", client,
              "cd kaien-probe && ./load", ip]
    with process(["./origin"], log) as origin, process(
        ["./" + binary, ip], log, KAIEN_PROXY_WORKERS=str(workers), KAIEN_PROXY_IDLE_SECS="30"
    ) as proxy:
        if receive(origin) != "ready":
            raise RuntimeError("origin unavailable")
        time.sleep(1)
        with process(remote, log) as load:
            if receive(load) != "ready" or receive(load, "3")["errors"]:
                raise RuntimeError("warmup failed")
            before = receive(origin, "stats")["requests"]
            if binary == "proxy_train":
                result = receive(load, "15", 45)
            else:
                record = ["sudo", "-n", "perf", "record", "-e", "cpu-clock", "-F", "99",
                          "--call-graph", "dwarf,8192", "-p", str(proxy.pid),
                          "-o", str(out / "perf.data"), "--", "sleep", "12"]
                with log.open("ab") as err, sp.Popen(record, stderr=err) as perf:
                    result = receive(load, "15", 45)
                    if perf.wait(timeout=20):
                        raise RuntimeError("profiling failed")
            if result["errors"] or result["valid"] != receive(origin, "stats")["requests"] - before:
                raise RuntimeError("invalid responses or origin counts")
            (out / "checks.json").write_text(json.dumps(dict(binary=binary, workers=workers, load=result),
                                                          indent=2, sort_keys=True) + "\n")
        if binary == "proxy_train":
            # The instrumented executable flushes LLVM counters at normal exit.
            proxy.stdin.close()
            if proxy.wait(timeout=30):
                raise RuntimeError("training process did not exit cleanly")
            return
    with (out / "cpu.folded").open("x") as f:
        # Keep raw samples on the ephemeral machine. GNU c++filt handles
        # Rust v0 names; demangle before shortening long type parameters.
        with sp.Popen(["sudo", "-n", "perf", "script", "-i", str(out / "perf.data"),
                       "-F", "comm,pid,event,ip,sym,dso"], stdout=sp.PIPE) as p:
            with sp.Popen(["c++filt", "-s", "rust"], stdin=p.stdout, stdout=sp.PIPE,
                          text=True, errors="replace") as demangle:
                p.stdout.close()
                counts = stacks(demangle.stdout)
                if demangle.wait() or p.wait() or not counts:
                    raise RuntimeError("no samples")
        for path, count in counts.most_common():
            print(";".join(path), count, file=f)
    print(binary, workers, "samples", sum(counts.values()))


if __name__ == "__main__":
    if sys.argv[1:] == ["--fold"]:
        counts = stacks(sys.stdin)
        if not counts:
            raise RuntimeError("no samples")
        for path, count in counts.most_common():
            print(";".join(path), count)
        sys.exit(0)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ip", required=True)
    parser.add_argument("--client", required=True)
    parser.add_argument("--binary", choices=("proxy_bench", "proxy_base", "proxy_train"), required=True)
    parser.add_argument("--workers", type=int, choices=(4, 8, 16), default=4)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    run(args.ip, args.client, args.binary, args.out, args.workers)
