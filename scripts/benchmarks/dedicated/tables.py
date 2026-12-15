"""Human-readable companion to results/summary.json and results/loads.csv."""

import sys
from pathlib import Path

from report import LABELS, export


def fmt(v):
    if v is None:
        return "n/a"
    if isinstance(v, list):
        return f"{v[0]:,.3f} ({v[1]:,.3f} to {v[2]:,.3f})"
    return f"{v:,}" if isinstance(v, (int, float)) else v


def table(headers, rows):
    def line(cells):
        return "| " + " | ".join(map(fmt, cells)) + " |"

    return "\n".join([line(headers), line(["---"] * len(headers)), *map(line, rows)])


def render(result):
    systems = result["platforms"]

    def name(r):
        return LABELS[r["name"]]

    def load(d, phase, rate):
        return next(
            (x for x in d["loads"] if x["phase"] == phase and x["rate"] == rate), {}
        )

    lines = [
        """# Kaien 0.9.0 candidate on two dedicated OVH servers

14 December 2026 | DE1 | Xeon E-2288G | Debian 13 | x86-64

We checked the same 1 KiB response over HTTPS from a separate physical
load generator. One route received the traffic, even at 50 apps.
The platforms ran sequentially, starting from clean copies of a stopped
Docker installation. Each number with a range is a median (minimum to
maximum). The bundle includes the full protocol under
scripts/benchmarks/dedicated/README.md and individual samples in results/.

Versions were Compose 2.26.1 with Caddy 2.11.9, Kaien 0.9.0 candidate,
Dokploy 0.31.12, Coolify 4.7.10 and Dokku 0.38.34. The load test covers
the full HTTPS route through the platform to a common nginx workload.
Keep these results separate from standalone reverse proxy tests.

## Sustained traffic with one app

A rate qualified only if all ten short and ten six-second windows passed
and the five-minute run also passed. Every qualifying window had at
least 99.9% correct responses and a scheduled p95 no higher than 20 ms.
The first failing short rate above the confirmed point is a search bound.
It is not proof of saturation. A lower rate can fail a window even when a
higher rate passes. See loads.csv for every tested rate, including failures.
CPU is platform time per valid reply in microseconds at the listed rate.
The reverse-order repeat below holds traffic constant for comparing CPU.
"""
    ]
    soak = []
    density = []
    fixed = []
    for r in systems:
        d = r["densities"][0]
        q = d["confirmed"]
        m = load(d, "soak", q)
        hi = min((v for v in d["burst_fail"] if q and v > q), default=None)
        soak.append(
            [
                name(r),
                q,
                hi,
                m.get("valid"),
                m.get("errors"),
                m.get("missed"),
                (m.get("platform_us") or [None])[0],
                *[(m.get(k) or [None])[0] for k in ("p50_us", "p95_us", "p99_us")],
            ]
        )
        for d in r["densities"]:
            m = load(d, "fixed", 4000)
            density.append(
                [
                    name(r),
                    d["count"],
                    d["confirmed"],
                    d["idle"]["platform"],
                    d["idle"]["stack"],
                    d["recovered"],
                ]
            )
            fixed.append(
                [
                    name(r),
                    d["count"],
                    m["pass"],
                    m.get("platform_us"),
                    m.get("stack_us"),
                    m.get("platform_MiB"),
                    m.get("stack_MiB"),
                ]
            )
    lines.extend(
        [
            table(
                [
                    "System",
                    "Offered/s",
                    "Higher short failure/s",
                    "Valid",
                    "Errors",
                    "Missed",
                    "CPU",
                    "p50 us",
                    "p95 us",
                    "p99 us",
                ],
                soak,
            ),
            """## More applications on the same host

For 10 and 50 apps the highest confirmed rate passed all ten six-second
windows after screening. Idle memory is working set in MiB. Platform
includes ingress. Stack adds Docker, containerd and workloads. Rechecks
count route failures followed by successful recovery.""",
            table(
                [
                    "System",
                    "Apps",
                    "Confirmed/s",
                    "Idle platform",
                    "Idle stack",
                    "Rechecks",
                ],
                density,
            ),
            """## CPU and working memory at 4,000 scheduled requests/s

Ten fixed one-second windows each. CPU is microseconds per valid reply.
Memory is MiB at the end of the window. Failed windows are retained.
Windows with zero valid replies have no CPU per reply and are excluded
from CPU medians. Interpret the pass count before comparing costs.
The raw samples include component cgroup counters, inactive file pages,
host busy time, client CPU and scheduled latency percentiles. Values
at a fixed rate can differ from values at peak load.""",
            table(
                [
                    "System",
                    "Apps",
                    "Pass / 10",
                    "Platform CPU",
                    "Stack CPU",
                    "Platform MiB",
                    "Stack MiB",
                ],
                fixed,
            ),
            """## Warm image changes

Ten deployments, in seconds. First is the first body matching the
new revision. Stable requires five consecutive correct bodies. Terminal
is the observed platform success signal. Probe totals differ because the
driver waits for stable readiness and terminal status. Old and new bodies
are accepted during handover. The final column measures one
corrective deployment after deliberately serving the wrong version.""",
            table(
                ["System", "First", "Stable", "Terminal", "Bad / probes", "Restore"],
                [
                    [
                        name(r),
                        *[r["deploy"][k] for k in ("first", "ready", "terminal")],
                        f"{r['handover_errors']} / {r['probes']}",
                        round(r["restore_s"], 3),
                    ]
                    for r in systems
                ],
            ),
            """## Clean Git builds

Ten local Git clones, verified commits and uncached Dockerfile builds
per platform. Base images are present. A common external builder pushes
to a local registry. The platform then deploys the image. Total includes
the final independent commit check. Times start at synthetic repository
creation and include cloning. These trials ran with 50 apps installed.""",
            table(
                ["System", "First", "Stable", "Terminal", "Total"],
                [
                    [
                        name(r),
                        *[
                            r["git"][k]
                            for k in ("first", "ready", "terminal", "total_s")
                        ],
                    ]
                    for r in systems
                ],
            ),
            """## Agent workflow with a common external driver

Ten API and worker changes each. The driver owns the private preview,
worker placement, automated decision to proceed and corrective redeploy. The platform
serves the promoted API and restored API. We verify unique jobs before
and after traffic changes. One deliberately broken worker is blocked.
Operator-level access is required here. These timings do not establish
that any provider has built-in role separation or automatic rollback.
Each column is a separate elapsed interval in seconds.""",
            table(
                [
                    "System",
                    "Build and verify preview",
                    "Promote and verify",
                    "Restore and verify",
                ],
                [
                    [
                        name(r),
                        *[r["agent"][k] for k in ("stage_s", "promoted", "restored")],
                    ]
                    for r in systems
                ],
            ),
        ]
    )
    if result.get("rechecks"):
        follow = []
        for r in result["rechecks"]:
            warm, confirm, soak = r["loads"]
            follow.append(
                [
                    name(r),
                    r["rate"],
                    "75 s" if r["drained"] else "standard",
                    warm["rate"],
                    confirm["pass"],
                    confirm["errors"],
                    confirm["missed"],
                    "pass" if soak["pass"] else "fail",
                    soak["valid"],
                    soak["errors"],
                    soak["missed"],
                    (soak["p95_us"] or [None])[0],
                    (soak["platform_us"] or [None])[0],
                ]
            )
        lines[2:2] = [
            """## Separate five-minute rechecks

We repeated a one-app install when a denser test qualified at a higher
rate. We also tried Dokku after 75 seconds idle with a lower warmup.
These targeted diagnostics skip the initial one-second search and
do not replace the first run. Confirmation columns cover ten six-second
windows. Later columns cover the continuous 300 seconds. Missed starts
are included in errors. A missed start is a request the probe could not
enqueue. It does not establish a server error. CPU is platform
microseconds per valid reply. Both ten confirmations and the soak
must pass for a repeatable result.""",
            table(
                [
                    "System",
                    "Target/s",
                    "Idle",
                    "Warm/s",
                    "Pass / 10",
                    "Confirm errors",
                    "Confirm missed",
                    "Soak",
                    "Valid",
                    "Errors",
                    "Missed",
                    "p95 us",
                    "CPU",
                ],
                follow,
            ),
            """During the initial Dokku test, nginx reported 72,091 upstream address
allocation errors. The same snapshot showed 28,243 TCP sockets in
TIME_WAIT and an ephemeral port range of 32768-60999. This is consistent
with local port pressure. We left kernel and proxy defaults unchanged.
See dokku-tcp.txt. CPU from a failing test is not a like-for-like comparison.""",
        ]
    if result.get("cpu"):
        cpu_rows = []
        for r in result["cpu"]:
            m = r["loads"][1]
            cpu_rows.append(
                [
                    name(r),
                    m["pass"],
                    m["errors"],
                    m["platform_us"] if m["pass"] == 10 else None,
                    m["stack_us"] if m["pass"] == 10 else None,
                    m["platform_MiB"],
                    m["stack_MiB"],
                ]
            )
        lines.extend(
            [
                """## Fixed-rate CPU repeat in reverse order

Fresh one-app installs. Ten six-second windows at 4,000/s after
six seconds of warmup at the same rate. Each system received 240,000
scheduled requests after warmup. CPU is microseconds per valid reply
and is shown only when all ten windows qualify. Working memory is in
MiB. The load client and registry are outside the stack.""",
                table(
                    [
                        "System",
                        "Pass / 10",
                        "Errors",
                        "Platform CPU",
                        "Stack CPU",
                        "Platform MiB",
                        "Stack MiB",
                    ],
                    cpu_rows,
                ),
            ]
        )
    if "kaien_native" in result:
        n = result["kaien_native"]
        lines.extend(
            [
                """## Separate native Kaien workflow

A clean controller and BuildKit worker ran the real preview workflow.
These times include scripted review and exclude human waiting time.
The separate MCP drill used four identities. A reader could not prepare
a preview, an author could not approve it and a reviewer could not
execute it. A bad route, a broken worker and a migration with unknown compatibility
were denied. No equivalent native permission drill was run for the
other platforms. The native and common-driver timings cover different work.""",
                table(
                    ["Native stage", "Seconds"],
                    [
                        [k, n[k]]
                        for k in ("stage_s", "review_s", "promote_s", "recovery_s")
                    ],
                ),
                f"The additional failed cutover reverted and verified recovery in {n['late']:.3f} s. Cleanup was verified.",
            ]
        )
    if len(result.get("cpu", [])) == len(systems):
        intro, section = lines[0].split("## Sustained traffic with one app")
        glance = []
        for r in systems:
            d = r["densities"][0]
            m = next(x for x in result["cpu"] if x["name"] == r["name"])["loads"][1]
            passing = [
                x["rate"]
                for x in result["rechecks"]
                if x["name"] == r["name"] and x["loads"][2]["pass"]
            ]
            peak = max([d["confirmed"] or 0] + passing) or None
            glance.append(
                [
                    name(r),
                    peak,
                    m["platform_us"][0] if m["pass"] == 10 else None,
                    d["idle"]["platform"],
                    r["deploy"]["ready"][0],
                    r["git"]["total_s"][0],
                    r["agent"]["promoted"][0],
                ]
            )
        lines[:1] = [
            intro,
            """## At a glance

The highest passing five-minute run includes targeted retests.
It is an observed point, even when shorter windows failed.
Check the confirmation counts below before using these figures for planning.
The table uses median CPU per valid reply in the 4,000/s repeat, idle
platform memory with one app, and median seconds for each workflow.
The external promotion clock starts after the preview is verified.""",
            table(
                [
                    "System",
                    "Five-minute pass/s",
                    "CPU us",
                    "Idle MiB",
                    "Warm stable s",
                    "Git total s",
                    "Promote s",
                ],
                glance,
            ),
            "## Sustained traffic with one app" + section,
        ]
    return "\n\n".join(lines) + "\n"


if __name__ == "__main__":
    folder = Path(sys.argv[1])
    (folder / "REPORT.md").write_text(render(export(folder)))
