#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
# The API embeds ui/build, so build it before compiling the test.
npm run build --prefix ui
cargo test --locked --offline -p kaien-config
cargo test --locked --offline -p kaien-api --test placement offline_registration
