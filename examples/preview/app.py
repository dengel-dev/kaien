"""One image, two roles and a synthetic in-memory queue for preview checks."""

from collections import deque
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import re
import signal
import threading
import time
from urllib.request import urlopen


ROLE = os.environ["KAIEN_ROLE"]
REVISION = Path("kaien-revision").read_text().strip()
WORKER = os.environ["KAIEN_WORKER"]
JOBS = queue.Queue(maxsize=32)
DONE = deque(maxlen=32)


def process():
    while True:
        job = JOBS.get()
        DONE.append(job)
        JOBS.task_done()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, code, **values):
        data = json.dumps(dict(revision=REVISION, **values)).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if ROLE == "api" and self.path == "/version":
            return self.reply(200)
        match = re.fullmatch(r"/(jobs|result)/([0-9a-f]{32})", self.path)
        if not match:
            return self.reply(404)
        action, job = match.groups()
        if ROLE == "worker" and action == "result":
            return self.reply(200, job=job, processed=job in DONE)
        if ROLE == "api" and action == "jobs":
            try:
                with urlopen(f"{WORKER}/enqueue/{job}", data=b"", timeout=1):
                    pass
                for _ in range(20):
                    with urlopen(f"{WORKER}/result/{job}", timeout=1) as response:
                        result = json.load(response)
                    if result.get("processed") and result.get("revision") == REVISION:
                        return self.reply(200, job=job, processed=True)
                    time.sleep(0.025)
            except OSError:
                pass
            return self.reply(503)
        self.reply(404)

    def do_POST(self):
        match = re.fullmatch(r"/enqueue/([0-9a-f]{32})", self.path)
        if ROLE != "worker" or not match:
            return self.reply(404)
        try:
            JOBS.put_nowait(match.group(1))
        except queue.Full:
            return self.reply(503)
        self.reply(202)


if __name__ == "__main__":
    if ROLE == "worker":
        threading.Thread(target=process, daemon=True).start()
    # Docker sends SIGTERM to PID 1. Stop accepting requests, then wait for
    # existing handlers instead of forcing the entire Docker stop timeout.
    with ThreadingHTTPServer(("0.0.0.0", 8080 if ROLE == "api" else 8081), Handler) as server:
        server.daemon_threads = False

        def stop(*_):
            # shutdown must run on a different thread from serve_forever.
            threading.Thread(target=server.shutdown, daemon=True).start()

        signal.signal(signal.SIGTERM, stop)
        server.serve_forever(poll_interval=0.05)
