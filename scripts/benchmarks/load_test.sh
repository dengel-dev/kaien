#!/usr/bin/env bash
# Proxy Performance Load Test
# Usage: ./load_test.sh <url> <duration_sec>
# Example: ./load_test.sh https://app.example.com 30

URL=$1
DURATION=${2:-30}

if ! command -v wrk &> /dev/null; then
    echo "Error: 'wrk' is not installed."
    echo "Install with: sudo apt install wrk (Debian/Ubuntu) or brew install wrk (macOS)"
    exit 1
fi

if [ -z "$URL" ]; then
    echo "Usage: $0 <url> [duration_sec]"
    exit 1
fi

echo "============================================="
echo "Running load test against: $URL"
echo "Duration: $DURATION seconds"
echo "Connections: 1000 | Threads: 12"
echo "============================================="

# We use 12 threads and 1000 concurrent HTTP connections
wrk -t12 -c1000 -d${DURATION}s --latency "$URL"

echo ""
echo "Note: Compare Requests/sec (throughput) and Latency distributions (p95, p99) between platforms."
