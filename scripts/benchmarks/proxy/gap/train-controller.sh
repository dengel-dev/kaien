#!/usr/bin/env bash
# Run in a trusted, disposable Linux checkout after the proxy suites.
set -euo pipefail
umask 077
fixture=$(realpath "${1:?fixture}")
ip=${2:?private server address}
suite=${3:-train-full}
[[ $suite == train-full || $suite == train-fast || $suite == train-join ]]
[[ "$fixture" =~ ^/[A-Za-z0-9._/-]+$ ]]
test -e ui/build/index.html
test ! -e "$fixture/controller.profraw"
test ! -e "$fixture/full.profdata"
triple=$(rustc -vV | sed -n 's/^host: //p')
profiler="$(rustc --print sysroot)/lib/rustlib/$triple/bin/llvm-profdata"
unset CARGO_ENCODED_RUSTFLAGS
export CARGO_PROFILE_RELEASE_STRIP=none
cargo_flags=()
if [[ ${KAIEN_BENCH_COMPACT:-0} == 1 ]]; then
  cargo_flags=(--config "$(dirname "$0")/compact.toml")
fi
link_flags=""
if [[ ${KAIEN_BENCH_RELR:-0} == 1 ]]; then
  # Opt in only for a deployment target with a RELR-capable loader.
  [[ "$triple" == x86_64-unknown-linux-gnu ]]
  link_flags="-Clink-arg=-Wl,-z,pack-relative-relocs"
fi
if [[ ${KAIEN_BENCH_V3:-0} == 1 ]]; then
  [[ "$triple" == x86_64-unknown-linux-gnu ]]
  link_flags="$link_flags -Ctarget-cpu=x86-64-v3"
fi
build() {
  RUSTFLAGS="$1 $link_flags" cargo "${cargo_flags[@]}" build --target "$triple" --locked --release -p kaien-core --bin kaien
  install -m 755 "${CARGO_TARGET_DIR:-target}/$triple/release/kaien" "$fixture/$2"
}
build "-Cprofile-generate=$fixture/pgo" kaien-train
(
  cd "$fixture"
  sudo -n python3 -Bu -m gap.run --ip "$ip" --suite "$suite" --rounds 1 --seconds 20 "$suite"
  sudo -n chown "$(id -u):$(id -g)" controller.profraw "$suite" "$suite"/{manifest.json,windows.jsonl,summary.json,checks.json}
  python3 -B -m gap.run --report "$suite" >/dev/null
  python3 - "$suite" <<'PY'
import sys
import json
from pathlib import Path
d = json.loads((Path(sys.argv[1]) / "checks.json").read_text())
if d["binary"] != "kaien-train" or d["load"]["errors"] or d["load"]["valid"] != 20000:
    raise SystemExit("unverified controller training")
PY
)
"$profiler" merge -o "$fixture/full.profdata" "$fixture/controller.profraw"
"$profiler" show "$fixture/full.profdata" > "$fixture/full-stats.txt"
grep -Eq '^Maximum function count: [1-9]' "$fixture/full-stats.txt"
build "-Cprofile-use=$fixture/full.profdata" kaien-trained
if [[ ${KAIEN_BENCH_LAYOUT:-0} == 1 ]]; then
  [[ "$triple" == x86_64-unknown-linux-gnu ]]
  exe="${CARGO_TARGET_DIR:-target}/$triple/release/kaien"
  nm -n "$exe" > "$fixture/symbols"
  "$profiler" show --all-functions --counts "$fixture/full.profdata" |
    python3 "$(dirname "$0")/layout.py" "$fixture/symbols" > "$fixture/order.txt"
  RUSTFLAGS="-Cprofile-use=$fixture/full.profdata $link_flags" \
    cargo "${cargo_flags[@]}" rustc --target "$triple" --locked --release -p kaien-core --bin kaien -- \
    -Clink-arg="-Wl,--symbol-ordering-file=$fixture/order.txt,--no-warn-symbol-ordering"
  install -m 755 "$exe" "$fixture/kaien-trained"
fi
if [[ -n $link_flags ]]; then
  readelf -d "$fixture/kaien-trained" | grep '(RELR)'
fi
strip "$fixture/kaien-trained"
"$fixture/kaien-trained" --version
sha256sum "$fixture/kaien-trained"
