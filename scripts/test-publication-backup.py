"""Isolated archive tests. Set KAIEN_BIN to a built binary for the legacy drill."""
import base64
import importlib.util
import json
import os
from contextlib import closing
from pathlib import Path
import secrets
import shutil
import sqlite3
import subprocess
import tarfile
import tempfile
import unittest
import uuid

SCRIPTS = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("backup", SCRIPTS / "kaien-publication-backup.py")
backup = importlib.util.module_from_spec(spec)
spec.loader.exec_module(backup)


class Archive(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory(dir="/tmp")
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        self.source = self.root / "source"
        self.staged = self.root / "var"
        self.etc = self.root / "etc"
        for directory in (self.source, self.staged, self.etc):
            directory.mkdir(mode=0o700)
        with closing(sqlite3.connect(self.source / "kaien.db")) as db:
            db.execute("CREATE TABLE deployment_receipts(id)")
        self.name = "a" * 64 + ".json"
        self.records = {
            "publication-control": {"paused": True, "generation": str(uuid.uuid4())},
            "publication-attempts": {"baseline": str(uuid.uuid4()), "job": str(uuid.uuid4()),
                                     "commit": "b" * 40},
        }
        for kind, record in self.records.items():
            (self.source / kind).mkdir()
            (self.source / kind / self.name).write_text(json.dumps(record))

    def archive(self):
        archive = self.root / "data.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            tar.add(self.etc, "etc")
            tar.add(self.staged, "var")
        return archive

    def unpack(self, legacy=False):
        target = self.root / str(uuid.uuid4())
        target.mkdir(mode=0o700)
        backup.unpack(self.archive(), target, legacy)
        return target / "var"

    def test_scheduled_push_candidates_are_included_and_validated(self):
        record = {"baseline": str(uuid.uuid4()), "candidates": {"c" * 40: str(uuid.uuid4())}}
        path = self.source / "publication-attempts" / ("e" * 64 + ".json")
        path.write_text(json.dumps(record))
        backup.snapshot(self.source, self.staged)
        self.assertEqual(json.loads((self.staged / "publication-attempts" / path.name).read_text()), record)
        restored = self.unpack()
        self.assertEqual(json.loads((restored / "publication-attempts" / path.name).read_text()), record)
        record["candidates"]["invalid"] = str(uuid.uuid4())
        with self.assertRaises(ValueError):
            backup.validate("publication-attempts", json.dumps(record).encode())

    def test_pre_index_records_seed_only_the_copy(self):
        backup.snapshot(self.source, self.staged)
        restored = self.unpack()
        self.assertEqual(backup.inventory(self.source), backup.inventory(restored, restoring=True))
        with closing(sqlite3.connect(restored / "kaien.db")) as db:
            self.assertEqual(backup.index(db), backup.inventory(self.source))
        with closing(sqlite3.connect(self.source / "kaien.db")) as db:
            self.assertFalse(db.execute("SELECT 1 FROM sqlite_master WHERE name='publication_files'").fetchone())

    def test_live_wal_is_captured_without_shipping_journals(self):
        with closing(sqlite3.connect(self.source / "kaien.db")) as db:
            db.execute("PRAGMA journal_mode=WAL")
            db.execute("INSERT INTO deployment_receipts VALUES(17)")
            db.commit()
            backup.snapshot(self.source, self.staged)
            self.assertEqual(db.execute("PRAGMA journal_mode").fetchone(), ("wal",))
            self.assertFalse(list(self.staged.glob("kaien.db-*")))
            with closing(sqlite3.connect(self.unpack() / "kaien.db")) as restored:
                self.assertEqual(restored.execute("SELECT id FROM deployment_receipts").fetchone(), (17,))

    def test_empty_install_still_requires_both_directories(self):
        for kind in self.records:
            shutil.rmtree(self.source / kind)
        backup.snapshot(self.source, self.staged)
        self.assertEqual(backup.inventory(self.unpack(), restoring=True), {})
        (self.staged / "publication-control").rmdir()
        with self.assertRaises(FileNotFoundError):
            self.unpack()

    def test_lost_or_changed_record_or_manifest_refused(self):
        backup.snapshot(self.source, self.staged)
        for path in [self.staged / kind / self.name for kind in self.records] + [self.staged / backup.MANIFEST]:
            data = path.read_bytes()
            path.unlink()
            with self.assertRaises((ValueError, FileNotFoundError)):
                self.unpack()
            path.write_bytes(data)
            path.chmod(0o644)
            with self.assertRaises(ValueError):
                self.unpack()
            path.chmod(0o600)
        gate = self.staged / "publication-control" / self.name
        gate.write_bytes(gate.read_bytes().replace(b"true", b"false"))
        with self.assertRaises(ValueError):
            self.unpack()
        # Even a rewritten manifest cannot override the controller index.
        (self.staged / backup.MANIFEST).write_text(json.dumps(backup.inventory(self.staged)))
        with self.assertRaises(ValueError):
            self.unpack()

    def test_bad_source_cannot_be_backed_up(self):
        backup.snapshot(self.source, self.staged)
        gate = self.staged / "publication-control" / self.name
        gate.unlink()
        with self.assertRaises(ValueError):
            backup.snapshot(self.staged, self.root)
        for invalid in [b"{}", b"broken", b'{"paused":1,"generation":"bad"}',
                        b'{"paused":false,"paused":true,"generation":"bad"}']:
            gate.write_bytes(invalid)
            with self.assertRaises(ValueError):
                backup.inventory(self.staged)
        gate.unlink()
        gate.symlink_to(self.source / "publication-control" / self.name)
        with self.assertRaises(ValueError):
            backup.inventory(self.staged)
        with self.assertRaises(ValueError):
            self.unpack()

    def test_attempt_schema_and_filename(self):
        path = self.source / "publication-attempts" / self.name
        record = self.records["publication-attempts"]
        for patch in ({"commit": "main"}, {"job": "bad"}, {"independent": 1}, {"extra": True}):
            path.write_text(json.dumps({**record, **patch}))
            with self.assertRaises(ValueError):
                backup.inventory(self.source)
        path.write_text(json.dumps(record))
        path.rename(path.with_suffix(".pending"))
        with self.assertRaises(ValueError):
            backup.inventory(self.source)

    def test_untrusted_paths_and_journals_are_refused(self):
        for name in ("var/../escaped", "/var/outside", "var/kaien.db-wal", "var/kaien.db-shm"):
            archive = self.root / "unsafe.tar.gz"
            with tarfile.open(archive, "w:gz") as tar:
                tar.addfile(tarfile.TarInfo(name))
            with self.assertRaises(ValueError):
                backup.unpack(archive, self.root, False)

    def test_lost_index_is_not_a_legacy_install(self):
        with closing(sqlite3.connect(self.source / "kaien.db")) as db:
            db.execute("CREATE TABLE schema_migrations(version)")
            db.execute("INSERT INTO schema_migrations VALUES(12)")
            db.commit()
        with self.assertRaises(ValueError):
            backup.snapshot(self.source, self.staged)

    def test_legacy_is_inspection_only(self):
        shutil.copyfile(self.source / "kaien.db", self.staged / "kaien.db")
        self.unpack(legacy=True)
        with self.assertRaises(FileNotFoundError):
            self.unpack()
        backup.snapshot(self.source, self.staged)
        with self.assertRaises(ValueError):
            self.unpack(legacy=True)

    @unittest.skipUnless(os.getenv("KAIEN_BIN"), "requires KAIEN_BIN")
    def test_encrypted_legacy_drill_cannot_export(self):
        shutil.copyfile(self.source / "kaien.db", self.staged / "kaien.db")
        example = (SCRIPTS.parent / "kaien.example.toml").read_text()
        (self.etc / "kaien.toml").write_text(example.replace(
            "a_very_long_random_hex_string_generate_me", base64.b64encode(secrets.token_bytes(32)).decode()))
        password = self.root / "passphrase"
        password.write_text(secrets.token_hex(32))
        home = self.root / "gpg"
        home.mkdir(mode=0o700)
        env = dict(os.environ, GNUPGHOME=str(home), KAIEN_BACKUP_PASSPHRASE_FILE=str(password))
        encrypted = self.root / "legacy.gpg"
        subprocess.run(["gpg", "--batch", "--pinentry-mode", "loopback", "--symmetric",
                        "--passphrase-file", password, "--output", encrypted, self.archive()],
                       env=env, check=True, timeout=30)
        dest = self.root / "rejected"
        def drill(*flags):
            return subprocess.run(["bash", SCRIPTS / "kaien-restore-drill.sh", "--archive",
                                   encrypted, *flags], env=env, capture_output=True, timeout=30)
        self.assertNotEqual(drill("--extract-to", dest).returncode, 0)
        self.assertNotEqual(drill("--legacy-check-only", "--extract-to", dest).returncode, 0)
        self.assertFalse(dest.exists())
        result = drill("--legacy-check-only")
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(b"Legacy inspection only", result.stdout)
        self.assertNotIn(b"PASS", result.stdout)


if __name__ == "__main__":
    os.umask(0o077)
    unittest.main()
