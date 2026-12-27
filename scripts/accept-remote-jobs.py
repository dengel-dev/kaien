#!/usr/bin/env python3
"""Drop one real agent acknowledgement in a disposable two-host lab."""
import http.client
import http.server
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import threading
import time


class Relay(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        # Never log headers, bodies or tokens.
        pass

    def do_POST(self):
        if self.path not in ("/observe", "/jobs"):
            self.send_error(404)
            return
        lab = self.server.lab
        if (lab / "accepted").exists() and not (lab / "reconnect").exists():
            self.send_error(503)
            return
        body = self.rfile.read(int(self.headers["Content-Length"]))
        conn = http.client.HTTPConnection("127.0.0.1", 17776, timeout=15)
        try:
            conn.request("POST", self.path, body, {
                "Authorization": self.headers["Authorization"],
                "Content-Type": "application/json",
            })
            response = conn.getresponse()
            data = response.read()
        finally:
            conn.close()
        if self.path == "/jobs":
            action = json.loads(body)["action"]
            if action == "start" and response.status == 200:
                self.server.starts += 1
                if self.server.starts == 1:
                    (lab / "accepted").touch()
                    self.connection.shutdown(socket.SHUT_RDWR)
                    return
        self.send_response(response.status)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(data)


def containers():
    return subprocess.check_output(
        ["docker", "--host=unix:///var/run/docker.sock", "ps", "-aq"], timeout=10
    ).strip()


def qualify(binary, lab):
    if containers():
        raise SystemExit("Require an empty controller Docker daemon")
    with http.server.HTTPServer(("127.0.0.1", 17777), Relay) as relay:
        relay.lab = lab
        relay.starts = 0
        threading.Thread(target=relay.serve_forever, daemon=True).start()
        env = dict(os.environ, KAIEN_TEST_LAB=str(lab), NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")
        with subprocess.Popen([binary, "--ignored", "--exact",
                               "remote::live_agent_disconnect_and_recovery", "--nocapture"],
                              env=env) as test:
            try:
                waiting = lab / "waiting"
                while test.poll() is None and not waiting.exists():
                    time.sleep(0.25)
                if waiting.exists():
                    if containers():
                        raise SystemExit("Controller executed a container")
                    print("Check one remote container named kaien-job-" + waiting.read_text(), flush=True)
                    print("After inspection, run: touch " + str(lab / "reconnect"), flush=True)
                if test.wait(timeout=260) or not waiting.exists():
                    raise SystemExit("Remote job fixture failed")
            finally:
                if test.poll() is None:
                    test.kill()
                relay.shutdown()
        if relay.starts != 1 or containers():
            raise SystemExit("Expected one accepted remote start and an empty controller")
        print("PASS one accepted start, no controller containers")


if __name__ == "__main__":
    if os.getenv("KAIEN_TEST_DISPOSABLE") != "1" or len(sys.argv) != 3:
        sys.exit("Set KAIEN_TEST_DISPOSABLE=1 on isolated hosts and supply the job_runs binary and token file")
    with tempfile.TemporaryDirectory(prefix="kaien-disconnect-") as directory:
        root = Path(directory)
        (root / "token").write_bytes(Path(sys.argv[2]).read_bytes())
        qualify(Path(sys.argv[1]).resolve(strict=True), root)
