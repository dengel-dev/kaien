"""Run each installed adapter against a temporary TLS/SSE listener on loopback."""
import json
import queue
import selectors
import ssl
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

TOKEN = "kaien_agent_local_fixture"
SESSION = "/mcp/message?sessionId=12345678-1234-1234-abcd-123456789abc"
COMMANDS = sys.argv[1:]


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def authorized(self):
        value = self.headers.get("Authorization")
        self.server.requests.append((self.command, self.path, value))
        if value == "Bearer " + TOKEN:
            return True
        self.send_error(401)
        return False

    def do_GET(self):
        if not self.authorized():
            return
        if self.path != "/mcp/sse":
            return self.send_error(404)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        messages = self.server.messages
        self.wfile.write(f"event: endpoint\ndata: {self.server.endpoint}\n\n".encode())
        while True:
            message = messages.get(timeout=15)
            if message is None:
                break
            self.wfile.write(f"event: message\ndata: {json.dumps(message)}\n\n".encode())
        self.close_connection = True

    def do_POST(self):
        if not self.authorized():
            return
        if self.path != SESSION:
            return self.send_error(404)
        msg = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.send_response(202)
        self.send_header("Content-Length", "0")
        self.send_header("Connection", "close")
        self.end_headers()
        if 'id' in msg:
            self.server.messages.put(dict(jsonrpc="2.0", id=msg["id"], result=self.server.results[msg["method"]]))


class Adapter(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        home = Path(tmp.name)
        self.token = home / "agent.token"
        self.token.write_text(TOKEN)
        self.token.chmod(0o600)
        self.cert = home / "server.pem"
        self.other = home / "other.pem"
        for cert in (self.cert, self.other):
            subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                            "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1",
                            "-days", "1", "-keyout", str(cert)+".key", "-out", str(cert)],
                           check=True, capture_output=True)
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.load_cert_chain(self.cert, str(self.cert)+".key")
        server = self.server = ThreadingHTTPServer(("127.0.0.1", 17800), Handler)
        self.addCleanup(server.server_close)
        server.socket = ctx.wrap_socket(server.socket, server_side=True)
        server.results = {"initialize": {"protocolVersion": "2025-03-26", "serverInfo": {"name": "fixture", "version": "1"}, "capabilities": {"tools": {}}}, "tools/list": {"tools": []}}
        server.endpoint = SESSION
        server.requests = []
        server.messages = queue.Queue()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.shutdown)
        self.addCleanup(server.messages.put, None)

    def rejected(self, command, cert, token):
        result = subprocess.run([command, cert, token], input=b"{}\n", capture_output=True, timeout=8)
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn(TOKEN.encode(), result.stderr + result.stdout)
        self.assertFalse(result.stdout)

    def test_credentials(self):
        link = self.token.with_suffix(".link")
        link.symlink_to(self.token)
        for command in COMMANDS:
            self.rejected(command, self.other, self.token)
            self.rejected(command, self.cert, link)
            self.token.chmod(0o644)
            self.rejected(command, self.cert, self.token)
            self.token.chmod(0o600)
            self.token.write_text(TOKEN + " " * 4097 + "extra")
            self.rejected(command, self.cert, self.token)
            self.token.write_text(TOKEN)
        self.assertFalse(self.server.requests)

    def test_foreign_endpoint(self):
        self.server.endpoint = "https://example.invalid" + SESSION
        for command in COMMANDS:
            self.rejected(command, self.cert, self.token)
        self.assertEqual([r[0] for r in self.server.requests], ["GET"] * len(COMMANDS))

    def test_exchange(self):
        for command in COMMANDS:
            self.server.messages = queue.Queue()
            self.server.requests.clear()
            with subprocess.Popen([command, self.cert, self.token], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
                try:
                    for i, method in enumerate(["initialize", "notifications/initialized", "tools/list"]):
                        obj = {"jsonrpc":"2.0", "method":method, "params":{}}
                        if i != 1:
                            obj["id"] = i
                        proc.stdin.write((json.dumps(obj)+"\n").encode())
                        proc.stdin.flush()
                        if i == 1:
                            continue
                        with selectors.DefaultSelector() as sel:
                            sel.register(proc.stdout, selectors.EVENT_READ)
                            self.assertTrue(sel.select(timeout=6), command)
                        line = proc.stdout.readline()
                        self.assertTrue(line, command)
                        self.assertEqual(json.loads(line), dict(jsonrpc="2.0", id=i, result=self.server.results[method]))
                    proc.stdin.close()
                    self.assertEqual(proc.wait(timeout=5), 0)
                    self.assertNotIn(TOKEN.encode(), proc.stderr.read())
                finally:
                    self.server.messages.put(None)
                    if proc.poll() is None:
                        proc.kill()
            self.assertEqual([r[0] for r in self.server.requests], ["GET","POST","POST","POST"])


if __name__ == "__main__":
    if not COMMANDS:
        sys.exit("Pass one or more installed adapter executable paths")
    unittest.main(argv=[sys.argv[0]], verbosity=2)
