# Kaien and Dokploy on one ARM64 host

13 December 2026. A local comparison of **Kaien 0.7.6-rc.1**, **Kaien 0.6.0**
and **Dokploy v0.31.12**.
The measurements cover one small, prebuilt nginx app. No public traffic, CI
queue, source build or external registry transfer was timed.

## Kaien 0.7.6-rc.1

The candidate served the new version sooner in all three trials. Median
time to the first verified response fell by 64% compared with Dokploy.
Dokploy reported terminal success 0.36 seconds sooner at the median,
within the 0.5 second polling interval. The results support an advantage
in time to serve this prebuilt app. They do not establish an advantage
in time to complete a deployment.

Across the three load windows, the candidate handled 43% more verified
requests per second at the median. Platform and ingress used 11% less
CPU and 96% less working memory under load. The nginx workload used
more CPU at the higher throughput. These are measurements at achieved
throughput, not an equal-rate CPU comparison. Values are medians except
for counts marked as totals.

| Measurement | Kaien 0.7.6-rc.1 | Dokploy v0.31.12 |
|---|---:|---:|
| First verified HTTPS body (s) | 1.338 | 3.736 |
| Terminal success observed (s) | 6.877 | 6.517 |
| Both conditions confirmed (s) | 6.904 | 6.544 |
| Idle platform and ingress (MiB) | 18.51 | 427.28 |
| Loaded platform and ingress (MiB) | 19.20 | 432.04 |
| Idle platform and ingress CPU (%) | 0.14 | 0.64 |
| Loaded platform and ingress CPU (%) | 107.54 | 121.29 |
| Loaded Docker and containerd (MiB) | 205.18 | 397.19 |
| Loaded Docker and containerd CPU (%) | 58.84 | 85.22 |
| Loaded workload (MiB) | 4.87 | 4.84 |
| Loaded workload CPU (%) | 76.37 | 57.18 |
| Verified responses per second | 48,045 | 33,523 |
| p50 latency (ms) | 0.282 | 0.393 |
| p95 latency (ms) | 0.627 | 1.005 |
| p99 latency (ms) | 1.045 | 1.989 |
| Verified responses, total | 2,129,470 | 1,532,584 |
| Load errors, total | 0 | 0 |
| Deployment probes, total | 380 | 189 |
| Probe errors, total | 0 | 0 |

| Run | New body (s) | Terminal (s) | Valid req/s | p95 (ms) | Platform CPU under load (%) |
|---|---:|---:|---:|---:|---:|
| 1 | 1.338 | 6.859 | 50,887 | 0.577 | 110.03 |
| 2 | 1.886 | 7.377 | 48,045 | 0.627 | 107.54 |
| 3 | 1.318 | 6.877 | 43,029 | 0.679 | 98.43 |

The per-run table pairs deployments and load runs by index. The load
runs came after all three deployments. See [candidate results](../scripts/benchmarks/candidate.json)
for both systems. The candidate binary was built on Linux ARM64 with the
workspace release profile. Its SHA-256 was
`1088b7039979db3e9dd6ad79c14270e502eafab0ac822b4dcabc6cac97450cb7`.

Dokploy ran once as the reference for both Kaien versions. We ran the
candidate last on the same guest, after the build and acceptance tests
finished. We stopped BuildKit and reused the same local registry image,
application image IDs, TLS certificate, load client and cgroup sampler.
Host disk pressure during qualification required cache cleanup before
this run. Cache state and host load were uncontrolled across series.
Avoid inferring a cross-version memory improvement from these numbers.

## Kaien 0.6.0

### HTTPS

Kaien used less control-plane and ingress memory under load and at idle.
It served the new version sooner in all three deployments. **HTTPS throughput varied considerably.** Dokploy handled
more requests in the first load run and had a lower p95 latency in that
run. Kaien led on both measures in runs two and three. We kept all
three observations. This experiment did not isolate the cause of the
variation.

| Measurement | Kaien | Dokploy |
|---|---:|---:|
| Verified responses per second | 50,557 | 33,523 |
| p50 latency (ms) | 0.276 | 0.393 |
| p95 latency (ms) | 0.587 | 1.005 |
| p99 latency (ms) | 1.005 | 1.989 |
| Valid responses across all three runs | 1,816,475 | 1,532,584 |
| Errors across all three runs | 0 | 0 |

| Run | Kaien req/s | Dokploy req/s | Kaien p95 (ms) | Dokploy p95 (ms) |
|---|---:|---:|---:|---:|
| 1 | 17,070 | 35,227 | 2.235 | 0.929 |
| 2 | 50,557 | 33,420 | 0.587 | 1.009 |
| 3 | 53,468 | 33,523 | 0.523 | 1.005 |

We used three 15-second runs after a three-second warmup for each. The
Go client made closed-loop HTTP/1.1 GET requests over TLS 1.3, with
16 workers, persistent connections, a shared test certificate and no
compression. The client verified the status and the complete 1,024-byte
body. Each latency percentile uses the nearest rank among valid responses
in that run. The first table shows medians across runs except for totals.

### Resources

| Measurement | Kaien | Dokploy |
|---|---:|---:|
| Idle platform and ingress (MiB) | 33.63 | 427.28 |
| Idle platform and ingress CPU (%) | 0.35 | 0.64 |
| Idle Docker and containerd (MiB) | 340.76 | 393.96 |
| Idle Docker and containerd CPU (%) | 0.25 | 1.46 |
| Idle workload (MiB) | 4.72 | 4.73 |
| Idle workload CPU (%) | 0.00 | 0.00 |
| Loaded platform and ingress (MiB) | 34.07 | 432.04 |
| Loaded platform and ingress CPU (%) | 106.77 | 121.29 |
| Loaded Docker and containerd (MiB) | 343.11 | 397.19 |
| Loaded Docker and containerd CPU (%) | 62.09 | 85.22 |
| Loaded workload (MiB) | 4.88 | 4.84 |
| Loaded workload CPU (%) | 78.79 | 57.18 |
| Load generator CPU (%) | 72.61 | 47.12 |

One CPU core is 100%. Each idle window lasted 15 seconds before its warmup.
We sampled Linux cgroup v2 every 500 ms. CPU uses the change in
`cpu.stat/usage_usec` divided by elapsed time. Working set uses the mean
of `memory.current` minus `inactive_file`, including active file cache.
Each resource row reports the median of its three window values.

The platform includes Kaien's full systemd service with its proxy, or
Dokploy's controller, PostgreSQL and Traefik containers. Docker and
containerd are shown separately because the two systems use different
network paths. Their counters include Docker's port forwarding work.
The app and client are also separate. The kernel, registry and other
host processes are outside these groups. Differences in cached pages
can affect working sets. Loaded CPU reflects the achieved request rate.

### Deployment

| Measurement | Kaien | Dokploy |
|---|---:|---:|
| First verified new HTTPS body (s) | 1.188 | 3.736 |
| First observed terminal success (s) | 6.813 | 6.517 |
| Both conditions, including five consecutive new bodies (s) | 6.853 | 6.544 |
| HTTPS probes during deployments | 357 | 189 |
| Probe errors | 0 | 0 |

| First verified new body (s) | Kaien | Dokploy |
|---|---:|---:|
| Revision 1 | 1.201 | 3.736 |
| Revision 2 | 1.188 | 3.754 |
| Revision 3 | 1.183 | 3.675 |

Each platform served the baseline before its series. Three distinct,
prebuilt images were promoted in the same order using the same loopback
registry tag. The harness checked identical Docker image IDs. It checked
the preceding body after updating the tag and started a monotonic timer
immediately before submitting each deployment request. A fresh TLS
connection probed the route about every 50 ms plus request time and
status checks. Either adjacent version was valid during handover. The
timer for the new version required HTTP 200 and that revision's full
body. The harness also required a matching successful deployment record,
five consecutive correct responses and a running container with the
expected image. These checks cover sampled continuity only.

Kaien served the new body earlier in all three trials. Dokploy's median
terminal success was observed slightly sooner. That difference is smaller
than the 500 ms status polling interval. The two platforms can mark
deployment complete at different stages.

## Shared procedure and limits

Use `scripts/benchmarks/README.md` in the source distribution. The
[Dokploy manual installation](https://docs.dokploy.com/docs/core/manual-installation)
guided the isolated setup. The harness uses the
[pinned release's browser RPCs](https://github.com/Dokploy/dokploy/tree/v0.31.12/apps/dokploy/server/api/routers)
for the generated local operator, and the local Kaien HTTP API.
Dokploy used PostgreSQL 16, Traefik v3.8.0 and single-node Swarm.
Kaien 0.6.0 used the optimized Linux ARM64 archive. Both used the same
nginx image, app hostname, locally trusted test certificate and port 443.
The ingress implementations differed. The client used the same public-facing
request path through each product's own proxy.

The guest ran Debian 13 on Apple silicon under Lima, with 4 vCPUs,
6 GiB RAM and Docker 26.1.5. The client ran on the guest pinned to
CPU 3 with one Go scheduler thread. It shared resources with both systems.
Traffic stayed on loopback. Dokploy ran first. An initial Dokploy pass
overlapping a host build was discarded before resetting to the baseline.
Kaien 0.6.0 ran after removing the Dokploy services and leaving Swarm. The
sample reflects warm images and one run order. Host scheduling, caches,
shared client overhead, one app and three repetitions limit generalization.
These results cannot establish cold-start performance, production capacity,
availability under failure or the cost of operating multiple tenants.

`scripts/benchmarks/results.json` contains per-run values, image IDs,
environment fields and hashes of the original measurement files. The raw
files include timing probes, cgroup samples and microsecond histograms.
Use `report.py` on a fresh pair of raw files to recompute the summary.
