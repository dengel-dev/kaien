#!/usr/bin/env python3
"""Upgrade a synthetic 0.8.0 Docker installation to 0.9.0 on a disposable Linux host."""
import argparse
import base64
import hashlib
import importlib.util
import os
from pathlib import Path
import secrets
import shutil
import signal
import socket
import sys
import tempfile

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
                   "-addext", "subjectAltName=DNS:admin.test,DNS:app.test",
                   "-keyout", "data/certs/default.key", "-out", "data/certs/default.crt")
    key = base64.b64encode(secrets.token_bytes(32)).decode()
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
    require(accept.serving() == marker, "HTTPS did not serve expected revision")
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


def qualify(test, old, new):
    repo = Path.cwd() / "repo"
    accept.command("git", "init", "--template=", "-q", "--initial-branch=main", repo)
    first = accept.revision(repo, "v1")
    install(test, old, "0.8.0")
    test.start()
    test.create("app", {"type": "Git", "url": repo.as_uri(), "branch": "main"}, 8000, "/health")
    accept.command(test.binary, "env", "set", "app", "CHECK=upgrade-fixture")
    v1 = test.deploy(commit=first)
    original = check_app(test, "v1", v1)
    history = receipts(test, 1)
    old_id, = history
    print("PASS 0.8.0 served baseline and signed deployment", flush=True)

    test.stop()
    require(accept.containers(test.ids["app"]) == [original], "controller stop removed app")
    install(test, new, "0.9.0")
    test.start()
    require(check_app(test, "v1", v1) == original, "upgrade replaced existing container")
    require(receipts(test, 1) == history, "upgrade changed baseline receipt")
    print("PASS 0.9.0 reused application, container, TLS route and prior receipt", flush=True)

    second = accept.revision(repo, "v2")
    v2 = test.deploy(commit=second)
    require(v2 != v1 and check_app(test, "v2", v2) != original, "upgrade failed to switch image")
    updated = receipts(test, 2)
    new_id, = updated.keys() - history.keys()
    require(updated[old_id] == history[old_id] and updated[new_id]["previous_image_digest"] == v1,
            "new receipt did not link to baseline")
    print("PASS 0.9.0 deployed a new Git revision with retained environment", flush=True)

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


def interrupted(*_):
    raise InterruptedError()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("old", type=Path, help="portable Linux kaien 0.8.0")
    parser.add_argument("new", type=Path, help="portable Linux kaien 0.9.0")
    args = parser.parse_args()
    preflight()
    old, new = args.old.resolve(strict=True), args.new.resolve(strict=True)
    require(old.is_file() and new.is_file() and old != new, "supply two portable binaries")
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
                qualify(test, old, new)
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
