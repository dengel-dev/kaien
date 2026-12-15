"""Exercise SIGTERM during an accepted request without publishing a port."""

import os
import socket
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

APP = Path(__file__).resolve().parents[3] / "examples/preview/app.py"
BOOT = """
import http.server, runpy, sys

class Local(http.server.ThreadingHTTPServer):
    def __init__(self, addr, handler):
        super().__init__(("127.0.0.1", 0), handler)
        print(self.server_port, flush=True)

    def serve_forever(self, *args, **kwargs):
        print('serving', flush=True)
        return super().serve_forever(*args, **kwargs)

    def finish_request(self, *args):
        print('accepted', flush=True)
        return super().finish_request(*args)

http.server.ThreadingHTTPServer = Local
runpy.run_path(sys.argv[1], run_name="__main__")
"""


class Shutdown(unittest.TestCase):
    def test_handler_finishes_before_process_exits(self):
        for role in ["api", "worker"]:
            with self.subTest(role=role), tempfile.TemporaryDirectory() as work:
                Path(work, "kaien-revision").write_text("candidate")
                with subprocess.Popen(
                    [sys.executable, "-B", "-c", BOOT, str(APP)],
                    cwd=work,
                    env={
                        **os.environ,
                        "KAIEN_ROLE": role,
                        "KAIEN_WORKER": "http://127.0.0.1",
                    },
                    text=True,
                    stdout=subprocess.PIPE,
                ) as child:
                    try:
                        port = int(child.stdout.readline())
                        self.assertEqual(child.stdout.readline().strip(), "serving")
                        with socket.create_connection(
                            ("127.0.0.1", port), timeout=3
                        ) as sock:
                            sock.sendall(b"GET /version HTTP/1.0\r\n")
                            self.assertEqual(
                                child.stdout.readline().strip(), "accepted"
                            )
                            child.terminate()
                            with self.assertRaises(subprocess.TimeoutExpired):
                                child.wait(timeout=0.15)
                            sock.sendall(b"\r\n")
                            self.assertIn(b'"candidate"', sock.makefile("rb").read())
                            self.assertEqual(child.wait(timeout=3), 0)
                    finally:
                        if child.poll() is None:
                            child.kill()


if __name__ == "__main__":
    unittest.main()
