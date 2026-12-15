#!/bin/bash
# Build the two immutable workload images exactly once on the test server.
set -euo pipefail
test "$(cat /run/nma-3062)" = "$(hostname -s)"
test -s /var/lib/nma-3062/current
cd /home/debian/scripts/benchmarks/real
test ! -f /var/lib/nma-3062/workloads.tar
base=${BASE:-node:24-bookworm-slim}
docker pull "$base"
pin=$(docker inspect --format '{{index .RepoDigests 0}}' "$base")
echo "$pin" > /var/lib/nma-3062/node.ref
export DOCKER_BUILDKIT=0
for i in 1 2;do
  docker build --pull=false --build-arg BASE="$pin" --build-arg REVISION="r$i" -t "127.0.0.1:5000/benchmark:v$((i+3))" .
done
docker save -o /var/lib/nma-3062/workloads.tar 127.0.0.1:5000/benchmark:v{4,5}
sha256sum /var/lib/nma-3062/workloads.tar
