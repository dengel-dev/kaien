#!/usr/bin/env bash
# Run only in the dedicated benchmark checkout. Dependencies and tools must already exist.
set -euo pipefail
export CARGO_PROFILE_RELEASE_STRIP=none
out=$(realpath "${1:?fixture directory}")
case_name=${2:?variant}
build() {
  cargo build --locked --release -p kaien-proxy --example proxy_bench
  cp "${CARGO_TARGET_DIR:-target}/release/examples/proxy_bench" "$out/proxy_$case_name"
}
case "$case_name" in
  bench) build ;;
  fat) export CARGO_PROFILE_RELEASE_LTO=fat; build ;;
  cgu16) export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16; build ;;
  native) export RUSTFLAGS="-Ctarget-cpu=native"; build ;;
  pgo_mimalloc)
    test -x "$out/proxy_pgo"
    sha256sum --check "$out/mimalloc.sha256"
    sed 's|\./proxy_bench |./proxy_pgo |' "$out/proxy_mimalloc" > "$out/proxy_pgo_mimalloc"
    grep -q 'LD_PRELOAD=.* ./proxy_pgo ' "$out/proxy_pgo_mimalloc"
    chmod +x "$out/proxy_pgo_mimalloc"
    ;;
  jemalloc|mimalloc)
    lib=$(ldconfig -p | awk -v lib="lib$case_name.so." 'index($1,lib)==1 && !p {print $NF;p=1}')
    test -f "$lib"
    sha256sum "$lib" > "$out/$case_name.sha256"
    printf '#!/bin/sh\nexec env LD_PRELOAD="%s" ./proxy_bench "$@"\n' "$lib" > "$out/proxy_$case_name"
    chmod +x "$out/proxy_$case_name"
    ;;
  train)
    # Use an explicit target so build scripts and proc macros are not instrumented.
    triple=$(rustc -vV | sed -n 's/^host: //p')
    mkdir -m 700 "$out/pgo"
    RUSTFLAGS="-Cprofile-generate=$out/pgo" cargo build --target "$triple" --locked --release -p kaien-proxy --example proxy_bench
    cp "${CARGO_TARGET_DIR:-target}/$triple/release/examples/proxy_bench" "$out/proxy_train"
    ;;
  pgo|pgo_fat)
    triple=$(rustc -vV | sed -n 's/^host: //p')
    profiler="$(rustc --print sysroot)/lib/rustlib/$triple/bin/llvm-profdata"
    if [[ $case_name == pgo_fat ]]; then
      test -s "$out/train.profdata"
      export CARGO_PROFILE_RELEASE_LTO=fat
    else
      "$profiler" merge -o "$out/train.profdata" "$out"/pgo/*.profraw
    fi
    "$profiler" show "$out/train.profdata" > "$out/pgo-stats.txt"
    grep -Eq '^Maximum function count: [1-9]' "$out/pgo-stats.txt"
    RUSTFLAGS="-Cprofile-use=$out/train.profdata" cargo build --target "$triple" --locked --release -p kaien-proxy --example proxy_bench
    cp "${CARGO_TARGET_DIR:-target}/$triple/release/examples/proxy_bench" "$out/proxy_$case_name"
    ;;
  *) echo "unknown variant" >&2; exit 1 ;;
esac
sha256sum "$out/proxy_$case_name"
