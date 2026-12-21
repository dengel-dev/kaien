"""Check the migration report and, optionally, build and serve disposable examples."""
import argparse
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from urllib.request import build_opener, ProxyHandler

EXAMPLES = Path(__file__).resolve().parents[1] / "examples" / "vercel"


def verify_native(source, expected):
    with tempfile.TemporaryDirectory() as tmp:
        app = Path(tmp) / "app"
        shutil.copytree(source, app)
        env = dict(os.environ, HOST="127.0.0.1", NITRO_HOST="127.0.0.1",
                   NEXT_TELEMETRY_DISABLED="1", NUXT_TELEMETRY_DISABLED="1",
                   ASTRO_TELEMETRY_DISABLED="1", **expected.get("preview_env", {}))
        install = "ci" if (app / "package-lock.json").is_file() else "install"
        subprocess.run(["npm", install, "--no-audit", "--no-fund", "--ignore-scripts"],
                           check=True, cwd=app, env=env)
        subprocess.run(["npm", "run", "build"], check=True, cwd=app, env=env)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = str(sock.getsockname()[1])
        env["PORT"] = port
        command = ["npm", "start"]
        if expected["framework"] == "next":
            command += ["--", "--hostname", "127.0.0.1"]
        if expected["output"] == "dist":
            command = [sys.executable, "-m", "http.server", port, "--directory", "dist", "--bind", "127.0.0.1"]
        opener = build_opener(ProxyHandler({}))
        server = subprocess.Popen(command, cwd=app, env=env, start_new_session=True)
        try:
            for path, (code, marker) in expected["native"].items():
                for attempt in range(100):
                    try:
                        with opener.open("http://127.0.0.1:" + port + path, timeout=2) as res:
                            data = res.read().decode()
                            assert res.status == code and marker in data, path
                            if path == "/" and "preview_env" in expected:
                                assert expected["preview_env"]["GREETING"] in data
                        break
                    except OSError:
                        if server.poll() is not None or attempt == 99:
                            raise
                        time.sleep(.1)
        finally:
            if server.poll() is None:
                os.killpg(server.pid, signal.SIGTERM)
            server.wait(timeout=10)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kaien", type=Path)
    parser.add_argument("--native", action="store_true", help="install packages and run the five example builds locally")
    args = parser.parse_args()
    for spec in sorted(EXAMPLES.rglob("expected.json")):
        expected = json.loads(spec.read_text())
        cmd = [args.kaien.resolve(), "migrate", "vercel", "--analyze", "--json", spec.parent]
        raw = subprocess.check_output(cmd)
        assert raw == subprocess.check_output(cmd)
        report = json.loads(raw)
        assert report["schema"] == 1 and not report["partial"]
        blocked = [i["detail"] for i in report["findings"] if i["status"] == "blocked"]
        if "blocked" in expected:
            assert all(any(name in reason for reason in blocked) for name in expected["blocked"])
        else:
            assert not blocked and report["framework"] == expected["framework"]
            assert report["output"] == expected["output"] and report["build"]
            assert report["variables"] == sorted(expected.get("preview_env", {}))
            if args.native:
                verify_native(spec.parent, expected)
        print("PASS", spec.parent.relative_to(EXAMPLES), flush=True)
