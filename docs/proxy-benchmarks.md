# Kaien proxy benchmark on two dedicated machines

See the [0.8 follow-up](proxy-benchmarks-08.md) for equal CPU budgets and cached PNG comparisons.

13 December 2026 | Germany | Kaien 0.7.6-rc.1 | NMA-3066

Kaien's Pingora proxy used the least memory across both 1 KiB request
rates. nginx used the least CPU. Traefik had the lowest p99 at both rates.
At 5,000 requests/s, Pingora led the four baseline configurations at p95
and trailed Caddy and Traefik at p99.

## Proxy comparison

The client verified **10,800,000 of 10,800,000** scheduled responses over
120 windows. All windows passed the acceptance checks. Each table entry
is the median of ten 30-second trials. Brackets give the minimum and
maximum window p95. Latency includes waiting on the client from the
scheduled start. CPU is process-group CPU time per verified request,
including the nginx master and workers. Memory is process-group
proportional set size at the end of each window. It excludes the OS,
origin, Docker, the Kaien controller and other application services.

| Requests/s | Proxy | CPU (us/request) | PSS (MiB) | p95 (ms) [range] | p99 (ms) |
| ---: | --- | ---: | ---: | --- | ---: |
| 1,000 | Kaien / Pingora | 148.8 | 15.44 | 1.839 [1.823-1.897] | 1.933 |
| 1,000 | Caddy | 186.2 | 58.76 | 1.700 [1.671-1.721] | 1.832 |
| 1,000 | Traefik | 159.3 | 127.15 | 1.660 [1.635-1.670] | 1.770 |
| 1,000 | nginx | 57.0 | 29.10 | 1.663 [1.641-1.707] | 1.814 |
| 5,000 | Kaien / Pingora | 60.2 | 15.92 | 0.430 [0.396-0.467] | 1.044 |
| 5,000 | Caddy | 116.9 | 58.70 | 0.494 [0.490-0.496] | 0.600 |
| 5,000 | Traefik | 93.6 | 131.03 | 0.447 [0.444-0.449] | 0.509 |
| 5,000 | nginx | 37.2 | 30.23 | 1.101 [0.999-1.167] | 1.392 |

At 5,000 requests/s the Pingora configuration used about 49% less CPU
per request than Caddy and 36% less than Traefik. It used about 62% more
than nginx. Its memory was 73%, 88% and 47% lower respectively. Compare
within a rate. The lower latencies at higher load include effects of
client scheduling and the network. The experiment does not isolate
their causes. Pingora and Traefik's p95 ranges overlap.

## Worker and upstream settings

At 5,000 requests/s, changing only the number of Pingora workers from
four to 16 moved median p95 from 0.430 to 0.420 ms and p99 from 1.044
to 0.952 ms. Median PSS increased from 15.92 to 17.18 MiB, and CPU
increased from 60.2 to 60.8 us/request. Four workers is still the default.

The origin counted 50 new TCP sockets for the 1.5 million timed requests
at 5,000 requests/s with the 128-entry pool. With a one-entry pool, it
counted 14,305 new sockets. Median CPU time per request changed by less
than 1%. Counts exclude warmup. Keepalive scope differs across proxies,
including per-worker pools in nginx.

## PNG delivery

The same client checked the complete 63,716-byte Dengel logo on every
response. All 500,000 requests passed across 50 ten-second windows. The
first four configurations forwarded every request. The fifth used the same
Pingora binary with only the exact asset added to the allowlist. That
configuration served 100,000 timed hits with zero origin requests after
warmup. The comparison measures Kaien's own cache benefit. The other
proxies did not have caches enabled.

| Requests/s | Proxy | CPU (us/request) | PSS (MiB) | p95 (ms) | p99 (ms) |
| ---: | --- | ---: | ---: | ---: | ---: |
| 500 | Kaien / Pingora | 220.0 | 14.87 | 1.782 | 1.949 |
| 500 | Caddy | 240.0 | 55.09 | 1.750 | 1.899 |
| 500 | Traefik | 216.0 | 126.22 | 1.704 | 1.818 |
| 500 | nginx | 86.0 | 26.96 | 1.735 | 1.885 |
| 500 | Kaien / warm cache | 122.0 | 13.49 | 1.714 | 1.784 |
| 1,500 | Kaien / Pingora | 153.3 | 14.90 | 1.663 | 1.769 |
| 1,500 | Caddy | 205.3 | 57.16 | 1.654 | 1.746 |
| 1,500 | Traefik | 178.0 | 126.27 | 1.637 | 1.723 |
| 1,500 | nginx | 98.7 | 28.43 | 1.672 | 1.808 |
| 1,500 | Kaien / warm cache | 76.7 | 13.49 | 1.488 | 1.598 |

At 1,500 requests/s, the warm cache cut Pingora CPU per request by 50%
and median p95 by 10.5%. The fixture repeats a single public immutable
asset with eligible request headers. A varied catalogue, cold cache,
authenticated traffic, browser-specific headers, other file sizes and
different networks can change both eligibility and performance.

## Scheduled stress test

The 32-slot client verified all 8,391,630 requests it started. It missed
8,370 scheduled starts, and 17 of 36 windows failed the acceptance gate.
These were client-side missed starts, with zero observed byte, status or
transport failures. Backpressure can be caused by either side of the
connection. Every rate had at least one rejected window, so this test
cannot rank sustained capacity.

| Target requests/s | Scheduled | Missed starts | Rejected windows |
| ---: | ---: | ---: | ---: |
| 10,000 | 1,200,000 | 796 | 3 of 12 |
| 20,000 | 2,400,000 | 672 | 3 of 12 |
| 40,000 | 4,800,000 | 6,902 | 11 of 12 |

## Throughput at fixed concurrency

A separate closed-loop client kept 64 request slots busy and allowed
12 client CPUs. There were four rounds, each with a three-second warmup
and 15 timed seconds per proxy. All 23,668,433 responses passed and the
origin count matched. These results measure achieved rates at the given
concurrency. There was no search for maximum capacity. Closed-loop latency
starts with the request, while the scheduled tests include client backlog.

| Proxy | Verified requests/s [range] | CPU cores used | CPU (us/request) | PSS (MiB) | p99 (ms) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Kaien / Pingora (4 workers) | 70,058 [69,740-70,648] | 3.96 | 56.45 | 21.50 | 1.450 |
| Caddy | 75,536 [75,514-75,795] | 10.71 | 141.55 | 71.24 | 2.714 |
| Traefik | 93,905 [93,659-94,176] | 9.41 | 100.27 | 156.00 | 2.241 |
| nginx | 154,772 [154,734-155,025] | 6.71 | 43.31 | 33.63 | 1.311 |

nginx led on throughput and CPU efficiency in this run. Four-worker
Pingora had the smallest process footprint, used nearly four CPU cores
and returned fewer requests per second than all three competitors.
Each used the same server. Worker counts and CPU consumption differed.

A second closed-loop test alternated only Pingora's worker setting. With
automatic sizing, Kaien selected all 16 logical CPUs. Across four windows
per setting, median throughput increased by 52.5%, from 70,168 to 107,004
requests/s. This consumed more CPU and memory. It also raised p99 slightly.
The 16-worker test ran separately from the four-way comparison.

| Workers | Requests/s | CPU cores used | CPU (us/request) | PSS (MiB) | p99 (ms) |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 4 | 70,168 | 3.96 | 56.41 | 21.91 | 1.451 |
| 16 | 107,004 | 9.10 | 84.98 | 36.65 | 1.508 |

The difference matters for deployment hosts that also run customer
workloads. These data support testing auto sizing for high concurrency on
dedicated ingress hosts. They give no evidence that allocating every
logical CPU improves a shared application's end-to-end performance.

## Deployment drill

On the isolated server after the proxy experiments, Kaien deployed one
synthetic HTTP application and then ten successive revisions with
distinct image IDs. It used Docker 26.1.5, prebuilt scratch images and a
loopback registry. Image publication preceded timing. Each update
requested a deploy from the admin API, checked an exact per-release marker
over certificate-verified HTTPS and checked the successful deployment
ID against the running image. Five consecutive exact responses counted
as stable. The initial deployment was verified in 1.469 s and is excluded
from the ten-update summary.

| Update milestone | Median (s) | Range (s) |
| --- | ---: | ---: |
| First correct HTTPS response | 1.263 | 1.261-1.316 |
| Five consecutive correct responses | 1.474 | 1.471-1.526 |
| Stable responses and terminal success | 6.474 | 6.467-6.628 |

Across 1,246 update probes, every result was the prior or new release
in sequence. Sampling was approximately every 50 ms, so this cannot prove
continuous availability between probes. The timing excludes source builds,
Railpack, registry publication and transfer from a remote registry. Only
Kaien participated in this drill.

## Reproduction and evidence

[Raw results](../scripts/benchmarks/proxy/ovh-2026-12-13/) include the
manifests, generated configs, window data and deployment records. See the
[runner instructions](../scripts/benchmarks/proxy/README.md) and
[proxy settings](proxy.md). The probe used HTTP/1.1 over TLS 1.3, a private
link, the same certificate and one Go origin local to the proxy. The
origin counted both HTTP requests and new sockets. The benchmark names
and machine fingerprints in the archive do not grant access to any host.

* Two OVHcloud bm-m1 physical hosts in DE1 ran Debian 13 on Linux
  6.12.100+deb13-amd64. Each had one Xeon E-2288G with eight physical
  cores, 16 logical CPUs and 64 GB RAM. Both reported no hypervisor.
  Both used the performance governor with Turbo enabled, reported 95 W
  and 112 W package limits and negotiated 10 Gbit/s links. Link speed
  alone does not establish available bandwidth.
* The Kaien release binary came from ecad2a8, compiled with Rust 1.100.0
  and locked dependencies. Pingora 0.9.1 used a 30-second idle timeout.
  Other proxies were Caddy 2.11.9, Traefik 3.8.0 and nginx 1.26.3.
  The baseline used the ecad2a8 runner. PNG and stress extensions are
  in 5875e99. Go probes used Go 1.27.0, linux/amd64, CGO disabled and
  -trimpath. Manifests include executable hashes. Hosts are consistently
  pseudonymized across profiles.
* The first pass encountered Debian package updates and disk trimming.
  Three of its first 62 windows failed the host CPU threshold. The whole
  attempt is preserved under interrupted and excluded from every table.
  The client indexing and trim timers were stopped for the replacement
  run. Both machines retained the same running kernel. The second pass
  ran from 11:11:43 to 12:17:35 UTC on 13 December 2026.
* The four-proxy trial and later two-profile worker trial are separate.
  The extra images and stress runs used the same proxy binaries. The
  stress section reports all missed starts including rejected windows.

These measurements cover synthetic workloads on one pair of machines.
They do not measure production applications, HTTP/2 performance, a CDN,
cold installation, or end-to-end comparisons with hosted platforms.
