#!/usr/bin/env python3
"""Exercise the bundle and installer with synthetic ELF files and a test loader."""
import hashlib
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parent
VERSION = re.search(r'^version = "([^"]+)"$', (SCRIPTS.parent / "Cargo.toml").read_text(), re.M)[1]


BACKUPS = {"kaien-backup.sh", "kaien-restore-drill.sh", "kaien-backup-alert.sh",
           "kaien-publication-backup.py"}
UNITS = {"kaien-backup.service", "kaien-backup-alert@.service", "kaien-backup.timer"}


def fixture(name, machine=62):
    header = bytearray(64)
    header[:7] = b"\x7fELF\x02\x01\x01"
    struct.pack_into("<HH", header, 16, 3, machine)
    return bytes(header) + b"/lib64/ld-linux-x86-64.so.2\0" + f"{name} {VERSION}".encode() + (b"\n" if name == "kaien-agent" else b"")


class Bundle(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for name in ("kaien", "kaien-agent", "kaien-v3"):
            (self.root / name).write_bytes(fixture(name))

    def build(self, *args, out="dist", arch="x86_64", ok=True, env=None):
        result = subprocess.run(
            [sys.executable, str(SCRIPTS / "package-linux.py"), "--version", VERSION,
             "--arch", arch, "--bin-dir", ".", "--output", out, *args],
            cwd=self.root, capture_output=True, text=True, env=env)
        self.assertEqual(result.returncode == 0, ok, result.stderr)
        suffix = "-bookworm" if "--bookworm" in args else ""
        return self.root / out / f"kaien-{VERSION}-linux-{arch}{suffix}.tar.gz"

    def test_controller_cannot_be_substituted_for_agent(self):
        (self.root / "kaien-agent").write_bytes(fixture("kaien"))
        self.build("--unsigned", ok=False)

    def test_agent_cannot_be_substituted_for_controller(self):
        (self.root / "kaien").write_bytes(fixture("kaien-agent"))
        self.build("--unsigned", ok=False)

    def test_prerelease_agent_is_rejected(self):
        (self.root / "kaien-agent").write_bytes(fixture("kaien-agent").rstrip() + b"-beta.1\n")
        self.build("--unsigned", ok=False)

    def test_stable_and_checked(self):
        a = self.build("--unsigned", "--v3", "kaien-v3")
        b = self.build("--unsigned", "--v3", "kaien-v3", out="again")
        self.assertEqual(a.read_bytes(), b.read_bytes())
        self.assertEqual(Path(str(a) + ".sha256").read_text(),
                         f"{hashlib.sha256(a.read_bytes()).hexdigest()}  {a.name}\n")
        with tarfile.open(a) as bundle:
            expected = {"kaien", "kaien-agent", "kaien-v3", "install.sh", "LICENSE", "installation.md"}
            expected |= BACKUPS | UNITS | {"backups.md"}
            self.assertEqual(set(bundle.getnames()), expected | {f + ".sha256" for f in expected})
            for f in expected:
                data = bundle.extractfile(f).read()
                checksum = bundle.extractfile(f + ".sha256").read()
                self.assertEqual(checksum, f"{hashlib.sha256(data).hexdigest()}  {f}\n".encode())
                if f in BACKUPS:
                    self.assertEqual(data, (SCRIPTS / f).read_bytes())
                    self.assertEqual(bundle.getmember(f).mode, 0o755 if f.endswith(".sh") else 0o644)
                if f in UNITS:
                    self.assertEqual(data, (SCRIPTS / "systemd" / f).read_bytes())
                if f in ("kaien", "kaien-agent", "kaien-v3"):
                    self.assertEqual(data, fixture(f))
        self.build("--unsigned", ok=False)
        (self.root / "notices").write_text("Example notices")
        portable = self.build("--unsigned", "--notices", "notices", out="portable")
        with tarfile.open(portable) as bundle:
            self.assertNotIn("kaien-v3", bundle.getnames())
            self.assertEqual(bundle.extractfile("THIRD-PARTY-NOTICES.txt").read(), b"Example notices")

    def test_bookworm_archives_and_stale_signatures(self):
        self.build("--unsigned", "--bookworm", "--v3", "kaien-v3", ok=False)
        for arch, machine in [("x86_64", 62), ("aarch64", 183)]:
            for name in ("kaien", "kaien-agent"):
                (self.root / name).write_bytes(fixture(name, machine))
            a = self.build("--unsigned", "--bookworm", arch=arch)
            self.assertEqual(Path(str(a) + ".sha256").read_text(),
                             f"{hashlib.sha256(a.read_bytes()).hexdigest()}  {a.name}\n")
            with tarfile.open(a) as bundle:
                self.assertNotIn("kaien-v3", bundle.getnames())
                self.assertTrue(BACKUPS.issubset(bundle.getnames()))
            stale = self.root / "stale" / (a.name + ".sha256.asc")
            stale.parent.mkdir(exist_ok=True)
            stale.write_bytes(b"old signature")
            self.build("--unsigned", "--bookworm", arch=arch, out="stale", ok=False)
            self.assertFalse((stale.parent / a.name).exists())

    @unittest.skipUnless(shutil.which("gpg"), "requires GnuPG")
    def test_sign_and_verify_both_artifacts(self):
        # No contact with the operator's keyring or the real release key.
        with tempfile.TemporaryDirectory(dir="/tmp") as home:
            env = dict(os.environ, GNUPGHOME=home)

            def gpg(*args, check=True):
                return subprocess.run(["gpg", "--batch", *args], env=env,
                                      capture_output=True, text=True, check=check, timeout=30)

            gpg("--pinentry-mode", "loopback", "--passphrase", "",
                "--quick-generate-key", "Kaien test <test@example.invalid>", "ed25519", "sign", "1d")
            keys = gpg("--with-colons", "--list-secret-keys").stdout
            fingerprint = next(row.split(":")[9] for row in keys.splitlines() if row.startswith("fpr:"))
            archive = self.build("--bookworm", "--sign-key", fingerprint, env=env)
            for payload in (archive, Path(str(archive) + ".sha256")):
                signature = str(payload) + ".asc"
                gpg("--verify", signature, payload)
                payload.write_bytes(b"X" + payload.read_bytes()[1:])
                self.assertNotEqual(gpg("--verify", signature, payload, check=False).returncode, 0)

    def test_invalid_inputs(self):
        self.build(ok=False)
        self.build("--sign-key", "unknown", ok=False)
        self.build("--unsigned", "--v3", "kaien", ok=False)
        self.build("--unsigned", "--arch", "aarch64", ok=False)
        (self.root / "kaien").write_bytes(fixture("kaien") + b"-rc.5")
        self.build("--unsigned", ok=False)
        (self.root / "kaien").write_bytes(b"not an ELF")
        self.build("--unsigned", ok=False)

    def test_loader_decisions(self):
        # Exercise the actual shell predicate while isolating the host
        # interpreter and OS. No test hooks in the production installer.
        source = (SCRIPTS / "install.sh").read_text()
        predicate = source[source.index("supports_v3() {"):source.index("selected=$binary")]
        predicate = predicate.replace("loader=/lib64/ld-linux-x86-64.so.2", "loader=./loader")
        for arch, glibc, feature, success, want in [
            ("x86_64", "2.36", "supported, searched", 0, True),
            ("x86_64", "2.35", "supported, searched", 0, False),
            ("x86_64", "2.36", "supported, searched", 1, False),
            ("x86_64", "2.36", "supported, searched", 2, False),
            ("x86_64", "2.36", "searched", 0, False),
            ("aarch64", "2.39", "supported, searched", 0, False),
        ]:
            with self.subTest(arch=arch, glibc=glibc, feature=feature, success=success):
                loader = self.root / "loader"
                loader.write_text(f"""#!/bin/sh
case "$1" in
--help) echo '  x86-64-v3 ({feature})' ;;
--list) test "$2" = "$PWD/kaien-v3" || exit 2
        if [ {success} = 2 ]; then echo "missing version" >&2; exit 0; fi
        exit {success} ;;
*) exit 2 ;;
esac
""")
                loader.chmod(0o755)
                dependencies = f"uname() {{ echo {arch}; }}\ngetconf() {{ echo 'glibc {glibc}'; }}\n"
                result = subprocess.run(["sh", "-ec", dependencies + predicate + "supports_v3"],
                                        cwd=self.root)
                self.assertEqual(result.returncode == 0, want)


if __name__ == "__main__":
    unittest.main()
