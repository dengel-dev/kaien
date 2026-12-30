#!/usr/bin/env bash
# Run in a disposable checkout. Build the dashboard before the Rust embed.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo fmt --check
make check-templates
: "${CARGO_TARGET_DIR:=$PWD/target}"
export CARGO_TARGET_DIR
npm ci --prefix ui --no-audit --no-fund
npm --prefix ui run check
npm --prefix ui test
npm --prefix ui run build
cargo build --locked -p kaien-core -p kaien-agent
controller="$CARGO_TARGET_DIR/debug/kaien"

# Fail on a placeholder, a stale embed, or an incomplete SvelteKit build.
python3 -B - "$controller" <<'PY'
from pathlib import Path
import re
import sys

ui = Path("ui/build")
index = (ui / "index.html").read_bytes()
assets = list((ui / "_app/immutable").rglob("*.js"))
binary = Path(sys.argv[1]).read_bytes()
entries = re.findall(rb'/_app/immutable/entry/(?:start|app)\.[\w-]+\.js', index)
if len(set(entries)) < 2 or not assets or index not in binary:
    sys.exit("Missing or stale embedded dashboard")
for entry in entries:
    if not (ui / entry.decode().lstrip("/")).is_file():
        sys.exit("Missing dashboard entry")
for asset in assets:
    if not asset.stat().st_size or asset.read_bytes() not in binary:
        sys.exit(f"Missing embedded asset {asset.name}")
print(f"PASS dashboard index and {len(assets)} JavaScript files embedded")
PY

python3 -B scripts/test-init-permissions.py "$controller"
if [[ -n "${KAIEN_PREVIOUS_BIN:-}" ]]; then
    python3 -B scripts/test-init-permissions.py "$controller" "$KAIEN_PREVIOUS_BIN"
else
    echo "SKIP previous controller config (set KAIEN_PREVIOUS_BIN)"
fi
python3 -B scripts/test-placement-beta.py
python3 -B scripts/test-quickstart.py
cargo test --locked --workspace
cargo clippy --locked --workspace --all-targets -- -D warnings
