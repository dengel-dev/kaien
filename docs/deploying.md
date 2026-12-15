# Deploying applications

## `kaien.yaml`

Place it beside your code. `kaien apps deploy` with no name reads the current directory.

```yaml
name: my-api                  # unique; also the container's network alias
domain: api.example.com       # comma-separate for several
port: 3000                    # what the container listens on

source:
  type: git
  url: https://github.com/you/my-api
  branch: main

build:
  dockerfile: Dockerfile      # optional
  build_target: production    # optional, for multi-stage builds

health_check:
  path: /healthz
  interval_secs: 5
  timeout_secs: 3
  retries: 10

auto_deploy: true             # deploy on webhook
```

## Sources

**Git** — cloned and built. The checkout is keyed by a digest of URL and branch, so two repositories sharing a basename do not collide, and the origin is verified before an existing checkout is reused.

```yaml
source: { type: git, url: https://github.com/you/app, branch: main }
```

**Image** — pulled from a registry.

```yaml
source: { type: image, registry: ghcr.io, image: you/app, tag: v1.2.3 }
```

**Compose** — for multi-container apps. `service_name` selects which service the proxy routes to.

```yaml
source:
  type: compose
  git_url: https://github.com/you/stack
  branch: main
  compose_file: docker-compose.yml
  service_name: web
```

The build context excludes `.git` and honours `.dockerignore`, so repository history does not end up inside your images.

## Health checks

Without one, traffic switches as soon as the container starts. With one, kaien polls until it passes and only then swaps the route — and if it never passes, the new container is removed and the old one keeps serving.

Point it at something that reflects readiness, not just liveness: if `/healthz` returns 200 before the database pool is up, kaien will move traffic too early.

## Zero-downtime deploys

```
build → start new → health-check → swap route → drain 5s → remove old
```

Traffic moves only after the health check passes. The old container keeps serving until then.

One caveat, documented in [architecture.md](architecture.md): between the new container starting and the old one being removed, both hold the app's network alias, and Docker DNS round-robins over them. Traffic through the proxy is unaffected — it routes by resolved address. Service-to-service calls *by hostname* may reach either during that window.

### Remote (multi-server) deploys

Same sequence, same guarantee — but it depends on the new and old containers never sharing an address, which took a bit more to get right on a remote host.

A remote container is published to a **Docker-assigned ephemeral port**, not a fixed one. The old code used host networking with the app's own port, so a redeploy could only start the new container *after* the old one gave that port up — a guaranteed gap with nothing listening, and on an already-running app, an outright failure to start (the port was still in use). Publishing to a fresh port every deploy means the new container gets its own address immediately, can be health-checked while the old one is still serving, and only then does traffic swap — identical shape to the local path, just with `bridge` networking and a port Docker chooses instead of an IP kaien resolves.

The old container is drained (5s) and removed only after the swap, exactly as locally — never before.

## Rollback

```bash
kaien apps rollback my-api
```

Redeploys the previous image through the same sequence, health check included.

## Webhooks

With `auto_deploy: true`, each app has a deploy endpoint and token:

```
POST https://<admin-domain>/webhooks/deploy/<app-id>
Authorization: Bearer <deploy_token>
```

Get the token from `kaien apps status <name>`. Treat it as a credential: it triggers a build.

## Concurrency

Deploys of one app are serialised — a second request queues rather than racing. Across apps, the number building at once is capped at half the available cores, so a burst of webhooks cannot exhaust the host.


## Image availability

A failed registry pull for a mutable tag fails deployment, even when Docker
has an older local copy. An immutable reference may reuse cached content
only when the cached repository digest matches. A local app can explicitly
use an image already loaded on its node. Set its source to
`{"type":"Image","image":"local://example-app","tag":"build-42"}`.
The controller resolves that local tag to an image ID before starting it.
Use ordinary registry references for remote agents and signed deployment
artifacts for connected nodes.


## Linux host restarts

Local Git and image deployments start with Docker automatic restarts disabled.
Once the revision passes its checks, including the observation window for
connected deployments, Kaien enables Docker's `unless-stopped` policy and
disables restart on the draining revision. A rollback promotes the retained
image through the same checks. Stopping or deleting an app removes its
containers. Compose uses the policies in its own manifest.

Enable both Docker and the Kaien systemd service at boot. After upgrading,
redeploy existing applications to apply the policy. Verify each app's route
and receipt after a reboot. Active deployment requests interrupted by a host
failure still require operator review.
