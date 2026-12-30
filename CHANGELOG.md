# Changelog

Notable changes to kaien. Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versioning is [SemVer](https://semver.org/).

## [0.22.0] - Unreleased

- Verify the signed receipt for the exact deployment you approved directly in
  history. Check both HTTPS routes independently before trying a new revision.
- [Run the free operator exercise](docs/operator-beta.md) and record what
  got in the way privately. An identical retry is distinct from a new release.
- Return the existing job for duplicate signed project pushes even when the
  queue is full. Recheck login backoff after queueing password verification.
- Rehearse an upgrade from 0.21.0 and record independent recovery evidence
  using the [proposed compatibility policy](docs/compatibility.md).

## [0.21.0]

- Compare extra monthly costs with the next eligible server, see when
  a price is incomplete and follow the approved deployment in history.
- Create the controller database with owner-only permissions before
  migrations on Unix. Use a regular database file. Move symlinked databases
  to a private directory before upgrading. Finish TLS secret writes before
  returning to the caller.
- [Run the free beta](docs/operator-beta.md) and review the
  [upgrade compatibility checks](docs/compatibility.md) before upgrading.

## [0.20.0]

- [Compare existing servers](docs/placement-beta.md) for a stateless Docker
  image using your own monthly estimates. Review the additional cost, ties,
  incomplete prices and capacity exclusions before approving a deployment.
  Kaien rechecks the selected target and never provisions a new machine.
- Linux controllers and agents include CPU architecture in capacity samples.
  Update agents to 0.20 for comparison. Manual deployment remains available.

## [0.19.0]

- Review a [private web migration and staging recovery](docs/migration-review.md).
  The walkthrough covers revision checks, an independent approval,
  a failed readiness check and stateless rollback.
- Reject incomplete agent TLS configuration even on loopback. Agents that
  request client certificates must also provide their server certificate
  and private key. See the [upgrade procedure](docs/installation.md#controller-backups-and-upgrading-from-0181).
- Ignore HTTPS forwarding hints from untrusted peers on the public redirect
  listener. Preserve the request path and query when redirecting.
- Give agent-deployed apps stable service names on a dedicated Docker bridge
  after deployment. Review private connectivity before upgrading agents.
- Report unclaimed containers for known local apps at startup. Operators
  can check the currently serving revision before removing an older one.
- Repeat the [Linux audit checks](docs/release-audit.md) and enable the
  [staged credential scan](SECURITY.md#before-committing) in a contributor clone.

## [0.18.1]

- Serve the certificate chain for the requested host when its key type
  differs from the fallback. Previously an EC fallback could be served
  instead of a matching RSA dashboard certificate, blocking installer
  readiness. Load the initial host certificates before accepting HTTPS.
- Keep the fallback for unknown names and clients without SNI. If a
  client cannot use the selected host's key, the handshake fails.

## [0.18.0]

- Select an enrolled host and its pinned agent key in a reviewed job,
  schedule or worker plan. Remote jobs require a cached digest and reject
  controller secrets and named volumes.
- Check the selected agent and image before starting. Confirm status and
  bounded logs using signed observations tied to the original run ID and
  worker generation. A missing acknowledgment holds the same run for review.
- Keep scheduled occurrences and replacement workers blocked until the
  original host confirms a terminal outcome. Request a stop on the original
  host and verify its receipt before rolling back a worker.
- Document the [two-host build handoff trial](docs/fleet-build-review.md)
  and its operator approval and trust boundaries.

## [0.17.0]

- Review Git revisions and registry images in the same dashboard workflow.
  Check the route and readiness probe before publication, then inspect the
  running image ID, deployment log and signed receipt.
- Publish a bounded static output folder from the reviewed snapshot.
- Import up to eight stateless image services from a Compose file or pasted
  text. Choose one public service and supply runtime inputs per service.
  Kaien waits for the private listeners and the public readiness check before
  switching traffic. A signed rollback restores the group and its inputs.
- Keep encrypted project revisions for rollback. Back up the controller
  database and encryption key before upgrading. Keep prior images available.

## [0.16.0]

- Add a versioned application and agent template catalog with inert metadata,
  digest and permissions validation, a contribution guide and explicit candidate
  and verified states. Browse and filter the catalog in the Web panel.
- Add qualified Nginx, Apache, Caddy, Traefik Whoami, LangGraph, Mastra, queue
  worker, PostgreSQL, Valkey and customer-operated SurrealDB templates.
- Expand the verified catalog to twenty entries with Node.js, Python and Go
  source apps, Astro, Vite, Next.js and SvelteKit private previews, and three
  network-free agent jobs. Show the verified count when browsing templates.
- Add durable deployment windows for GitHub and Dengel publication and
  signed Compose baseline and read-only runtime drift observations. The
  GitHub push integration was exercised with authenticated local fixtures.
- The twenty catalog entries are qualified for their documented workloads;
  Nuxt remains outside the verified catalog pending an upstream security fix.
  SurrealDB is a customer-operated upstream image under the Business Source
  License; its third-party database service use has a separate license boundary.
- Update release installation and distribution version references.
- Attach private service networks before container startup for compatibility
  with older Docker engines and remove incomplete containers if attachment fails.
- Include a read-only deployment status example that reports the exact observed
  serving revision and verifies its receipt before writing an idempotent local
  observation. Cross-check publication control and source-list status against
  the current signed serving receipt.

## [0.15.0]

- Add a fleet inventory in the panel and `kaien server fleet`, including
  signed agent identity, version, contact time, real Linux host metrics and
  explicit missing and stale observations.
- Show controller-recorded application counts by host, local sleeping apps,
  configured memory limits and local job, schedule and worker counts.
- Reject duplicate agent URLs and signing keys and prevent removal of hosts
  with registered applications.
- Add operator-confirmed maintenance mode for enrolled hosts and reviewed
  recovery of single-replica image apps to a different verified host after
  source fencing. Recovery preserves the exact image ID, records evidence,
  leaves the app stopped and requires an explicit deployment.
- Restore remote application routes on controller restart only after a fresh
  signed runtime observation matches the current successful deployment receipt.
- Update signed release installation and distribution version references.
  Planned maintenance and externally fenced unavailable-source stateless app
  recovery were rehearsed on two OVH Linux hosts. See [fleet operations](docs/fleet.md).

## [0.14.0]

- Add reviewed local one-shot agent jobs in the CLI and Web panel with
  immutable image and argv plans,
  explicit limits, durable run status, bounded terminal output, stop and
  timeout handling, encrypted job-scoped secrets, redacted logs and explicit
  local named volume grants.
- Add reviewed interval and daily IANA-timezone schedules with durable
  occurrence identities, pause, bounded retries, and overlap and missed-run policies.
- Supervise persistent route-free Docker workers with bounded restarts,
  container heartbeat, generation-safe replacement and rollback in the CLI and panel.
- Include deterministic offline Python LangGraph and TypeScript Mastra
  examples with pinned framework dependencies.
- Update release installation and distribution version references. Agent
  integration on Debian 12 x86_64 with Docker 20.10 accounted for six of
  six queue items through crash recovery, replacement and rollback.

## [0.13.0]

- Add a repeatable Linux provider installation and teardown checklist with
  upgrade, receipt, private preview and controller restore fixtures.
- Include an AWS CloudFormation template and installation recipes for
  Hetzner, OVHcloud, Scaleway, Google Compute Engine and Azure.
- Add an opt-in, experimental panel workflow for stateless Cloudflare
  Worker Previews, with explicit deployment review and removal. Live
  provider qualification is recorded separately in the provider guides.
- Include AppArmor in the Linux preparation and verified install paths.
- Update the installer and quickstart for the signed 0.13.0 archives.

## [0.12.0]

- Analyze a local Vercel project offline and report recognized source layouts,
  build commands, environment variable names and items requiring review.
- Support source migration for the tested framework examples within the
  documented configuration subset. Review unsupported integrations and
  custom settings before starting a private preview.
- Include reproducible Next.js, SvelteKit, Astro, Vite and Nuxt examples.
- Review and explicitly confirm an exact Vercel migration plan in the TUI as
  well as the CLI, Web panel and MCP.

## [0.11.0]

- Open trusted stateless web previews on isolated HTTPS origins with
  short-lived, authenticated browser access.
- Process signed GitHub pull request notifications for configured branches.
  Watch published Dengel Git revisions with preview-first enabled.
- Keep web previews read-only and separate from staging promotion. Document
  the browser setup and disposable Linux qualification procedure.

## [0.10.0]

- Set up a preview agent with limited permissions. Approval and execution
  remain separate from staging.
- Analyze a checkout offline and estimate host count and cost from explicit
  resource allocations. Review hints before granting service access.
- Skip independent changes in Dengel Git and GitHub automatic builds when a
  signed serving receipt and declared dependency graph establish the match.
  A skip leaves the previous revision serving.
- Let opted-in, local, stateless HTTP containers sleep. Wake on demand, wait
  for readiness and preserve the serving route through replacement. Workers,
  databases, mounted volumes and remote apps stay outside this policy.
- Drain active requests during cutover and recovery. Include controller
  backup tools and a restore drill for publication state. Back up workload
  data separately before upgrading from 0.9.0.

### Since the original 0.9.0 release

- Add a [verified installer](docs/installation.md) and an interactive
  [first deployment](README.md#quick-start) for Ubuntu 24.04 and Debian 12.
- Include the [proxy measurements](scripts/benchmarks/proxy/release-090/)
  and [private preview walkthrough](docs/agent-example.md).

## 0.9.0 additional downloads - 2026-12-17

- Publish portable Bookworm builds of the 0.9.0 tag for Linux x86_64 and
  arm64 alongside the original release, with signatures and SHA-256 files.

## [0.9.0]

- Prepare a private preview from an exact Git commit in the CLI, TUI, Web
  or MCP. The controller checks the image, API and worker before signing a
  staging request. Approval and execution remain separate.
- Drain the previous route after switching traffic. Idle routes can retire
  immediately. Long requests can finish while Kaien defers cleanup and
  rechecks container ownership.
- Enable Docker init for selected local apps with `docker_init_apps`.
  This opt-in setting applies to new containers only. Skip apps that
  require PID 1 or already run their own init.
- Reserve Linux file descriptor table space before starting controller
  workers without raising the process file limit. See the
  [five-minute soak results](docs/proxy-soak-09.md).
- Include a Dockerfile-free Railpack example, graceful HTTP shutdown in
  the preview API and worker, and an upgrade drill with receipt verification
  and rollback.
- Simplify the TUI header to show Kaien and, when space and color allow,
  the version beside the logo.

## [0.8.0]

- Ship the portable controller and agent with a checksummed optional x86-64-v3 controller. The installer checks CPU and loader support before selecting it.
- Add an unrestricted mixed-traffic soak with timing diagnostics, matched package comparisons and protocol tests for live route changes.
- Keep the fast relay and small TLS write coalescing opt-in. The dedicated RC results apply to the documented profile.

### 0.8.0-rc.5

- Add opt-in TLS HTTP/1 write coalescing and a controller metric.
- Reduce relay header copying and plaintext transport overhead. The
  relay can normalize field name casing and defers the initial client
  disconnect check by one timer tick.
- Skip inactive compression filters and verify origin encoding passthrough.
- Add an optional x86-64-v3 lab build and matched
  [nginx comparison](docs/proxy-benchmarks-08-rc5.md).

### 0.8.0-rc.4

- Reduce Linux controller startup work and default control-plane threads.
  Keep explicit Tokio settings and Pingora worker settings independent.
- Reduce fast relay buffering and reuse the header filters without
  allocating async calls. Remove a redundant connector.
- Add an optional compact Linux build and measure memory, CPU and
  throughput together in the [dedicated results](docs/proxy-benchmarks-08-rc4.md).

### 0.8.0-rc.3

- Add an opt-in single-task relay for eligible HTTP/1.1 GETs, with
  bounded idle socket reuse and per-path counters on Linux.
- Limit reusable TCP connections in scheduled benchmark trials while
  retaining original burst controls. Account for all cold starts and
  verify the same controller build against both performance targets.

### 0.8.0-rc.2

- Defer cache and redirect work on the Linux request path. Reuse plain
  HTTP upstream connections by host group and destination socket.
- Add an experimental worker scheduler setting and report listener
  tasks and active request counter shards in proxy metrics.
- Separate load generator delays from request time, verify held-out PGO
  traffic and exercise the full controller on a private Docker bridge.
  See the [benchmark procedure](scripts/benchmarks/proxy/gap/README.md).

### 0.8.0-rc.1

- Publish immutable route snapshots with their cache generation. Forward
  requests using indexed host and path matches and sharded metrics.
- Cache explicitly public compressed variants, answer conditional GETs
  and combine concurrent misses. Optionally discover fingerprinted Vite
  assets and warm them on route changes. See [proxy settings](docs/proxy.md).
- Add dedicated worker, affinity, CPU profile, build and cache comparisons
  to the [benchmark suite](scripts/benchmarks/proxy/README.md).

### 0.7.6-rc.1

- Stage an expiring API and worker on a private Docker network. Follow
  reviewed Git changes automatically or stage the configured branch tip manually.
- Check the runtime image, served revision and synthetic job in Web,
  CLI, TUI and MCP. Request, approve and promote an exact staging image
  with separate permissions. Restore the retained image after verification.
- See [Private previews](docs/previews.md) for the staging-only contract.

## [0.6.0]

### Deploy from Git

- Select Dengel Git or GitHub in Web, CLI, TUI and MCP. Review the
  exact commit, directory, build plan, route and service changes. Direct
  agent access requires an explicit grant for each provider.
- Enable automatic updates on a configured source and approve the first
  deployment. Kaien follows published main on Dengel Git and authenticated
  push events on GitHub. Direct URLs stay manual.
- Compare the serving revision and signed receipt with a pending publication.
  Failed Dengel Git attempts stay paused across restarts. Rollback requires
  a fresh approval before automatic updates can resume.

### Choose how much detail to see

- Switch between Guided and Developer without losing the plan. New
  controllers default to Guided. Existing configurations retain Developer
  unless a preference is set. Piped deployment output remains JSON.
- Inspect project jobs with `kaien project-status`. Interactive rollback
  asks for confirmation in both views.

### Operate a node

- Upgrade the Dengel producer and connected node together. Both now require
  signed v2 commands and artifact statements. Kaien checks the image before
  switching traffic and includes the statement digest in the receipt.
  See [Fleet](docs/fleet.md) for the upgrade procedure.
- Inspect the connected node and release from all four interfaces.
- Fix a database lock during simultaneous project promotions.
- Publishable bundles include the controller, agent, installer and operator
  documentation for Linux ARM64 and AMD64.

### 0.4.0-rc.2

- Deploy Railpack, Dockerfile and Score projects from Web, TUI, CLI and MCP.
  Review a named checkout or a standalone Score image, supply missing inputs,
  approve each service change and confirm once. Follow the job to a verified
  receipt and the application URL.
- Add the `deploy_project` agent grant and scoped project tools. Existing
  agent keys keep their previous permissions.

### 0.4.0-rc.1

- Use the Dengel logo and palette across the Web dashboard, interactive
  CLI, TUI and read-only MCP Apps result cards. Keep text results available.

- Add `kaien deploy .` with local planning, approval, readiness checks and
  signed receipt verification. Keep project settings staged during replacement.
- Support dedicated BuildKit workers, Dockerfile precedence, optional Railpack
  detection, builder checks and Node and Python examples.
- Apply a single-container Score v1b1 profile with explicit environment inputs
  and managed PostgreSQL and Valkey approvals. Preview in Web, TUI and MCP.
- Include the default ACL username in Valkey connection URLs.
- Rebuild the embedded dashboard when its generated files change.

### 0.3.0-rc.1

- Add a checksummed installer, read-only readiness checks and a Linux
  deployment, rollback and controller recovery test.
- Connect a local image app to Dengel by outbound HTTPS with pinned
  command and artifact keys. Verify signed remote start observations.
- Provision PostgreSQL and Valkey explicitly. Attach local apps, create
  encrypted backups and restore to a separate service. Keep existing service
  registrations inactive until provisioned.
- Back up state and encryption keys before upgrading a private installation.
  Test a restored copy before using this candidate on a production host.

### Interfaces

- Add `kaien tui` and align the Web, CLI and agent workflows in the
  [operator interface matrix](docs/interfaces.md).
- Return the queued deployment ID and verify signed receipts by app and ID.
- Keep webhook tokens out of MCP registration responses. Operators can still
  retrieve a token from the Web app page. Configuration exports from the CLI,
  TUI and Web omit environment values.
- Use `kaien server add NAME URL` with a masked agent token prompt. Pin
  the server key with `kaien server trust` before an agent deployment.

### Security

- **Admin password hash is no longer a credential.** `X-Kaien-Admin-Hash` accepted the stored Argon2 hash, so reading `kaien.toml` granted administrator access without cracking anything. Replaced by a dedicated `cli_token`, compared in constant time.
- **Request headers are no longer logged.** The proxy logged every header at `info`, writing `Authorization`, `Cookie` and webhook secrets into the journal on every request.
- **Host routing is exact.** Route lookup used `starts_with` on host+path, so `admin.example.com.attacker.test` matched `admin.example.com` and was proxied to its upstream.
- **Login rate limiting is trustworthy.** Every login appeared to come from `127.0.0.1` behind the proxy, so five failures locked out every administrator; the alternative setting believed a client-controlled header. The proxy now sets `X-Forwarded-For` itself, and a hard lockout became capped exponential backoff.
- **Secrets are written `0600` at creation**, data directory `0700`, with the mode applied at creation rather than `chmod`'d after. The setup wizard no longer echoes the password.
- **Fleet agent refuses to run as an open Docker control plane.** It bound `0.0.0.0` over plaintext, received decrypted application secrets, and would stop or remove any container id. Now loopback by default, refuses plaintext off loopback, supports mTLS, and scopes container operations — including log streaming — to `kaien.managed=true`.
- **MCP `Host` and `Origin` are validated** ahead of both routes, defeating DNS rebinding, and the server binds loopback by default. MCP keys are compared in constant time, and an unconfigured key no longer matches an empty token — a half-configured instance previously authenticated anyone presenting an empty token.
- **Build contexts exclude `.git`** and honour `.dockerignore`, so repository history — and anything ever committed to it — no longer enters images.
- Removed development tools containing a hardcoded credential. The public source archive excludes private development history.

### Fixed

- **ACME HTTP-01 could never succeed.** The key authorization was filed under the authorization URL's trailing segment rather than the challenge token, so every validation 404'd — deterministically, leaving DNS-01 as the only working path.
- **Certificates are resolved per SNI.** The listener served one static certificate to every domain, behind a comment claiming otherwise.
- **Replaced containers are removed.** `old_containers` was never populated, so the drain step never ran and every deploy leaked its predecessor — which also meant the network alias resolved across stale containers.
- **Deploys are serialised per app**, with concurrent builds bounded, so a retried webhook cannot race itself.
- **Checkouts no longer collide by repository basename**, which let two apps build each other's code.
- **The admin domain is configurable.** Additional admin hostnames must be configured explicitly.
- **Managed containers get a stable network alias**, so services reach each other by name across redeploys.
- **A remote deploy no longer claims healthy without checking.** The agent reported "container started," which `run_remote_deploy` treated as "container ready" and swapped traffic onto it unconditionally. It now runs the same health-check gate as a local deploy before swapping, and removes the container remotely if the check fails.
- **Apps stuck in the old `Stopped` shape are no longer invisible.** `AppStatus::Stopped` was simplified from carrying `container_ids`/`since`/`health` to just `{ at }`; a row written before that change failed to deserialize with "missing field `at`" and was silently dropped from `list_apps()` — the app vanished everywhere in kaien, not just in a log line. Migration 006 repairs any row still in the old shape, using `since` as `at`.
- **Cert renewal no longer retries a domain forever once its app is stopped.** Every app's domain was registered with ACME once at startup and never reconsidered; a domain belonging to a permanently `Stopped` app — including one that had since moved to different infrastructure entirely — was retried on every restart and every daily sweep, guaranteed to fail each time, now also firing a false alert daily. The renewal loop re-derives its domain list from the store on every sweep instead, excluding `Stopped` apps.
- **A remote redeploy no longer requires stopping the old container first — or fails outright.** Remote containers used host networking on the app's own fixed port, so a second deploy of an already-running app could only start after the first was stopped (a guaranteed downtime window), and in practice usually failed to start at all (the port was still bound). Remote containers now publish to a Docker-assigned ephemeral port, so the new container starts and is health-checked while the old one keeps serving, and only swaps after — the same shape as a local deploy. Also fixes remote deploys leaking their predecessor container on every redeploy, the same class of bug as the earlier local-only container leak fix, which the remote path never received.
- **Cert renewal no longer retries a `.localhost` domain forever.** Same failure shape as the `Stopped`-app case above: `provision()` already refused `.localhost` domains outright, but the renewal loop kept attempting them on every sweep anyway, guaranteed to fail every time and, once alerting is configured, a guaranteed false alert every time too. Excluded alongside `Stopped` apps.

### Added

- **Outbound alerting.** `alert_webhook_url` posts a JSON alert on deploy failure, cert renewal failure, and a remote server going offline/recovering — kaien previously had no way to say anything was wrong except a person going looking, which is how 31 expired certificates served production traffic undetected. See [docs/alerts.md](docs/alerts.md).
- **Encrypted backups**, `scripts/kaien-backup.sh` plus a systemd timer, covering `enc.key`, `receipt.key`, `kaien.db` (via SQLite's own backup API), and `certs/` — none of which is recoverable by redeploying kaien. Every backup is proven by an automatic restore drill on the same run that made it. See [docs/backups.md](docs/backups.md).
- **Optional mTLS for the MCP listener.** `KAIEN_MCP_CLIENT_CA` requires a client certificate signed by that CA before a handshake completes, so a stolen agent token alone is no longer sufficient to reach the control plane. Off by default; behaviour is unchanged when unset.

- `kaien auth set-password` and `kaien auth rotate-cli-token` — rewrite exactly one field. Previously the only way to change a password was re-running `init`, which regenerates `encryption_key` and makes every stored environment variable unrecoverable.
- `admin_aliases` and `trusted_proxies` configuration.
- CI: test, clippy `-D warnings`, fmt, `cargo audit`, npm audit.
- `LICENSE`, `SECURITY.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, and this changelog.
- Documentation under `docs/` and runnable `examples/`.

### Changed

- Metrics are collected once and broadcast, rather than each viewer polling Docker per container.
- Proxy route lookup is O(1) rather than a scan per request.
- Build contexts are streamed instead of buffered whole in memory.
- The deployment benchmark measures time to a *serving* deployment rather than an HTTP 202.
- UI toolchain: vite 5 → 8, `@sveltejs/vite-plugin-svelte` 4 → 7. One lockfile (npm); `pnpm-lock.yaml` removed.

### Known issues

- Upgrade the MCP, receipt signing and SQLite dependencies. Require the credential that opened each SSE session for subsequent messages.
- No integration coverage for webhook signature verification or full deploy orchestration.
- The state store uses `block_in_place` and requires a multi-threaded runtime.
