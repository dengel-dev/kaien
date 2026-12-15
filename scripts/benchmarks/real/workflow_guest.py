"""One disposable Linux installation. No provider credentials."""

import http.client
import http.cookiejar
import json
import os
import secrets
import shutil
import socket
import ssl
import subprocess
import sys
import time
import traceback
import urllib.request
import uuid
from pathlib import Path

import usability

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "matched"))
import guest as g
from platform_api import IMAGE, KAIEN, require

clock = time.monotonic
config_writes = 0
original_send = g.Local.send


def counted_send(self, url, post=None, headers=None):
    global config_writes
    if post is not None and not any(
        part in url for part in ("/deploy", "application.deploy", "sign-in")
    ):
        config_writes += 1
    return original_send(self, url, post, headers)


g.Local.send = counted_send
repo = Path("ux-work")
origin = Path("ux-origin.git")


class FixtureTLS(http.client.HTTPSConnection):
    def connect(self):
        self.sock = self._context.wrap_socket(
            socket.create_connection(("127.0.0.1", 443), 5), server_hostname="app.test"
        )


def cmd(*args, cwd=None, extra=None):
    return subprocess.check_output(
        args,
        cwd=cwd,
        timeout=300,
        text=True,
        stderr=subprocess.DEVNULL,
        env={
            **os.environ,
            "DOCKER_BUILDKIT": "0",
            "GIT_AUTHOR_DATE": "2026-12-15T00:00:00Z",
            "GIT_COMMITTER_DATE": "2026-12-15T00:00:00Z",
            **(extra or {}),
        },
    ).strip()


def revision(stage):
    (repo / "revision").write_text(stage + "\n")
    cmd("git", "add", ".", cwd=repo)
    cmd(
        "git",
        "-c",
        "user.name=Benchmark",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "-qm",
        stage,
        cwd=repo,
    )
    return cmd("git", "rev-parse", "HEAD", cwd=repo)


def build(stage, sha):
    checkout = Path("ux-build-" + stage)
    cmd(
        "git",
        "clone",
        "-q",
        "--no-local",
        origin if stage == "auto" else repo,
        checkout,
    )
    require(
        cmd("git", "rev-parse", "HEAD", cwd=checkout) == sha
        and (checkout / "revision").read_text().strip() == stage,
        "wrong input",
    )
    (checkout / "commit").write_text(sha + "\n")
    tag = "ux-fixture:" + stage
    cmd("docker", "build", "--pull=false", "-t", tag, ".", cwd=checkout)
    return g.compare.inspect_image(tag)


def dokploy_session(client=None):
    """Keep the original authenticated fixture session between task processes."""
    jar = http.cookiejar.MozillaCookieJar("data/ux-session")
    if client is not None:
        for handler in client.session.handlers:
            if isinstance(handler, urllib.request.HTTPCookieProcessor):
                for cookie in handler.cookiejar:
                    jar.set_cookie(cookie)
        require(len(jar) > 0, "no session cookies")
        jar.save(ignore_discard=True)
        return client
    jar.load(ignore_discard=True)

    class Existing(g.Dokploy):
        def __init__(self):
            g.Local.__init__(self)
            for handler in self.session.handlers:
                if isinstance(handler, urllib.request.HTTPCookieProcessor):
                    handler.cookiejar = jar

    return Existing()


def client_for(target):
    if target == "compose":
        return None
    if target == "kaien":
        return g.Kaien()
    if target == "dokploy":
        return dokploy_session()
    client = g.Coolify()
    client.key = Path("data/cool-id").read_text().strip()
    return client


def publish(target, client, stage, image, sha):
    cmd("docker", "tag", image, IMAGE)
    cmd("docker", "push", IMAGE)
    marker = "ux-" + uuid.uuid4().hex[:12]
    g.submit(target, 0 if stage == "first" else 1, client, marker)
    deadline = clock() + 180
    last = 0
    done = client is None
    while clock() < deadline:
        if not done and clock() >= last + 1:
            last = clock()
            status = client.status(marker)[1]
            require(
                status not in ("failed", "Failed", "error", "cancelled"),
                "deploy failed",
            )
            done = status in ("done", "Success")
        if done:
            try:
                if (
                    usability.request(conn, "GET", "/version") == (200, {"commit": sha})
                    and usability.verify(conn, stage)
                    and usability.running(image)
                ):
                    return
            except (OSError, ValueError, http.client.HTTPException):
                pass
        time.sleep(0.1)
    raise RuntimeError("no verified deployment")


def database(target, client):
    digest = next(
        x.split()[1]
        for x in Path("images.lock").read_text().splitlines()
        if x.startswith("postgres:16 ")
    )
    password = secrets.token_hex(24)
    url = "postgresql://fixture:" + password + "@10.213.88.31:15432/fixture"
    cmd(
        "docker",
        "run",
        "-d",
        "--name",
        "ux-postgres",
        "-p",
        "10.213.88.31:15432:5432",
        "-e",
        "POSTGRES_USER=fixture",
        "-e",
        "POSTGRES_PASSWORD",
        "postgres@" + digest,
        extra={"POSTGRES_PASSWORD": password},
    )
    for _ in range(90):
        try:
            cmd(
                "docker",
                "exec",
                "ux-postgres",
                "pg_isready",
                "-U",
                "fixture",
                "-h",
                "127.0.0.1",
            )
            break
        except subprocess.CalledProcessError:
            time.sleep(0.5)
    else:
        raise RuntimeError("postgres startup")
    if target == "compose":
        p = Path("data/compose.json")
        data = json.loads(p.read_text())
        data["services"]["benchmark"]["environment"] = {"DATABASE_URL": url}
        p.write_text(json.dumps(data))
    elif target == "kaien":
        key = Path("data/kaien-id").read_text().strip()
        req = urllib.request.Request(
            KAIEN + f"/apps/{key}/env",
            data=json.dumps({"key": "DATABASE_URL", "value": url}).encode(),
            headers={**client.headers, "Content-Type": "application/json"},
        )
        with client.session.open(req, timeout=10) as response:
            require(response.status == 200, "environment update failed")
        global config_writes
        config_writes += 1
    elif target == "coolify":
        client.api(
            "applications/" + client.key + "/envs",
            {
                "key": "DATABASE_URL",
                "value": url,
                "is_runtime": True,
                "is_buildtime": False,
            },
        )
    else:
        key = Path("data/dokploy-id").read_text().strip()
        client.call(
            "application.saveEnvironment",
            {
                "applicationId": key,
                "env": "DATABASE_URL=" + url,
                "buildArgs": "",
                "buildSecrets": "",
                "createEnvFile": False,
            },
        )


def result(stage, start, image, sha, **fields):
    row = {
        "platform": target,
        "stage": stage,
        "elapsed_s": clock() - start,
        "config_writes": config_writes,
        "image": image,
        "commit": sha,
        **fields,
    }
    print(json.dumps(row), flush=True)


def get(stage):
    sha = (Path("data") / (stage + ".commit")).read_text().strip()
    return g.compare.inspect_image("ux-fixture:" + stage), sha


def run(action):
    global config_writes
    start = clock()
    if action == "first":
        if target == "compose":
            config_writes += 2  # Compose service definition and Caddy route
        shutil.copytree(
            HERE / "usability", repo, ignore=shutil.ignore_patterns("__pycache__")
        )
        cmd("git", "init", "-b", "main", "--template=", repo)
        client = g.setup(target)
        if target == "dokploy":
            dokploy_session(client)
        if target == "coolify":
            Path("data/cool-id").write_text(client.key)
    elif action not in ("git", "check", "verify", "diagnose"):
        client = client_for(target)
    if action == "git":
        config_writes += 2  # bare origin and post-receive hook
        cmd("git", "init", "--bare", "--template=", "-b", "main", origin)

        def push():
            cmd(
                "git",
                "push",
                "-q",
                origin.resolve(),
                "refs/heads/main:refs/heads/main",
                cwd=repo,
            )

        push()
        require(
            usability.source_commit(origin, "first") == get("first")[1], "base mismatch"
        )
        hook = origin / "hooks/post-receive"
        hook.parent.mkdir(exist_ok=True)
        hook.write_text(
            "#!/bin/sh\nset -eu\nunset $(git rev-parse --local-env-vars)\ncd /var/lib/nma-3062/work\nexec python3 -B "
            + str(Path(__file__).resolve())
            + " "
            + target
            + " receive\n"
        )
        hook.chmod(0o700)
        sha = revision("auto")
        sent = clock()
        push()
        require(usability.source_commit(origin, "auto") == sha, "wrong head")
        image, actual = get("auto")
        require(
            actual == sha
            and usability.running(image)
            and usability.verify(conn, "auto"),
            "bad hook",
        )
        return result(action, start, image, sha, push_s=clock() - sent)
    if action in ("first", "broken", "candidate", "receive"):
        stage = action
        if action == "receive":
            ref = sys.stdin.readline().split()
            require(
                len(ref) == 3
                and ref[2] == "refs/heads/main"
                and ref[0] == get("first")[1]
                and ref[1] == usability.source_commit(origin, "auto"),
                "unexpected ref",
            )
            sha = ref[1]
            stage = "auto"
        else:
            sha = revision(stage)
        image = build(stage, sha)
        publish(target, client, stage, image, sha)
        (Path("data") / (stage + ".commit")).write_text(sha)
    elif action in ("postgres", "restore", "rollback"):
        image, sha = get("auto")
        if action == "postgres":
            config_writes += 1 + int(target == "compose")  # database and Compose env
            database(target, client)
        publish(target, client, "auto", image, sha)
        require(usability.verify(conn, "roundtrip"), "missing database")
    elif action in ("check", "verify", "diagnose"):
        stage = {"check": "candidate", "verify": "auto", "diagnose": "broken"}[action]
        image, sha = get(stage)
        require(
            usability.running(image)
            and usability.verify(conn, stage)
            and usability.request(conn, "GET", "/version") == (200, {"commit": sha}),
            "wrong release",
        )
        return result(
            action,
            start,
            image,
            sha,
            health=200,
            work=503 if stage == "broken" else 200,
        )
    else:
        raise ValueError("unknown step")
    result(action, start, image, sha)


if __name__ == "__main__":
    target, action = sys.argv[1:]
    require(
        target in usability.PLATFORMS
        and socket.gethostname() == "lima-kaien-bench-" + target
        and Path.cwd() == Path("/var/lib/nma-3062/work")
        and Path("../current").read_text().strip() == target,
        "wrong host",
    )
    g.isolated()
    conn = FixtureTLS(
        "app.test", context=ssl.create_default_context(cafile="data/certs/default.crt")
    )
    try:
        run(action)
    except (
        OSError,
        ValueError,
        RuntimeError,
        KeyError,
        subprocess.SubprocessError,
        http.client.HTTPException,
    ) as exc:
        print(
            json.dumps(
                {
                    "platform": target,
                    "stage": action,
                    "failure": type(exc).__name__,
                    "frames": [f.name for f in traceback.extract_tb(exc.__traceback__)],
                    "status": str(exc).split(" returned ")[1][:3]
                    if " returned " in str(exc)
                    else None,
                    "line": traceback.extract_tb(exc.__traceback__)[-1].lineno,
                }
            ),
            flush=True,
        )
        sys.exit(1)
