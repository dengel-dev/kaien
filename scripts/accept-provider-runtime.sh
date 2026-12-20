#!/usr/bin/env bash
# Compose the real Linux fixtures before installing Kaien on a disposable VM.
# The operator must independently verify both release bundles before use.
set -euo pipefail
umask 077

usage() {
    echo 'Usage: sudo env KAIEN_TEST_DISPOSABLE=1 bash scripts/accept-provider-runtime.sh OLD_BINARY OLD_VERSION NEW_BINARY NEW_VERSION' >&2
    exit 2
}

fail() { printf 'Provider runtime qualification: %s\n' "$*" >&2; exit 1; }
[[ $# == 4 ]] || usage
[[ $(uname -s) == Linux && $EUID == 0 && ${KAIEN_TEST_DISPOSABLE:-} == 1 ]] ||
    fail 'Run as root only on an explicitly disposable Linux VM'
[[ ! -e /etc/kaien/kaien.toml && ! -e /usr/local/bin/kaien &&
   ! -e /usr/local/lib/kaien/kaien && ! -e /etc/systemd/system/kaien.service ]] ||
    fail 'Refusing a host with an existing Kaien installation'

old=$(realpath "$1")
old_version=$2
new=$(realpath "$3")
new_version=$4
[[ $old != "$new" && -f $old && -x $old && -f $new && -x $new ]] ||
    fail 'Supply two distinct verified executable files'
for version in "$old_version" "$new_version"; do
    [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail 'Use exact X.Y.Z release versions'
done

# Never let a developer's Docker context redirect qualification to another host.
unset DOCKER_CONTEXT DOCKER_TLS_VERIFY DOCKER_CERT_PATH
export DOCKER_HOST=unix:///var/run/docker.sock
[[ -S /var/run/docker.sock ]] || fail 'Local Docker socket is required'
export PATH="/usr/local/lib/kaien-provider-buildkit:$PATH"
export KAIEN_BUILDKIT_HOST=${KAIEN_BUILDKIT_HOST:-unix:///run/kaien-provider-buildkit/buildkitd.sock}
[[ $KAIEN_BUILDKIT_HOST == unix:///* && -S ${KAIEN_BUILDKIT_HOST#unix://} ]] ||
    fail 'Run the shared preparation script or configure a dedicated local BuildKit socket'
command -v buildctl >/dev/null || fail 'BuildKit client is required'
empty_docker() {
    local containers
    containers=$(docker --host=unix:///var/run/docker.sock ps -aq)
    [[ -z $containers ]] || fail 'Expected an empty Docker daemon'
}
empty_docker
[[ $("$old" --version) == "kaien $old_version" ]] || fail 'Previous binary version mismatch'
[[ $("$new" --version) == "kaien $new_version" ]] || fail 'Candidate binary version mismatch'
printf 'Runtime input: kaien %s and %s on %s\n' "$old_version" "$new_version" "$(uname -m)"
sha256sum "$old" "$new"
"$new" doctor --builder dockerfile

scripts=$(cd -- "$(dirname -- "$0")" && pwd)
python3 -B "$scripts/accept-linux.py" "$new" --registry
empty_docker
python3 -B "$scripts/accept-previews.py" "$new" --web
empty_docker
python3 -B "$scripts/test-upgrade.py" "$old" "$new" \
    --old-version "$old_version" --new-version "$new_version" --backup
empty_docker
echo 'PASS provider runtime fixtures; public HTTPS installation and provider teardown still require separate evidence'
