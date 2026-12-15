# Kaien 0.8.0-rc.3 on four physical cores

13 December 2026 | NMA-3081 | Linux x86_64 | b2e74e7

**All three rounds met both targets.** The controller served a median
120,088 verified requests/s at 64 slots. At 5,000 scheduled requests/s
it used 32.27 CPU microseconds per verified response. No warmup or
timed requests were lost in the final 36 matched windows or six
additional unrestricted cold-start windows. The smallest throughput
margin was 68 requests/s (0.06%). Treat this as a pass on the measured
hardware, with very little headroom.

| Round | 64 slots req/s | CPU us/reply at 5k | p99 ms at 5k |
| --- | ---: | ---: | ---: |
| 1 | 120,068 | 33.33 | 0.337 |
| 2 | 120,668 | 32.13 | 0.328 |
| 3 | 120,088 | 32.27 | 0.329 |

## Matched full controllers and nginx

The [raw results](../scripts/benchmarks/proxy/ovh-rc3-2026-12-13/pinned/summary.json)
compare the archived RC.2 controller-trained binary, RC.3 and nginx
against the same running Docker application. Each proxy had CPUs 0-3
on a single eight-core Xeon E-2288G. The origin used physical cores
4-7. The second identical OVH BM-M1 machine drove verified HTTP/1.1
over TLS 1.3 across the private 10 Gbit/s link in DE1. No response
caching, compression or session resumption was enabled. Each process
started fresh and received a two-second warmup at the requested load
followed by 15 timed seconds. Trial order rotated across rounds.

| Median | RC.2 | RC.3 tuned | nginx 1.26.3 |
| --- | ---: | ---: | ---: |
| Fixed 1 KiB, req/s at 64 slots | 80,756 | 120,088 | 135,470 |
| Peak req/s per CPU core consumed | 20,580 | 30,651 | 35,028 |
| CPU us/reply at peak | 48.59 | 32.62 | 28.55 |
| Fixed 1 KiB, CPU us/reply at 5k | 43.20 | 32.27 | 35.47 |
| Scheduled p99 ms at 5k | 0.335 | 0.329 | 0.401 |
| Process PSS MiB at 5k | 24.48 | 59.19 | 12.12 |
| Held-out mix, CPU us/reply at 5k | 111.07 | 84.67 | 89.20 |
| Held-out mix, p99 ms at 5k | 1.427 | 1.341 | 1.472 |
| Fresh TLS, CPU us/reply at 500/s | 452.00 | 430.67 | 465.33 |
| Fresh TLS, p99 ms at 500/s | 1.868 | 1.861 | 2.012 |

RC.3 improved throughput by 48.7% and reduced CPU at 5k by 25.3%
against the same-run RC.2. It used 9.0% less CPU than nginx at 5k.
nginx retained the peak throughput lead, with Kaien 11.4% behind,
and used less CPU at saturation. Kaien includes its control plane.
Process-group measurements exclude the load host, Docker daemon
and origin. These are serving tests for one synthetic app. They do
not establish HTTP/2 performance, tenant mix or deployment speed.

## Configuration and tradeoffs

The successful configuration was the [controller-trained](../scripts/benchmarks/proxy/gap/train-controller.sh)
binary with ThinLTO, the system's mimalloc 3.0.1 preloaded into the
controller, `KAIEN_PROXY_FAST_HTTP1=1`, four work-stealing workers,
128 keepalive slots per worker and the idle override unset. We pinned
each Pingora worker to a separate core within the four-core mask.
The affinity assignment is an external lab step. The ordinary build
does not apply these settings automatically. Use the
[procedure](../scripts/benchmarks/proxy/gap/README.md) to reproduce them.

The 59.19 MiB full-controller PSS is 2.42 times RC.2's. It exceeds the
earlier 20 MiB proxy budget. This run did not measure standalone proxy
PSS. Keep this configuration opt-in. The system allocator had lower
memory use, but screening did not show a reliable 120k with it.

The relay streams eligible GETs in a single task. Idle connections
are partitioned by host group and destination socket. The first
candidate (8c375f3) only checked the worker's own pool. On a comparable
work-stealing peak trial there were 8,772 new origin connections.
Checking neighboring pools without blocking reduced this to 16 in
the first corresponding b2e74e7 trial. In the final three peak
windows only 46, 35 and 37 new origin connections were needed. All
eligible traffic is checked against the relay and application counters.

The unpinned confirmation reached 119,415 req/s and 32.33 us, below the
throughput goal. A separate placement screen informed the final pinned
configuration. Differences between runs include normal hardware noise
and window duration. The tests do not isolate the causal effect of each
setting. Both training passes used only /learn routes with disjoint
asset sizes and a different traffic mix. Evaluation used / and /v2.

## Cold starts and accounting

The original two-worker RC.2 control lost 568 of 40,000 warmup starts.
A limit of four callers waiting for a connection lost 715 of 40,000.
The transport could keep dialing after a caller received a socket.
Bounding the reusable open-loop transport to eight TCP connections
resolved this across one, two and four workers with zero losses in
180,000 warmup starts. Queue size and worker count stayed at 32 each.
Time spent waiting for a connection counts against client deadlines
and latency. Peak traffic still used 64 slots. The fresh TLS workload
still opened a separate connection for every request.

The unpinned RC.3 unrestricted control lost 98 starts in one warmup.
The final pinned build passed three unrestricted fixed and three
unrestricted mixed windows, including 60,000 warmup attempts and
180,000 timed replies. The unrestricted fixed warmups opened 23, 22
and 19 connections. A clean rerun cannot guarantee no future drops.

- Final matched suite across all three servers under test, 16,577,594
  timed replies and 2,191,776 warmup replies. Zero misses or errors.
  55 timed and 11 warmup starts were at least one interval late.
- Whole campaign including controls, 174 performance windows and
  60,754,288 valid timed replies. No timed failures. Nine windows
  had warmup losses totaling 1,381. The archive retains all nine and
  suppresses medians for their groups. The two 20,000-reply training
  windows are separate.

[Replayable archive](../scripts/benchmarks/proxy/ovh-rc3-2026-12-13/)
and [goal verdict](../scripts/benchmarks/proxy/ovh-rc3-2026-12-13/pinned/goal.json).
OVH returned an error on one deletion request. The server entered
DELETING and both servers disappeared. The temporary subnet and network
were removed. Three consecutive reads confirmed absence by 19:18:37 UTC.
An independent inventory comparison matched the original six instance
and two network IDs, with zero used DE1 instances, cores, private networks
or subnets.
