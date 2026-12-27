#!/bin/bash
# Manual qualification only. Do not point this at a production Docker daemon.
set -euo pipefail
umask 077
export LC_ALL=C
die() { echo "$*" >&2; exit 1; }
checksum() { sha256sum "$1" | cut -d' ' -f1; }
test "${KAIEN_TEST_DISPOSABLE:-}" = 1 || die 'Use two isolated Linux test machines'
test "$#" = 2 || die 'Expected a role and a single-use transfer ID'
action=$1
run=$2
[[ $run =~ ^[0-9a-f]{32}$ ]] || die 'Expected a unique operator challenge'
test "$(uname -s)" = Linux && test "$(uname -m)" = aarch64 || die 'Qualification requires linux/arm64'
test "$(nproc)" -ge 2 && test "$(awk '/^MemAvailable:/{print int($2/1024)}' /proc/meminfo)" -ge 350 || die 'Insufficient build or runtime capacity'
test "$(df -Pm . | awk 'END{ print $4 }')" -ge 500 || die 'Insufficient scratch space'
test -f identity.pub && test -f peer.pub || die 'Missing trusted test key'
mine=$(checksum identity.pub)
peer=$(checksum peer.pub)
test "$mine" != "$peer" || die 'Independent keys required'
sign() { openssl pkeyutl -sign -inkey identity -rawin -in "$1" -out "$1.sig"; }
verify() { openssl pkeyutl -verify -pubin -inkey peer.pub -rawin -in "$1" -sigfile "$1.sig" >/dev/null; }
case "$action" in
  build)
    test ! -x /tmp/kaien-agent || die 'Builder must have no runtime agent'
    test -z "$(docker ps -aq)" || die 'Builder has runtime workloads'
    test -S /run/kaien-018-buildkitd.sock || die 'Missing dedicated BuildKit socket'
    kit=(./bin/buildctl --addr unix:///run/kaien-018-buildkitd.sock)
    "${kit[@]}" debug workers | grep -qw linux/arm64 || die 'Incompatible worker'
    test -e context/busybox && test -e context/Dockerfile
    test ! -e request || die 'Use a fresh handoff directory'
    # Build exactly the tiny reviewed offline fixture. No registry push or socket forwarding.
    printf 'FROM scratch\nCOPY busybox /busybox\nENTRYPOINT ["/busybox","echo","pinned-delivery-018"]\n' | cmp - context/Dockerfile
    for pass in 1 2; do
      "${kit[@]}" build --frontend dockerfile.v0 --local context=context --local dockerfile=context \
          --opt platform=linux/arm64 --output type=docker,name=local/kaien-proof:018,dest="fixture-$pass.tar" \
          --metadata-file "proof-$pass.json" > "pass-$pass.log" 2>&1
    done
    grep -q CACHED pass-2.log || die 'Warm build did not reuse cache'
    image=$(python3 - <<'PY'
import json
a,b=[json.load(open("proof-"+str(i)+".json"))["containerimage.config.digest"] for i in [1,2]]
if a!=b: raise SystemExit("Warm build changed the selected image")
print(a)
PY
)
    [[ $image =~ ^sha256:[0-9a-f]{64}$ ]] || die 'Invalid runtime content identifier'
    mv fixture-2.tar image.tar
    test "$(stat -c%s image.tar)" -lt 16777216 || die 'Archive exceeds fixture budget'
    printf '%s\n' kaien-build-trial-v1 "$run" "$mine" "$peer" linux/arm64 "$(checksum context/Dockerfile)" "$(checksum context/busybox)" "$(checksum image.tar)" "$image" > request
    sign request
    echo "Warm cache reused. Approved archive and image ID bound to one target."
    ;;
  receive)
    test ! -e bin/buildkitd && test ! -S /run/kaien-018-buildkitd.sock || die 'Runtime cannot be the build host'
    test -e approved && cmp -s approved request || die 'Delivery differs from the reviewed statement'
    verify request || die 'Invalid sender signature'
    mapfile -t record <request
    [[ ${#record[@]} = 9 && ${record[0]} = kaien-build-trial-v1 && ${record[1]} = "$run" && ${record[2]} = "$peer" && ${record[3]} = "$mine" && ${record[4]} = linux/arm64 ]] || die 'Review ID, roles or platform mismatch'
    [[ ${record[8]} =~ ^sha256:[0-9a-f]{64}$ ]] || die 'Invalid Docker image ID'
    test "${record[7]}" = "$(checksum image.tar)" || die 'Artifact changed in transit'
    mkdir -m 700 "accepted-$run" || die 'Already accepted; inspect the original receipt'
    docker load -i image.tar >/dev/null
    image=$(docker image inspect --format '{{.Id}}' "${record[8]}")
    test "$image" = "${record[8]}"
    test "$(docker image inspect --format '{{.Os}}/{{.Architecture}}' "$image")" = linux/arm64
    marker=$(docker run --rm --network none --read-only --cap-drop=ALL --user 65534:65534 --memory=64m --pids-limit=16 --cpus=0.25 "$image")
    test "$marker" = pinned-delivery-018
    printf '%s\n' kaien-delivery-trial-v1 "$run" "$mine" "$peer" "$(checksum request)" "$image" "$marker" > receipt
    sign receipt
    echo 'Runtime image ID and isolated execution verified'
    ;;
  verify)
    verify receipt || die 'Invalid runtime signature'
    printf '%s\n' kaien-delivery-trial-v1 "$run" "$peer" "$mine" "$(checksum request)" "$(tail -1 request)" pinned-delivery-018 | cmp - receipt
    test -z "$(docker ps -aq)" || die 'Runtime leaked to builder'
    echo 'Signed receipt matches reviewed request, destination and digest'
    ;;
  *) die 'Choose build, receive or verify' ;;
esac
