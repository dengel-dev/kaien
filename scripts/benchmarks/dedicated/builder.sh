#!/bin/bash
set -euo pipefail
umask 077
cd /home/debian
test "$(cat /run/nma-3062)" = "$(hostname -s)"
test "$(cat /var/lib/nma-3062/current)" = builder
test -z "$(docker ps -aq)"
echo '4c4f173e211d644cc02b04f6af5701d570888edcc28509e2b2835fa1cff49b67  buildkit-v0.35.2.linux-amd64.tar.gz' | sha256sum -c -
tar xf buildkit-v0.35.2.linux-amd64.tar.gz -C /usr/local bin/buildctl bin/buildkitd
export KAIEN_BUILDKIT_HOST=unix:///run/kaien-buildkit/buildkitd.sock
systemd-run --collect --unit=trial-builder /usr/local/bin/buildkitd --addr "$KAIEN_BUILDKIT_HOST" --root /var/lib/nma-3062/kit --oci-worker=true --containerd-worker=false
trap 'systemctl stop trial-builder' EXIT
sleep 3
buildctl --addr "$KAIEN_BUILDKIT_HOST" debug workers
KAIEN_TEST_DISPOSABLE=1 timeout 1200 python3 -Bu scripts/benchmarks/dedicated/native.py /home/debian/kaien
