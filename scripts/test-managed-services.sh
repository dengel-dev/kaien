#!/usr/bin/env bash
# Run only against a disposable controller and Docker daemon on the same host.
# Creates test resources and retains the data for inspection until VM teardown.
set -euo pipefail
: "${KAIEN_CLI_TOKEN:?export the disposable controller CLI token}"
[[ "${KAIEN_TEST_DISPOSABLE:-}" == 1 ]] || { echo "Set KAIEN_TEST_DISPOSABLE=1 on a disposable test node only" >&2; exit 2; }
KAIEN_TEST_SCRIPTS=$(cd "$(dirname "$0")" && pwd)
export KAIEN_TEST_SCRIPTS
exec python3 - <<'PY'
import json
import os
import subprocess
import time
import uuid
from pathlib import Path
from urllib import error, parse, request

if not __debug__:
    raise SystemExit("Python assertion checks must be enabled")
base = os.environ.get("KAIEN_URL", "http://127.0.0.1:3900").rstrip("/")
assert parse.urlsplit(base).hostname in ("127.0.0.1", "::1", "localhost")
secret = os.environ.pop("KAIEN_CLI_TOKEN")
prefix = "test-" + uuid.uuid4().hex[:12]
pg = os.environ.get("KAIEN_TEST_POSTGRES", "16.6")
vk = os.environ.get("KAIEN_TEST_VALKEY", "8.0.2")

class NoRedirect(request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None

client = request.build_opener(request.ProxyHandler({}), NoRedirect)

def api(path, data=None, method=None, expect=(200, 201, 202, 204)):
    req = request.Request(base + "/api/" + path,
                          None if data is None else json.dumps(data).encode(),
                          {"X-Kaien-CLI-Token": secret, "Content-Type": "application/json"},
                          method=method)
    try:
        response = client.open(req, timeout=600)
    except error.HTTPError as ex:
        response = ex
    with response:
        if response.code not in expect:
            raise RuntimeError(f"{path} returned HTTP {response.code}")
        return json.load(response) if response.code < 300 and response.code != 204 else None

def docker(*args, env=None, ok=True):
    run = subprocess.run(["docker", "--host=unix:///var/run/docker.sock", *args], env=dict(os.environ, **(env or {})),
                         capture_output=True, timeout=180, text=True)
    if not ok:
        assert run.returncode != 0, "unexpected access from a disconnected network"
        return
    if run.returncode:
        raise RuntimeError(f"Docker {args[0]} failed with status {run.returncode}")
    return run.stdout.strip()

def action(sid, op, expect=(200,), **data):
    return api(f"services/{sid}/{op}", data, expect=expect)

def new_service(kind, version):
    sid = api("services", {"name": prefix + "-" + kind.lower(),
                           "template": {"type": kind, "version": version}})["id"]
    assert not api(f"services/{sid}/runtime")["managed"]
    before = action(sid, "provision")
    assert before["managed"] and before["status"]["state"] == "Running"
    assert action(sid, "provision")["status"]["container_ids"] == before["status"]["container_ids"]
    ident, = action(sid, "health")["status"]["container_ids"]
    config = json.loads(docker("inspect", ident))[0]
    assert not config["HostConfig"]["PortBindings"]
    network, = config["NetworkSettings"]["Networks"]
    assert json.loads(docker("network", "inspect", network))[0]["Internal"]
    return sid

def deploy():
    op = api(f"apps/{app}/deploy", {})["deployment_id"]
    for _ in range(240):
        log = api(f"apps/{app}/deployments/{op}", expect=(200, 404))
        if log and log["status"] != "Running":
            assert log["status"] == "Success", f"deployment {op} failed"
            container, = log["new_containers"]
            config = json.loads(docker("inspect", container))[0]
            values = dict(item.split("=", 1) for item in config["Config"]["Env"])
            return container, [parse.urlsplit(values[key]) for key in ("DATABASE_URL", "REDIS_URL")]
        time.sleep(1)
    raise RuntimeError("deployment timed out")

def probe(container, urls, write=False):
    # Clients use the app's network namespace and its injected credentials.
    # No password appears in a command-line argument or in test output.
    db, cache = urls
    assert db.password and cache.password
    pg_args = [f"postgres:{pg}-alpine", "psql", "-XAt", "-h", db.hostname,
               "-U", "kaien", "-d", "kaien", "-c"]
    vk_args = [f"valkey/valkey:{vk}-alpine", "valkey-cli", "--raw", "-h", cache.hostname]
    db_env = {"PGPASSWORD": db.password, "PGCONNECT_TIMEOUT": "3"}
    cache_env = {"REDISCLI_AUTH": cache.password, "VALKEYCLI_AUTH": cache.password}
    def query(commands, env, *args, isolated=False):
        net = "kaien" if isolated else "container:" + container
        cmd = ["run", "--rm", "--network", net]
        for key in env:
            cmd += ["--env", key]
        return docker(*cmd, *commands, *args, env=env, ok=not isolated)
    if write:
        query(pg_args, db_env, "CREATE TABLE proof(value text); INSERT INTO proof VALUES ('kaien-ok');")
        assert query(vk_args, cache_env, "SET", "proof", "kaien-ok") == "OK"
    assert query(pg_args, db_env, "SELECT value FROM proof") == "kaien-ok"
    assert query(vk_args, cache_env, "GET", "proof") == "kaien-ok"
    query(pg_args, db_env, "SELECT 1", isolated=True)
    query(vk_args, cache_env, "PING", isolated=True)

print(f"Testing isolated service set {prefix}", flush=True)
app = api("apps", {"name": prefix, "domain": prefix + ".example.test", "port": 80,
                   "source": {"type": "Image", "image": "nginx", "tag": "alpine"}})["id"]
# On a second disposable controller restored from a portable backup, use
# the first run's printed test name. Start new containers solely from the
# recovered encrypted files, never from a volume on the original node.
source_prefix = os.getenv("KAIEN_TEST_RECOVER")
if source_prefix:
    assert source_prefix.startswith("test-")
    records = {row["name"]: row for row in api("services")}
    replacements = []
    for kind in ("postgres", "valkey"):
        source = records[source_prefix + "-" + kind]
        assert source["template"]["type"].lower() == kind
        sid = source["id"]
        assert not docker("volume", "ls", "-q", "--filter", f"label=kaien.service={sid}")
        backup, = api(f"services/{sid}/runtime")["backups"]
        new = action(sid, "restore", backup_id=backup)["restored_service_id"]
        action(new, "attach", app_id=app)
        replacements.append(new)
    probe(*deploy())
    print("Both services recovered on another Docker host from the portable archive", flush=True)
    for sid in replacements:
        action(sid, "detach", app_id=app)
        action(sid, "deprovision")
    api(f"apps/{app}", method="DELETE")
    raise SystemExit(0)

originals = [new_service("Postgres", pg), new_service("Valkey", vk)]
for sid in originals:
    assert action(sid, "attach", app_id=app)["bindings"][0]["app_id"] == app
    action(sid, "deprovision", expect=(409,))
    api(f"services/{sid}", method="DELETE", expect=(409,))
api(f"apps/{app}", method="DELETE", expect=(409,))
container, urls = deploy()
probe(container, urls, write=True)
print("Authenticated writes, reads, network isolation and deletion guards passed", flush=True)
backups = [action(sid, "backup")["backup_id"] for sid in originals]
action(originals[0], "restore", backup_id=backups[1], expect=(409,))
restored = [action(sid, "restore", backup_id=backup)["restored_service_id"]
            for sid, backup in zip(originals, backups)]
assert not set(originals).intersection(restored)
for old, new in zip(originals, restored):
    action(old, "detach", app_id=app)
    action(old, "deprovision")
    action(new, "attach", app_id=app)
container, replacement = deploy()
probe(container, replacement)
print("Both independent volume restores returned the original test records", flush=True)
for old, new in zip(originals, restored):
    action(new, "detach", app_id=app)
    action(old, "rotate")
    action(old, "attach", app_id=app)
container, rotated = deploy()
assert all(old.password != new.password for old, new in zip(urls, rotated))
probe(container, rotated)
if os.getenv("KAIEN_TEST_BACKUP") == "1":
    # The disposable server must be using the same controller settings and
    # paths as the timer. The archive is created with the regular scripts.
    for script in ("kaien-backup.sh", "kaien-restore-drill.sh"):
        subprocess.run(["bash", Path(os.environ["KAIEN_TEST_SCRIPTS"]) / script],
                       check=True, timeout=600)
for sid in originals:
    action(sid, "detach", app_id=app)
updates = []
targets = (os.getenv("KAIEN_TEST_POSTGRES_UPGRADE"), os.getenv("KAIEN_TEST_VALKEY_UPGRADE"))
if all(targets):
    for sid, source, target in zip(originals, (pg, vk), targets):
        action(sid, "upgrade", version=source, expect=(409,))
        assert action(sid, "health")["status"]["state"] == "Running"
        new = action(sid, "upgrade", version=target)["restored_service_id"]
        action(new, "attach", app_id=app)
        updates.append(new)
    probe(*deploy())
    for sid in updates:
        action(sid, "detach", app_id=app)
    print("Both upgraded databases returned the original records", flush=True)
api(f"apps/{app}",method="DELETE")
for sid in originals + restored + updates:
    action(sid, "backup")
    action(sid, "deprovision")
print("Persistent volumes and credential rotation passed. Tear down this disposable VM.")
PY
