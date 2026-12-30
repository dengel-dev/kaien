# Installing Kaien on Linux

The [interactive installer](../scripts/get-kaien.sh) and the manual procedure
below are alternatives for a fresh systemd host. Both use the signed
[0.22.0 release](https://github.com/dengel-dev/kaien/releases/tag/v0.22.0).
Use an SSH session with sudo and curl. Set up two DNS names with A records
pointing to the host. Publish AAAA only for working IPv6. Allow public TCP
80 and 443 through the provider firewall and host firewall.

When qualifying a hosting provider, use the [provider installation and
removal checklist](provider-installation.md) to record the exact image,
release, runtime checks, public HTTPS and resource cleanup.

## One command

On Ubuntu 24.04 and Debian 12 the installer selects the signed x86_64 or
arm64 archive and installs Docker. [Inspect the root script](../scripts/get-kaien.sh)
or follow the [manual verified install](#manual-verified-install).
Enter the dashboard hostname, ACME email and a new password. Choose **N**
for staging and save the token privately.

```sh
curl -fsSL https://kaien.dev/install.sh | sudo bash
```

To deploy the [prebuilt sample](https://github.com/dengel-dev/kaien-hello),
enter the second hostname, review the plan and confirm with `y`.

```sh
sudo kaien deploy --repository dengel-dev/kaien-hello
```

Replace the example URL with the printed `Live:` URL. Expect `Welcome to nginx!`.

```sh
curl -fsS https://hello.example.org/ | grep '<title>'
```

### Verification and removal

Read the script before trusting it with root access. The signature checks
cover the archive and checksum. They do not authenticate the bootstrap
script itself. To review a local copy, use `curl -fsSL https://kaien.dev/install.sh -o get-kaien.sh`,
inspect it, then use `bash get-kaien.sh --dry-run` and `sudo bash get-kaien.sh`.

The controller lives in `/usr/local/lib/kaien/kaien`. The launcher in
`/usr/local/bin/kaien` passes through all invocations except the interactive
sample shown in the [quick start](../README.md#quick-start). If an installation
times out, correct DNS or firewall rules and rerun. Reruns check installed
files, skip existing configuration and recheck health. This is not an updater.

Run `sudo bash get-kaien.sh --uninstall` to stop and disable the service and
remove the managed unit, launcher and binary. Configuration in `/etc/kaien`,
state in `/var/lib/kaien`, Docker, containers and installed packages remain.
The script refuses unmanaged or locally modified files. Inspect a partial
installation before retrying.

## Manual verified install

In a fresh Bash session on Ubuntu 24.04 or Debian 12, use the Bookworm
build for either CPU. For the optional optimized binary choose the
standard x86_64 bundle on glibc 2.39 or later. Check the release key
fingerprint independently before trusting the key below.

```text
FC59 9135 344D 5BCB AA1D 224D 92E9 A898 505D 1B99
```

```bash
set -euo pipefail
sudo apt-get update
sudo apt-get install -y --no-install-recommends apparmor ca-certificates curl gpg gpgv docker.io git
sudo systemctl enable --now docker
case "$(uname -m)" in
  x86_64|amd64) arch=x86_64 ;;
  aarch64|arm64) arch=aarch64 ;;
  *) echo "Unsupported CPU" >&2; exit 1 ;;
esac
work=$(mktemp -d)
cd "$work"
root=https://github.com/dengel-dev/kaien/releases/download/v0.22.0
archive="kaien-0.22.0-linux-$arch-bookworm.tar.gz"
for file in kaien-release.asc "$archive" "$archive.asc" "$archive.sha256" "$archive.sha256.asc"; do
  curl -qfsSL --proto '=https' --proto-redir '=https' -o "$file" "$root/$file"
done
gpg --batch --dearmor --output release.gpg kaien-release.asc
echo '58c778fe1569d64caab856e87216cd16c2407f5b006158a58ae513756dedbf4b  release.gpg' | sha256sum -c -
gpg --show-keys --fingerprint release.gpg
gpgv --keyring "$PWD/release.gpg" "$archive.sha256.asc" "$archive.sha256"
gpgv --keyring "$PWD/release.gpg" "$archive.asc" "$archive"
test "$(sha256sum "$archive")" = "$(cat "$archive.sha256")"
tar -xzf "$archive"
cat ./install.sh
```

Stop on any error or fingerprint mismatch. After reviewing the installer,
continue in the same directory. Enter the dashboard domain, ACME contact
and password, choose N for staging and save the initial token privately.

```bash
sudo sh ./install.sh .
/usr/local/bin/kaien --version
sudo install -d -m 0700 /etc/kaien
sudo sh -c 'cd /etc/kaien && /usr/local/bin/kaien init'
sudo /usr/local/bin/kaien install-service
sudo systemctl daemon-reload
sudo systemctl enable --now kaien
cd /
```

For the manual path, replace both names below. Wait for the certificate
and key before restarting the **empty** controller. The first restart loads
the dashboard certificate. The second loads the first app certificate.
On a busy host let the normal refresh run instead (up to five minutes).
If the wait times out, check DNS and `sudo journalctl -u kaien`.

```bash
panel=panel.example.org
app=hello.example.org
load_certificate() {
  sudo timeout 150 sh -c 'until test -s "$1.pem" && test -s "$1.key"; do sleep 2; done' sh "/var/lib/kaien/certs/$1"
  sudo systemctl restart kaien
  curl -qfsS --retry 10 --retry-all-errors --retry-delay 2 "https://$1/" -o /dev/null
}
load_certificate "$panel"
sudo kaien doctor --config /etc/kaien/kaien.toml
sudo kaien deploy --repository dengel-dev/kaien-hello --domain "$app"
load_certificate "$app"
curl -fsS "https://$app/" | grep '<title>'
```

The manual installation puts the binary directly in `/usr/local/bin`.
Supply `--domain` explicitly. To remove it, stop and disable `kaien.service`,
remove its unit from `/etc/systemd/system` and its binary, then run
`sudo systemctl daemon-reload`. Back up state and encryption keys first.
For a separate fleet host use `sudo sh ./install.sh --agent .` in the
verified directory and follow [fleet setup](fleet.md).

<a id="controller-backups-and-upgrading-from-090"></a>

<a id="controller-backups-and-upgrading-from-0120"></a>

<a id="controller-backups-and-upgrading-from-0130"></a>

<a id="controller-backups-and-upgrading-from-0140"></a>

<a id="controller-backups-and-upgrading-from-0150"></a>

<a id="controller-backups-and-upgrading-from-0170"></a>

<a id="controller-backups-and-upgrading-from-0200"></a>

## Controller backups and upgrading from 0.21.0

Check the agent configuration before restarting. If you set `AGENT_TLS_CLIENT_CA`,
provide the agent certificate and key as well. Validate the existing [fleet
settings](fleet.md) with one signed deployment before replacing other agents.
An upgrade leaves current containers running. Each app joins its host's
`kaien-agent` network on its next agent deployment. Review firewall rules
and dependencies on Docker's default bridge first.

Check the dashboard hostname, application hostname and HTTP redirect from
a client outside the trusted proxy list. Review any [unclaimed container
warnings](operations.md) against the serving release before cleanup.

Stop new dispatch and finish active jobs before upgrading the controller.
Older agents continue to serve apps. Upgrade the chosen execution host first,
retain its receipt key and agent ledger together, and set its enrolled ID as
described in [remote job placement](agent-jobs.md#choose-one-remote-host).
Confirm a signed test run before enabling a recurring worker. If you have to
revert, prevent dispatch, stop remote work on the original hosts, verify their
terminal replies and preserve both sides before restoring the old controller.

Keep the previous verified release and a separate backup of application
volumes and managed databases. Stop the backup timer if enabled and wait
for any active backup to finish. From the verified, extracted bundle on
the controller, install the matching backup tools before upgrading.

```bash
sudo apt-get install -y --no-install-recommends bash openssl python3 sqlite3 tar gnupg
sudo sh ./install.sh --backup-tools .
sudo /usr/local/bin/kaien-backup.sh
sudo /usr/local/bin/kaien-restore-drill.sh
```

The installer checks the backup, restore, alert and publication helper
files before replacing any of them in /usr/local/bin. It leaves service
units and schedules alone. Use the same verified bundle for all four.
Keep the passphrase off the host and separate from the archive. Stop if
any check fails. Older archives without publication evidence support
inspection only. See [backups](backups.md) before restoring.

For a **manual installation**, replace the binary with
`sudo sh ./install.sh .`. For an **interactive bootstrap installation**,
keep the launcher in /usr/local/bin and replace the managed controller
only. First verify the existing installation against its recorded hashes.
Each command must succeed before continuing.

```bash
set -euo pipefail
dir=/usr/local/lib/kaien
sudo sha256sum -c "$dir/installed.sha256"
sudo sh ./install.sh --bin-dir "$dir" .
sudo sha256sum /etc/systemd/system/kaien.service /usr/local/bin/kaien "$dir/kaien" | sudo tee "$dir/installed.sha256" >/dev/null
```

Upgrade enrolled agents using the matching release and preserve their receipt
keys. Verify each enrolled signing key and its current state before resuming
remote deployments.

Restart the controller, check that `kaien --version` reports 0.22.0,
and run `sudo kaien doctor --config /etc/kaien/kaien.toml`. Verify
the live application, signed receipt and publication state before
resuming automatic updates. Repeat the backup and restore drill on
the upgraded system before restarting the timer. Never run init on an
existing installation. To recover the old controller, restore its
pre-upgrade state on an isolated host. A binary downgrade alone
cannot undo database changes.

## Docker init for compatible apps

We recommend Docker init for local Docker apps that can run as a child
process and do not already include an init such as Tini or dumb-init.
Skip apps that require PID 1. Compose and remote agents manage their own
settings. This option is opt-in and requires a controller with
`docker_init_apps` support.

In staging, add exact app names at the top level of `kaien.toml`, before
any table headers. Apps outside the list inherit the Docker daemon setting.

```toml
docker_init_apps = ["api", "worker"]
```

Restart Kaien and redeploy each selected app. Check the new container with
`docker inspect --format '{{.HostConfig.Init}}' CONTAINER` and expect
`true`. The old container still uses its original shutdown behavior.
Deploy again under load and test rollback. Verify that in-flight requests
finish and jobs shut down safely. To undo, remove the names, restart
Kaien and redeploy.

[Docker init](https://docs.docker.com/reference/cli/docker/container/run/#init)
forwards signals and reaps children. Apps still need their own cleanup logic.
Kaien keeps its drain checks and ten-second stop timeout. See the
[measured shutdown times](https://kaien.dev/benchmarks/ovh#docker-init).

## Optional x86-64-v3 controller

On a verified local release, use `sudo sh ./install.sh --prefer-v3 .`
instead of the default install. The installer checks both controllers
when present. A missing half of a binary/checksum pair, symlink or
checksum error stops the install. Selection requires Linux x86_64,
glibc 2.36 or later, the host loader reporting x86-64-v3 support and
successful dependency resolution for the optimized binary. Otherwise
it selects the portable controller. This check is performed at installation
time. Reinstall after moving a disk image to different hardware.

Both builds require a compatible Linux runtime. The installer does not
change CPU affinity, allocators or proxy settings. The trained benchmark
profile also used pinned workers, mimalloc and explicit relay and write
coalescing settings. Check the proxy guide and benchmark report in the
source release before changing those settings.

To undo the v3 selection, reinstall the portable controller from the
same verified release at its original path and restart. For a managed
installation, follow the upgrade procedure above to retain the launcher.

## Building the release bundle

Start with an audited checkout. Build the dashboard and the portable
Linux artifacts from the same commit, with the default CPU target.

```sh
(cd ui && npm ci && npm run build)
cargo build --locked --release -p kaien-core -p kaien-agent --bins
target/release/kaien --version
scripts/test-install.sh
python3 scripts/test-package-linux.py
python3 scripts/package-linux.py --version 0.22.0 --arch x86_64 \
  --bin-dir target/release --output dist --notices /path/to/THIRD-PARTY-NOTICES.txt \
  --v3 /path/to/qualified/kaien-trained --sign-key "$SIGNING_FINGERPRINT"
```

The packaging script requires Python 3.10+ and an existing GnuPG signing
identity. Pass its full fingerprint. Omit --v3 for a portable-only build.
Use `--arch aarch64` for ARM64 builds. Add `--bookworm` for the
Debian 12 portable builds of both architectures. This flag controls
the archive and checksum filenames only. Build on the correct baseline
and test each package on the target OS. The optional profile must be built
from the same revision and qualified separately. The packager checks
ELF architecture and a version string as a sanity check. Verify the
exact source and both runtime versions during Linux acceptance.

For a local test bundle replace --sign-key and its argument with
--unsigned. Never publish an unsigned candidate. The script refuses to
overwrite files. Use separate clean output directories when comparing
a candidate archive with its signed counterpart. The archive is stable
for identical inputs. Separate detached signatures cover the archive
and its external checksum.

On an empty, disposable Linux Docker host with the backup prerequisites,
unpack the verified old and new bundles in separate directories. Run
the upgrade drill as root from the new source checkout.

```sh
KAIEN_TEST_DISPOSABLE=1 python3 scripts/test-upgrade.py \
  /path/to/old/kaien /path/to/new/kaien --backup
```

The controller
must have its packaged backup tools and checksums alongside it.

The drill checks both HTTPS names, the serving container, environment,
TLS and configuration identity, database mode and the signed receipt across
the upgrade. It exercises failed readiness before promoting another revision.
It then rolls back to the original digest, restarts the controller and tests
the packaged encrypted backup and recovery tools. Follow the
[independent recovery plan](compatibility.md#independent-recovery) for
application data and fresh-host testing.
