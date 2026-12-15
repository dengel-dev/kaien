# Application and promotion benchmark

For dedicated campaigns, see [the four-platform comparison](four.md),
[pressure tests](pressure.md),
[48k/s qualification](pressure.md#direct-step-from-4000s-to-48000s),
[image inventory](retention.md) and [the rollback drill](churn.md).

This follow-up to the dedicated campaign tests one application on a
fresh install of each system. Each cohort runs serially. A fixed load
shows behavior at that load only. It does not find the throughput limit.

## Offline validation

From the repository or evidence root, use Python 3.11 or newer.

```sh
(cd scripts/benchmarks/real && python3 -B -m unittest)
python3 -B scripts/benchmarks/real/evidence.py results > regenerated.json
```

Triples are median, minimum and maximum. Missing timings are null.
The validator rejects incomplete or duplicated samples, mismatched Git
histories within arms, incorrect image transitions, reused jobs, CPU
counter resets and unverified restoration. It records errors even if all
requests failed. A lost in-flight connection in the control is a recorded
observation. A loss in the patched controller fails the continuity check.

## Reproduce the setup

Follow steps 1-4 of [the dedicated setup](../dedicated/README.md).
Use only fresh, disposable Linux hosts on the specified isolated subnet.
Reset replaces Docker state and stops services. Keep a separate provider
inventory, a deadline watchdog and enough disk for archived snapshots.
Use only synthetic data. Never copy provider secrets into either guest.
Use the same pinned platform images and Go generator. Install Node and
ws on the client (20.19.2 and 8.18.1 in the recorded run). Use the same
verified SSH aliases and restricted probe command as the prior campaign.
All paths below are relative to /home/debian on the server unless noted.

1. Copy scripts/benchmarks/real to the server without node_modules or
   .next. Keep both verified controller binaries on the server with
   their SHA-256 files. Use the original 0.9.0 benchmark binary for
   original and before, then the release build with the controller
   changes for kaien, after and shutdown. Build with locked dependencies,
   the same embedded UI and the portable x86_64 Linux target. Check
   sha256sum -c before installing the required binary with mode 755 at
   /var/lib/nma-3062/template/kaien-0.9.0-linux-x86_64/kaien.
2. Before each arm use `sudo bash scripts/benchmarks/dedicated/node.sh reset $t`.
   Run the driver from the operator as in step 5 of the dedicated setup.
   Substitute the appropriate platform, driver and arguments. Save stdout
   unmodified as results/<label>.jsonl and keep stderr separate.

```sh
ssh server "sudo -n unshare --uts bash -ec 'hostname lima-kaien-bench-$t; cd /var/lib/nma-3062/work; exec python3 -Bu /home/debian/scripts/benchmarks/$driver $t $args'"
```

3. Use real/compare_changes.py with no extra arguments for before, after,
   shutdown (t=kaien) and dokploy-shutdown (t=dokploy). Copy the original
   examples/preview/app.py from b7cfdc7 to the server for the first two
   arms and the SIGTERM-aware version for the last two. The evidence
   bundle includes both. Use the same Dockerfile throughout. Compare ten
   warm image changes after bootstrap, a bad-content recovery drill, ten
   local clean Git changes (same builder, no layer cache), and ten
   preview, promotion and restoration cycles with distinct worker jobs.
   A separate broken worker must be blocked before promotion. The agent
   is a deterministic external driver. Timing excludes model inference.
   The fixture keeps the old worker available for recovery. The source
   change to Python PID 1 is measured separately from controller drain.
4. Build the application once with `sudo bash scripts/benchmarks/real/build.sh`
   after the deployment arms. Set BASE to the digest in node.ref to
   reproduce the base. Both revisions share the same production Next.js
   build. Only the revision environment differs. Replace ~/probe/probe
   on the load generator with executable probe.cjs. Run real/measure.py
   in order original, kaien, dokploy, compose, coolify, dokku, prefixing
   result names with real-. For original and kaien use t=kaien and
   args=--hold. Otherwise t is the label and args is empty. After each
   reset, before starting the driver, run the following.

```sh
ssh server "sudo docker load -i /var/lib/nma-3062/workloads.tar && sudo sh -c 'sync; echo 3 >/proc/sys/vm/drop_caches'"
ssh server 'sudo cat /var/lib/nma-3062/work/data/certs/default.crt' | ssh client 'cat >probe/default.crt'
```

   Every system serves the same initial image. Dokku inherits its layers
   in a derived image. The test checks a dynamic 24-row Next.js page at
   40/s, JSON with 32 values at 300/s, an indexed sum over 256 of 65,536
   local SQLite rows at 200/s, and 100 echoes/s on one WebSocket per
   window. These are separate workloads. No external database, writes,
   connection fan-out or browser asset waterfall is measured. Rotate
   workload order, discard the first one-second window per workload and
   retain ten three-second windows. TLS and response checks are enabled.
   Up to 32 operations can be outstanding, with a three-second timeout.
   The WebSocket handshake precedes the message timer. A handshake
   failure counts as all scheduled echoes failing. Latencies include
   client scheduling delay from the intended start to valid completion.
   Report medians of window percentiles. Use cgroup CPU per valid reply
   and memory minus inactive file pages at window end. Stack includes
   Docker, containerd and the app. Platform excludes those components.
   Exclude the registry, generator and host overhead from both.
5. The Kaien arms also open an old WebSocket and a twelve-second HTTP
   request. Check the socket six seconds after five new-revision
   replies. Record both old replies and the new socket version, wait for
   old-container removal, and verify restoration by image and version.
   This single drill cannot guarantee continuity in every failure mode.
6. Restore the Go probe and transfer both the fresh certificate and
   body-1 as in step 5 of the dedicated setup. On two new resets,
   run dedicated/follow.py with t=kaien and args=48000, for peak-original
   and peak-kaien. Check ten six-second windows and one continuous
   300-second window. Each needs >=99.9% valid responses and <=20 ms p95.
   Validate the ending route and inventory, archive only synthetic data,
   then destroy the pair and private network and verify absence.

## Image churn under load

Run this as an additional pair of clean Kaien resets with curl installed
on the server, once with each binary. Use `bash scripts/benchmarks/real/burst-probe.sh`
on the build machine to create burst-probe and install it as the executable
probe on the private client. As in step 6 transfer the certificate and
data/body-1 to probe/body. Also transfer data/body-2 and data/body-3 to
probe/body-2 and probe/body-3. Use real/burst.py with no arguments, writing
burst-original.jsonl and burst-kaien.jsonl. Validate the entire dataset
before teardown.

The generator schedules 24,000 HTTPS requests/s in back-to-back two-second
windows. There are small gaps to summarize the previous window and read
counters. Discard one warmup, sample ten steady windows, switch ten
prebuilt images, then build and deploy thirty distinct local Git changes
one at a time without think time. Finish with ten more steady windows.
The three permitted 1 KiB responses are checked byte for byte. Separate
probes verify each transition, the runtime image and, for new builds,
the exact Git commit via /revision. Traffic validity alone cannot detect
an out-of-date response. Keep missed client slots distinct from attempted
requests that returned an error or invalid response.

Queue time starts with all thirty changes ready in an external FIFO. This
is a compressed same-app burst, not an observed PR arrival distribution,
a native admission test, or a test of signed Dengel commands. Warm switches
reuse two prebuilt images. Builds rotate three tags, share the cached base
and change only small layers. Do not extrapolate bytes to large dependency
changes. Count retained input IDs, dangling input IDs, and all containers
before and after. LayersSize is Docker's aggregate image-layer accounting,
excluding registry blobs, logs and other volume contents. No prune is run.

Read host busy CPU (including builds, transient apps and background work)
and MemAvailable alongside the persistent controller and engine cgroups.
CPU cores are consumed CPU seconds divided by wall seconds. Working memory
is sampled, not an allocation peak. Compare within each installation.
Faster deployments cluster the same work in less time, so report both
instantaneous impact and total time exposed. Short baselines and sequential
installation order limit causal attribution. Retain all errors.

For the order check after the burst, reinstall the original Go generator
and repeat step 6 with the controller order reversed. Write reverse-kaien
and reverse-original. Keep both pairs. This follow-up was added after the
initial confirmation windows varied. Do not pool or select the best run.

Generate the Markdown report with
    python3 -B scripts/benchmarks/real/report_workloads.py results > REPORT.md
from the evidence root.
