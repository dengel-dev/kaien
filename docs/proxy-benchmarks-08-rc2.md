# Kaien 0.8.0-rc.2 and nginx on two OVH bare-metal servers

13 December 2026 | NMA-3081 | Linux x86_64 | RC.1 7c75a40 | RC.2 4e66e89

**Train the controller executable itself.** Against the same Docker
application this raised throughput by 27.5% and reduced CPU per response
at 5k by 22.9% compared with using the standalone proxy profile. That
closed 58% of the CPU gap to nginx and 28% of the throughput gap in
the final experiment. Kaien throughput was still 35.8% below nginx and CPU per response
was 27.1% higher at 5k. Kaien used less CPU
and had lower p99 on the all-fresh TLS workload.

Hold 0.8 publication. Keep the system allocator, four standard workers
and the library idle policy. The controller-trained Linux binary is the
preferred candidate for further qualification. Automatic profile
generation would require a privileged two-host Docker lab during release.
The normal build remains portable and does not import a machine-local
profile. All figures below are medians of three trials on one pair.

## Full controller with a Docker application

The [final comparison](../scripts/benchmarks/proxy/ovh-3081-2026-12-13/full/summary.json)
changed the PGO training target while holding the runtime, worker count,
30-second upstream idle setting, origin and four-core budget constant.
The controller used a fresh database and the authenticated route reload
against a running container. The synthetic app served dynamic JSON and
assets. nginx proxied to the same container. Kaien's process measurements
include the control plane. Neither row includes Docker daemon or origin
CPU. This measures serving, excluding deployment and provisioning.

| Full trial | 64 slots req/s | req/s per CPU core | 5k CPU us/reply | 5k p99 ms | 5k PSS MiB |
| --- | ---: | ---: | ---: | ---: | ---: |
| Proxy-trained Kaien | 73,064 | 18,442 | 58.4 | 0.374 | 33.58 |
| Controller-trained Kaien | 93,162 | 23,646 | 45.0 | 0.371 | 24.72 |
| nginx 1.26.3 | 145,057 | 36,706 | 35.4 | 0.383 | 12.12 |

All 36 final windows passed, with 10,281,037 verified timed replies
and no warmup misses. Controller-trained Kaien met 23,000 req/s/core
and 0.600 ms p99. It missed 120,000 req/s by 26,838 and 40 us/reply
by 5.0 us. The 20 MiB proxy target passed in isolation and the whole
controller exceeded that budget by 4.72 MiB.

| Held-out request type | Kaien CPU us | nginx CPU us | Kaien p99 ms | nginx p99 ms |
| --- | ---: | ---: | ---: | ---: |
| Fixed 1 KiB, 5k/s | 45.0 | 35.4 | 0.371 | 0.383 |
| JSON, assets and fresh TLS, 5k/s | 98.0 | 85.0 | 1.392 | 1.499 |
| Fresh TCP and TLS, 500/s | 422.0 | 494.0 | 1.994 | 2.153 |

The [first Docker suite](../scripts/benchmarks/proxy/ovh-3081-2026-12-13/docker/summary.json)
also measured the untrained controller at 70,646 req/s and 61.4 us
at 5k. The proxy-trained controller reached 73,177 and 58.8 in that
suite. One proxy-trained mixed warmup missed 95 starts and that group
has no accepted median. The final suite is an additional experiment,
not a replacement for the first one.

## Isolating the proxy

[Fresh processes](../scripts/benchmarks/proxy/ovh-3081-2026-12-13/fresh/summary.json)
used a 30-second idle timeout and the same 1 KiB origin. The change to
lazy cache state and per-host pool groups alone gave only a small gain.
Profile-guided optimization (PGO) had the larger effect.

| Proxy | 64 slots req/s | 5k CPU us/reply | 5k p99 ms | 5k PSS MiB |
| --- | ---: | ---: | ---: | ---: |
| Portable RC.1 | 73,578 | 58.4 | 0.372 | 15.84 |
| Portable RC.2 | 74,448 | 57.6 | 0.372 | 15.86 |
| Proxy-trained RC.2 | 96,762 | 42.6 | 0.367 | 15.08 |
| nginx | 150,102 | 34.6 | 0.382 | 12.43 |

In the [idle and compiler comparison](../scripts/benchmarks/proxy/ovh-3081-2026-12-13/extra/summary.json),
leaving the idle timeout unset gave PGO 97,060 req/s, 24,692 per core,
41.6 us, 0.365 ms and 14.99 MiB. Portable RC.2 with this same policy
gave 75,022 req/s and 57.0 us. Fat LTO with PGO regressed to 79,130
req/s and 54.2 us. The nginx control was 153,020 req/s and 34.8 us.

The non-stealing scheduler plus mimalloc reached 110,995 req/s at peak
but used 40.13 MiB there and failed all three 5k warmups. The PGO build with the standard
allocator and scheduler passed the fresh trials. The one- and
two-worker sweep failed all six warmups. Do not select defaults from
successful peak windows alone.

[Mixed order](../scripts/benchmarks/proxy/ovh-3081-2026-12-13/mixed/summary.json)
used 3,076 Kaien routes, rotating runs with and without peak traffic
first. All 60 windows passed. At 5k fixed, PGO retained 23.23 MiB PSS.
Retained memory after previous loads deserves separate attention from
fresh-process memory. The held-out mix took 94.6 us versus 111.8 for
portable RC.2 and 83.6 for nginx. Only app.test received traffic.

## Where the latency went

The [pacing control](../scripts/benchmarks/proxy/ovh-3081-2026-12-13/clock/summary.json)
uses the same load client with two scheduling policies. Of 600,000
scheduled starts per policy, 70,706 were at least one 200 us interval
late with sleep and 11 with spin. Spin consumes an extra load-host
thread. Reported p99 includes backlog through body verification.

| Endpoint | Sleep p99 us | Spin p99 us | Spin request-only p99 us | Spin backlog p99 us |
| --- | ---: | ---: | ---: | ---: |
| Direct TLS origin | 1,356 | 339 | 253 | 99 |
| nginx | 1,033 | 383 | 308 | 96 |
| RC.1 | 773 | 375 | 295 | 95 |
| RC.2 | 857 | 374 | 292 | 94 |

RC.1 already clears the p99 threshold with precise scheduling. Credit
the measurement change for removing client delay. The direct TLS path
includes the handler and the network. Separate low-frequency ICMP
probes averaged 0.807 and 0.798 ms before and after the main series.
They do not estimate the latency of a hot TCP connection. Percentiles
are not additive. Small p99 differences need more hardware samples.

## Reproduction and limits

See the [procedure](../scripts/benchmarks/proxy/gap/README.md) and
[raw evidence](../scripts/benchmarks/proxy/ovh-3081-2026-12-13/).
Two matching OVH DE1 BM-M1 Xeon E-2288G hosts used a private 10 Gbit/s
link. The server used physical cores 0-3 for each proxy and 4-7 for
the application. Ten-second windows followed two-second warmups. All
HTTP/1.1 responses required TLS 1.3, expected status and exact bytes.

Across 261 performance windows, 84,406,917 timed responses were valid,
with zero timed errors or dropped starts and 70,838 late dispatches.
These totals include the timed portions of 21 windows rejected for
warmup misses. Of 16,451,792 warmup attempts, 2,355 were dropped
(770 fresh, 941 worker sweep, 644 Docker). No median is computed for
any group with a rejected trial. Two training and eight perf recording
windows are separate. A failed controller training preflight found a
wrong expected asset pattern before any load. The corrected probe has
a cross-language digest regression test.

Training used disjoint /learn paths, asset sizes and a different mix.
The proxy trained on 25,000 timed requests at 2,500/s. The instrumented
controller trained on 20,000 at 1,000/s, both plus warmup. The final
comparison changes both training target and training rate. Evaluation
used / and /v2 paths. Results do not cover HTTP/2, live tenant traffic,
registry downloads or an application deployment.

At 99 Hz, the portable peak profile recorded 4,304 samples, including
150 malloc and 96 cfree leaf samples. The fresh TLS profile had 237
samples, with hashing and key exchange among the top resolved leaves.
The held-out mix recorded 769 portable and 652 PGO samples. Unresolved
symbols remain. These counts guide further profiling and cannot by
themselves establish the speedup of a change.


## Cleanup

OVH accepted deletion of both hourly servers at 17:51:39 UTC. The
private subnet and network were deleted at 17:52:13 and 17:52:30.
Three consecutive inventory reads confirmed absence by 17:53:18.
An independent check confirmed the original six instance and two
network IDs and zero DE1 cores, instances, private networks and subnets
in use. See the [run record](../scripts/benchmarks/proxy/ovh-3081-2026-12-13/environment.json).
