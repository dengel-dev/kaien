"""Run on the application machine with the existing isolated platform adapters."""

import http.client
import json
import secrets
import ssl
import subprocess as sp
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "dedicated"))
import campaign as c
from workflow import request

g = c.g
now = time.monotonic
require = c.require


def version(ctx):
    try:
        code, body = request(ctx, "/version")
        if code == 200:
            return json.loads(body)["revision"]
    except (OSError, ValueError, KeyError, http.client.HTTPException):
        pass
    return None


def deploy(target, client, ctx, revision, expected, hold=None):
    image = g.compare.publish(revision)
    marker = "bench-" + secrets.token_hex(6)
    start = now()
    g.submit(target, revision, client, marker)
    first = terminal = None
    bad = 0
    hits = 0
    while now() - start < 180:
        v = version(ctx)
        if v == expected:
            hits += 1
            if first is None:
                first = now() - start
        else:
            hits = 0
            if v is None:
                bad += 1
        if not terminal:
            state = client.status(marker)[1] if client else "done"
            require(
                state not in ("failed", "Failed", "cancelled", "error"),
                "platform deployment failure",
            )
            if state in ("done", "Success"):
                terminal = now() - start
        if hits >= 5 and hold:
            # Keep the old upgrade across the old fixed five-second drain.
            time.sleep(6)
            hold()
            hold = None
        if hits >= 5 and terminal:
            break
        time.sleep(0.1)
    else:
        raise RuntimeError("no verified deployment")
    require(version(ctx) == expected, "served wrong revision")
    if target == "dokku":
        cid = g.docker("ps", "-q", "--filter", "name=^/benchmark.web.1$")
        actual = g.docker("inspect", "--format", "{{.Image}}", cid)

        def layers(ref):
            return json.loads(
                g.docker("image", "inspect", "--format", "{{json .RootFS.Layers}}", ref)
            )

        base = layers(image)
        require(base and layers(actual)[: len(base)] == base, "runtime layer mismatch")
    else:
        ids = g.docker("ps", "-q", "--filter", "ancestor=" + image).splitlines()
        require(
            len(ids) == 1
            and g.docker("inspect", "--format", "{{.Image}}", ids[0]) == image,
            "runtime digest mismatch",
        )
    c.save(
        "revision",
        revision=expected,
        image=image,
        first_s=first,
        terminal_observed_s=terminal,
        bad_samples=bad,
    )


def ask(p, op):
    print(op, file=p.stdin, flush=True)
    line = p.stdout.readline()
    require(line, "missing client")
    return line.strip()


def main(target, hold):
    c.target = target
    require(
        target in ("kaien", "compose", "dokku", "dokploy", "coolify")
        and Path("/var/lib/nma-3062/current").read_text().strip() == target
        and g.socket.gethostname() == "lima-kaien-bench-" + target,
        "wrong host",
    )
    g.isolated()
    ctx = ssl.create_default_context(cafile="data/certs/default.crt")
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    client = g.setup(target)
    g.switch(target, client, ctx, None, 0)
    for i in [4, 5]:
        g.docker("push", f"{g.REGISTRY}:v{i}")
    deploy(target, client, ctx, 4, "r1")
    paths = g.groups(target, 1)
    with sp.Popen(
        ["runuser", "-u", "debian", "--", "ssh", "-T", "probe"],
        stdin=sp.PIPE,
        stdout=sp.PIPE,
        text=True,
    ) as p:
        require(p.stdout.readline().strip() == "ready", "probe missing")
        kinds = ["ssr", "api", "db", "ws"]
        for trial in range(11):
            for kind in kinds[trial % 4 :] + kinds[: trial % 4]:
                start = c.snapshot(paths)
                row = json.loads(ask(p, f"{kind} {trial} {1 if not trial else 3}"))
                end = c.snapshot(paths)
                require(
                    row.pop("kind") == kind
                    and row["trial"] == trial
                    and row["valid"] + row["errors"] == row["scheduled"],
                    "invalid response",
                )
                c.save("load", workload=kind, start=start, end=end, **row)
            require(
                version(ctx) == "r1" and paths == g.groups(target, 1),
                "application changed",
            )
        if hold:
            require(
                target == "kaien" and ask(p, "hold") == "holding", "upgrade unavailable"
            )

            def check():
                result = json.loads(ask(p, "check"))
                c.save("cutover", **result)

            deploy(target, client, ctx, 5, "r2", check)
            until = now() + 30
            while now() < until:
                if not g.docker(
                    "ps", "-aq", "--filter", "ancestor=" + f"{g.REGISTRY}:v4"
                ):
                    break
                time.sleep(0.25)
            else:
                raise RuntimeError("retired API still present")
            c.save("retired", revision="r1", verified=True)
            deploy(target, client, ctx, 4, "r1")
        p.stdin.close()
        require(p.wait(timeout=10) == 0, "client failure")
    c.save("complete", revision=version(ctx))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2:] == ["--hold"])
