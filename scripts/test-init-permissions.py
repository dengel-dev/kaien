#!/usr/bin/env python3
"""Check init with a controlling terminal and disposable credentials on Unix."""
import errno
import os
import pty
import re
import secrets
import select
import signal
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path


def check(binary, root, baseline=None):
    if baseline:
        version = subprocess.check_output([baseline, "--version"], cwd=root, timeout=10)
        if not re.fullmatch(rb"kaien 0\.(?:19|20|21)\.0", version.strip()):
            raise RuntimeError("expected a historical 0.19.0, 0.20.0 or previous 0.21.0 baseline")
        expected = os.environ.get("KAIEN_PREVIOUS_VERSION", "0.21.0")
        if version.strip() != f"kaien {expected}".encode():
            raise RuntimeError("baseline does not match KAIEN_PREVIOUS_VERSION")
    password = secrets.token_hex(24).encode()
    pid, terminal = pty.fork()
    if pid == 0:
        os.chdir(root)
        os.umask(0o022)
        os.execv(baseline or binary, [str(baseline or binary), "init"])

    output = bytearray()
    deadline = time.monotonic() + 30

    def read_more():
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([terminal], [], [], remaining)[0]:
            raise RuntimeError("init timed out")
        try:
            data = os.read(terminal, 4096)
        except OSError as error:
            if error.errno != errno.EIO:  # Linux PTY hangup
                raise
            return False
        output.extend(data)
        return bool(data)

    try:
        for prompt, answer in ((b"domain", b"admin.test"), (b"email", b"ops@example.test"),
                               (b"staging?", b"y"), (b"Admin password:", password),
                               (b"Confirm password:", password)):
            while prompt not in output:
                if not read_more():
                    raise RuntimeError("init ended before prompt")
            if answer == password:
                while termios.tcgetattr(terminal)[3] & termios.ECHO:
                    if time.monotonic() >= deadline:
                        raise RuntimeError("terminal echo stayed enabled")
                    time.sleep(0.01)
            os.write(terminal, answer + b"\n")
        while read_more():
            pass
    finally:
        os.close(terminal)
        # Give the child time to exit after the final PTY hangup.
        while True:
            finished, status = os.waitpid(pid, os.WNOHANG)
            if finished:
                break
            if time.monotonic() >= deadline:
                os.kill(pid, signal.SIGKILL)
                os.waitpid(pid, 0)
                raise RuntimeError("init did not exit")
            time.sleep(0.01)
    if status or password in output:
        raise RuntimeError("init failed or echoed the synthetic password")
    config = root / "kaien.toml"
    if config.stat().st_mode & 0o777 != 0o600 or password in config.read_bytes():
        raise RuntimeError("config mode or password storage failed")
    subprocess.run([binary, "doctor", "--config", config, "--check-backup-config"],
                   cwd=root, check=True, capture_output=True, timeout=15)
    for command in (["apps", "deployments"], ["apps", "verify-receipt"], ["apps", "rollback"]):
        subprocess.run([binary, *command, "--help"], cwd=root, check=True, capture_output=True, timeout=10)
    print("PASS", "legacy" if baseline else "current", "init under 0022, both password prompts hidden, private parseable config")


if __name__ == "__main__":
    if len(sys.argv) not in (2, 3) or Path("/etc/kaien/kaien.toml").exists():
        sys.exit("supply a controller binary on an empty development host")
    with tempfile.TemporaryDirectory() as tmp:
        controller, *previous = [Path(arg).resolve(strict=True) for arg in sys.argv[1:]]
        check(controller, Path(tmp), *previous)
