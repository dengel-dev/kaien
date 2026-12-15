# Kaien pressure and retention follow-up

Use an extracted evidence archive to replay the results on Python 3.11+.
Run from the root of the archive.

    shasum -a 256 -c SHA256SUMS
    python3 -B scripts/benchmarks/real/pressure_report.py results | cmp - pressure.json
    python3 -B scripts/benchmarks/real/churn.py --verify results/churn.jsonl | cmp - churn-summary.json
    (cd scripts/benchmarks/real && python3 -B -m unittest)

The JSON triples are median, minimum and maximum. Missing observations
are null. Passing the offline checker means the evidence is consistent.
Check every run's qualified flag separately.

## Direct step from 4,000/s to 48,000/s

For the independent load-client comparison, use [the paced client](paced.md)
and an unchanged build from dedicated/probe.sh. The four fresh installs
use original1, paced1, paced2 and original2 in that order. Keep the same
server executable, fixture images and worker configuration for all four.
Use the isolated setup below and copy pressure.py to the server. Place
probe, paced-probe, inline-kaien and inline-kaien.sha256 in the private
operator results directory. With REAL pointing to scripts/benchmarks/real,
run from that directory of results:

    for arm in original1 paced1 paced2 original2; do
        bash "$REAL/run-pressure.sh" "$arm" inline </dev/null || exit 1
    done
    python3 -B "$REAL/qualification_series.py" . > series.json
    python3 -B "$REAL/qualification_series.py" . --markdown > REPORT.md

The wrapper checks the remote client and controller against local binaries
before each trial. Keep each .sha256 alongside its .jsonl. Never include the
operator SSH config or credentials in the shareable results directory.
Both report commands recompute all four verdicts. Exit zero requires both
paced trials to pass. Check original_qualified separately. The same
monotonic server clock across trials establishes order. No reboot is
permitted between installs. Recheck one trial with:

    python3 -B "$REAL/qualification.py" --client paced paced1-inline.jsonl

The independent client spends the ordinary 24,000 warmup requests opening
and reusing TLS sessions. There are no extra requests to precondition the
server. Report the cost and validity of warmup separately. A short window
may lose at most 288 of its 288,000 scheduled requests and must also meet
the p95 limit. A passing window need not have zero misses. The original
client is a control for the complete generator change. This comparison
alone cannot attribute improvement to a single pacing or pooling decision.

## Dedicated replay

Follow the [dedicated setup](../dedicated/README.md) through step four,
with the private client SSH command, fresh pair and separate teardown
watchdog. Use only disposable hosts. The reset script replaces Docker
state. Use ssh aliases server and client via the operator's private ssh
configuration file in the results directory. Export BENCH_ID matching
the disposable host prefix. Never package the operator's files. Keep
the pre-run account inventory outside the machines. Verify instance,
subnet and network removal after copying the outputs.

1. Prepare the original 0.9.0 benchmark executable as kaien, the first
   drain change as next-kaien, and the endpoint lookup change as
   inline-kaien. Use locked release builds with the same embedded UI.
   Copy all three and the corresponding sha256sum files to /home/debian
   on the server. They are identified in verification in the archive.
   Leave the defaults intact. Transfer the real Python drivers alongside
   the dedicated scripts. Check that the host and proxy tests
   work first. For the isolated lease cost, run the proxy library test
   binary in release mode on the idle client with
   --ignored --nocapture --test-threads=1 request_lease_cost.
   Retain each line from lease_sample onward in lease.txt. Each thread
   performs 100,000 operations, rotating lookup-only, secondary lease
   lookup and direct acquisition in one binary. Drop the first of eleven
   cycles. Units are elapsed nanoseconds divided by aggregate operations.
   Eight-worker results describe throughput, not per-request latency.
2. Run [the 30-change retention drill](churn.md) on the inline candidate
   with the real local Docker engine. Write churn.jsonl. Its deletion
   branch is confined to this exercise. The [operator utility](retention.md)
   is always read-only and requires reviewed evidence for a plan.
3. Build the [load clients](generator.md). Use the original dedicated
   executable as probe. Build diagnostic.go with -ldflags '-X main.pacer=sleep'
   as sleep-probe and '-X main.pacer=spin' as spin-probe. For each of
   the twelve phase and variant pairs in order, use a fresh reset via
   run-pressure.sh, which also transfers the client and certificate.
   Run from a fresh private operator directory. The working directory
   should contain the probe files, ssh configuration and order.

    PYTHONPATH="$P" python3 -c 'from pressure_report import order; print(*order(),sep="\n")' > order
    while read -r arm variant; do bash "$P/run-pressure.sh" "$arm" "$variant" </dev/null || break; done < order

   Here P is the absolute scripts/benchmarks/real directory. The first
   two rounds are a seeded shuffle and its reverse. The control client
   retains the existing Go generator. Spin is a separate pacing control.
   Interpret within-client differences only. Instrumentation has a cost.
4. Repeat the 24k/s [build and switch series](README.md) on prior and
   inline, replacing burst-probe with the diagnostic client built using
   -ldflags '-X main.mode=burst'. Store burst-prior.jsonl and
   burst-inline.jsonl. For the application cutover use the pinned Node
   base in verification/node.ref and real/measure.py kaien --hold as in
   the earlier campaign. Run inline then prior with the same two images,
   saving real-inline.jsonl and real-prior.jsonl.
5. The remaining trials are exploratory. Use build-primed.sh to build
   primed-probe. On the inline candidate, invoke run-pressure.sh with
   each of ordinary1 primed1 primed2 ordinary2 as argument one, inline
   as argument two. They use the same additional socket counters. The
   only change between the two treatments is the explicit prime command
   after the ordinary 4k/s warmup. Keep all its time, requests and
   failures. Observe connection reuse in the first measured window.
6. On the inline candidate only, repeat with four1 six1 six2 four2 and
   the uninstrumented probe. The optional KAIEN_BENCH_WORKERS override
   in dedicated/node.sh affects only the temporary copy of fixture.sh
   on that reset. The final row checks the selected process environment.
   For this follow-up the host sampler also records the longest-running
   matched thread in each window. It does not identify a specific worker.

## Interpretation

Warmup is six seconds at 4,000/s. Each of ten six-second windows plus
one 300-second window must independently achieve at least 99.9% of
scheduled replies with p95 <= 20 ms at 48,000/s. Keep every failure
including unsent generator slots. Measure from scheduled time to a
byte-verified 1 KiB HTTP/1.1 reply over TLS 1.3. Counters for late
generator wakeups and busy workers can overlap. Request duration and
sampled first-byte timing include network transit and upstream service.

Host measurements use the private server interface and host TCP counters.
Listen drops, overflows and backlog drops are counts, not a latency
estimate. Linux schedstat wait includes runnable time awaiting CPU for
threads present at both boundaries. This excludes short-lived threads
and does not measure application queue time. RSS uses VmRSS. Working
set uses cgroup memory.current minus inactive_file. The two have different
accounting scopes. Report both. Controller CPU is cgroup microseconds
per valid response. Network Mbit/s includes protocol overhead. These
are single-app observations, not maximum capacity or production SLOs.
