# Architecture

kaien is one binary containing seven library crates and a CLI. This document describes what each does and, more usefully, how a deploy actually proceeds.

## Crates

| Crate | Responsibility |
|---|---|
| `kaien-core` | The `kaien` binary: CLI, startup, and wiring |
| `kaien-proxy` | Pingora HTTP/HTTPS listener, routing table, per-SNI certificates |
| `kaien-api` | Admin HTTP API, authentication middleware, webhooks, SSE metrics |
| `kaien-orchestrator` | Deploy lifecycle: build, start, health-check, swap, drain |
| `kaien-build` | Git checkout, Docker image build, registry pull |
| `kaien-tls` | ACME account, certificate issuance and renewal, Cloudflare DNS-01 |
| `kaien-state` | SQLite store, models, crypto (Argon2, AES-GCM) |
| `kaien-ui` | The Svelte admin UI, embedded at compile time |
| `kaien-mcp` | Model Context Protocol server |
| `kaien-agent` / `kaien-agent-client` | Remote host agent and its client |

`kaien-proxy` is Linux-only. On macOS the crate compiles a stub so the rest of the workspace builds for development; anything touching `linux.rs` or `certs.rs` must be tested on Linux.

## Listeners

| Port | Bound to | Serves |
|---|---|---|
| 80 | `0.0.0.0` | ACME HTTP-01 challenges, redirect to HTTPS |
| 443 | `0.0.0.0` | Public traffic, TLS terminated per-SNI |
| 8080 | `127.0.0.1` | Pingora's internal HTTP listener |
| 3900 | `127.0.0.1` | Admin API and UI, reached through the proxy |
| 7800 | `127.0.0.1` | MCP server |

Only 80 and 443 are public. The admin API is never bound publicly: it is reached by routing `domain` to loopback in the proxy's own table.

## Request path

1. Pingora accepts on `:443` and reads SNI.
2. `CertStore` resolves a certificate for that name, falling back to `default.crt` for names it does not know.
3. `resolve_route` normalises the Host header — lowercase, no port, no trailing dot — and looks it up in the routing table. Exact match first, which is O(1); host-scoped path routes (`example.com/api`) are consulted only on a miss and are anchored at segment boundaries.
4. The request is proxied to the container's address on the `kaien` Docker network, with `X-Forwarded-For` stripped and re-set to the real peer.

The routing table is held in an `RwLock<HashMap>` shared with the orchestrator, which swaps entries as deploys complete.

## Deploy lifecycle

A deploy is serialised per app by a mutex, and the number building concurrently is capped globally at half the available cores.

```
0. record containers currently running for the app
1. build image (git clone → docker build) or pull it
2. start the new container on the kaien network,
   with a network alias derived from the app name
3. health-check the new container until it passes
4. resolve its address and swap the proxy route  ← traffic moves here
5. drain 5s, then stop and remove the old containers
6. persist status
```

Step 0 matters: it is what makes step 5 possible. Without it the drain step has nothing to act on and every deploy leaks its predecessor.

**Alias overlap.** Between step 2 and step 5 both the old and new container hold the same network alias, and Docker DNS round-robins over them. Docker offers no way to add an alias to an existing endpoint, so narrowing the window would mean disconnecting and reconnecting the new container — changing its IP and dropping connections the application has already opened. The round-robin is the cheaper trade, and it is bounded by the health check plus the drain.

**Rollback** re-runs the same sequence with a previous image tag.

## Certificates

`AcmeManager` holds the set of domains to keep certified and provisions each as `<domain>.pem` and `<domain>.key` in `data_dir/certs`. It uses DNS-01 through the Cloudflare API when `cloudflare_api_token` is set, and HTTP-01 otherwise.

HTTP-01 only works for domains that reach this host directly. A domain proxied through Cloudflare will fail, because Let's Encrypt reaches Cloudflare's edge rather than the origin — use DNS-01 for those.

`CertStore` re-reads the certificate directory every five minutes, so a newly issued certificate starts being served without a restart. Its lookup is synchronous by design: it runs inside the TLS handshake callback, where the alternative would be holding the connection's `SslRef` across an await.

## State

One SQLite file at `data_dir/kaien.db`, holding apps, deployment logs, services, servers, and encrypted environment variables. Environment values are encrypted with AES-GCM under `encryption_key`; the password is Argon2.

The store uses `tokio::task::block_in_place`, so it requires a multi-threaded runtime.

## Fleet

A remote host runs `kaien-agent`, which exposes deploy, stop, remove, logs and metrics over HTTP. The control node drives it through `kaien-agent-client`. The agent refuses to start unencrypted on a non-loopback address, and its container operations are scoped to containers labelled `kaien.managed=true`.

See [fleet.md](fleet.md).
