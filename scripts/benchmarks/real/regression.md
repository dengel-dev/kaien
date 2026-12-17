# Development regression runs

Use dedicated, disposable hosts and an isolated private network as in
[four.md](four.md). Keep a unique run ID, a budgeted external watchdog, and a
baseline inventory. The dedicated server fixture replaces Docker state.
Never run it on a shared machine. Use only synthetic data. Keep credentials
and provider inventory out of measurement archives.

## Proxy

Follow the [gap fixture](../proxy/gap/README.md) with two identical CPUs,
a separate load machine and the same Docker origin for all three binaries.
Name the portable Linux executable kaien-portable and retain kaien-trained
from train-controller.sh with the train-join profile and V3, RELR, LAYOUT
and COMPACT options. Record SHA-256 for both. In that fixture run

    sudo -n python3 -Bu -m gap.run --ip 10.213.88.31 --suite candidate --seconds 15 --rounds 3 candidate

For offline verification use `python3 -B -m gap.run --report candidate`.
Use the scored medians only where all three windows qualify. Report rejected
windows, client misses and warmup separately. Compare the same labels across
binaries. Fixed CPU is process time per valid response. Fixed PSS excludes
the origin. Peak throughput is from the separate saturation trial.

## Full platforms

Remove only the proxy fixture's origin and network before seeding the clean
Docker template. Record the Kaien executable hash and runtime options. For
the optimized arm use the trained controller, four workers, work stealing,
pool 128, fast HTTP/1, coalescing and mimalloc. Do not mix with portable
default results. The historical 0.9.0 template directory and version string
are not proof of artifact identity. Use the commit and executable digest.

Follow run-four.sh for each separate fresh installation. Transfer the
matching four.py and four_changes.py. Run `four.py PLATFORM --regression`
in the same isolated namespace instead of the full search. It preserves
the common windows and all 30 distinct Git builds under load, omitting the
adaptive capacity search. Verify with

    python3 -B regression.py kaien.jsonl dokploy.jsonl coolify.jsonl

The regression test measures delivery at a fixed offered load. Do not call
it maximum throughput. Each 6-second window needs 99.9% of scheduled slots
valid and p95 at most 20 ms. Separate unsent slots from unsuccessful
attempts. Platform cgroup CPU and working memory exclude engine and
workload. Host and stack figures have different boundaries.

## Optional cold workload

Reset a separate Kaien installation. Extend only the fixture certificate
SAN range from 1..49 to 1..100 in matched/install.sh before installation.
Transfer density.py beside four.py and run `density.py 100` in the same
isolated namespace with the TLS probe prepared for app.test. Restore the
standard certificate range before the next platform installation.

One always-on route shares the machine with 100 stateless HTTP apps. Measure
idle cgroups before and after the configured 30-second timeout, verify that
the containers actually stopped, then make one concurrent request per
hostname. Report nearest-rank p50, p95 and p99 time to a correct response
and failures separately. Cold requests run from the server with verified
TLS. Only the hot neighbour uses the dedicated remote generator. Do not
extrapolate the result to workers, databases or an untested preview count.

Verify the density capture with the same offline verifier. It recomputes
per-group working memory, CPU cores over each idle interval, cold response
percentiles and the three windows for the hot route. Check the neighbour's
misses and failed attempts separately even when every cold request succeeded.

    python3 -B regression.py density.jsonl
