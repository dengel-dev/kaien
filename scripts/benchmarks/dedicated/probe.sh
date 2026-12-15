#!/bin/bash
# Keep matched/rate.go unchanged for the earlier 32-slot ARM64 campaign.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm "$tmp/probe.go"; rmdir "$tmp"' EXIT
sed -e 's/GOMAXPROCS(2)/GOMAXPROCS(12)/' -e 's/const workers = 32/const workers = 128/' \
    -e 's/PerHost: 32/PerHost: 128/g' -e 's/rate > 100000/rate > 160000/' \
    -e 's/secs > 60/secs > 300/' "$(dirname "$0")/../matched/rate.go" > "$tmp/probe.go"
grep -q 'MaxConnsPerHost: 128' "$tmp/probe.go"
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -trimpath -o probe "$tmp/probe.go"
