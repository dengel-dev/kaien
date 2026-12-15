import http.client
import importlib.util
import os
import subprocess
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

import usability as u

spec = importlib.util.spec_from_file_location(
    "fixture", Path(__file__).with_name("usability") / "app.py"
)
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)
BASE = "sha256:" + "a" * 64
NEW = "sha256:" + "b" * 64


class Observation(unittest.TestCase):
    def run_steps(self, task, *lines, probe=lambda k, i: True):
        self.log = []
        with patch.object(u, "source_commit", side_effect=lambda origin, rev: rev):
            return u.observe(task, lines, probe, self.log.append, origin=Path("."))

    def test_isolated_git_push(self):
        with tempfile.TemporaryDirectory() as root:
            origin = Path(root) / "origin.git"
            work = Path(root) / "work"

            def git(*args):
                return subprocess.check_output(
                    [
                        "git",
                        "-c",
                        "user.name=Test",
                        "-c",
                        "user.email=test@example.test",
                        "-c",
                        "core.hooksPath=/dev/null",
                        *args,
                    ],
                    cwd=root,
                    text=True,
                    env={
                        "PATH": os.environ["PATH"],
                        "HOME": root,
                        "GIT_CONFIG_NOSYSTEM": "1",
                    },
                    stderr=subprocess.DEVNULL,
                    timeout=10,
                )

            git("init", "-b", "main", "--bare", origin)
            git("init", "-b", "main", work)

            def events():
                for stage in ("first", "auto"):
                    (work / "revision").write_text(stage)
                    git("-C", work, "add", "revision")
                    git("-C", work, "commit", "-m", stage)
                    git("-C", work, "push", origin, "refs/heads/main:refs/heads/main")
                    if stage == "auto":
                        yield "push"
                    yield stage + " " + (BASE if stage == "first" else NEW)

            log = []
            self.assertTrue(
                u.observe(
                    "git",
                    events(),
                    lambda stage, image: True,
                    log.append,
                    origin=origin,
                )
            )
            self.assertIn(
                "push " + u.source_commit(origin, "auto"), [e["event"] for e in log]
            )
            with self.assertRaises(ValueError):
                u.source_commit(origin, "first")

    def test_interventions(self):
        self.assertTrue(
            self.run_steps("first", "empty", "config", "intervention", "first " + BASE)
        )
        self.assertEqual(self.log[-1]["config"], 1)
        self.assertEqual(self.log[-1]["intervention"], 1)
        for task, events in (
            ("agent", ["auto " + BASE, "intervention"]),
            ("git", ["first " + BASE, "push", "config"]),
        ):
            self.assertFalse(self.run_steps(task, *events))
            self.assertEqual(self.log[-1]["event"], "assisted")

    def test_recovery_guards(self):
        for task, steps in (
            ("recovery", ["broken " + NEW, "diagnose"]),
            ("agent", ["candidate " + NEW]),
        ):
            before = ["auto " + BASE, *steps]
            self.assertFalse(self.run_steps(task, *before))
            self.assertFalse(self.run_steps(task, *before, "restore " + NEW))
            self.assertFalse(
                self.run_steps(
                    task, *before, "restore " + BASE, probe=lambda k, i: k != "restore"
                )
            )
            self.assertTrue(self.run_steps(task, *before, "restore " + BASE))

    def test_invalid_input_never_logged(self):
        with self.assertRaises(ValueError):
            self.run_steps("first", "empty", "first secret")
        self.assertNotIn("secret", str(self.log))
        self.assertFalse(self.run_steps("git", "unsupported"))
        self.assertFalse(self.run_steps("git", "first " + BASE, "push", "auto " + BASE))

    def test_runtime_identity(self):
        with patch.object(
            u.subprocess,
            "check_output",
            side_effect=["id", "true " + NEW, "id", "true " + BASE, "id1\nid2"],
        ):
            self.assertFalse(u.running(BASE))
            self.assertTrue(u.running(BASE))
            self.assertFalse(u.running(BASE))

    def start_fixture(self, revision):
        srv = fixture.server(("127.0.0.1", 0), revision)
        thread = threading.Thread(target=srv.serve_forever, args=(0.01,), daemon=True)
        thread.start()
        self.addCleanup(srv.server_close)
        self.addCleanup(thread.join)
        self.addCleanup(srv.shutdown)
        return http.client.HTTPConnection(*srv.server_address, timeout=6)

    def test_service_health_alone_is_insufficient(self):
        c = self.start_fixture("broken")
        self.assertTrue(u.verify(c, "broken"))
        self.assertFalse(u.verify(c, "restore"))
        c = self.start_fixture("auto")
        self.assertTrue(u.verify(c, "restore"))
        with patch.dict(os.environ, {}, clear=True):
            self.assertFalse(u.verify(c, "roundtrip"))

    def test_local_workflow_probes(self):
        routes = {
            k: self.start_fixture(k) for k in ("first", "broken", "auto", "candidate")
        }

        def probe(stage, image):
            return u.verify(routes["auto" if stage == "restore" else stage], stage)

        for task, steps in (
            ("first", ["empty", "first " + BASE]),
            ("git", ["first " + BASE, "push", "auto " + NEW]),
            ("agent", ["auto " + BASE, "candidate " + NEW, "restore " + BASE]),
            (
                "recovery",
                ["auto " + BASE, "broken " + NEW, "diagnose", "restore " + BASE],
            ),
        ):
            with self.subTest(task=task):
                self.assertTrue(self.run_steps(task, *steps, probe=probe))
                self.assertEqual(self.log[-1]["event"], "verified")

    @unittest.skipUnless(
        os.getenv("UX_LOCAL_POSTGRES") == "1", "requires local PostgreSQL tools"
    )
    def test_real_postgres(self):
        with tempfile.TemporaryDirectory(dir="/tmp") as directory:
            data = Path(directory) / "cluster"
            env = {"PATH": os.environ["PATH"], "LC_ALL": "C", "HOME": directory}

            def pg(*args):
                return subprocess.check_output(args, env=env, text=True, timeout=30)

            pg(
                "initdb",
                "-D",
                data,
                "-U",
                "fixture",
                "--auth-local=trust",
                "--auth-host=reject",
            )
            pg(
                "pg_ctl",
                "-D",
                data,
                "-l",
                directory + "/log",
                "-o",
                f"-c listen_addresses='' -k {directory}",
                "-w",
                "start",
            )
            try:
                # Socket-only test. No network listener or existing database.
                from urllib.parse import quote

                uri = "postgresql://fixture@" + quote(directory, safe="") + "/postgres"
                with patch.dict(os.environ, {"DATABASE_URL": uri}):
                    self.assertTrue(u.verify(self.start_fixture("auto"), "roundtrip"))
                self.assertEqual(
                    pg(
                        "psql",
                        "-XAt",
                        "-h",
                        directory,
                        "-U",
                        "fixture",
                        "-d",
                        "postgres",
                        "-c",
                        "select count(*) from ux_proof",
                    ).strip(),
                    "1",
                )
            finally:
                pg("pg_ctl", "-D", data, "-m", "fast", "-w", "stop")
