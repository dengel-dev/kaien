# Kaien 0.8.0-rc.1 on two dedicated OVHcloud machines

[RC.2 controller and nginx results](proxy-benchmarks-08-rc2.md) include
independent PGO traffic and load scheduling controls.

13 December 2026 | NMA-3070 to NMA-3074 | Linux x86_64 | candidate 30d851b

The largest gain came from profile-guided optimization (PGO). In the
fresh four-core comparison, the portable build served 76,123 requests/s.
PGO served 100,378 (+31.9%) and used 25.8% less CPU per request. With
mimalloc as well, throughput reached 118,232 but memory more than doubled.
Keep the portable system-allocator build and four workers as defaults.
The PGO experiment trained on this same synthetic workload. It needs
a broader training and validation set before becoming a general default.

## Targets

No single build and worker setting reached every target. Rates are
medians over three windows. The two throughput goals apply to the
64-slot test. CPU, latency and memory goals apply to the 5,000/s test.

| Goal | Result |
| --- | --- |
| 120,000 verified requests/s | 121,690 with PGO at 12 workers, 126,426 with PGO and mimalloc at 12. Neither portable default nor four-core budget reached the goal. |
| 23,000 requests/s per core | 26,051 with PGO and 30,657 with PGO and mimalloc on four isolated physical cores. The 12-worker results were 14,954 and 16,612. |
| At most 40 us CPU/request | Missed. Best fresh result was 46.8 with PGO and mimalloc. |
| At most 0.6 ms p99 | Missed. The best Kaien fresh result was 1.400 ms. |
| At most 20 MiB PSS | Fresh portable and PGO builds passed at 17.07 and 15.24 MiB. The mixed-order portable median was 22.45 MiB. |
| Zero incorrect responses | 151,843,243 verified responses in 174 timed windows. Zero missed starts, response failures or rejected windows. |

## Comparing the four proxies

Each proxy had the same four physical cores. The synthetic origin had
the other four. Sibling threads were excluded from both process masks.
These results use different placement from the [prior run](proxy-benchmarks.md).
The previous ranking and memory numbers cannot be carried across.

| Proxy | 64 slots req/s | CPU us/req at 64 | CPU us/req at 5k | p99 ms at 5k | PSS MiB at 5k |
| --- | ---: | ---: | ---: | ---: | ---: |
| Kaien portable | 76,644 | 51.48 | 64.80 | 1.424 | 22.45 |
| Caddy | 48,806 | 79.91 | 98.53 | 0.633 | 57.12 |
| Traefik | 67,719 | 57.80 | 83.87 | 1.419 | 140.40 |
| nginx | 168,327 | 21.66 | 35.33 | 1.420 | 14.84 |

nginx led throughput, CPU and memory. Caddy led scheduled p99. Kaien
used 34% less scheduled CPU per response than Caddy and 23% less than
Traefik. These are ingress measurements. They do not compare whole
deployment systems, HTTP/2 performance or maximum sustainable capacity.

## Serving an immutable public PNG

Each row used 1,500 requests/s and the same 63,716-byte image. The
client checked every byte. Only the last two rows enable caching.
The nginx cache used a fresh tmpfs directory and the Kaien cache used
one exact allowlisted path. Both warm caches eliminated origin traffic.

| Proxy | CPU us/request | p99 ms | Timed origin calls |
| --- | ---: | ---: | ---: |
| Kaien | 151.11 | 1.766 | 67,500 |
| Caddy | 186.22 | 1.777 | 67,500 |
| Traefik | 163.56 | 1.768 | 67,500 |
| nginx | 92.89 | 1.802 | 67,500 |
| Kaien warm | 72.00 | 1.660 | 0 |
| nginx warm | 71.11 | 1.745 | 0 |

Kaien saved 52.4% of its CPU per PNG after warmup. The fixture has one
variant and asset. It gives no hit-rate prediction for a real catalogue.

## Worker placement

The process and origin shared the host in this series. Pinned mode
assigns each worker to one logical CPU, one per physical core first.
Normal mode lets the OS schedule all threads. The PGO columns are from
a follow-up with normal placement. Dashes denote unmeasured cases.

| Workers | Standard req/s | Pinned req/s | Pinned CPU us/req | PGO req/s | PGO + mimalloc req/s |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 2 | 40,285 | 40,707 | 48.82 | - | - |
| 4 | 67,567 | 69,903 | 56.63 | 84,860 | 96,115 |
| 6 | 85,801 | 90,754 | 64.49 | 104,476 | 115,933 |
| 8 | 98,079 | 99,698 | 74.15 | 116,093 | 123,817 |
| 12 | 105,560 | 106,264 | 85.51 | 121,690 | 126,426 |
| 16 | 104,115 | 105,801 | 89.82 | - | - |

With 12 workers, PGO used 8.14 CPU cores and 29.60 MiB PSS. PGO plus
mimalloc used 7.62 cores and 74.38 MiB. These are dedicated ingress
experiments. An application on the same host needs CPU headroom.

## Release build experiments

The normal build uses ThinLTO and one code generation unit. The builds
suite varied one dimension at a time, keeping release symbols for
profiling and rotating order. All rows have the four-core budget.

| Configuration | Req/s at 64 | CPU us/req at 64 | CPU us/req at 5k | PSS MiB at 5k |
| --- | ---: | ---: | ---: | ---: |
| 0.7.6-rc.1 | 74,733 | 52.67 | 65.73 | 21.82 |
| 0.8.0-rc.1 | 76,647 | 51.36 | 65.73 | 22.55 |
| Full LTO | 79,426 | 49.52 | 61.20 | 22.61 |
| 16 codegen units | 73,120 | 54.01 | 67.87 | 23.96 |
| Native CPU | 76,910 | 51.27 | 64.80 | 22.21 |
| LLVM PGO | 100,099 | 38.47 | 49.73 | 22.88 |
| jemalloc | 82,817 | 47.96 | 64.27 | 51.66 |
| mimalloc | 86,893 | 45.57 | 62.67 | 46.40 |

After observing order-dependent resident memory and the PGO improvement,
we ran a separate follow-up. Each workload started its own process
before warmup. This also isolated the effect of combining two changes.

| Fresh process | Req/s at 64 | CPU us/req at 64 | CPU us/req at 5k | p99 ms at 5k | PSS MiB at 5k |
| --- | ---: | ---: | ---: | ---: | ---: |
| 0.7.6-rc.1 | 74,862 | 52.68 | 64.40 | 1.423 | 15.78 |
| 0.8.0-rc.1 | 76,123 | 51.75 | 65.33 | 1.420 | 17.07 |
| PGO | 100,378 | 38.39 | 49.87 | 1.406 | 15.24 |
| PGO + mimalloc | 118,232 | 32.62 | 46.80 | 1.400 | 31.56 |

Portable-to-portable throughput improved 1.7% in the fresh comparison.
Scheduled CPU increased slightly. The small differences do not establish
a general speedup. The experiment does not isolate routing, metrics or
allocation changes individually. A single host and path also miss the
benefit of indexing a large routing table.

## Method and evidence

- OVHcloud DE1. Two dedicated Xeon E-2288G hosts with 8 physical cores,
  16 threads, 64 GB, performance governor, Turbo and private 10 Gbit/s links.
  Debian 13, Linux 6.12.100, Rust 1.100.0. Caddy 2.11.9, Traefik 3.8.0,
  nginx 1.26.3, Pingora 0.9.1. The previous binary was rebuilt from
  7eab6df. All tested proxy examples use the actual Linux proxy.
- TLS 1.3, HTTP/1.1 and a 1 KiB response except for the PNG. Three
  15-second windows per case, each after a separate three-second
  warmup. Closed-loop load kept 64 slots busy. Scheduled load used
  32 slots and includes queueing in latency. CPU includes process-group
  user and kernel time per verified response. PSS is the group's
  proportional set size at the end of the window. Origin CPU is separate.
- A 30-window rehearsal, training and CPU profiles were excluded.
  The three perf runs captured 19,754 samples. About a quarter of
  leaf samples were kernel work and 11-13% unresolved. Allocation and
  freeing were prominent named functions. This is sampled attribution,
  insufficient to assign the entire gap to one code path.
- [Reproduction and checks](../scripts/benchmarks/proxy/README.md).
  The full controller, deploy pipeline and HTTP/2 were outside the
  throughput tests. Real proxy HTTPS tests verified both HTTP versions.
  Synthetic training and same-route evaluation favor PGO. Validate it
  independently on the intended traffic before choosing that build.

[Raw measurements, profiles and manifests](../scripts/benchmarks/proxy/ovh-08-2026-12-13/)
include the rehearsal separately. Run the following in scripts/benchmarks/proxy.

```sh
python3 -B -m unittest discover
for suite in main builds followup; do
    python3 -B campaign.py --report "ovh-08-2026-12-13/$suite"
done
gzip -dc ovh-08-2026-12-13/rc4/cpu.folded.gz > /tmp/kaien-rc4.folded
python3 -B flame.py /tmp/kaien-rc4.folded "Kaien 0.8 four workers" /tmp/kaien-rc4.svg
```
