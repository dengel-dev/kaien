#!/usr/bin/env bash
# kaien-backup-alert.sh — fired by systemd's OnFailure= when the backup or
# restore-drill service fails. Best-effort: reads alert_webhook_url straight
# out of kaien.toml rather than going through kaien's own Notifier, since a
# failed backup run has no running kaien process to ask. Whatever broke the
# backup could also mean nothing is listening on the other end — this does
# not retry, and a failed delivery here is not itself alerted on.
set -uo pipefail

CONFIG="${KAIEN_CONFIG:-/etc/kaien/kaien.toml}"
UNIT="${1:-kaien-backup.service}"

[[ -f "$CONFIG" ]] || exit 0

URL="$(grep -oP '^alert_webhook_url\s*=\s*"\K[^"]*' "$CONFIG" 2>/dev/null || true)"
[[ -n "$URL" ]] || exit 0

curl -fsS -m 10 -X POST "$URL" \
  -H 'Content-Type: application/json' \
  -d "{\"event\":\"backup_failed\",\"unit\":\"$UNIT\",\"at\":\"$(date -u +%Y-%m-%dT%H:%M:%SZ)\"}" \
  >/dev/null || true
