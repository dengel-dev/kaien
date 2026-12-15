"""Regenerate the follow-up report from unmodified JSONL records."""

import sys
from pathlib import Path

from evidence import ARMS, RATES, SYSTEMS, analyze

NAMES = {
    "original": "Original",
    "kaien": "Patched",
    "compose": "Compose + Caddy",
    "coolify": "Coolify",
    "dokku": "Dokku",
    "dokploy": "Dokploy",
}
ARMLABELS = ["Original", "Patched", "Patched + graceful app", "Dokploy + graceful app"]


def table(head, rows):
    print()
    print("| " + " | ".join(head) + " |")
    print("|:---|" + "---:|" * (len(head) - 1))
    for row in rows:
        print("| " + " | ".join(str(x) for x in row) + " |")
    print()


def fmt(metric, scale=1):
    return f"{metric[0] / scale:.3f}" if metric else "-"


def report(data):
    print("""# Kaien deployment and workload measurements

14 December 2026 | OVH DE1 | Single application | Controller follow-up

Two dedicated bm-m1 machines, each with a Xeon E-2288G (8 cores, 16
threads). Debian 13, Linux 6.12.100, Docker 26.1.5. One server ran the
platform. A second generated load over a private network. Platform
installations were reset between arms. All data was synthetic. The
original is the 0.9.0 benchmark binary. The patch is an unreleased
controller. No signed release or fleet deployment is implied.

## What happens when 30 changes arrive together?

One external FIFO builds each commit locally without layer cache,
publishes it to a local registry, deploys it, and verifies its revision
and image before starting the next. All thirty jobs are ready at time
zero. Time includes the driver. This models a burst on a single app.
PR count alone says nothing about queue depth or the number of releases.
""")
    b = data["bursts"]
    table(
        [
            "Controller",
            "Median wait (s)",
            "Median job (s)",
            "Last verified (s)",
            "Retained IDs",
            "Dangling IDs",
            "Layer delta (bytes)",
        ],
        [
            [
                NAMES[n],
                fmt(r["queue_s"]),
                fmt(r["service_s"]),
                r["finish_s"][2],
                r["retained"],
                r["untagged"],
                r["delta_layer_bytes"],
            ]
            for n, r in b.items()
        ],
    )
    print("""The app and registry were the only containers left in both runs.
Docker retained the build outputs. Nearly all layers were shared. Layer
bytes exclude the registry, volumes and logs. This experiment does not
estimate the disk cost of thirty full dependency updates.

### Serving 24,000 scheduled TLS requests per second

Each row summarizes two-second windows. The switch phase changes prebuilt
images ten times. Build includes thirty clean builds and their deployments.
Steady and settled are twenty seconds each, before and after the changes.
CPU includes the entire application host. Memory is the controller's
sampled working set. Times are medians of window percentiles. The highest
window p99 is included to expose spikes. Error totals include missed slots.
""")
    rows = []
    for n, r in b.items():
        for phase in ["steady", "switch", "build", "settled"]:
            v = r[phase]
            rows.append(
                [
                    NAMES[n] + " / " + phase,
                    f"{v['scheduled']:,}",
                    v["errors"],
                    v["missed"],
                    fmt(v["host_cores"]),
                    fmt(v["kaien_mib"]),
                    fmt(v["p95_us"], 1000),
                    fmt(v["p99_us"], 1000),
                    v["p99_us"][2] / 1000 if v["p99_us"] else "-",
                ]
            )
    table(
        [
            "Phase",
            "Scheduled",
            "Errors",
            "Missed",
            "Busy cores",
            "MiB",
            "p95 ms",
            "p99 ms",
            "High p99 ms",
        ],
        rows,
    )
    print("""A faster queue concentrates work into a shorter period. Small gaps
between load windows and different phase durations limit comparisons.
The generator accepts three exact bodies, while separate probes verify
revision and runtime identity at each deployment. A valid response in
the load stream alone cannot establish that it came from the newest build.

## Deployment and agent timings

Medians in seconds over ten changes. First and stable refer to the first
valid new reply and the fifth consecutive valid new reply. Terminal is
the platform completion observed by the driver. Clean Git includes the
local build. The last three columns use a separate API and worker.
""")
    rows = []
    for label, key in zip(ARMLABELS, ARMS, strict=True):
        arm = data["deployments"][key]
        rows.append(
            [
                label,
                *[fmt(arm["warm"][k]) for k in ("first", "ready", "terminal")],
                *[
                    fmt(arm[k])
                    for k in ("git_s", "preview_s", "promote_s", "recover_s")
                ],
            ]
        )
    table(
        [
            "System",
            "First",
            "Stable",
            "Terminal",
            "Clean Git",
            "Preview",
            "Promote",
            "Recover",
        ],
        rows,
    )
    print("""The identical-app comparison isolates the controller change. The
graceful Python example also responds to SIGTERM as PID 1. Its savings
depend on the application. External promotion and recovery include
completion polling, five successful version checks, image verification
and a distinct worker job. A broken worker was blocked in every arm.
These numbers do not measure a model, native agent permissions or a
remote Git provider. No database or volume recovery was tested.

## Application workloads

Ten three-second windows after warmup per workload. Next.js 16.5.1
dynamic rendering at 40/s, JSON at 300/s, local indexed SQLite reads at
200/s, and WebSocket echoes on a single connection at 100/s. Each
application uses the same initial image or, for Dokku, its inherited
layers. All latencies include generator scheduling delay. CPU is cgroup
time per valid response. Platform includes ingress and platform services.
Stack adds Docker, containerd and the application. Memory subtracts
inactive file pages. The registry and generator are excluded.
""")
    apps = data["applications"]
    for k, title in zip(
        RATES,
        ["Dynamic rendering", "JSON API", "SQLite aggregation", "WebSocket echo"],
        strict=True,
    ):
        print("### " + title)
        rows = []
        for n in SYSTEMS:
            v = apps[n][k]
            rows.append(
                [
                    NAMES[n],
                    v["valid"],
                    v["errors"],
                    fmt(v["p95"], 1000),
                    fmt(v["p99"], 1000),
                    fmt(v["platform_us"]),
                    fmt(v["stack_us"]),
                    fmt(v["stack_mib"]),
                ]
            )
        table(
            [
                "System",
                "Valid",
                "Errors",
                "p95 ms",
                "p99 ms",
                "Platform us",
                "Stack us",
                "Stack MiB",
            ],
            rows,
        )
    for n in ("original", "kaien"):
        cut = apps[n]["cutover"]
        print(
            f"{NAMES[n]} returned {cut['held']} on the held HTTP request, {cut['old']} on the old socket and {cut['next']} on the new socket. The old container was removed and r1 restored.\n"
        )
    print("""A single cutover drill is limited evidence. The application tests do
not cover external database writes, browser page loads or many concurrent
WebSocket clients. Sequential installation order and short samples make
small differences hard to interpret.

## Static confirmation at 48,000 scheduled requests per second

A qualifying run needs all ten six-second windows and a five-minute
window to have at least 99.9% valid responses and p95 at most 20 ms.
The second pair reverses installation order after variation in the first
pair. No results were discarded. Except for the first two columns, all
counts and measures below refer to the five-minute window.
""")
    rows = []
    for key, order in [
        ("static", ["original", "kaien"]),
        ("reverse", ["kaien", "original"]),
    ]:
        for n in order:
            v = data[key][n]
            x = v["soak"]
            rows.append(
                [
                    NAMES[n] + " / " + key,
                    str(v["confirm"]["pass"]) + "/10",
                    x["pass"],
                    x["errors"],
                    x["missed"],
                    fmt(x["verified_rps"]),
                    fmt(x["p95_us"], 1000),
                    fmt(x["platform_us"]),
                    fmt(x["platform_MiB"]),
                ]
            )
    table(
        [
            "System",
            "Short passes",
            "Long pass",
            "Errors",
            "Missed",
            "Valid/s",
            "p95 ms",
            "CPU us",
            "MiB",
        ],
        rows,
    )
    print("""Missed slots did not produce an HTTP request. Either generator timing
or an occupied request pool can cause misses. Count these against the
target without attributing them to an HTTP failure. This test checks a
single offered rate and does not establish maximum capacity.

See scripts/benchmarks/real/README.md for reproduction, platform locks
and limitations. summary.json contains median, minimum and maximum
triples. Raw rows preserve measurements, failures and trial identities.
The earlier public study is at <https://kaien.dev/benchmarks/ovh>.""")


if __name__ == "__main__":
    report(analyze(Path(sys.argv[1])))
