# Building a local project

Use the standalone build path for **trusted source on the operator's machine**.
A local Dockerfile takes precedence in `auto` mode. If the project has no
Dockerfile, Kaien runs [Railpack prepare](https://railpack.com/reference/cli)
to select a provider and generate a plan. Select `dockerfile` to require a
Dockerfile, or `railpack` to request provider detection explicitly. Kaien
stops on preparation failure. Existing Git deployments keep their own build
path.

For [controller builds](first-deployment.md#controller-projects), set
`KAIEN_BUILDKIT_HOST` in the Kaien service environment and put `buildctl`
and Railpack on its trusted absolute `PATH`. Run the checks below as the
service account with that environment. Restart the service after changes.
A shell export alone applies only to commands launched from that shell.

## Prerequisites

Set up a dedicated local BuildKit daemon before building. Both builders use
`buildctl`. Kaien requires an explicit Unix socket and access to the selected
local Docker daemon. Keep both sockets private. Run all tools as the same
operator who will run Kaien.

```sh
export KAIEN_BUILDKIT_HOST=unix:///run/kaien-buildkit/buildkitd.sock
buildctl --addr "$KAIEN_BUILDKIT_HOST" debug workers
railpack --version
kaien doctor --builder railpack
```

The example assumes the daemon listens at that path. The optional
`doctor --builder railpack` check verifies the CLI version, the configured
Unix socket and a positive worker count from `buildctl debug workers`. Use
`kaien doctor --builder dockerfile` for the worker check alone. Neither
check pulls an image or builds source. Run `kaien doctor` separately to
check the controller.

Tested with
[BuildKit 0.35.2](https://github.com/moby/buildkit/releases/tag/v0.35.2).
For provider detection, install [Railpack 0.46.1](https://github.com/railwayapp/railpack/releases/tag/v0.46.1)
on the operator's PATH. Kaien checks the CLI version and pins the matching
[BuildKit frontend](https://railpack.com/platforms/buildkit-frontend) by OCI
index digest.

```text
ghcr.io/railwayapp/railpack-frontend:v0.46.1@sha256:b496b103f716c43992c61bb525411f505942136811c336b30329421a038a59ef
```

Kaien does not install Railpack or BuildKit. Planning does not require the
builder socket. [Railpack 0.46.1](https://github.com/railwayapp/railpack/blob/v0.46.1/core/mise/install.go)
can download its mise helper on first preparation and resolve versions over
the network. Its [fixed cache](https://github.com/railwayapp/railpack/blob/v0.46.1/core/mise/mise.go)
lives at `/tmp/railpack/mise`, independent of `TMPDIR`. Kaien creates missing
cache directories with mode 0700 before preparation. Existing directories
and the helper must belong to the operator, be free of symlinks and disallow
group and world writes. Doctor checks existing paths without creating them.
On shared machines, use a dedicated operator or a private `/tmp` per operator.
Treat the cached helper as trusted executable code. Kaien does not verify its
binary checksum. Avoid alternating root and non-root invocations.
BuildKit may pull images and download dependencies while building. Review
build instructions, provider configuration, dependency scripts and network
access before running either step. A separate local daemon does not make
untrusted repositories safe to build. Do not share its cache across trust
boundaries.

## First run on a disposable Linux host

For a single-operator test host with Docker already running, unpack the
verified BuildKit release binaries (including the OCI worker and CNI
helpers) into `/usr/local/bin`. Install the matching Railpack release there
as well. The Linux ARM64 acceptance run used these archives. Verify the
checksums against the publishers' release assets before installation.

| Archive | SHA-256 |
|---|---|
| `buildkit-v0.35.2.linux-arm64.tar.gz` | `57def7822b3159b49843bcce41adde80f5622d0f28352acd5779a082b6ab9eb1` |
| `railpack-v0.46.1-arm64-unknown-linux-musl.tar.gz` | `caec7d54b001862d87df480fe6b1d27991bc91910c16dfbc4cb4e65179d355ba` |

On a fresh machine, run the following in a separate terminal as the
privileged operator. This starts a dedicated worker with a private socket.
Keep it running for the build. Stop it with Ctrl-C when finished.
The worker keeps its cache under `/var/lib/kaien-buildkit`.

```sh
install -d -m 0700 /run/kaien-buildkit
/usr/local/bin/buildkitd --addr unix:///run/kaien-buildkit/buildkitd.sock \
  --root /var/lib/kaien-buildkit --containerd-worker=false \
  --oci-worker=true --oci-worker-net=bridge --oci-cni-binary-dir /usr/local/bin
```

With the same operator account, from the extracted Kaien directory run the
following. The example listens on the injected port and responds with
`kaien-node-ready`.

```sh
export KAIEN_BUILDKIT_HOST=unix:///run/kaien-buildkit/buildkitd.sock
kaien doctor --builder railpack
kaien deploy examples/hello-node --health-path /
```

## Preview and deploy

For a project with an HTTP server listening on all interfaces at port 8080,
review the local plan, then approve the deployment. Supply the trusted
operator config outside the project. Make sure the configured controller uses
the same local Docker daemon.

```sh
kaien deploy ./my-app --port 8080 --plan
kaien deploy ./my-app --port 8080 --yes
```

Add `--builder dockerfile` or `--builder railpack` to both commands to make an
explicit selection. A separate invocation prepares a fresh snapshot. Review
changes to the source between preview and deployment. Use `--env-file` for
runtime inputs from a file outside the source directory.

## What is included

Kaien freezes the project in a private temporary directory. It applies the
root `.gitignore` followed by the root `.dockerignore` using Git-style glob
rules. Ignored directories are pruned. Place any additional exclusions in the
root files. The root Dockerfile and `.dockerignore` are always retained.
BuildKit's Dockerfile frontend may apply additional Docker ignore rules.

Kaien also excludes repository history, `.env*`, `*.env`, common private keys
and credentials, `kaien.toml`, Kaien state, `kaien.yaml`, `score.yaml`,
`node_modules`, `target` and `.venv` at any depth. Negated ignore rules cannot
restore these files. Filename filtering cannot detect arbitrary secrets in
source. Keep runtime secrets outside the project. Build commands receive a
clean environment, isolated home and temporary directories, and absolute
operator PATH entries. They receive no application environment, forwarded SSH
agent, registry credentials or secret arguments. Plan contents and raw
subprocess logs stay out of public summaries and errors.

Only regular, singly linked files and directories with UTF-8 names are
supported. Ignore symlinks, hard links and special files or remove them.
The limits are 20,000 visited directory entries, 64 directory levels,
64 MiB per file, 256 MiB total, 64 KiB per ignore file, 4 MiB per build plan
or Dockerfile, and a 4 GiB image export. Allow disk space for the snapshot,
export, Docker image and builder cache. Railpack planning has two minutes,
BuildKit has 30 minutes and Docker loading has five minutes.

## Reading the result

The summary reports the selected builder, SHA-256 of the filtered source
(paths, entry types, executable flags, sizes and bytes) and SHA-256 of the
exact Dockerfile or Railpack plan. A literal TCP port from the final
Dockerfile stage's `EXPOSE` or the Railpack deploy variable `PORT` is a hint.
Set the application port explicitly for dynamic commands. The source and plan
hashes identify build inputs. Mutable dependencies can still change an image.

Kaien rechecks the prepared inputs, exports a complete Docker archive and
loads it via the configured Docker socket. It inspects a unique
`kaien-source:<uuid>` tag to obtain the local image ID. Keep these tags for
deployments that may need rollback. Delete obsolete images only after
checking which deployments still need them. Temporary files are cleaned up
when the prepared build is dropped. BuildKit cache and loaded images remain
under operator control.

A local image ID identifies the Docker image on that engine. Connected
deployments require a separately published immutable registry digest and a
signed artifact tied to a commit. Keep source and build tools off connected
nodes. See [Fleet operations](fleet.md).
