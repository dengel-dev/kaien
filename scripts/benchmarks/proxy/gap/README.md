# NMA-3081 dedicated ingress procedure

Run Python commands from scripts/benchmarks/proxy for offline checks.
Use a recent Python 3 with tomllib and Go. No root privileges are needed
for these tests or replay.

```sh
python3 -B -m unittest gap.test_controller gap.test_memory gap.test_run
go test -race gap/main.go gap/main_test.go
go vet gap/main.go gap/main_test.go
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build -trimpath -o gap-probe gap/main.go
python3 -B -m gap.run --report ovh-3081-2026-12-13/fresh
```

## Isolated hardware

Before collecting results, run this on the Linux benchmark server from
`scripts/benchmarks/proxy`. Stop if it fails.

```sh
KAIEN_REQUIRE_NATIVE_PROCFS=1 python3 -B -m unittest gap.test_controller gap.test_memory
```

In a restricted sandbox the offline tests verify that missing huge-page
controls prevent launch and a missing memory rollup prevents reporting PSS.
The native check requires both features and verifies the child process
policy and live memory measurements.

Use the [dedicated fixture](../README.md) with two disposable bare-metal
hosts on one private network. The server requires at least eight physical
cores, the load host at least 12 logical CPUs. Both must have the same CPU
model. Use a single test account named debian on both, no live services
and no access to production credentials or data. The server needs a
verified SSH alias called probe on the private link. Put gap-probe, body
(1024 zero bytes) and the self-signed app.test certificate default.crt
in both the server fixture and the load host's kaien-probe directory.
Keep default.key only on the server. Copy runner.py, campaign.py,
profile_cpu.py and gap/ into the server fixture alongside nginx. Use
matching performance governors and keep unrelated jobs off the pair.
Check that clocks are synchronized before issuing the test certificate.

Use the same pinned Rust toolchain, Linux target, Cargo release profile
and lockfile policy for all builds. Build proxy_base from RC.1 (7c75a40)
using the same command as the bench variant. Install the Rust LLVM tools
and Debian mimalloc runtime for the optional experimental builds. For
the controller, first build ui/build using the package lockfile.

From the candidate checkout with FIXTURE pointing at the server fixture,
run these commands. The private server address is specific to this lab.

```sh
set -eu
ip=10.213.88.31
export PATH="/usr/sbin:$PATH"
bench=scripts/benchmarks/proxy
for variant in bench train; do bash "$bench/variants.sh" "$FIXTURE" "$variant"; done
(cd "$FIXTURE" && python3 -B -m gap.run --ip "$ip" --suite training --rounds 1 training)
for variant in pgo mimalloc pgo_mimalloc; do bash "$bench/variants.sh" "$FIXTURE" "$variant"; done
cargo build --locked --release -p kaien-core --bin kaien
install -m 755 target/release/kaien "$FIXTURE/kaien"
strip "$FIXTURE/kaien"
bash "$bench/build-controller-pgo.sh" "$FIXTURE"
cp "$FIXTURE/controller-pgo/kaien" "$FIXTURE/kaien-pgo"
cd "$FIXTURE"
for suite in clock fresh workers mixed; do
  python3 -B -m gap.run --ip "$ip" --suite "$suite" "$suite"
done
```

For the full controller, use only a clean disposable lab with Docker,
nftables and no existing kaien network, image or container. This lab
uses private client address 10.213.88.32. The controller runs with a
disposable UID and local Docker socket access, which is privileged.
Review the local fixture and all binaries before running it with sudo.
Use no other workloads on this machine. Never run this on a normal Kaien
installation. The helper limits ingress and egress for the test,
initializes a temporary SQLite database, seeds a running app, reloads
the route via the authenticated API and tests the TLS response. The
docker suite uses the same container for nginx and both Kaien builds.

```sh
tar -cf - gap-probe | sudo docker import -c 'ENTRYPOINT ["/gap-probe"]' - kaien-gap-app:local
sudo docker network create --internal kaien
sudo -n python3 -Bu -m gap.run --ip "$ip" --suite docker docker
# Keep the network and image until after any full training trials.
sudo docker network rm kaien
sudo docker image rm kaien-gap-app:local
```

The optional extra suite compares the 30-second idle timeout with the
library default and compares thin and fat link-time optimization (LTO).
Use the same training profile. Build after other trials and wait for
compilation to finish before measuring.

```sh
# Start from the checkout.
bash scripts/benchmarks/proxy/variants.sh "$FIXTURE" pgo_fat
cd "$FIXTURE"
python3 -Bu -m gap.run --ip "$ip" --suite extra extra
```

To compare the proxy-trained controller with an independently
controller-trained build, retain the same Docker network and image.
With the trusted candidate checkout and its UI build, run the following
before cleaning up the lab. Only /learn routes are used for training,
including the initial TLS probe. A clean SIGINT lets LLVM flush the
counters before disposing of the controller state. Use a new fixture for
each profile. Keep the profile inside this disposable lab.

```sh
bash scripts/benchmarks/proxy/gap/train-controller.sh "$FIXTURE" "$ip"
cd "$FIXTURE"
sudo -n python3 -Bu -m gap.run --ip "$ip" --suite full full
```

Run profiling separately. Discard raw perf data with the ephemeral lab.

```sh
python3 -Bu -m gap.run --ip "$ip" --suite profile --rounds 1 --seconds 12 profile
python3 -Bu -m gap.run --ip "$ip" --suite traffic-profile --rounds 1 --seconds 15 traffic-profile
for d in profile/*.data traffic-profile/*.data; do
  sudo perf script -i "$d" -F comm,pid,event,ip,sym,dso |
    c++filt -s rust | python3 -B profile_cpu.py --fold >"${d%.data}.folded"
done
```

Before exporting evidence, replace the machine hashes in every manifest
with consistent per-campaign salted hashes. Keep only the redacted
inventories, checked windows and summaries, build identities, training
checks and folded symbols. Destroy both hourly hosts and the temporary
network and confirm the provider inventory returned to baseline.

## Measurement rules

Each trial uses four physical cores for the proxy and four different
physical cores for the synthetic origin. SMT siblings are outside those
masks. The direct TLS control combines TLS and the handler on the first
four. It measures the round trip including client, network and handler.
Do not subtract p99 values. The client tracks scheduled start to body
validation, dispatch delay, queue delay and request time separately.
The means add. The percentiles generally do not.

The sleep and spin modes change only the pacing policy. Spin uses a
dedicated busy-waiting thread on the load host. At 5k/s, a dispatch
at least 200 us late is counted even when it completes. Queue overflow
counts as a missed request and an error. Each new load process warms for
two seconds before a timed window. Open load uses 32 slots. Peak uses
64 closed-loop slots, so it has no scheduled start backlog. All sessions
use verified TLS 1.3, HTTP/1.1 and byte checks, without compression or TLS
resumption. The short group forces a new TCP and TLS session per request.

Training uses /learn paths only, 50% dynamic JSON, 30% assets from 768
to 98304 bytes and 20% fresh connections. Evaluation uses the fixed 1 KiB
body at /, or /v2 paths with different bodies, 70% dynamic JSON, 20%
assets from 512 to 131072 bytes and 10% fresh connections. The 3076-entry
fixture exercises prefix lookup and fallback on app.test. Other host
entries add table size, not multi-tenant traffic. Caching is disabled.

The mixed suite rotates trial order and keeps the proxy process between
loads. Other suites restart the proxy for each measured window. The
process group includes nginx's master and workers. CPU uses user and
system ticks per verified response. PSS is the end-of-window proportional
set size, not peak memory. Controller PSS includes the entire application.
Reject incomplete campaigns and suppress a group's median if any of its
windows failed validation. Always inspect rejected rows and late dispatch
counts. Profile and training rows are excluded from performance summaries.

## RC.3 full-controller qualification

The [results](../../../../docs/proxy-benchmarks-08-rc3.md) include all
negative controls. From scripts/benchmarks/proxy, replay offline with
Python 3.11 or newer. The first goal command fails on the unpinned miss.
The second recomputes the successful candidate from the raw rows.

```sh
python3 -B -m unittest test_rc3_evidence gap.test_goal
python3 -B -m gap.goal ovh-rc3-2026-12-13/confirm
python3 -B -m gap.goal ovh-rc3-2026-12-13/pinned
```

For a new run use the disposable two-machine fixture above. Install the
exact RC.2 controller-trained binary as kaien-rc2 and the RC.3 gap-probe
on both hosts. Recreate the Docker image from that same probe. Keep the
kaien bridge until all trials finish. The placement suite also requires
Debian libjemalloc2. Use a fresh directory for each build. Copy the
contents of gap/ including goal.py into the fixture. The train-fast
mode applies the relay to the instrumented controller itself. Do not
reuse profiles across revisions.

```sh
# Start in the candidate checkout with the UI built.
bash scripts/benchmarks/proxy/gap/train-controller.sh "$FIXTURE" "$ip" train-fast
cd "$FIXTURE"
run_trial() {
  sudo -n python3 -Bu -m gap.run --ip "$ip" --suite "$1" --seconds "$2" --rounds "$3" "$4"
}
run_trial bounded 4 3 bounded
run_trial tune 8 2 cross
run_trial placement 8 2 placement
run_trial verify-fast-pin-mi-default 15 3 pinned
run_trial burst-fast-pin-mi-default 6 3 pinned-burst
sudo -n python3 -B -m gap.goal pinned
```

Run the historical negative controls separately. A failed trial exits
nonzero after writing evidence. Preserve failed trials and never continue
past an incomplete run without investigating it.

```sh
run_trial cold 3 4 cold
run_trial verify-fast-mi-default 12 3 confirm
run_trial burst-fast-mi-default 6 3 confirm-burst
```

The Python driver uses load-bounded for ordinary scheduled runs. The
Go transport limits concurrent reusable connections to eight, including
speculative dials. Workers waiting on that pool keep accumulating request
time. The 32-slot queue, 32 open workers, two-second warmup at the full
rate, TLS checks and 64 closed slots are unchanged. The separate fresh
transport opens a new connection per short request. load-legacy is the
original unrestricted control. The cold suite's load mode is a failed
four-permit experiment on waiters for GotConn. An issued dial could
outlive a permit. The original RC.2 procedures now use the bounded
client on rerun. Use load-legacy to study the old behavior directly.

The pinned controller runs with KAIEN_PROXY_FAST_HTTP1=1, four workers,
work stealing enabled, 128 keepalive slots, no explicit idle timeout,
no asset cache and the Debian libmimalloc3 runtime preloaded for this
process. campaign.pin_workers pins only the four Pingora threads to
different physical cores within the existing mask. run.py records their
masks before and after each window. The nginx workers and the RC.2
control share the same four-core budget in their respective trials.
The test records the allocator digest. No allocator is bundled in Kaien.

## RC.4 full-controller memory run

Use the same two disposable machines and verified Docker setup as RC.3.
Keep the RC.3 probe on both hosts and its original Docker image. Put the
archived RC.3 controller in the fixture as kaien-rc3. All comparisons
still use four physical cores for the proxy and four for the origin.

Use Debian 13 x86_64, libssl-dev, libmimalloc3, libjemalloc2 (screens),
binutils, the same Rust toolchain with LLVM tools and a built UI. Copy
the gap Python files, including base_pages.py, to the fixture. The
function ordering pass uses only nonzero block counts from disjoint
training. It matches them against the first PGO link and preserves their
relative order. The second link puts those functions together to avoid
mapping unrelated code at startup. The compact profile reduces the
size of controller, CLI and storage code while leaving the proxy and
TLS at their usual optimization level. RELR and these profile flags
are lab choices. Check the target loader and shared libraries before
moving any binary. No flags are applied to ordinary cargo builds.

```sh
# Start from a clean fixture and the candidate checkout.
unset OPENSSL_NO_VENDOR
KAIEN_BENCH_COMPACT=1 KAIEN_BENCH_RELR=1 KAIEN_BENCH_LAYOUT=1 \
  bash scripts/benchmarks/proxy/gap/train-controller.sh "$FIXTURE" "$ip" train-fast
cd "$FIXTURE"
ldd kaien-trained
readelf -d kaien-trained | grep '(RELR)'
sha256sum kaien-trained kaien-train kaien-rc3 full.profdata order.txt nginx gap-probe
# Use run_trial from the RC.3 instructions above.
run_trial pages 8 1 static
run_trial verify-fast-page-pin-mi-default 15 3 final
run_trial burst-fast-page-pin-mi-default 6 3 final-burst
sudo -n python3 -B -m gap.goal final
```

The footprint screen uses only RC.3. The memory and first pages screens
used a separate RELR build with vendored OpenSSL and no layout pass.
The ordered screen used the same training with the layout pass enabled.
The dynamic screen and compact verification use separate training with
OPENSSL_NO_VENDOR=1 and KAIEN_BENCH_COMPACT unset. They use the lean
mimalloc variant for confirmation. The static screen and final comparison
use vendored OpenSSL and the compact.toml build above. Never reuse
benchmark profiles from a different build. The first dynamic comparison
(matched) was rejected due to worker access errors when nginx spilled
responses to disk. Later runs use a fresh, private worker spool on each
nginx invocation. The original buffering policy is unchanged.

The page cases use a short-lived Linux launcher that disables transparent
huge pages for the process before exec. There is no global kernel change.
For the final mimalloc case use the equivalent launch below, only inside
the disposable lab, with the same configuration, private bindings and
firewall as controller.py. The harness pins the four Pingora threads to
separate physical cores after readiness and records their masks. The
command alone does not pin individual threads.

```sh
KAIEN_PROXY_FAST_HTTP1=1 KAIEN_PROXY_WORKERS=4 KAIEN_PROXY_KEEPALIVE_POOL=128 \
  KAIEN_PROXY_WORK_STEALING=1 \
  LD_PRELOAD=/lib/x86_64-linux-gnu/libmimalloc.so.3 \
  python3 -IS gap/base_pages.py taskset -c 0-3 ./kaien-trained start
```

The memory target uses the process group's end-of-window PSS at 5,000/s.
It is not a hard cap, RSS or a maximum over time. The executable and other
mapping breakdown is a second, untimed read for diagnosis. Linux divides
the cost of shared pages across users. Check both PSS and RSS before
sizing a deployment. The 64-slot throughput run has its own PSS sample.

## RC.5 matched nginx acceptance

Start from the isolated RC.4 lab described above with the original
Docker app and probe. Copy the archived RC.4 executable to kaien-rc4.
Keep a single controller in memory at a time. Verify x86-64-v3 support
on the dedicated server before enabling the opt-in v3 flag. Use the same
Rust toolchain, UI build, mimalloc and pinned four-core placement. Leave
the origin on its own four physical cores. The relay and TLS write
coalescing are opt-in. The benchmark checks the controller's coalescing
metric, relay counts, CPU affinity, load generator, origin and errors.

```sh
# Start with a clean fixture from the RC.4 instructions.
unset OPENSSL_NO_VENDOR
KAIEN_BENCH_V3=1 KAIEN_BENCH_COMPACT=1 KAIEN_BENCH_RELR=1 KAIEN_BENCH_LAYOUT=1 \
  bash scripts/benchmarks/proxy/gap/train-controller.sh "$FIXTURE" "$ip" train-join
cd "$FIXTURE"
sha256sum kaien-trained kaien-train kaien-rc4 full.profdata order.txt nginx gap-probe
# Use run_trial from the RC.3 instructions above.
run_trial reference 6 1 reference
run_trial speed 8 1 filters
run_trial verify-fast-v5-join-page-pin-mi-default 15 3 final
run_trial burst-fast-v5-join-page-pin-mi-default 6 3 final-burst
run_trial verify-fast-v5-join-page-pin-mi-default 15 3 repeat
run_trial burst-comparison 6 3 unrestricted
sudo -n python3 -B -m gap.parity final
sudo -n python3 -B -m gap.parity repeat
```

The driver returns a nonzero exit code for a rejected window after
saving the raw data and summary. Inspect the error, retain the failed
series and run the independent controls separately. The unrestricted
comparison uses the original uncapped client on all three proxies.
The 64-slot saturation test has no reusable connection cap in either
scored campaign.

The speed screen includes work stealing and single-worker connection
placement, with and without coalescing. Only full verification runs
count toward parity. The final launch is the RC.4 example with
KAIEN_PROXY_COALESCE=1 added. No host-wide page setting changes.
Train each revision independently. All scored windows use fresh
processes and separate training paths and sizes.

The parity command rejects incomplete campaigns and an incorrect RC.4
binary. It uses unrounded medians across matched 15-second windows,
checks peak throughput against nginx and RC.4 and checks CPU at 5k
against RC.4. The earlier CPU, PSS, throughput and p99 limits must
hold in every round. A separate field reports whether the candidate
matched nginx in every round. Also replay the unrestricted cold starts
before accepting a build. Hardware-specific medians do not establish
a general performance advantage.

## Release comparisons and unrestricted diagnostics

Build the current probe and place identical copies on both hosts. Recreate
the scratch Docker origin from that probe. Use a fresh private fixture with
the same synthetic certificates, network, authority checks, worker budget
and nginx binary described above. Verify the release checksums independently
before copying each extracted controller executable into the fixture.
For both versions, use the portable build without relay optimizations and
a separate x86-64-v3 build with the RC.5 pinned runtime settings. Confirm
hardware support first. Only the optimized tests need libmimalloc3.

| Suite | Controller files alongside nginx |
| --- | --- |
| release-08 | kaien-08 |
| release-08-fast | kaien-08-v3 |
| release | kaien-08 and kaien-09 |
| release-fast | kaien-08-v3 and kaien-09-v3 |

From the fixture, run each series independently. Keep the manifests and
rejected windows. Compare versions within each series. The release suites
use the original scored client settings. Check the SHA256 in each manifest
against the corresponding executable before attributing results.

```sh
run_trial() {
  sudo -n python3 -Bu -m gap.run --ip "$ip" --suite "$1" --seconds "$2" --rounds "$3" "$4"
}
run_trial release-08 15 3 compare08
run_trial release-08-fast 15 3 compare08-fast
run_trial release 15 3 compare09
run_trial release-fast 15 3 compare09-fast
```

For diagnosis, run a continuous five-minute mixed window with a two-second
warmup and no eight-connection cap. The 32-slot schedule, validation,
fresh TLS share, origin accounting and miss rejection still apply.
Each command uses a single proxy. Use the same duration for controls.
Choose 2 to 900 seconds per window. Tracing adds client work and the
results should be reported separately from scored comparisons.

```sh
run_trial soak 300 1 sustained08-fast
run_trial soak-portable 300 1 sustained08
run_trial soak-nginx 300 1 sustained-nginx
run_trial soak-09 300 1 sustained09-fast
run_trial soak-09-portable 300 1 sustained09
```

Inspect both warmup.trace and load.trace in windows.jsonl. Every verified
request contributes to three stage distributions in microseconds.

- assign covers worker start to the first connection assignment. It
  includes request preparation, pool wait and any required handshake.
- first_byte covers assignment through the first response byte. This
  includes sending, network, proxy and origin work, including any retries.
- body covers the first response byte through complete byte verification.

The longest map records the worst individual timeline for each stage,
including dispatch, worker queue and overall request. Span timestamps
are offsets from the window start. first_overflow_us reports the first
observed queue overflow, or zero. in_flight lists verified requests
observed in progress at that instant. An empty list cannot rule out
timeouts, transport failures or a scheduling pause. Treat the stages as
client observations. They cannot establish which process caused a stall.
