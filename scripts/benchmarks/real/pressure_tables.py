"""Generate review tables after independent offline validation."""

import json
import sys
from pathlib import Path

import churn
from pressure_report import analyze
from report_workloads import fmt, table


def tables(folder):
    data = analyze(folder)
    images = churn.validate(
        [json.loads(r) for r in (folder / "churn.jsonl").read_text().splitlines()]
    )
    print("""# Kaien | Repeated deployments and load sensitivity

14 December 2026 | Two dedicated OVH DE1 hosts | Debian 13 | Intel Xeon E-2288G

Base is the original 0.9.0 benchmark executable. Prior tracks active
requests to drain old routes. Inline carries the same token directly
on the selected endpoint. Prior and inline are unreleased. Tests use
synthetic data, fresh installations, one application and a private network.

## Image retention
""")
    print(f"""The 30 Git builds used {images["dependency_versions"]} dependency versions.
Of {images["dangling_before"]} dangling outputs, {images["removed"]} were
eligible for targeted removal. {images["retained"]} outputs remained after
the exercise. Dry-run estimate and measured layer change were
{images["candidate_unique_bytes"]:,} and {images["layer_bytes_released"]:,} bytes.
The fixture retained {images["builder_intermediate_ids"]} builder intermediates.
The verified rollback to trial {images["restored_trial"]} and return to the
latest revision succeeded before and after the exercise. Transition
probes with errors numbered {images["transition_probe_errors"]}.

This was an external redeploy of exact images on the disposable host.
The protection ledger includes synthetic references. The operator tool
only reports what would be eligible. It cannot authorize deletion.
""")
    table(
        [
            "Step",
            "Image layers (bytes)",
            "Registry (bytes)",
            "Other volumes",
            "Logs",
            "Disk used",
        ],
        [
            [
                k,
                v["layer_bytes"],
                v["registry_bytes"],
                v["other_volume_bytes"],
                v["log_bytes"],
                v["disk_used_bytes"],
            ]
            for k, v in images["stores"].items()
        ],
    )
    print("""Docker layer accounting excludes registry blobs, logs and volumes.
Whole-filesystem usage can move independently. No production pruning,
retention policy or registry garbage collection was enabled.

## Serving traffic while changing images

At 24,000 scheduled requests/s, median two-second window values are
shown. The switch series uses ten prebuilt image changes. Build runs
thirty clean Git changes in one external queue. Short windows have
small measurement gaps. Check both recovery and the endpoint separately.""")
    rows = []
    for name, b in data["bursts"].items():
        print(f"\n{name.capitalize()} finished the queue in {b['finish_s'][2]:.3f} s.")
        for phase in ["steady", "switch", "build", "settled"]:
            v = b[phase]
            rows.append(
                [
                    name + " / " + phase,
                    v["scheduled"],
                    v["missed"],
                    v["errors"] - v["missed"],
                    fmt(v["host_cores"]),
                    fmt(v["kaien_mib"]),
                    fmt(v["p95_us"], 1000),
                    fmt(v["p99_us"], 1000),
                ]
            )
    table(
        [
            "Run",
            "Planned",
            "Missed",
            "Failed sends/replies",
            "Busy cores",
            "Controller MiB",
            "p95 ms",
            "p99 ms",
        ],
        rows,
    )
    print("""Both cutover tests checked the old 12-second response, existing
WebSocket, fresh socket, retired container, restoration and pinned image
identity. The workload table reports medians of individual three-second
window percentiles after warmup. The SQLite test uses indexed reads.""")
    table(
        ["Run", "Valid", "Errors", "p95 ms", "p99 ms", "Platform CPU us", "Stack MiB"],
        [
            [
                name + " / " + k,
                r[k]["valid"],
                r[k]["errors"],
                fmt(r[k]["p95"], 1000),
                fmt(r[k]["p99"], 1000),
                fmt(r[k]["platform_us"]),
                fmt(r[k]["stack_mib"]),
            ]
            for name, r in data["apps"].items()
            for k in ["ssr", "api", "db", "ws"]
        ],
    )
    print("""## Isolation of lease cost

Elapsed nanoseconds per operation across all workers. The first cycle
was excluded and ten cycles were retained. This microbenchmark omits
network and upstream work. Resolve omits the safety mechanism.""")
    table(
        ["Threads", "Resolve", "Secondary lookup", "Inline"],
        [
            [k, fmt(v["resolve"]), fmt(v["secondary_lookup"]), fmt(v["inline"])]
            for k, v in data["lease_ns"].items()
        ],
    )
    print("""## 48,000 scheduled TLS requests per second

Qualification requires all ten short windows plus the long window to
pass independently. Each requires at least 99.9% valid responses with
p95 at most 20 ms. The two diagnostic rounds reverse order. Control
uses the original generator. Spin keeps the generator scheduler active.
Rows preserve the test order and all misses. Long-window CPU, memory
and tail latency are separate from short-window qualification.""")
    results = {**data["runs"], **data["pool"], **data["workers"]}
    rows = []
    for key, v in results.items():
        a, s = v["confirm"], v["soak"]
        rows.append(
            [
                key,
                str(a["pass"]) + "/10",
                a["missed"],
                str(s["pass"]) + "/1",
                s["missed"],
                a["errors"] + s["errors"] - a["missed"] - s["missed"],
                "yes" if v["qualified"] else "no",
            ]
        )
    table(
        [
            "Run",
            "Short pass",
            "Short missed",
            "Long pass",
            "Long missed",
            "Other errors",
            "Qualified",
        ],
        rows,
    )
    print("""### Five-minute measurements

CPU is platform microseconds per valid request. RSS and working memory
use different accounting methods. Wait is aggregate controller runnable
time waiting for CPU in ms per second across persistent threads. Tx is
the server private interface. Drops sums TCP listen and backlog drops.""")
    rows = []
    for key, v in results.items():
        s = v["soak"]
        rows.append(
            [
                key,
                fmt(s["p95_us"], 1000),
                fmt(s["p99_us"], 1000),
                fmt(s["platform_us"]),
                fmt(s["rss_mib"]),
                fmt(s["platform_MiB"]),
                fmt(s["wait_ms_s"]),
                fmt(s["tx_mbps"]),
                s["ListenDrops"] + s["TCPBacklogDrop"],
            ]
        )
    table(
        [
            "Run",
            "p95 ms",
            "p99 ms",
            "CPU us",
            "RSS MiB",
            "Working MiB",
            "Wait ms/s",
            "Tx Mbit/s",
            "Drops",
        ],
        rows,
    )
    print("""### First six-second window

Late means the generator was at least 1 ms behind schedule. Busy means
all 128 workers were active when a queued slot was missed. These counts
may overlap. The request percentile starts at worker dispatch. The
scheduled percentile also includes generator delay. The sampled
write-to-first-byte interval includes the network and upstream.""")
    rows = []
    for key in data["runs"]:
        r = json.loads((folder / (key + ".jsonl")).read_text().splitlines()[3])
        if "diagnostics" not in r:
            continue
        d = r["diagnostics"]
        rows.append(
            [
                key,
                r["missed"],
                d["misses_late_1ms"],
                d["misses_all_busy"],
                d["wake_us"]["max"],
                d["request_us"]["p95"],
                r["p95_us"],
                d["wire_us"]["p95"],
            ]
        )
    table(
        [
            "Run",
            "Missed",
            "Late",
            "Busy",
            "Max wake us",
            "Request p95 us",
            "Scheduled p95 us",
            "Wire p95 us",
        ],
        rows,
    )
    print("""### TLS pool and worker follow-ups

Exploratory runs on inline only. The pool tests use the same additional
socket tracking in both arms. Primed runs establish and verify 128
connections before the first short window after the 4k/s warmup.
Extra requests and elapsed time are reported separately.""")
    table(
        [
            "Run",
            "Extra valid",
            "Prime ms",
            "Ramp dials",
            "Reused sockets",
            "Ramp misses",
            "Short passes",
        ],
        [
            [
                k,
                (r["prime"] or {}).get("valid", 0),
                round((r["prime"] or {}).get("seconds", 0) * 1000, 2),
                r["ramp_dials"],
                r["ramp_reused"] if r["ramp_reused"] is not None else "-",
                r["ramp_missed"],
                r["confirm"]["pass"],
            ]
            for k, r in data["pool"].items()
        ],
    )
    print("""Only the disposable controller configuration changed between four
and six workers. Busiest refers to the largest CPU fraction of any
persistent controller thread, with no inference about which thread it was.""")
    table(
        [
            "Run",
            "First miss count",
            "Later misses",
            "Short passes",
            "Busiest short %",
            "Busiest long %",
        ],
        [
            [
                k,
                r["ramp_missed"],
                r["confirm"]["missed"] - r["ramp_missed"],
                r["confirm"]["pass"],
                fmt(r["confirm"]["busiest_pct"]),
                fmt(r["soak"]["busiest_pct"]),
            ]
            for k, r in data["workers"].items()
        ],
    )
    print("""See scripts/benchmarks/real/pressure.md for methods and replay.
These data describe this pair of hosts. They do not establish maximum
capacity, universal zero downtime or a production service guarantee.""")


if __name__ == "__main__":
    tables(Path(sys.argv[1]))
