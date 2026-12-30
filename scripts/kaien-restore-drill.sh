#!/usr/bin/env bash
# kaien-restore-drill.sh — prove the latest backup actually restores.
#
# A backup nobody has ever restored is a hypothesis, not a backup. This
# decrypts and extracts the newest archive into a scratch directory and
# checks the two things that matter: the config parses under the current
# kaien binary, and the database passes SQLite's own integrity check. It
# never touches the live config, the live database, or the running service —
# safe to run on a schedule alongside the backup itself.
set -euo pipefail
umask 077

BACKUP_DIR="${KAIEN_BACKUP_DIR:-/var/backups/kaien}"
PASSPHRASE_FILE="${KAIEN_BACKUP_PASSPHRASE_FILE:-/etc/kaien/backup.passphrase}"
KAIEN_BIN="${KAIEN_BIN:-/usr/local/bin/kaien}"

export LC_ALL=C
mode=restore
destination=
LATEST=
while (( $# )); do
  case "$1" in
    --legacy-check-only) mode=legacy ;;
    --extract-to) destination="${2:?expected new directory}"; shift ;;
    --archive) LATEST="${2:?expected archive path}"; shift ;;
    *) echo "Unknown restore option" >&2; exit 1 ;;
  esac
  shift
done
if [[ "$mode" == legacy && -n "$destination" ]]; then
  echo "Legacy archives are inspection only" >&2
  exit 1
fi
if [[ -z "$LATEST" ]]; then
  archives=("$BACKUP_DIR"/kaien-????????T??????Z.tar.gz.gpg)
  LATEST="${archives[-1]}"
fi
if [[ ! -f "$LATEST" ]]; then
  echo "kaien-restore-drill: FAIL — no backups found in $BACKUP_DIR" >&2
  exit 1
fi
echo "kaien-restore-drill: testing $LATEST"

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

gpg --batch --pinentry-mode loopback --decrypt --passphrase-file "$PASSPHRASE_FILE" -- "$LATEST" > "$WORK/archive.tar.gz"
python3 -I "$(dirname "$0")/kaien-publication-backup.py" "$mode" "$WORK/archive.tar.gz" "$WORK"

fail() {
  echo "kaien-restore-drill: FAIL — $1" >&2
  exit 1
}

[[ -f "$WORK/etc/kaien.toml" ]] || fail "kaien.toml missing from backup"
[[ -f "$WORK/var/kaien.db" ]] || fail "kaien.db missing from backup"

# Read the restored copy without migrating it or opening the live database.
if "$KAIEN_BIN" doctor --config "$WORK/etc/kaien.toml" --check-backup-config >/dev/null 2>&1; then
  echo "kaien-restore-drill: config parses OK"
else
  fail "restored config did not parse under $KAIEN_BIN"
fi

integrity="$(sqlite3 "$WORK/var/kaien.db" "PRAGMA integrity_check;")"
if [[ "$integrity" == "ok" ]]; then
  echo "kaien-restore-drill: database integrity OK"
else
  fail "restored database failed integrity check: $integrity"
fi

has_receipts="$(sqlite3 "$WORK/var/kaien.db" 'SELECT EXISTS(SELECT 1 FROM deployment_receipts)')"
if [[ "$has_receipts" == 1 ]]; then
  [[ -f "$WORK/var/receipt.key" && "$(wc -c <"$WORK/var/receipt.key")" -eq 32 ]] ||
    fail "missing or invalid signing key for existing receipts"
fi

# Presence and format only. Full service recovery still requires a real
# engine restore and an application read/write check on an isolated host.
if [[ $(sqlite3 "$WORK/var/kaien.db" "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='service_backups'") == 1 ]]; then
  sqlite3 "$WORK/var/kaien.db" "SELECT id FROM service_backups" > "$WORK/snapshots"
  while IFS= read -r id; do
    [[ "$id" =~ ^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$ ]] || fail "invalid service archive name"
    [[ $(head -c 8 "$WORK/var/service-backups/$id.kaien") == KAISVC01 ]] || fail "service archive $id missing or invalid"
  done < "$WORK/snapshots"
fi

if [[ "$mode" == legacy ]]; then
  echo "Legacy inspection only. Publication consent is unknown. Do not start a watcher."
  exit 0
fi
if [[ -n "$destination" ]]; then
  mkdir -m 700 -- "$destination"
  cp -Rp "$WORK/etc" "$WORK/var" "$destination/"
fi
echo "kaien-restore-drill: PASS — archive extraction, config and SQLite checks only; live workload recovery not verified"
