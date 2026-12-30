"""Loopback-only 10/1,000 route TLS comparison. Python standard library only."""
import argparse
from contextlib import closing, contextmanager
import hashlib
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import platform
import select
import signal
import socket
import ssl
import subprocess
import sys
import tempfile
import time
import uuid


@contextmanager
def child(command, work, name, mode=None):
    # Ambient credentials, proxy settings and Kaien tuning cannot affect this fixture.
    env = {"LC_ALL": "C"}
    if mode is not None:
        env["KAIEN_BENCH_ROUTES"] = str(mode)
    with (work / f"{name}.log").open("w") as log:
        process = subprocess.Popen(command, cwd=work, env=env, stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=log, text=True,
                                   start_new_session=True)
        try:
            yield process
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            process.stdin.close()
            process.stdout.close()


def backend(payload):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        disable_nagle_algorithm = True

        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def log_message(self, *_):
            pass

    ThreadingHTTPServer(("127.0.0.1", 19000), Handler).serve_forever()


class FixtureTLS(http.client.HTTPSConnection):
    def connect(self):
        peer = socket.create_connection(("127.0.0.1", 18443), timeout=self.timeout)
        try:
            self.sock = self._context.wrap_socket(peer, server_hostname="app.test")
        except BaseException:
            peer.close()
            raise


def checked(connection, expected):
    start = time.perf_counter_ns()
    connection.request("GET", "/fixture", headers={"Host": "app.test"})
    response = connection.getresponse()
    body = response.read()
    elapsed = (time.perf_counter_ns() - start) / 1e6
    if response.status != 200 or body != expected:
        raise RuntimeError("fixture status/content mismatch")
    return elapsed


def ready(process, connect, payload):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError("fixture process exited before readiness")
        connection = connect()
        try:
            checked(connection, payload)
            return
        except (OSError, http.client.HTTPException):
            time.sleep(0.05)
        finally:
            connection.close()
    raise TimeoutError("fixture readiness timed out")


def info(process):
    process.stdin.write("stats\n")
    process.stdin.flush()
    deadline = time.monotonic() + 10
    pending = b""
    while time.monotonic() < deadline:
        if not select.select([process.stdout], [], [], max(0, deadline - time.monotonic()))[0]:
            break
        chunk = os.read(process.stdout.fileno(), 65536)
        if not chunk:
            break
        pending += chunk
        while b"\n" in pending:
            line, pending = pending.split(b"\n", 1)
            try:
                value = json.loads(line)
            except ValueError:
                continue
            if isinstance(value, dict) and "benchmark_routes" in value:
                return value
    raise TimeoutError("proxy benchmark info unavailable")


def percentile(samples, fraction):
    values = sorted(samples)
    position = (len(values) - 1) * fraction
    lower = int(position)
    upper = min(lower + 1, len(values) - 1)
    return values[lower] + (values[upper] - values[lower]) * (position - lower)


def terminate(signum, _frame):
    # Unwind the process contexts for SIGTERM as well as Ctrl-C and failures.
    raise SystemExit(128 + signum)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, nargs="?")
    parser.add_argument("--cert", type=Path, help="synthetic self-signed app.test certificate")
    parser.add_argument("--key", type=Path, help="matching synthetic fixture key")
    parser.add_argument("--samples", type=int, default=1000)
    parser.add_argument("--backend", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.backend:
        backend(args.backend.encode())
        return
    if platform.system() != "Linux":
        parser.error("requires the Linux proxy_bench executable")
    if not args.binary or not args.cert or not args.key or args.samples < 10:
        parser.error("provide binary, --cert, --key and at least 10 samples")
    signal.signal(signal.SIGTERM, terminate)
    binary = args.binary.resolve(strict=True)
    # Refuse occupied fixed fixture ports before starting any child.
    for port in [18080, 18443, 19000]:
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", port))
    payload = ("kaien-route-fixture-" + uuid.uuid4().hex).encode()
    with tempfile.TemporaryDirectory(prefix="kaien-route-scaling-") as temporary:
        work = Path(temporary)
        for source, name in [(args.cert, "default.crt"), (args.key, "default.key")]:
            destination = work / name
            destination.write_bytes(source.read_bytes())
            destination.chmod(0o600)
        context = ssl.create_default_context(cafile=str(work / "default.crt"))
        context.set_alpn_protocols(["http/1.1"])
        connect = lambda: FixtureTLS("app.test", 18443, timeout=3, context=context)
        results = []
        with child([sys.executable, str(Path(__file__).resolve()), "--backend", payload.decode()],
                   work, "backend") as origin:
            ready(origin, lambda: http.client.HTTPConnection("127.0.0.1", 19000, timeout=3), payload)
            for count in [10, 1000]:
                with child([str(binary), "127.0.0.1"], work, str(count), count) as proxy:
                    ready(proxy, connect, payload)
                    with closing(connect()) as connection:
                        for _ in range(5):
                            checked(connection, payload)
                        samples = [checked(connection, payload) for _ in range(args.samples)]
                    counters = info(proxy)
                    if counters["benchmark_routes"] != count:
                        raise RuntimeError("route count differs from requested fixture")
                    results.append({"routes": count, "samples": len(samples),
                                    "latency_ms": {f"p{int(p * 100)}": percentile(samples, p)
                                                   for p in [0.50, 0.95, 0.99]}, "info": counters})
        print(json.dumps({"host": "app.test", "address": "127.0.0.1:18443", "protocol": "HTTP/1.1 TLS",
                          "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
                          "checked_payload_sha256": hashlib.sha256(payload).hexdigest(),
                          "readiness_requests_per_mode": 1,
                          "warmup_requests_per_mode": 5, "results": results}, indent=2))


if __name__ == "__main__":
    main()
