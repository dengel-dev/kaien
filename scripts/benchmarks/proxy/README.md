# Kaien Pingora ingress comparison

[RC.3 performance results](../../../docs/proxy-benchmarks-08-rc3.md) cover the single-task relay,
worker placement and cold starts.

[RC.2 controller and nginx results](../../../docs/proxy-benchmarks-08-rc2.md) include
independent PGO traffic and load scheduling controls.

For NMA-3081, see the [RC.2 procedure](gap/README.md) with load timing
controls, independent PGO evaluation and full controller trials.

[Dedicated hardware results](../../../docs/proxy-benchmarks.md) and
[raw evidence](ovh-2026-12-13/) are available for the DE1 run.
Recompute the recorded results from the repository root with
`python3 -B scripts/benchmarks/proxy/study.py scripts/benchmarks/proxy/ovh-2026-12-13`.
The deployment drill is separate and its file is optional for ingress-only runs.

Compare the Linux Kaien proxy against Caddy, Traefik and nginx. The Rust
example runs the real Pingora listener and route table alone. It excludes
Docker, the admin UI, application builds, Railpack, registry pulls and
deployment. The baseline uses 1 KiB of zero bytes with no-store to isolate
ingress overhead. Separate profiles exercise a public PNG, warm caching
and high request rates.

## VM rehearsal on 13 December 2026

[Rehearsal data](rehearsal/windows.jsonl) and [inventory](rehearsal/manifest.json)
come from a disposable two-vCPU ARM64 Linux VM with a colocated client,
a debug build of Kaien, Pingora 0.9.1, Caddy 2.11.9, Traefik 3.8.0 and
nginx 1.26.3. The machine fingerprint is replaced with a common label.
The Mac was running other builds. No performance ranking is supported.

All four baseline configurations returned 200/200 and 1000/1000 correct
responses at 100 and 500 requests/s respectively. After warmup, the
four-worker Pingora trial reused 1200/1200 upstream connections and the
origin counted zero new TCP sockets. A one-entry pool reused 1199/1200.
Automatic sizing selected two workers. Its second window missed 64 starts
and was rejected. These short trials cannot establish optimal settings or
identify the cause of the missed starts.

## Dedicated experiment

Use two approved, idle, exclusive Linux machines of the same architecture
on a private network. Run as an unprivileged user in a new private directory
with a simple absolute path. Use existing host access. Reserve TCP 18443
for the load client and loopback ports 18080 and 19000 for the fixture.
Do not use a production or CI machine. Verify the host allocation, CPU
governor, power limits, physical link speed, background traffic, clock
sync and isolation separately. Record those facts with the results.
Machine ID and virtualization checks alone cannot prove exclusivity.

Both machines need Python 3.10+, systemd-detect-virt and readable procfs.
On the server, stage verified standalone binaries named caddy, traefik
and nginx in the fixture directory. Use matching versions for repeats.
Use the release build from a clean checkout. Build and stage the tools
before collecting any trials. For example, from the repository root with
FIXTURE pointing at that directory and the normal Cargo target path:

```sh
set -eu
test -n "$FIXTURE" && test -z "$(git status --porcelain)"
cargo build --locked --release -p kaien-proxy --example proxy_bench
cp target/release/examples/proxy_bench "$FIXTURE/"
go build -o "$FIXTURE/origin" scripts/benchmarks/proxy/origin.go
go build -o "$FIXTURE/rate" scripts/benchmarks/matched/rate.go
cp scripts/benchmarks/proxy/{runner,report}.py "$FIXTURE/"
printf '{"profile":"release","commit":"%s","sha256":"%s"}\n' \
  "$(git rev-parse HEAD)" "$(sha256sum "$FIXTURE/proxy_bench" | cut -d' ' -f1)" > "$FIXTURE/release.json"
cd "$FIXTURE"
umask 077
head -c 1024 /dev/zero > body
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
  -days 1 -subj /CN=app.test -addext subjectAltName=DNS:app.test \
  -keyout default.key -out default.crt
```

On the client, stage only rate, body and default.crt in a new
`~/kaien-probe` directory. Keep the synthetic TLS private key on the server
and out of the evidence. Run from the server with the real private IP and
an existing SSH alias for the client. The runner uses batch mode, verifies
the host key, checks matching fixture hashes and refuses a shared machine,
detected VM, missing release record or mismatched release digest. There
is no fallback to loopback.

```sh
python3 runner.py --dedicated --ip "$PRIVATE_SERVER_IP" --client "$CLIENT_ALIAS" trial-01
python3 report.py trial-01
```

The runner rotates six configurations across ten rounds. Each starts
fresh and warms for five seconds. Each receives two 30-second windows at
1000 and 5000 requests/s in alternating order. The extra Pingora profiles
change only worker sizing or the idle pool. Each run uses verified TLS 1.3,
HTTP/1.1, no redirects and up to 32 client connections. Upstream keepalive
is enabled with a nominal limit of 128 and a 30-second idle timeout.
Pool scope differs by implementation, particularly nginx per-worker pools.
Caddy, Traefik and nginx use automatic CPU sizing. Kaien uses four workers
unless running the auto variant. Cache and access logs are disabled.

Retain the generated configs, manifest, raw windows and summary. CPU time
comes from process group ticks including nginx workers. Memory is process
group proportional set size (PSS) sampled at the window boundaries, not a
peak. Latency runs from the scheduled start to completion. The client
counts missed starts, errors and byte mismatches. Reconcile valid requests
with origin counts and compare new sockets against Pingora reuse counters.
Inspect host and client utilization and unrelated CPU consumption. The
report refuses medians on incomplete, rejected or rehearsal evidence.
Report each rate separately, including errors and trial spread. High load
may require repeating the whole comparison on a more capable client.

For a functional rehearsal use `python3 runner.py --rehearsal smoke-01`
with all tools on one Linux machine. Rehearsal uses loopback only. Review
errors.log privately on failure. After preserving results, retire fixture
files and the test key. Run `python3 -B test_report.py` from this directory
to check the archived rehearsal and synthetic evidence validation.

## Additional profiles on a dedicated pair

These commands follow the same setup and run from the server. Place a
copy of ui/static/dengel-logo.png named logo.png in the fixture directory
and in the client's kaien-probe directory. The runner compares file hashes,
and the probe verifies each response byte. Use the same binary for all
profiles. Keep the synthetic TLS key on the server.

```sh
python3 runner.py --dedicated --ip "$PRIVATE_SERVER_IP" --client "$CLIENT_ALIAS" baseline
python3 runner.py --dedicated --ip "$PRIVATE_SERVER_IP" --client "$CLIENT_ALIAS" --profile image image
python3 runner.py --dedicated --ip "$PRIVATE_SERVER_IP" --client "$CLIENT_ALIAS" --profile stress stress
```

* Image runs five rounds at 500 and 1500 requests/s for ten seconds
  each, comparing all four proxies without caching. A fifth configuration
  names the exact image for Kaien's opt-in cache. After warmup, every
  scheduled request must hit the cache and the origin must see zero.
* Stress runs three rounds at 10000, 20000 and 40000 requests/s for ten
  seconds each. It uses the 1 KiB baseline payload. Include every failure.
  A two-core probe limit or scheduling backlog can cap the client before
  the server. Never infer proxy capacity from a failed load window.

Copy the manifest, summary, config files and windows.jsonl from each
output directory. Run `python3 -B scripts/benchmarks/proxy/study.py PATH`
from the checkout, where PATH contains the five profile directories listed below.
The script checks the exact set of profiles, rates, trials, proof of
separate hosts, matching binaries and image hash. It reports per-group
medians with minimum and maximum across windows. Treat rejected groups
as inconclusive. The baseline report remains independent of the other
profiles. Keep an interrupted run in its own directory.

## Closed-loop cross-check

Use the same private hardware, origin and fixture directory as the
baseline. Stage a copy of throughput.py next to runner.py. Build
`go build -trimpath -o load scripts/benchmarks/proxy/throughput/load.go`
and stage the identical load executable in the server fixture directory
and the client's kaien-probe directory. Both sides need the same 1 KiB
body and certificate as before. The client needs 12 available CPUs.
From the server fixture directory run

```sh
python3 throughput.py --ip "$PRIVATE_SERVER_IP" --client "$CLIENT_ALIAS" closed
python3 throughput.py --tuning --ip "$PRIVATE_SERVER_IP" --client "$CLIENT_ALIAS" tuning
```

These separate experiments keep 64 requests in flight, with a three-second
warmup and four 15-second trials per configuration. The first rotates
through all four baseline proxies. The second alternates fixed and automatic
Pingora worker counts. Client pressure, status or byte failures, host
saturation, or mismatched origin counts invalidate a comparison.
Do not mix closed-loop and scheduled latency percentiles.

The complete study expects five directories named baseline, image, stress,
closed and tuning. Keep the same machine fingerprints (or consistent
per-study pseudonyms) for the duration of a run.

## 0.8 paired performance campaign

Use the dedicated setup above, including both probes (`rate`, `load`) and
`logo.png` on both hosts. Keep these probes identical across releases. Copy
`campaign.py` and `runner.py` together. The server requires `taskset`,
procfs, CPU topology in sysfs, 8 physical cores, 16 logical CPUs for the
full sweep and writable tmpfs at /dev/shm. Start the experiment as an
unprivileged user on the isolated private pair.

Stage the current release example as `proxy_bench` with its release.json
and the reference release as `proxy_base`. Both examples must implement the
same stdin stats protocol. Use repeatable `--variant proxy_NAME` arguments
for additional server executables. Save source revisions, toolchain,
optimization flags, profile training inputs and any shared library hashes
separately. The binary digest for an executable wrapper covers only the
wrapper itself. For a full campaign with two extra builds, run

```sh
python3 -B campaign.py --ip "$PRIVATE_SERVER_IP" --client "$CLIENT_ALIAS" \
  --suite matched,builds,image,sweep --variant proxy_fat --variant proxy_native \
  --rounds 2 --seconds 15 trial-08
python3 -B campaign.py --report trial-08
```

Each suite can run alone with its own output directory. Reserve variant
arguments for invocations that include builds. Three seconds per window
and one round suffice for a smoke check. For comparisons use repeated
15-second windows. Every window has a separate three-second warmup.
Configuration order rotates per round. The order of scheduled and
closed-loop measurements alternates. Origin and proxy restart for each
configuration in each round.

- `matched` measures Kaien, Caddy, Traefik and nginx over TLS 1.3 and
  HTTP/1.1 at 64 closed-loop slots, then 5000 scheduled requests/s with
  the existing 32-slot rate probe. Each proxy is restricted to the same
  four physical cores, one logical CPU per core. Kaien and nginx use
  four workers, and the Go proxies have GOMAXPROCS=4. The loopback
  origin uses one logical CPU from each remaining physical core.
- `builds` uses that same CPU budget and both workloads for the reference,
  current release and requested extra builds.
- `image` applies that CPU budget at 1500 scheduled PNG requests/s.
  Every proxy has a forwarding-only row. The additional warm-cache rows
  use Kaien's exact URL allowlist and nginx proxy_cache on fresh tmpfs.
  The stock Caddy and Traefik configurations have no response cache
  configured. Only compare warm caches to each other. Warmup must reach
  the origin, then every timed PNG must verify byte-for-byte without a
  single origin request. nginx process PSS excludes separate tmpfs storage.
- `sweep` runs the 64-slot workload with 2, 4, 6, 8, 12 and 16 workers,
  both with normal scheduling and with one worker per assigned logical
  CPU, using distinct physical cores before SMT siblings. Pinned runs
  restrict the process CPU mask and bind each proxy worker thread.
  The origin retains the full host mask in both modes. It can compete
  with the proxy, especially at 16 workers. This measures a shared-host
  tradeoff separately from the fixed-budget comparison.

Preserve manifest.json, windows.jsonl, summary.json and generated configs.
The summary gives medians and ranges by configuration and load type,
including process-group user and system CPU time, combined proxy and
origin CPU time, verified requests per CPU second, end-of-window PSS and
latency. Counts refer to timed windows only. The rate probe counts missed
starts in its errors total. The report separates these from responses
that failed validation or transport. An incomplete report fails, and any
rejected window suppresses its group's medians and causes exit status 2
after the summary is written. Keep failed attempts alongside any rerun.
A short run or a closed-loop result cannot establish peak capacity.

### Reproduce the 0.8 compiler and CPU experiments

Use a fresh dedicated Linux fixture as above. Install the Rust compiler
and its matching llvm-tools component, Linux perf, GNU binutils,
libjemalloc and libmimalloc. The script keeps release symbols for perf.
The workspace already sets ThinLTO and one code generation unit in
.cargo/config.toml. Build the previous revision's example under the same
profile with CARGO_PROFILE_RELEASE_STRIP=none as proxy_base. Keep its
source tree and build outputs separate. Run these from the candidate
workspace root with FIXTURE set to an absolute directory.

```sh
tool=scripts/benchmarks/proxy
cp "$tool"/{runner,campaign,profile_cpu,flame}.py "$FIXTURE/"
for kind in bench jemalloc mimalloc train; do
  bash "$tool/variants.sh" "$FIXTURE" "$kind"
done
(
  cd "$FIXTURE"
  python3 -B profile_cpu.py --ip "$PRIVATE_SERVER_IP" --client "$CLIENT_ALIAS" --binary proxy_train training
)
for kind in pgo fat cgu16 native; do
  bash "$tool/variants.sh" "$FIXTURE" "$kind"
done
```

Record the bench binary digest and revision in release.json as above.
Use --variant proxy_pgo, --variant proxy_fat, --variant proxy_native,
--variant proxy_cgu16, --variant proxy_jemalloc and --variant proxy_mimalloc
with the builds suite. Preserve the allocator library hashes in addition
to the wrapper hashes. The native executable is host-specific. Training
reuses the synthetic route for 15 seconds. It gives no evidence about
other workloads.

For a separate diagnostic run in the fixture, repeat for proxy_base and
proxy_bench at four workers, plus proxy_bench at 16 workers. Use a unique
output directory each time. This uses sudo for process-scoped perf on
the disposable host. Retain the folded symbols and validation counts.
Leave raw perf samples on the disposable host.

```sh
python3 -B profile_cpu.py --ip "$PRIVATE_SERVER_IP" --client "$CLIENT_ALIAS" --binary proxy_bench --workers 4 rc4
python3 -B flame.py rc4/cpu.folded "Candidate with four workers" rc4.svg
```

The graph is sampled CPU time under a 64-slot workload. Unknown symbols
and incomplete stacks limit attribution. Do not mix those runs or PGO
training with the timed comparisons.

### Confirm a selected build

These additional suites run separately from the original build comparison.
Use variants.sh to prepare bench, train, pgo and mimalloc as described
above. Keep the same trained proxy and allocator library throughout.
The combined wrapper selects the PGO binary and mimalloc via LD_PRELOAD.
Keep that wrapper and its libraries on the disposable host.

```sh
bash scripts/benchmarks/proxy/variants.sh "$FIXTURE" pgo_mimalloc
cp scripts/benchmarks/proxy/campaign.py "$FIXTURE/"
(
  cd "$FIXTURE"
  python3 -B campaign.py --ip "$PRIVATE_SERVER_IP" --client "$CLIENT_ALIAS" \
    --suite fresh,efficiency,scale --seconds 15 --rounds 3 followup
  python3 -B campaign.py --report followup
)
```

The fresh and efficiency suites start different processes before the
5,000/s and 64-slot tests. Both use the same four-core budget and
compare the previous binary, portable candidate, PGO and PGO with
mimalloc. Scale tests both PGO configurations at 4, 6, 8 and 12 workers
without pinning, with origin and proxy sharing the host. Include the
underlying proxy and library digests when reporting wrapper results.

To build an experimental Linux controller from that training profile,
first build the UI in the same checkout. Then run the following command
after all timed tests end.

```sh
bash scripts/benchmarks/proxy/build-controller-pgo.sh "$FIXTURE"
```

This checks training completion, runs release-mode HTTPS acceptance
tests and creates a checksummed controller in controller-pgo. It uses
the system allocator. Use only a trusted local profile generated for the
same source, toolchain and platform. This process does not change the
normal controller build. The trained example and full controller are
separate binaries. Measure your own traffic before choosing a build.
