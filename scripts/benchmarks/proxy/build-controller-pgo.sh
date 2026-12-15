#!/usr/bin/env bash
# Optional Linux experiment. Only use the current trusted fixture's own profile.
set -euo pipefail
test "$(uname -s)" = Linux
fixture=$(realpath "${1:?pass the private fixture directory}")
[[ "$fixture" =~ ^/[A-Za-z0-9._/-]+$ ]]
test -e ui/build/index.html
test -s "$fixture/train.profdata"
test ! -e "$fixture/controller-pgo"
triple=$(rustc -vV | sed -n 's/^host: //p')
profiler="$(rustc --print sysroot)/lib/rustlib/$triple/bin/llvm-profdata"
"$profiler" show "$fixture/train.profdata" > "$fixture/controller-stats.txt"
grep -Eq '^Maximum function count: [1-9]' "$fixture/controller-stats.txt"
python3 - "$fixture/training/checks.json" <<'PY'
from pathlib import Path
import json
import sys
check = json.loads(Path(sys.argv[1]).read_text())
if check['binary'] != 'proxy_train' or check['load']['errors'] or check['load']['valid'] < 1:
    raise SystemExit('training verification missing or failed')
PY
unset CARGO_ENCODED_RUSTFLAGS
export RUSTFLAGS="-Cprofile-use=$fixture/train.profdata"
export CARGO_PROFILE_RELEASE_STRIP=none
cargo test --target "$triple" --locked --release -p kaien-proxy --test image_delivery -- --ignored --test-threads=1
cargo build --target "$triple" --locked --release -p kaien-core --bin kaien
dist="$fixture/controller-pgo"
mkdir -m 700 "$dist"
install -m 0755 "${CARGO_TARGET_DIR:-target}/$triple/release/kaien" "$dist/kaien"
strip "$dist/kaien"
cd "$dist"
./kaien --version
./kaien --help >/dev/null
sha256sum kaien >kaien.sha256
sha256sum -c kaien.sha256
