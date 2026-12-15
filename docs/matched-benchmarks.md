# Prebuilt image delivery on Linux ARM64

13 December 2026. A local fixture study for Kaien 0.7.6-rc.1. See the
[separate source build and staging tests](railpack-benchmarks.md)
for Railpack. This study starts with four existing nginx images on a
guest-local registry and checks the same image identities across runs.
It excludes provisioning, registry publication, WAN traffic and Git.

**Host contention prevents a throughput or CPU efficiency ranking.** The
macOS host reached 100% CPU during a sample, with unrelated applications
active. The separate Linux clients and servers shared that physical host.
The client missed scheduled requests even in light windows. A miss counts
against the trial, but does not mean the server returned an error.
Rerun on idle dedicated hardware before making a comparative claim.

The [fixture instructions](../scripts/benchmarks/matched/README.md)
and [raw samples](../scripts/benchmarks/matched/samples/) include ten
warm changes per measured target. Each server used a fresh clone of the
same template. One installation order was exercised. The private registry,
TLS certificates with the same hostnames and key type, routes, HTTP/1.1
and expected 1024-byte bodies were configured in the guests.

## When did the new response arrive?

Values are medians (min-max). Stable requires five consecutive correct
responses. Probe totals vary because each window ends after terminal
success and stable routing. A server may return a valid response from
the previous version while the replacement starts. A zero count means
no bad response was sampled. The separate one-off restore deliberately
serves the wrong version and times a compensating deployment of the last
good image. This is a harness-initiated restore.


| Target | First body (s) | Stable (s) | Terminal (s) | Bad / all probes | Restore once (s) |
|---|---:|---:|---:|---:|---:|
| Kaien | 1.410 (1.259-1.728) | 1.624 (1.465-1.938) | 6.814 (6.556-7.242) | 0 / 1259 | 6.982 |
| Compose + Caddy | 2.388 (1.462-4.483) | 2.844 (1.940-4.884) | 2.249 (1.464-2.743) | 27 / 99 | 1.924 |
| Dokploy | 5.535 (4.762-6.971) | 6.383 (5.377-7.611) | 7.965 (7.036-8.566) | 0 / 524 | 8.785 |
| Dokku | 26.179 (20.872-62.555) | 26.447 (21.060-62.776) | 29.889 (22.750-72.862) | 0 / 6304 | 28.217 |
| Coolify | 8.509 (5.529-12.998) | 16.752 (13.600-37.299) | 16.396 (13.078-37.087) | 12 / 835 | 34.066 |

[Dokku 0.38.34](https://dokku.com/docs/deployment/methods/image/)
wraps the input in a new local image. The fixture checks the input layer
prefix and records both IDs. Its timings include this step. The Compose
2.26.1 baseline uses Caddy 2.11.9 and forced recreation of one replica.
The Dokploy v0.31.12 fixture uses single-node Swarm and Traefik v3.8.0.
The Kaien path includes its configured health checks. Coolify 4.7.10
used the Docker image API, its bundled services, Sentinel and the same
Traefik version configured with the fixture certificate.

A single successful probe could have made the switch look complete too
early. In all ten Coolify changes, 149 later probes in total returned the
previous version after the first correct new body. Dokku did so twice in
one change. Kaien, Compose and Dokploy had no such observations. Brief
overlap is consistent with rolling deployments. These counts describe the
tested configurations and exclude HTTP failures, which are listed separately.

## Idle working memory

One cgroup snapshot per density after a short settling period, in MiB.
Docker and containerd are shown together. Values exclude inactive file
cache and may vary with background activity, database activity and time
since startup. Differences between snapshots cannot establish a marginal
cost per app.

| Target | Apps | Platform + ingress (MiB) | Engine (MiB) | Apps (MiB) | Stack (MiB) |
|---|---:|---:|---:|---:|---:|
| Kaien | 1 | 34.3 | 202.7 | 4.6 | 241.6 |
| Kaien | 10 | 46.2 | 266.7 | 46.0 | 358.9 |
| Compose + Caddy | 1 | 54.5 | 212.6 | 4.5 | 271.7 |
| Compose + Caddy | 10 | 60.6 | 276.5 | 45.7 | 382.8 |
| Dokploy | 1 | 662.8 | 281.2 | 4.5 | 948.5 |
| Dokploy | 10 | 605.0 | 345.9 | 45.8 | 996.6 |
| Dokku | 1 | 178.0 | 268.2 | 4.8 | 451.0 |
| Dokku | 10 | 189.3 | 332.3 | 46.9 | 568.4 |
| Coolify | 1 | 754.0 | 334.0 | 4.5 | 1092.6 |
| Coolify | 10 | 798.2 | 400.6 | 45.6 | 1244.4 |

## Load qualification failed

Each rate column counts windows meeting both the p95 threshold of 20 ms
and the 99.9% response requirement, out of ten. The last two columns
count individual requests across all three rates per density. Every row
scheduled 52,500 requests. CPU per verified response, p50, p95 and p99
are available from the analyzer for diagnosis. If any window has zero
valid responses, the group's latency and CPU per valid response are
undefined. No capacity number is assigned.

| Target | Apps | 250/s | 1000/s | 4000/s | Missed at client | Other errors |
|---|---:|---:|---:|---:|---:|---:|
| Kaien | 1 | 1 | 1 | 0 | 8897 | 0 |
| Kaien | 10 | 0 | 0 | 0 | 16872 | 0 |
| Compose + Caddy | 1 | 0 | 0 | 0 | 19403 | 0 |
| Compose + Caddy | 10 | 1 | 0 | 0 | 18572 | 0 |
| Dokploy | 1 | 0 | 1 | 0 | 31003 | 0 |
| Dokploy | 10 | 0 | 0 | 0 | 30188 | 0 |
| Dokku | 1 | 6 | 6 | 2 | 9598 | 15184 |
| Dokku | 10 | 5 | 2 | 1 | 24992 | 0 |
| Coolify | 1 | 9 | 8 | 1 | 4795 | 0 |
| Coolify | 10 | 4 | 3 | 0 | 9743 | 0 |

In the single-app Dokku run the hot route failed the final check. A
subsequent probe returned HTTP 502. The nginx error log included
"Cannot assign requested address" on upstream connect and the container
had over 28,000 TCP sockets in TIME_WAIT. After stopping load the same
route returned HTTP 200 with the correct body. The next block resumed
on that guest. The failed windows remain in the data. The ten-app run
did not reproduce that failure, and missed a different number of slots.

The series uses synthetic trusted workloads and one hot route. Repeat
with a separate physical client, sustained traffic, rotated install
order and a controlled warm-up before evaluating CPU, capacity or cost.
The 50-app case was deferred because the host was already saturated.
