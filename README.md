<h1>
  <picture>
    <source media="(max-width: 600px)" srcset="docs/media/kaien-social-compact.svg">
    <img alt="Kaien: Self-hosted deployments. Private previews for coding agents." width="100%" src="docs/media/kaien-social.svg">
  </picture>
</h1>

**Run your applications and AI agents on your own servers.**

Kaien is a single Rust binary for Docker deployments, automatic HTTPS, private previews and reviewed agent workloads. Web UI, CLI, TUI and MCP. No Dengel account required.

**[Try the interactive browser demo — no installation required](https://kaien.dev/demo).** [Try a real private preview](docs/first-preview.md) · [Website](https://kaien.dev) · [Releases](https://github.com/dengel-dev/kaien/releases)

<a href="https://kaien.dev/quickstart-0.10.0-debian-12-arm64.gif"><img align="right" width="316" src="docs/media/quickstart.svg" alt="Watch the full 58.29-second Debian 12 arm64 deployment at real speed"></a>

## Quick start

Use SSH on **Ubuntu 24.04 or Debian 12** (x86_64 or arm64) with curl and sudo. Point two DNS names directly at the VPS and open TCP 80 and 443.

**1. Install.** [Inspect the root script](scripts/get-kaien.sh) or use the [manual verified install](docs/installation.md#manual-verified-install). Enter the dashboard hostname, ACME email and a new password. Choose **N** for staging and save the token privately.

```sh
curl -fsSL \
  https://kaien.dev\
/install.sh |
  sudo bash
```

**2. Deploy the [sample](https://github.com/dengel-dev/kaien-hello).** Enter the other hostname, review the plan and confirm with `y`.

```sh
sudo kaien deploy \
  --repository \
dengel-dev/\
kaien-hello
```

**3. Check HTTPS.** Replace `hello.example.org` with the hostname from the printed `Live:` URL. Expect `Welcome to nginx!`.

```sh
curl -fsS \
  https://\
hello.example.org/ |
  grep '<title>'
```

[Watch at full size (58.29 s)](https://kaien.dev/quickstart-0.10.0-debian-12-arm64.gif) | [Regenerate the recording](docs/recording.md)

On two fresh Debian 12 VPSs, an external client verified the sample over public HTTPS in about a minute with **Kaien 0.10.0**. [Timing started at the SSH preflight](docs/cold-start.md#kaien-0100). DNS already pointed directly to each VPS. The recorder answered the prompts automatically. Neither run used a TCP relay.

- **arm64 in 58.29 s** ([terminal recording](docs/media/0.10.0/arm64/direct.cast), [HTTPS checks](docs/media/0.10.0/arm64/checks.json))
- **x86_64 in 61.43 s** ([terminal recording](docs/media/0.10.0/x86_64/direct.cast), [HTTPS checks](docs/media/0.10.0/x86_64/checks.json))

<details>
<summary>Installer verification, dry run, uninstall and troubleshooting</summary>

The one-liner trusts the downloaded shell script as root. It installs prerequisites including Docker, pins the signing key, verifies both OpenPGP signatures and SHA-256, initializes Kaien and runs `doctor`. Rerunning checks managed files and keeps the existing configuration. The Bash launcher adds the hostname prompt and HTTPS check only to the exact interactive sample command. On a fresh controller it briefly restarts Kaien to load new certificates.

```sh
curl -fsSL https://kaien.dev/install.sh | bash -s -- --dry-run
curl -fsSL https://kaien.dev/install.sh | sudo bash -s -- --uninstall
```

Uninstall stops Kaien and removes its managed files. Docker, app containers, configuration and data remain. If HTTPS fails, check A and AAAA records, firewall rules and `sudo journalctl -u kaien`. [Troubleshooting and measured runs](docs/cold-start.md).

</details>

## Your first private preview

After the HTTPS quickstart, [prepare a real private preview](docs/first-preview.md) on a disposable controller, either directly or through Claude Code or Codex. The guided lab sets up a dedicated BuildKit worker and a pinned reviewed example, verifies its API and worker, then stops at independent review.

## Deploy, verify, review

Deploy a Git commit or container image, get automatic HTTPS, check the candidate in a private preview and review the exact revision before promotion to staging. Choose the interface that fits your workflow.

<p align="center">
  <a href="docs/media/first-preview-015/web.svg"><img src="docs/media/first-preview-015/web.svg" alt="Kaien Web UI showing a private preview with route, worker and runtime checks passed, awaiting a review" width="100%"></a>
  <br><strong>Web UI</strong> · Review the candidate, checks and serving revision.
</p>

<p align="center">
  <a href="docs/media/readme-014/preview-cli-014.svg"><img src="docs/media/readme-014/preview-cli-014.svg" alt="Kaien CLI shows a preview request and passing checks" width="48%"></a>
  <a href="docs/media/readme-014/preview-tui-014.svg"><img src="docs/media/readme-014/preview-tui-014.svg" alt="Interactive Kaien terminal dashboard with private preview details" width="48%"></a>
  <br><strong>CLI</strong> · Script deployments &nbsp; | &nbsp; <strong>TUI</strong> · Operate from your terminal
</p>

<p align="center">
  <a href="docs/media/readme-014/preview-mcp-014.svg"><img src="docs/media/readme-014/preview-mcp-014.svg" alt="MCP client rendering the Kaien private preview review card" width="52%"></a>
  <br><strong>MCP</strong> · Give your agent scoped access to prepare and verify a change.
</p>

*The Web UI shows the verified 0.15.0 first-preview lab: [signed evidence](docs/media/first-preview-015/checks.json). CLI and TUI captures use the verified 0.14.0 Linux arm64 binary; the MCP card uses its actual MCP Apps resource in a local fixture host. Select any capture to view it at full size. [Try the interactive demo](https://kaien.dev/demo) with fictional data, or [see the interface guide](docs/interfaces.md).*

### What does an agent verify?

In the [first private preview lab](docs/first-preview.md), Claude Code and Codex each asked Kaien 0.15.0 to build the same reviewed commit using MCP. Both verified the runtime image, API revision and worker job, and stopped at `requested` for a human reviewer. [Claude Code signed request](docs/media/first-preview-015/claude.json) · [Codex signed request](docs/media/first-preview-015/codex.json).

[Install the Kaien skill](docs/agents.md#install-the-kaien-skill) for Codex, Claude Code, Pi or Gemini CLI. Start with an offline plan.

```sh
npx skills add \
  dengel-dev/kaien \
  --skill kaien
```

## Run your own agents

Introduced in 0.14.0. Use the CLI or Web UI to review an exact container image and command, run an agent on demand, schedule recurring jobs or supervise a persistent worker.

- On-demand jobs with explicit CPU, memory, process and time limits.
- Interval and daily schedules with overlap and missed-run policies.
- Persistent workers with restart, replacement and rollback.
- Encrypted job-scoped secrets, named volumes and bounded redacted logs.

<a href="docs/media/readme-014/jobs-web.svg"><img src="docs/media/readme-014/jobs-web.svg" alt="Actual Kaien 0.14 Jobs dashboard with reviewed run plan using fictional data" width="100%"></a>

*Kaien 0.14.0 Web UI, captured from the built dashboard using synthetic example data.*

[Agent jobs guide](docs/agent-jobs.md) · [LangGraph example](examples/agent-jobs/langgraph/) · [Mastra example](examples/agent-jobs/mastra/) · [Queue worker example](examples/agent-jobs/queue-worker/)

## Operate your fleet

Kaien 0.15.0 adds signed host observations, fleet capacity visibility, reviewed maintenance and deliberate recovery of supported stateless image apps. Inspect enrolled hosts through the Web UI or `kaien server fleet`. Existing workloads continue serving while a host is in maintenance. Review the recovery destination and fence the original host before redeploying an image.

[Read the fleet guide](docs/fleet.md#fleet-visibility-015) · [0.15.0 changelog](CHANGELOG.md#0150)

## What can I deploy?

- **Web applications** — [Next.js, SvelteKit, Astro, Vite and Nuxt](examples/vercel/). Analyze Vercel projects offline and review supported migration plans before deploying.
- **Docker workloads** — [Node.js API](examples/node-api/), [Python](examples/hello-python/) and [multi-service applications](examples/compose-stack/).
- **Stateful applications** — provision [PostgreSQL and Valkey](docs/services.md), attach volumes and manage backups.
- **Agents and background workers** — [reviewed jobs, schedules and persistent workers](docs/agent-jobs.md).

[All examples](examples/) · [Provider installation guides](docs/provider-installation.md) · [Deployment guide](docs/deploying.md)

## Small footprint. Fast deployments.

| **26.43 MiB** | **2.19 s** | **58.29 s** |
| :---: | :---: | :---: |
| Idle controller PSS | Median warm deploy | Fresh-to-HTTPS |

Measurements cover Kaien **0.10.0**. Idle footprint is PSS of the controller alone on a native ARM64 Debian 12 guest. Warm deployment is the end-to-end rollout (cached build, publication, deployment completion, stable HTTPS and exact revision verification) in the matched Kamal comparison. Fresh-to-HTTPS starts at SSH preflight on Debian 12 ARM64 with DNS already configured.

[Footprint methodology and raw data](docs/footprint.md) · [Matched Kamal benchmark](https://kaien.dev/benchmarks/kamal) · [Cold-start evidence](docs/cold-start.md#kaien-0100)

Kamal completed the median end-to-end rollout in 1.75 s and used 52.6 MiB of platform RAM against Kaien's 58.0 MiB at 4,000 requests/s. Kaien completed all 30 rollouts in under 10 seconds, while 12 Kamal rollouts took at least 10 seconds. nginx beat portable Kaien on proxy throughput and used less proportional memory in every matched 0.9 test. See the [benchmark details](#proxy-measurements-and-reproducibility) for the full results.

## Why I built this

I loved the experience of Vercel and Railway, but I wanted a self-hosted option that works well in the agentic era. I didn't like what was available, so I built Kaien.

I've been using it in production since early 2026 and decided to open source it.

You can use it via the web UI, CLI, TUI or MCP — or you can let your agents handle it.

## Templates and integrations

Browse the [template catalog](docs/templates.md) for application, agent and service
examples and the [deployment status integration](examples/deployment-status/README.md).
Catalog candidates require review and clean-host qualification before verified status.

## Status

**Kaien 0.22.0 (in development)** · [Changelog](CHANGELOG.md#0220) · [Current signed release](https://github.com/dengel-dev/kaien/releases/latest) · Linux x86_64 and arm64 · [AGPL-3.0](LICENSE).

Start with a [private preview](docs/first-preview.md). Use the
[migration and recovery exercise](docs/migration-review.md) to review a
specific commit, check who can reach it and practise rollback. Agents now
give managed apps a DNS alias on their own bridge. Read the
[upgrade notes](docs/installation.md#controller-backups-and-upgrading-from-0210)
before restarting a controller or agent.

In 0.18.0 you can [place a reviewed job or worker on one verified
host](docs/agent-jobs.md#choose-one-remote-host), inspect its signed status
and reconcile a lost reply. The [build-host evaluation](docs/fleet-build-review.md)
shows which host built the sample and which one ran it.

Kaien 0.17.0 brings Git, Docker images, static folders and stateless Compose stacks into [one reviewed deployment flow](docs/first-deployment.md). Choose a public service, check the route and readiness settings, and verify the serving release against its signed receipt. For stacks, Kaien checks private listeners before switching traffic and rolls back the services together.

Kaien 0.16.0 added [twenty clean-host qualified application, service and agent templates](docs/templates.md) and [deployment windows and signed runtime drift observations](docs/git-projects.md#exercise-deployment-windows-and-runtime-drift). Third-party workloads retain their upstream licenses. The customer-operated SurrealDB recipe uses source-available software under the Business Source License. See the [recipe and license boundary](docs/surrealdb.md).

Self-hosting works independently of Dengel. The optional [Dengel connection](docs/fleet.md) lets a registered node accept signed commands.

Running two or more VMs? [Try the free seven-day beta](docs/operator-beta.md) and [review the proposed upgrade policy](docs/compatibility.md).

See [what changed in 0.22.0](CHANGELOG.md#0220), [compare existing servers](docs/placement-beta.md), [plan a deployment](docs/planning.md), [run agent jobs](docs/agent-jobs.md), [set up a preview agent](docs/agents.md) or [upgrade from 0.21.0](docs/installation.md#controller-backups-and-upgrading-from-0210).

- **[Web UI and TUI tests](docs/operator-tests.md)** deployed separate nginx apps on a local Debian 12 arm64 VM. Both interfaces verified their signed receipts. Each HTTPS probe returned 200 and reached only the intended container. [Web evidence](docs/media/0.10.0/operators/web.json) · [TUI evidence](docs/media/0.10.0/operators/tui.json)
- **Idle controller footprint (0.10.0)** measured 26.43 MiB PSS and 27.95 MiB RSS on a fresh native arm64 Debian 12 VM with 1 vCPU and 1 GiB RAM. A pilot measured 28.45 MiB PSS. The complete guest with one idle nginx app used 248.37 MiB. [Method, limits and raw evidence](docs/footprint.md).
- **Smallest tested VM** was 1 GiB RAM and 4 GiB disk on arm64 Debian 12. The OS, Docker and sample used 245 MiB RAM and 1.40 GiB disk after deployment. Smaller configurations remain untested. Allow extra space for image builds, logs and rollback.
- **Network** requires public TCP 80 for ACME and 443 for HTTPS, SSH access for the operator and outbound DNS and HTTPS. Keep the admin API (3900) and MCP (7800) on loopback. Remove stale IPv6 records.
- **Limits** include no automatic fleet scheduling or failover. Fleet recovery requires an operator and is limited to supported stateless single-replica image apps. Agent jobs run locally. Source builds require a separate [BuildKit worker](docs/railpack.md). The sample uses a prebuilt image.
- **Reliability** tests caught missed scheduled starts even when every started request succeeded. The original 0.9 candidate missed 160 in warmup and 116 and 236 in two timed soaks. Patched reruns missed zero in the measured windows. [Failure analysis and reruns](docs/proxy-soak-09.md).

## Choosing a deployment tool

See [detailed product comparisons](https://kaien.dev/compare), including [Kamal](https://kaien.dev/compare/kamal), [Levelrail](https://kaien.dev/compare/levelrail) and [Doco-CD](https://kaien.dev/compare/doco-cd).

| Project | How you deploy | Where work runs |
| --- | --- | --- |
| [Kaien](docs/first-deployment.md) | Review a Git revision or image in the CLI, dashboard, TUI or MCP. | Local Docker or explicitly selected [fleet hosts](docs/fleet.md). No cluster scheduler or bundled source builder. |
| [Coolify](https://coolify.io/docs/core/infrastructure/servers/overview) | Connect servers to the dashboard over SSH. | Deploy locally or remotely and optionally use a separate build server. |
| [Dokploy](https://docs.dokploy.com/docs/core/remote-servers) | Manage applications and remote servers from the dashboard. | Use the Dokploy host or configure remote build and deployment servers. |
| [Kamal](https://kamal-deploy.org/docs/installation/) | Run the Ruby CLI with `config/deploy.yml`. | Build and push an image to a registry, then deploy over SSH with Docker and kamal-proxy. |
| [Dokku](https://dokku.com/docs/getting-started/installation/) | Install Dokku on the host and push to a Git remote. | Build and run containers on the host and extend it with plugins. |

## Proxy measurements and reproducibility

<details>
<summary>Original nginx comparisons, soak results and raw evidence</summary>

We measured the full Kaien controller against nginx 1.26.3 on two dedicated OVH servers. Each profile had its own nginx run. With 64 client slots, nginx beat portable Kaien in both campaigns. At 5,000 requests/s, nginx used less proportional memory (PSS) in every pair.

| December 2026 | Kaien x86_64 profile | Peak requests/s (Kaien / nginx) | PSS in MiB (Kaien / nginx) | p99 in µs (Kaien / nginx) |
| --- | --- | ---: | ---: | ---: |
| 14 Dec, 0.9 candidate | Portable | 64,496 / 141,502 | 31.09 / 12.11 | 362 / 403 |
| 14 Dec, 0.9 candidate | Optimized | 136,949 / 141,662 | 19.00 / 12.06 | 347 / 403 |
| 15 Dec, 0.9.0 release | Portable | 71,894 / 143,843 | 31.56 / 12.13 | 358 / 376 |
| 15 Dec, 0.9.0 release | Optimized | 146,823 / 144,885 | 18.91 / 12.05 | 345 / 377 |

Each value is the median of three trials. PSS and p99 come from the fixed 5,000 requests/s test. The optimized runs used optional x86-64-v3 binaries and tuned runtime settings. The release runs used the original x86_64 archive. These figures do not cover the later Bookworm builds or arm64.

Run `python3 scripts/benchmarks/proxy/replay_090.py` from the repository root to verify both campaigns.

- **14 December** · [Technology page](https://kaien.dev/technology) · [Candidate CSV](scripts/benchmarks/proxy/candidate-090/measurements.csv) · [Raw windows and binary hashes](scripts/benchmarks/proxy/candidate-090/)
- **15 December** · [nginx comparison](https://kaien.dev/compare/nginx) · [Release CSV](scripts/benchmarks/proxy/release-090/nginx-090.csv) · [Raw windows and binary hashes](scripts/benchmarks/proxy/release-090/)

Use the [load generator and fixture](scripts/benchmarks/proxy/gap/README.md#release-comparisons-and-unrestricted-diagnostics) for a new campaign. [Deployment time](docs/benchmarks.md) measures a different workload.

In a separate [four-platform test](scripts/benchmarks/real/ovh-four/REPORT.md), Kaien missed **4,221 of 14,400,000** scheduled starts at 48,000 requests/s over five minutes. The generator queue filled on 959 and 3,262 expired before dispatch. All attempted responses were valid. [Raw runs and replay](scripts/benchmarks/real/four.md#replay-the-published-captures).

</details>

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
