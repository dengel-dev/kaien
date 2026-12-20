#!/usr/bin/env python3
"""Real one-shot job acceptance on a fresh disposable Linux Docker host."""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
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


def command(*args, cwd=None, timeout=30):
    return sp.check_output(args, cwd=cwd, timeout=timeout, text=True,
                           stderr=sp.DEVNULL).strip()


def docker(*args):
    return command("docker", "--host=unix:///var/run/docker.sock", *args)


def wait_for(predicate, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        result = predicate()
        if result:
            return result
        time.sleep(0.5)
    raise RuntimeError("Timed out waiting for fixture state")


class Fixture:
    def __init__(self, path, binary, image, examples):
        self.path, self.binary, self.image = path, binary, image
        self.examples = examples
        self.proc = None
        self.ids = set()
        self.token = "kaien_cli_" + secrets.token_hex(32)
        self.open = urllib.request.build_opener(urllib.request.ProxyHandler({})).open
        self.config = path / "kaien.toml"

    def prepare(self):
        for port in (13900, 18443, 18080):
            with socket.socket() as sock:
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                sock.bind(("127.0.0.1", port))
                sock.listen()
        certs = self.path / "data" / "certs"
        certs.mkdir(parents=True)
        command("openssl", "req", "-x509", "-nodes", "-days", "1", "-newkey", "ec",
                "-pkeyopt", "ec_paramgen_curve:prime256v1", "-subj", "/CN=admin.test",
                "-addext", "subjectAltName=DNS:admin.test,IP:127.0.0.1",
                "-keyout", certs / "default.key", "-out", certs / "default.crt")
        key = base64.b64encode(secrets.token_bytes(32)).decode()
        self.config.write_text(f'''domain = "admin.test"
admin_password_hash = ""
encryption_key = "{key}"
cli_token = "{self.token}"
acme_email = "ops@example.test"
acme_staging = true
data_dir = "{self.path / 'data'}"
docker_socket = "/var/run/docker.sock"
http_port = 18080
https_port = 18443
admin_port = 13900
''')

    def start_controller(self):
        with (self.path / "controller.log").open("a") as log:
            self.proc = sp.Popen([self.binary, "start"], cwd=self.path, stdout=log, stderr=log,
                                 env={"PATH": os.environ.get("PATH", "/usr/bin:/bin"),
                                      "HOME": str(self.path), "RUST_LOG": "warn"})
        def ready():
            require(self.proc.poll() is None, "Controller exited")
            with socket.socket() as sock:
                return sock.connect_ex(("127.0.0.1", 13900)) == 0
        wait_for(ready, 25)

    def stop_controller(self):
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=10)
            except sp.TimeoutExpired:
                self.proc.kill()
                self.proc.wait(timeout=5)

    def api(self, route, payload=None, expected=200, auth=True):
        headers = {"Content-Type": "application/json"}
        if auth:
            headers["X-Kaien-CLI-Token"] = self.token
        req = urllib.request.Request("http://127.0.0.1:13900" + route,
                                     None if payload is None else json.dumps(payload).encode(),
                                     headers)
        try:
            with self.open(req, timeout=65) as response:
                status, raw = response.status, response.read()
        except urllib.error.HTTPError as error:
            status, raw = error.code, error.read()
        require(self.token.encode() not in raw, "Credential in API response")
        require(status == expected, f"Unexpected API status {status}, expected {expected}")
        return json.loads(raw) if status in (200, 201) else None

    def cli(self, *args):
        return json.loads(command(self.binary, "jobs", "--config", self.config, *args,
                                  cwd=self.path, timeout=70))

    def manifest(self, command_args, timeout=30):
        return dict(name="acceptance", image=self.image, command=command_args, secrets=[],
                    volumes=[], limits=dict(memory_mb=128, cpu_millis=500, pids=64),
                    timeout_secs=timeout, network="none")

    def plan(self, spec):
        run = self.api("/api/jobs", spec, expected=201)
        ident = str(UUID(run["id"]))
        self.ids.add(ident)
        require(run["status"] == "planned" and not self.owned(ident), "Plan executed early")
        return ident

    def owned(self, ident):
        return docker("ps", "-aq", "--no-trunc", "--filter", f"label=kaien.job={ident}").splitlines()

    def status(self, ident):
        return self.api("/api/jobs/" + ident)

    def launch(self, ident):
        return self.api("/api/jobs/" + ident + "/start", {"confirm": True})

    def terminal(self, ident, expected):
        def done():
            run = self.status(ident)
            return run if run["status"] in ("succeeded", "failed", "cancelled", "timed_out", "interrupted") else None
        run = wait_for(done, 60)
        require(run["status"] == expected, "Unexpected terminal job status")
        wait_for(lambda: not self.owned(ident), 20)
        return run

    def exercise(self):
        self.start_controller()
        self.api("/api/jobs", auth=False, expected=401)
        manifest = self.path / "job.json"
        manifest.write_text(json.dumps(self.manifest(["/bin/sh", "-c", "echo fixture-ok"])))
        self.cli("validate", manifest)
        run = self.cli("plan", manifest)
        ident = str(UUID(run["id"]))
        self.ids.add(ident)
        require(run["status"] == "planned" and not self.owned(ident), "CLI plan executed early")
        self.api("/api/jobs/" + ident + "/start", {"confirm": False}, expected=400)
        self.cli("start", ident, "--yes")
        self.api("/api/jobs/" + ident + "/start", {"confirm": True}, expected=409)
        result = self.terminal(ident, "succeeded")
        require(result["exit_code"] == 0 and "fixture-ok" in result["logs"], "Missing success evidence")
        require(self.cli("status", ident)["status"] == "succeeded", "CLI status mismatch")
        print("PASS authenticated plan, explicit confirmation, CLI, duplicate rejection and success", flush=True)

        ident = self.plan(self.manifest(["/bin/sh", "-c", "exit 7"]))
        self.launch(ident)
        require(self.terminal(ident, "failed")["exit_code"] == 7, "Wrong failure exit code")
        ident = self.plan(self.manifest(["/bin/sh", "-c", "sleep 30"]))
        self.launch(ident)
        containers = self.owned(ident)
        require(len(containers) == 1, "Missing running fixture container")
        config = json.loads(docker("inspect", containers[0]))[0]["HostConfig"]
        require(not config.get("PortBindings") and config.get("NetworkMode") == "none",
                "Job unexpectedly exposed a network port")
        self.cli("stop", ident)
        self.terminal(ident, "cancelled")
        ident = self.plan(self.manifest(["/bin/sh", "-c", "sleep 30"], timeout=5))
        self.launch(ident)
        self.terminal(ident, "timed_out")
        print("PASS nonzero exit, isolated container readback, graceful stop and timeout", flush=True)

        ident = self.plan(self.manifest(["/bin/sh", "-c", "sleep 12; echo restart-ok"], timeout=45))
        running = self.launch(ident)
        require(running["status"] == "running" and len(self.owned(ident)) == 1,
                "Restart fixture not running")
        self.stop_controller()
        require(self.owned(ident) == [running["container_id"]], "Controller stop changed the job container")
        self.start_controller()
        result = self.terminal(ident, "succeeded")
        require(result["container_id"] == running["container_id"] and result["exit_code"] == 0
                and "restart-ok" in result["logs"], "Restart did not preserve the run and result")
        print("PASS controller restart preserved exact running identity and terminal outcome", flush=True)

        for field, value in (("secrets", ["TEST_SECRET"]),
                             ("volumes", [{"name": "workspace", "mount_path": "/workspace"}])):
            spec = self.manifest(["/bin/sh", "-c", "exit 0"])
            spec[field] = value
            ident = self.plan(spec)
            self.api("/api/jobs/" + ident + "/start", {"confirm": True}, expected=422)
            require(self.status(ident)["status"] == "planned" and not self.owned(ident),
                    "Unsupported grant started a container")
        for name, image, argv in self.examples:
            spec = self.manifest(argv)
            spec.update(name=name, image=image,
                        limits=dict(memory_mb=512, cpu_millis=1000, pids=128), timeout_secs=60)
            ident = self.plan(spec)
            self.launch(ident)
            run = self.terminal(ident, "succeeded")
            outputs = []
            for line in run["logs"].splitlines():
                try:
                    outputs.append(json.loads(line))
                except ValueError:
                    continue
            require(run["exit_code"] == 0 and {"category": "bug", "text": "login error"} in outputs,
                    "Framework job output mismatch")
            print(f"PASS {name} via reviewed Kaien job with no network or secrets", flush=True)
        require(self.api("/api/apps") == [], "Job created an HTTP application")
        require(not docker("ps", "-aq", "--filter", "label=kaien.job"), "Job containers remain")
        print("PASS unsupported grants refused, no HTTP apps and owned containers removed", flush=True)

    def close(self):
        self.stop_controller()
        for ident in self.ids:
            for container in self.owned(ident):
                name = docker("inspect", "-f", "{{.Name}}", container)
                if name == "/kaien-job-" + ident:
                    docker("rm", "-f", container)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--sha256", required=True, help="Expected candidate binary SHA-256")
    parser.add_argument("--image", required=True, help="Reviewed local registry/repository@sha256:digest with /bin/sh and sleep")
    parser.add_argument("--langgraph-image", help="Exact pinned locally registered LangGraph fixture image")
    parser.add_argument("--mastra-image", help="Exact pinned locally registered Mastra fixture image")
    args = parser.parse_args()
    require(sys.platform.startswith("linux") and os.geteuid() == 0, "Use a disposable Linux host")
    require(os.getenv("KAIEN_TEST_DISPOSABLE") == "1" and not Path("/etc/kaien/kaien.toml").exists()
            and not Path("kaien.toml").exists(), "Use a fresh isolated fixture only")
    binary = args.binary.resolve(strict=True)
    require(re.fullmatch(r"[a-f0-9]{64}", args.sha256) and
            hashlib.sha256(binary.read_bytes()).hexdigest() == args.sha256, "Candidate digest mismatch")
    require(re.fullmatch(r"[^\s@]+@sha256:[a-f0-9]{64}", args.image), "Pinned image required")
    require(Path("/var/run/docker.sock").is_socket(), "Local Docker socket required")
    require(not docker("ps", "-aq"), "Refusing a nonempty Docker host")
    docker("image", "inspect", args.image)  # Local inspection only, never pull.
    examples = []
    payload = '{"text":"Login ERROR"}'
    for name, image, command_args in (
        ("langgraph-example", args.langgraph_image, ["/usr/local/bin/python", "/app/main.py", payload]),
        ("mastra-example", args.mastra_image, ["/usr/local/bin/node", "/app/dist/main.js", payload]),
    ):
        if image:
            require(re.fullmatch(r"[^\s@]+@sha256:[a-f0-9]{64}", image), "Pinned example image required")
            docker("image", "inspect", image)
            examples.append((name, image, command_args))
    os.umask(0o077)
    with tempfile.TemporaryDirectory() as tmp:
        fixture = Fixture(Path(tmp), binary, args.image, examples)
        try:
            fixture.prepare()
            fixture.exercise()
        finally:
            fixture.close()


if __name__ == "__main__":
    try:
        main()
    except RuntimeError as error:
        print(f"FAIL acceptance: {error}", file=sys.stderr)
        sys.exit(1)
    except (OSError, sp.SubprocessError, ValueError) as error:
        print(f"FAIL acceptance: {type(error).__name__}", file=sys.stderr)
        sys.exit(1)
