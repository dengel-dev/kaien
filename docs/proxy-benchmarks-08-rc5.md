# Kaien 0.8.0-rc.5 on four physical cores

13 December 2026 | NMA-3081 | controller 602b041 | archived RC.4 46dc644

The opt-in controller closed the [previous 6.6% throughput gap](proxy-benchmarks-08-rc4.md)
on this pair. It served **146,839** and **147,344 verified replies/s**
in two three-round comparisons. That is 2.06% and 1.87% above the matched
nginx medians. At 5,000 scheduled requests/s the controller used
4.2% and 6.1% less CPU per request than RC.4 and stayed below 20 MiB
PSS in all six fixed-load windows. nginx still used less memory and
had lower p99 latency at saturation. One separate unrestricted mixed
window missed 67 scheduled starts. The cause remains open.

## Matched trials

Each group reports medians of three trials. The repeat used identical
binaries on the same pair. Small margins may change on another machine.
No samples from earlier builds or tuning screens enter these comparisons.

| Median | RC.4 | RC.5 | nginx | Repeat RC.4 | Repeat RC.5 | Repeat nginx |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 KiB req/s at 64 slots | 134,235 | 146,839 | 143,881 | 134,452 | 147,344 | 144,638 |
| Req/s per CPU core consumed at 64 slots | 34,128 | 37,736 | 36,451 | 34,212 | 37,911 | 36,637 |
| CPU us/reply at 64 slots | 29.30 | 26.50 | 27.43 | 29.23 | 26.38 | 27.29 |
| PSS MiB at 64 slots | 25.15 | 24.22 | 14.87 | 25.36 | 24.34 | 15.10 |
| p99 us at 64 slots | 970 | 979 | 898 | 965 | 982 | 901 |
| Fixed CPU us/reply at 5k | 34.53 | 33.07 | 36.00 | 35.07 | 32.93 | 35.87 |
| Fixed PSS MiB at 5k | 19.19 | 18.92 | 12.05 | 19.31 | 18.92 | 11.99 |
| Fixed scheduled p99 us at 5k | 368 | 361 | 383 | 365 | 363 | 384 |
| Mixed CPU us/reply at 5k | 84.53 | 82.67 | 84.93 | 84.00 | 82.80 | 85.47 |
| Mixed PSS MiB at 5k | 20.37 | 19.97 | 12.16 | 20.32 | 20.01 | 12.18 |
| Mixed scheduled p99 us at 5k | 1,390 | 1,373 | 1,486 | 1,396 | 1,400 | 1,478 |
| Fresh TLS CPU us/reply at 500/s | 398.67 | 404.00 | 461.33 | 401.33 | 392.00 | 454.67 |
| Fresh TLS scheduled p99 us at 500/s | 1,973 | 2,001 | 2,129 | 1,975 | 1,991 | 2,111 |

| Round | RC.4 req/s | RC.5 req/s | nginx req/s | RC.5 vs nginx | RC.5 MiB at 5k | RC.5 CPU us at 5k |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| First 1 | 134,235 | 146,839 | 146,632 | +0.14% | 18.60 | 32.80 |
| First 2 | 135,167 | 147,921 | 143,192 | +3.30% | 18.92 | 33.07 |
| First 3 | 133,963 | 146,441 | 143,881 | +1.78% | 19.15 | 33.73 |
| Repeat 1 | 134,452 | 148,485 | 142,445 | +4.24% | 18.92 | 32.93 |
| Repeat 2 | 134,215 | 147,344 | 144,638 | +1.87% | 18.97 | 32.13 |
| Repeat 3 | 134,689 | 146,848 | 144,638 | +1.53% | 18.90 | 33.60 |

RC.5 matched or exceeded nginx in 6 of six saturation windows.
[First comparison](../scripts/benchmarks/proxy/ovh-rc5-2026-12-13/final/parity.json) and
[repeat](../scripts/benchmarks/proxy/ovh-rc5-2026-12-13/repeat/parity.json) each compare unrounded medians
against nginx and the archived RC.4. Every round also had to retain
120,000 req/s at saturation and stay within 40 CPU us/reply, 20 MiB
PSS and 600 us scheduled p99 at 5k. PSS covers the full process group
at the end of each window. It includes the controller for Kaien and
the master and workers for nginx. It excludes the origin, client and
Docker. A separate post-window sample showed 20.95 MiB median RSS
for RC.5 at 5k in the first comparison. Budget separately for RSS,
peak traffic and other controller work. Fresh TLS CPU cost against
RC.4 moved in opposite directions between runs. There is no consistent
improvement on that workload.

## How to reproduce

Use the [dedicated lab procedure](../scripts/benchmarks/proxy/gap/README.md#rc5-matched-nginx-acceptance)
on two OVHcloud DE1 BM-M1 servers with Xeon E-2288G CPUs and a private
10 Gbit/s link. The server used physical cores 0-3 for each proxy in
turn and 4-7 for the common Docker origin. A separate client validated
the response bodies over HTTP/1.1 and TLS 1.3. No cache, compression
or TLS resumption. Each window started a fresh proxy, warmed for two
seconds and measured for 15 seconds. The driver rotated order by trial.

The 64-slot closed loop measured saturation. Scheduled loads included
queueing in latency and used 32 workers with at most eight reusable
connections, retaining the RC.4 policy across all proxies. Fresh TLS
opened a connection per request. The held-out mix used 70% JSON, 20%
static assets and 10% fresh connections. Training used separate paths,
sizes and proportions. These tests cover neither HTTP/2 performance
nor long-lived controller memory.

The Linux x86-64-v3 build combines vendored OpenSSL 3.6.3, the compact
profile, RELR, disjoint PGO and a training-derived order of 3,956
symbols. It uses Debian mimalloc 3.0.1, base pages for this process,
four pinned work-stealing workers, 128 keepalive slots and the
[optional relay and write coalescing](proxy.md#coalescing-small-replies).
The portable build keeps those options off by default. The relay
reduces header copying, avoids an extra plaintext buffer and defers
the first disconnect check while reading the origin header. Small
HTTP/1 writes can share a TLS record. The controller skips the inactive
compression filter and scans fewer headers. The combined result does
not isolate each change's effect.

## Controls and verification

The intermediate [direct transport build](../scripts/benchmarks/proxy/ovh-rc5-2026-12-13/paired/parity.json)
at ee418f2 reached 144,302 req/s, still 0.61% behind its nginx control.
We kept work stealing and coalescing after the [short screen](../scripts/benchmarks/proxy/ovh-rc5-2026-12-13/filters/summary.json)
and tested the final build twice. All 72 scored windows passed, with
41,176,301 timed replies and 5,348,222 warmups across all proxies.
There were 130 late timed dispatches and 44 late warmup dispatches.
All completed and counted toward latency.

One of [six RC.5 unrestricted windows](../scripts/benchmarks/proxy/ovh-rc5-2026-12-13/final-burst/summary.json)
failed in the second mixed trial. The reusable connection limit was
off. The client queue filled and missed scheduled starts 23686-23752.
The proxy and origin both counted 29,933 valid replies from 30,000
scheduled. Maximum request time was 27.956 ms and maximum queue wait
was 19.796 ms. There were no late dispatches in that window. These
observations cannot locate the underlying stall. The [18 additional
unrestricted controls](../scripts/benchmarks/proxy/ovh-rc5-2026-12-13/unrestricted/summary.json) applied the
same six-second workloads to all three servers. All 540,000 timed
and 180,000 warmup replies passed. Keep the failed window in the
record and instrument per-stage timing before enabling this mode by
default.

[Hashes and cleanup](../scripts/benchmarks/proxy/ovh-rc5-2026-12-13/environment.json) cover the three candidate
builds. Both instances, the temporary subnet and private network were
deleted. The original six instance and two network identities matched.
DE1 reported zero used cores, instances, private networks and subnets.
The local candidate is unsigned and unpublished.

Replay all 177 windows from scripts/benchmarks/proxy with Python 3.11+.

```sh
python3 -B -m unittest test_rc5_evidence gap.test_parity
python3 -B -m gap.parity ovh-rc5-2026-12-13/final
python3 -B -m gap.parity ovh-rc5-2026-12-13/repeat
```
