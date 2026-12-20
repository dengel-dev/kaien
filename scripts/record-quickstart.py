#!/usr/bin/env python3
"""Run once per empty VPS. Record only allowlisted terminal events as asciicast v2."""
import argparse
import json
from pathlib import Path
import re
import secrets
import subprocess
import time

import pexpect

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("target", help="SSH alias with passwordless sudo on a disposable VPS")
parser.add_argument("admin")
parser.add_argument("app")
parser.add_argument("email")
parser.add_argument("--ssh-config")
parser.add_argument("--installer", default="https://kaien.dev/install.sh")
parser.add_argument("--version", default="0.13.0", help="exact release the installer must report")
parser.add_argument("--out", default="quickstart.cast")
args = parser.parse_args()
if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", args.version):
    parser.error("Expected a release version in X.Y.Z form")
for host in (args.admin, args.app):
    if not re.fullmatch(r"([a-z0-9][a-z0-9-]*\.)+[a-z]{2,63}", host):
        parser.error("Use DNS names without schemes")
if args.app == args.admin or not re.fullmatch(r"https://[A-Za-z0-9._/-]+", args.installer):
    parser.error("Check the two hosts and HTTPS installer URL")
if not re.fullmatch(r"[a-zA-Z0-9_.+-]+@[a-zA-Z0-9.-]+", args.email):
    parser.error("Expected an ACME contact email")

# Check the README without ever executing arbitrary commands from Markdown.
install = "curl -fsSL https://kaien.dev/install.sh | sudo bash"
deploy = "sudo kaien deploy --repository dengel-dev/kaien-hello"
verify = "curl -fsS https://hello.example.org/ | grep '<title>'"
readme = (Path(__file__).resolve().parents[1] / "README.md").read_text()
section = readme.split("## Quick start", 1)[1].split("[Watch at full size", 1)[0]
blocks = re.findall(r"^```sh\n(.*?)\n```$", section, re.M | re.S)
commands = [code.replace("\\\n", "").replace("|\n", "| ") for code in blocks]
if [" ".join(cmd.split()) for cmd in commands] != [install, deploy, verify]:
    parser.error("Review the changed README commands before recording")

ssh = ["-F", args.ssh_config] if args.ssh_config else []
events = []
start = time.monotonic()


def capture(line, command=False):
    # Never write an unfiltered transcript, passwords, contact details or tokens.
    elapsed = round(time.monotonic() - start, 3)
    print(f"{elapsed:7.3f}s  {line}", flush=True)
    color = "1;36" if command else "32"
    events.append([elapsed, "o", f"\033[{color}m{line}\033[0m\r\n"])


def run(command, steps):
    capture("$ " + command, True)
    child = pexpect.spawn("ssh", [*ssh, "-tt", "-o", "BatchMode=yes", "--",
                                 args.target, command], encoding="utf-8",
                          codec_errors="replace", timeout=250, dimensions=(32, 132))
    try:
        for pattern, reply, display in steps:
            if child.expect([pattern, pexpect.EOF, pexpect.TIMEOUT]) != 0:
                raise SystemExit(f"Stopped waiting for {pattern} after {time.monotonic()-start:.1f}s")
            if display:
                capture(child.after.strip())
            if reply is not None:
                child.sendline(reply)
        child.expect(pexpect.EOF)
    except pexpect.ExceptionPexpect:
        raise SystemExit("SSH did not finish normally") from None
    finally:
        child.close(force=True)
    if child.exitstatus != 0:
        raise SystemExit(f"Command exited with {child.exitstatus}")


run("uname -sm && test ! -e /etc/kaien/kaien.toml && test ! -e /usr/local/bin/kaien",
    [(r"Linux (?:x86_64|aarch64)", None, True)])
password = secrets.token_urlsafe(36)
run(install.replace("https://kaien.dev/install.sh", args.installer), [
    (r"release.gpg: OK", None, True),
    (r"gpgv: Good signature from [^\r\n]+", None, True),
    (r"gpgv: Good signature from [^\r\n]+", None, True),
    (r"kaien " + re.escape(args.version) + r"(?=\r?\n)", None, True),
    (r"Admin domain [^\r\n]+: ", args.admin, False),
    (r"ACME email [^\r\n]+: ", args.email, False),
    (r"staging\? \(y/N\): ", "N", False),
    ("Admin password: ", password, False),
    ("Confirm password: ", password, False),
    ("PASS  Locally served admin HTTPS certificate and health", None, True),
    ("Dashboard: https://" + re.escape(args.admin), None, True),
])
run(deploy, [
    (r"Public app hostname [^\r\n]+: ", args.app, False),
    ("Deploy hello at " + re.escape(args.app), None, True),
    (r"commit e13971cd46cec295d2e8a337528f75e5b799858f", None, True),
    (r"Deploy and apply listed service approvals\? \[y/N\]", "y", True),
    ("Checking public TLS and the sample response...", None, True),
    ("Live: https://" + re.escape(args.app) + "/", None, True),
])
url = "https://" + args.app + "/"
run(verify.replace("hello.example.org", args.app), [("<title>Welcome to nginx!</title>", None, True)])
response = subprocess.check_output(["curl", "-qfsS", "--noproxy", "*", "--max-time", "10",
                                    "--write-out", "\n%{http_code} %{ssl_verify_result}", url])
body, status = response.rsplit(b"\n", 1)
if status != b"200 0":
    raise SystemExit("Expected HTTP 200 with a verified certificate")
if b"<title>Welcome to nginx!</title>" not in body:
    raise SystemExit("Unexpected external response")
print(f"Verified externally after {time.monotonic()-start:.2f}s")
header = dict(version=2, width=100, height=21, title=f"Kaien {args.version} | Fresh VPS to HTTPS")
Path(args.out).write_text("".join(json.dumps(row) + "\n" for row in [header, *events]))
