#!/usr/bin/env python3
"""Upgrade a synthetic Docker installation on a disposable Linux host."""
import argparse
import base64
import hashlib
import importlib.util
import json
import os
import re
from pathlib import Path
import secrets
import shutil
import signal
import socket
import sqlite3
import sys
import tempfile
from uuid import uuid4

spec = importlib.util.spec_from_file_location("accept_linux", Path(__file__).with_name("accept-linux.py"))
accept = importlib.util.module_from_spec(spec)
spec.loader.exec_module(accept)
require = accept.require


def preflight():
    require(sys.platform.startswith("linux") and os.getenv("KAIEN_TEST_DISPOSABLE") == "1",
            "set KAIEN_TEST_DISPOSABLE=1 only on disposable Linux")
    require(Path("/var/run/docker.sock").is_socket(), "local Docker required")
    require(not Path("/etc/kaien/kaien.toml").exists(), "use an empty host")
    for key in list(os.environ):
        if key.startswith(("KAIEN_", "DOCKER_", "GIT_")) or key.lower().endswith("_proxy"):
            del os.environ[key]
    os.environ.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null", RUST_LOG="warn")
    require(not accept.docker("ps", "-aq", "--filter", "label=kaien.managed=true"),
            "use an isolated Docker daemon with no managed apps")
    for port in (8080, 7800, 18443, 13900, 18080):
        with socket.socket() as sock:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            sock.bind(("0.0.0.0", port))
            sock.listen()


def configure(test):
    Path("data/certs").mkdir(parents=True)
    accept.command("openssl", "req", "-x509", "-nodes", "-days", "1", "-newkey", "ec",
                   "-pkeyopt", "ec_paramgen_curve:prime256v1", "-subj", "/CN=admin.test",
                   "-addext", "subjectAltName=DNS:admin.test,DNS:app.test,DNS:alias.test",
                   "-keyout", "data/certs/default.key", "-out", "data/certs/default.crt")
    key = base64.b64encode(secrets.token_bytes(32)).decode()
    Path("kaien.toml").touch(mode=0o600, exist_ok=False)
    Path("kaien.toml").write_text(f'''domain = "admin.test"
admin_password_hash = ""
encryption_key = "{key}"
acme_email = "ops@example.test"
acme_staging = true
cli_token = "{test.token}"
data_dir = "{Path.cwd()}/data"
docker_socket = "/var/run/docker.sock"
http_port = 18080
https_port = 18443
admin_port = 13900
''')


def controller_identity():
    files = ("kaien.toml", "data/receipt.key", "data/certs/default.key", "data/certs/default.crt")
    return {name: hashlib.sha256(Path(name).read_bytes()).digest() for name in files}


def check_controller(expected):
    require(controller_identity() == expected, "config, signing key or TLS identity changed")
    for name in ("kaien.toml", "data/kaien.db", "data/receipt.key", "data/certs/default.key"):
        path = Path(name)
        require(not path.is_symlink() and path.is_file() and path.stat().st_mode & 0o777 == 0o600,
                f"expected owner-only file: {name}")


def install(test, source, version):
    digest = hashlib.sha256(source.read_bytes()).hexdigest()
    candidate = test.binary.with_suffix(".next")
    shutil.copyfile(source, candidate)
    candidate.chmod(0o700)
    require(hashlib.sha256(candidate.read_bytes()).hexdigest() == digest, "binary changed")
    candidate.replace(test.binary)
    require(accept.command(test.binary, "--version") == f"kaien {version}", "wrong version")
    print(f"Installed kaien {version} sha256={digest}", flush=True)


def check_app(test, marker, image):
    app = test.ids["app"]
    require(test.cli("status", "app")["id"] == app, "different registered app")
    current = accept.containers(app)
    require(len(current) == 1, "expected exactly one application container")
    container = current[0]
    require(accept.docker("inspect", "--format", "{{.Image}}", container) == image,
            "wrong running image")
    accept.require_routes(marker)
    require(accept.command("curl", "--noproxy", "*", "--max-time", "3", "-fsS",
                           "--resolve", "app.test:18443:127.0.0.1",
                           "--cacert", "data/certs/default.crt",
                           "https://app.test:18443/env") == "upgrade-fixture",
            "application environment missing")
    return container


def receipts(test, count):
    rows = test.cli("receipts", "app")
    by_id = {r["id"]: r for r in rows}
    require(len(rows) == len(by_id) == count, "unexpected receipt history")
    for row in rows:
        require(row["app_id"] == test.ids["app"] and row["signature"] and row["signing_key_id"]
                and test.cli("verify-receipt", "app", row["id"])["verified"] is True,
                "invalid receipt after upgrade")
    return by_id


def agent_fixture(test, image):
    path = Path(__file__).with_name("accept-agent-jobs.py")
    spec = importlib.util.spec_from_file_location("agent_acceptance", path)
    agents = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(agents)
    fixture = agents.Fixture(Path.cwd(), test.binary, image, [], image)
    fixture.token = test.token
    return fixture


def seed_agents(fixture):
    # Exercise durable state that must survive the controller upgrade and restore.
    fixture.exercise_volume()
    value = secrets.token_hex(32)
    fixture.secret_values.add(value)
    fixture.api("/api/job-secrets/acceptance-volume/TEST_SECRET", {"value": value}, expected=204)
    job = fixture.manifest(["/bin/sh", "-c", 'cat /work/fixture; printf "!"; printf %s "$TEST_SECRET" | sha256sum'])
    job.update(name="acceptance-volume", secrets=["TEST_SECRET"], volumes=[dict(name="work", mount_path="/work", read_only=True)])
    schedule = fixture.api("/api/job-schedules", dict(name="acceptance-upgrade", job=job,
        cadence=dict(kind="interval", seconds=60), missed="skip", overlap="skip",
        retry_limit=0, retry_backoff_secs=10), expected=201)
    schedule_route = "/api/job-schedules/" + schedule["id"]
    fixture.api(schedule_route + "/enable", {"enabled": True, "confirm": True})
    fixture.api(schedule_route + "/enable", {"enabled": False, "confirm": True})
    worker = fixture.api("/api/job-workers", dict(job=job, restart_limit=0,
        restart_backoff_secs=1), expected=201)
    worker_route = "/api/job-workers/" + worker["id"]
    worker = fixture.api(worker_route + "/update", dict(
        spec=dict(job=job, restart_limit=1, restart_backoff_secs=2),
        confirm=True, expected_generation=worker["generation"]))
    require(worker["generation"] > 1 and worker["previous_spec"] is not None,
            "worker replacement did not establish a generation")
    return schedule["id"], worker, job, hashlib.sha256(value.encode()).hexdigest()


def check_agents(fixture, state):
    sid, expected_worker, job, digest = state
    schedule = fixture.api("/api/job-schedules/" + sid)
    require(schedule["spec"]["job"] == job and not schedule["enabled"],
            "schedule changed")
    worker = fixture.api("/api/job-workers/" + expected_worker["id"])
    require(all(worker[key] == expected_worker[key] for key in
                ("generation", "spec", "previous_spec", "enabled")),
            "worker generation or specification changed")
    require(fixture.api("/api/job-secrets/acceptance-volume") == ["TEST_SECRET"], "secret missing")
    ident = fixture.plan(job)
    fixture.launch(ident)
    result = fixture.terminal(ident, "succeeded")
    require("retained" in result["logs"] and digest in result["logs"],
            "restored volume or secret failed")
    print("PASS agent schedule, worker generation, secret and Docker volume", flush=True)


def qualify(test, old, new, backup, old_version, new_version, agent_image):
    repo = Path.cwd() / "repo"
    accept.command("git", "init", "--template=", "-q", "--initial-branch=main", repo)
    first = accept.revision(repo, "v1")
    install(test, old, old_version)
    test.start()
    test.create("app", {"type": "Git", "url": repo.as_uri(), "branch": "main"}, 8000, "/health")
    accept.command(test.binary, "env", "set", "app", "CHECK=upgrade-fixture")
    v1 = test.deploy(commit=first)
    original = check_app(test, "v1", v1)
    identity = controller_identity()
    check_controller(identity)
    history = receipts(test, 1)
    old_id, = history
    print(f"PASS {old_version} served baseline and signed deployment", flush=True)

    fixture = agent_fixture(test, agent_image) if agent_image else None
    # Older baselines predate the job API, so seed on the new binary for those.
    state = seed_agents(fixture) if fixture and tuple(map(int, old_version.split("-", 1)[0].split("."))) >= (0, 14, 0) else None

    test.stop()
    require(accept.containers(test.ids["app"]) == [original], "controller stop removed app")
    # A previous watcher may have left an attempt without the newer
    # independent flag. Keep this synthetic record unrelated to the test app.
    attempt = Path("data/publication-attempts") / (hashlib.sha256(b"legacy").hexdigest() + ".json")
    attempt.parent.mkdir(exist_ok=True)
    evidence = json.dumps({"baseline": old_id, "commit": first, "job": str(uuid4())}).encode()
    attempt.write_bytes(evidence)
    # Simulate a permissive legacy database on this isolated fixture.
    Path("data/kaien.db").chmod(0o644)
    install(test, new, new_version)
    test.start()
    check_controller(identity)
    require(check_app(test, "v1", v1) == original, "upgrade replaced existing container")
    require(receipts(test, 1) == history, "upgrade changed baseline receipt")
    require(attempt.read_bytes() == evidence, "legacy attempt lost during upgrade")
    print(f"PASS {new_version} reused application, container, TLS route and prior receipt", flush=True)

    if state is not None:
        check_agents(fixture, state)

    bad = accept.revision(repo, "bad")
    test.deploy(expected="Failed", commit=bad)
    require(check_app(test, "v1", v1) == original and receipts(test, 1) == history,
            "failed readiness disturbed the serving revision or receipt history")
    print("PASS failed candidate preserved both hostnames, original container and receipt", flush=True)

    second = accept.revision(repo, "v2")
    v2 = test.deploy(commit=second)
    require(v2 != v1 and check_app(test, "v2", v2) != original, "upgrade failed to switch image")
    updated = receipts(test, 2)
    new_id, = updated.keys() - history.keys()
    require(updated[old_id] == history[old_id] and updated[new_id]["previous_image_digest"] == v1,
            "new receipt did not link to baseline")
    print(f"PASS {new_version} deployed a new Git revision with retained environment", flush=True)

    require(test.deploy("rollback") == v1, "rollback restored a different image")
    restored = check_app(test, "v1", v1)
    final = receipts(test, 3)
    rollback_id, = final.keys() - updated.keys()
    rollback = final[rollback_id]
    require(all(final[k] == v for k, v in updated.items())
            and len({r["signing_key_id"] for r in final.values()}) == 1
            and rollback["image_digest"] == v1 and rollback["previous_image_digest"] == v2
            and rollback["trigger"] == {"type": "Rollback", "from_deploy_id": new_id,
                                        "to_deploy_id": old_id},
            "rollback receipt does not bind the pre-upgrade release")
    test.stop()
    test.start()
    require(check_app(test, "v1", v1) == restored and receipts(test, 3) == final,
            "rollback did not survive restart")
    print("PASS verified rollback to pre-upgrade digest and all three receipts after restart",
          flush=True)

    if fixture:
        if state is None:
            state = seed_agents(fixture)
        test.stop()
        test.start()
        check_agents(fixture, state)

    if backup:
        # Exercise the verified bundle's actual installer and installed tools
        # instead of accidentally running a different checkout's scripts.
        tools = Path.cwd() / "tools"
        tools.mkdir()
        accept.command("sh", new.parent / "install.sh", "--backup-tools", "--bin-dir", tools, new.parent)
        accept.SCRIPTS = tools
        test.recover()
        check_controller(identity)
        require(check_app(test, "v1", v1) == restored and receipts(test, 3) == final,
                "backup changed the serving container, environment or signed history")
        require(attempt.read_bytes() == evidence, "lost publication attempt")
        db = sqlite3.connect("file:data/kaien.db?mode=ro", uri=True)
        try:
            digest = db.execute("SELECT digest FROM publication_files WHERE relative_path=?",
                                (str(attempt.relative_to("data")),)).fetchone()
        finally:
            db.close()
        require(digest == (hashlib.sha256(evidence).hexdigest(),), "missing legacy record digest")
        if fixture:
            check_agents(fixture, state)
        print("PASS restored TLS route, environment, receipts and indexed legacy attempt", flush=True)
    if fixture:
        fixture.close()


def interrupted(*_):
    raise InterruptedError()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("old", type=Path, help="verified previous Linux binary")
    parser.add_argument("new", type=Path, help="candidate Linux binary")
    parser.add_argument("--old-version", default="0.21.0")
    parser.add_argument("--new-version", default="0.22.0")
    parser.add_argument("--backup", action="store_true",
                        help="as root, use installer and backup tools from verified new bundle")
    parser.add_argument("--agent-image", help="locally available pinned image with sh, cat, sha256sum and writable /work")
    args = parser.parse_args()
    for version in (args.old_version, args.new_version):
        if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-rc\.[1-9][0-9]*)?", version):
            parser.error("versions must use X.Y.Z or X.Y.Z-rc.N")
    preflight()
    old, new = args.old.resolve(strict=True), args.new.resolve(strict=True)
    require(old.is_file() and new.is_file() and old != new, "supply two portable binaries")
    if args.agent_image:
        require(re.fullmatch(r"[^\s@]+@sha256:[a-f0-9]{64}", args.agent_image), "pinned image required")
        accept.docker("image", "inspect", args.agent_image)
    if args.backup:
        require(os.geteuid() == 0, "root required for encrypted backup drill")
        for name in ("install.sh", "kaien-backup.sh", "kaien-restore-drill.sh",
                     "kaien-backup-alert.sh", "kaien-publication-backup.py"):
            script = new.parent / name
            require(script.is_file() and not script.is_symlink(), "incomplete new bundle")
            require((new.parent / (name + ".sha256")).read_text() ==
                    f"{hashlib.sha256(script.read_bytes()).hexdigest()}  {name}\n",
                    "packaged tools checksum mismatch")
    os.umask(0o077)
    signal.signal(signal.SIGTERM, interrupted)
    original = Path.cwd()
    with tempfile.TemporaryDirectory(prefix="kaien-upgrade-") as directory:
        os.chdir(directory)
        # Discard subprocess diagnostics with the private fixture. Neither
        # controller logs nor CLI errors belong in the public test report.
        errors = os.dup(2)
        try:
            with open("fixture.log", "a") as log:
                os.dup2(log.fileno(), 2)
            test = accept.Harness(Path.cwd() / "kaien")
            configure(test)
            try:
                qualify(test, old, new, args.backup, args.old_version, args.new_version, args.agent_image)
            finally:
                test.cleanup()
        finally:
            os.dup2(errors, 2)
            os.close(errors)
            os.chdir(original)
    print("PASS disposable upgrade fixture cleaned up")


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        # Helper failures may include full deployment logs. Emit only the
        # failing stage and line, never the exception text or command line.
        trace = error.__traceback__
        while trace.tb_next is not None and trace.tb_next.tb_frame.f_code.co_filename == __file__:
            trace = trace.tb_next
        sys.exit(f"FAIL upgrade {trace.tb_frame.f_code.co_name} line {trace.tb_lineno} "
                 f"({type(error).__name__})")
