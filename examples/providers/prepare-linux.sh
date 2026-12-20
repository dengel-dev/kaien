#!/usr/bin/env bash
# Cloud-init shell user data or a one-time SSH preparation of a disposable VM.
set -euo pipefail

[[ $(uname -s) == Linux && $EUID == 0 ]] || {
    echo 'Prepare a disposable Linux VM as root.' >&2
    exit 1
}
if [[ -e /etc/kaien/kaien.toml || -e /usr/local/bin/kaien ||
      -e /usr/local/lib/kaien/kaien || -e /etc/systemd/system/kaien.service ]]; then
    echo 'Refusing a host with an existing Kaien installation.' >&2
    exit 1
fi

# shellcheck source=/dev/null
source /etc/os-release
case "$ID:$VERSION_ID" in
    debian:12|ubuntu:24.04) ;;
    *) echo 'Use Debian 12 or Ubuntu 24.04.' >&2; exit 1 ;;
esac
case $(uname -m) in
    x86_64)
        arch=amd64
        buildkit_sha=4c4f173e211d644cc02b04f6af5701d570888edcc28509e2b2835fa1cff49b67
        ;;
    aarch64)
        arch=arm64
        buildkit_sha=57def7822b3159b49843bcce41adde80f5622d0f28352acd5779a082b6ab9eb1
        ;;
    *) echo 'Use x86_64 or arm64.' >&2; exit 1 ;;
esac

export DEBIAN_FRONTEND=noninteractive
apt-get update
# Some minimal cloud images enable AppArmor in the kernel without its parser.
apt-get install -y --no-install-recommends \
    apparmor ca-certificates curl docker.io git gnupg gpgv iptables openssl python3 python3-argon2 sqlite3 tar
systemctl enable --now docker.service
docker --host=unix:///var/run/docker.sock version --format '{{.Server.Version}}'

# Use the pinned standalone builder for the exact-source private previews.
# Keep all build tools, cache and socket outside Kaien's installation.
builder=/usr/local/lib/kaien-provider-buildkit
archive=buildkit-v0.35.2.linux-${arch}.tar.gz
if [[ ! -e $builder ]]; then
    work=$(mktemp -d)
    trap 'rm -rf -- "$work"' EXIT
    curl -qfsSL --proto '=https' --proto-redir '=https' --retry 3 --max-time 180 \
        "https://github.com/moby/buildkit/releases/download/v0.35.2/$archive" -o "$work/$archive"
    (cd "$work"; printf '%s  %s\n' "$buildkit_sha" "$archive" | sha256sum --check; tar xf "$archive")
    install -d -m 0755 /usr/local/lib
    mv "$work/bin" "$builder"
fi
[[ -x $builder/buildctl && -x $builder/buildkitd ]]
"$builder/buildctl" --version | grep -q 'v0.35.2'
export PATH="$builder:$PATH"
export KAIEN_BUILDKIT_HOST=unix:///run/kaien-provider-buildkit/buildkitd.sock
if ! systemctl is-active --quiet kaien-provider-buildkit.service; then
    systemd-run --collect --unit=kaien-provider-buildkit \
        --property=RuntimeDirectory=kaien-provider-buildkit \
        --property=RuntimeDirectoryMode=0700 --setenv="PATH=$PATH" \
        "$builder/buildkitd" --addr "$KAIEN_BUILDKIT_HOST" \
        --root /var/lib/kaien-provider-buildkit --containerd-worker=false \
        --oci-worker=true --oci-worker-net=bridge --oci-cni-binary-dir "$builder"
fi
for _ in {1..30}; do
    if "$builder/buildctl" --addr "$KAIEN_BUILDKIT_HOST" debug workers; then
        echo 'Linux test prerequisites installed. Verify and install Kaien separately.'
        exit 0
    fi
    sleep 1
done
echo 'The private BuildKit worker did not become ready.' >&2
exit 1
