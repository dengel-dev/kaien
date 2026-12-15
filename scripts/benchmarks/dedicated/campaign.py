"""Run on the dedicated system under test. The load client lives on a second server."""

import json
import os
import random
import socket
import ssl
import subprocess as sp
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "matched"))
import analyze
import guest as g
from platform_api import require


def save(kind, **row):
    print(
        json.dumps(dict(platform=target, kind=kind, **row), separators=(",", ":")),
        flush=True,
    )


def progress(*args):
    print(time.strftime("%FT%TZ", time.gmtime()), *args, file=sys.stderr, flush=True)


def snapshot(paths):
    data = g.snapshot(paths)
    ticks = list(map(int, Path("/proc/stat").read_text().splitlines()[0].split()[1:9]))
    data.update(
        host_busy_s=(sum(ticks) - ticks[3] - ticks[4]) / os.sysconf("SC_CLK_TCK")
    )
    return data


def qualifies(row):
    return (
        row["valid"] >= 0.999 * row["scheduled"]
        and row.get("p95_us", float("inf")) <= 20000
        and row["valid"] + row["errors"] == row["scheduled"]
    )


def measure(load, paths, count, rate, secs, kind, i):
    before = snapshot(paths)
    print(rate, secs, file=load.stdin, flush=True)
    data = json.loads(load.stdout.readline())
    end = snapshot(paths)
    require(
        data["scheduled"] == rate * secs and data["rate"] == rate, "wrong client window"
    )
    row = dict(count=count, trial=i, duration=secs, start=before, end=end, **data)
    save(kind, **row)
    require(analyze.load_window(row)["pass"] == qualifies(row), "mismatched verdict")
    return qualifies(row)


def capacity(ctx, load, count):
    paths = g.groups(target, count)

    def check():
        require(paths == g.groups(target, count), "changed components")
        for i in range(25):
            if g.sample(ctx).get("revision") == 1:
                save("verified" if not i else "recovered", count=count)
                return
            if i == 0:
                save("failed_end", count=count)
            time.sleep(5)
        raise RuntimeError("route lost")

    start = snapshot(paths)
    time.sleep(5)
    save("idle", count=count, start=start, end=snapshot(paths))
    measure(load, paths, count, 4000, 6, "warm", 0)

    def block(rate, duration=1, phase="search"):
        outcomes = [
            measure(load, paths, count, rate, duration, phase, i) for i in range(10)
        ]
        progress(count, phase, rate, sum(outcomes))
        check()
        return all(outcomes)

    fixed = {250: [], 1000: [], 4000: []}
    for i in range(10):
        rates = list(fixed)
        random.Random(i).shuffle(rates)
        for rate in rates:
            fixed[rate].append(measure(load, paths, count, rate, 1, "fixed", i))
    check()
    passed = [r for r, v in fixed.items() if all(v)]
    failed = [r for r, v in fixed.items() if not all(v)]
    if not passed:
        if block(100):
            passed.append(100)
        else:
            failed.append(100)
    for r in (8000, 16000, 32000, 64000, 128000, 160000):
        if sum(f >= 8000 and f > max(passed, default=0) for f in failed) >= 2:
            break
        (passed if block(r) else failed).append(r)
    for _ in range(2):
        lo = max(passed, default=0)
        hi = min((f for f in failed if f > lo), default=None)
        if not hi or hi - lo <= 250:
            break
        mid = ((lo + hi) // 500) * 250
        if mid <= lo or mid >= hi:
            break
        (passed if block(mid) else failed).append(mid)
    # Ten six-second trials at each density. Back off when a short
    # burst does not hold up, retaining the failed blocks and the final probe.
    confirmed = None
    for rate in sorted(passed, reverse=True):
        if block(rate, 6, "confirm"):
            if count != 1 or measure(load, paths, count, rate, 300, "soak", 0):
                check()
                confirmed = rate
                break
            check()
    save(
        "bracket",
        count=count,
        short_pass=sorted(passed),
        short_fail=sorted(failed),
        confirmed=confirmed,
    )
    progress(count, "qualified", confirmed)


def warm(client, ctx):
    prior = None
    for i in range(11):
        revision = 0 if i == 0 else (i - 1) % 3 + 1
        data = g.switch(target, client, ctx, prior, revision)
        analyze.release(data, prior, revision, target)
        save("deploy", trial=i, **data)
        progress("deploy", i, round(data["ready"], 3))
        prior = revision
    bad = g.switch(target, client, ctx, 1, 2)
    require(g.sample(ctx)["revision"] == 2, "wrong failure")
    t = time.monotonic()
    restore = g.switch(target, client, ctx, 2, 1)
    require(g.sample(ctx)["revision"] == 1, "restore failed")
    save("drill", bad=bad, restore=restore, recovery_s=time.monotonic() - t)


if __name__ == "__main__":
    target = sys.argv[1]
    require(
        target in ("coolify", "compose", "dokku", "kaien", "dokploy")
        and Path("/var/lib/nma-3062/current").read_text().strip() == target
        and socket.gethostname() == "lima-kaien-bench-" + target,
        "wrong host",
    )
    g.isolated()
    ctx = ssl.create_default_context(cafile="data/certs/default.crt")
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    client = g.setup(target)
    warm(client, ctx)
    with sp.Popen(
        ["runuser", "-u", "debian", "--", "ssh", "-T", "probe"],
        stdin=sp.PIPE,
        stdout=sp.PIPE,
        text=True,
    ) as load:
        require(load.stdout.readline().strip() == "ready", "generator not ready")
        n = 1
        for count in (1, 10, 50):
            g.grow(target, client, ctx, n, count)
            capacity(ctx, load, count)
            n = count
        load.stdin.close()
    from workflow import clean, exercise

    clean(target, client, ctx, save)
    exercise(target, client, ctx, save)
    save("complete", clean=True)
