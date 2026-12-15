#!/usr/bin/env bash
# Deterministic CLI and HTTP fixtures. No containers or application changes.
set -euo pipefail
script=$(cd "$(dirname "$0")" && pwd)/deployment_speed.sh
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
export PATH="$work:$PATH" TIMEOUT_SECS=1 POLL_INTERVAL=0.01
cat > kaien <<'EOF'
#!/bin/sh
case "$2" in
    deploy)
        touch called
        echo '{"deployment_id":"12345678-0000-4000-8000-000000000001"}' ;;
    deployments)
        printf '[{"id":"12345678-0000-4000-8000-000000000002","status":"Success"},{"id":"12345678-0000-4000-8000-000000000001","status":"%s"}]\n' "${RESULT:-Success}" ;;
    *) exit 2 ;;
esac
EOF
cat > curl <<'EOF'
#!/bin/sh
if [ -f called ]; then printf 'revision-b\n200'; else printf 'revision-a\n200'; fi
EOF
chmod +x kaien curl
if "$script" app https://app.test revision-a; then exit 1; fi
test ! -e called
if RESULT=Failed "$script" app https://app.test revision-b; then exit 1; fi
test -f called
rm called
"$script" app https://app.test revision-b | grep -q 'New revision first observed'
echo 'PASS deployment timing regressions'
