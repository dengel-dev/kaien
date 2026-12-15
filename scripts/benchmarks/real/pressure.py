"""Matched one-app load with host and per-process pressure counters."""

import json
import ssl
import subprocess as sp
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "dedicated"))
import campaign as c

g = c.g
RATE = 48000


def netstats():
    lines = Path("/proc/net/netstat").read_text().splitlines()
    for i, header in enumerate(lines):
        if header.startswith("TcpExt:"):
            fields = dict(zip(header.split(), lines[i + 1].split(), strict=True))
            return {
                k: int(fields[k])
                for k in (
                    "ListenDrops",
                    "ListenOverflows",
                    "TCPBacklogDrop",
                    "TCPTimeouts",
                )
            }
    raise ValueError("missing TCP counters")


def sample(paths, proc, nic):
    data = c.snapshot(paths)
    status = {
        k: int(v.split()[0])
        for k, v in (
            line.split(":", 1) for line in (proc / "status").read_text().splitlines()
        )
        if k in ["VmRSS", "VmHWM"]
    }
    # Match thread IDs within a single window only. Short-lived threads
    # are excluded and the observed overlap is recorded.
    tasks = {}
    for task in (proc / "task").iterdir():
        try:
            tasks[task.name] = [
                int(x) for x in (task / "schedstat").read_text().split()
            ]
        except (FileNotFoundError, ProcessLookupError):
            continue
    counters = {
        k: int((nic / k).read_text())
        for k in (
            "rx_bytes",
            "tx_bytes",
            "rx_dropped",
            "tx_dropped",
            "tx_errors",
            "rx_errors",
        )
    }
    data.update(
        rss_kib=status["VmRSS"], high_kib=status["VmHWM"], net=counters, tcp=netstats()
    )
    return data, tasks


def measure(load, paths, proc, nic, kind, i, rate, secs):
    start, a = sample(paths, proc, nic)
    print(rate, secs, file=load.stdin, flush=True)
    data = json.loads(load.stdout.readline())
    end, b = sample(paths, proc, nic)
    matched = a.keys() & b.keys()
    c.require(
        matched and rate == data["rate"] and data["scheduled"] == rate * secs,
        "incomplete sample",
    )
    sched = [sum(b[k][j] - a[k][j] for k in matched) for j in range(3)]
    c.require(min(sched) >= 0 and sched[0] > 0, "missing scheduler data")
    row = dict(
        count=1,
        trial=i,
        duration=secs,
        start=start,
        end=end,
        tasks=len(matched),
        excluded=len(a.keys() ^ b.keys()),
        busiest_ns=max(b[k][0] - a[k][0] for k in matched),
        runtime_ns=sched[0],
        wait_ns=sched[1],
        slices=sched[2],
        **data,
    )
    c.save(kind, **row)
    c.require(
        c.analyze.load_window(row)["pass"] == c.qualifies(row), "verdict mismatch"
    )
    return c.qualifies(row)


def main(prime=False):
    c.target = "kaien"
    c.require(
        Path("/var/lib/nma-3062/current").read_text().strip() == "kaien"
        and g.socket.gethostname() == "lima-kaien-bench-kaien",
        "wrong server",
    )
    g.isolated()
    ctx = ssl.create_default_context(cafile="data/certs/default.crt")
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    client = g.setup("kaien")
    for i in [0, 1]:
        release = g.switch("kaien", client, ctx, 0 if i else None, i)
        c.analyze.release(release, 0 if i else None, i, "kaien")
        c.save("deploy", trial=i, **release)
    g.grow("kaien", client, ctx, 1, 1)
    paths = g.groups("kaien", 1)
    pid = g.run("systemctl", "show", "kaien-bench.service", "-p", "MainPID", "--value")
    proc = Path("/proc") / str(int(pid))
    c.require((proc / "exe").resolve().name == "kaien", "wrong process")
    (dev,) = [
        x.split()[1]
        for x in g.run("ip", "-o", "-4", "addr", "show").splitlines()
        if "10.213.88.31/" in x
    ]
    nic = Path("/sys/class/net") / dev / "statistics"
    with sp.Popen(
        ["runuser", "-u", "debian", "--", "ssh", "-T", "probe"],
        stdin=sp.PIPE,
        stdout=sp.PIPE,
        text=True,
    ) as load:
        c.require(load.stdout.readline().strip() == "ready", "probe missing")
        measure(load, paths, proc, nic, "warm", 0, 4000, 6)
        if prime:
            print("prime", file=load.stdin, flush=True)
            result = json.loads(load.stdout.readline())
            c.save("prime", **result)
            c.require(
                result["primed"]
                and result["valid"] == result["scheduled"] == 128
                and not result["errors"],
                "TLS pool was not established",
            )
        screens = [
            measure(load, paths, proc, nic, "confirm", i, RATE, 6) for i in range(10)
        ]
        passed = measure(load, paths, proc, nic, "soak", 0, RATE, 300)
        load.stdin.close()
        c.require(load.wait(timeout=10) == 0, "client failed")
    c.require(
        g.sample(ctx).get("revision") == 1
        and paths == g.groups("kaien", 1)
        and proc.exists(),
        "changed workload",
    )
    worker_values = [
        x.split(b"=", 1)[1]
        for x in (proc / "environ").read_bytes().split(b"\0")
        if x.startswith(b"KAIEN_PROXY_WORKERS=")
    ]
    c.require(worker_values in ([], [b"4"], [b"5"], [b"6"]), "unexpected worker count")
    c.save(
        "verified",
        rate=RATE,
        confirmed=sum(screens),
        soak=passed,
        workers=int(worker_values[0]) if worker_values else None,
    )


if __name__ == "__main__":
    c.require(sys.argv[1:] in ([], ["--prime"]), "unknown mode")
    main(sys.argv[1:] == ["--prime"])
