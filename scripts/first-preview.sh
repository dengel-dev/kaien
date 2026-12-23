#!/usr/bin/env bash
# A bounded example for a fresh, disposable Kaien controller. No promotion.
set -euo pipefail
umask 077
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
fail() { printf 'First preview: %s\n' "$*" >&2; exit 1; }

usage() {
    echo 'Usage: sudo bash scripts/first-preview.sh [--setup-only]'
    echo 'Run on a disposable Linux controller after the verified Kaien install.'
    echo 'Install a dedicated BuildKit worker and configure the reviewed sample.'
    echo 'By default, prepare its private preview and stop at independent review.'
}
setup_only=no
case ${1:-} in
    '') ;;
    --setup-only) setup_only=yes ;;
    --help) usage; exit 0 ;;
    *) usage; exit 2 ;;
esac
(( $# <= 1 )) || fail 'Unexpected arguments'
(( EUID == 0 )) || fail 'Run as root on the disposable controller'
[[ $(uname -s) == Linux && -d /run/systemd/system ]] || fail 'Linux with systemd required'
case $(uname -m) in
    x86_64|amd64) arch=amd64; digest=4c4f173e211d644cc02b04f6af5701d570888edcc28509e2b2835fa1cff49b67 ;;
    aarch64|arm64) arch=arm64; digest=57def7822b3159b49843bcce41adde80f5622d0f28352acd5779a082b6ab9eb1 ;;
    *) fail 'Supported architectures are x86_64 and arm64' ;;
esac

config=/etc/kaien/kaien.toml
root=/opt/kaien-first-preview
source_dir=$root/reviewed
worker=kaien-first-preview-buildkit.service
unit=/etc/systemd/system/$worker
dropin=/etc/systemd/system/kaien.service.d/80-first-preview.conf
socket=unix:///run/kaien-first-preview/buildkitd.sock
revision=1aacda7b8f7c2c62a9e0121834e94a3dab850e85
archive=buildkit-v0.35.2.linux-$arch.tar.gz
for command in kaien docker git curl sha256sum tar python3 systemctl flock; do
    command -v "$command" >/dev/null || fail "Missing $command; follow the installation guide first"
done
[[ -f $config && ! -L $config ]] || fail 'No regular Kaien controller configuration'
systemctl is-active --quiet kaien.service || fail 'Start Kaien first'
systemctl is-active --quiet docker.service || fail 'Start Docker first'
[[ $(systemctl show kaien.service -p User --value) =~ ^(root)?$ ]] || fail 'The sample requires the default root service account'
exec 9>/run/kaien-first-preview.lock
flock -n 9 || fail 'Another sample setup is running'

# Keep the entire lab separate. Existing custom builders and aliases remain owned
# by the operator. Refuse collisions rather than edit someone else's setup.
for path in "$root" "$unit" "$dropin"; do
    [[ ! -e $path && ! -L $path ]] || fail "Existing sample setup: $path. Use its saved command or clean up the lab as documented."
done
if systemctl show kaien.service -p Environment --value | grep -q 'KAIEN_BUILDKIT_HOST='; then
    fail 'A BuildKit endpoint is already configured; use the manual preview guide'
fi
domain=$(python3 - "$config" <<'PY'
import sys, tomllib
with open(sys.argv[1], 'rb') as f:
    data = tomllib.load(f)
if data.get('preview_sources'):
    sys.exit('Existing preview sources; use the manual preview guide')
print(data['domain'])
PY
)
[[ -n $domain ]] || fail 'No admin domain in the configuration'
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

printf 'Downloading verified BuildKit 0.35.2 and the reviewed sample...\n'
curl -qfsSL --proto '=https' --max-time 180 \
    "https://github.com/moby/buildkit/releases/download/v0.35.2/$archive" -o "$work/$archive"
printf '%s  %s\n' "$digest" "$work/$archive" | sha256sum -c -
install -d -m 0700 "$root"
tar -xzf "$work/$archive" -C "$root"
git -c core.hooksPath=/dev/null clone -q --depth 1 --branch v0.15.0 \
    https://github.com/dengel-dev/kaien.git "$source_dir"
[[ $(git -C "$source_dir" rev-parse HEAD) == "$revision" ]] || fail 'Sample revision does not match the reviewed release'
git -C "$source_dir" switch -q -c main

cat > "$unit" <<EOF
[Unit]
Description=Kaien disposable first-preview BuildKit worker
After=docker.service
Requires=docker.service

[Service]
Type=simple
RuntimeDirectory=kaien-first-preview
RuntimeDirectoryMode=0700
ExecStart=$root/bin/buildkitd --addr $socket --root $root/cache --containerd-worker=false --oci-worker=true --oci-worker-net=bridge --oci-cni-binary-dir $root/bin
Environment=PATH=$root/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
Restart=on-failure

[Install]
WantedBy=multi-user.target
EOF
chmod 0644 "$unit"
systemctl daemon-reload
systemctl enable --now "$worker"
for _ in {1..40}; do
    if "$root/bin/buildctl" --addr "$socket" debug workers >/dev/null 2>&1; then
        break
    fi
    sleep 1
done
"$root/bin/buildctl" --addr "$socket" debug workers >/dev/null || fail 'BuildKit worker did not become ready'

cp -p "$config" "$root/kaien.toml.before"
# An appended table is sufficient. Preserve the existing generated config and
# validate a candidate before replacing it with identical ownership and mode.
cp -p "$config" "$work/kaien.toml"
cat >> "$work/kaien.toml" <<EOF

[preview_sources.garden]
repository = "$source_dir"
subdirectory = "examples/preview"
branch = "main"
migration = "none"
ttl_seconds = 1800
preview_first = false
EOF
python3 - "$work/kaien.toml" <<'PY'
import sys, tomllib
with open(sys.argv[1], 'rb') as f:
    tomllib.load(f)
PY
install -d -m 0755 /etc/systemd/system/kaien.service.d
cat > "$dropin" <<EOF
[Service]
Environment=KAIEN_BUILDKIT_HOST=$socket
Environment=PATH=$root/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
EOF
chmod 0644 "$dropin"
# Configuration can contain credentials. Never write it with broad permissions.
install -m 0600 "$work/kaien.toml" "$config"
systemctl daemon-reload
systemctl restart kaien.service
for _ in {1..40}; do
    if kaien preview list --config "$config" >/dev/null 2>&1; then
        break
    fi
    sleep 1
done
kaien preview list --config "$config" >/dev/null || fail 'Kaien did not become ready'
printf 'Reviewed sample: %s\n' "$revision"
printf 'Agent call: kaien_preview_prepare with source "garden" and expected_commit "%s"\n' "$revision"
if [[ $setup_only == yes ]]; then
    printf 'Ready. Run: sudo kaien preview prepare garden --commit %s\n' "$revision"
    exit 0
fi
result="$work/result.json"
kaien preview prepare garden --commit "$revision" --config "$config" > "$result"
python3 - "$result" "$revision" "$domain" <<'PY'
import json, sys, uuid
with open(sys.argv[1]) as f:
    item = json.load(f)
if item.get('status') != 'requested' or item.get('commit') != sys.argv[2] or any(
    item.get('checks', {}).get(check) != 'passed' for check in ('runtime', 'route', 'worker')
) or not item.get('approval_id'):
    sys.exit('Review was not requested with all checks passing; inspect the preview in the dashboard.')
preview = uuid.UUID(item['id'])
print('Private review: https://' + sys.argv[3] + '/previews?id=' + str(preview))
print('Status: requested; runtime, route and worker passed. Human approval required.')
print('Preview ID:', preview)
PY
