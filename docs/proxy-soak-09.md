# Linux controller connection bursts in 0.9.0

14 December 2026. The original 0.9.0 candidate lost scheduled starts
under mixed load. It verified every HTTP response it started. Counting
only those responses would conceal the failure.

## Diagnosis

We kept both rejected optimized runs (116 and 236 missed starts) and the
portable warmup failure (160 misses). These had client traces only.

On a new pair of OVHcloud BM-M1 servers in DE1 we reran the original
packaged controllers against the same Docker origin. Each machine had a
Xeon E-2288G. The controller had four physical cores, the origin had four
others, and the client ran on the second machine. Each scheduled window
used 32 client slots and a 32-entry arrival queue. The client offered 5,000
requests/s with 70% JSON, 20% static data and 10% fresh TLS connections.
There was no additional reusable connection cap. It checked the complete
response body and recorded connection assignment, first byte and completion.

The original portable binary reproduced the failure during a fresh start
(144 missed warmup starts) and 57.52 seconds into a separate five-minute
window (126 misses). At both overflows all 32 client slots were occupied.
22 and 17 respectively had been assigned a connection. None had received
a first byte. The host still acknowledged inbound TCP traffic while the
origin stopped receiving new requests.

At the cold failure three of four Pingora workers slept in Linux
`expand_files` while the fourth waited in `__wait_rcu_gp`. The two states
coincided over 34 consecutive samples at 1 ms intervals. In the sustained
failure a worker was in `expand_files` for 35 samples. Both unmodified
binaries grew from 64 to 128 descriptor slots in separate fresh runs.

Independent diagnostic controls paused one process for 40 ms on disposable
fixtures. With a paused proxy, 18 slots had connections and none had a first
byte. With a paused origin, all 32 had connections. A paused client showed a
40 ms dispatch delay. All three controls were rejected as expected. These
observations isolate shared file table growth on the reproduced failures.
The older client-only traces cannot establish a kernel cause on their own.

## Change and checks

Linux `kaien start` now duplicates a temporary file descriptor with
`F_DUPFD_CLOEXEC` before building the runtime. Closing both handles leaves
capacity for 1,024 slots on the test host. It does not reserve live sockets
or raise file limits. Lower limits use a smaller table or normal kernel
allocation. Heavier workloads can still trigger growth above the reservation.

The Linux regression checks repeated reservation, open descriptor counts
and capacities at soft limits of 64, 256 and 1,024. In the patched runs
both profiles started and ended with 1,024 slots. No monitored worker was
sampled in `expand_files` during these runs.

| Patched profile | Trial | Warmup verified | Timed verified | Misses | Late timed dispatches |
| --- | --- | ---: | ---: | ---: | ---: |
| Portable | 6 fresh starts | 60,000 | 60,000 | 0 | 1 |
| Optimized | 6 fresh starts | 60,000 | 60,000 | 0 | 3 |
| Portable | 300 s with observers | 10,000 | 1,500,000 | 0 | 41 |
| Optimized | 300 s with observers | 10,000 | 1,500,000 | 0 | 25 |
| Portable | 300 s without extra observers | 10,000 | 1,500,000 | 0 | 43 |
| Optimized | 300 s without extra observers | 10,000 | 1,500,000 | 0 | 43 |

The unmodified nginx control passed 1,500,000 timed and 10,000 warmup
requests. The 16 patched windows together had zero misses and zero invalid
responses. There were 15 late warmup dispatches and 156 late timed dispatches,
all included. The finite run establishes the stated workload only.

## Recheck

Follow the [isolated proxy fixture instructions](../scripts/benchmarks/proxy/gap/README.md#release-comparisons-and-unrestricted-diagnostics).
Use the extracted controller files under the fixture names `kaien-09`
and `kaien-09-v3`. Preserve the probe digest, 2 s warmup, rate, queue,
TLS settings, workload proportions and CPU partition.

```sh
run_trial soak-nginx 300 1 control
run_trial soak-09-portable 300 1 portable
run_trial soak-09 300 1 optimized
```

Check both phases of every row. Reject missing arrivals, incorrect traffic
counts, invalid or partial responses, or incomplete traces. Compare
`FDSize` in the controller's Linux process status before and after the
window. The size is table capacity, not the number of open descriptors.
