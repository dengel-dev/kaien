"""Matched, external Git builder and release driver. No provider credentials."""

import http.client
import json
import os
import secrets
import subprocess as sp
import tempfile
import time
from pathlib import Path

import analyze
import guest as g
from platform_api import require

clock = time.monotonic
example = Path(__file__).resolve().parents[3] / "examples/preview"


def command(*args, cwd=None):
    return sp.check_output(
        args,
        cwd=cwd,
        timeout=240,
        text=True,
        env=dict(
            os.environ,
            DOCKER_BUILDKIT="0",
            GIT_AUTHOR_DATE="2026-12-14T00:00:00Z",
            GIT_COMMITTER_DATE="2026-12-14T00:00:00Z",
        ),
    ).strip()


def build(directory, version, trial, worker=False, broken=False):
    # All platforms get this exact same source, including deterministic Git metadata.
    repo = directory / "repo"
    repo.mkdir()
    if worker:
        ref = Path("python.ref").read_text().strip()
        app = (example / "app.py").read_text().replace("8080 if ROLE", "80 if ROLE")
        # Serve the release marker on the configured root health path too.
        app = app.replace('self.path == "/version"', 'self.path in ("/", "/version")')
        if broken:
            app = app.replace("DONE.append(job)", "pass")
        (repo / "app.py").write_text(app)
        dockerfile = (
            (example / "Dockerfile").read_text().replace("python:3.13-alpine", ref)
        )
        dockerfile += (
            f"ENV KAIEN_ROLE=api KAIEN_WORKER=http://10.213.88.31:{19000 + version}\n"
        )
        dockerfile += "EXPOSE 80\n"
    else:
        dockerfile = Path("data/context/Dockerfile").read_text()
        (repo / "index.html").write_bytes(Path(f"data/body-{version}").read_bytes())
        dockerfile += "COPY kaien-revision /usr/share/nginx/html/revision\n"
    (repo / "Dockerfile").write_text(dockerfile)
    (repo / "change").write_text(str(trial))
    command("git", "init", "-q", "--template=", "-b", "main", cwd=repo)
    command("git", "add", ".", cwd=repo)
    command(
        "git",
        "-c",
        "user.name=Bench",
        "-c",
        "user.email=bench@example.test",
        "commit",
        "-qm",
        str(trial),
        cwd=repo,
    )
    sha = command("git", "rev-parse", "HEAD", cwd=repo)
    work = directory / "checkout"
    start = clock()
    command("git", "clone", "--no-local", "-q", "--no-checkout", repo, work)
    command("git", "checkout", "-q", "--detach", sha, cwd=work)
    require(
        command("git", "rev-parse", "HEAD", cwd=work) == sha
        and not command("git", "status", "--porcelain", cwd=work),
        "dirty checkout",
    )
    cloned = clock()
    (work / "kaien-revision").write_text(sha + "\n")
    for filename in ("app.py", "index.html", "kaien-revision"):
        source = work / filename
        if source.exists():
            source.chmod(0o644)
    (work / ".dockerignore").write_text(".git\n")
    tag = f"{g.REGISTRY}:v{version}"
    command(
        "docker",
        "build",
        "--no-cache",
        "--pull=false",
        "--network=none",
        "-t",
        tag,
        ".",
        cwd=work,
    )
    built = clock()
    image = g.compare.inspect_image(tag)
    g.docker("push", tag)
    return {
        "commit": sha,
        "image": image,
        "clone_s": cloned - start,
        "build_s": built - cloned,
        "push_s": clock() - built,
    }


def request(ctx, path, port=443):
    conn = (
        http.client.HTTPSConnection("app.test", timeout=3, context=ctx)
        if port == 443
        else http.client.HTTPConnection("127.0.0.1", port, timeout=3)
    )
    try:
        if port == 443:
            conn.sock = ctx.wrap_socket(
                g.socket.create_connection(("127.0.0.1", 443), 3),
                server_hostname="app.test",
            )
        conn.request("GET", path, headers={"Connection": "close"})
        r = conn.getresponse()
        return r.status, r.read(4096)
    finally:
        conn.close()


def clean(target, client, ctx, save):
    previous = 1
    for i in range(10):
        revision = 2 + i % 2
        with tempfile.TemporaryDirectory() as tmp:
            start = clock()
            details = build(Path(tmp), revision, i)
            t = clock()
            result = g.switch(target, client, ctx, previous, revision)
            analyze.release(result, previous, revision, target)
            require(result["image"] == details["image"], "wrong clean artifact")
            code, body = request(ctx, "/revision")
            require(
                code == 200 and body.decode().strip() == details["commit"],
                "wrong Git commit",
            )
            save(
                "git",
                trial=i,
                **details,
                deploy=result,
                total_s=clock() - start,
                delivery_s=clock() - t,
            )
            previous = revision


def verify(ctx, sha, port=443, broken=False):
    code, body = request(ctx, "/version", port)
    require(code == 200 and json.loads(body)["revision"] == sha, "wrong API")
    job = secrets.token_hex(16)
    code, body = request(ctx, "/jobs/" + job, port)
    reply = json.loads(body)
    require(reply["revision"] == sha, "job from wrong version")
    if broken:
        require(code == 503 and not reply.get("processed"), "bad job should fail")
    else:
        require(
            code == 200 and reply["job"] == job and reply["processed"] is True,
            "bad worker",
        )
    return job


def deploy(target, client, ctx, v, details):
    start = clock()
    if target == "dokku":
        g.docker("pull", f"{g.REGISTRY}:v{v}")
    require(g.compare.publish(v) == details["image"], "moved image tag")
    marker = "bench-" + secrets.token_hex(6)
    g.submit(target, v, client, marker)
    stable = 0
    while True:
        require(clock() - start < 240, "deploy timeout")
        state = client.status(marker)[1] if client else "done"
        require(
            state not in ("Failed", "failed", "error", "cancelled"), "platform failure"
        )
        if state in ("done", "Success"):
            try:
                status, body = request(ctx, "/version")
                if status == 200 and json.loads(body)["revision"] == details["commit"]:
                    stable += 1
                    if stable == 5:
                        break
                else:
                    stable = 0
            except (OSError, ValueError, KeyError, http.client.HTTPException):
                stable = 0
        time.sleep(0.25)
    if target == "dokku":
        cid = g.docker("ps", "-q", "--filter", "name=^/benchmark.web.1$")
        digest = g.docker("inspect", "--format", "{{.Image}}", cid)
        layers = lambda img: json.loads(
            g.docker("image", "inspect", "--format", "{{json .RootFS.Layers}}", img)
        )
        base = layers(details["image"])
        require(base and layers(digest)[: len(base)] == base, "wrong inherited image")
    else:
        ids = g.docker(
            "ps",
            "--no-trunc",
            "--format",
            "{{.ID}} {{.Names}}",
            "--filter",
            "ancestor=" + details["image"],
        )
        api = [
            line.split()[0]
            for line in ids.splitlines()
            if not line.split()[1].startswith("fixture-worker-")
        ]
        require(len(api) == 1, "wrong release replica count")
        digest = g.docker("inspect", "--format", "{{.Image}}", api[0])
        require(digest == details["image"], "wrong API runtime")
    job = verify(ctx, details["commit"])
    return {"elapsed_s": clock() - start, "job": job, "runtime": digest}


def start_role(name, image, role, bind):
    g.docker(
        "run",
        "-d",
        "--name",
        name,
        "--label",
        "fixture=nma3062",
        "-e",
        "KAIEN_ROLE=" + role,
        "-p",
        bind,
        image,
    )
    require(
        g.docker("inspect", "--format", "{{.Image}}", name) == image, "wrong role image"
    )


def remove(name):
    if g.docker(
        "ps",
        "-aq",
        "--filter",
        "label=fixture=nma3062",
        "--filter",
        "name=^/" + name + "$",
    ):
        g.docker("rm", "-f", name)
    require(
        not g.docker("ps", "-aq", "--filter", "name=^/" + name + "$"), "cleanup failed"
    )


def exercise(target, client, ctx, save):
    # Common external agent operates a private pair and then deploys the
    # reviewed API image via the platform. This does not test native IAM.
    for i in range(-1, 11):
        baseline = i == -1
        broken = i == 10
        v = 7 if baseline else 8
        worker = "fixture-worker-" + str(v)
        with tempfile.TemporaryDirectory() as tmp:
            start = clock()
            details = build(Path(tmp), v, i, worker=True, broken=broken)
            start_role(
                worker, details["image"], "worker", f"10.213.88.31:{19000 + v}:8081"
            )
            start_role("private-api", details["image"], "api", "127.0.0.1:19080:80")
            for n in range(100):
                try:
                    if request(ctx, "/version", 19080)[0] == 200:
                        break
                except (OSError, http.client.HTTPException):
                    pass
                time.sleep(0.1)
            job = verify(ctx, details["commit"], 19080, broken)
            stage_s = clock() - start
            remove("private-api")
            if baseline:
                base = details
                save(
                    "baseline", **base, verified=deploy(target, client, ctx, v, details)
                )
                continue
            verify(ctx, base["commit"])
            if broken:
                save("blocked", reason="worker", prior=base["image"], **details)
            else:
                release = deploy(target, client, ctx, v, details)
                restore = deploy(target, client, ctx, 7, base)
            remove(worker)
            if not broken:
                save(
                    "agent",
                    trial=i,
                    **details,
                    stage_s=stage_s,
                    preview_job=job,
                    promoted=release,
                    restored=restore,
                    prior=base["image"],
                    clean=True,
                )
    remove("fixture-worker-7")
