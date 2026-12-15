"""Generate the comparison from the independently replayable matched run."""

import sys
from pathlib import Path

from four_report import EXTRA, LABELS, ORDER, TARGETS, collect


def row(*values):
    def fmt(x):
        if x is None:
            return "-"
        if isinstance(x, float):
            return f"{x:,.3f}"
        return f"{x:,}" if isinstance(x, int) else str(x)

    print("| " + " | ".join(map(fmt, values)) + " |")


def heading(*names):
    print()
    row(*names)
    row(":---", *["---:"] * (len(names) - 1))


def output(series):
    trials = series["trials"]
    labels = [(LABELS[name[:-1]] + " " + name[-1], trials[name]) for name in ORDER]
    print("""# Four ways to serve one application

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
in the denominator. The lengths and sampling windows differ.""")
    heading(
        "Platform",
        "CPU us/reply",
        "Working MiB",
        "Change s",
        "Correct slots",
        "Unsent",
        "Failed attempts",
    )
    for t in TARGETS:
        pair = [trials[t + str(i)] for i in [1, 2]]
        values = []
        for k in ("platform_us", "platform_MiB", "median_s"):
            bounds = [
                a["equal"][k][0] if k != "median_s" else a["changes"][k] for a in pair
            ]
            digits = 3 if k == "median_s" else 2
            values.append(f"{min(bounds):.{digits}f} to {max(bounds):.{digits}f}")
        valid, scheduled, missed, failed = [
            sum(a["changes"]["build"][k] for a in pair)
            for k in ("valid", "scheduled", "missed", "failed_attempts")
        ]
        row(LABELS[t], *values, f"{valid:,} / {scheduled:,}", missed, failed)
    print("""
## Qualified rates

Each rate below passed ten one-second windows, ten six-second windows and
one 300-second run on its installation. The direct step is a separate
test. A single unsuccessful search window can lower the selected rate. Every individual window required
at least 99.9% correct responses and scheduled p95 at most 20 ms.
The search tested discrete rates. A passing result is a measured point,
not the maximum the platform can serve.""")
    heading(
        "Platform",
        "Run 1 req/s",
        "Run 2 req/s",
        "Direct 48k windows passed",
        "Verified deployments",
    )
    for t in TARGETS:
        pair = [trials[t + str(i)] for i in [1, 2]]
        row(
            LABELS[t],
            *(a["capacity"]["confirmed"] for a in pair),
            f"{sum(a['challenge']['passed'] for a in pair)}/20",
            sum(a["changes"]["changes"] for a in pair),
        )

    print("""
## Equal offered load at 4,000/s

Each row covers ten six-second windows after the challenge and a
six-second settling window. CPU is platform microseconds per valid reply.
Memory is the platform working set in MiB at window ends. Quiet memory is
a separate snapshot five seconds after this series. It reflects the
previous traffic. The platform includes ingress and platform dependencies
but excludes the application, Docker, containerd and registry. Percentiles
are measured from scheduled time and shown in microseconds. Values
are medians of window results.""")
    heading(
        "Run",
        "Pass",
        "Invalid",
        "p50 us",
        "p95 us",
        "p99 us",
        "CPU us",
        "Working MiB",
        "Quiet MiB",
        "Stack MiB",
        "Client cores",
    )
    for name, r in labels:
        a = r["equal"]
        row(
            name,
            a["passed"],
            a["scheduled"] - a["valid"],
            *(
                a[k][0]
                for k in ("p50_us", "p95_us", "p99_us", "platform_us", "platform_MiB")
            ),
            r["capacity"]["idle"]["platform"],
            a["stack_MiB"][0],
            a["client_cores"][0],
        )

    print("""
## Thirty Git deployments under load

Each change cloned a local Git repository, built without a layer cache
and pushed to the fixture registry. The driver checked the running image
and the revision endpoint. Change seconds run from local source preparation
through verification. Delivery seconds start after registry push.
Both are per-change medians. Active seconds sum all changes. Elapsed
includes waiting for the next two-second measurement boundary. Compose
recreates one replica. These settings materially affect interruption rates.""")
    heading(
        "Run",
        "Change s",
        "Delivery s",
        "Active s",
        "Elapsed s",
        "Valid",
        "Scheduled",
        "Correct %",
        "Unsent",
        "Failed attempts",
        "Probe errors",
    )
    for name, r in labels:
        a = r["changes"]
        b = a["build"]
        row(
            name,
            a["median_s"],
            a["delivery_s"],
            a["active_s"],
            a["elapsed_s"],
            b["valid"],
            b["scheduled"],
            f"{100 * b['valid'] / b['scheduled']:.5f}",
            b["missed"],
            b["failed_attempts"],
            a["probe_errors"],
        )

    print("""
### Impact while changing revisions

Five steady windows precede the builds and five settled windows follow
them. Each window is two seconds at 4,000/s. Host CPU includes builds
and all other host work. Platform memory excludes rotating applications.
The peak is the highest sampled window end. The gap column sums time
between measured build windows. No traffic is assumed during those gaps.
Latency includes only valid responses and can look low during a failure.""")
    heading(
        "Run",
        "Before p99 us",
        "Build p95 us",
        "Build p99 us",
        "After p99 us",
        "Before cores",
        "Build cores",
        "After cores",
        "Build MiB",
        "Peak MiB",
        "Gap s",
    )
    for name, r in labels:
        a = r["changes"]
        b = a["build"]
        row(
            name,
            a["steady"]["p99_us"],
            b["p95_us"],
            b["p99_us"],
            a["settled"]["p99_us"],
            *(a[k]["host_cores"] for k in ("steady", "build", "settled")),
            b["platform_mib"],
            b["peak_mib"],
            b["gap_s"],
        )

    print("""
## Direct step from 4,000/s to 48,000/s

All platforms received a six-second warmup before the same ten
six-second windows. Each row has 2,880,000 scheduled slots. Unsent slots
count against qualification, as do transport failures and incorrect
responses. Route retries are five seconds apart. This challenge is
independent of the subsequent search. A pass in one does not erase a
failure in the other.""")
    heading(
        "Run",
        "Warm errors",
        "Pass",
        "Valid",
        "Unsent",
        "Failed attempts",
        "Settling errors",
        "Route retries",
    )
    for name, r in labels:
        a = r["challenge"]
        row(
            name,
            24000 - r["startup"]["valid"],
            a["passed"],
            a["valid"],
            a["missed"],
            a["failed_attempts"],
            24000 - r["settle"]["valid"],
            sum(r["route_retries"]),
        )

    print("""
## Confirmation and sustained results

All six-second confirmations and five-minute attempts are listed,
including failed higher rates. The complete search and individual
window counters are included in the archive. CPU comparisons across
different offered rates answer a different question from the equal
load table.""")
    heading(
        "Run",
        "Seconds",
        "Offered/s",
        "Pass",
        "Valid",
        "Unsent",
        "Failed attempts",
        "p95 us",
        "p99 us",
        "CPU us",
        "MiB",
    )
    for name, r in labels:
        for a in r["capacity"]["loads"]:
            if a["phase"] not in ("confirm", "soak"):
                continue
            row(
                name,
                6 if a["phase"] == "confirm" else 300,
                a["rate"],
                f"{a['pass']}/{a['windows']}",
                a["valid"],
                a["missed"],
                a["errors"] - a["missed"],
                *(
                    a[k][0] if a[k] else None
                    for k in ("p95_us", "p99_us", "platform_us", "platform_MiB")
                ),
            )

    if EXTRA[0] in trials:
        print("""
## Additional 48k/s sustained comparison

A separate fresh installation per platform used a six-second warmup
at 4,000/s, then ten six-second windows at 48,000/s and a 300-second
window at 48,000/s regardless of any short failures. This extension
was specified after seeing partial first-round data. It does not replace
any primary result. Each long window scheduled 14,400,000 requests.
The final columns describe the long window only. Latency uses valid
responses, which can be a small fraction of offered traffic.""")
        heading(
            "Platform",
            "Warm errors",
            "Short passes",
            "Short invalid",
            "Long passed",
            "Valid %",
            "Valid/s",
            "Unsent",
            "Failed attempts",
            "p95 us",
            "p99 us",
            "CPU us",
            "MiB",
        )
        for name in EXTRA:
            r = trials[name]
            a, b = r["challenge"], r["sustained"]
            row(
                LABELS[name[:-1]],
                24000 - r["startup"]["valid"],
                a["passed"],
                a["scheduled"] - a["valid"],
                "yes" if b["passed"] else "no",
                f"{100 * b['valid'] / b['scheduled']:.5f}",
                b["rps"],
                b["missed"],
                b["failed_attempts"],
                *(b[k][0] for k in ("p95_us", "p99_us", "platform_us", "platform_MiB")),
            )
    print("""
## Scope

Kaien used the unreleased inline controller. Other configurations were
Docker Compose 2.26.1 with Caddy 2.11.9, Dokploy 0.31.12 and Coolify
4.7.10. Both dedicated Debian 13 machines had an Intel Xeon E-2288G.
The second round reversed the order of the first. Replications on one
pair cannot establish behavior across providers, regions, applications
or production traffic. The 48k challenge can affect subsequent resource
usage. Generator occupancy, scheduling delays and server pressure can
all contribute to missed slots. See four.md in scripts/benchmarks/real
for deployment settings and offline replay.""")


if __name__ == "__main__":
    output(collect(Path(sys.argv[1])))
