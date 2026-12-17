#!/usr/bin/env python3
"""Bundle already built Linux release artifacts without executing either service."""
import argparse
import gzip
import hashlib
import io
from pathlib import Path
import re
import struct
import subprocess
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[1]
MACHINES = {"x86_64": 62, "aarch64": 183}
TOOLS = ("install.sh", "kaien-backup.sh", "kaien-restore-drill.sh",
         "kaien-backup-alert.sh", "kaien-publication-backup.py")
UNITS = ("kaien-backup.service", "kaien-backup-alert@.service", "kaien-backup.timer")


def elf(path, arch, version):
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"expected regular file at {path}")
    data = path.read_bytes()
    if (len(data) < 64 or data[:7] != b"\x7fELF\x02\x01\x01"
            or struct.unpack_from("<H", data, 16)[0] not in (2, 3)
            or struct.unpack_from("<H", data, 18)[0] != MACHINES[arch]):
        raise ValueError(f"expected a Linux {arch} ELF executable at {path}")
    # Catch stale inputs. The Linux smoke tests verify the actual runtime.
    agent = f"kaien-agent {version}\n".encode() in data
    if agent != (path.name == "kaien-agent"):
        raise ValueError(f"incorrect executable identity in {path}")
    if not re.search(re.escape(version.encode()) + rb"(?![0-9.]|-rc\.)", data):
        raise ValueError(f"missing release version in {path}")
    return data


def checksum(name, data):
    return f"{hashlib.sha256(data).hexdigest()}  {name}\n".encode()


def package(args):
    workspace = (ROOT / "Cargo.toml").read_text().split("[workspace.package]", 1)[1]
    version = re.search(r'^version = "([^"]+)"$', workspace, re.M)[1]
    if args.version != version or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?", version):
        raise ValueError("use the exact release version from Cargo.toml")
    files = {name: elf(args.bin_dir / name, args.arch, version)
             for name in ("kaien", "kaien-agent")}
    if args.bookworm and args.v3:
        raise ValueError("Bookworm bundles are portable only")
    if args.v3:
        if args.arch != "x86_64":
            raise ValueError("the optional v3 build requires x86_64")
        v3 = elf(args.v3, args.arch, version)
        if v3 == files["kaien"] or b"/lib64/ld-linux-x86-64.so.2\0" not in v3:
            raise ValueError("expected a distinct glibc x86-64-v3 build")
        files["kaien-v3"] = v3
    for name in (*TOOLS, *UNITS):
        path = ROOT / "scripts" / ("systemd" if name in UNITS else "") / name
        if path.is_symlink() or not path.is_file() or not path.stat().st_size:
            raise ValueError(f"expected regular release file at {path}")
        files[name] = path.read_bytes()
    files["backups.md"] = (ROOT / "docs/backups.md").read_bytes()
    files["LICENSE"] = (ROOT / "LICENSE").read_bytes()
    if args.notices:
        if not args.notices.is_file() or args.notices.is_symlink() or args.notices.stat().st_size == 0:
            raise ValueError("expected a nonempty third-party notices file")
        files["THIRD-PARTY-NOTICES.txt"] = args.notices.read_bytes()
    files["installation.md"] = (ROOT / "docs/installation.md").read_bytes()
    for name in list(files):
        files[name + ".sha256"] = checksum(name, files[name])

    args.output.mkdir(parents=True, exist_ok=True)
    variant = "-bookworm" if args.bookworm else ""
    name = f"kaien-{version}-linux-{args.arch}{variant}.tar.gz"
    for suffix in ("", ".sha256", ".asc", ".sha256.asc"):
        target = args.output / (name + suffix)
        if target.exists() or target.is_symlink():
            raise ValueError(f"refusing to overwrite {target}")
    with tempfile.TemporaryDirectory(dir=args.output) as tmp:
        archive = Path(tmp) / name
        with archive.open("wb") as raw, gzip.GzipFile(
            filename="", fileobj=raw, mode="wb", mtime=0
        ) as zipped, tarfile.open(fileobj=zipped, mode="w|") as bundle:
            for filename, data in sorted(files.items()):
                entry = tarfile.TarInfo(filename)
                executable = filename.endswith(".sh") or filename in ("kaien", "kaien-agent", "kaien-v3")
                entry.mode = 0o755 if executable else 0o644
                entry.size = len(data)
                bundle.addfile(entry, io.BytesIO(data))
        digest = checksum(name, archive.read_bytes())
        Path(tmp, name + ".sha256").write_bytes(digest)
        if args.sign_key:
            if not re.fullmatch(r"[A-Fa-f0-9]{40}|[A-Fa-f0-9]{64}", args.sign_key):
                raise ValueError("use a full OpenPGP signing identity fingerprint")
            for payload in (archive, Path(tmp, name + ".sha256")):
                signature = str(payload) + ".asc"
                subprocess.run(["gpg", "--batch", "--armor", "--detach-sign", "--local-user",
                                args.sign_key, "--output", signature, "--", str(payload)], check=True)
                subprocess.run(["gpg", "--batch", "--verify", signature, str(payload)], check=True)
        for file in Path(tmp).iterdir():
            file.chmod(0o644)
            (args.output / file.name).hardlink_to(file)
    print(digest.decode().strip())
    if not args.sign_key:
        print("Unsigned candidate only. Do not publish.")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--version", required=True)
    cli.add_argument("--arch", choices=sorted(MACHINES), required=True)
    cli.add_argument("--bin-dir", type=Path, default=ROOT / "target/release")
    cli.add_argument("--bookworm", action="store_true",
                     help="name a portable build qualified on Debian 12")
    cli.add_argument("--v3", type=Path, help="separately built optimized controller")
    cli.add_argument("--notices", type=Path, help="reviewed third-party notices for this build")
    cli.add_argument("--output", required=True, type=Path)
    signing = cli.add_mutually_exclusive_group(required=True)
    signing.add_argument("--sign-key", metavar="FINGERPRINT")
    signing.add_argument("--unsigned", action="store_true")
    try:
        package(cli.parse_args())
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        cli.error(str(error))
