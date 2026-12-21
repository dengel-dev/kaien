#!/usr/bin/env python3
"""Exercise GitOps on a disposable Linux host with Docker and BuildKit."""

import argparse
import base64
import datetime as dt
import hashlib
import hmac
import json
import os
import pathlib
import secrets
import signal
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("binary", type=pathlib.Path)
parser.add_argument(
    "--disposable-host",
    action="store_true",
    help="Confirm this is a disposable Linux host with no other Kaien controller",
)
parser.add_argument(
    "--buildkit-host",
    default=os.environ.get(
        "KAIEN_BUILDKIT_HOST", "unix:///run/kaien-buildkit/buildkitd.sock"
    ),
)
args = parser.parse_args()
if not args.disposable_host or os.geteuid() != 0 or sys.platform != "linux":
    parser.error("Run as root on a disposable Linux test host with --disposable-host")
binary = args.binary.resolve(strict=True)
root = pathlib.Path(tempfile.mkdtemp(prefix="kaien-gitops-test-"))
os.chdir(root)
token = secrets.token_hex(32)
key = secrets.token_hex(32)
(root / "push-secret").write_text(key)
(root / "push-secret").chmod(0o600)
crypto = base64.b64encode(secrets.token_bytes(32)).decode()
base = f'''domain = "kaien.localhost"
admin_password_hash = "unused-test-password-hash"
encryption_key = "{crypto}"
acme_email = "gitops-test@example.org"
acme_staging = true
cli_token = "{token}"
data_dir = "{root}/data"
docker_socket = "/var/run/docker.sock"
http_port = 8081
https_port = 8443
admin_port = 3900
'''
server = None


def run(*args, cwd=None):
    p = subprocess.run(args, cwd=cwd, text=True, capture_output=True, check=False)
    if p.returncode:
        raise RuntimeError(
            f"{args[0]} returned {p.returncode}: {p.stderr[-1200:]} {p.stdout[-1200:]}"
        )
    return p.stdout.strip()


def api(path, body=None, headers=None, raw=None):
    data = (
        raw
        if raw is not None
        else (json.dumps(body).encode() if body is not None else None)
    )
    hdr = {"X-Kaien-CLI-Token": token, "Content-Type": "application/json"}
    hdr.update(headers or {})
    request = urllib.request.Request(
        "http://127.0.0.1:3900" + path, data=data, headers=hdr
    )
    with urllib.request.urlopen(request, timeout=15) as result:
        content = result.read()
        return result.status, json.loads(content) if content else None


def until(fn, timeout=90):
    deadline = time.monotonic() + timeout
    error = None
    while time.monotonic() < deadline:
        try:
            value = fn()
            if value:
                return value
        except (urllib.error.URLError, ConnectionError) as e:
            error = e
        time.sleep(2)
    raise RuntimeError(f"wait timed out: {error}")


def start(config):
    global server
    (root / "kaien.toml").write_text(config)
    (root / "kaien.toml").chmod(0o600)
    with open(root / "controller.log", "ab") as log:
        server = subprocess.Popen(
            [str(binary), "start"],
            stdout=log,
            stderr=log,
            env={
                **os.environ,
                "RUST_LOG": "info",
                "KAIEN_BUILDKIT_HOST": args.buildkit_host,
            },
        )
    until(lambda: api("/api/apps")[0] == 200, timeout=60)


def stop():
    global server
    if server:
        server.send_signal(signal.SIGINT)
        try:
            server.wait(timeout=15)
        except subprocess.TimeoutExpired:
            server.terminate()
            server.wait(timeout=10)
        server = None


def repo(name, files):
    path = root / name
    path.mkdir()
    run("git", "init", "-b", "main", cwd=path)
    run("git", "config", "user.name", "GitOps fixture", cwd=path)
    run("git", "config", "user.email", "fixture@example.org", cwd=path)
    for key, value in files.items():
        (path / key).write_text(value)
    run("git", "add", ".", cwd=path)
    run("git", "commit", "-m", "Initial fixture", cwd=path)
    return path


def deploy(appid):
    _, queued = api(f"/api/apps/{appid}/deploy", {})
    did = queued["deployment_id"]

    def result():
        _, value = api(f"/api/apps/{appid}/deployments/{did}")
        state = value.get("status")
        if state == "Failed":
            raise RuntimeError(f"deploy failed: {value}")
        return value if state == "Success" else None

    until(result, timeout=120)
    return did


def report(appid):
    return api(f"/api/apps/{appid}/drift")[1]


def live_body(host):
    # The disposable .localhost host uses Kaien's default TLS certificate.
    return run(
        "curl",
        "--noproxy",
        "*",
        "-fkSs",
        "--resolve",
        f"{host}:8443:127.0.0.1",
        f"https://{host}:8443/",
    )


def assert_status(appid, expected):
    value = report(appid)
    assert value["status"] == expected, value
    return value


try:
    compose = repo(
        "compose-repo",
        {
            "compose.yaml": """services:
  web:
    image: nginx:1.28-alpine
  worker:
    image: nginx:1.28-alpine
    entrypoint: ["/bin/sh", "-c", "sleep infinity"]
  init:
    image: nginx:1.28-alpine
    entrypoint: ["/bin/sh", "-c", "exit 0"]
"""
        },
    )
    start(base)
    _, app = api(
        "/api/apps",
        {
            "name": "compose-demo",
            "domain": "compose.localhost",
            "source": {
                "type": "Compose",
                "git_url": str(compose),
                "branch": "main",
                "compose_file": "compose.yaml",
                "service_name": "web",
            },
            "port": 80,
        },
    )
    appid = app["id"]
    did = deploy(appid)
    observed = assert_status(appid, "in_sync")
    inventory = observed["expected_compose"]["containers"]
    assert len(inventory) == 3, inventory
    assert "Welcome to nginx!" in live_body("compose.localhost")
    assert any(
        c["service"] == "init" and c["state"] == "exited" and c["exit_code"] == 0
        for c in inventory
    ), inventory
    verified = api(f"/api/apps/{appid}/receipts/{did}/verify")[1]
    assert verified["verified"], verified
    worker = next(c["container_id"] for c in inventory if c["service"] == "worker")
    print(
        "PASS Compose: real Docker, signed web/worker/init inventory, verified receipt and in-sync route",
        flush=True,
    )
    run("docker", "stop", worker)
    value = assert_status(appid, "drift")
    assert any("worker" in f and "lifecycle" in f for f in value["findings"]), value
    run("docker", "start", worker)
    assert_status(appid, "in_sync")
    run(
        "docker",
        "compose",
        "-p",
        f"kaien-{appid}",
        "-f",
        str(compose / "compose.yaml"),
        "up",
        "-d",
        "--force-recreate",
        "worker",
    )
    value = assert_status(appid, "drift")
    assert any("missing" in f for f in value["findings"]) and any(
        "unexpected" in f for f in value["findings"]
    ), value
    deploy(appid)
    assert_status(appid, "in_sync")
    assert "Welcome to nginx!" in live_body("compose.localhost")
    print(
        "PASS Compose: stopped worker, restart, replaced worker, and redeploy/rebaseline",
        flush=True,
    )
    stop()
    # The Git project is local to the disposable VM. HMAC-sign real webhook HTTP requests.
    project = repo(
        "push-repo",
        {
            "Dockerfile": "FROM nginx:1.28-alpine\nCOPY index.html /usr/share/nginx/html/index.html\n",
            "index.html": "<h1>initial</h1>\n",
        },
    )
    opening = (dt.datetime.now(dt.UTC) + dt.timedelta(minutes=3)).replace(
        second=0, microsecond=0
    )
    ending = opening + dt.timedelta(minutes=8)
    config = (
        base
        + f'''\n[git_sources.gitops-demo]
repository = "{project}"
branch = "main"
auto_deploy = true
webhook_secret_file = "{root}/push-secret"
[[git_sources.gitops-demo.deployment_windows]]
days = [{opening.isoweekday()}]
start = "{opening:%H:%M}"
end = "{ending:%H:%M}"
'''
    )
    start(config)
    print("Starting first manually approved Git project build", flush=True)
    run(
        str(binary),
        "deploy",
        "--source",
        "gitops-demo",
        "--config",
        str(root / "kaien.toml"),
        "--domain",
        "push.localhost",
        "--port",
        "80",
        "--builder",
        "dockerfile",
        "--yes",
    )
    _, apps = api("/api/apps")
    app = next(a for a in apps if a["name"] == "gitops-demo")
    appid = app["id"]

    def serving():
        _, listing = api("/api/projects/sources")
        return next(
            s["publication"] for s in listing["sources"] if s["name"] == "gitops-demo"
        )

    baseline = until(
        lambda: v if (v := serving()).get("state") == "waiting_for_push" else None,
        timeout=120,
    )
    assert dt.datetime.now(dt.UTC) < opening, "initial build missed closed window"

    def commit(text):
        (project / "index.html").write_text(f"<h1>{text}</h1>\n")
        run("git", "add", ".", cwd=project)
        run("git", "commit", "-m", text, cwd=project)
        return run("git", "rev-parse", "HEAD", cwd=project)

    older = commit("older")
    latest = commit("latest")

    def deliver(sha, good=True):
        body = json.dumps({"ref": "refs/heads/main", "after": sha}).encode()
        sig = hmac.new(
            (key if good else "wrong").encode(), body, hashlib.sha256
        ).hexdigest()
        return api(
            "/webhooks/projects/gitops-demo",
            headers={"X-GitHub-Event": "push", "X-Hub-Signature-256": "sha256=" + sig},
            raw=body,
        )

    try:
        deliver(latest, False)
        raise AssertionError("bad signature was accepted")
    except urllib.error.HTTPError as error:
        assert error.code == 401, error.code
    code, queued = deliver(latest)
    assert code == 202
    code, other = deliver(older)
    assert code == 202
    assert deliver(latest)[1]["job_id"] == queued["job_id"]
    status = serving()
    assert (
        status["state"] == "deferred"
        and status["pending_count"] == 2
        and status["serving_commit"] == baseline["serving_commit"]
    ), status
    stop()
    start(config)
    status = serving()
    assert status["state"] == "deferred" and status["pending_count"] == 2, status
    print(
        f"PASS signed push: out-of-order deliveries persisted through controller restart; next UTC window {opening:%H:%M}",
        flush=True,
    )

    def promoted():
        value = serving()
        if value.get("state") == "review_required":
            raise RuntimeError(f"scheduled deployment requires review: {value}")
        return value if value.get("serving_commit") == latest else None

    status = until(
        promoted,
        timeout=max(
            120, int((opening - dt.datetime.now(dt.UTC)).total_seconds()) + 180
        ),
    )
    assert dt.datetime.now(dt.UTC) >= opening
    assert_status(appid, "in_sync")
    assert "<h1>latest</h1>" in live_body("push.localhost")
    print(
        "PASS signed push: exact latest branch tip deployed during window, older event skipped, signed release drift in sync",
        flush=True,
    )
    print(f"All GitOps live checks passed. Fixture: {root}", flush=True)
finally:
    stop()
