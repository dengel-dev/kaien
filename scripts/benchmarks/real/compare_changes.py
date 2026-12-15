"""Original NMA-3062 deployment probes on one app, under a fixed runner."""

import ssl
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "dedicated"))
import campaign as c
import workflow as w

target = sys.argv[1]
c.target = target
g = c.g
c.require(
    target in ("kaien", "dokploy")
    and Path("/var/lib/nma-3062/current").read_text().strip() == target
    and g.socket.gethostname() == "lima-kaien-bench-" + target,
    "wrong host",
)
g.isolated()
ctx = ssl.create_default_context(cafile="data/certs/default.crt")
ctx.minimum_version = ssl.TLSVersion.TLSv1_3
client = g.setup(target)
c.warm(client, ctx)
w.clean(target, client, ctx, c.save)
w.exercise(target, client, ctx, c.save)
c.save("complete", clean=True)
