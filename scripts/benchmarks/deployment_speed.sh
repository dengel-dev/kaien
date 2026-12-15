#!/usr/bin/env bash
# Require a unique response marker and correlate the first observed response
# with the terminal deployment outcome. HTTP 202 is only queue acceptance.
set -euo pipefail

exec python3 - "$@" <<'PY'
import json
import os
import subprocess as sp
import sys
import time
from uuid import UUID

if len(sys.argv) != 4 or not all(sys.argv[1:]):
    sys.exit("Usage: deployment_speed.sh APP URL UNIQUE_REVISION_MARKER")
app, url, marker = sys.argv[1:]
timeout = float(os.environ.get("TIMEOUT_SECS", "600"))
interval = float(os.environ.get("POLL_INTERVAL", "0.5"))


def probe():
    result = sp.run(["curl", "-q", "--silent", "--max-time", "5", "--write-out",
                     "\\n%{http_code}", "--", url], capture_output=True)
    body, _, code = result.stdout.rpartition(b"\n")
    return result.returncode == 0 and code.startswith(b"2") and marker.encode() in body


def cli(action):
    out = sp.check_output(["kaien", "apps", action, app], timeout=15)
    return json.loads(out)


if probe():
    sys.exit("Marker already served. Choose one unique to the new revision.")
start = time.monotonic()
op = str(UUID(cli("deploy")["deployment_id"]))
accepted = time.monotonic() - start
first = None
while time.monotonic() - start < timeout:
    visible = probe()
    if visible and first is None:
        first = time.monotonic() - start
    log = next((row for row in cli("deployments") if row["id"] == op), None)
    if log and log["status"] == "Failed":
        sys.exit(f"Deployment {op} failed")
    if log and log["status"] == "Success" and visible and time.monotonic() - start < timeout:
        print(f"Deployment {op} succeeded")
        print(f"Request accepted in {accepted:.2f}s")
        print(f"New revision first observed after {first:.2f}s")
        break
    time.sleep(interval)
else:
    sys.exit(f"Could not verify {op} within {timeout}s")
PY
