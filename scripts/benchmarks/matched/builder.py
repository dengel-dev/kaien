"""Disposable, single-trust-boundary Railpack cache experiment. No hosted API."""

import argparse
import hashlib
import json
import os
import socket
import subprocess as sp
import tempfile
import time
import urllib.request
from pathlib import Path

FRONTEND = "ghcr.io/railwayapp/railpack-frontend:v0.46.1@sha256:b496b103f716c43992c61bb525411f505942136811c336b30329421a038a59ef"
ADDR = "unix:///run/kaien-buildkit/buildkitd.sock"
CLOCK = time.monotonic
APP = """const http = require("node:http")
const isNumber = require("is-number")
http.createServer((req,res) => {
  if (!isNumber('123') || require('is-number/package.json').version !== 'DEPVERSION') res.writeHead(500)
  res.end('REVISION')
}).listen(8080, '0.0.0.0')
"""


def command(*args, **kw):
    return sp.check_output(args, timeout=360, text=True, **kw).strip()


def build(mode, kind, n, dep, separate):
    source = Path("context")
    pkg = {
        "name": "fixture",
        "version": "1.0." + str(n if kind == "dependency" else 0),
        "private": True,
        "scripts": {"start": "node index.js"},
        "engines": {"node": "22"},
        "dependencies": {"is-number": dep},
    }
    # Different bytes prevent the other arm from satisfying COPY and npm layers.
    # Trailing JSON whitespace preserves the dependency graph and file length.
    suffix = {"app": chr(9), "revision": " "}[mode] if separate else ""
    (source / "package.json").write_text(json.dumps(pkg, sort_keys=True) + suffix)
    revision = f"{kind}-{n}-{dep}"
    (source / "index.js").write_text(
        APP.replace("REVISION", revision).replace("DEPVERSION", dep)
    )
    command("git", "add", ".", cwd=source)
    command(
        "git",
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "--allow-empty",
        "-qm",
        revision,
        cwd=source,
    )
    sha = command("git", "rev-parse", "HEAD", cwd=source)
    tree = command("git", "rev-parse", "HEAD^{tree}", cwd=source)
    # Use identical files in both arms. Never send Git metadata to the frontend.
    with tempfile.TemporaryDirectory(dir=".") as tmp:
        path = Path(tmp)
        for f in ("index.js", "package.json"):
            (path / f).write_bytes((source / f).read_bytes())
        begin = CLOCK()
        command(
            "railpack",
            "prepare",
            "--hide-pretty-plan",
            "--error-missing-start",
            "--plan-out",
            "plan/railpack-plan.json",
            str(path),
        )
        prepared = CLOCK()
        plan_hash = hashlib.sha256(
            Path("plan/railpack-plan.json").read_bytes()
        ).hexdigest()
        key = ("split-" if separate else "synthetic-only-") + (
            tree if mode == "revision" else "app"
        )
        tag = "kaien-cache-fixture:" + mode
        with open("build.log", "wb") as log:
            command(
                "buildctl",
                "--addr",
                ADDR,
                "build",
                "--progress=plain",
                "--local",
                "context=" + str(path),
                "--local",
                "dockerfile=plan",
                "--frontend=gateway.v0",
                "--opt",
                "source=" + FRONTEND,
                "--opt",
                "build-arg:cache-key=" + key,
                "--output",
                "type=docker,name=" + tag + ",dest=image.tar",
                stderr=log,
            )
        built = CLOCK()
    command("docker", "load", "-i", "image.tar")
    image = command("docker", "image", "inspect", "--format", "{{.Id}}", tag)
    Path("image.tar").unlink()
    loaded = CLOCK()
    container = command("docker", "run", "--rm", "-d", "-p", "127.0.0.1::8080", image)
    try:
        endpoint = command("docker", "port", container, "8080/tcp")
        assert endpoint.startswith("127.0.0.1:")
        client = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        while True:
            try:
                with client.open("http://" + endpoint + "/", timeout=1) as result:
                    assert result.status == 200 and result.read().decode() == revision
                break
            except OSError:
                if CLOCK() - loaded > 15:
                    raise
                time.sleep(0.025)
        ready = CLOCK()
    finally:
        command("docker", "rm", "-f", container)
    lines = Path("build.log").read_text().splitlines()
    return {
        "mode": mode,
        "kind": kind,
        "trial": n,
        "git": sha,
        "tree": tree,
        "plan_hash": plan_hash,
        "image": image,
        "body": revision,
        "cached": sum(" CACHED" in x for x in lines),
        "prepare_s": prepared - begin,
        "build_export_s": built - prepared,
        "import_s": loaded - built,
        "start_s": ready - loaded,
        "total_s": ready - begin,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--shared", action="store_true", help="pilot with identical layer inputs"
    )
    args = parser.parse_args()
    if not __debug__:
        raise RuntimeError("checks required")
    assert socket.gethostname() == "lima-kaien-bench-builder"
    assert os.geteuid() == 0 and not command("docker", "ps", "-aq")
    assert "0.46.1" in command("railpack", "--version")
    assert "0.35.2" in command("buildctl", "--version")
    command("git", "init", "-q", "--template=", "context")
    Path("plan").mkdir(exist_ok=True)
    with open("timings.jsonl", "x") as out:
        for i in range(11):
            for kind in ["seed"] if not i else ["edit", "dependency"]:
                dep = "7.0.0" if kind != "dependency" else "6.0.0"
                for mode in ["revision", "app"] if i % 2 == 0 else ["app", "revision"]:
                    r = build(mode, kind, i, dep, not args.shared)
                    print(json.dumps(r, sort_keys=True), file=out, flush=True)
                    print(
                        mode, kind, i, round(r["total_s"], 3), r["cached"], flush=True
                    )
