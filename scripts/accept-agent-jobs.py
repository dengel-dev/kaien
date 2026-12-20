#!/usr/bin/env python3
"""Agent job, schedule and worker acceptance on a disposable Linux Docker host."""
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
    def __init__(self, path, binary, image, examples, volume_image=None):
        self.path, self.binary, self.image = path, binary, image
        self.examples = examples
        self.volume_image = volume_image
        self.queue_image = None
        self.proc = None
        self.ids = set()
        self.volumes = {}
        self.schedules = set()
        self.workers = set()
        self.secret_values = set()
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

    def api(self, route, payload=None, expected=200, auth=True, method=None):
        headers = {"Content-Type": "application/json"}
        if auth:
            headers["X-Kaien-CLI-Token"] = self.token
        req = urllib.request.Request("http://127.0.0.1:13900" + route,
                                     None if payload is None else json.dumps(payload).encode(),
                                     headers, method=method)
        try:
            with self.open(req, timeout=65) as response:
                status, raw = response.status, response.read()
        except urllib.error.HTTPError as error:
            status, raw = error.code, error.read()
        require(self.token.encode() not in raw and all(v.encode() not in raw for v in self.secret_values),
                "Credential in API response")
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

        self.exercise_secrets()
        if self.volume_image:
            self.exercise_volume()
        self.exercise_schedules()
        self.exercise_workers()
        if self.queue_image:
            self.exercise_queue(self.queue_image)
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
        print("PASS no HTTP apps and owned containers removed", flush=True)

    def exercise_secrets(self):
        values = ["fixture-" + secrets.token_hex(24) for _ in range(2)]
        self.secret_values.update(values)
        route = "/api/job-secrets/acceptance/TEST_SECRET"
        spec = self.manifest(["/bin/sh", "-c",
            'sleep 8; printf "!"; printf %s "$TEST_SECRET" | sha256sum; printf "%s\n" "$TEST_SECRET"'], timeout=40)
        spec["secrets"] = ["TEST_SECRET"]
        ident = self.plan(spec)
        self.api("/api/job-secrets/other/TEST_SECRET", {"value": values[0]}, expected=204)
        self.api(f"/api/jobs/{ident}/start", {"confirm": True}, expected=409)
        require(self.status(ident)["status"] == "planned" and not self.owned(ident),
                "Missing secret claimed a job")
        self.api(route, {"value": values[0]}, expected=204)
        require(self.api("/api/job-secrets/acceptance") == ["TEST_SECRET"], "Secret listing mismatch")
        running = self.launch(ident)
        self.api(route, {"value": values[1]}, expected=204)
        self.stop_controller()
        self.start_controller()
        result = self.terminal(ident, "succeeded")
        digest = hashlib.sha256(values[0].encode()).hexdigest()
        require(result["container_id"] == running["container_id"] and digest in result["logs"]
                and "[redacted]" in result["logs"], "Secret snapshot or redaction mismatch")
        second = self.plan(spec)
        self.launch(second)
        result = self.terminal(second, "succeeded")
        require(hashlib.sha256(values[1].encode()).hexdigest() in result["logs"], "Rotation not applied")
        for path in (route, "/api/job-secrets/other/TEST_SECRET"):
            self.api(path, expected=204, method="DELETE")
        print("PASS scoped missing secret, rotation, snapshot across restart and redaction", flush=True)

    def exercise_volume(self):
        job = "acceptance-volume"
        logical = "work"
        name = f"kaien-job-{len(job)}-{job}-{logical}"
        self.volumes[name] = (job, logical)
        def spec(script, readonly):
            value = self.manifest(["/bin/sh", "-c", script])
            value.update(name=job, image=self.volume_image,
                         volumes=[dict(name=logical, mount_path="/work", read_only=readonly)])
            return value
        ident = self.plan(spec("echo retained > /work/fixture", False))
        self.launch(ident)
        self.terminal(ident, "succeeded")
        volume = json.loads(docker("volume", "inspect", name))[0]
        labels = volume.get("Labels") or {}
        require(volume["Driver"] == "local" and not volume.get("Options")
                and labels.get("kaien.job-name") == job and labels.get("kaien.volume-name") == logical,
                "Volume ownership mismatch")
        ident = self.plan(spec('cat /work/fixture; if echo forbidden > /work/other 2>/dev/null; then exit 1; fi', True))
        self.launch(ident)
        result = self.terminal(ident, "succeeded")
        require("retained" in result["logs"], "Volume content was not retained")
        print("PASS named volume ownership, persistence and read-only reuse", flush=True)

    def exercise_schedules(self):
        # Four blocked workers must not consume every dispatch slot forever.
        blocked = []
        for number in range(4):
            job = self.manifest(["/bin/sh", "-c", "exit 0"])
            job.update(name=f"acceptance-blocked-{number}", secrets=["ABSENT_VALUE"])
            worker = self.api("/api/job-workers", dict(job=job, restart_limit=0,
                restart_backoff_secs=1), expected=201)
            ident = str(UUID(worker["id"]))
            self.workers.add(ident)
            route = "/api/job-workers/" + ident
            self.api(route + "/enable", dict(enabled=True, confirm=True,
                expected_generation=worker["generation"]))
            blocked.append(route)
        for route in blocked:
            worker = wait_for(lambda: (w if (w := self.api(route))["current_run_id"] else None), 30)
            ident = str(UUID(worker["current_run_id"]))
            self.ids.add(ident)
            require(self.status(ident)["status"] == "planned" and not self.owned(ident),
                    "Blocked worker started without its declared secret")
        specs = [("acceptance-schedule", self.manifest(["/bin/sh", "-c", "echo scheduled-ok"]))]
        for name, image, argv in self.examples:
            job = self.manifest(argv, timeout=60)
            job.update(name=name, image=image, limits=dict(memory_mb=512, cpu_millis=1000, pids=128))
            specs.append((name, job))
        retry_job = self.manifest(["/bin/sh", "-c", "exit 7"])
        retry_job["name"] = "acceptance-retry"
        retry = self.api("/api/job-schedules", dict(name="retry", job=retry_job,
            cadence=dict(kind="interval", seconds=60), missed="skip", overlap="skip",
            retry_limit=1, retry_backoff_secs=10), expected=201)
        retry_id = str(UUID(retry["id"]))
        self.schedules.add(retry_id)
        retry_route = "/api/job-schedules/" + retry_id
        self.api(retry_route + "/enable", dict(enabled=True, confirm=True))
        routes = []
        for name, job in specs:
            schedule = self.api("/api/job-schedules", dict(name=name, job=job,
                cadence=dict(kind="interval", seconds=60), missed="skip", overlap="skip",
                retry_limit=0, retry_backoff_secs=10), expected=201)
            ident = str(UUID(schedule["id"]))
            self.schedules.add(ident)
            route = "/api/job-schedules/" + ident
            self.api(route + "/enable", dict(enabled=True, confirm=False), expected=400)
            self.api(route + "/enable", dict(enabled=True, confirm=True))
            routes.append(route)
        for route in routes:
            schedule = wait_for(lambda: (s if (s := self.api(route))["last_job_run_id"] else None), 90)
            ident = str(UUID(schedule["last_job_run_id"]))
            self.ids.add(ident)
            result = self.terminal(ident, "succeeded")
            if schedule["spec"]["name"] == "acceptance-schedule":
                require("scheduled-ok" in result["logs"], "Scheduled output missing")
            else:
                outputs = []
                for line in result["logs"].splitlines():
                    try:
                        outputs.append(json.loads(line))
                    except ValueError:
                        pass
                require({"category": "bug", "text": "login error"} in outputs, "Scheduled framework output mismatch")
            self.api(route + "/enable", dict(enabled=False, confirm=True))
        def retried():
            runs = [r for r in self.api("/api/jobs") if r["spec"]["name"] == "acceptance-retry"]
            return runs if len(runs) >= 2 and all(r["status"] == "failed" for r in runs) else None
        attempts = wait_for(retried, 40)
        require(len(attempts) == 2 and all(r["exit_code"] == 7 for r in attempts),
                "Scheduled retry bound or exit code mismatch")
        self.ids.update(str(UUID(r["id"])) for r in attempts)
        self.api(retry_route + "/enable", dict(enabled=False, confirm=True))
        for route in blocked:
            worker = self.api(route)
            self.api(route + "/enable", dict(enabled=False, confirm=True,
                expected_generation=worker["generation"]))
            wait_for(lambda: self.api(route)["current_run_id"] is None, 25)
        print("PASS confirmed interval dispatch despite blocked workers, bounded retry and pause, including supplied framework images", flush=True)

    def exercise_workers(self):
        def create(name, script, limit):
            job = self.manifest(["/bin/sh", "-c", script], timeout=5)
            job["name"] = name
            worker = self.api("/api/job-workers", dict(job=job, restart_limit=limit,
                restart_backoff_secs=1), expected=201)
            ident = str(UUID(worker["id"]))
            self.workers.add(ident)
            route = "/api/job-workers/" + ident
            self.api(route + "/enable", dict(enabled=True, confirm=False,
                     expected_generation=worker["generation"]), expected=400)
            worker = self.api(route + "/enable", dict(enabled=True, confirm=True,
                              expected_generation=worker["generation"]))
            return route, worker
        route, _ = create("acceptance-worker", "echo worker-started; sleep 180", 0)
        def running(route, exclude=None):
            worker = self.api(route)
            ident = worker["current_run_id"]
            if ident and ident != exclude:
                self.ids.add(str(UUID(ident)))
                run = self.status(ident)
                if run["status"] == "running" and worker["last_heartbeat_at"]:
                    return worker
            return None
        worker = wait_for(lambda: running(route), 40)
        original = worker["current_run_id"]
        container = self.status(original)["container_id"]
        time.sleep(8)
        require(self.status(original)["status"] == "running", "Worker hit one-shot timeout")
        self.stop_controller()
        require(self.owned(original) == [container], "Worker container changed during restart")
        self.start_controller()
        worker = wait_for(lambda: running(route), 40)
        require(worker["current_run_id"] == original, "Worker identity changed on restart")
        replacement = json.loads(json.dumps(worker["spec"]))
        replacement["job"]["command"] = ["/bin/sh", "-c", "echo replacement; sleep 180"]
        self.api(route + "/update", dict(spec=replacement, confirm=True, expected_generation=-1), expected=409)
        self.api(route + "/update", dict(spec=replacement, confirm=True, expected_generation=worker["generation"]))
        worker = wait_for(lambda: running(route, original), 40)
        replaced = worker["current_run_id"]
        require(not self.owned(original), "Replacement overlapped previous container")
        self.api(route + "/rollback", dict(confirm=True, expected_generation=worker["generation"]))
        worker = wait_for(lambda: running(route, replaced), 40)
        require(not self.owned(replaced), "Rollback overlapped previous container")
        self.api(route + "/enable", dict(enabled=False, confirm=True, expected_generation=worker["generation"]))
        wait_for(lambda: self.api(route)["current_run_id"] is None, 40)
        crash_route, _ = create("acceptance-crash", "sleep 8; exit 7", 1)
        def exhausted():
            worker = self.api(crash_route)
            if worker["current_run_id"]:
                self.ids.add(str(UUID(worker["current_run_id"])))
            return worker if not worker["enabled"] and worker["restart_count"] == 1 else None
        wait_for(exhausted, 90)
        print("PASS persistent worker heartbeat, restart identity, replacement, rollback, stop and bounded crash restart", flush=True)

    def exercise_queue(self, image):
        job_name = "acceptance-queue"
        volume = f"kaien-job-{len(job_name)}-{job_name}-work"
        self.volumes[volume] = (job_name, "work")
        def job(action, *args, readonly=False):
            spec = self.manifest(["/usr/local/bin/python", "/app/queue.py", action, *args], timeout=30)
            spec.update(name=job_name, image=image,
                        volumes=[dict(name="work", mount_path="/work", read_only=readonly)])
            return spec
        def once(spec):
            ident = self.plan(spec)
            self.launch(ident)
            return self.terminal(ident, "succeeded")
        def enqueue(items):
            once(job("enqueue", json.dumps(items, separators=(",", ":"))))
        def audit():
            return json.loads(once(job("audit", readonly=True))["logs"].strip())
        items = [dict(id=f"item-{n}", payload={"number": n}) for n in range(1, 7)]
        enqueue(items[:3])
        spec = dict(job=job("consume", "--crash-once"), restart_limit=1, restart_backoff_secs=1)
        worker = self.api("/api/job-workers", spec, expected=201)
        ident = str(UUID(worker["id"]))
        self.workers.add(ident)
        route = "/api/job-workers/" + ident
        worker = self.api(route + "/enable", dict(enabled=True, confirm=True,
                          expected_generation=worker["generation"]))
        def crashed():
            current = self.api(route)
            return current if current["restart_count"] >= 1 else None
        failed = wait_for(crashed, 60)
        recovery_start = time.monotonic()
        def recovered():
            current = self.api(route)
            run_id = current["current_run_id"]
            if run_id:
                self.ids.add(str(UUID(run_id)))
                if current["last_heartbeat_at"] and self.status(run_id)["status"] == "running":
                    return current
            return None
        worker = wait_for(recovered, 60)
        recovery_seconds = time.monotonic() - recovery_start
        require(failed["restart_count"] == 1, "Queue exceeded restart bound")
        def accounted(count):
            value = audit()
            return value if len(value["results"]) == count else None
        first = wait_for(lambda: accounted(3), 40)
        require(first["crashed"] and first["valid"], "Queue crash recovery failed")
        old_run = worker["current_run_id"]
        replacement = json.loads(json.dumps(spec))
        replacement["job"]["command"] = ["/usr/local/bin/python", "/app/queue.py", "consume"]
        self.api(route + "/update", dict(spec=replacement, confirm=True,
                 expected_generation=worker["generation"]))
        def replacement_running(previous):
            current = recovered()
            return current if current and current["current_run_id"] != previous else None
        worker = wait_for(lambda: replacement_running(old_run), 60)
        require(not self.owned(old_run), "Queue replacement overlapped old consumer")
        enqueue(items[3:5])
        wait_for(lambda: accounted(5), 40)
        replaced = worker["current_run_id"]
        self.api(route + "/rollback", dict(confirm=True, expected_generation=worker["generation"]))
        worker = wait_for(lambda: replacement_running(replaced), 60)
        require(not self.owned(replaced), "Queue rollback overlapped old consumer")
        enqueue(items[5:])
        wait_for(lambda: accounted(6), 40)
        # Re-submit an identical item to exercise idempotency.
        enqueue(items[:1])
        self.api(route + "/enable", dict(enabled=False, confirm=True,
                 expected_generation=worker["generation"]))
        wait_for(lambda: self.api(route)["current_run_id"] is None, 40)
        final = audit()
        expected = {item["id"]: dict(id=item["id"], sha256=hashlib.sha256(
            json.dumps(item["payload"], sort_keys=True, separators=(",", ":")).encode()).hexdigest())
                    for item in items}
        require(final["valid"] and final["crashed"] and final["items"] == sorted(expected)
                and final["results"] == expected, "Queue accounting mismatch")
        print(f"PASS queue: 6/6 exact results, crash/restart/replacement/rollback; "
              f"observed recovery {recovery_seconds:.2f}s", flush=True)

    def close(self):
        if self.proc and self.proc.poll() is None:
            for ident in self.schedules:
                try:
                    self.api(f"/api/job-schedules/{ident}/enable", {"enabled": False, "confirm": True})
                except (RuntimeError, OSError):
                    pass
            for ident in self.workers:
                try:
                    route = f"/api/job-workers/{ident}"
                    worker = self.api(route)
                    self.api(route + "/enable", {"enabled": False, "confirm": True,
                             "expected_generation": worker["generation"]})
                except (RuntimeError, OSError):
                    pass
        # Collect automatically created run IDs before stopping the supervisor.
        if self.proc and self.proc.poll() is None:
            try:
                for run in self.api("/api/jobs"):
                    if run["spec"]["name"].startswith("acceptance") or run["spec"]["name"] in {e[0] for e in self.examples}:
                        self.ids.add(str(UUID(run["id"])))
                wait_for(lambda: all(self.api(f"/api/job-workers/{i}")["current_run_id"] is None
                                     for i in self.workers), 40)
            except (RuntimeError, OSError):
                # Cleanup must still remove the exact fixture containers.
                pass
            finally:
                self.stop_controller()
        else:
            self.stop_controller()
        for ident in self.ids:
            for container in self.owned(ident):
                name = docker("inspect", "-f", "{{.Name}}", container)
                if name == "/kaien-job-" + ident:
                    docker("rm", "-f", container)
        for name, (job, logical) in self.volumes.items():
            try:
                volume = json.loads(docker("volume", "inspect", name))[0]
            except sp.CalledProcessError:
                continue
            labels = volume.get("Labels") or {}
            if (volume["Name"] == name and volume["Driver"] == "local"
                    and not volume.get("Options") and labels.get("kaien.job-name") == job
                    and labels.get("kaien.volume-name") == logical):
                docker("volume", "rm", name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--sha256", required=True, help="Expected candidate binary SHA-256")
    parser.add_argument("--image", required=True, help="Reviewed local registry/repository@sha256:digest with /bin/sh, sleep and sha256sum")
    parser.add_argument("--queue-image", help="Pinned local queue-worker fixture image")
    parser.add_argument("--volume-image", help="Pinned local image with /bin/sh and /work owned by UID 65534")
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
    if args.queue_image:
        require(re.fullmatch(r"[^\s@]+@sha256:[a-f0-9]{64}", args.queue_image), "Pinned queue image required")
        docker("image", "inspect", args.queue_image)
    if args.volume_image:
        require(re.fullmatch(r"[^\s@]+@sha256:[a-f0-9]{64}", args.volume_image), "Pinned volume image required")
        docker("image", "inspect", args.volume_image)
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
        fixture = Fixture(Path(tmp), binary, args.image, examples, args.volume_image)
        fixture.queue_image = args.queue_image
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
