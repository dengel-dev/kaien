# Operating the Linux proxy

[RC.5 matched nginx results](proxy-benchmarks-08-rc5.md) cover the
optional TLS write coalescing mode and x86-64-v3 build.

[RC.4 memory and throughput results](proxy-benchmarks-08-rc4.md) describe
the optional compact Linux build. The Linux controller uses up to two
Tokio workers by default. Set TOKIO_WORKER_THREADS to override this.
Pingora's workers are configured separately.

[RC.3 performance results](proxy-benchmarks-08-rc3.md) cover the single-task relay,
worker placement and cold starts.

[RC.2 controller and nginx results](proxy-benchmarks-08-rc2.md) include
independent PGO traffic and load scheduling controls.

Pingora reads these environment settings at Kaien startup. Invalid settings
fail startup. Apply changes only in a planned restart with the old values
available for recovery.

| Setting | Default | Accepted values |
| --- | --- | --- |
| KAIEN_PROXY_WORKERS | 4 | 1-64 or auto, using available parallelism at startup clamped to 1-64 |
| KAIEN_PROXY_WORK_STEALING | 1 | 1 for the standard runtime, 0 for parallel listener tasks and non-stealing workers |
| KAIEN_PROXY_FAST_HTTP1 | 0 | 1 enables the experimental streaming relay for eligible TLS HTTP/1.1 GETs |
| KAIEN_PROXY_COALESCE | 0 | 1 groups small HTTP/1 writes before TLS encryption, requires KAIEN_PROXY_FAST_HTTP1=1 |
| KAIEN_PROXY_KEEPALIVE_POOL | 128 | 1-65536 idle upstream connections in the Pingora pool |
| KAIEN_PROXY_IDLE_SECS | unset | 1-3600 seconds, otherwise the library policy |
| KAIEN_PROXY_CACHE_ASSETS | empty | Up to 64 comma-separated exact public host/path names |
| KAIEN_PROXY_CACHE_MANIFEST | empty | One approved host and absolute Vite manifest path separated by = |
| KAIEN_PROXY_CACHE_WARM | 0 | 0 (off), 1 (no encoding header), gzip or br |

## Choosing a worker count

Start with four proxy workers, the default. For workloads close to the
[48,000 requests/s TLS trial](https://kaien.dev/benchmarks/ovh#workers),
try `KAIEN_PROXY_WORKERS=5` in staging if you have spare CPU. Compare it
with four at the same offered load before changing a running service.

On an eight-core Xeon E-2288G serving 1 KiB replies over 128 persistent
connections, five workers passed 20 of 20 six-second windows. Four passed
19 of 20. Both passed two five-minute runs. Across those long runs, five
reduced mean p95 latency from 641 to 360.5 microseconds but increased
controller CPU per valid reply from 78.67 to 89.90 microseconds. The
generator missed 33 scheduled starts with five workers across all matched
windows. These trials used an earlier build. Repeat them with the final
package before relying on this profile.

You can also compare `KAIEN_PROXY_WORKERS=auto` against four workers.
Check upstream reuse, actual origin connections, missed starts, tail
latency, CPU and memory together. The
[dedicated benchmark](../scripts/benchmarks/proxy/README.md) includes
worker-count, affinity and upstream pool comparisons. See the
[0.8 dedicated results](proxy-benchmarks-08.md) for measured tradeoffs
and the experimental PGO build.

## Route updates and upstream reuse

Each write builds a new route index and publishes it together with its cache
generation using arc-swap. Readers use a stable snapshot. Writes copy the
route table, so publish related changes together. The public Rust
`ProxyHandle.routes.read().await` returns an owned snapshot. Callers that
previously used the underlying lock directly must use the route update
methods. Metrics use per-thread counter shards summed at read time.

The experimental `KAIEN_PROXY_WORK_STEALING=0` setting also changes
the number of listener tasks per file descriptor from one to the worker
count. The authenticated system routes endpoint reports both values and
`active_request_shards`. This counter counts shards that handled at least
one request since startup. It does not measure current worker utilization.
Unset the setting and restart to restore the previous policy.

The plaintext upstream pool uses a distinct group per normalized host.
The destination socket remains part of the reuse key. Unchanged hosts
retain their groups across route table updates. Removing and re-adding
a host gives it a new group.

## Draining a previous route

When Kaien switches an app to a new upstream, the proxy tracks requests
still using the old one. If the previous route is known and idle, cleanup
can start immediately. If it is unknown, Kaien waits five seconds. The
[Docker stop timeout](installation.md#docker-init-for-compatible-apps)
is a separate ten seconds for local containers.

If the old upstream is still in use after five seconds, Kaien logs
`Cleanup deferred` and waits in the background for up to one more hour.
A long stream or another route pointing to that upstream can keep it in
use. Before deferred removal Kaien rechecks the active container IDs and
server, including the agent identity for remote deployments.

The background task does not survive a controller restart. If it times
out, Kaien retains the old containers and logs a warning. After a restart
or a cleanup warning, compare the serving route and current container IDs
with the old revision before intervening.

## Single-task HTTP/1.1 relay

Set `KAIEN_PROXY_FAST_HTTP1=1` to let the same Pingora task drive the
origin and downstream for a bodyless HTTP/1.1 GET over TLS. The origin
still receives each request. Pingora parses the response and streams it
with downstream backpressure. Route selection, host and socket isolation,
forwarded headers and response metrics apply on both paths. This mode
does not retry a request after it starts writing to the upstream.

HTTP/2, upgrades, requests with body framing and unsupported header
combinations retain the regular Pingora path. A configured active asset
cache also keeps bodyless requests on the regular path. The relay uses
half of the per-worker upstream pool, rounded down, and requires at least
two pool slots. Its idle timeout defaults to 60 seconds when the setting
is absent. Workers check local idle sockets first, then try other workers
without waiting on their locks. Closed, expired or unexpectedly readable
idle streams are discarded. The normal pool keeps the remaining slots.

The authenticated system routes endpoint reports `fast_http1`,
`fast_http1_pool` and `fast_http1_requests`. The latter counts requests
that acquired a relay socket. Check errors and origin responses as well.
To roll back, unset the option and restart. Changes to process affinity,
allocator or PGO binary are independent deployment choices.

The relay may normalize HTTP field name capitalization. It preserves
duplicate values and the raw request target. The first idle probe waits
one timer tick (1 ms requested) before checking for downstream disconnects
while waiting on origin headers. The origin read starts immediately.
Body reads still check for disconnects without this delay.

### Coalescing small replies

With the relay enabled, set `KAIEN_PROXY_COALESCE=1` for the optional
TLS mode. It can group up to two writes totaling 1,280 bytes before
encryption. Flushes pass through. Larger responses and subsequent writes
bypass that buffer until the next flush. This applies to HTTP/1 on the
TLS listener, including requests handled by the regular proxy. HTTP/2
and cleartext do not use that writer. The shared TLS listener switches
to OpenSSL read-ahead and disables the redundant encrypted I/O buffers,
so test all protocols and long-lived streams for the expected workload.

Confirm the authenticated proxy metrics report both `fast_http1` and
`coalesce`. The latter reports configuration, not a per-request count.
Unset coalescing and restart to restore the previous TLS behavior.
Unset both options before restarting to return to the default proxy.

## Immutable assets

Enable this only for versioned assets that are public for every visitor.
For example, set `KAIEN_PROXY_CACHE_ASSETS=static.example.test/img/logo.abc123.png`.
The operator must own the policy for the whole URL. Do not select content
that depends on client address, geolocation, access policy or user identity.
Publish a new URL when bytes or visibility change. Remove the setting and
restart to clear all entries immediately.

The in-memory cache accepts exact HTTPS GETs to configured lowercase hosts
without ports or queries. Requests carrying authentication, cookies,
ranges, bodies or other unsupported headers go
upstream. This deliberately bypasses many browser requests. Cacheable
responses need status 200, a valid Date, known length from 1 to 262144
bytes and `Cache-Control: public, immutable, max-age=600` or another positive
max-age. The cache respects Age, caps lifetime at one hour and bypasses
unsupported fields, cookies, other cache directives and Vary fields beyond
Accept and Accept-Encoding. The httpdate dependency parses the HTTP Date
used for freshness. The cache stores at most 64 variants across all URLs. Exact
Accept and Accept-Encoding values are part of the key. Serve precompressed
Brotli or gzip responses from the origin with the appropriate Vary header.
Kaien does not recompress them. A changed route table invalidates the entire cache. Up to 16 MiB
of stored payloads and 2 MiB of concurrent fills are allowed, plus headers,
metadata and in-flight response buffers.

### Discovery and warmup

For a public Vite build, set
`KAIEN_PROXY_CACHE_MANIFEST=static.example.test=/srv/static/.vite/manifest.json`.
Publish the operator-approved manifest atomically before switching routes.
The limit is 512 KiB. Kaien selects fingerprinted static file names from
file, css and assets fields. The manifest and the manual list together
allow up to 64 distinct names. Nothing in that file selects a new host
or grants permission to read local asset bytes. On a route generation
change, discovery refreshes in the background. A failed refresh disables
discovered entries for that generation.

Set `KAIEN_PROXY_CACHE_WARM=br` to request Brotli variants on startup
and after route changes. Warmup checks the generation every second,
contacts only registered loopback upstreams and uses a two-second
timeout per request. It sends Accept */* without credentials, follows no
redirects and applies the same admission checks as a normal request.
A different Accept value or encoding list needs its own fill. A warmup
failure leaves the regular upstream path available.

Up to eight cache fills can run at once. Concurrent misses for the same
variant wait up to 100 ms before checking again and falling back to the
origin. A fresh entry can answer If-None-Match (one tag or *) or
If-Modified-Since with HTTP 304. If-None-Match takes precedence.
Unsupported conditions go to the origin.

## Inspecting a running instance

Use `kaien routes metrics`, the TUI Routes tab, Web Settings / Live routes,
MCP `kaien_list_routes` or authenticated `GET /api/system/routes`. The latter
two include a `proxy` object alongside the existing routes. On the macOS
stub `available` is false. An unavailable or unsampled metric gives no
evidence of a healthy proxy.

Counters are process-wide since startup, sampled independently. Calculate
reuse as change in upstream_reused divided by change in upstream_connections
over a window with nonzero acquisitions. Upstream connections counts all
acquisitions including reuse. Retries can acquire more than once.
Mean upstream header time runs from an established upstream connection
to final response headers. It excludes connection setup, downstream TLS
and body transfer. An empty sample is null. Proxy errors and 5xx responses
can overlap. Cache misses count eligible lookups with no matching fresh
entry. Bypasses count as neither hits nor misses. Metrics have no host,
request path, address or credential labels.

## Linux checks

Use a disposable Linux system with curl supporting HTTP/2. The acceptance
test opens loopback listeners and uses temporary synthetic certificates.

```sh
cargo test --locked -p kaien-proxy
cargo test --locked -p kaien-proxy --test image_delivery -- --ignored
KAIEN_PROXY_CACHE_ASSETS=images.test/assets/logo KAIEN_PROXY_WORKERS=auto \
  KAIEN_PROXY_IDLE_SECS=30 cargo test --locked -p kaien-proxy --test image_delivery -- --ignored
cargo clippy --locked -p kaien-proxy --all-targets -- -D warnings
```
