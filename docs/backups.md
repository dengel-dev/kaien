# Backups

kaien holds material that exists in exactly one place. If the disk that runs
it dies:

| File | Without a backup |
|---|---|
| `kaien.toml` | The encryption key, CLI credential and admin configuration are lost. |
| `receipt.key` | Every deployment receipt ever issued becomes unverifiable. |
| `kaien.db` | Every app definition, deploy history, and receipt record. |
| `certs/` | Every TLS certificate — re-issuable, but not instantly, and ACME rate-limits retries. |

None of that is recoverable by redeploying kaien itself. This is what backs
it up.

## Install

```bash
sudo cp scripts/kaien-backup.sh scripts/kaien-restore-drill.sh scripts/kaien-backup-alert.sh /usr/local/bin/
sudo chmod 755 /usr/local/bin/kaien-backup.sh /usr/local/bin/kaien-restore-drill.sh /usr/local/bin/kaien-backup-alert.sh

sudo cp scripts/systemd/kaien-backup.service scripts/systemd/kaien-backup.timer \
        scripts/systemd/kaien-backup-alert@.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now kaien-backup.timer
```

Runs daily, with up to 30 minutes of random jitter (`RandomizedDelaySec`) so a
fleet of instances doesn't all hit disk and CPU at the same moment.

## What's backed up

`kaien.toml`, a legacy `enc.key` file when present, a live snapshot of `kaien.db` (via SQLite's own
backup API — safe to run against a database being written to, unlike copying
the file), `receipt.key`, and `certs/`. For managed databases, the archive carries
the newest encrypted snapshot of each service. The backup command requests
fresh snapshots from running managed databases. Rehearse a full engine
restore separately and verify the data from an application.

**Deliberately excluded:** the `repos/` directory under `data_dir` — often
hundreds of MB of git checkouts, and fully reproducible by re-cloning — and
any ad-hoc `kaien.db.bak-*` files already on disk. This is what replaces the
habit of making those by hand before a risky change.

## Encryption

The archive is encrypted (`gpg --symmetric`, AES-256) with a passphrase
generated on first run and stored at `/etc/kaien/backup.passphrase`.

**That file is the only thing that can decrypt any backup. Copy it off this
host now, by hand, into wherever you keep credentials.** Nothing in this
tooling can do that step for you — it's a credential, and a backup system
that phones a credential home on its own is itself a thing worth backing up
*from*.

## Where backups go

Local, by default: `/var/backups/kaien/`, rotated to the newest 14 (
`KAIEN_BACKUP_KEEP`). **This is not off-box replication.** A backup that lives
on the disk it's protecting against doesn't survive that disk failing.

Set `KAIEN_BACKUP_REMOTE` to an rsync target to replicate off-box:

```bash
# /etc/systemd/system/kaien-backup.service.d/override.conf
[Service]
Environment=KAIEN_BACKUP_REMOTE=backup-user@otherhost:/srv/kaien-backups/
```

There's no default destination — inventing one would mean silently trusting
a host you never chose. Point this at somewhere you actually control.

## Restore drills

`kaien-restore-drill.sh` runs automatically after every backup
(`ExecStartPost` in the systemd unit), decrypting the newest archive into a
scratch directory and checking that the config parses under the current
`kaien` binary and the database passes `PRAGMA integrity_check`. It never
touches the live config, database, or running service.

**A backup nobody has restored is a hypothesis, not a backup.** This is what
makes that not true here — every backup proves itself, on the same run that
made it, before either result is trusted.

Run it manually any time:

```bash
sudo /usr/local/bin/kaien-restore-drill.sh
```

## On failure

If either `kaien-backup.service` or the drill inside it fails, systemd's
`OnFailure=` fires `kaien-backup-alert@.service`, which reads
`alert_webhook_url` straight out of `kaien.toml` and posts a `backup_failed`
alert — see [alerts.md](alerts.md). This path is independent of kaien's own
`Notifier`, since a failed backup run has no running kaien process to ask.

## Restoring a controller

Use a separate, clean host and keep the previous state intact until the
restored host passes acceptance. Run as root with the approved controller
version. Place the backup passphrase in a protected file and set `ARCHIVE`
and `PASSPHRASE` to absolute file paths.

```bash
set -euo pipefail
umask 077
work=$(mktemp -d)
gpg --batch --pinentry-mode loopback --decrypt --passphrase-file "$PASSPHRASE" "$ARCHIVE" |
  tar -C "$work" -xzf -
kaien doctor --config "$work/etc/kaien.toml" --check-backup-config
test "$(sqlite3 "$work/var/kaien.db" 'PRAGMA integrity_check;')" = ok
```

Inspect the extracted configuration and confirm `data_dir`. With the target
service stopped, restore `$work/etc/` to a new `/etc/kaien/` and `$work/var/`
to an empty `data_dir`, preserving ownership and modes. Use directories with
mode 0700. Do not mix in SQLite WAL files from another installation.

Start the controller, run `kaien doctor`, and verify an existing receipt by ID.
Recreate any absent app containers and restore each database into a new volume.
Validate real application reads and writes before switching traffic. Keep the
backup passphrase separate from the archive and remove decrypted scratch data.
