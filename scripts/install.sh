#!/bin/sh
# Install a local Kaien release bundle or fetch the two controller artifacts
# from an operator-selected HTTPS release directory. Never run as part of curl.
set -eu
umask 077
fail() { printf 'kaien installer: %s\n' "$*" >&2; exit 1; }
usage() {
    echo 'Usage: install.sh [--agent | --prefer-v3 | --backup-tools] [--bin-dir /absolute/path] [--sha256 HEX] RELEASE_DIRECTORY_OR_HTTPS_URL'
}
binary=kaien
prefer_v3=no
backup_tools=no
bin_dir=/usr/local/bin
pin=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --agent) binary=kaien-agent ;;
        --backup-tools) backup_tools=yes ;;
        --prefer-v3) prefer_v3=yes ;;
        --bin-dir) shift; bin_dir=${1:?missing destination} ;;
        --sha256) shift; pin=${1:?missing sha256} ;;
        --help) usage; exit 0 ;;
        -*) usage >&2; exit 2 ;;
        *) break ;;
    esac
    shift
done
[ "$#" -eq 1 ] || { usage >&2; exit 2; }
case "$bin_dir" in /*) ;; *) fail 'destination must be absolute' ;; esac
[ "$(uname -s)" = Linux ] || fail 'Linux is required'
[ -d "$bin_dir" ] && [ -w "$bin_dir" ] || fail 'choose a writable bin directory'
check_destination() {
    [ ! -L "$1" ] || fail 'refusing to overwrite a symlink'
    [ ! -e "$1" ] || [ -f "$1" ] || fail 'destination must be a regular file'
}
work=$(mktemp -d "$bin_dir/.kaien-install-XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 1' INT TERM HUP
src=${1%/}
if [ "$backup_tools" = yes ]; then
    [ "$binary" = kaien ] && [ "$prefer_v3" = no ] || fail 'install backup tools separately'
    [ -z "$pin" ] || fail 'backup tools require a verified local release bundle'
    case "$src" in *://*) fail 'backup tools require a verified local release bundle' ;; esac
    tools="kaien-publication-backup.py kaien-backup.sh kaien-restore-drill.sh kaien-backup-alert.sh"
    files=
    for tool in $tools; do
        check_destination "$bin_dir/$tool"
        files="$files $tool $tool.sha256"
    done
else
    check_destination "$bin_dir/$binary"
    files="$binary $binary.sha256"
fi
if [ "$prefer_v3" = yes ]; then
    [ "$binary" = kaien ] || fail 'v3 applies only to the controller'
    [ -z "$pin" ] || fail 'verify the whole local bundle before selecting v3'
    case "$src" in *://*) fail 'v3 requires a verified local release bundle' ;; esac
    # Prefer the portable binary if there was no optimized build.
    if [ -e "$src/kaien-v3" ] || [ -e "$src/kaien-v3.sha256" ] ||
       [ -L "$src/kaien-v3" ] || [ -L "$src/kaien-v3.sha256" ]; then
        files="$files kaien-v3 kaien-v3.sha256"
    fi
fi
case "$src" in
    https://*)
        [ -n "$pin" ] || fail 'remote downloads require --sha256 from the approved release'
        for file in $files; do
            curl -q --proto '=https' --proto-redir '=https' --fail --silent --show-error \
                --location --max-time 180 --output "$work/$file" "$src/$file"
        done ;;
    *://*) fail 'HTTPS required' ;;
    *)
        for file in $files; do
            [ -f "$src/$file" ] && [ ! -L "$src/$file" ] || fail "regular file required: $file"
            cp -- "$src/$file" "$work/$file"
        done ;;
esac
cd "$work"
# Never pass a downloaded filename or manifest to sha256sum --check.
if [ "$backup_tools" = yes ]; then
    # Stage and verify the whole set before updating even one destination.
    for tool in $tools; do
        actual=$(sha256sum "$tool")
        [ "$(cat "$tool.sha256")" = "$actual" ] || fail "checksum or filename mismatch: $tool"
        case "$tool" in *.sh) chmod 0755 "$tool" ;; *.py) chmod 0644 "$tool" ;; esac
    done
    for tool in $tools; do
        mv -fT "$tool" "$bin_dir/$tool"
    done
    echo "Installed backup tools in $bin_dir. No timers or services changed."
    exit 0
fi
actual=$(sha256sum "$binary")
[ "$(cat "$binary.sha256")" = "$actual" ] || fail 'checksum or filename mismatch'
[ -z "$pin" ] || [ "$pin" = "${actual%% *}" ] || fail 'pinned SHA-256 mismatch'
# Ask the running glibc loader about CPU and OS state. Never probe v3 by
# starting the controller. An unavailable loader or missing library falls
# back to the portable binary from this same verified bundle.
supports_v3() {
    [ "$(uname -m)" = x86_64 ] || return 1
    loader=/lib64/ld-linux-x86-64.so.2
    [ -x "$loader" ] || return 1
    # Require glibc 2.36+ for the optimized RELR profile.
    getconf GNU_LIBC_VERSION | awk -F '[ .]' '
        $1 == "glibc" && ($2 > 2 || ($2 == 2 && $3 >= 36)) { ok=1 }
        END { exit !ok }
    ' || return 1
    LC_ALL=C "$loader" --help 2>/dev/null |
        grep -Eq '^[[:space:]]*x86-64-v3 \(supported, searched\)' || return 1
    # Some loaders report missing symbol versions only on stderr.
    "$loader" --list "$PWD/kaien-v3" >/dev/null 2>loader.stderr &&
        [ ! -s loader.stderr ]
}
selected=$binary
if [ "$prefer_v3" = yes ]; then
    if [ -f kaien-v3 ]; then
        expected=$(sha256sum kaien-v3)
        [ "$(cat kaien-v3.sha256)" = "$expected" ] || fail 'v3 checksum or filename mismatch'
        if supports_v3; then selected=kaien-v3; fi
    fi
    if [ "$selected" = kaien ]; then
        echo 'No compatible v3 build detected. Using portable controller.'
    else
        echo 'Using the x86-64-v3 controller.'
    fi
fi
chmod 0755 "$selected"
mv -fT "$selected" "$bin_dir/$binary"
echo "Installed $bin_dir/$binary"
if [ "$binary" = kaien ]; then
    echo 'For a fresh host, create /etc/kaien with mode 0700 and run kaien init there.'
    echo 'For upgrades, back up your state and restart the service. Run kaien doctor afterwards.'
fi
