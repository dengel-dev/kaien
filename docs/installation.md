# Installing Kaien on Linux

Choose the bundle for your host architecture. For a published release,
obtain the archive, its detached OpenPGP signature and SHA-256 checksum
from the same release. Use a keyring containing only the trusted release
public key whose fingerprint you have independently verified. Keep the
keyring outside the download directory.

```sh
# Substitute the published version and architecture.
archive=kaien-0.9.0-linux-x86_64.tar.gz
gpgv --keyring /etc/kaien-release.gpg "$archive.asc" "$archive" || exit 1
test "$(cat "$archive.sha256")" = "$(sha256sum "$archive")" || exit 1
mkdir -m 700 bundle && tar -xzf "$archive" -C bundle || exit 1
cd bundle || exit 1
# Read install.sh before running it with privileges.
sudo sh ./install.sh .
kaien --version
```

The default is the portable Linux controller for that architecture. Use
`sudo sh ./install.sh --agent .` to install the separate fleet agent
on its target host. These commands replace one binary in /usr/local/bin.
They do not change configuration, credentials or running services.

## Docker init for compatible apps

We recommend Docker init for local Docker apps that can run as a child
process and do not already include an init such as Tini or dumb-init.
Skip apps that require PID 1. Compose and remote agents manage their own
settings. This option is opt-in and requires a controller with
`docker_init_apps` support (tested on candidate `2b97f5c`).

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

For upgrades, back up configuration, state and application data. Retain
the previous verified release. Restart the service and run
`kaien doctor --config /etc/kaien/kaien.toml`, then confirm the live
revision and health. To undo the v3 selection, reinstall the portable
controller from the same verified release and restart. A binary change
does not reverse database migrations. Never rerun init during an upgrade.

## Building the release bundle

Start with an audited checkout. Build the dashboard and the portable
Linux artifacts from the same commit, with the default CPU target.

```sh
(cd ui && npm ci && npm run build)
cargo build --locked --release -p kaien-core -p kaien-agent --bins
target/release/kaien --version
scripts/test-install.sh
python3 scripts/test-package-linux.py
python3 scripts/package-linux.py --version 0.9.0 --arch x86_64 \
  --bin-dir target/release --output dist --notices /path/to/THIRD-PARTY-NOTICES.txt \
  --v3 /path/to/qualified/kaien-trained --sign-key "$SIGNING_FINGERPRINT"
```

The packaging script requires Python 3.10+ and an existing GnuPG signing
identity. Pass its full fingerprint. Omit --v3 for a portable-only build.
Use --arch aarch64 for ARM64 builds. The optional profile must be built
from the same revision and qualified separately. The packager checks
ELF architecture and a version string as a sanity check. Verify the
exact source and both runtime versions during Linux acceptance.

For a local test bundle replace --sign-key and its argument with
--unsigned. Never publish an unsigned candidate. The script refuses to
overwrite files. Use separate clean output directories when comparing
a candidate archive with its signed counterpart. The archive is stable
for identical inputs. The detached signature covers the entire archive,
including the installer and internal checksums.
