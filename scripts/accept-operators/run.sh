#!/bin/bash
# Run only from a new copy of this directory on an Apple Silicon test host.
set -euo pipefail
umask 077
bundle=${1:?Pass the verified Kaien 0.10.0 arm64 Bookworm tarball}
test "$(shasum -a 256 "$bundle" | awk '{print $1}')" = 3a5b94a097a9b077291224f3862b5ab060752ffd62363bc9e1e7d9dee70a6c17
for tool in limactl playwright-cli python3 openssl; do command -v "$tool" >/dev/null; done
python3 -c 'import pexpect,cryptography'
test -x ./guest
test ! -e pw
mkdir evidence
KAIEN_TEST_VM="kui$(openssl rand -hex 5)"
export KAIEN_TEST_VM
export LIMA_HOME="$HOME/.lima"
test ! -e "$LIMA_HOME/$KAIEN_TEST_VM"
pwc() { playwright-cli -s="$KAIEN_TEST_VM" "$@"; }
cleanup() {
  set +e
  pwc close >/dev/null 2>&1
  if test -f pw; then : >pw; fi
  if test -S socket; then ./guest -S "$PWD/socket" -O exit; fi
  limactl stop "$KAIEN_TEST_VM" && limactl delete "$KAIEN_TEST_VM"
}
limactl create --name="$KAIEN_TEST_VM" --tty=false ./debian.yaml
trap cleanup EXIT
limactl start --tty=false "$KAIEN_TEST_VM"
./guest 'set -e; mkdir -m700 release;cd release;tar -xzf -;sudo sh ./install.sh .;sudo install -d -m0700 /etc/kaien;sudo kaien --version' <"$bundle"
python3 init.py
./guest 'set -e;cd /;sudo kaien install-service;sudo systemctl daemon-reload;sudo systemctl enable --now kaien;sudo docker pull nginx:alpine'
./guest 'cat >/tmp/tui.yaml' <tui.yaml
./guest 'sudo cat /var/lib/kaien/certs/default.crt' >default.crt
pin=$(openssl x509 -in default.crt -noout -pubkey | openssl pkey -pubin -outform DER | openssl dgst -sha256 -binary | openssl base64)
cat >config.json <<CONFIG
{"browser":{"browserName":"chromium","launchOptions":{"channel":"chrome","args":["--host-resolver-rules=MAP panel.test 127.0.0.1","--ignore-certificate-errors-spki-list=$pin","--no-proxy-server"]}}}
CONFIG
./guest -o ExitOnForwardFailure=yes -M -S "$PWD/socket" -fN -L 127.0.0.1:19443:127.0.0.1:443
pwc open --config="$PWD/config.json" https://panel.test:19443/login
python3 exercise.py
python3 observe.py
python3 verify.py evidence
