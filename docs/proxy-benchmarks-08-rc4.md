# Kaien 0.8.0-rc.4 on four physical cores

13 December 2026 | NMA-3081 | controller 46dc644 | profile and harness 38cbefe

The compact controller passed every round. At 5,000 scheduled requests/s
it used **19.18 MiB PSS** and **34.00 CPU microseconds per verified reply**.
At 64 concurrent slots it served **135,854 verified requests/s**. Compared
with the exact RC.3 binary on the same pair, that is 68.0% less PSS, 5.6%
less CPU at 5k and 3.2% higher throughput. These are medians of three
rounds, with limited precision for small differences.

The 20 MiB goal applies to the fixed 1 KiB response at 5k. It is not a
limit on total resident memory. Median RSS just after that window was
21.21 MiB. Process-group PSS was 20.39 MiB on the mixed load and
25.125 MiB at saturation. Leave headroom for traffic, routes, certificates
and controller work.

| Round | PSS MiB at 5k | CPU us at 5k | Scheduled p99 ms at 5k | 64 slots req/s |
| --- | ---: | ---: | ---: | ---: |
| 1 | 19.178 | 34.00 | 0.343 | 134,927 |
| 2 | 19.220 | 33.87 | 0.351 | 135,854 |
| 3 | 19.007 | 34.13 | 0.347 | 136,556 |

## Matched comparison

| Median | RC.3 | RC.4 compact | nginx 1.26.3 |
| --- | ---: | ---: | ---: |
| Fixed PSS MiB at 5k | 59.87 | 19.18 | 11.78 |
| Fixed CPU us at 5k | 36.00 | 34.00 | 37.07 |
| Fixed scheduled p99 ms at 5k | 0.348 | 0.347 | 0.391 |
| Fixed req/s at 64 slots | 131,633 | 135,854 | 145,445 |
| Peak req/s per CPU core consumed | 33,388 | 34,575 | 36,822 |
| Peak CPU us per reply | 29.95 | 28.92 | 27.16 |
| Peak-load PSS MiB | 71.20 | 25.125 | 14.55 |
| Held-out mix CPU us at 5k | 85.20 | 85.07 | 85.60 |
| Held-out mix p99 ms at 5k | 1.343 | 1.328 | 1.413 |
| Fresh TLS CPU us at 500/s | 397.33 | 398.67 | 442.67 |
| Fresh TLS p99 ms at 500/s | 1.948 | 1.956 | 2.033 |

Kaien used 8.3% less CPU than nginx at 5k. It trailed nginx by 6.6%
at saturation. nginx still used less memory. Fresh TLS cost was 0.34%
higher than RC.3. The controls include the entire Kaien controller
or the nginx master and workers, excluding Docker, origin and client.

## How to reproduce

Follow the [lab instructions](../scripts/benchmarks/proxy/gap/README.md#rc4-full-controller-memory-run).
This is an opt-in Linux x86_64 build with vendored OpenSSL 3.6.3, ThinLTO,
disjoint profile-guided training, packed relative relocations and
4,005 training-derived function names in the link order. The size
profile applies to controller, storage and CLI packages. There are four
work-stealing Pingora workers, pinned individually, with 128 configured
keepalive slots, the fast HTTP/1 relay on and no explicit idle timeout.
The launcher disables transparent huge pages for this process before
exec. The host policy stays unchanged. Debian mimalloc 3.0.1 is preloaded
with its defaults. The portable build does not enable this profile.

The regular controller also avoids building the interactive command tree
on bare start and limits default Linux controller threads to two. The
fast path uses 4 KiB TLS read-ahead, keeps write coalescing, shares
synchronous header processing and uses a plaintext socket in place of
a second transport connector. In separate post-window smaps snapshots,
median anonymous mapping PSS fell from 43.12 to 7.77 MiB and executable
mapping PSS from 16.05 to 10.69 MiB. Several changes contributed. These
figures describe mapping categories, not an isolated causal attribution.

Two dedicated OVHcloud BM-M1 machines in DE1 used matching Xeon E-2288G
CPUs and a private 10 Gbit/s link. The server reserved physical cores
0-3 for each proxy in turn and 4-7 for the same synthetic Docker origin.
The client verified HTTP/1.1 over TLS 1.3 without resumption, compression
or response caching. Each window started a fresh proxy, warmed it for
two seconds and measured 15 seconds. Order rotated across rounds.
Scheduled latency includes client backlog. The mixed workload used
70% JSON, 20% static files and 10% fresh connections. Training used
different paths, sizes and proportions. This experiment does not
establish HTTP/2 performance, a long-lived memory ceiling or deployment speed.

## Verification and rejected controls

The [36 matched windows](../scripts/benchmarks/proxy/ovh-rc4-2026-12-13/final/summary.json)
verified 19,960,162 timed replies and 2,601,216 warmups across all three
servers. The [six unrestricted cold starts](../scripts/benchmarks/proxy/ovh-rc4-2026-12-13/final-burst/summary.json)
verified a further 180,000 timed and 60,000 warmup replies on RC.4.
The unrestricted fixed warmups opened 14, 14 and 18 TCP connections.
No misses, errors or rejected windows occurred in either final series.
There were 69 late timed dispatches and 14 late warmup dispatches.
All completed and counted toward latency.

The archive retains the earlier rejected system OpenSSL comparison
(`matched`). One nginx mixed window encountered 10 permission failures
when spilling responses under a private parent directory. Six warmup
and four timed bodies failed validation. Isolating the nginx spool while
keeping buffering unchanged fixed the fixture. The clean system OpenSSL
rerun (`compact`) met the numerical goals, but fresh TLS cost 444 us
versus 400 us on its RC.3 control. The final build retained vendored TLS.
No results were pooled across builds. The [raw evidence](../scripts/benchmarks/proxy/ovh-rc4-2026-12-13/environment.json)
records artifact hashes and teardown. Both test hosts, the subnet and
network were deleted. The original six instance and two network identities
were restored, with zero used instances, cores, networks and subnets
in DE1. The local binary remains unsigned and unpublished.

From scripts/benchmarks/proxy, replay offline with Python 3.11 or newer.

```sh
python3 -B -m unittest test_rc4_evidence gap.test_goal
python3 -B -m gap.goal ovh-rc4-2026-12-13/final
```
