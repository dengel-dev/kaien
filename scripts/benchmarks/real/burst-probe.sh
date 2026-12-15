#!/bin/bash
# Keep the original fixed-rate generator and TLS verification. The server
# cycles between three exact 1 KiB bodies during a deployment series.
set -euo pipefail
tmp=$(mktemp -d)
trap 'rm -f "$tmp/probe.go"; rmdir "$tmp"' EXIT
test ! -e burst-probe
sed -e 's/GOMAXPROCS(2)/GOMAXPROCS(12)/' -e 's/const workers = 32/const workers = 128/' \
    -e 's/PerHost: 32/PerHost: 128/g' \
    -e '/^func main() {/i\
var second, third []byte
' -e '/expected := read("body")/a\
    second, third = read("body-2"), read("body-3")\
    if len(second)!=1024 || len(third)!=1024 { panic("bad revision bodies") }
' -e 's/bytes.Equal(body, expected)/(bytes.Equal(body, expected) || bytes.Equal(body, second) || bytes.Equal(body, third))/' \
    "$(dirname "$0")/../matched/rate.go" > "$tmp/probe.go"
grep -q 'bytes.Equal(body, third)' "$tmp/probe.go"
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -trimpath -o burst-probe "$tmp/probe.go"
