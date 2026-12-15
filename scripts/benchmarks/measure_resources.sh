#!/usr/bin/env bash
# Standalone cgroup-v2 sampler. Does not launch a workload.
set -euo pipefail
cd "$(dirname "$0")"
python3 -B - "${1:-}" "${2:-60}" <<'PY'
import json
from pathlib import Path
import sys
import time

from compare import docker, stats
from report import resources

target, duration = sys.argv[1:]
if target not in ("kaien", "dokploy", "coolify") or not duration.isdecimal() or int(duration) < 1:
    sys.exit("Usage: measure_resources.sh kaien|dokploy|coolify [seconds]")

root = Path("/sys/fs/cgroup/system.slice")


def units():
    if target == "kaien":
        paths = {p.name: p for p in (root / "kaien.service", root / "kaien-bench.service")
                 if p.exists()}
        if len(paths) != 1:
            sys.exit("Expected one Kaien systemd service")
        return paths

    names = ({"dokploy", "dokploy-postgres", "dokploy-redis", "dokploy-traefik"}
             if target == "dokploy" else
             {"coolify", "coolify-db", "coolify-redis", "coolify-realtime", "coolify-proxy"})
    output = docker("ps", "--no-trunc", "--format", "{{.ID}} {{.Names}}")
    paths = {}
    seen = set()
    for row in output.splitlines():
        ident, name = row.split()
        service = name.split(".", 1)[0]
        if service in names:
            paths[name] = root / ("docker-" + ident + ".scope")
            seen.add(service)
    required = names - ({"dokploy-redis"} if target == "dokploy" else set())
    if not required <= seen:
        sys.exit(f"Missing stock containers: {sorted(required - seen)}")
    return paths


paths = units()
samples = []
start = time.monotonic()
for i in range(int(duration) + 1):
    time.sleep(max(0, i - (time.monotonic() - start)))
    samples.append({"t": time.monotonic() - start,
                    "units": {name: stats(path) for name, path in paths.items()}})
if paths != units():
    sys.exit("Container set changed, discard interval")
print(json.dumps({"units": list(paths), **resources({"samples": samples}, paths)}, indent=2))
PY
