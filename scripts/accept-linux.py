#!/usr/bin/env python3
"""Exercise real Git builds, Docker, the Linux proxy and signed rollback on a disposable VM."""
import argparse
import base64
import json
import os
from pathlib import Path
import secrets
import shutil
import socket
import subprocess as sp
import sys
import tempfile
import threading
import time
import urllib.request
from uuid import UUID


SCRIPTS = Path(__file__).resolve().parent


def require(result, reason):
    if not result:
        raise RuntimeError(reason)


def command(*args, cwd=None, timeout=30):
    return sp.run(args, cwd=cwd, check=True, stdout=sp.PIPE, text=True,
                  timeout=timeout).stdout.strip()


def docker(*args):
    return command("docker", "--host=unix:///var/run/docker.sock", *args)


def serving(host="app.test"):
    return command("curl", "--silent", "--fail", "--noproxy", "*", "--max-time", "3",
                   "--resolve", f"{host}:18443:127.0.0.1", "--cacert", "data/certs/default.crt",
                   f"https://{host}:18443/")


def require_routes(version):
    for host in ("app.test", "alias.test"):
        require(serving(host) == version, f"{host} did not serve {version}")


def sample(done, samples, errors, latencies):
    while not done.is_set():
        try:
            start = time.monotonic()
            samples.append(serving())
            latencies.append((time.monotonic() - start) * 1000)
        except (sp.SubprocessError, OSError):
            errors.append(time.monotonic())
        done.wait(0.1)


def revision(repo, name):
    (repo / "index.html").write_text(name + "\n")
    (repo / "Dockerfile").write_text(
        "FROM busybox:1.37\nWORKDIR /www\nCOPY index.html .\n"
        + ("" if name == "bad" else "COPY index.html health\n")
        + 'CMD ["sh","-c","echo $CHECK > env && exec httpd -f -p 8000 -h /www"]\n')
    command("git", "add", "Dockerfile", "index.html", cwd=repo)
    command("git", "-c", "user.email=fixture@example.test", "-c", "user.name=Fixture",
            "-c", "commit.gpgsign=false", "commit", "-qm", name, cwd=repo)
    return command("git", "rev-parse", "HEAD", cwd=repo)


def containers(app):
    return docker("ps", "--all", "--quiet", "--no-trunc", "--filter",
                  f"label=kaien.app={app}").splitlines()


class Harness:
    def __init__(self, binary):
        self.binary = binary
        self.process = None
        self.ids = {}
        self.token = "kaien_cli_" + secrets.token_hex(16)

    def cli(self, *args):
        return json.loads(command(self.binary, "apps", *args))

    def start(self):
        with open("controller.log", "a") as log:
            self.process = sp.Popen([self.binary, "start"], stdout=log, stderr=log)
        for _ in range(60):
            require(self.process.poll() is None, "controller exited during startup")
            try:
                require("_app/" in serving("admin.test"), "missing embedded Web UI")
                require(isinstance(self.cli("list"), list), "admin API failed")
                return
            except sp.CalledProcessError:
                time.sleep(0.25)
        raise RuntimeError("HTTPS did not come up")

    def stop(self):
        if self.process and self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=8)
            except sp.TimeoutExpired:
                self.process.kill()
                self.process.wait(timeout=5)

    def create(self, name, source, port, path):
        domain = "app.test,alias.test" if name == "app" else name+".test"
        manifest = {"name": name, "domain": domain, "source": source, "port": port,
                    "health_check": {"path": path, "retries": 4,
                                     "interval_secs": 1, "timeout_secs": 2}}
        Path("app.json").write_text(json.dumps(manifest))
        self.ids[name] = str(UUID(self.cli("create", "app.json")["id"]))

    def deploy(self, action="deploy", name="app", expected="Success", commit=None,
               expected_error="Health check failed"):
        op = str(UUID(self.cli(action, name)["deployment_id"]))
        print(f"Waiting for {name} {action} {op}", flush=True)
        deadline = time.monotonic() + 180
        while time.monotonic() < deadline:
            logs = self.cli("deployments", name)
            log = next((x for x in logs if x["id"] == op), None)
            if log and log["status"] in ("Success", "Failed"):
                break
            time.sleep(0.5)
        else:
            raise RuntimeError("deployment timed out")
        receipt = next((x for x in self.cli("receipts", name) if x["id"] == op), None)
        if log["status"] == "Failed":
            url = f"http://127.0.0.1:13900/api/apps/{self.ids[name]}/deployments/{op}"
            req = urllib.request.Request(url, headers={"X-Kaien-CLI-Token": self.token})
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
            with opener.open(req, timeout=5) as response:
                detail = json.load(response)["log"]
            require(expected == "Failed" and expected_error in detail,
                    f"unexpected deploy failure: {detail[-700:]}")
            require(receipt is None, "failed deploy has a success receipt")
            return
        require(log["status"] == expected, "unexpected candidate was promoted")
        require(receipt, "missing receipt")
        require(self.cli("verify-receipt", name, op)["verified"] is True, "bad signature")
        return self.check_revision(name, log, receipt, commit)

    def check_revision(self, name, log, receipt, commit):
        if commit:
            require(receipt["commit"] == commit, "receipt commit mismatch")
        current = containers(self.ids[name])
        require(len(current) == 1 and current == log["new_containers"],
                "unexpected containers after deploy")
        policy = docker("inspect", "--format", "{{.HostConfig.RestartPolicy.Name}}", current[0])
        require(policy == "unless-stopped", "promoted revision will not restart correctly")
        image = docker("inspect", "--format", "{{.Image}}", current[0])
        require(receipt["image_digest"] == image, "running image differs from receipt")
        print(f"Verified {receipt['id']} {image}", flush=True)
        return image

    def check_docker_init(self):
        """Compare drained Python replacements with and without Docker init."""
        fixture = Path("python-app")
        fixture.mkdir()
        for file in ("Dockerfile", "revision", "commit", "app.py"):
            shutil.copyfile(SCRIPTS / "benchmarks/real/usability" / file, fixture / file)
        prefix = "kaien-init-" + secrets.token_hex(8)
        tags = []
        try:
            for revision in ("first", "second"):
                (fixture / "revision").write_text(revision)
                tag = f"{prefix}:{revision}"
                command("docker", "--host=unix:///var/run/docker.sock", "build",
                        "-t", tag, str(fixture), timeout=180)
                tags.append(tag)
            self.start()
            docker("tag", tags[0], prefix + ":current")
            tags.append(prefix + ":current")
            for name in ("app", "local"):
                self.create(name, {"type": "Image", "image": "local://" + prefix,
                                   "tag": "current"}, 80, "/health")
                self.deploy(name=name)
            for name, revision in (("app", "second"), ("local", "second"),
                                   ("local", "first"), ("app", "first")):
                old, = containers(self.ids[name])
                init = json.loads(docker("inspect", "-f", "{{json .HostConfig.Init}}", old))
                require(init is True if name == "local" else init in (None, False),
                        "unexpected init setting, use a default Docker daemon")
                tag = f"{prefix}:{revision}"
                docker("tag", tag, prefix + ":current")
                expected = docker("image", "inspect", "-f", "{{.Id}}", tag)
                since = str(int(time.time()) - 1)
                start = time.monotonic()
                image = self.deploy(name=name)
                elapsed = time.monotonic() - start
                require(image == expected and old not in containers(self.ids[name]),
                        "replacement did not retire the previous container")
                require(json.loads(serving(name + ".test"))["revision"] == revision,
                        "wrong revision over HTTPS")
                events = [json.loads(line) for line in docker(
                    "events", "--since", since, "--until", str(int(time.time()) + 1),
                    "--filter", "container=" + old, "--format", "{{json .}}").splitlines()]
                term, = [e for e in events if e["Action"] == "kill"
                         and e["Actor"]["Attributes"].get("signal") == "15"]
                died, = [e for e in events if e["Action"] == "die"]
                exit_code = int(died["Actor"]["Attributes"]["exitCode"])
                require(exit_code == (143 if init else 137), "unexpected shutdown path")
                print(json.dumps({"init": bool(init), "revision": revision,
                                  "exit_code": exit_code, "deploy_verify_s": elapsed,
                                  "term_to_exit_s": (died["timeNano"] - term["timeNano"]) / 1e9}),
                      flush=True)
        finally:
            self.cleanup()
            for tag in tags:
                docker("image", "rm", tag)

    def check_image_source(self, image):
        # A cached tag can outlive its registry. An unreachable registry must
        # fail the deploy unless the user explicitly requested a local image.
        name = f"127.0.0.1:1/kaien-{self.ids['app']}"
        docker("tag", image, name + ":cached")
        try:
            self.create("stale", {"type": "Image", "image": name, "tag": "cached"}, 8000, "/health")
            self.deploy(name="stale", expected="Failed", expected_error="Refusing a cached mutable tag")
            require(not containers(self.ids["stale"]), "stale deployment started a container")
            self.create("local", {"type": "Image", "image": "local://" + name, "tag": "cached"},
                        8000, "/health")
            require(self.deploy(name="local") == image, "local image ID mismatch")
            require(serving("local.test") == "v1", "local image did not serve")
            command(self.binary, "apps", "stop", "local")
            require(not containers(self.ids["local"]), "stopped container still exists")
        finally:
            docker("image", "rm", name + ":cached")
        print("PASS stale tag rejected, explicit local image served and stopped", flush=True)

    def check_concurrent(self, repo):
        commit = revision(repo, "v3")
        queued = {self.cli(action, "app")["deployment_id"] for action in ("restart", "deploy")}
        require(len(queued) == 2, "duplicate operation ID")
        deadline = time.monotonic() + 180
        while time.monotonic() < deadline:
            logs = [x for x in self.cli("deployments", "app") if x["id"] in queued]
            require(not any(x["status"] == "Failed" for x in logs), "parallel request failed")
            if len(logs) == 2 and all(x["status"] == "Success" for x in logs):
                break
            time.sleep(0.5)
        else:
            raise RuntimeError("concurrent deployments timed out")
        newest, older = sorted(logs, key=lambda x: x["started_at"], reverse=True)
        require(newest["old_containers"] == older["new_containers"] and
                containers(self.ids["app"]) == newest["new_containers"],
                "concurrent requests did not serialize or leaked old containers")
        receipts = [x for x in self.cli("receipts", "app") if x["id"] in queued]
        require(len(receipts) == 2 and all(x["commit"] == commit for x in receipts),
                "missing or stale concurrent receipts")
        for op in queued:
            require(self.cli("verify-receipt", "app", op)["verified"], "invalid receipt")
        require(serving() == "v3", "concurrent app is not serving")
        print("PASS concurrent restart and deployment", flush=True)

    def recover(self):
        require(os.geteuid() == 0, "the backup drill requires root on this disposable VM")
        root = Path.cwd()
        env = dict(os.environ, KAIEN_BIN=str(self.binary), KAIEN_ETC=str(root),
                   KAIEN_VAR=str(root / "data"), KAIEN_BACKUP_DIR=str(root / "backup"),
                   KAIEN_BACKUP_PASSPHRASE_FILE=str(root / "backup.passphrase"),
                   GNUPGHOME=str(root / "gpg"))
        Path("gpg").mkdir(mode=0o700)
        sp.run(["bash", SCRIPTS / "kaien-backup.sh"], env=env, check=True, timeout=90)
        sp.run(["bash", SCRIPTS / "kaien-restore-drill.sh", "--extract-to", "restored"],
               env=env, check=True, timeout=90)
        self.stop()
        # Only the validated, freshly extracted state can be read after restart.
        Path("data").rename("before-restore")
        Path("kaien.toml").rename("before-restore.toml")
        Path("restored/etc/kaien.toml").rename("kaien.toml")
        Path("restored/var").rename("data")
        self.start()
        require(serving() == "v1", "restored route missing")
        print("PASS encrypted controller backup restored and serving", flush=True)

    def execute(self, registry, backup):
        start = time.monotonic()
        repo = Path.cwd() / "repo"
        command("git", "init", "-q", "--initial-branch=main", repo)
        first = revision(repo, "v1")
        self.start()
        check = sp.run([self.binary, "doctor"], capture_output=True, text=True, timeout=30,
                       env=dict(os.environ, SSL_CERT_FILE=str(Path("data/certs/default.crt").resolve())))
        require(check.returncode != 0 and "FAIL  Production ACME selected" in check.stdout and
                "PASS  Admin listener is loopback-only" in check.stdout and
                "PASS  Locally served admin HTTPS certificate and health" in check.stdout and
                "PASS  Admin host with appended suffix is unroutable" in check.stdout,
                "Unexpected doctor results: " + check.stdout)
        print("PASS doctor detects staging and checks exact-host routing", flush=True)
        self.create("app", {"type": "Git", "url": repo.as_uri(), "branch": "main"}, 8000, "/health")
        command(self.binary, "env", "set", "app", "CHECK=fixture-applied")
        image_one = self.deploy(commit=first)
        require_routes("v1")
        print(f"First local HTTPS response in {time.monotonic()-start:.1f}s", flush=True)
        require(command("curl", "--noproxy", "*", "--max-time", "3", "-fsS",
                        "--resolve", "app.test:18443:127.0.0.1", "--cacert", "data/certs/default.crt",
                        "https://app.test:18443/env") == "fixture-applied", "env missing")
        samples, errors, latencies = [], [], []
        done = threading.Event()
        thread = threading.Thread(target=sample, args=(done, samples, errors, latencies))
        thread.start()
        try:
            second = revision(repo, "v2")
            image_two = self.deploy(commit=second)
            require(image_one != image_two and serving() == "v2", "v2 never served")
            require_routes("v2")
            revision(repo, "bad")
            self.deploy(expected="Failed")
            require(serving() == "v2" and len(containers(self.ids["app"])) == 1,
                    "bad deployment disrupted v2 or leaked a container")
            require_routes("v2")
            require(self.deploy("rollback") == image_one and serving() == "v1",
                    "rollback did not restore v1")
            require_routes("v1")
            command(self.binary, "routes", "reload")
            require_routes("v1")
        finally:
            done.set()
            thread.join()
            print(f"HTTPS samples={len(samples)} errors={len(errors)}", flush=True)
        require(not errors and set(samples) == {"v1", "v2"}, "HTTPS continuity failed")
        latencies.sort()
        print(f"HTTPS curl latency p95={latencies[int(len(latencies)*0.95)]:.1f}ms "
              f"max={max(latencies):.1f}ms", flush=True)
        self.stop()
        self.start()
        require(serving() == "v1", "route did not survive controller restart")
        if backup:
            self.recover()
        else:
            print("SKIP encrypted restore (pass --backup)")
        receipts = self.cli("receipts", "app")
        require(len(receipts) == 3, "missing receipt after restart or restore")
        for receipt in receipts:
            require(self.cli("verify-receipt", "app", receipt["id"])["verified"],
                    "receipt verification failed after restart")
        self.check_image_source(image_one)
        self.check_concurrent(repo)
        if registry:
            self.create("registry", {"type": "Image", "image": "nginx", "tag": "alpine"}, 80, "/")
            self.deploy(name="registry")
            require("Welcome to nginx!" in serving("registry.test"), "registry image did not serve")
            command(self.binary, "apps", "delete", "registry", "--yes")
            require(not containers(self.ids["registry"]), "deleted container still exists")
            print("PASS registry image deployed and deleted", flush=True)
        else:
            print("SKIP registry image (pass --registry)")

    def check_placement(self):
        # Reuse the isolated registry from the audit fixture. No customer DNS,
        # cloud provider, hosted account or external registry participates.
        import runpy
        import urllib.error
        registry = runpy.run_path(str(SCRIPTS / "accept-audit.py"))["registry"]
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

        def api(action, body, expected):
            req = urllib.request.Request(
                "http://127.0.0.1:13900/api/placement/" + action, data=json.dumps(body).encode(),
                headers={"Content-Type": "application/json", "X-Kaien-CLI-Token": self.token})
            try:
                with opener.open(req, timeout=10) as response:
                    require(response.status == expected, f"incorrect {action} status")
                    return json.load(response)
            except urllib.error.HTTPError as error:
                if error.code != expected:
                    raise RuntimeError(f"{action} failed {error.code}: {error.read()[:300]!r}") from error
                return None

        self.start()
        with registry() as repo:
            docker("push", repo + ":v1")
            plan = {
                "app": {"name": "local", "domain": "local.test,alias.test",
                        "image": repo, "tag": "v1", "port": 8000},
                "currency": "EUR",
                "demand": {"memory_mb": 64, "disk_gb": 1, "cpu_percent": 1,
                           "region": "DE", "architecture": {"aarch64": "arm64", "x86_64": "amd64"}[os.uname().machine]},
                "offers": [{"id": "local", "region": "de", "base": 690, "extra": 0, "traffic": 0}]
            }
            deadline = time.monotonic() + 100
            while True:
                result = api("preview", plan, 200)
                if result["review"]:
                    break
                require(time.monotonic() < deadline, f"no placement: {result['hosts']}")
                time.sleep(2)
            require(not self.cli("list"), "preview mutated inventory")
            require(result["recommended"] == "local" and result["hosts"][0]["added"] == 0
                    and result["hosts"][0]["total"] == 690, "placement price mismatch")
            approval = {"review": result["review"]}
            deployed = api("deploy", approval, 202)
            self.ids["local"] = str(UUID(deployed["app_id"]))
            api("deploy", approval, 409)
            op = deployed["deployment_id"]
            deadline = time.monotonic() + 120
            while time.monotonic() < deadline:
                log = next((x for x in self.cli("deployments", "local") if x["id"] == op), None)
                if log and log["status"] in ("Success", "Failed"):
                    break
                time.sleep(0.5)
            require(log and log["status"] == "Success", "reviewed image failed")
            require(self.cli("verify-receipt", "local", op)["verified"], "bad placement receipt")
            for host in ("local.test", "alias.test"):
                require(serving(host) == "v1", f"placement not serving at {host}")
            command(self.binary, "apps", "stop", "local")
            require(not containers(self.ids["local"]), "stopped placement container still exists")
            print("PASS reviewed placement, one-use approval, signed receipt and both HTTPS routes")

    def cleanup(self):
        self.stop()
        for app in self.ids.values():
            for container in containers(app):
                docker("rm", "--force", container)
        # One fixture app may have used another fixture's local image.
        for app in self.ids.values():
            for tag in docker("image", "ls", "--format", "{{.Repository}}:{{.Tag}}",
                              "--filter", f"reference=kaien-{app}:*").splitlines():
                if tag.startswith(f"kaien-{app}:"):
                    docker("image", "rm", tag)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--registry", action="store_true", help="also deploy nginx:alpine")
    parser.add_argument("--backup", action="store_true", help="also restore an encrypted controller backup")
    parser.add_argument("--docker-init-only", action="store_true",
                        help="compare shutdown of the Python fixture on a default Docker daemon")
    parser.add_argument("--placement-only", action="store_true",
                        help="exercise the placement API with docker-registry installed")
    args = parser.parse_args()
    if args.placement_only and (args.registry or args.backup or args.docker_init_only):
        parser.error("--placement-only must run separately")
    if args.docker_init_only and (args.registry or args.backup):
        parser.error("--docker-init-only must run separately")
    require(sys.platform.startswith("linux") and Path("/var/run/docker.sock").is_socket(),
            "run inside a disposable Linux VM with Docker")
    require(not Path("/etc/kaien/kaien.toml").exists(), "use an empty host")
    require(not docker("ps", "-aq", "--filter", "label=kaien.managed=true"),
            "use an isolated Docker daemon with no managed apps")
    for port in (8080, 7800, 18443, 13900, 18080):
        with socket.socket() as sock:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            sock.bind(("0.0.0.0", port))
    for key in list(os.environ):
        if key.startswith(("KAIEN_", "DOCKER_", "GIT_")) or key.lower().endswith("_proxy"):
            del os.environ[key]
    os.environ.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null", RUST_LOG="warn")
    harness = Harness(args.binary.resolve(strict=True))
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="kaien-accept-") as root:
        os.chdir(root)
        Path("data/certs").mkdir(parents=True)
        command("openssl", "req", "-x509", "-nodes", "-days", "1", "-newkey", "ec",
                "-pkeyopt", "ec_paramgen_curve:prime256v1", "-subj", "/CN=admin.test",
                "-addext", "subjectAltName=DNS:admin.test,DNS:app.test,DNS:alias.test,DNS:registry.test,DNS:local.test",
                "-keyout", "data/certs/default.key", "-out", "data/certs/default.crt")
        key = base64.b64encode(secrets.token_bytes(32)).decode()
        Path("kaien.toml").write_text(f'''domain = "admin.test"
admin_password_hash = ""
encryption_key = "{key}"
acme_email = "ops@example.test"
acme_staging = true
cli_token = "{harness.token}"
data_dir = "{root}/data"
docker_socket = "/var/run/docker.sock"
http_port = 18080
https_port = 18443
admin_port = 13900
''')
        try:
            if args.docker_init_only:
                with Path("kaien.toml").open("a") as config:
                    config.write('docker_init_apps = ["local"]\n')
                harness.check_docker_init()
                print("PASS local Docker init crossover")
                return
            if args.placement_only:
                harness.check_placement()
            else:
                harness.execute(args.registry, args.backup)
        except Exception:
            print(Path("controller.log").read_text()[-2000:] if Path("controller.log").exists()
                  else "controller did not start", file=sys.stderr)
            raise
        finally:
            if not args.docker_init_only:
                harness.cleanup()
    print("PASS local Docker lifecycle using fixture TLS, public ACME and host reboot untested")


if __name__ == "__main__":
    main()
