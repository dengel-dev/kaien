"""Independent one-app recheck of throughput or fixed-rate CPU."""

import ssl
import subprocess as sp
import sys
import time
from pathlib import Path

import campaign as c

if __name__ == "__main__":
    t = sys.argv[1]
    rate = int(sys.argv[2])
    c.target = t
    g = c.g
    c.require(
        t in ("compose", "kaien", "dokploy", "coolify", "dokku")
        and Path("/var/lib/nma-3062/current").read_text().strip() == t
        and g.socket.gethostname() == "lima-kaien-bench-" + t,
        "wrong server",
    )
    ctx = ssl.create_default_context(cafile="data/certs/default.crt")
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    client = g.setup(t)
    for i in [0, 1]:
        release = g.switch(t, client, ctx, 0 if i else None, i)
        c.analyze.release(release, 0 if i else None, i, t)
        c.save("deploy", trial=i, **release)
    g.grow(t, client, ctx, 1, 1)
    paths = g.groups(t, 1)
    with sp.Popen(
        ["runuser", "-u", "debian", "--", "ssh", "-T", "probe"],
        stdin=sp.PIPE,
        stdout=sp.PIPE,
        text=True,
    ) as load:
        c.require(load.stdout.readline().strip() == "ready", "probe missing")
        c.require(sys.argv[3:] in ([], ["--cpu"], ["--drain"]), "unknown mode")
        cpu = sys.argv[3:] == ["--cpu"]
        c.require(not cpu or rate == 4000, "wrong CPU target")
        low = sys.argv[3:] == ["--drain"]
        if low:
            c.require(rate in (250, 500), "wrong diagnostic rate")
            time.sleep(75)
        c.measure(load, paths, 1, rate if low else 4000, 6, "warm", 0)
        screens = [c.measure(load, paths, 1, rate, 6, "confirm", i) for i in range(10)]
        passed = None if cpu else c.measure(load, paths, 1, rate, 300, "soak", 0)
        for i in range(25):
            if g.sample(ctx).get("revision") == 1:
                break
            c.save("failed_end", attempt=i)
            time.sleep(5)
        else:
            raise RuntimeError("route lost")
        c.require(paths == g.groups(t, 1), "changed components")
        c.save("verified", rate=rate, confirmed=sum(screens), soak=passed)
        load.stdin.close()
