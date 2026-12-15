# Five self-hosted platforms on two dedicated servers

This experiment uses an isolated server for the system under test and a
second physical machine for the load generator. It does not time the WAN,
provisioning or a remote Git service. Only synthetic requests and Git
histories are used. Do not mix these measurements with the ARM64 trial
or with the standalone proxy throughput tests.

## Recheck without any infrastructure

From the repository or evidence-bundle root with Python 3.11 or later:

```sh
(cd scripts/benchmarks/matched && python3 -B -m unittest)
(cd scripts/benchmarks/dedicated && python3 -B -m unittest)
python3 -B scripts/benchmarks/dedicated/tables.py results
```

The input files are compose.jsonl, kaien.jsonl, dokploy.jsonl,
coolify.jsonl, dokku.jsonl, and native.jsonl. Summary triples are median,
minimum and maximum. CPU is microseconds of cgroup time divided by valid
replies. Platform includes ingress and platform dependencies. The engine
is Docker plus containerd. Stack adds apps and engine to platform.
Host busy time also includes interrupts, kernel activity and measurement
overhead. The separate generator reports its own CPU use in cores.
Working memory subtracts inactive file pages from cgroup memory. The
registry is excluded from stack. Window percentiles are scheduled time
to completion for valid requests. Medians of window percentiles are not
a global percentile. Failed and missed probes stay in the denominator.
The report retains the final route rechecks, including recoveries.

## Replay on new isolated hardware

Only use two newly rented, disposable Debian 13 x86-64 machines. Each
had one Xeon E-2288G with SMT, 64 GB nominal RAM and local SSD storage.
The private endpoints were 10.213.88.31 for the server and 10.213.88.32
for the client. A 10 Gb/s adapter speed is not an entitlement to that
bandwidth. Check clock synchronization and CPU models. Keep a separate
provider-side inventory and a deadline watchdog scoped to the new pair.
The scripts require root within the disposable server and move its Docker
and containerd data directories. Do not run these commands on an existing
host. Each run consumes additional disk space.

1. Restrict both public interfaces before installing the platforms. Allow
   SSH for the operator and return traffic for downloads. Filter forwarded
   traffic before Docker DNAT. Permit only the private server-to-client
   SSH probe command and client-to-server TCP 443. Use no production keys
   or data inside any workload. Never give either server the cloud API key.
2. Install docker.io, docker-cli, docker-compose, git, openssl, nftables,
   sqlite3, jq and python3. Use systemd with cgroup v2. The recorded
   Docker engine was 26.1.5 and Compose was 2.26.1. Save the verified
   disposable server hostname (kaien-perf-<12 hex digits>-server) as
   /run/nma-3062 and the firewall table as inet trial. Use a fresh host.
3. Put scripts/benchmarks, scripts/accept-previews.py, examples/preview,
   kaien and kaien.sha256 in /home/debian on the server. Use the reviewed
   portable 0.9.0 candidate (controller SHA-256
   407cf293fa217723dad095946cb55b42ea8f229562cdeeb93f8de661bb32dea0).
   The binary is excluded from the evidence bundle. Run
   `bash scripts/benchmarks/dedicated/probe.sh` on a Go build machine.
   Transfer the resulting Linux AMD64 probe to ~/probe/probe on the
   client. The debian user on the server needs a private SSH alias
   named probe pointing to the client with a verified host key. Restrict
   the temporary client key to the server private IP, no forwarding
   and the forced command `cd probe && exec ./probe 10.213.88.31`.
4. Run `sudo bash scripts/benchmarks/dedicated/node.sh prepare` once
   from /home/debian. The previous ARM64 host guard is adapted only in
   the temporary copy. A private UTS namespace supplies each fixture
   hostname. Neither the system hostname nor the original ARM64 fixture
   is edited. The stopped Docker and containerd stores form the template.
5. For each platform run the following from the operator workstation.
   SSH aliases below refer only to this pair. Rotate the first platform
   between campaigns. Check disk and time remaining between iterations.

```sh
set -eu
mkdir -p results
for t in compose kaien dokploy coolify dokku; do
  test ! -e "results/$t.jsonl"
  ssh server "sudo bash scripts/benchmarks/dedicated/node.sh reset $t"
  ssh server 'sudo cat /var/lib/nma-3062/work/data/certs/default.crt' | ssh client 'cat >probe/default.crt'
  ssh server 'sudo cat /var/lib/nma-3062/work/data/body-1' | ssh client 'cat >probe/body'
  ssh server "sudo unshare --uts bash -ec 'hostname lima-kaien-bench-$t; cd /var/lib/nma-3062/work; exec python3 -Bu /home/debian/scripts/benchmarks/dedicated/campaign.py $t'" >"results/$t.jsonl"
done
```

6. For native preview checks transfer the upstream BuildKit 0.35.2 Linux
   AMD64 archive to /home/debian (SHA-256 checked in builder.sh). Run
   `ssh server 'sudo bash scripts/benchmarks/dedicated/node.sh reset builder && sudo bash scripts/benchmarks/dedicated/builder.sh' >native.out`
   then `grep '^{' native.out >results/native.jsonl`. Keep operator
   logs private. Check the last record for cleanup. Verify the offline
   report and copy out only the synthetic samples. Destroy both servers,
   subnet and private network and verify absence in a fresh inventory.

## Protocol and interpretation

Each reset uses a separate copy of the clean stores, fresh application
state and dropped page caches. All four source images must match by ID
across installations. Dokku wraps the input, so it requires all inherited
layers to match. The probe checks the complete 1 KiB versioned body.
Exclude deployment zero. For ten warm changes report first correct body,
five consecutive matches in the final uninterrupted run and the platform's
terminal signal. The recovery drill separately deploys an incorrect version
then restores the previous one. There is one such drill per platform.

After settling at 1, 10 and 50 apps, sample idle working memory and run
six seconds of warmup at 4,000/s. One route receives traffic. Verify all
routes on growth. The client uses TLS 1.3, HTTP/1.1, 128 slots, 12 Go
scheduler threads and a two-second request timeout. Reuse connections.
Randomize 250, 1,000 and 4,000/s within each of ten one-second trials.
Search upward from 8,000/s. Stop after two failed higher rates or at the
160,000/s client cap, then bisect twice on a 250/s grid. A window passes
at >=99.9% correct and p95 <=20 ms. All ten must pass for that short rate
to qualify. Retest descending candidates in ten six-second windows. For
one app also require a continuous 300-second run at that rate. The other
densities measure shorter confirmation, not a five-minute soak. A passing
rate is a measured lower bound for this setup. A missed start can reflect
client scheduling, in-flight slot pressure or a slow system. Do not infer
a server-only ceiling from it. Retain all failed attempts.

For each of ten clean Git changes clone a local synthetic repository with
--no-local, verify a detached SHA, disable Docker layer reuse and build with
network disabled. Base layers are already present. Push to the loopback
registry, deploy with the platform adapter and verify the revision route.
This is a common external Git-to-image pipeline under the 50-app condition,
not a comparison of native Git integrations. It excludes third-party
source downloads, dependency installation and cloud registry latency.

The common agent harness builds ten API changes, runs each API on a loopback
preview port with a separate synthetic worker, verifies a unique job and
the commit, then deploys via the tested platform, checks the runtime, rolls
back to the known image and verifies another job. A broken worker must be
blocked. The harness owns the workers and the private preview, uses fixture
operator privileges and performs the rollback. Compose uses its CLI,
Dokku uses git:from-image, Dokploy uses its application API, Coolify uses
its deployment API with a fixture Traefik proxy, and Kaien uses its app API.
Do not attribute independent approvals or scoped native preview support
to any of these adapters. The separate native Kaien test uses the real
controller and BuildKit, checks signed receipts, replay, independent MCP
roles, access denial, rollback and cleanup. No human waiting time or model
inference is included. This is a synthetic workload without persistent
data. An image rollback does not reverse database or volume changes.

## Run log and repeat conditions

On 14 December 2026, the initial order was Compose with Caddy 2.11.9,
Kaien 0.9.0 candidate, Dokploy 0.31.12, Coolify 4.7.10 and Dokku 0.38.34.
The CPU repeat reverses this order. Application images are shared.
TLS 1.3, client settings and leaf certificate parameters are common,
with a new test key for each system. The first fixed-rate round varies
the order of rates per trial with the same seed across platforms.
The platform stacks have different default features and dependencies.
This is one server model, one architecture and one repeated small body.
It does not establish a hardware-independent performance multiplier.

The optional setup directory contains excluded calibration samples.
An initial Compose pilot failed because the generated web file was
unreadable. A corrected pilot checked deployment and worker handling.
An early calibration with a two-second 500/s warmup produced an unstable
4,000/s window. The final protocol uses a six-second warmup at 4,000/s
and checks two failing higher rates before narrowing the interval.
An initial native setup lacked BuildKit. A second completed CLI timing
but accidentally omitted test identities, so MCP authentication failed.
The native results use the full rerun with the test identities restored.
The raw CLI timings of the interrupted attempt are kept separately.
The controller check for migration risk uses unknown compatibility.

Coolify returned HTTP 429 during untimed expansion after the ten-app
measurements. The operator waited for the queue, resumed eight missing
app creations and thirteen missing deployment requests, and checked all
50 routes. No timed trial was repeated. Only for this particular partial
state, after verifying the last complete bracket is ten, run on the same
host without resetting and append the resumed rows:

```sh
ssh server "sudo -n unshare --uts bash -ec 'hostname lima-kaien-bench-coolify; cd /var/lib/nma-3062/work; exec python3 -Bu /home/debian/scripts/benchmarks/dedicated/resume_coolify.py'" >>results/coolify.jsonl
```

For each of the following repeats use step 5 from reset onward with
the listed arguments instead of `campaign.py $t`. Write each output to a
separate file. The untouched primary run always remains in the tables.

- If the ten or fifty-app confirmation passed at a higher rate, retest
  the highest such rate on a new one-app installation. Use
  `follow.py dokku 100` or `follow.py dokploy 20000` into
  `<platform>-follow.jsonl`. Test ten six-second windows and the full
  300 seconds even when confirmation failed. Check the final route.
- Before the Dokku retest, also try `follow.py dokku 250 --drain` and
  `follow.py dokku 500 --drain` separately into `dokku-drain-<rate>.jsonl`.
  Idle for 75 seconds before warming up at the target. No networking
  parameters are tuned. The lines in dokku-tcp.txt show UTC, local port
  range, tcp_tw_reuse, matching nginx error count, two redacted samples
  and counts by TCP state (06 is TIME_WAIT).
- To check CPU variation run `follow.py $t 4000 --cpu` into
  `<platform>-cpu.jsonl` in reverse installation order. Use ten six-second
  windows after a six-second warmup and no separate soak. The raw samples
  retain failures and components with zero valid replies have no CPU
  per reply. A failed window does not qualify as a speed result.

Offline regeneration detects repeat files by these names. In loads.csv,
run identifies the main, follow, drain or cpu series. The target column
disambiguates warmups for the extra series. No secrets, controller binary,
cloud provisioning tools or real customer workload are needed to analyze
the saved JSON data.
