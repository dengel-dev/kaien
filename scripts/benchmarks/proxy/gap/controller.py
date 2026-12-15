"""One disposable Linux, real Docker and controller trial (NMA-3081).

Run the Python driver with sudo -n on the private lab server. Start the
kaien-gap-origin container on the existing kaien bridge first. From the
directory containing kaien, default.crt and default.key:

    from gap.controller import controller
    with controller("10.213.88.31", cpus=[0, 1, 2, 3]) as proc:
        print(proc.pid, proc.metrics()["workers"])
        # Run the matched remote load and snapshot proc.metrics() here.

Requires nft, taskset and the Docker CLI. Only the authenticated temporary
SQLite controller, its transient filter table and the child process belong to
this context. The caller owns the origin and Docker network. No production
configuration, real DNS names or registry access are required. The simulated
running-app database row exercises the real route reloader and Docker inspect;
it does not measure application provisioning.
"""
from contextlib import contextmanager, closing
from datetime import datetime, timezone
from http.client import HTTPConnection, HTTPResponse
import base64
import ipaddress
import json
import os
from pathlib import Path
import pwd
import re
import secrets
import shutil
import signal
import socket
import sqlite3
import ssl
import stat
import subprocess as sp
import sys
import tempfile
import threading
import time
import uuid

ADMIN = 13900
TLS = 18443
HTTP = 18080
ORIGIN = 19000
DOCKER = Path("/var/run/docker.sock")
PRIVATE = tuple(map(ipaddress.IPv4Network, ("10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16")))
PATH = "/usr/sbin:/usr/bin:/sbin:/bin"


def _private(ip):
    addr = ipaddress.IPv4Address(ip)
    if not any(addr in subnet for subnet in PRIVATE):
        raise ValueError("use a private RFC1918 IPv4 address")
    return str(addr)


def _origin():
    fmt = '{{.Id}} {{.State.Running}} {{.Config.Image}} {{(index .NetworkSettings.Networks "kaien").IPAddress}}'
    row = sp.check_output(
        ["docker", "--host", "unix://" + str(DOCKER), "container", "inspect",
         "--format", fmt, "kaien-gap-origin"], text=True, env={"PATH": PATH}, timeout=8,
    ).split()
    if (len(row) != 4 or not re.fullmatch(r"[a-f0-9]{64}", row[0])
            or row[1:3] != ["true", "kaien-gap-app:local"]):
        raise RuntimeError("expected running kaien-gap-app:local on Docker bridge kaien")
    return row[0], _private(row[3])


def _uid():
    # An unassigned kernel uid gives the child its own egress rule. Do not
    # create a system account, or share an existing user's traffic restrictions.
    busy = set()
    for d in Path("/proc").glob("[0-9]*"):
        try:
            busy.add(d.stat().st_uid)
        except FileNotFoundError:
            pass
    for _ in range(50):
        uid = 200000000 + secrets.randbelow(100000000)
        if uid not in busy:
            try:
                pwd.getpwuid(uid)
            except KeyError:
                return uid
    raise RuntimeError("no disposable numeric uid available")


@contextmanager
def _termination():
    # Normal SIGTERM from a timeout must unwind the controller and rules.
    watched = (threading.current_thread() is threading.main_thread()
               and signal.getsignal(signal.SIGTERM) == signal.SIG_DFL)

    def interrupted(*_):
        raise SystemExit(128 + signal.SIGTERM)

    if watched:
        signal.signal(signal.SIGTERM, interrupted)
    try:
        yield
    finally:
        if watched:
            signal.signal(signal.SIGTERM, signal.SIG_DFL)


@contextmanager
def _filter(ip, client, origin, uid):
    """Constrain Kaien's two wildcard listeners and block unneeded egress."""
    name = "kaien_bench_" + secrets.token_hex(8)
    table = "inet " + name
    # Both wildcard listeners are IPv4. Enforce destination and source,
    # including the local verified TLS probe, before starting the process.
    rules = f"""
create table {table}
add chain {table} inbound {{ type filter hook input priority -5; policy accept; }}
add rule {table} inbound iifname != "lo" tcp dport {HTTP} drop
add rule {table} inbound tcp dport {TLS} ip daddr != {ip} drop
add rule {table} inbound tcp dport {TLS} ip saddr != {client} iifname != "lo" drop
add chain {table} outbound {{ type filter hook output priority -5; policy accept; }}
add rule {table} outbound meta skuid {uid} oifname "lo" tcp sport {{ {ADMIN}, 7800, 8080, {HTTP}, {TLS} }} accept
add rule {table} outbound meta skuid {uid} ip daddr {origin} tcp dport {ORIGIN} accept
add rule {table} outbound meta skuid {uid} ip saddr {ip} ip daddr {client} tcp sport {TLS} accept
add rule {table} outbound meta skuid {uid} drop
"""
    sp.run(["nft", "-f", "-"], input=rules, text=True, check=True, env={"PATH": PATH})
    try:
        yield
    finally:
        sp.run(["nft", "delete", "table", "inet", name], check=True, env={"PATH": PATH})


def _config(root, token):
    return f'''domain = "{secrets.token_hex(16)}.invalid"
data_dir = "{root}/state"
admin_password_hash = "login-disabled"
cli_token = "{token}"
encryption_key = "{base64.b64encode(secrets.token_bytes(32)).decode()}"
acme_email = "benchmark@example.invalid"
acme_staging = true
docker_socket = "/var/run/docker.sock"
github_enabled = false
dengel_enabled = false
admin_port = {ADMIN}
http_port = {HTTP}
https_port = {TLS}
'''


def _seed(db, container):
    now = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
    source = {"type": "Image", "image": "kaien-gap-app", "tag": "local"}
    running = {"state": "Running", "container_ids": [container], "since": now, "health": "Healthy"}
    with closing(sqlite3.connect(db.as_uri() + "?mode=rw", uri=True)) as conn, conn:
        if conn.execute("SELECT COUNT(*) FROM apps").fetchone()[0]:
            raise RuntimeError("expected an empty synthetic controller")
        conn.execute("""INSERT INTO apps
            (id, name, domain, source, build, port, status, deploy_token, created_at, updated_at)
            VALUES (?, 'gap', 'app.test', ?, ?, ?, ?, ?, ?, ?)""",
                     (str(uuid.uuid4()), json.dumps(source), '{"build_args":[]}', ORIGIN,
                      json.dumps(running), secrets.token_hex(32), now, now))


def _api(token, path="routes", method="GET"):
    with closing(HTTPConnection("127.0.0.1", ADMIN, timeout=3)) as http:
        http.request(method, "/api/system/" + path, headers={"X-Kaien-CLI-Token": token})
        reply = http.getresponse()
        if reply.status != 200:
            raise RuntimeError(f"controller {path} returned {reply.status}")
        return json.load(reply)


def _training_asset():
    return bytes((768 + i * 31 + i // 127) % 251 for i in range(768))


def _probe(ip, cert, training=False):
    ctx = ssl.create_default_context(cafile=str(cert))
    with socket.create_connection((ip, TLS), timeout=3) as raw:
        with ctx.wrap_socket(raw, server_hostname="app.test") as tls:
            path = b"/learn/static/asset-768.bin" if training else b"/"
            expected = _training_asset() if training else bytes(1024)
            tls.sendall(b"GET " + path + b" HTTP/1.1\r\nHost: app.test\r\nConnection: close\r\n\r\n")
            with HTTPResponse(tls) as reply:
                reply.begin()
                if reply.status != 200 or reply.read(1025) != expected:
                    raise RuntimeError("full controller failed the TLS body check")


def _ready(proc, check):
    deadline = time.monotonic() + 15
    while True:
        if proc.poll() is not None:
            raise RuntimeError(f"kaien start exited with {proc.returncode}")
        try:
            return check()
        except (ConnectionRefusedError, ConnectionResetError):
            if time.monotonic() >= deadline:
                raise TimeoutError("controller failed to listen") from None
            time.sleep(.1)


def _stop(proc):
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except sp.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)


def _diagnostic(log, fixture, root, token):
    # Exclude config contents, TLS material, addresses and credential fields.
    log.seek(0)
    lines = []
    for line in log.read(65536).decode(errors="replace").splitlines():
        if re.search(r"token|authorization|credential|password|secret|private|bearer|cookie", line, re.I):
            continue
        line = line.replace(token, "[redacted]").replace(str(root), "[state]")
        line = re.sub(r"[a-zA-Z0-9_-]{24,}|(?:\d+\.){3}\d+", "[redacted]", line)
        lines.append(line[:400])
    fd, _ = tempfile.mkstemp(prefix=".controller-failure-", suffix=".log", dir=fixture)
    with os.fdopen(fd, "w") as out:
        out.write("\n".join(lines))


@contextmanager
def controller(ip, workers=4, fixture=".", binary="./kaien", cpus=None,
               work_stealing=True, *, fast=False, default_idle=False, mimalloc=False, jemalloc=False,
               small_pages=False, lean=False, coalesce=False, client_ip="10.213.88.32"):
    ip, client = _private(ip), _private(client_ip)
    if ip == client or type(workers) is not int or not 1 <= workers <= 64 or type(work_stealing) is not bool:
        raise ValueError("invalid server/client pair or worker policy")
    if sys.platform != "linux" or os.geteuid() != 0:
        raise RuntimeError("only run using sudo on the disposable Linux pair")
    if cpus is None:
        cpus = sorted(os.sched_getaffinity(0))
    if (not cpus or any(type(c) is not int for c in cpus) or
            not set(cpus) <= os.sched_getaffinity(0) or len(set(cpus)) != len(cpus)):
        raise ValueError("invalid CPU mask")
    fixture = Path(fixture).resolve(strict=True)
    source = fixture / binary
    if not source.is_file() or not os.access(source, os.X_OK):
        raise ValueError("expected executable kaien")
    for addr, port in [(ip, TLS), ("0.0.0.0", TLS), ("0.0.0.0", HTTP),
                       ("127.0.0.1", ADMIN), ("127.0.0.1", 7800), ("127.0.0.1", 8080)]:
        with socket.socket() as check:
            check.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            check.bind((addr, port))
            check.listen(1)
    sock = DOCKER.stat()
    if not stat.S_ISSOCK(sock.st_mode) or not sock.st_mode & stat.S_IWGRP:
        raise RuntimeError("expected Docker group socket")
    container, origin = _origin()
    uid = _uid()
    with _termination(), tempfile.TemporaryDirectory(prefix="kaien-lab-", dir="/tmp") as tmp:
        root = Path(tmp)
        certs = root / "state" / "certs"
        certs.mkdir(parents=True, mode=0o700)
        token = secrets.token_hex(32)
        (root / "kaien.toml").write_text(_config(root, token))
        shutil.copyfile(source, root / "kaien")
        (root / "kaien").chmod(0o555)
        for name in ("default.crt", "default.key"):
            if not (fixture / name).is_file() or (fixture / name).is_symlink():
                raise ValueError("expected fixture TLS material")
            shutil.copyfile(fixture / name, certs / name)
        for path in [root / "kaien.toml", certs / "default.crt", certs / "default.key",
                     certs, root / "state", root]:
            path.chmod(0o700 if path.is_dir() else 0o600)
            os.chown(path, uid, sock.st_gid)
        env = dict(PATH=PATH, HOME=tmp, RUST_LOG="info", KAIEN_ADMIN_BIND_ADDR="127.0.0.1",
                   KAIEN_MCP_BIND_ADDR="127.0.0.1", KAIEN_PROXY_WORKERS=str(workers),
                   KAIEN_PROXY_WORK_STEALING=str(int(work_stealing)),
                   KAIEN_PROXY_KEEPALIVE_POOL="128", KAIEN_PROXY_IDLE_SECS="30")
        if fast:
            env["KAIEN_PROXY_FAST_HTTP1"] = "1"
        if coalesce:
            env["KAIEN_PROXY_COALESCE"] = "1"
        if default_idle:
            del env["KAIEN_PROXY_IDLE_SECS"]
        if mimalloc and jemalloc:
            raise ValueError("choose a single allocator")
        if jemalloc:
            env["LD_PRELOAD"] = "/lib/x86_64-linux-gnu/libjemalloc.so.2"
        if mimalloc:
            env["LD_PRELOAD"] = "/lib/x86_64-linux-gnu/libmimalloc.so.3"
        if lean and mimalloc:
            env.update(MIMALLOC_ARENA_RESERVE="16384", MIMALLOC_ARENA_EAGER_COMMIT="0",
                       MIMALLOC_PURGE_DELAY="10")
        if lean and jemalloc:
            env["MALLOC_CONF"] = "narenas:4,dirty_decay_ms:100,muzzy_decay_ms:0"
        training = binary == "kaien-train"
        if training:
            env["LLVM_PROFILE_FILE"] = str(root / "controller.profraw")
        args = ["taskset", "-c", ",".join(map(str, cpus)), "./kaien", "start"]
        if small_pages:
            # The disposable UID cannot traverse the private fixture directory.
            launcher = Path(__file__).with_name("base_pages.py").read_text()
            args = ["python3", "-IS", "-c", launcher, *args]
        with _filter(ip, client, origin, uid), tempfile.TemporaryFile() as log:
            proc = sp.Popen(args, cwd=tmp, env=env, stdin=sp.DEVNULL, stdout=log, stderr=log,
                            user=uid, group=sock.st_gid, extra_groups=(), start_new_session=True,
                            umask=0o077)
            try:
                _ready(proc, lambda: _api(token))
                if small_pages:
                    status = Path(f"/proc/{proc.pid}/status").read_text()
                    if not re.search(r"^THP_enabled:\s+0$", status, re.M):
                        raise RuntimeError("expected base pages after exec")
                _seed(root / "state" / "kaien.db", container)
                result = _api(token, "routes/reload", "POST")
                if result.get("unresolved") or len(result.get("registered", [])) != 1:
                    raise RuntimeError("controller failed to reload the synthetic route")
                _ready(proc, lambda: _probe(ip, certs / "default.crt", training))
                state = _api(token)
                if (state["routes"].get("app.test") != f"{origin}:{ORIGIN}" or
                        state["proxy"]["workers"] != workers or
                        state["proxy"]["work_stealing"] is not work_stealing):
                    raise RuntimeError("unexpected controller route or worker policy")
                proc.metrics = lambda: _api(token)["proxy"]
                yield proc
                if proc.poll() is not None:
                    raise RuntimeError("controller stopped during measurement")
                if training:
                    proc.send_signal(signal.SIGINT)
                    if proc.wait(timeout=30):
                        raise RuntimeError("controller failed to flush training profile")
                    _copy_profile(root, fixture)
            except BaseException:
                _diagnostic(log, fixture, root, token)
                raise
            finally:
                _stop(proc)


def _copy_profile(root, fixture):
    fd = os.open(root / "controller.profraw", os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as source:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= 256 * 1024 * 1024:
            raise RuntimeError("expected a bounded controller profile")
        with (fixture / "controller.profraw").open("xb") as dest:
            shutil.copyfileobj(source, dest)
