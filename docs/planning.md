# Planning a deployment

These commands and settings require Kaien 0.10.0 or later.

## Inspect without building

Run `kaien analyze .` before selecting a directory. This local command does
not need a controller, a builder or network access. The JSON lists possible
workloads, runtime markers, Dockerfile TCP ports, service hints, variable names
and possible worker roles. Review the paths and select a single build context
per deployment. A manifest can describe a library or example. A variable
reference can be optional. Generated code, dynamic access and unconventional
layouts can hide dependencies. No service is provisioned by detection.

The scanner reads regular manifests and selected source files through open
directory handles. It applies the root .gitignore and .dockerignore rules,
skips dotfiles including .env and never follows links. Selected files are
limited to 128 KiB each and 8 MiB total. Check the
partial flag. A shared project plan includes hints for its selected directory
when analysis succeeds. Use the CLI or developer JSON for the complete list.
The reviewed builder, Score requirements and explicit service approvals remain
authoritative. Planning a Railpack build is separate from offline analysis.

## Budget an example

    kaien analyze . --host-mib 4096 --host-mcpu 2000 \
      --app-mib 256 --app-mcpu 100 --monthly-cents 1200 --count 30

Supply usable host capacity after reserves. One core is 1000 mCPU. The inputs
above are hypothetical. Memory limits each host to 16 apps, CPU to 20, so 30
equal allocations require two whole hosts. At EUR 12 per host per month that
is EUR 24 total, or 80 cents per app. Omit count to use the number of detected
candidates. Omit price for unknown cost. If an app cannot fit, hosts and price
are null. The per-app figure rounds up to whole cents. No metering, VAT,
storage, backups, traffic, build headroom or database charges are included.
Do not infer actual load or a provider quote from a manifest.

For the deployment review on all four interfaces, add the following to the
trusted operator configuration. Each review covers one allocation.

```toml
[capacity]
host_mib = 4096
host_mcpu = 2000
app_mib = 256
app_mcpu = 100
monthly_cents = 1200
```

## Limit automatic builds

Use a separate alias for each independent workload. Add this example inside
a [Git source](git-projects.md) table with automatic deployment configured
for Dengel Git or GitHub. Repeat the same graph on related aliases.

```toml
subdirectory = "apps/api"
impact = { "apps/api" = ["lib"], "apps/web" = [], lib = ["shared"], shared = [] }
```

Here, API deployments watch apps/api, lib, shared and every path outside the
declared roots. Changing only apps/web can skip the API build. A change to a
root lockfile triggers both. These edges describe rebuild triggers. They do
not copy shared files into the selected build context, order service startup
or infer that a migration is compatible.

Review the new policy manually first. A skip needs the current signed serving
receipt, identical selected tree, source and plan hashes, and an identical
fingerprint for all watched paths. A missing, overlapping, cyclic or invalid
graph, an external env file, or missing hashes disables the shortcut.
An unverified baseline or changed deployment policy still blocks automatic
deployment. A skipped publication leaves the previous commit serving.
Manual deployments run normally. Omit impact for the historical behavior.

## Let an idle HTTP app sleep

Use an exact lower-case hostname on a dedicated local Docker controller.
The operator must confirm the workload is stateless and has no background
responsibilities. Keep workers, databases, queues and externally addressed
services always on. Restart the controller with the following policy.

```toml
[sleep."garden.example.org"]
app = "garden"
stateless_http = true
idle_seconds = 900
```

Choose 10 to 86400 seconds. The controller checks every two seconds. At most eight idle stops run at
once. Requests can still use an app queued for suspension.
A single local container, one route, no mounts, one replica and an HTTP health
path are required. Compose and remote workloads are excluded. The gate holds
active requests, including upgrades, through completion. After idle, the
controller records the exact container ID, withdraws its route and stops it.
The next HTTPS request waits for the same container to start, for a fresh
address and a direct successful health response before forwarding. The
readiness check does not follow redirects. Concurrent arrivals share a start.
There are up to 256 waiting requests per host, a 20 second admission limit,
an 11 second wake budget and a three second failure cooldown. Rejection
returns HTTP 503 on Pingora. No client body is replayed by the gate.

A deployment wakes the serving container before building its replacement.
If wake fails, deployment stops. Independent path routes on the same host
remain reachable without waking the fallback. Wake an app before editing
its routes.

The application status tracks the deployed revision, including while asleep.
Inspect Docker state and the controller log for actual residency. Synthetic
HTTP probes keep an app awake. A sleeping app still occupies image and disk
space. Before removing or changing a policy, wake the app, check readiness and
then restart with the new configuration. Retain the controller data directory
across restarts. Rehearse on isolated staging before enabling for users.

See the [100-app sleep and wake test](ovh-2026-12-16.md) for measured
memory savings, cold latency and the effect on a neighbouring hot route.
