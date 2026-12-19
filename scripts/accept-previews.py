#!/usr/bin/env python3
"""Exercise private preview isolation, evidence and recovery on a disposable Linux node."""
import base64
import hashlib
import ssl
from contextlib import ExitStack
import json
import os
from pathlib import Path
import secrets
import shutil
import socket
import subprocess as sp
import sys
import tempfile
import time
import urllib.error
import urllib.request


def run(*args, cwd=None, timeout=90):
    return sp.check_output(args, cwd=cwd, timeout=timeout, text=True).strip()


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def wait_for(predicate, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if predicate():
            return
        time.sleep(0.5)
    raise RuntimeError("Timed out waiting for fixture state")


class Mcp:
    """Run real loopback MCP requests with a distinct identity for each role."""

    def __init__(self, resources, ca, token):
        self.open = urllib.request.build_opener(
            urllib.request.ProxyHandler({}),
            urllib.request.HTTPSHandler(context=ssl.create_default_context(cafile=ca)),
        ).open
        self.headers = {"Authorization": "Bearer " + token, "Content-Type": "application/json"}
        self.origin = "https://127.0.0.1:7800"
        self.events = resources.enter_context(self.open(urllib.request.Request(
            self.origin + "/mcp/sse", headers=self.headers), timeout=360))
        path = self.event()
        require(path.startswith("/mcp/message?sessionId="), "Missing session")
        self.url = self.origin + path
        self.serial = 0
        self.send("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                                      clientInfo=dict(name="preview", version="1")))
        self.send("notifications/initialized", {}, notify=True)

    def event(self):
        for line in self.events:
            if line.startswith(b"data:"):
                return line[5:].strip().decode()
        raise RuntimeError("Unexpected end of MCP session")

    def send(self, method, params, notify=False):
        self.serial += 1
        data = dict(jsonrpc="2.0", method=method, params=params)
        if not notify:
            data["id"] = self.serial
        with self.open(urllib.request.Request(self.url, json.dumps(data).encode(), self.headers),
                       timeout=360) as response:
            require(response.status == 202, "Unexpected MCP HTTP result")
        if not notify:
            packet = json.loads(self.event())
            require(packet.get("id") == self.serial and "result" in packet, "Unexpected MCP response")
            return packet["result"]

    def call(self, operation, denied=False, **args):
        reply = self.send("tools/call", dict(name="kaien_preview_" + operation, arguments=args))
        require(bool(reply.get("isError")) == denied, f"Unexpected permission or result for {operation}")
        if not denied:
            return json.loads(reply["content"][0]["text"])


class Fixture:
    def __init__(self, path, binary):
        self.binary = binary
        self.path = path
        self.data = path / "data"
        self.proc = None
        self.git = path / "garden"
        self.config = path / "kaien.toml"
        self.token = "kaien_cli_" + secrets.token_hex(32)
        self.canary = secrets.token_hex(24)
        self.opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        self.base = "http://127.0.0.1:13900"
        self.sample = Path(__file__).resolve().parent.parent / "examples" / "preview"
        self.ids = set()

    def prepare(self):
        for port in (13900, 18443, 18080, 7800):
            with socket.socket() as sock:
                # A previous fixture may still have closed sockets in TIME_WAIT.
                # Listen as well as bind to reject any active listener.
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                sock.bind(("127.0.0.1", port))
                sock.listen()
        certs = self.data / "certs"
        certs.mkdir(parents=True)
        run("openssl", "req", "-x509", "-nodes", "-days", "1", "-newkey", "ec",
            "-pkeyopt", "ec_paramgen_curve:prime256v1", "-subj", "/CN=admin.test",
            "-addext", "subjectAltName=DNS:admin.test,IP:127.0.0.1",
            "-keyout", certs / "default.key", "-out", certs / "default.crt")
        run("git", "init", "--template=", "-q", "-b", "main", self.git)
        self.config.write_text(f'''domain = "admin.test"
admin_password_hash = ""
encryption_key = "{base64.b64encode(secrets.token_bytes(32)).decode()}"
cli_token = "{self.token}"
acme_email = "ops@example.test"
acme_staging = true
data_dir = "{self.data}"
docker_socket = "/var/run/docker.sock"
http_port = 18080
https_port = 18443
admin_port = 13900

[preview_sources.garden]
repository = "{self.git}"
migration = "none"
ttl_seconds = 1800

[preview_sources.short]
repository = "{self.git}"
migration = "none"
ttl_seconds = 60
preview_first = true
''')

        roles = {
            "author": ["preview_create", "preview_inspect", "preview_verify", "preview_destroy",
                       "promotion_request", "promotion_approve"],
            "reviewer": ["preview_inspect", "promotion_approve"],
            "executor": ["promotion_execute", "rollback"],
            "reader": ["read"],
        }
        self.agents = {name: secrets.token_hex(32) for name in roles}
        with self.config.open("a") as out:
            for name, caps in roles.items():
                hashed = hashlib.sha256(self.agents[name].encode()).hexdigest()
                out.write(f'\n[[agents]]\nid = "{name}"\nname = "{name}"\ntoken_hash = "{hashed}"\n'
                          f'capabilities = {json.dumps(caps)}\ncreated_at = "2026-12-13T00:00:00Z"\n')

    def check_agents(self, baseline):
        sha = self.commit("mcp")
        with ExitStack() as stack:
            ca = self.data / "certs" / "default.crt"
            agents = {name: Mcp(stack, ca, value) for name, value in self.agents.items()}
            agents["reader"].call("list", denied=True)
            author, reviewer, executor = agents["author"], agents["reviewer"], agents["executor"]
            require(author.call("list")["sources"], "Missing preview sources")
            identity = dict(source="garden", expected_commit=sha)
            agents["reader"].call("prepare", denied=True, **identity)
            author.call("prepare", source="garden", expected_commit="0"*40, denied=True)
            prepared = author.call("prepare", **identity)
            self.signed(prepared, "request")
            require(prepared["commit"] == sha and prepared["live_id"] == baseline["id"],
                    "Preparation changed traffic or selected another candidate")
            require(author.call("prepare", **identity)["receipt"] == prepared["receipt"],
                    "MCP retry replaced the request")
            item = author.call("create", source="garden")
            require(item["id"] == prepared["id"], "MCP retry duplicated a preview")
            pid = item["id"]
            self.ids.add(pid)
            require(author.call("open", id=pid)["response"]["revision"] == sha, "Wrong MCP sample")
            require(author.call("verify", id=pid)["status"] == "ready", "MCP failed verification")
            request = author.call("request", id=pid)
            self.signed(request, "request")
            gate = dict(id=pid, confirm=True, approval_id=request["approval_id"])
            author.call("approve", denied=True, **gate)
            require(reviewer.call("inspect", id=pid)["receipt"] == request["receipt"], "Wrong receipt")
            approved = reviewer.call("approve", **gate)
            self.signed(approved, "approve")
            require(author.call("prepare", **identity)["receipt"] == approved["receipt"],
                    "A retry revoked the independent approval")
            reviewer.call("promote", denied=True, **gate)
            live = executor.call("promote", **gate)
            self.signed(live, "promote")
            require(self.api(live["live_url"])["revision"] == sha, "MCP did not switch staging")
            restored = executor.call("rollback", id=pid, confirm=True, expected_live=pid)["recovery"]
            self.signed(restored, "rollback")
            require(restored["image_digest"] == baseline["image_digest"], "MCP rollback mismatch")
            author.call("destroy", id=pid, confirm=True)
            self.api(item["url"], expected=400)
        print("PASS TLS MCP all eleven actions, separate roles, denied reader, self-approval and execution")

    def commit(self, label):
        for name in ("app.py", "Dockerfile", "kaien-preview.json"):
            shutil.copyfile(self.sample / name, self.git / name)
        app = self.git / "app.py"
        text = app.read_text()
        if label == "bad-job":
            text = text.replace("DONE.append(job)", "pass")
        if label == "late-failure":
            # The first two jobs cover verification and the pre-switch check.
            text = text.replace("DONE.append(job)", "if len(DONE) < 2: DONE.append(job)")
        if label == "bad-route":
            text = text.replace("self.path == \"/version\"", "False")
        if label == "migration":
            f = self.git / "kaien-preview.json"
            f.write_text(f.read_text().replace('"none"', '"incompatible"'))
        app.write_text(text + "\n# " + label + "\n")
        run("git", "add", ".", cwd=self.git)
        run("git", "-c", "user.name=Preview", "-c", "user.email=preview@example.test",
            "commit", "-qm", label, cwd=self.git)
        return run("git", "rev-parse", "HEAD", cwd=self.git)

    def start(self):
        with (self.path / "controller.log").open("a") as log:
            self.proc = sp.Popen([self.binary, "start"], cwd=self.path, stdout=log, stderr=log,
                                 env=dict(os.environ, PREVIEW_CANARY=self.canary, RUST_LOG="warn"))
        def ready():
            require(self.proc.poll() is None, "Controller exited")
            with socket.socket() as sock:
                return sock.connect_ex(("127.0.0.1", 13900)) == 0
        wait_for(ready, 20)

    def stop(self):
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=10)
            except sp.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()

    def api(self, route="/api/previews", action=None, expected=200, auth=True, **args):
        headers = {"Content-Type": "application/json"}
        if auth:
            headers["X-Kaien-CLI-Token"] = self.token
        payload = json.dumps(dict(action=action, **args)).encode() if action else None
        req = urllib.request.Request(self.base + route, payload, headers)
        try:
            with self.opener.open(req, timeout=360) as response:
                status, raw = response.status, response.read()
        except urllib.error.HTTPError as error:
            status, raw = error.code, error.read()
        require(self.canary.encode() not in raw and self.token.encode() not in raw, "Credential in response")
        require(status == expected, f"Unexpected status for {action or route}: {status}, expected {expected}")
        return json.loads(raw) if status == 200 else None

    def cli(self, *args):
        return json.loads(run(self.binary, "preview", "--config", self.config, *args, cwd=self.path, timeout=360))

    def signed(self, item, action):
        receipt = item["receipt"]
        payload = receipt["payload"]
        require(payload["action"] == action and payload["commit"] == item["commit"]
                and payload["image_digest"] == item["image_digest"], "Receipt identity mismatch")
        key = self.data / "receipt.key"
        der = self.path / "private.der"
        der.write_bytes(bytes.fromhex("302e020100300506032b657004220420") + key.read_bytes())
        public = self.path / "public.der"
        run("openssl", "pkey", "-inform", "DER", "-in", der, "-pubout", "-outform", "DER", "-out", public)
        der.unlink()
        require(public.read_bytes()[-32:].hex() == receipt["signing_key_id"], "Wrong public key")
        message, sig = self.path / "payload", self.path / "signature"
        message.write_text(json.dumps(payload, separators=(",", ":"), sort_keys=True))
        sig.write_bytes(bytes.fromhex(receipt["signature"]))
        run("openssl", "pkeyutl", "-verify", "-pubin", "-inkey", public, "-keyform", "DER",
            "-rawin", "-in", message, "-sigfile", sig)

    def stage(self, sha, ok=True):
        item = self.api(action="create", source="garden")
        pid = item["id"]
        self.ids.add(pid)
        require(item["commit"] == sha, "Wrong Git revision")
        require(self.cli("create", "garden")["id"] == pid, "Duplicate deployment")
        for role in ["api", "worker"]:
            name = f"kaien-preview-{pid}-{role}"
            info = json.loads(run("docker", "inspect", name))[0]
            require(info["Image"] == item["image_digest"], "Runtime image mismatch")
            require(not info["HostConfig"]["PortBindings"] and not info["Mounts"], "Port or mount leaked")
            require(self.canary not in str(info) and self.token not in str(info), "Controller environment leaked")
        self.api(item["url"], auth=False, expected=401)
        result = self.cli("verify", pid)
        require(result["status"] == ("ready" if ok else "blocked"), "Wrong verification outcome")
        if not ok:
            self.api(action="request", id=pid, expected=400)
        else:
            require(self.api(item["url"])["revision"] == sha, "Wrong preview revision")
            require(self.cli("open", pid)["response"]["revision"] == sha, "Wrong CLI revision")
        print("PASS", pid, sha, item["image_digest"], result["checks"], result["migration"], flush=True)
        return result

    def approve(self, item):
        pid = item["id"]
        review = self.cli("request", pid)
        self.signed(review, "request")
        payload = review["receipt"]["payload"]
        require(payload["verified_job"] == item["verified_job"] and len(item["verified_job"]) == 32,
                "Missing worker evidence")
        if review["live_id"]:
            previous = self.cli("inspect", review["live_id"])
            require(all(payload["previous_revision"][key] == previous[key]
                        for key in ("id", "image_digest", "config_hash", "commit")), "Wrong rollback binding")
        token = review["approval_id"]
        self.api(action="promote", id=pid, approval_id=token, confirm=True, expected=400)
        self.api(action="approve", id=pid, approval_id="sha256:" + "0"*64, confirm=True, expected=400)
        result = self.cli("approve", pid, "--approval-id", token, "--yes")
        self.signed(result, "approve")
        return dict(action="promote", id=pid, approval_id=token, confirm=True)

    def promote(self, args):
        live = self.api(**args)
        self.signed(live, "promote")
        require(self.api(**args)["receipt"] == live["receipt"], "Duplicate promotion")
        require(self.api(live["live_url"])["revision"] == live["commit"], "Wrong live revision")
        return live

    def railpack(self, baseline):
        # Reuse the same source alias. No Dockerfile remains, so the existing
        # auto builder has to use Railpack and the pinned BuildKit frontend.
        run("git", "rm", "-q", "app.py", "Dockerfile", cwd=self.git)
        for file in self.sample.with_name("preview-railpack").iterdir():
            if file.is_file():
                shutil.copyfile(file, self.git / file.name)
        run("git", "add", ".", cwd=self.git)
        run("git", "-c", "user.name=Preview", "-c", "user.email=preview@example.test",
            "commit", "-qm", "railpack", cwd=self.git)
        sha = run("git", "rev-parse", "HEAD", cwd=self.git)
        start = time.monotonic()
        request = self.cli("prepare", "garden", "--commit", sha)
        elapsed = time.monotonic() - start
        self.signed(request, "request")
        require(request["commit"] == sha and request["live_id"] == baseline["id"] and
                request["status"] == "requested" and set(request["checks"].values()) == {"passed"},
                "Railpack handoff missing evidence")
        require(self.api(request["url"])["revision"] == sha, "Railpack revision mismatch")
        self.cli("destroy", request["id"], "--yes")
        print(f"PASS Railpack Git to signed private API and worker review in {elapsed:.3f}s", flush=True)

    def exercise_web(self):
        # This mode runs alone on the same clean Linux fixture as the API checks.
        certs = self.data / "certs"
        text = self.config.read_text().replace("preview_first = true", "preview_first = false")
        self.config.write_text(text + f'''
[preview_web]
domain = "preview.test"
bind = "127.0.0.1:18444"
certificate = "{certs / 'default.crt'}"
key = "{certs / 'default.key'}"

[preview_sources.web]
repository = "{self.git}"
migration = "none"
ttl_seconds = 300
web_port = 8080
''')
        shutil.copytree(self.sample.parent / "preview-web", self.git, dirs_exist_ok=True)
        self.start()
        previous = None
        for label in ("first", "replacement"):
            (self.git / "site" / "label.txt").write_text(label)
            run("git", "add", ".", cwd=self.git)
            run("git", "-c", "user.name=Preview", "-c", "user.email=preview@example.test",
                "commit", "-qm", label, cwd=self.git)
            sha = run("git", "rev-parse", "HEAD", cwd=self.git)
            self.api(action="create", source="web", expected_commit="0"*40, expected=400)
            item = self.cli("create", "web", "--commit", sha)
            pid = item["id"]
            self.ids.add(pid)
            require(item["web"] and item["status"] == "ready" and item["commit"] == sha,
                    "Web preview was not ready at the requested commit")
            require(not item["live_id"] and not item["approval_id"], "Unexpected release authority")
            self.api(action="request", id=pid, expected=400)
            self.api(action="prepare", source="web", expected_commit=sha, expected=400)
            container = "kaien-preview-" + pid + "-web"
            info = json.loads(run("docker", "inspect", container))[0]
            require(info["Image"] == item["image_digest"] and not info["HostConfig"]["PortBindings"],
                    "Wrong image or exposed port")
            require(run("docker", "exec", container, "cat", "/app/revision.txt") == sha,
                    "Container did not receive the frozen source marker")
            require(self.cli("open", pid)["response"]["revision"] == sha, "Wrong revision")
            if previous:
                self.api(previous["url"], expected=400)
            previous = item
        self.api(action="destroy", id=previous["id"], confirm=True)
        self.api(previous["url"], expected=400)

        def reclaimed():
            for pid in self.ids:
                name = "kaien-preview-" + pid
                if (run("docker", "ps", "-aq", "--filter", "name=" + name)
                        or run("docker", "network", "ls", "-q", "--filter", "name=" + name)
                        or run("docker", "image", "ls", "-q", "kaien-preview:" + pid)):
                    return False
            return True

        wait_for(reclaimed, 45)
        print("PASS pinned single-container web previews, supersession, promotion denial and cleanup")

    def exercise(self):
        first = self.commit("first")
        self.start()
        self.api(auth=False, expected=401)
        self.api("/api/previews/live/garden", expected=400)
        def automatic():
            return next((p for p in self.api()["previews"] if p["source"] == "short"), None)
        wait_for(automatic, 180)
        short = automatic()
        require(short["commit"] == first and short["status"] == "ready" and not short["live_id"],
                "Preview-first source did not stop at verification")
        self.ids.add(short["id"])
        self.api(action="prepare", source="garden", expected_commit="0"*40, expected=400)
        require(not any(p["source"] == "garden" for p in self.api()["previews"]),
                "Revision mismatch created a candidate")
        review = self.cli("prepare", "garden", "--commit", first)
        self.signed(review, "request")
        replay = self.api(action="prepare", source="garden", expected_commit=first)
        require(replay["receipt"] == review["receipt"] and replay["live_id"] is None,
                "Preparation replay duplicated a request or switched staging")
        a = self.stage(first)
        require(a["id"] == review["id"], "Existing reviewed image was duplicated")
        self.api(a["live_url"], expected=400)
        a = self.promote(self.approve(a))
        self.api(action="destroy", id=a["id"], confirm=True, expected=400)
        print("PASS isolated stage, signed request/approval, exact image, idempotent promotion", flush=True)
        for label in ["bad-route", "bad-job", "migration"]:
            sha = self.commit(label)
            blocked = self.api(action="prepare", source="garden", expected_commit=sha)
            require(blocked["status"] == "blocked" and not blocked["receipt"] and
                    not blocked["approval_id"], "Blocked candidate received a request")
            bad = self.stage(sha, False)
            if label == "bad-job":
                require(bad["checks"]["route"] == "passed" and bad["checks"]["worker"] == "failed", "False worker success")
            if label == "migration":
                require(bad["migration"] == "unknown" and set(bad["checks"].values()) == {"passed"}, "Migration bypass")
            require(self.api(a["live_url"])["revision"] == first, "Changed serving release")
            self.cli("destroy", bad["id"], "--yes")
            self.api(bad["url"], expected=400)
        late = self.stage(self.commit("late-failure"))
        self.api(expected=400, **self.approve(late))
        self.api(late["log_ref"], auth=False, expected=401)
        actions = [e["action"] for e in self.api(late["log_ref"])["events"]]
        require(actions[-2:] == ["cutover_reverted", "recovery_verified"], "Missing recovery evidence")
        require(self.api(a["live_url"])["revision"] == first, "Post-switch failure displaced good image")
        self.cli("destroy", late["id"], "--yes")
        print("PASS failed post-switch worker caused automatic recovery and re-verification", flush=True)
        stale = self.approve(self.stage(self.commit("obsolete")))
        b = self.stage(self.commit("second"))
        self.api(**stale, expected=400)
        self.cli("destroy", stale["id"], "--yes")
        self.stop()
        self.start()
        require(self.cli("inspect", b["id"])["live_id"] == a["id"], "Lost state on restart")
        b = self.promote(self.approve(b))
        self.api(action="rollback",id=b["id"],expected_live=a["id"],confirm=True,expected=400)
        restored = self.cli("rollback", b["id"], "--expected-live", b["id"], "--yes")
        self.signed(restored["recovery"], "rollback")
        require(restored["recovery"]["image_digest"] == a["image_digest"]
                and self.api(a["live_url"])["revision"] == first, "Wrong recovery image or revision")
        print("PASS stale approval refused, restart, exact rollback, post-switch route and worker", flush=True)
        self.check_agents(a)
        if os.getenv("KAIEN_TEST_RAILPACK") == "1":
            self.railpack(a)

        def reclaimed():
            ident = short["id"]
            return not run("docker", "ps", "-aq", "--filter", "label=kaien.preview="+ident) and not run(
                "docker", "network", "ls", "-q", "--filter", "label=kaien.preview="+ident) and not run(
                "docker", "image", "ls", "-q", "kaien-preview:"+ident)
        wait_for(reclaimed, 100)
        self.api(short["url"], expected=400)
        log = (self.path / "controller.log").read_text()
        require(not any(value in log for value in (self.canary, self.token, *self.agents.values())),
                "Controller logged a credential")
        print("PASS preview-first, expiry, revoked access, container, image tag and network cleanup", flush=True)

    def close(self):
        self.stop()
        ledger = self.data / "preview-state-v1.json"
        if ledger.exists():
            self.ids.update(json.loads(ledger.read_text())["items"])
        for pid in self.ids:
            name = f"kaien-preview-{pid}"
            for cmd in [["rm", "-f", name+"-api", name+"-worker", name+"-web"], ["network", "rm", name],
                        ["image", "rm", "kaien-preview:"+pid]]:
                sp.run(["docker", *cmd], stdout=sp.DEVNULL,stderr=sp.DEVNULL)


if __name__ == "__main__":
    require(sys.platform.startswith("linux") and os.geteuid() == 0, "Use a disposable Linux host")
    require(os.getenv("KAIEN_TEST_DISPOSABLE") == "1" and not Path("/etc/kaien/kaien.toml").exists(),
            "Use KAIEN_TEST_DISPOSABLE=1 on a fresh isolated fixture only")
    require(not run("docker", "ps", "-aq"), "Refusing a nonempty Docker host")
    os.umask(0o077)
    with tempfile.TemporaryDirectory() as tmp:
        fixture = Fixture(Path(tmp), Path(sys.argv[1]).resolve())
        try:
            fixture.prepare()
            if sys.argv[2:] == ["--web"]:
                fixture.exercise_web()
            else:
                require(len(sys.argv) == 2, "Usage: accept-previews.py BINARY [--web]")
                fixture.exercise()
        finally:
            fixture.close()
