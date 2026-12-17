"""One application on a disposable server, separate generator on the private LAN."""

import contextlib
import ssl
import subprocess as sp
import sys
import time
from pathlib import Path

import four_changes
from four_changes import c, g

TARGETS = ("compose", "kaien", "dokploy", "coolify")


@contextlib.contextmanager
def generator():
    with sp.Popen(
        ["runuser", "-u", "debian", "--", "ssh", "-T", "probe"],
        stdin=sp.PIPE,
        stdout=sp.PIPE,
        text=True,
    ) as load:
        c.require(load.stdout.readline().strip() == "ready", "generator missing")
        yield load
        load.stdin.close()
        c.require(load.wait(timeout=15) == 0, "client failed")


def verify(ctx, target, paths, name):
    c.require(g.groups(target, 1) == paths, "changed component identity")
    for attempt in range(25):
        if g.sample(ctx).get("revision") == 1:
            c.save("route", phase=name, retries=attempt, revision=1)
            return
        time.sleep(5)
    raise RuntimeError("route lost after " + name)


def common(target, ctx):
    paths = g.groups(target, 1)
    with generator() as load:
        c.measure(load, paths, 1, 4000, 6, "startup", 0)
        for label, rate in [("challenge", 48000), ("equal", 4000)]:
            if label == "equal":
                c.measure(load, paths, 1, 4000, 6, "settle", 0)
            outcomes = [c.measure(load, paths, 1, rate, 6, label, i) for i in range(10)]
            c.progress(target, label, sum(outcomes))
            verify(ctx, target, paths, label)


def sustained(target, ctx):
    """No search or early rejection in the separate fixed-rate experiment."""
    paths = g.groups(target, 1)
    with generator() as load:
        c.measure(load, paths, 1, 4000, 6, "startup", 0)
        passed = [
            c.measure(load, paths, 1, 48000, 6, "challenge", i) for i in range(10)
        ]
        c.progress(target, "challenge", sum(passed))
        c.measure(load, paths, 1, 48000, 300, "sustained", 0)
    verify(ctx, target, paths, "sustained")


def main(target, fixed=False, regression=False):
    c.require(
        target in TARGETS
        and g.socket.gethostname() == "lima-kaien-bench-" + target
        and Path("/var/lib/nma-3062/current").read_text().strip() == target,
        "wrong installation",
    )
    g.isolated()
    c.target = target
    # Match status polling across platforms without flooding the management API.
    g.STATUS_INTERVAL = 1.0
    ctx = ssl.create_default_context(cafile="data/certs/default.crt")
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    client = g.setup(target)
    for i, prior in enumerate([None, 0]):
        release = g.switch(target, client, ctx, prior, i)
        c.analyze.release(release, prior, i, target)
        c.save("deploy", trial=i, **release)
    g.grow(target, client, ctx, 1, 1)
    if fixed:
        sustained(target, ctx)
    else:
        common(target, ctx)
        with generator() as load:
            if not regression:
                c.capacity(ctx, load, 1)
            four_changes.run(target, client, ctx, load)
    c.save("complete", clean=True)


if __name__ == "__main__":
    c.require(sys.argv[2:] in ([], ["--fixed"], ["--regression"]), "unknown trial")
    main(sys.argv[1], sys.argv[2:] == ["--fixed"], sys.argv[2:] == ["--regression"])
