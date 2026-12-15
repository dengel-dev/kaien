# Serving application images through Pingora

Kaien's Linux ingress negotiates HTTP/2 or HTTP/1.1 over TLS. The origin
app determines content and cache policy. The Docker daemon handles image
pulls separately. Optimizing ingress cannot speed up those pulls.

## Asset policy

For a public asset whose URL changes with the bytes, the app can set
`Cache-Control: public, max-age=31536000, immutable`. Keep previous
fingerprinted assets available during a rollout and rollback. For a stable
URL that can change on deploy, return an ETag and require revalidation
when freshness matters. For sensitive images, use `private, no-store`.
If the app selects a representation using `Accept`, send `Vary: Accept`.
See [MDN cache directives](https://developer.mozilla.org/en-US/docs/Web/HTTP/Reference/Headers/Cache-Control)
and [HTTP caching rules](https://www.rfc-editor.org/rfc/rfc9111.html#section-5.2.2.7).

The proxy does not introduce a shared response cache or override these
headers. A file extension cannot establish that an image is public.

## Routing measurements

13 December 2026, Debian 13 ARM64 guest with two vCPUs. The test compares
the old full scan with exact hash lookups for the request path and its
ancestors. Each table contains the given number of host routes plus one
path override. The request is for `app-0.test/assets/photos/cover.webp`.
Values are median nanoseconds per lookup across 11 alternating batches.
The test uses the same table in both arms. The shared physical host was
not dedicated to the benchmark.

| Host count | Scan (ns) | Direct lookup (ns) |
|---:|---:|---:|
| 1 | 42.6 | 44.0 |
| 10 | 111.2 | 64.6 |
| 100 | 625.4 | 63.7 |
| 1,000 | 6,156.8 | 47.3 |
| 10,000 | 79,842.1 | 53.1 |

The single-host difference is small and favors the scan in this run.
These timings exclude lock acquisition, TLS, upstream work and body
transfer. For keys longer than 4096 bytes or paths requiring more than
16 direct probes, the resolver can fall back to a scan to bound repeated
hashing. Route writers still use one canonical table and one write lock.

## Reproduce

Run from the checkout on Linux with curl built with HTTP/2 support.
The integration test starts Pingora on loopback and uses a temporary
certificate. It checks full PNG bytes, partial content, ETags, 304s,
cache headers, a private response, another host and a switch to an SVG
origin at the same URL with 1,000 extra host routes. It deliberately
connects to the proxy directly, bypassing browser and CDN caches.

```bash
cargo test --locked -p kaien-proxy
cargo test --locked -p kaien-proxy --test image_delivery -- --ignored --nocapture
cargo test --locked --release -p kaien-proxy --lib lookup_scaling -- --ignored --nocapture
```

For the recorded timings the routing module alone was compiled with
Rust 1.100.0 and `-O`, using the ipnet library from the debug test build.

```bash
rustc --test --edition=2021 -O \
  --extern ipnet="$(find target/debug -name 'libipnet*rlib' | head -1)" \
  crates/kaien-proxy/src/routing.rs -o target/lookup-scaling
target/lookup-scaling --ignored --nocapture
```
