#!/usr/bin/env bash
# kaien-backup.sh — snapshot config secrets and application state, encrypted.
#
# What's backed up, and why:
#   $KAIEN_ETC/kaien.toml     - config including the encryption key and tokens
#   $KAIEN_ETC/enc.key        - legacy key file when present
#   $KAIEN_VAR/kaien.db       - apps, deploys, deployment receipts
#   $KAIEN_VAR/publication-{control,attempts}/ - consent and retry evidence
#   $KAIEN_VAR/receipt.key    - signs deployment receipts; losing it makes
#                               every receipt ever issued unverifiable
#   $KAIEN_VAR/certs/         - TLS certs/keys, so a restore does not have to
#                               wait on ACME re-issuance (or its rate limits)
#
# Deliberately excluded: $KAIEN_VAR/repos (git checkouts used for builds — can
# be multiple hundred MB, and fully reproducible by re-cloning) and any
# ad-hoc kaien.db.bak-* files already sitting in $KAIEN_VAR — this script is
# what replaces the need to make those by hand before a risky change.
#
# The archive is encrypted with a passphrase generated on first run and
# stored at $KAIEN_BACKUP_PASSPHRASE_FILE. That file is the only thing that
# can decrypt any backup this script makes — copy it off this host. Nothing
# in this script can do that step for you: it is a credential, and a backup
# tool that phones a credential home is itself a thing worth being backed up
# *from*.
set -euo pipefail
umask 077

KAIEN_ETC="${KAIEN_ETC:-/etc/kaien}"
KAIEN_VAR="${KAIEN_VAR:-/var/lib/kaien}"
BACKUP_DIR="${KAIEN_BACKUP_DIR:-/var/backups/kaien}"
KEEP="${KAIEN_BACKUP_KEEP:-14}"
PASSPHRASE_FILE="${KAIEN_BACKUP_PASSPHRASE_FILE:-$KAIEN_ETC/backup.passphrase}"

if [[ $EUID -ne 0 ]]; then
  echo "kaien-backup: must run as root (reads protected Kaien state)" >&2
  exit 1
fi

for bin in sqlite3 gpg openssl tar python3; do
  command -v "$bin" >/dev/null 2>&1 || { echo "kaien-backup: missing required tool: $bin" >&2; exit 1; }
done

[[ "$KEEP" =~ ^[1-9][0-9]{0,5}$ ]] || { echo "Invalid KAIEN_BACKUP_KEEP" >&2; exit 1; }
[[ -f "$KAIEN_VAR/kaien.db" ]] || { echo "Missing Kaien state database" >&2; exit 1; }
mkdir -p "$BACKUP_DIR"
chmod 700 "$BACKUP_DIR"

if [[ ! -f "$PASSPHRASE_FILE" ]]; then
  ( umask 077; openssl rand -base64 48 > "$PASSPHRASE_FILE" )
  echo "kaien-backup: generated a new backup passphrase at $PASSPHRASE_FILE" >&2
  echo "kaien-backup: this file is the ONLY way to decrypt any backup — copy it off this host now" >&2
fi
chmod 600 "$PASSPHRASE_FILE"

STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$WORK/etc" "$WORK/var"

cp "$KAIEN_ETC/kaien.toml" "$WORK/etc/"
# Modern installs hold encryption_key in kaien.toml. Older operators may
# additionally keep a separate key file.
if [[ -f "$KAIEN_ETC/enc.key" ]]; then
  cp "$KAIEN_ETC/enc.key" "$WORK/etc/"
fi

# Capture a fresh engine-specific archive before copying the controller
# database. Membership is opt-in via service provisioning. A legacy SQLite
# database or metadata-only registration never starts an engine.
LIVE="$KAIEN_VAR/kaien.db"
KAIEN_BIN="${KAIEN_BIN:-/usr/local/bin/kaien}"
[[ -s "$LIVE" ]] || { echo "kaien-backup: missing database" >&2; exit 1; }
managed=$(sqlite3 "$LIVE" "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='managed_services'")
if [[ "$managed" == 1 ]]; then
  # Only managed names are consumed here. Refuse even a partially malformed
  # result before passing a line from SQLite to the CLI.
  sqlite3 "$LIVE" "SELECT CASE WHEN name GLOB '*[^a-zA-Z0-9._-]*' OR length(name) NOT BETWEEN 1 AND 63
      THEN '!invalid!' ELSE name END
    FROM services s JOIN managed_services m ON s.id=m.service_id
    WHERE m.restoring=0 AND json_extract(s.status,'$.state') <> 'Stopped'" > "$WORK/names"
  while IFS= read -r name; do
    [[ "$name" =~ ^[a-zA-Z0-9._-]{1,63}$ ]] || { echo "kaien-backup: invalid service name" >&2; exit 1; }
    (cd "$KAIEN_ETC" && "$KAIEN_BIN" services backup -- "$name" >/dev/null)
  done < "$WORK/names"
fi

# Online backup via SQLite's own backup API — safe against a live database in
# WAL mode, unlike copying the file (and its -wal/-shm siblings) directly.
python3 -I "$(dirname "$0")/kaien-publication-backup.py" snapshot "$KAIEN_VAR" "$WORK/var"

# A portable backup has one independent, encrypted snapshot per database.
# Edit only the temporary catalogue so a restored host never offers missing
# historical archives. Incomplete restores remain quarantined.
if [[ "$managed" == 1 ]]; then
  SNAPSHOT="$WORK/var/kaien.db"
  sqlite3 "$SNAPSHOT" "DELETE FROM service_backups WHERE id NOT IN (
      SELECT id FROM (SELECT id, row_number() OVER (PARTITION BY service_id ORDER BY created_at DESC) AS position FROM service_backups) WHERE position=1
    );"
  missing=$(sqlite3 "$SNAPSHOT" "SELECT count(*) FROM managed_services m
      WHERE m.restoring=0 AND NOT EXISTS (SELECT 1 FROM service_backups b WHERE b.service_id=m.service_id)")
  [[ "$missing" == 0 ]] || { echo "kaien-backup: managed service lacks a recoverable snapshot" >&2; exit 1; }
  sqlite3 "$SNAPSHOT" "SELECT id FROM service_backups" > "$WORK/snapshots"
  mkdir -p "$WORK/var/service-backups"
  while IFS= read -r id; do
    [[ "$id" =~ ^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$ ]] || exit 1
    src="$KAIEN_VAR/service-backups/$id.kaien"
    [[ -s "$src" && ! -L "$src" ]] || { echo "kaien-backup: missing archive $id" >&2; exit 1; }
    cp "$src" "$WORK/var/service-backups/"
  done < "$WORK/snapshots"
fi

if [[ -f "$KAIEN_VAR/receipt.key" ]]; then
  cp "$KAIEN_VAR/receipt.key" "$WORK/var/"
else
  echo "kaien-backup: warning — no receipt.key found at $KAIEN_VAR; skipping" >&2
fi

if [[ -d "$KAIEN_VAR/certs" ]]; then
  cp -r "$KAIEN_VAR/certs" "$WORK/var/certs"
fi

ARCHIVE="$BACKUP_DIR/kaien-$STAMP.tar.gz.gpg"
PARTIAL=$(mktemp "$BACKUP_DIR/.partial.XXXXXX")
trap 'rm -rf "$WORK"; rm -f "$PARTIAL"' EXIT
tar -C "$WORK" -czf - etc var |
  gpg --batch --pinentry-mode loopback --symmetric --cipher-algo AES256 \
      --passphrase-file "$PASSPHRASE_FILE" \
      --yes --output "$PARTIAL"
# Only complete encrypted archives are visible to rotation and restore jobs.
ln "$PARTIAL" "$ARCHIVE"

echo "kaien-backup: wrote $ARCHIVE ($(du -h "$ARCHIVE" | cut -f1))"

# Rotate: keep only the newest $KEEP archives.
export LC_ALL=C
archives=("$BACKUP_DIR"/kaien-????????T??????Z.tar.gz.gpg)
for ((i=0; i<${#archives[@]}-KEEP; i++)); do
  old="${archives[$i]}"
  echo "kaien-backup: removing old backup $old"
  rm -f "$old"
done

# Optional off-box replication. Unset by default: there is no destination to
# assume, and this script should not invent one. Set to an rsync target, e.g.
# KAIEN_BACKUP_REMOTE=backup-user@otherhost:/srv/kaien-backups/
if [[ -n "${KAIEN_BACKUP_REMOTE:-}" ]]; then
  rsync -a "$ARCHIVE" "$KAIEN_BACKUP_REMOTE"
  echo "kaien-backup: replicated to $KAIEN_BACKUP_REMOTE"
fi
