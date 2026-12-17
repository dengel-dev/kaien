#!/bin/bash
# Keep the entire program inside functions until the download is complete.
# Bootstrap only. The operator owns upgrades and credential rotation.
fail() { printf 'Kaien: %s\n' "$*" >&2; exit 1; }

# Only the bare sample invocation needs help on 0.9.0. All other invocations
# (including --plan, --domain and JSON automation) run the unmodified binary.
launcher() {
    cat <<'LAUNCHER'
#!/bin/bash
set -eu
binary=/usr/local/lib/kaien/kaien
if [[ $# != 3 || $1 != deploy || $2 != --repository || $3 != dengel-dev/kaien-hello || ! -t 0 ]]; then
    exec "$binary" "$@"
fi
read -rp 'Public app hostname (different from dashboard): ' host
[[ $host =~ ^([a-z0-9][a-z0-9-]*\.)+[a-z]{2,63}$ ]] || { echo 'Enter a DNS name without https:// or a path.' >&2; exit 2; }
# Only an empty controller gets the fast certificate refresh. Never interrupt
# an established deployment when someone tries this sample later.
first=no
if [[ $(cd /etc/kaien && RUST_LOG=error "$binary" apps list) == '[]' ]]; then
    first=yes
    echo 'First app: Kaien will briefly restart to load its new certificate.'
fi
"$binary" "$@" --domain "$host"
url="https://$host/"
echo "Checking public TLS and the sample response..."
until [[ $(curl -qfsS --noproxy '*' --proto '=https' --max-time 5 --max-filesize 65536 "$url" 2>/dev/null) == *'Welcome to nginx!'* ]]; do
    if [[ $first == yes && -s /var/lib/kaien/certs/$host.pem && -s /var/lib/kaien/certs/$host.key ]]; then
        first=no
        systemctl restart kaien.service
    fi
    if (( SECONDS >= 320 )); then
        echo "Receipt verified, public response unconfirmed. Check DNS, ports 80/443 and journalctl -u kaien." >&2
        exit 1
    fi
    sleep 2
done
echo "Live: $url"
LAUNCHER
}

main() {
    set -euo pipefail
    umask 077
    export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
    local dry=no remove=no arg arch
    for arg in "$@"; do
        case "$arg" in
            --dry-run) dry=yes ;;
            --uninstall) remove=yes ;;
            --help) echo 'Usage: get-kaien.sh [--dry-run] [--uninstall]'; return ;;
            *) fail "Unknown option: $arg" ;;
        esac
    done
    [[ $(uname -s) == Linux ]] || fail 'Linux with systemd required'
    case $(uname -m) in
        x86_64|amd64) arch=x86_64 ;;
        aarch64|arm64) arch=aarch64 ;;
        *) fail 'Supported Linux CPUs: x86_64, arm64' ;;
    esac
    local root=https://github.com/dengel-dev/kaien/releases/download/v0.9.0
    local archive="kaien-0.9.0-linux-$arch-bookworm.tar.gz"
    local dir=/usr/local/lib/kaien cli=/usr/local/bin/kaien unit=/etc/systemd/system/kaien.service
    local config=/etc/kaien/kaien.toml
    if [[ $arch == x86_64 ]] && getconf GNU_LIBC_VERSION | awk '{split($2,v,"."); exit !(v[1]==2 && v[2]>=39)}'; then
        archive="kaien-0.9.0-linux-x86_64.tar.gz"
    fi
    if [[ $remove == yes ]]; then
        echo 'Stop Kaien and remove the bootstrap-managed unit, launcher and binary. Keep configuration, data, Docker and apps.'
    else
        echo "Install prerequisites, verify $root/$archive and both signatures, initialize once, enable systemd and run doctor."
    fi
    [[ $dry == no ]] || return 0
    (( EUID == 0 )) || fail 'Run as root'
    [[ -d /run/systemd/system ]] || fail 'systemd must be running'
    cd /
    exec 9>/run/kaien-bootstrap.lock
    flock -n 9 || fail 'Another installer is running'
    for path in "$dir" "$cli" "$unit" /etc/kaien "$config"; do
        [[ ! -L $path ]] || fail "Refusing symlink: $path"
    done
    if [[ -f $dir/installed.sha256 ]]; then
        sha256sum --status -c "$dir/installed.sha256" || fail 'Managed files changed. Inspect manually.'
    elif [[ -e $dir || -e $cli || -e $unit ]]; then
        fail 'Existing or partial installation. Refusing to overwrite unmanaged files.'
    elif [[ $remove == yes ]]; then
        return 0
    fi
    if [[ $remove == yes ]]; then
        systemctl disable --now kaien.service
        unlink "$unit"
        systemctl daemon-reload
        unlink "$cli"
        unlink "$dir/kaien"
        unlink "$dir/installed.sha256"
        rmdir "$dir"
        return
    fi
    work=$(mktemp -d)
    trap 'rm -r -- "$work"' EXIT
    cd "$work"
    if [[ ! -f $config ]]; then
        [[ -t 1 ]] && test -r /dev/tty || fail 'Use an interactive terminal for first setup'
        [[ ! -e /var/lib/kaien/kaien.db ]] || fail 'Restore the original config before starting existing state'
    fi
    if [[ ! -e $cli ]]; then
        command -v apt-get >/dev/null || fail 'Use Ubuntu 24.04 or Debian 12'
        local packages=(ca-certificates curl gpg gpgv git)
        command -v docker >/dev/null || packages+=(docker.io)
        export DEBIAN_FRONTEND=noninteractive
        apt-get -o Acquire::Retries=2 -o DPkg::Lock::Timeout=90 update -qq
        apt-get -o DPkg::Lock::Timeout=90 install -y --no-install-recommends "${packages[@]}"
        for file in kaien-release.asc "$archive.sha256" "$archive.sha256.asc" "$archive.asc" "$archive"; do
            curl -qfsSL --proto '=https' --proto-redir '=https' --retry 2 --max-time 100 -o "$file" "$root/$file"
        done
        gpg --batch --dearmor --output release.gpg kaien-release.asc
        echo '58c778fe1569d64caab856e87216cd16c2407f5b006158a58ae513756dedbf4b  release.gpg' | sha256sum -c -
        gpgv --keyring "$PWD/release.gpg" "$archive.sha256.asc" "$archive.sha256"
        gpgv --keyring "$PWD/release.gpg" "$archive.asc" "$archive"
        [[ $(sha256sum "$archive") == "$(cat "$archive.sha256")" ]] || fail 'Archive checksum mismatch'
        tar -xzf "$archive"
        ./kaien --version
        install -d -m 0755 "$dir" /usr/local/bin
        sh ./install.sh --bin-dir "$dir" .
        launcher > launcher.sh
        install -m 0755 launcher.sh "$cli"
        "$dir/kaien" install-service
        sha256sum "$unit" "$cli" "$dir/kaien" > "$dir/installed.sha256"
    fi
    systemctl enable --now docker.service
    if [[ ! -f $config ]]; then
        install -d -m 0700 /etc/kaien
        echo 'Enter your dashboard DNS name and email. Choose N for staging. Save the one-time token privately.'
        (cd /etc/kaien && "$dir/kaien" init </dev/tty)
    fi
    local fresh=no dashboard
    dashboard=$(sed -nE 's/^domain = "([a-zA-Z0-9.-]+)"$/\1/p' "$config")
    [[ -n $dashboard ]] || fail 'Expected a dashboard hostname in the generated config'
    [[ -e /var/lib/kaien/kaien.db ]] || fresh=yes
    systemctl daemon-reload
    systemctl enable --now kaien.service
    echo 'Waiting for the local controller and a trusted dashboard certificate...'
    local deadline=$((SECONDS+150))
    until "$dir/kaien" doctor --config "$config" > doctor.log 2>&1; do
        if [[ $fresh == yes && -s /var/lib/kaien/certs/$dashboard.pem && -s /var/lib/kaien/certs/$dashboard.key ]]; then
            fresh=no
            echo 'Loading the new dashboard certificate...'
            systemctl restart kaien.service
        fi
        if (( SECONDS >= deadline )) || systemctl is-failed --quiet kaien.service; then
            cat doctor.log >&2
            fail 'Check DNS, inbound TCP 80/443 and journalctl -u kaien. Rerun after correcting.'
        fi
        sleep 3
    done
    cat doctor.log
    echo "Dashboard: https://$dashboard"
}
main "$@"
