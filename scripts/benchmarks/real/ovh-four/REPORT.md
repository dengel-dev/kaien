# Four ways to serve one application

The two primary rounds each used fresh installations on a dedicated OVH
DE1 pair, reversing the platform order in round two. One machine ran
the application and platform. The other sent scheduled TLS requests
over the private network. The same generator binary and 1 KiB response
were used throughout.

## Equal load and deployment reliability

Ranges span two installation medians. CPU and memory are measured at
4,000/s with one stable application. Change time covers a clean Git build
through verification under traffic. Correct slots count all measured
requests during the 60 changes per platform, including unsent slots
in the denominator. The lengths and sampling windows differ.

| Platform | CPU us/reply | Working MiB | Change s | Correct slots | Unsent | Failed attempts |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| Compose + Caddy | 170.07 to 172.74 | 180.38 to 273.39 | 1.827 to 1.829 | 236,673 / 520,000 | 249,768 | 33,559 |
| Kaien | 76.43 to 77.23 | 34.45 to 34.72 | 2.202 to 2.204 | 960,000 / 960,000 | 0 | 0 |
| Dokploy | 148.96 to 149.54 | 339.76 to 359.23 | 6.733 to 6.747 | 1,920,000 / 1,920,000 | 0 | 0 |
| Coolify | 150.63 to 152.09 | 635.19 to 640.59 | 12.211 to 12.285 | 2,603,680 / 2,792,000 | 164,180 | 24,140 |

## Qualified rates

Each rate below passed ten one-second windows, ten six-second windows and
one 300-second run on its installation. The direct step is a separate
test. A single unsuccessful search window can lower the selected rate. Every individual window required
at least 99.9% correct responses and scheduled p95 at most 20 ms.
The search tested discrete rates. A passing result is a measured point,
not the maximum the platform can serve.

| Platform | Run 1 req/s | Run 2 req/s | Direct 48k windows passed | Verified deployments |
| :--- | ---: | ---: | ---: | ---: |
| Compose + Caddy | 8,000 | 16,000 | 0/20 | 60 |
| Kaien | 48,000 | 48,000 | 15/20 | 60 |
| Dokploy | 12,000 | 10,000 | 19/20 | 60 |
| Coolify | 14,000 | 8,000 | 18/20 | 60 |

## Equal offered load at 4,000/s

Each row covers ten six-second windows after the challenge and a
six-second settling window. CPU is platform microseconds per valid reply.
Memory is the platform working set in MiB at window ends. Quiet memory is
a separate snapshot five seconds after this series. It reflects the
previous traffic. The platform includes ingress and platform dependencies
but excludes the application, Docker, containerd and registry. Percentiles
are measured from scheduled time and shown in microseconds. Values
are medians of window results.

| Run | Pass | Invalid | p50 us | p95 us | p99 us | CPU us | Working MiB | Quiet MiB | Stack MiB | Client cores |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Compose + Caddy 1 | 10 | 0 | 365.500 | 454.000 | 552.500 | 170.070 | 180.385 | 220.238 | 342.627 | 2.111 |
| Kaien 1 | 10 | 0 | 315.000 | 370.000 | 393.000 | 76.432 | 34.453 | 32.891 | 173.301 | 2.122 |
| Dokploy 1 | 10 | 0 | 358.000 | 431.500 | 483.500 | 148.960 | 339.764 | 337.395 | 553.869 | 2.111 |
| Coolify 1 | 10 | 0 | 357.000 | 435.500 | 489.500 | 150.628 | 635.186 | 632.629 | 923.199 | 2.110 |
| Coolify 2 | 10 | 0 | 354.500 | 434.000 | 488.000 | 152.092 | 640.590 | 708.910 | 920.016 | 2.111 |
| Dokploy 2 | 10 | 0 | 357.000 | 430.000 | 483.500 | 149.537 | 359.232 | 356.551 | 573.180 | 2.110 |
| Kaien 2 | 10 | 0 | 314.500 | 364.500 | 392.500 | 77.226 | 34.719 | 32.410 | 180.789 | 2.118 |
| Compose + Caddy 2 | 10 | 0 | 364.500 | 453.000 | 546.000 | 172.737 | 273.393 | 291.262 | 437.564 | 2.111 |

## Thirty Git deployments under load

Each change cloned a local Git repository, built without a layer cache
and pushed to the fixture registry. The driver checked the running image
and the revision endpoint. Change seconds run from local source preparation
through verification. Delivery seconds start after registry push.
Both are per-change medians. Active seconds sum all changes. Elapsed
includes waiting for the next two-second measurement boundary. Compose
recreates one replica. These settings materially affect interruption rates.

| Run | Change s | Delivery s | Active s | Elapsed s | Valid | Scheduled | Correct % | Unsent | Failed attempts | Probe errors |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Compose + Caddy 1 | 1.829 | 1.746 | 56.746 | 66.569 | 127,743 | 272,000 | 46.96434 | 128,500 | 15,757 | 31 |
| Kaien 1 | 2.202 | 2.122 | 66.176 | 118.410 | 480,000 | 480,000 | 100.00000 | 0 | 0 | 0 |
| Dokploy 1 | 6.747 | 6.651 | 206.101 | 239.143 | 960,000 | 960,000 | 100.00000 | 0 | 0 | 0 |
| Coolify 1 | 12.211 | 12.129 | 344.031 | 388.145 | 1,302,395 | 1,384,000 | 94.10368 | 69,817 | 11,788 | 46 |
| Coolify 2 | 12.285 | 12.203 | 344.015 | 387.873 | 1,301,285 | 1,408,000 | 92.42081 | 94,363 | 12,352 | 50 |
| Dokploy 2 | 6.733 | 6.651 | 201.687 | 239.165 | 960,000 | 960,000 | 100.00000 | 0 | 0 | 0 |
| Kaien 2 | 2.204 | 2.125 | 66.198 | 118.434 | 480,000 | 480,000 | 100.00000 | 0 | 0 | 0 |
| Compose + Caddy 2 | 1.827 | 1.743 | 55.406 | 61.982 | 108,930 | 248,000 | 43.92339 | 121,268 | 17,802 | 34 |

### Impact while changing revisions

Five steady windows precede the builds and five settled windows follow
them. Each window is two seconds at 4,000/s. Host CPU includes builds
and all other host work. Platform memory excludes rotating applications.
The peak is the highest sampled window end. The gap column sums time
between measured build windows. No traffic is assumed during those gaps.
Latency includes only valid responses and can look low during a failure.

| Run | Before p99 us | Build p95 us | Build p99 us | After p99 us | Before cores | Build cores | After cores | Build MiB | Peak MiB | Gap s |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Compose + Caddy 1 | 554 | 650.000 | 1,019,672.000 | 546 | 1.269 | 1.214 | 1.221 | 240.506 | 243.352 | 0.019 |
| Kaien 1 | 401 | 409.000 | 488.000 | 379 | 1.003 | 0.847 | 0.923 | 39.619 | 42.113 | 0.033 |
| Dokploy 1 | 477 | 481.500 | 562.000 | 491 | 0.790 | 1.840 | 0.777 | 478.152 | 539.656 | 0.093 |
| Coolify 1 | 507 | 453 | 559 | 483 | 0.974 | 1.213 | 0.852 | 698.305 | 850.871 | 0.234 |
| Coolify 2 | 483 | 451.000 | 559.000 | 488 | 1.102 | 1.239 | 0.935 | 704.154 | 857.012 | 0.252 |
| Dokploy 2 | 497 | 452.000 | 543.500 | 485 | 0.811 | 1.197 | 1.147 | 486.535 | 543.750 | 0.092 |
| Kaien 2 | 396 | 416.000 | 478.000 | 403 | 0.386 | 0.890 | 0.636 | 38.611 | 40.613 | 0.040 |
| Compose + Caddy 2 | 559 | 628 | 1,017,961 | 542 | 0.911 | 1.324 | 0.886 | 317.246 | 319.199 | 0.017 |

## Direct step from 4,000/s to 48,000/s

All platforms received a six-second warmup before the same ten
six-second windows. Each row has 2,880,000 scheduled slots. Unsent slots
count against qualification, as do transport failures and incorrect
responses. Route retries are five seconds apart. This challenge is
independent of the subsequent search. A pass in one does not erase a
failure in the other.

| Run | Warm errors | Pass | Valid | Unsent | Failed attempts | Settling errors | Route retries |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Compose + Caddy 1 | 0 | 0 | 377,023 | 2,462,138 | 40,839 | 0 | 0 |
| Kaien 1 | 32 | 7 | 2,878,083 | 1,917 | 0 | 0 | 0 |
| Dokploy 1 | 35 | 9 | 2,878,357 | 1,643 | 0 | 0 | 0 |
| Coolify 1 | 0 | 9 | 2,878,323 | 1,677 | 0 | 0 | 0 |
| Coolify 2 | 24 | 9 | 2,878,646 | 1,354 | 0 | 0 | 0 |
| Dokploy 2 | 32 | 10 | 2,879,907 | 93 | 0 | 0 | 0 |
| Kaien 2 | 0 | 8 | 2,878,331 | 1,669 | 0 | 0 | 0 |
| Compose + Caddy 2 | 92 | 0 | 360,937 | 2,474,562 | 44,501 | 0 | 0 |

## Confirmation and sustained results

All six-second confirmations and five-minute attempts are listed,
including failed higher rates. The complete search and individual
window counters are included in the archive. CPU comparisons across
different offered rates answer a different question from the equal
load table.

| Run | Seconds | Offered/s | Pass | Valid | Unsent | Failed attempts | p95 us | p99 us | CPU us | MiB |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Compose + Caddy 1 | 6 | 14,000 | 9/10 | 839,806 | 194 | 0 | 502.500 | 660.500 | 176.559 | 231.379 |
| Compose + Caddy 1 | 6 | 12,000 | 9/10 | 719,874 | 126 | 0 | 492.500 | 626.000 | 179.981 | 231.219 |
| Compose + Caddy 1 | 6 | 8,000 | 10/10 | 480,000 | 0 | 0 | 455.500 | 566.000 | 170.033 | 229.051 |
| Compose + Caddy 1 | 300 | 8,000 | 1/1 | 2,400,000 | 0 | 0 | 453 | 567 | 169.562 | 231.156 |
| Kaien 1 | 6 | 48,000 | 10/10 | 2,879,458 | 542 | 0 | 1,060.500 | 3,680.000 | 79.683 | 35.527 |
| Kaien 1 | 300 | 48,000 | 1/1 | 14,396,698 | 3,302 | 0 | 1,791 | 4,378 | 79.957 | 34.051 |
| Dokploy 1 | 6 | 14,000 | 9/10 | 839,913 | 87 | 0 | 446.000 | 523.500 | 148.716 | 344.992 |
| Dokploy 1 | 6 | 12,000 | 10/10 | 720,000 | 0 | 0 | 445.000 | 517.000 | 154.011 | 345.818 |
| Dokploy 1 | 300 | 12,000 | 1/1 | 3,600,000 | 0 | 0 | 447 | 518 | 153.727 | 372.004 |
| Coolify 1 | 6 | 14,000 | 10/10 | 839,935 | 65 | 0 | 439.000 | 514.500 | 146.159 | 638.254 |
| Coolify 1 | 300 | 14,000 | 1/1 | 4,199,858 | 142 | 0 | 438 | 514 | 148.507 | 633.277 |
| Coolify 2 | 6 | 16,000 | 9/10 | 959,680 | 320 | 0 | 444.000 | 522.000 | 141.613 | 639.822 |
| Coolify 2 | 6 | 8,000 | 10/10 | 480,000 | 0 | 0 | 413.000 | 485.500 | 147.329 | 637.688 |
| Coolify 2 | 300 | 8,000 | 1/1 | 2,400,000 | 0 | 0 | 411 | 483 | 149.913 | 641.316 |
| Dokploy 2 | 6 | 10,000 | 10/10 | 600,000 | 0 | 0 | 431.000 | 504.500 | 152.138 | 364.543 |
| Dokploy 2 | 300 | 10,000 | 1/1 | 3,000,000 | 0 | 0 | 428 | 499 | 151.136 | 384.211 |
| Kaien 2 | 6 | 48,000 | 10/10 | 2,879,822 | 178 | 0 | 840.000 | 2,776.500 | 79.332 | 34.074 |
| Kaien 2 | 300 | 48,000 | 1/1 | 14,395,842 | 4,158 | 0 | 1,348 | 4,085 | 79.645 | 34.715 |
| Compose + Caddy 2 | 6 | 16,000 | 10/10 | 960,000 | 0 | 0 | 504.500 | 797.500 | 169.182 | 311.924 |
| Compose + Caddy 2 | 300 | 16,000 | 1/1 | 4,800,000 | 0 | 0 | 505 | 799 | 169.188 | 304.629 |

## Additional 48k/s sustained comparison

A separate fresh installation per platform used a six-second warmup
at 4,000/s, then ten six-second windows at 48,000/s and a 300-second
window at 48,000/s regardless of any short failures. This extension
was specified after seeing partial first-round data. It does not replace
any primary result. Each long window scheduled 14,400,000 requests.
The final columns describe the long window only. Latency uses valid
responses, which can be a small fraction of offered traffic.

| Platform | Warm errors | Short passes | Short invalid | Long passed | Valid % | Valid/s | Unsent | Failed attempts | p95 us | p99 us | CPU us | MiB |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Dokploy | 18 | 10 | 44 | yes | 99.99935 | 47,999.620 | 94 | 0 | 1,374 | 3,300 | 170.522 | 382.086 |
| Compose + Caddy | 282 | 0 | 2,555,259 | no | 14.91262 | 7,156.679 | 12,199,485 | 53,098 | 60,401 | 264,714 | 2,062.303 | 263.527 |
| Coolify | 100 | 9 | 478 | yes | 100.00000 | 47,999.943 | 0 | 0 | 1,235 | 3,125 | 165.729 | 631.594 |
| Kaien | 32 | 6 | 3,896 | yes | 99.97069 | 47,985.869 | 4,221 | 0 | 2,049 | 4,678 | 80.303 | 32.875 |

## Scope

Kaien used the unreleased inline controller. Other configurations were
Docker Compose 2.26.1 with Caddy 2.11.9, Dokploy 0.31.12 and Coolify
4.7.10. Both dedicated Debian 13 machines had an Intel Xeon E-2288G.
The second round reversed the order of the first. Replications on one
pair cannot establish behavior across providers, regions, applications
or production traffic. The 48k challenge can affect subsequent resource
usage. Generator occupancy, scheduling delays and server pressure can
all contribute to missed slots. See four.md in scripts/benchmarks/real
for deployment settings and offline replay.
