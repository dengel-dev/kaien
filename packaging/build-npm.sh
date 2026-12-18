#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
stage=$(mktemp -d)
trap 'rm -r "$stage"' EXIT
cp LICENSE packaging/npm/package.json packaging/npm/README.md packaging/npm/kaien-mcp.mjs "$stage/"
mkdir -p dist
npm pack --ignore-scripts --pack-destination "$PWD/dist" "$stage"
