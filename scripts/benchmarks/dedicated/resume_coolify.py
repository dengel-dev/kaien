"""Resume only the untimed 10-to-50 app growth after a rate-limited API call."""

import ssl
import subprocess as sp
import time
from pathlib import Path

import campaign as c
from workflow import clean, exercise

g = c.g
c.target = t = "coolify"
c.require(
    Path("/var/lib/nma-3062/current").read_text().strip() == t
    and g.socket.gethostname() == "lima-kaien-bench-coolify",
    "wrong server",
)
ctx = ssl.create_default_context(cafile="data/certs/default.crt")
ctx.minimum_version = ssl.TLSVersion.TLSv1_3
client = g.Coolify()
deadline = time.monotonic() + 900
while client.api("deployments"):
    c.require(time.monotonic() < deadline, "queue did not drain")
    time.sleep(10)
time.sleep(10)
apps = {row["name"]: row["uuid"] for row in client.api("applications")}
(client.project,) = [r["uuid"] for r in client.api("projects")]
(client.server,) = [r["uuid"] for r in client.api("servers")]
client.key = apps["benchmark"]
c.require(set(apps) <= {g.name(i) for i in range(50)}, "wrong apps")


def route(i):
    r = g.sample(ctx, g.domain(i))
    return r["code"] == 200 and r["revision"] == 1


c.require(all(route(i) for i in range(10)), "prior result lost")
created = launched = 0
for i in range(10, 50):
    if route(i):
        continue
    existing = apps.get(g.name(i))
    key = existing or client.create(i)
    created += int(not existing)
    client.launch(key)
    launched += 1
    time.sleep(3)
c.save("setup_retry", http=429, created=created, launched=launched)
g.grow(t, client, ctx, 50, 50)
with sp.Popen(
    ["runuser", "-u", "debian", "--", "ssh", "-T", "probe"],
    stdin=sp.PIPE,
    stdout=sp.PIPE,
    text=True,
) as load:
    c.require(load.stdout.readline().strip() == "ready", "generator missing")
    c.capacity(ctx, load, 50)
    load.stdin.close()
clean(t, client, ctx, c.save)
exercise(t, client, ctx, c.save)
c.save("complete", clean=True)
