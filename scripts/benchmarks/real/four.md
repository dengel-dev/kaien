# Four-platform application test

## Recheck without access to the hosts

From the evidence package root with Python 3.11 or newer:

    shasum -a 256 -c SHA256SUMS
    python3 -B scripts/benchmarks/real/four_report.py results | cmp - series.json
    python3 -B scripts/benchmarks/real/four_tables.py results | cmp - REPORT.md
    (cd scripts/benchmarks/real && python3 -B -m unittest)

The verifier rejects incomplete runs, changed executable hashes, unexpected
service accounting, different source histories, missing windows and wrong
served identities. A successful replay means the evidence is consistent.
Check individual verdicts and failure counts. Raw replies are verified at
the client. Offline replay cannot authenticate a capture on its own.

## Replay on isolated dedicated machines

Use the [dedicated setup](../dedicated/README.md) with two disposable
Debian 13 x86-64 hosts. Keep the same host roles throughout, record the
initial inventory and arm a separate watchdog for both machines, subnet
and network before provisioning. Run only on an isolated private network
with the documented firewall. The fixture replaces Docker state. Never
use a shared host. Reuse the pinned dependencies and the NMA-3144
unreleased inline Kaien executable. Keep the prior campaign separate.

Build the [paced client](paced.md) as probe and install it once as
probe/probe through the restricted client mechanism. The same binary
handles single- and dual-revision checks. Use server and client aliases
in the operator's private ssh file. Prepare the seeded server from
dedicated/node.sh and the benchmark tree, including the updated
matched/guest.py. Copy four.py and four_changes.py to the matching
scripts/benchmarks/real directory on the server. Keep probe and kaien
in the private operator directory, with BENCH_ID matching the disposable
host prefix. With REAL pointing at scripts/benchmarks/real, use:

    for arm in compose1 kaien1 dokploy1 coolify1 coolify2 dokploy2 kaien2 compose2; do
        bash "$REAL/run-four.sh" "$arm" </dev/null || exit 1
    done

Check the watchdog, disk space and remaining budget before each reset.
The separate fixed-rate follow-up uses dokploy3, compose3, coolify3,
kaien3, in that order. Run all four together or keep the primary series
alone. Only package the result JSONL files and two-executable .sha256
manifests. Exclude SSH configuration, credentials and provider inventory.
Verify scoped teardown against the original resources.

## Interpretation

- One synthetic nginx application, one route and a private registry.
  TLS 1.3, HTTP/1.1, a 1 KiB response, at most 128 concurrent requests
  and a queue of 128. Every scheduled request counts. Each fresh install
  must serve the expected application revision and exact image.
- From 4,000/s for six seconds, step to ten six-second windows at 48,000/s.
  Check the route, return to 4,000/s for six seconds, then compare ten
  six-second windows at that rate. Report every missed and invalid slot.
  The high-rate challenge can affect later CPU and memory. Quiet memory
  is a five-second pause after this traffic, not a cold-start measurement.
- Reset the load process and run the existing one-app capacity search in
  dedicated/campaign.py, including its own warmup and randomized fixed
  trials. The aggregate CPU and working memory comparisons include platform
  services and ingress. They exclude Docker, containerd and the app.
  Platform membership is listed in four_change_report.py. Working set
  subtracts inactive file pages. Results use medians of separate windows.
- Keep the client running during 30 sequential local Git builds with
  deterministic history, cached base images, no layer reuse, network
  disabled during build and a local registry push. The end check requires
  a stable route, deployment completion, image identity and the exact Git
  revision. Management status polling uses a one-second interval. The separate route probes use the ordinary guest.switch cadence.
  Per-change timing starts before creation of the local synthetic commit.
- Each change begins 100 ms into its first two-second measurement interval.
  Both adjacent response bodies are valid through the end of the last
  interval covering that change. Outside transitions only the current
  body's bytes count. Commit identity is checked separately. Do not
  interpret this as request-by-request proof of which image served a
  reply. Starts are aligned to a fresh interval. Samples have gaps.
  During deployments the platform counters exclude changing app cgroups,
  while whole-host busy CPU includes builds, daemons and retiring apps.
  Compose uses force-recreate of a single replica. Other platforms use
  the controllers and ingress configured by the existing fixture.
- A separate fixed-rate follow-up uses a fresh installation with the same
  warmup, ten 48k/s windows and five minutes at 48k/s even if short windows
  failed. Preserve the search results separately. An isolated passing soak
  is insufficient to qualify that rate. No selective retries.

## Replay the published captures

From this repository root, using CPython 3.14.4 for byte-identical floating
point summaries, run the following against the [December captures](ovh-four/results/).

```bash
set -eo pipefail
cd scripts/benchmarks/real/ovh-four
python3 -B ../four_report.py results | shasum -a 256 -c series.sha256
python3 -B ../four_tables.py results | cmp - REPORT.md
```

The [original archive](https://kaien.dev/benchmarks/ovh-four.zip) also
contains checksums and operator logs. Python 3.11 reproduced the tables
but differed in the last decimal places of some floating point sums.
