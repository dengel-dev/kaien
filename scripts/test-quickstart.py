"""Offline bootstrap, recording and MCP boundary tests. No network or root."""
import hashlib
import http.client
import json
import re
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

HERE = Path(__file__).resolve().parent
INSTALLER = HERE / "get-kaien.sh"
ADAPTER = HERE / "preview-mcp.py"
RECORDER = HERE / "record-quickstart.py"


class Bootstrap(unittest.TestCase):
    def plan(self, cpu="x86_64", libc="2.36", *args):
        program = """
        uname() { if [[ $1 == -s ]]; then echo Linux; else echo "$CPU"; fi; }
        getconf() { echo "glibc $LIBC"; }
        systemctl() { exit 97; }
        apt-get() { exit 98; }
        source "$1" --dry-run "${@:2}"
        """
        return subprocess.run(["bash", "-c", program, "test", str(INSTALLER), *args],
                              env={"CPU": cpu, "LIBC": libc}, text=True, capture_output=True)

    def test_plans(self):
        for cpu, libc, name in (("x86_64", "2.36", "x86_64-bookworm"),
                                ("amd64", "2.39", "x86_64-bookworm"),
                                ("arm64", "2.39", "aarch64-bookworm"),
                                ("aarch64", "2.36", "aarch64-bookworm")):
            result = self.plan(cpu, libc)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(f"kaien-0.13.0-linux-{name}.tar.gz", result.stdout)
        self.assertIn("Stop Kaien", self.plan("arm64", "2.39", "--uninstall").stdout)
        self.assertEqual(self.plan("i686").returncode, 1)
        self.assertEqual(self.plan("x86_64", "2.39", "--insecure").returncode, 1)

    def test_readme_media(self):
        root = HERE.parent
        readme = (root / "README.md").read_text()
        sources = re.findall(r'(?:src|srcset)="(docs/media/[^"]+)"', readme)
        self.assertIn("docs/media/quickstart.svg", sources)
        for src in sources:
            self.assertTrue((root / src).is_file(), src)

    def test_transcripts(self):
        root = HERE.parent
        readme = (root / "README.md").read_text()
        quickstart = readme.split("## Quick start", 1)[1].split("[Watch at full size", 1)[0]
        blocks = re.findall(r"^```sh\n(.*?)\n```$", quickstart, re.MULTILINE | re.DOTALL)
        self.assertEqual(len(blocks), 3)
        self.assertLess(readme.index("docs/installation.md#manual-verified-install"), readme.index(blocks[0]))
        commands = []
        for block in blocks:
            # Leave room for GitHub's copy button on a 320px screen.
            self.assertLessEqual(max(map(len, block.splitlines())), 20)
            # Join escaped lines before normalizing whitespace for the recorded commands.
            command = block.replace("\\\n", "").replace("|\n", "| ")
            self.assertNotIn("\n", command)
            commands.append(" ".join(command.split()))
        logs = list((root / "docs/media").rglob("*.cast"))
        self.assertEqual(len(logs), 8)
        for log in logs:
            data = log.read_text()
            _, *events = [json.loads(row) for row in data.splitlines()]
            self.assertLess(events[-1][0], 300)
            self.assertNotIn("kaien_agent_", data)
            self.assertEqual(data.count("gpgv: Good signature"), 2)
            self.assertIn(commands[0], data)
            self.assertIn(commands[1], data)
            self.assertIn("Live: https://", events[-3][2])
            host = events[-3][2].split("https://")[1].split("/")[0]
            self.assertIn(commands[2].replace("hello.example.org", host), events[-2][2])
            self.assertIn("<title>Welcome to nginx!</title>", events[-1][2])

    def test_direct_arm64_evidence(self):
        root = HERE.parent
        media = root / "docs/media/arm64-vps"
        for path, os_name in ((media, "Ubuntu 24.04"), (media / "debian-12", "Debian GNU/Linux 12")):
            with self.subTest(system=os_name):
                self.check_direct_run(root, path, os_name)

    def test_release_evidence(self):
        root = HERE.parent
        for arch in ("arm64", "x86_64"):
            with self.subTest(architecture=arch):
                media = root / "docs/media/0.10.0" / arch
                self.check_direct_run(root, media, "Debian GNU/Linux 12", arch)
                report = json.loads((media / "checks.json").read_text())
                self.assertEqual(report["version"], "0.10.0")
                self.assertFalse(report["tcp_relay"])
                self.assertIn("kaien 0.10.0", (media / "direct.cast").read_text())
                self.assertEqual(report["cleanup"]["instance"], "terminated")
                for check in report["tests"]:
                    self.assertRegex(check["certificate_sha256"], r"^[0-9a-f]{64}$")
                if arch == "arm64":
                    replay = (root / "docs/media/quickstart.svg").read_text()
                    self.assertIn(f'dur="{round(report["timing_seconds"] * 1000)}ms"', replay)
                    self.assertIn(report["tests"][1]["host"], replay)

    def check_direct_run(self, root, media, os_name, arch="arm64"):
        report = json.loads((media / "checks.json").read_text())
        self.assertIn(os_name, report["server"])
        recording = (media / "direct.cast").read_bytes()
        self.assertEqual(hashlib.sha256(recording).hexdigest(), report["sha256"]["direct.cast"])
        self.assertEqual(report["guest"]["architecture"], arch)
        self.assertTrue(report["guest"]["autoassigned_public_IP_matches_DNS"])
        elapsed = report["timing_seconds"]
        self.assertLess(json.loads(recording.splitlines()[-1])[0], elapsed)
        self.assertLess(elapsed, 300)
        self.assertEqual(report["logs"]["timed.log"][-1], f"Verified externally after {elapsed}s")
        docs = ["docs/cold-start.md"]
        if report.get("version") == "0.10.0":
            docs.append("README.md")
        for doc in docs:
            text = (root / doc).read_text()
            self.assertIn(f"{elapsed} s", text)
            for name in ("direct.cast", "checks.json"):
                self.assertIn(f"]({(media / name).relative_to((root / doc).parent)})", text)
        self.assertEqual(len(report["tests"]), 2)
        live = json.loads(recording.splitlines()[-3])[2]
        self.assertIn(f"Live: https://{report['tests'][1]['host']}/", live)
        for check in report["tests"]:
            self.assertTrue(check["direct_dns"])
            self.assertTrue(check["guest_certificate_matches"])
            self.assertEqual(check["status"], 200)
            self.assertEqual(check["tls_verify_result"], 0)


class Adapter(unittest.TestCase):
    def test_reject_unsafe_credentials_and_foreign_session(self):
        with tempfile.TemporaryDirectory() as work:
            token = Path(work) / "token"
            token.write_text("kaien_agent_fixture")
            cert = Path(work) / "cert"
            with patch.object(sys, "argv", [str(ADAPTER), str(cert), str(token)]), \
                    patch.object(http.client, "HTTPSConnection") as https, \
                    patch("ssl.SSLContext") as tls, patch("ssl.PEM_cert_to_DER_cert", return_value=b"pin"):
                token.chmod(0o644)
                with self.assertRaisesRegex(SystemExit, "private token file"):
                    runpy.run_path(str(ADAPTER), run_name="__main__")
                https.assert_not_called()
                token.chmod(0o600)
                cert.write_text("fixture")
                tls.return_value.verify_flags = 0
                conn = https.return_value
                conn.sock.getpeercert.return_value = b"wrong"
                with self.assertRaisesRegex(SystemExit, "certificate"):
                    runpy.run_path(str(ADAPTER), run_name="__main__")
                conn.request.assert_not_called()
                conn.sock.getpeercert.return_value = b"pin"
                response = conn.getresponse.return_value
                response.status = 200
                response.headers.get_content_type.return_value = "text/event-stream"
                response.__iter__.return_value = [b"event: endpoint\n", b"data: https://other.invalid/\n", b"\n"]
                with self.assertRaisesRegex(SystemExit, "session endpoint"):
                    runpy.run_path(str(ADAPTER), run_name="__main__")
                self.assertEqual(conn.request.call_count, 1)
                self.assertEqual(conn.request.call_args.args, ("GET", "/mcp/sse"))


class Recorder(unittest.TestCase):
    def test_requires_exact_requested_release_before_continuing(self):
        for reported in ("0.13.0", "0.12.0", "0.13.0-rc.1"):
            with self.subTest(reported=reported), tempfile.TemporaryDirectory() as work:
                out = Path(work) / "run.cast"
                child = Mock(exitstatus=0, after="fixture")

                def expect(patterns):
                    if isinstance(patterns, list) and patterns[0].startswith("kaien "):
                        child.after = f"kaien {reported}"
                        return 0 if re.search(patterns[0], child.after + "\r\n") else 1
                    return 0

                child.expect.side_effect = expect
                pexpect = SimpleNamespace(spawn=Mock(return_value=child), EOF=object(),
                                          TIMEOUT=object(), ExceptionPexpect=RuntimeError)
                argv = [str(RECORDER), "vps", "panel.example.org", "hello.example.org",
                        "ops@example.org", "--version", "0.13.0", "--out", str(out)]
                with patch.dict(sys.modules, {"pexpect": pexpect}), patch.object(sys, "argv", argv), \
                        patch.object(subprocess, "check_output", return_value=b"<title>Welcome to nginx!</title>\n200 0"), \
                        patch("builtins.print"):
                    if reported == "0.13.0":
                        runpy.run_path(str(RECORDER), run_name="__main__")
                        self.assertEqual(json.loads(out.read_text().splitlines()[0])["title"],
                                         "Kaien 0.13.0 | Fresh VPS to HTTPS")
                    else:
                        with self.assertRaisesRegex(SystemExit, "Stopped waiting for kaien"):
                            runpy.run_path(str(RECORDER), run_name="__main__")
                        self.assertFalse(out.exists())
                        self.assertEqual(pexpect.spawn.call_count, 2)


if __name__ == "__main__":
    unittest.main()
