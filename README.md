# Kaien

Kaien is a single Linux binary that deploys Docker apps from Git, routes HTTPS traffic and serves a dashboard without requiring a Dengel account.

![Fresh Ubuntu VPS to a verified HTTPS response in 83 seconds, with idle time shortened to 25 seconds](https://kaien.dev/quickstart.gif)

## Quick start

On a fresh **Ubuntu 24.04 or Debian 12** VPS with curl and sudo, point two DNS names directly at its public IP and open TCP 80 and 443. Run one line at a time over SSH.

**1. Install.** Enter the dashboard hostname, ACME email and a new password. Choose **N** for staging and save the one-time agent token privately.

```sh
curl -fsSL https://kaien.dev/install.sh | sudo bash
```

**2. Deploy the [sample](https://github.com/dengel-dev/kaien-hello).** Enter the other hostname, review the plan and confirm with `y`.

```sh
sudo kaien deploy --repository dengel-dev/kaien-hello
```

**3. Check HTTPS.** Use the printed `Live:` URL below. Expect `<title>Welcome to nginx!</title>`.

```sh
curl -fsS https://hello.example.org/ | grep '<title>'
```

[Manual verified install](docs/installation.md#manual-verified-install) | [Inspect the installer](scripts/get-kaien.sh) | [Replay or regenerate the recording](docs/recording.md)

On two fresh arm64 VPSs, an external client verified the sample over HTTPS in under 90 seconds each. The [timed runs](docs/cold-start.md#direct-arm64-vps) used scripted answers. DNS pointed directly to each VPS before the clock started. Neither run used a TCP relay.

- **Debian 12 in 58.83 seconds** ([terminal recording](docs/media/arm64-vps/debian-12/direct.cast), [HTTPS checks](docs/media/arm64-vps/debian-12/checks.json))
- **Ubuntu 24.04 in 83.65 seconds** ([terminal recording](docs/media/arm64-vps/direct.cast), [HTTPS checks](docs/media/arm64-vps/checks.json))

The one-liner trusts the downloaded shell script as root. It installs prerequisites including Docker, pins the signing key, verifies both OpenPGP signatures and SHA-256, initializes Kaien and runs `doctor`. Rerunning checks managed files and keeps the existing configuration. The Bash launcher adds the hostname prompt and HTTPS check only to the exact interactive sample command. On a fresh controller it briefly restarts Kaien to load new certificates.

```sh
curl -fsSL https://kaien.dev/install.sh | bash -s -- --dry-run
curl -fsSL https://kaien.dev/install.sh | sudo bash -s -- --uninstall
```

Uninstall stops Kaien and removes its managed files. Docker, app containers, configuration and data remain. If HTTPS fails, check A and AAAA records, firewall rules and `sudo journalctl -u kaien`. [Troubleshooting and measured runs](docs/cold-start.md).

## Why I built this

<!-- Nico will write this section by hand. -->

## Status

[0.9.0](https://github.com/dengel-dev/kaien/releases/tag/v0.9.0) ships signed Linux x86_64 and arm64 binaries under [AGPL-3.0](LICENSE). Self-hosting works independently of Dengel. The optional [Dengel connection](docs/fleet.md) lets a registered node accept signed commands.

- **Smallest tested VM** was 1 GiB RAM and 4 GiB disk on arm64 Debian 12. The OS, Docker and sample used 245 MiB RAM and 1.40 GiB disk after deployment. Smaller configurations remain untested. Allow extra space for image builds, logs and rollback.
- **Network** requires public TCP 80 for ACME and 443 for HTTPS, SSH access for the operator and outbound DNS and HTTPS. Keep the admin API (3900) and MCP (7800) on loopback. Remove stale IPv6 records.
- **Limits** include no automatic fleet scheduling or failover. Source builds require a separate [BuildKit worker](docs/railpack.md). The sample uses a prebuilt image.
- **Reliability** tests caught missed scheduled starts even when every started request succeeded. The original 0.9 candidate missed 160 in warmup and 116 and 236 in two timed soaks. Patched reruns missed zero in the measured windows. [Failure analysis and reruns](docs/proxy-soak-09.md).

## Choosing a deployment tool

| Project | How you deploy | Where work runs |
| --- | --- | --- |
| [Kaien](docs/first-deployment.md) | Review a Git revision or image in the CLI, dashboard, TUI or MCP. | Local Docker or explicitly selected [fleet hosts](docs/fleet.md). No cluster scheduler or bundled source builder. |
| [Coolify](https://coolify.io/docs/core/infrastructure/servers/overview) | Connect servers to the dashboard over SSH. | Deploy locally or remotely and optionally use a separate build server. |
| [Dokploy](https://docs.dokploy.com/docs/core/remote-servers) | Manage applications and remote servers from the dashboard. | Use the Dokploy host or configure remote build and deployment servers. |
| [Kamal](https://kamal-deploy.org/docs/installation/) | Run the Ruby CLI with `config/deploy.yml`. | Build and push an image to a registry, then deploy over SSH with Docker and kamal-proxy. |
| [Dokku](https://dokku.com/docs/getting-started/installation/) | Install Dokku on the host and push to a Git remote. | Build and run containers on the host and extend it with plugins. |

## Proxy measurements

At saturation nginx 1.26.3 served about twice the requests per second of portable Kaien. It used less proportional memory (PSS) in both comparisons. The optimized controller had different CPU and runtime settings. Each row uses its own nginx control.

| Configuration | Peak requests/s | PSS at 5,000 requests/s | p99 at 5,000 requests/s |
| --- | ---: | ---: | ---: |
| nginx, portable control | 143,843 | 12.13 MiB | 376 us |
| Kaien portable | 71,894 | 31.56 MiB | 358 us |
| nginx, optimized control | 144,885 | 12.05 MiB | 377 us |
| Kaien optimized | 146,823 | 18.91 MiB | 345 us |

Run `python3 scripts/benchmarks/proxy/replay_090.py` from the repository root to recompute the [published rows](scripts/benchmarks/proxy/release-090/nginx-090.csv) from [raw results](scripts/benchmarks/proxy/release-090/). The [load generator and fixture](scripts/benchmarks/proxy/gap/README.md#release-comparisons-and-unrestricted-diagnostics) run a new campaign. [Deployment time](docs/benchmarks.md) measures a different workload.

In a separate [four-platform test](scripts/benchmarks/real/ovh-four/REPORT.md), Kaien missed **4,221 of 14,400,000** scheduled starts at 48,000 requests/s over five minutes. The generator queue filled on 959 and 3,262 expired before dispatch. All attempted responses were valid. [Raw runs and replay](scripts/benchmarks/real/four.md#replay-the-published-captures).

## What does an agent verify?

In the [worked example for Claude Code and Codex](docs/agent-example.md), the agent asks Kaien to build one reviewed commit in a private preview. Kaien checks the running image, calls the API to verify its revision and sends the worker a synthetic job. All three checks passed. The signed staging request remained `requested` for human review and production traffic stayed put.

## Documentation

[Pingora settings, asset caching and metrics](docs/proxy.md) and [proxy benchmark](scripts/benchmarks/proxy/README.md)

| Document | Covers |
|---|---|
| [docs/architecture.md](docs/architecture.md) | How the crates fit together, and the deploy lifecycle |
| [docs/configuration.md](docs/configuration.md) | Every `kaien.toml` field and environment variable |
| [docs/deploying.md](docs/deploying.md) | `kaien.yaml`, sources, health checks, rollbacks |
| [docs/cli.md](docs/cli.md) | Full command reference |
| [docs/security.md](docs/security.md) | Threat model, hardening, credential rotation |
| [docs/mcp.md](docs/mcp.md) | Driving kaien from an AI agent |
| [docs/fleet.md](docs/fleet.md) | Multi-host deployments and the agent |
| [docs/services.md](docs/services.md) | Provisioning, binding, backups and recovery for PostgreSQL and Valkey |
| [docs/receipts.md](docs/receipts.md) | Signed deployment evidence |
| [docs/interfaces.md](docs/interfaces.md) | CLI, TUI, Web and MCP operations and permissions |
| [docs/operations.md](docs/operations.md) | Upgrades, backups, troubleshooting |
| [Docker image retention](scripts/benchmarks/real/retention.md) | Read-only layer inventory and dry run with rollback protection |

## Disclosures

**Dependency audit.** Run `cargo audit` against the release lockfile and
review the exceptions in `.cargo/audit.toml`. A successful build alone does
not establish that the dependency audit passed.

[Contributing](CONTRIBUTING.md) | [Security reports](SECURITY.md) | [Changelog](CHANGELOG.md) | [Production checklist](docs/security.md#production-checklist)
