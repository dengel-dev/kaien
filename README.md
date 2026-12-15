# Kaien by Dengel

> **kaien** — a single-binary deployment tool for self-hosted servers. HTTP routing, TLS, container orchestration, and a web UI in one process.

[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL--3.0-blue.svg)](LICENSE)
[![Language: Rust](https://img.shields.io/badge/Language-Rust-orange.svg)](https://www.rust-lang.org/)
[![Platform: Linux](https://img.shields.io/static/v1?label=Platform&message=Linux&color=brightgreen)](#requirements)

[Kaien on Dengel](https://dengel.dev/dengel/kaien) ·
[GitHub mirror](https://github.com/dengel-dev/kaien) ·
[Operator interfaces](docs/interfaces.md) | [Deploy from Git](docs/git-projects.md) | [Connect to Dengel](docs/fleet.md)

With a [configured preview source](docs/previews.md#prepare-a-reviewed-commit),
run `kaien preview prepare garden --commit "$REVIEWED_SHA"` to build and
verify the exact change and hand an independent reviewer a signed
staging request. This command never switches traffic.

Try a change privately with [Kaien previews](docs/previews.md). Give an
agent permission to stage and test a reviewed revision. Inspect the API
and worker evidence, approve the exact image and recover the previous
staging release if needed. Use a disposable Linux node and synthetic data.

Start a [first deployment](docs/first-deployment.md) from Dengel Git or
GitHub with `kaien deploy --repository`. Choose **Guided** to review what
will change or **Developer** to inspect the plan and evidence. Switch
[views](docs/interfaces.md) without restarting the deployment.

`kaien` replaces a Dokploy-and-Traefik style stack with one process. It terminates TLS with per-domain certificates it obtains itself, proxies to containers it builds and runs, and serves an admin UI compiled into the binary. No separate proxy, no database server, no Node.js runtime, no daemon of its own beyond `systemd`.

```
┌──────────────────────────────────────────────────────┐
│                       kaien                          │
│                                                      │
│  ┌──────────┐   ┌───────────┐   ┌────────────────┐   │
│  │  Admin   │   │   Proxy   │   │  Orchestrator  │   │
│  │  (axum)  │   │ (pingora) │   │   (bollard)    │   │
│  └──────────┘   └───────────┘   └────────────────┘   │
│  ┌──────────┐   ┌───────────┐   ┌────────────────┐   │
│  │    UI    │   │    TLS    │   │     State      │   │
│  │(embedded │   │  (ACME)   │   │   (SQLite)     │   │
│  │  Svelte) │   │           │   │                │   │
│  └──────────┘   └───────────┘   └────────────────┘   │
└──────────────────────────────────────────────────────┘
        :80/:443            Docker socket
```

---

## 🚀 Why kaien

Self-hosting a handful of services usually means running a reverse proxy, a certificate agent, a deployment controller, and a database to hold their state — four moving parts, four failure modes, four things to upgrade.

| Instead of | kaien does | How |
|---|---|---|
| Traefik / nginx | HTTP and TLS termination | Pingora, with per-SNI certificate selection |
| certbot / lego | Certificate issuance and renewal | ACME via HTTP-01 or DNS-01 (Cloudflare) |
| Dokploy / Coolify | Build, deploy, roll back | Docker Engine API, blue/green with health gating |
| Postgres for control-plane state | Apps, deploys, secrets | Embedded SQLite, one file |
| A separate dashboard service | Admin UI | Svelte, compiled into the binary |

What you get is one executable, one config file, and `systemctl start kaien`.

**What kaien is not.** It is not a cluster scheduler. There is no leader election, no rescheduling on node failure, and no multi-node consensus — a fleet is a set of independent hosts each running their own kaien, optionally driven from one control node. If you need Kubernetes' guarantees, use Kubernetes.

---

## 📦 Requirements

* **Linux** with Docker Engine. Use a bundle built for your CPU and Linux runtime. The macOS development build uses a proxy stub.
* Local source builds use a dedicated [BuildKit worker and optional Railpack CLI](docs/railpack.md). A prebuilt image needs neither tool.
* For managed services, install the Docker CLI and the [backup prerequisites](docs/backups.md).
* Ports **80** and **443** available
* A domain pointing at the host, if you want certificates

Building from source requires Node.js 22, npm, stable Rust, a C/C++ toolchain, `pkg-config`, `libssl-dev` and `cmake`. See [CONTRIBUTING.md](CONTRIBUTING.md).

---

## Quick start

Follow the [Linux installation guide](docs/installation.md) to verify the signature and checksum of a published bundle. Review `install.sh` in the extracted directory and install the portable controller.

```bash
sudo sh ./install.sh .
```

On x86_64, use `sudo sh ./install.sh --prefer-v3 .` to select the optional optimized binary when supported. The installer verifies the controller against its adjacent checksum. To install the optional agent on a separate host, use `sudo sh ./install.sh --agent .` there and follow [fleet setup](docs/fleet.md).

Alternatively, build the embedded dashboard first and install the locally built controller.

```bash
make build-ui
cargo build --locked --release -p kaien-core -p kaien-agent --bins
sudo install -m 0755 target/release/kaien /usr/local/bin/kaien
```

Point the admin hostname at the host. Make ports 80 and 443 reachable for ACME and HTTPS. On a new installation, run the wizard inside the service working directory.

```bash
sudo install -d -m 0700 /etc/kaien
sudo sh -c 'cd /etc/kaien && /usr/local/bin/kaien init'
sudo /usr/local/bin/kaien install-service
sudo systemctl daemon-reload
sudo systemctl enable --now kaien
sudo /usr/local/bin/kaien doctor --config /etc/kaien/kaien.toml
```

For compatible local Docker apps we recommend [Docker init](docs/installation.md#docker-init-for-compatible-apps). This candidate feature is opt-in. Skip images with an init of their own and apps that require PID 1.

The wizard asks for the admin domain, ACME contact and a password. Save the initial read-only MCP agent token when it appears. Keep the configuration and its encryption key backed up. For an existing installation use `kaien auth set-password` to change the password.

Certificate issuance and the proxy refresh can take several minutes. Wait for the HTTPS check to pass before signing in. The self-signed fallback is for local bootstrap only. Open `https://<your-admin-domain>` and complete the [production checklist](docs/security.md#production-checklist).

---

## Deploy your first project

Choose **New App > Deploy project** in the dashboard, press **D** in
`kaien tui`, or use [MCP project tools](docs/mcp.md#project-deployments).
Try [examples/score.yaml](examples/score.yaml) as a standalone image, or
choose a [Git repository](docs/git-projects.md) or a
[trusted checkout](docs/first-deployment.md#controller-projects)
to build source. All four interfaces support plan review, service approvals,
deployment and receipt verification.

On a configured Linux node, choose a public repository or run from a trusted checkout.

```sh
kaien deploy --provider dengel --repository owner/repo
kaien deploy --provider github --repository OWNER/REPO --branch main
# Or use the current directory
kaien deploy .
```

Kaien shows the route, port and build plan before asking for approval. A
[Score workload](docs/score.md) can name an image or request a build.
For builds, a Dockerfile wins by default. Without one, Kaien uses
[Railpack](docs/railpack.md). A successful command prints the URL, running
image ID and deployment ID after verifying the signed receipt.

For automatic updates, [configure a Git source](docs/git-projects.md#configure-a-source-once)
and approve its first deployment. Kaien follows publications on Dengel Git
and signed push events on GitHub. Pasting a URL always gives a one-time deployment.

To try it without installing a builder, use the welcome image from this
repository. Run these commands from the Kaien source directory.

```sh
kaien deploy examples --plan
kaien deploy examples
```

The default route is `https://welcome.localhost` on the node with the
standard port. For public access, point DNS at the server and pass
`--domain app.example.com` on first deploy. Verify DNS and TLS separately.
The [first deployment guide](docs/first-deployment.md) covers Node, Python,
runtime inputs, automation and recovery.

## 🚢 Deploying a registered app

Register a Git or image app through Web, `kaien tui`, or
`kaien apps create app.json` using the [registration example](docs/interfaces.md).
Use the registered app name in your local `kaien.yaml`:

```yaml
name: my-api
domain: api.example.com
port: 3000

source:
  type: git
  url: https://github.com/you/my-api
  branch: main

health_check:
  path: /healthz
  interval_secs: 5
  timeout_secs: 3
  retries: 10
```

```bash
kaien env set my-api DATABASE_URL   # enter the value at the prompt
kaien apps deploy my-api            # queue and get the deployment ID
kaien apps deployments my-api
kaien apps logs my-api
kaien apps rollback my-api
```

Secrets set with `kaien env set` are encrypted at rest with the instance's `encryption_key` and never written to `kaien.yaml`.

More in [examples/](examples/) and [docs/deploying.md](docs/deploying.md).

---

## 🔒 Security posture

kaien terminates TLS, holds application secrets, and drives a Docker daemon. Its defaults reflect that.

| Surface | Default | Notes |
|---|---|---|
| Admin API | `127.0.0.1:3900` | Reached through the proxy, never bound publicly |
| Proxy internal listener | `127.0.0.1:8080` | Public traffic is `:80`/`:443` only |
| MCP server | `127.0.0.1:7800` | Host and Origin validated; see [docs/security.md](docs/security.md) |
| Fleet agent | `127.0.0.1:7700` | **Refuses to start** on a public interface without TLS |
| Config, keys, database | `0600`, data dir `0700` | Set at creation, not chmod'd afterwards |
| Passwords | Argon2, never echoed | Rotate with `kaien auth set-password` |

Certificates are selected per connection from SNI, so a host serving many domains presents the right certificate for each.

Read [docs/security.md](docs/security.md) before exposing anything. To report a vulnerability, see [SECURITY.md](SECURITY.md).

---

## 📚 Documentation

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

---

## 🤖 AI agent integration

kaien speaks the Model Context Protocol. Every agent has its own one-time token and explicit capabilities; read access is implied, while create, deploy, rollback, environment mutation, and lifecycle actions must be granted separately. Deletion is not grantable.

```jsonc
{
  "mcpServers": {
    "kaien": {
      "url": "https://kaien.example.com:7800/mcp/sse",
      "headers": { "Authorization": "Bearer <one-time-agent-token>" }
    }
  }
}
```

The MCP listener binds loopback by default. Create and revoke credentials with `kaien auth add-agent`, `list-agents`, and `revoke-agent`. See [docs/mcp.md](docs/mcp.md) for the tool list and how to expose it safely.

---

## 🧪 Development

```bash
cd ui && npm ci && npm run build   # the admin UI is embedded at compile time
cd .. && cargo build

cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

Also run `cargo audit` and an npm audit. `kaien-proxy` compiles on Linux only; on macOS its modules are replaced by a stub and their tests do not run.

See [CONTRIBUTING.md](CONTRIBUTING.md).

---

## 🔍 Disclosures

**Dependency audit.** Run `cargo audit` against the release lockfile and
review the exceptions in `.cargo/audit.toml`. A successful build alone does
not establish that the dependency audit passed.

**Test coverage.** The authentication middleware, proxy routing, certificate resolution, ACME challenge keying, container naming and agent authorization have tests, several written adversarially against specific past defects. Run `scripts/accept-linux.py` and `scripts/test-managed-services.sh` on disposable Linux hosts for Docker deployment and recovery coverage. Webhook signature verification still lacks an integration test.

**Benchmarks.** `scripts/benchmarks/` measures time to a *serving* deployment. See the [Kaien and Dokploy comparison](docs/benchmarks.md) for all three warm runs, resource usage and limitations.

---

## 📄 License

AGPL-3.0. See [LICENSE](LICENSE).

kaien is server software: the network-use clause is deliberate. If you run a modified kaien as a service, that clause applies to you.
