"""Offline checks for the disposable Docker controller helper (no root required)."""
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import sys
import subprocess as sp
from tempfile import TemporaryDirectory, TemporaryFile
import tomllib
import unittest
from unittest.mock import patch, Mock

if __package__:
    from . import controller as c
else:
    import controller as c


class ControllerTests(unittest.TestCase):
    def test_child_page_policy_survives_exec(self):
        native = os.environ.get("KAIEN_REQUIRE_NATIVE_PROCFS") == "1"
        if sys.platform != "linux" and not native:
            self.skipTest("requires Linux prctl")
        self.assertEqual(sys.platform, "linux")
        launcher = Path(__file__).with_name("base_pages.py")
        def policy():
            return next((line for line in Path("/proc/self/status").read_text().splitlines()
                         if line.startswith("THP_enabled:")), None)
        before = policy()
        cmd = [sys.executable, "-IS", str(launcher), "cat", "/proc/self/status"]
        if before is None:
            # A restricted kernel must reject the launch, never run it unprotected.
            self.assertFalse(native, "native benchmark requires THP_enabled")
            result = sp.run(cmd, text=True, capture_output=True)
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stdout, "")
            self.assertEqual(result.stderr.strip(),
                             "cannot disable transparent huge pages for this process")
        else:
            self.assertRegex(sp.check_output(cmd, text=True), r"(?m)^THP_enabled:\s+0$")
        self.assertEqual(policy(), before)

    def test_training_asset_matches_go_probe(self):
        self.assertEqual(hashlib.sha256(c._training_asset()).hexdigest(),
                         "f16465d5b5b6abf6ba2d79a93e3f2e46b44921c02a5649c7a59edd7140f7d382")

    def test_strict_addresses_and_worker_policy(self):
        for addr in ["127.0.0.1", "8.8.8.8", "169.254.1.1", "0.0.0.0", "224.1.1.1", "::1", "10.0.0.1;"]:
            with self.assertRaises(ValueError):
                c._private(addr)
        self.assertEqual(c._private("10.213.88.31"), "10.213.88.31")
        for args in [dict(workers=0), dict(workers=65), dict(client_ip="10.213.88.31"), dict(work_stealing="yes")]:
            with self.assertRaises(ValueError), c.controller("10.213.88.31", **args):
                self.fail("guard was skipped")

    def test_config_uses_synthetic_credentials_and_no_provider(self):
        a = tomllib.loads(c._config(Path("/tmp/fixture"), "cli"))
        b = tomllib.loads(c._config(Path("/tmp/fixture"), "cli"))
        self.assertTrue(a["domain"].endswith(".invalid"))
        self.assertFalse(a["github_enabled"] or a["dengel_enabled"])
        self.assertTrue(a["acme_staging"])
        self.assertEqual(a["data_dir"], "/tmp/fixture/state")
        self.assertEqual(a["https_port"], 18443)
        self.assertEqual(len(base64.b64decode(a["encryption_key"], validate=True)), 32)
        self.assertNotEqual(a["encryption_key"], b["encryption_key"])

    def test_seed_real_migrations_and_refuse_existing_app(self):
        schema = Path(__file__).resolve().parents[4] / "crates/kaien-state/src/schema.rs"
        with TemporaryDirectory() as tmp:
            db = Path(tmp) / "kaien.db"
            with self.assertRaises(sqlite3.OperationalError):
                c._seed(db, "c1")
            with c.closing(sqlite3.connect(db)) as conn:
                for migration in re.findall(r'r#"(.*?)"#,', schema.read_text().split("];")[0], re.S):
                    conn.executescript(migration)
            c._seed(db, "c1")
            with self.assertRaises(RuntimeError):
                c._seed(db, "c2")
            with c.closing(sqlite3.connect(db)) as conn:
                domain, port, status, build = conn.execute("SELECT domain,port,status,build FROM apps").fetchone()
            self.assertEqual((domain, port), ("app.test", 19000))
            self.assertEqual(json.loads(status)["container_ids"], ["c1"])
            self.assertEqual(json.loads(build)["build_args"], [])

    def test_only_named_running_fixture_origin(self):
        with patch.object(c.sp, "check_output") as inspect:
            good = "a" * 64 + " true kaien-gap-app:local 172.18.0.2"
            inspect.return_value = good
            self.assertEqual(c._origin(), ("a" * 64, "172.18.0.2"))
            self.assertEqual(inspect.call_args.args[0][-1], "kaien-gap-origin")
            for bad in [good.replace("true", "false"), good.replace("local", "latest"),
                        good.replace("172.18.0.2", "8.8.8.8"), ""]:
                inspect.return_value = bad
                with self.assertRaises((ValueError, RuntimeError)):
                    c._origin()

    def test_firewall_only_removes_its_own_table_on_failure(self):
        with patch.object(c.sp, "run") as run:
            with self.assertRaises(TimeoutError), c._filter("10.0.0.1", "10.0.0.2", "172.18.0.2", 123456):
                raise TimeoutError
            self.assertEqual(run.call_count, 2)
            rules = run.call_args_list[0].kwargs["input"]
            name = run.call_args_list[1].args[0][-1]
            self.assertIn("create table inet " + name, rules)
            self.assertIn("meta skuid 123456 drop", rules)
            self.assertIn("ip saddr != 10.0.0.2", rules)
            self.assertEqual(run.call_args_list[1].args[0], ["nft", "delete", "table", "inet", name])
            self.assertNotIn("flush", rules)

    def test_private_sanitized_failure_log(self):
        with TemporaryDirectory() as tmp, TemporaryFile() as log:
            log.write(b"token=synthetic-secret\nFatal: failure in /temporary on 10.1.1.1\n")
            c._diagnostic(log, Path(tmp), Path("/temporary"), "cli")
            out, = Path(tmp).iterdir()
            self.assertEqual(out.stat().st_mode & 0o777, 0o600)
            self.assertEqual(out.read_text(), "Fatal: failure in [state] on [redacted]")

    def test_export_only_one_regular_profile(self):
        with TemporaryDirectory() as tmp:
            src, dst = Path(tmp) / "in", Path(tmp) / "out"
            src.mkdir()
            dst.mkdir()
            f = src / "controller.profraw"
            f.symlink_to(Path(__file__).resolve())
            with self.assertRaises(OSError):
                c._copy_profile(src, dst)
            f.unlink()
            f.touch()
            with self.assertRaises(RuntimeError):
                c._copy_profile(src, dst)
            f.write_bytes(b"fixture")
            c._copy_profile(src, dst)
            self.assertEqual((dst / f.name).read_bytes(), b"fixture")
            with self.assertRaises(FileExistsError):
                c._copy_profile(src, dst)

    def test_stops_only_supplied_process_and_reaps(self):
        proc = Mock()
        proc.poll.return_value = None
        proc.wait.side_effect = [sp.TimeoutExpired("kaien", 5), -9]
        c._stop(proc)
        proc.terminate.assert_called_once_with()
        proc.kill.assert_called_once_with()
        self.assertEqual(proc.wait.call_count, 2)


if __name__ == "__main__":
    unittest.main()
