#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
stage=$(mktemp -d)
trap 'rm -r "$stage"' EXIT
cp LICENSE packaging/pypi/README.md packaging/pypi/pyproject.toml "$stage/"
cp scripts/preview-mcp.py "$stage/kaien_mcp.py"
uv build --out-dir "$PWD/dist" "$stage"
