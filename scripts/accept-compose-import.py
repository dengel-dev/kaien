#!/usr/bin/env python3
"""Exercise Compose import on a fresh disposable Linux Docker VM.

Usage: KAIEN_TEST_DISPOSABLE=1 python3 scripts/accept-compose-import.py /path/to/kaien
Requires docker, curl, openssl and a built Linux controller. Pulls nginx:alpine and nginx:1.28-alpine
through the controller. Uses isolated temporary state and loopback listeners.
"""
import base64
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess as sp
import sys
import tempfile
import time
import urllib.error
import urllib.request
from uuid import UUID


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def command(*args, timeout=30):
    return sp.run(args, check=True, stdout=sp.PIPE, text=True, timeout=timeout).stdout.strip()


def docker(*args):
    return command("docker", "--host=unix:///var/run/docker.sock", *args)


def owned(app):
    return docker("ps", "-aq", "--no-trunc", "--filter",
                  f"label=kaien.import.app={app}").splitlines()


def manifest(peer, port=80, image="nginx:1.28-alpine"):
    return (f"services:\n  web:\n    image: nginx:alpine\n    expose: [80]\n"
            f"  {peer}:\n    image: {image}\n    expose: [{port}]\n"
            "    environment: [PEER_MARKER]\n")


class Fixture:
    def __init__(self):
        self.token = "kaien_cli_" + secrets.token_hex(16)
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        self.process = None
        self.app = None

    def api(self, path, body=None, method=None, expected=200):
        headers = {"X-Kaien-CLI-Token": self.token, "Content-Type": "application/json"}
        data = json.dumps(body).encode() if body is not None else None
        req = urllib.request.Request("http://127.0.0.1:13900" + path, data=data,
                                     headers=headers, method=method)
        try:
            with self.opener.open(req, timeout=30) as response:
                status, raw = response.status, response.read()
        except urllib.error.HTTPError as error:
            status, raw = error.code, error.read()
        require(status == expected, f"{path}: HTTP {status}, expected {expected}")
        return json.loads(raw) if raw and status < 400 else None

    def start(self, binary):
        with open("controller.log", "a") as log:
            self.process = sp.Popen([binary, "start"], stdout=log, stderr=log)
        for _ in range(120):
            require(self.process.poll() is None, "controller exited during startup")
            try:
                self.api("/api/apps")
                return
            except (OSError, urllib.error.URLError):
                time.sleep(0.25)
        raise RuntimeError("controller startup timed out")

    def serving(self):
        return command("curl", "--silent", "--fail", "--noproxy", "*", "--max-time", "3",
                       "--resolve", "app.test:18443:127.0.0.1", "--cacert",
                       "data/certs/default.crt", "https://app.test:18443/")

    def review(self, yaml, marker):
        draft = dict(name="app", domain="app.test", health_path="/",
                     compose_yaml=yaml, public_service="web")
        preview = self.api("/api/projects/plan", draft)
        require(not preview.get("plan_id") and "PEER_MARKER" in preview["missing_env"],
                "peer input was not required")
        draft["inputs"] = {"PEER_MARKER": marker}
        plan = self.api("/api/projects/plan", draft)
        require(plan.get("plan_id") and plan["compose_import"]["service"] == "web",
                "invalid Compose plan")
        require(marker not in json.dumps(plan), "peer input leaked in plan")
        return plan

    def apply(self, plan, expected):
        job = self.api("/api/projects/apply", {"plan_id": plan["plan_id"], "confirm": True}, expected=202)
        deadline = time.monotonic() + 240
        while time.monotonic() < deadline:
            status = self.api("/api/projects/jobs/" + str(UUID(job["job_id"])))
            if status["status"] in ("success", "failed"):
                require(status["status"] == expected, f"unexpected job status: {status['status']}")
                if status.get("app_id"):
                    self.app = str(UUID(status["app_id"]))
                if status.get("result"):
                    self.app = str(UUID(status["result"]["app_id"]))
                return status
            time.sleep(0.5)
        raise RuntimeError("project job timed out")

    def check_release(self, peer, marker):
        require("Welcome to nginx!" in self.serving(), "HTTPS route is not serving nginx")
        ids = owned(self.app)
        require(len(ids) == 2, "expected exactly two owned containers")
        services = {}
        for cid in ids:
            info = json.loads(docker("inspect", cid))[0]
            labels = info["Config"]["Labels"]
            name = labels["kaien.import.service"]
            require(labels.get("kaien.import.release"), "missing release label")
            services[name] = (cid, info)
        require(set(services) == {"web", peer}, "unexpected service set")
        web_env = services["web"][1]["Config"]["Env"]
        peer_env = services[peer][1]["Config"]["Env"]
        require(not any(v.startswith("PEER_MARKER=") for v in web_env), "peer input reached web")
        require("PEER_MARKER=" + marker in peer_env, "peer input mismatch")
        html = docker("exec", services[peer][0], "wget", "-qO-", "http://127.0.0.1:80/")
        require("Welcome to nginx!" in html, "peer is not serving")
        response = docker("exec", services["web"][0], "wget", "-qO-", f"http://{peer}:80/")
        require("Welcome to nginx!" in response, "public service cannot reach peer by DNS")
        links = [set(info["NetworkSettings"]["Networks"]) for _, info in services.values()]
        require(links[0] == links[1] and len(links[0]) == 1, "unexpected service network")
        require(all(not info["HostConfig"]["PortBindings"] for _, info in services.values()),
                "private port published on the host")
        return services

    def receipt(self, deployment, services, peer):
        receipts = self.api(f"/api/apps/{self.app}/receipts")
        receipt = next((r for r in receipts if r["id"] == deployment), None)
        require(receipt, "missing receipt")
        verified = self.api(f"/api/apps/{self.app}/receipts/{deployment}/verify")
        require(verified["verified"] is True, "receipt signature failed")
        prefix = "project:compose-import:"
        source = receipt["source"]
        require(source.startswith(prefix), "missing Compose provenance")
        identity = json.loads(source[len(prefix):])
        require(identity["compose"]["peers"][peer]["digest"] == services[peer][1]["Image"],
                "signed peer digest differs from running image")

    def run(self, binary):
        first = self.apply(self.review(manifest("peer"), "first"), "success")["result"]
        baseline = self.check_release("peer", "first")
        self.receipt(first["deployment_id"], baseline, "peer")
        invalid = dict(name="app", domain="app.test", public_service="web",
                       compose_yaml=manifest("peer") + "    privileged: true\\n")
        self.api("/api/projects/plan", invalid, expected=422)
        require("Welcome to nginx!" in self.serving(), "invalid review interrupted service")
        failed = self.apply(self.review(manifest("peer", 99), "bad"), "failed")
        require(failed.get("error"), "failed job lacks error")
        require(failed.get("private_readiness") == {"service":"peer", "port":99},
                "readiness failure did not identify the private listener")
        after_failure = self.check_release("peer", "first")
        require({k: v[0] for k, v in baseline.items()} ==
                {k: v[0] for k, v in after_failure.items()}, "failed candidate replaced baseline")
        second = self.apply(self.review(manifest("peer-two", image="nginx:alpine"), "second"), "success")["result"]
        replacement = self.check_release("peer-two", "second")
        self.receipt(second["deployment_id"], replacement, "peer-two")
        require(baseline["peer"][1]["Image"] != replacement["peer-two"][1]["Image"],
                "replacement must exercise two different image identities")
        self.shutdown()
        self.start(binary)
        restarted = self.check_release("peer-two", "second")
        require(all(restarted[k][0] == replacement[k][0] for k in restarted),
                "controller restart changed serving containers")
        rollback = self.api(f"/api/apps/{self.app}/rollback", method="POST", expected=202)
        op = rollback["deployment_id"]
        deadline = time.monotonic() + 240
        while time.monotonic() < deadline:
            logs = self.api(f"/api/apps/{self.app}/deployments")
            log = next((entry for entry in logs if entry["id"] == op), None)
            if log and log["status"] in ("Success", "Failed"):
                require(log["status"] == "Success", "rollback failed")
                break
            time.sleep(0.5)
        else:
            raise RuntimeError("rollback timed out")
        restored = self.check_release("peer", "first")
        self.receipt(op, restored, "peer")
        require(all(restored[k][1]["Image"] == baseline[k][1]["Image"] for k in baseline),
                "rollback changed retained image IDs")
        self.api(f"/api/apps/{self.app}", method="DELETE", expected=204)
        require(not owned(self.app), "delete leaked containers")
        networks = docker("network", "ls", "-q", "--filter", f"label=kaien.import.app={self.app}")
        require(not networks, "delete leaked networks")
        self.app = None
        print("PASS Compose import, failed candidate isolation, replacement, signed rollback and delete")

    def stop(self):
        try:
            if self.app:
                self.api(f"/api/apps/{self.app}", method="DELETE", expected=204)
        finally:
            self.shutdown()

    def shutdown(self):
        if self.process and self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=10)
            except sp.TimeoutExpired:
                self.process.kill()
                self.process.wait()


def main():
    if len(sys.argv) != 2 or sys.argv[1] in ("-h", "--help"):
        print(__doc__)
        return
    require(sys.platform.startswith("linux") and os.environ.get("KAIEN_TEST_DISPOSABLE") == "1"
            and Path("/var/run/docker.sock").is_socket()
            and not Path("/etc/kaien/kaien.toml").exists(), "use a fresh disposable Linux VM")
    require(not docker("ps", "-aq", "--filter", "label=kaien.managed=true"),
            "use an isolated Docker daemon with no managed apps")
    for port in (8080, 7800, 18443, 13900, 18080):
        with socket.socket() as sock:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            sock.bind(("0.0.0.0", port))
    binary = str(Path(sys.argv[1]).resolve(strict=True))
    for key in list(os.environ):
        if key.startswith(("KAIEN_", "DOCKER_", "GIT_")) or key.lower().endswith("_proxy"):
            del os.environ[key]
    os.umask(0o077)
    fixture = Fixture()
    with tempfile.TemporaryDirectory(prefix="kaien-compose-") as root:
        previous = Path.cwd()
        try:
            os.chdir(root)
            Path("data/certs").mkdir(parents=True)
            command("openssl", "req", "-x509", "-nodes", "-days", "1", "-newkey", "ec",
                    "-pkeyopt", "ec_paramgen_curve:prime256v1", "-subj", "/CN=admin.test",
                    "-addext", "subjectAltName=DNS:admin.test,DNS:app.test",
                    "-keyout", "data/certs/default.key", "-out", "data/certs/default.crt")
            key = base64.b64encode(secrets.token_bytes(32)).decode()
            Path("kaien.toml").write_text(f'''domain = "admin.test"
admin_password_hash = ""
encryption_key = "{key}"
acme_email = "ops@example.test"
acme_staging = true
cli_token = "{fixture.token}"
data_dir = "{root}/data"
docker_socket = "/var/run/docker.sock"
http_port = 18080
https_port = 18443
admin_port = 13900
''')
            fixture.start(binary)
            fixture.run(binary)
        finally:
            try:
                fixture.stop()
            finally:
                os.chdir(previous)


if __name__ == "__main__":
    main()
