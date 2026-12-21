# Backups

kaien holds material that exists in exactly one place. If the disk that runs
it dies:

| File | Without a backup |
|---|---|
| `kaien.toml` | The encryption key, CLI credential and admin configuration are lost. |
| `receipt.key` | Every deployment receipt ever issued becomes unverifiable. |
| `kaien.db` | Every app definition, deploy history, and receipt record. |
| `publication-control/` and `publication-attempts/` | A pause, deferred candidate or previous attempt could be lost, allowing an unwanted deployment. |
| `certs/` | Every TLS certificate — re-issuable, but not instantly, and ACME rate-limits retries. |

None of that is recoverable by redeploying kaien itself. This is what backs
it up.

## Install

Install Python 3 with SQLite support alongside Bash, SQLite CLI, GnuPG,
OpenSSL and tar. Upgrade both scripts and their helper together.

From a verified, unpacked 0.10.0 release bundle, run the following in the
bundle directory. Configure the destination and passphrase before enabling
the timer.

```bash
sudo sh ./install.sh --backup-tools .
sudo cp kaien-backup.service kaien-backup.timer kaien-backup-alert@.service /etc/systemd/system/
sudo systemctl daemon-reload
```

For a source checkout, use the paths below instead.

```bash
sudo install -m 0644 scripts/kaien-publication-backup.py /usr/local/bin/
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
the file), `receipt.key`, `certs/` and both publication directories. Publication
records are private (0700 directories, 0600 files). A versioned inventory
and the database record the SHA-256 digest of every pause, consent generation
and attempt. If records change during capture, retry once writers drain.
A lost or changed indexed record blocks recovery. Keep the database and
these directories together, including records for deleted aliases.

For managed databases, the archive carries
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

The drill validates the archive paths, publication file modes, JSON records,
inventory and database before exporting any state. Validate the served
revision and workload separately on an isolated host.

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
scratch=$(mktemp -d)
work="$scratch/restored"
KAIEN_BACKUP_PASSPHRASE_FILE="$PASSPHRASE" /usr/local/bin/kaien-restore-drill.sh \
  --archive "$ARCHIVE" --extract-to "$work"
```

The export directory must be new. Only use it after a successful exit.
If validation fails, keep publication disabled and recover an intact backup.
Do not unpack over existing files or mix records from different snapshots.

Inspect the extracted configuration and confirm `data_dir`. With the target
service stopped, restore `$work/etc/` to a new `/etc/kaien/` and `$work/var/`
to an empty `data_dir`, preserving ownership and modes. Use directories with
mode 0700. Do not mix in SQLite WAL files from another installation.

Start the controller, run `kaien doctor`, and verify an existing receipt by ID.
Recreate any absent app containers and restore each database into a new volume.
Validate real application reads and writes before switching traffic. Keep the
backup passphrase separate from the archive and remove decrypted scratch data.

Before enabling access to a watched source, check `kaien publication ALIAS status`
against the expected state. A paused source must remain paused. Verify
the signed serving receipt and follow the [operator recovery procedure](git-projects.md)
to authorize future publication.

## Older archives

Archives predating publication evidence cannot prove consent. Inspect them
separately on an isolated host using the same protected passphrase file.

```bash
KAIEN_BACKUP_PASSPHRASE_FILE="$PASSPHRASE" /usr/local/bin/kaien-restore-drill.sh \
  --archive "$ARCHIVE" --legacy-check-only
```

This checks config, SQLite, receipt key and service archive basics. It cannot
export files or certify a restore. Keep watchers off. Recover a complete
snapshot or re-establish sources under fresh review on a clean controller.
