#!/usr/bin/env python3
"""Run as root in a disposable Linux VM with Docker, docker-registry, curl,
nsenter, OpenSSL and a cached busybox:1.37. Uses a loopback registry and
one Docker daemon for the controller and a separate, pinned mTLS agent.

KAIEN_TEST_DISPOSABLE=1 python3 scripts/accept-audit.py /path/to/kaien /path/to/kaien-agent
"""
import base64
import contextlib
import http.client
import json
import os
from pathlib import Path
import runpy
import secrets
import socket
import ssl
import subprocess as sp
import sys
import tempfile
import time
import urllib.request

linux = runpy.run_path(str(Path(__file__).with_name("accept-linux.py")))
Harness = linux["Harness"]
command = linux["command"]
docker = linux["docker"]
require = linux["require"]
serving = linux["serving"]

PORT = 17700
IMAGE = "busybox:1.37"
TOKEN = secrets.token_hex(32)


def certs():
    command("openssl", "req", "-x509", "-nodes", "-days", "1", "-newkey", "ec",
            "-pkeyopt", "ec_paramgen_curve:prime256v1", "-subj", "/CN=Audit CA",
            "-keyout", "ca.key", "-out", "ca.crt")
    for name in ("server", "client"):
        command("openssl", "req", "-nodes", "-newkey", "ec", "-pkeyopt",
                "ec_paramgen_curve:prime256v1", "-subj", "/CN=" + name,
                "-keyout", name + ".key", "-out", name + ".csr")
        Path("ext").write_text("subjectAltName=IP:127.0.0.1\n" if name == "server" else "extendedKeyUsage=clientAuth\n")
        command("openssl", "x509", "-req", "-in", name + ".csr", "-days", "1",
                "-CA", "ca.crt", "-CAkey", "ca.key", "-CAcreateserial",
                "-extfile", "ext", "-out", name + ".crt")
    os.environ.update(KAIEN_AGENT_CA="ca.crt", KAIEN_AGENT_CLIENT_CERT="client.crt",
                      KAIEN_AGENT_CLIENT_KEY="client.key", AGENT_TOKEN=TOKEN,
                      AGENT_PORT=str(PORT), AGENT_RECEIPT_KEY=str(Path.cwd() / "receipt.key"))


def agent_request(method, path, body=None, token=TOKEN, client=True):
    context = ssl.create_default_context(cafile="ca.crt")
    if client:
        context.load_cert_chain("client.crt", "client.key")
    conn = http.client.HTTPSConnection("127.0.0.1", PORT, context=context, timeout=15)
    try:
        headers = {"Content-Type": "application/json"}
        if token:
            headers["Authorization"] = "Bearer " + token
        conn.request(method, path, json.dumps(body) if body else None, headers)
        return conn.getresponse().status
    finally:
        conn.close()


def refused(agent, reason, **settings):
    with open("refused.log", "w") as log:
        proc = sp.Popen([agent], env={**os.environ, **settings}, stdout=log, stderr=log)
        try:
            require(proc.wait(timeout=3) != 0 and reason in Path("refused.log").read_text(),
                    "wrong refusal for " + reason)
        except sp.TimeoutExpired:
            raise RuntimeError("agent accepted " + reason)
        finally:
            proc.terminate()
            proc.wait()


@contextlib.contextmanager
def agent_server(agent):
    with open("agent.log", "w") as log:
        proc = sp.Popen([agent], env=dict(os.environ, AGENT_TLS_CERT="server.crt",
                        AGENT_TLS_KEY="server.key", AGENT_TLS_CLIENT_CA="ca.crt"),
                        stdout=log, stderr=log)
        try:
            for _ in range(60):
                require(proc.poll() is None, "agent exited")
                try:
                    if agent_request("GET", "/health") == 200:
                        break
                except ConnectionRefusedError:
                    time.sleep(.1)
            else:
                raise RuntimeError("agent unavailable")
            yield
        finally:
            proc.terminate()
            proc.wait(timeout=5)


def permissions():
    for token in (None, secrets.token_hex(32)):
        require(agent_request("GET", "/health", token=token) == 401, "bad bearer accepted")
    try:
        agent_request("GET", "/health", client=False)
    except (ssl.SSLError, ConnectionResetError, http.client.RemoteDisconnected):
        pass
    else:
        raise RuntimeError("client certificate not required")
    for managed in (False, True):
        labels = ["--label", "kaien.managed=true"] if managed else []
        cid = docker("run", "-d", *labels, IMAGE, "sh", "-c", "trap 'exit 0' TERM; while :; do sleep 1; done")
        try:
            for method, path, body in (("GET", "/logs/" + cid, None),
                                       ("POST", "/stop", {"container_id": cid}),
                                       ("DELETE", "/container/" + cid, None)):
                code = agent_request(method, path, body)
                require(code == (200 if managed else 403), f"{method} returned {code}")
            if managed:
                require(cid not in docker("ps", "-aq", "--no-trunc").split(), "remove failed")
            else:
                require(docker("inspect", "-f", "{{.State.Running}}", cid) == "true",
                        "unmanaged container affected")
        finally:
            if cid in docker("ps", "-aq", "--no-trunc").split():
                docker("rm", "-f", cid)
    print("PASS mTLS, bearer checks, managed and unrelated containers", flush=True)


def proxy():
    require("_app/" in serving("ADMIN.TEST."), "normalized admin hostname failed")
    for port in (8080, 13900):
        with socket.create_connection(("127.0.0.1", port), timeout=2):
            pass
    # The bridge gateway gives the disposable peer its own network namespace.
    gateway = docker("run", "--rm", IMAGE, "ip", "route").split()[2]
    peer = docker("run", "-d", IMAGE, "sleep", "60")
    try:
        pid = docker("inspect", "-f", "{{.State.Pid}}", peer)
        command("nsenter", "-t", pid, "-n", sys.executable, "-c", """
import errno, socket, sys
for port in (8080, 13900):
    with socket.socket() as sock:
        sock.settimeout(2)
        assert sock.connect_ex((sys.argv[1], port)) == errno.ECONNREFUSED, port
""", gateway)
    finally:
        docker("rm", "-f", peer)
    for port, host, code in ((18443, "admin.test.evil.test", "502"),
                             (18080, "admin.test", "redirect")):
        https = port == 18443
        url = ("https" if https else "http") + f"://admin.test:{port}/audit?q=1"
        result = command("curl", "--silent", "--show-error", "--noproxy", "*", "--max-time", "3",
                         "--resolve", f"admin.test:{port}:127.0.0.1", "--cacert", "data/certs/default.crt",
                         "-H", "Host: " + host, "-H", "X-Forwarded-Proto: https",
                         "-o", "/dev/null", "-w", "%{http_code} %{redirect_url}", url)
        if https:
            require(result == code, "unexpected suffix response " + result)
        else:
            require(result.split()[0] in ("301", "302", "307", "308") and
                    result.endswith(" https://admin.test/audit?q=1"), "redirect " + result)
    print("PASS exact admin host, private listeners and forced HTTPS", flush=True)


class AuditHarness(Harness):
    def containers(self, name):
        if name == "remote":
            return docker("ps", "-aq", "--no-trunc", "--filter",
                          f"label=kaien.app_id={self.ids[name]}").splitlines()
        return linux["containers"](self.ids[name])

    def check_revision(self, name, log, receipt, commit):
        if name != "remote":
            return super().check_revision(name, log, receipt, commit)
        current, = self.containers(name)
        require([current] == log["new_containers"], "unrecorded agent runtime")
        image = docker("inspect", "-f", "{{.Image}}", current)
        require(receipt["image_digest"] == image, "agent receipt mismatch")
        return image

    def cleanup(self):
        self.stop()
        if "remote" in self.ids:
            for cid in self.containers("remote"):
                docker("rm", "-f", cid)
        super().cleanup()


def restart_inventory(harness):
    """Report a stale managed ID without killing it or flagging the live app."""
    live, = harness.containers("local")
    harness.stop()
    orphan = docker("run", "-d", "--label", "kaien.managed=true", "--label",
                    "kaien.app=" + harness.ids["local"], IMAGE, "sleep", "90")
    try:
        log = Path("controller.log")
        offset = log.stat().st_size
        harness.start()
        report = log.read_bytes()[offset:].decode(errors="replace")
        require(orphan in report and live not in report, "incorrect unclaimed container report")
        require(docker("inspect", "-f", "{{.State.Running}}", orphan) == "true",
                "unclaimed workload removed without review")
        require(serving("local.test") == "v3", "restart lost serving revision")
        print("PASS restart reports unclaimed ID and preserves both workloads", flush=True)
    finally:
        docker("rm", "-f", orphan)


def register(harness, agent):
    request = urllib.request.Request("http://127.0.0.1:13900/api/servers",
        headers={"X-Kaien-CLI-Token": harness.token, "Content-Type": "application/json"},
        data=json.dumps({"name": "worker", "agent_url": f"https://127.0.0.1:{PORT}",
                         "agent_token": TOKEN}).encode())
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    with opener.open(request, timeout=5) as response:
        server = json.load(response)["id"]
    command(harness.binary, "server", "trust", "worker", command(agent, "--public-key"))
    return server


@contextlib.contextmanager
def registry():
    """Publish three distinct revisions to a private, loopback-only registry."""
    port = 15479
    repo = f"127.0.0.1:{port}/audit-{secrets.token_hex(4)}"
    Path("registry.yml").write_text(f"""version: 0.1
storage:
  filesystem:
    rootdirectory: {Path.cwd()}/images
http:
  addr: 127.0.0.1:{port}
""")
    with open("registry.log", "w") as log:
        proc = sp.Popen(["docker-registry", "serve", "registry.yml"], stdout=log, stderr=log)
        try:
            for _ in range(50):
                require(proc.poll() is None, "registry exited")
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=1):
                        break
                except ConnectionRefusedError:
                    time.sleep(.1)
            else:
                raise RuntimeError("registry unavailable")
            for version in ("v1", "v2", "v3"):
                recipe = (f"FROM {IMAGE}\nRUN mkdir /www && echo {version} >/www/index.html\n"
                          'CMD ["httpd", "-f", "-p", "8000", "-h", "/www"]\n')
                sp.run(["docker", "build", "-t", repo + ":" + version, "-"], text=True,
                       input=recipe, check=True, stdout=sp.DEVNULL, timeout=60)
            yield repo
        finally:
            proc.terminate()
            proc.wait(timeout=5)
            for tag in docker("images", "--format", "{{.Repository}}:{{.Tag}}", repo).splitlines():
                if tag.startswith(repo + ":"):
                    docker("rmi", tag)


def compare_signed_hosts(harness, server, repo):
    """The cheaper verified peer should win. Cost never overrides architecture."""
    def post(path, body):
        req = urllib.request.Request("http://127.0.0.1:13900/api/placement/" + path,
            headers={"X-Kaien-CLI-Token": harness.token, "Content-Type": "application/json"},
            data=json.dumps(body).encode())
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        with opener.open(req, timeout=10) as response:
            return json.load(response)

    arch = {"aarch64": "arm64", "x86_64": "amd64"}[os.uname().machine]
    spec = {
        "app": {"name": "compare", "image": repo, "tag": "v1", "domain": "remote.test", "port": 8000},
        "currency": "EUR",
        "demand": {"architecture": arch, "memory_mb": 64, "disk_gb": 1,
                   "cpu_percent": 1, "region": "eu"},
        "offers": [{"id": host, "base": base, "region": "EU", "extra": extra, "traffic": 0}
                   for host, base, extra in [("local", 500, 300), (server, 700, 0)]]
    }
    end = time.monotonic() + 150
    while True:
        plan = post("preview", spec)
        if len(plan["hosts"]) == 2 and all(not row["reason"] for row in plan["hosts"]):
            break
        require(time.monotonic() < end, f"fleet did not become eligible: {plan['hosts']}")
        time.sleep(2)
    require(plan["recommended"] == server, "expected the pinned worker with spare capacity")
    spec["offers"][1]["traffic"] = 400
    require(post("preview", spec)["recommended"] == "local", "traffic did not reverse the ranking")
    spec["demand"]["architecture"] = "amd64" if arch == "arm64" else "arm64"
    require(post("preview", spec)["review"] is None, "wrong architecture could be approved")
    print("PASS signed fleet comparison, traffic reversal and architecture exclusion", flush=True)


def revisions(harness, server, repo):
    name = "remote" if server else "local"
    manifest = {"name": name, "domain": name+".test", "port": 8000, "server_id": server,
                "source": {"type": "Image", "image": repo, "tag": "live"},
                "health_check": {"path": "/", "retries": 4, "interval_secs": 1, "timeout_secs": 2}}
    Path("manifest.json").write_text(json.dumps(manifest))
    harness.ids[name] = harness.cli("create", "manifest.json")["id"]
    old = []
    resolved = True
    for revision in ["v1", "v2", "v3"]:
        docker("tag", repo + ":" + revision, repo + ":live")
        docker("push", repo + ":live")
        harness.deploy(name=name)
        current, = harness.containers(name)
        require(current not in old and serving(name+".test") == revision, "stale route")
        old.append(current)
        networks = json.loads(docker("inspect", "-f", "{{json .NetworkSettings.Networks}}", current))
        network, = networks
        endpoint = networks[network]
        alias = name in (endpoint["Aliases"] or [])
        require(network == "kaien" if not server else network in ("bridge", "kaien-agent"), "unexpected bridge")
        if alias:
            value = docker("run", "--rm", "--network", network, IMAGE, "wget", "-qO-", "-T", "2",
                           f"http://{name}:8000/")
            require(value == revision, "stale DNS revision")
        resolved &= alias
        print(name, revision, "one container, HTTPS current, network", network, "alias", alias, flush=True)
    require(resolved, f"missing {name} service DNS")


def main():
    require(len(sys.argv) == 3 and sys.platform == "linux" and os.geteuid() == 0
            and os.getenv("KAIEN_TEST_DISPOSABLE") == "1"
            and not Path("/etc/kaien/kaien.toml").exists() and not docker("ps", "-aq"),
            "use KAIEN_TEST_DISPOSABLE=1 and a fresh Linux VM with no containers")
    binary, agent = [Path(p).resolve(strict=True) for p in sys.argv[1:]]
    for key in list(os.environ):
        if key.startswith(("KAIEN_", "AGENT_", "DOCKER_")) or key.lower().endswith("_proxy"):
            del os.environ[key]
    os.environ["RUST_LOG"] = "warn"
    os.umask(0o077)
    with tempfile.TemporaryDirectory() as root:
        os.chdir(root)
        certs()
        refused(agent, "refusing to serve plaintext", AGENT_BIND_ADDR="172.17.0.1")
        try:
            refused(agent, "AGENT_TLS_CLIENT_CA", AGENT_TLS_CLIENT_CA="ca.crt")
        except RuntimeError as err:
            print("FAIL", err, flush=True)
            failed = True
        else:
            print("PASS incomplete TLS settings refused", flush=True)
            failed = False
        with agent_server(agent), registry() as repo:
            permissions()
            harness = AuditHarness(binary)
            Path("data/certs").mkdir(parents=True)
            command("openssl", "req", "-x509", "-nodes", "-days", "1", "-newkey", "ec",
                    "-pkeyopt", "ec_paramgen_curve:prime256v1", "-subj", "/CN=admin.test",
                    "-addext", "subjectAltName=DNS:admin.test,DNS:local.test,DNS:remote.test",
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
                harness.start()
                try:
                    proxy()
                except RuntimeError as err:
                    print("FAIL", err, flush=True)
                    failed = True
                revisions(harness, None, repo)
                restart_inventory(harness)
                peer = register(harness, agent)
                compare_signed_hosts(harness, peer, repo)
                revisions(harness, peer, repo)
            finally:
                harness.stop()
                harness.cleanup()
        require(not failed, "one or more audit checks failed")


if __name__ == "__main__":
    main()
