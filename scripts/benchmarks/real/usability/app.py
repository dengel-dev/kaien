"""Disposable benchmark only. No management operations or secret logging."""

import json
import os
import re
import subprocess
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path


def query(sql):
    env = {"PATH": os.environ["PATH"], "PGCONNECT_TIMEOUT": "3"}
    # Keep the connection URI out of process arguments and error messages.
    from urllib.parse import unquote, urlsplit

    url = urlsplit(os.environ["DATABASE_URL"])
    if url.scheme not in ("postgres", "postgresql") or not url.path.startswith("/"):
        raise ValueError
    env.update(
        PGHOST=unquote(url.hostname or ""),
        PGPORT=str(url.port or 5432),
        PGUSER=unquote(url.username or ""),
        PGPASSWORD=unquote(url.password or ""),
        PGDATABASE=unquote(url.path[1:]),
    )
    if not all(env[k] for k in ("PGHOST", "PGDATABASE", "PGUSER")):
        raise ValueError
    return subprocess.check_output(
        ["psql", "-XAtqw", "-v", "ON_ERROR_STOP=1", "-c", sql],
        env=env,
        text=True,
        timeout=5,
        stderr=subprocess.DEVNULL,
    ).strip()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def respond(self, code, **data):
        payload = json.dumps(data).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        if self.path == "/version":
            return self.respond(200, commit=Path("commit").read_text().strip())
        if self.path in ("/", "/health"):
            return self.respond(200, revision=self.server.revision)
        if self.path == "/work":
            broken = self.server.revision == "broken"
            return self.respond(
                503 if broken else 200,
                revision=self.server.revision,
                processed=not broken,
            )
        self.database(False)

    def do_POST(self):
        self.database(True)

    def database(self, insert):
        marker = re.fullmatch(r"/db/([0-9a-f]{32})", self.path)
        if not marker:
            return self.respond(404)
        nonce = marker[1]
        try:
            if insert:
                query(
                    "CREATE TABLE IF NOT EXISTS ux_proof (nonce text PRIMARY KEY); "
                    f"INSERT INTO ux_proof VALUES ('{nonce}')"
                )
            value = query(f"SELECT nonce FROM ux_proof WHERE nonce='{nonce}'")
            return self.respond(
                200 if value == nonce else 404,
                nonce=value,
                revision=self.server.revision,
            )
        except (KeyError, ValueError, OSError, subprocess.SubprocessError):
            return self.respond(503, error="database unavailable")


def server(address, revision):
    httpd = HTTPServer(address, Handler)
    httpd.revision = revision
    return httpd


if __name__ == "__main__":
    server(("0.0.0.0", 80), Path("revision").read_text().strip()).serve_forever()
