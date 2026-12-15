# Matched deployment experiments

Run only on synthetic data inside empty disposable Linux ARM64 fixtures with
private networking, no host mounts, no automatic port forwarding and no cloud
or production credentials. Hypervisor, Docker and BuildKit must be trusted.
The guest scripts require root inside those fixtures. Never install platforms
side by side. Keep the fixture private until destruction, including the test
registry and the Coolify test listener.

## Read the evidence offline

From this directory, run `python3 -B -m unittest` and
`python3 analyze.py samples/*.jsonl`. A three-number array gives median, min
and max, in that order. Each load group has ten windows. Counts are totals.
The analyzer rejects missing pairs, unexpected responses, unmatched images,
counter resets and incomplete runs. No packages are needed.

## Railpack

Use a fresh 2 vCPU / 3 GiB Debian 13 ARM64 Lima instance named
`kaien-bench-builder` with Docker 26.1.5, Python 3, OpenSSL, Git, curl,
CA certificates and the [Kaien builder](../../../docs/railpack.md).
Use the release tools below. The third column is the archive SHA-256.

```text
railpack  0.46.1  caec7d54b001862d87df480fe6b1d27991bc91910c16dfbc4cb4e65179d355ba
buildkit  0.35.2  57def7822b3159b49843bcce41adde80f5622d0f28352acd5779a082b6ab9eb1
```

The service uses the dedicated Unix socket below with the OCI worker,
bridge network and CNI binaries. Transfer a clean copy of these scripts,
`scripts/accept-previews.py`, `examples/preview` and the Linux ARM64 Kaien
0.7.6-rc.1 release binary into /var/tmp, preserving relative paths.
The example commands run as root in the builder guest.

```bash
set -eu
cd /var/tmp
export KAIEN_BUILDKIT_HOST=unix:///run/kaien-buildkit/buildkitd.sock
bin=/var/tmp/kaien-0.7.6-rc.1-linux-arm64/kaien
bench=/var/tmp/scripts/benchmarks/matched
"$bin" doctor --builder railpack
mkdir pilot split
(cd pilot && python3 "$bench/builder.py" --shared)
(cd split && python3 "$bench/builder.py")
cp pilot/timings.jsonl pilot.jsonl
cp split/timings.jsonl split.jsonl
KAIEN_TEST_DISPOSABLE=1 python3 -u "$bench/preview.py" "$bin" >preview.log
grep '^{' preview.log >preview.jsonl
python3 "$bench/analyze.py" pilot.jsonl split.jsonl preview.jsonl
```

The Node microbenchmark calls Railpack and BuildKit directly. The fixture
checks both the dependency and the served revision. Timing starts at plan
creation and includes export, Docker import and start through the first
correct HTTP body. It excludes Git checkout, registry push and ingress.
One mount prefix changes on every new tree. The other is stable inside
this one trusted fixture. The shared pilot uses identical bytes. The split
experiment changes the final whitespace byte of package.json between arms,
so COPY and npm layers have distinct inputs. Both use a shared worker,
local Docker daemon and base layers. Order alternates by pair number.
An edit always uses the same package file as its arm's seed. The dependency
case also changes the application version to force install work. These are
two families of synthetic changes, not a series of unique dependency upgrades.
The first seed includes cold downloads. Exclude both seeds from medians.

The preview experiment runs the Kaien binary. It removes the example
Dockerfile inside the synthetic repo and supplies a Python version,
requirements and Procfile. Automatic selection then uses Railpack. Each
stage includes the duplicate-create check, Docker inspection, access denial
and route and worker verification. Review includes negative tests and
scripted approval. Promotion includes signed evidence checks, replay and
a live read. Rollback includes receipt validation and the recovered live
version. These are elapsed fixture times. No human waiting time is included.


## Prebuilt images

The host driver uses Lima, Python 3 and Go. Start two Linux guests with
private IPv4 connectivity. The server template is called kaien-bench-r2
(4 vCPU, 6 GiB, 18 GiB disk, Debian 13, Docker 26.1.5, Compose 2.26.1,
Python 3, OpenSSL, SSH server and curl). The generator is kaien-load-r2
(2 vCPU and 2 GiB). Copy scripts/benchmarks as /var/tmp/bench in the
server, with the unpacked Kaien release under that directory. Run as
root inside this empty server only.

```bash
set -eu
cd /var/tmp/bench
bash fixture.sh prepare
while read -r tag hash config; do
  docker pull "${tag%:*}@$hash"
done <matched/images.lock
docker stop bench-registry
```

From this directory on the host, copy just the reference body, then
stop the template. Do not copy its TLS private key.

```bash
set -eu
GOOS=linux GOARCH=arm64 CGO_ENABLED=0 go build -o /tmp/kaien-rate rate.go
limactl copy /tmp/kaien-rate kaien-load-r2:/var/tmp/rate
limactl shell --workdir /var/tmp kaien-bench-r2 sudo cat bench/data/body-1 >body
limactl copy body kaien-load-r2:/var/tmp/body
limactl stop kaien-bench-r2
```

Use a new empty results directory per campaign and an absolute path for
BENCH pointing here. Repeat the following with each target on its own
clone. Rotate platform order between campaigns. Stop other compute jobs
and record host pressure. Keep samples with missed requests.

```bash
set -eu
target=kaien
vm="kaien-bench-$target"
limactl clone kaien-bench-r2 "$vm"
limactl start -y "$vm"
guest() { limactl shell --workdir /var/tmp "$vm" sudo "$@"; }
guest bash bench/matched/install.sh "$target"
guest cat bench/data/certs/default.crt >default.crt
limactl copy default.crt kaien-load-r2:/var/tmp/default.crt
guest hostname -I |cut -d' ' -f1 >"$target.ip"
python3 "$BENCH/drive.py" "$target"
python3 "$BENCH/analyze.py" "$target.jsonl"
limactl stop "$vm"
```

Destroy the disposable guests after collecting the JSONL. All provisioning
credentials, generated configuration and keys stay inside the guests.

One setup deploy is excluded. Ten warm changes cycle through prebuilt
image IDs. Timing starts after the registry tag update, immediately before
submission. A separate fresh TLS connection checks the whole response
about every 45 ms plus request time. Stable means five consecutive matches
ending in the final unbroken run. Terminal is first observed API success
or CLI exit. The single semantic failure drill deliberately deploys a
healthy wrong version and times a harness-requested restore through image,
terminal and route checks. It is separate from automatic recovery in
the API and worker experiment.

At both densities, all apps have to answer correctly before testing. One
hot route receives HTTP/1.1 over TLS 1.3, a 1024-byte response and at most
32 connections. Ten shuffled one-second windows each at 250, 1000 and
4000 requests/s include client scheduling delay. Latencies cover valid
responses. Errors include all missed slots. A window qualifies with at
least 99.9% correct and p95 at most 20 ms. Ten passing windows would
only identify a tested rate for a longer soak.

CPU is the cgroup usage delta in microseconds divided by correct responses.
It includes the small control-message gap around each window. Memory is
memory.current less inactive_file at the end of the window. The measured
stack includes platform and ingress, workload, Docker and containerd.
The registry, generator, host OS and hypervisor are excluded.


## Platform variants

The series used Kaien, Compose, Dokploy, Dokku and Coolify in that order.
The Compose pilot failed at an empty scaling step before load and was
rerun in full on a fresh clone. For Dokku, initial provisioning needed
a traversable data directory and noninteractive CLI input. The first
single-app load block ended with an HTTP 502. A later exact-body check
succeeded on the same guest and the ten-app block resumed there. The
driver records a failed final check separately from a later successful
recheck. A changed set of running containers invalidates a window.

Coolify 4.7.10 uses the stock Compose files by hash with a fixture-only
SSH listener on the Docker gateway and a manually started TLS proxy.
Its first setup attempt raced the database seeds. After seeding, the
first deployment was refused by the guest's SSH file ownership checks.
The guest-only public key was moved to a root-owned path. The same test
project and app were reused, then the setup deployment and all timed
deployments ran through the API. The setup script incorporates those
fixes. The following additional images were pulled by Coolify. Check
`docker image inspect` against these observed repository digests when
repeating the experiment.

```text
coollabsio/coolify-helper:1.0.19 sha256:b0cf60e6d6ecc73696811fe105d7b187b0fa387bd8ec62c647177420daf42bad
coollabsio/sentinel:1.1.5 sha256:b3ee40d4d00b508c1018e67dc6a9e5693d0027b117f560c9fb003f464879243e
```

## December 14 rerun with the 0.9.0 candidate

Use the prebuilt image protocol above. The ARM64 controller for this run
was built from the revised 0.9.0 candidate with the embedded UI, with
CARGO_PROFILE_RELEASE_STRIP=debuginfo and cargo zigbuild --release --locked
--target aarch64-unknown-linux-gnu -p kaien-core --bin kaien. The measured
executable had SHA-256
11d15d0994f1d0ed4ba2966deabd0f6a38b908749267db1d80007aef4b2bebb5.
This is a local candidate measurement. No signed release is implied.

Put the new binary at bench/kaien-0.9.0-linux-arm64/kaien in its own
guest, with the execute bit set. For the Kaien fixture use this command
in place of the previous install line.

    guest env KAIEN_BENCH_VERSION=0.9.0 bash bench/matched/install.sh kaien

For this campaign the template was stopped before cloning the disk.
Each server used a separate copy on Lima user-v2 with the same load guest.
The order was Kaien, Dokploy, Coolify, Compose, Dokku. The Compose version
was 2.26.1. Coolify used Traefik v3.8 with digest
sha256:2726607832a1f9475c4b011547ccc27bba3d29bca70841696e46fd3f3cdaf267.
The helper and sentinel digests matched the list above.

The first Dokku attempt stopped before change seven when Docker no longer
had the v1 tag. Its local registry still returned the exact same image ID.
The harness now pulls the requested version from that registry before each
Dokku publication, outside the measured interval. The report uses only the
complete run from a fresh VM. Never concatenate trials from the two runs.

To reproduce the website report, from the repository root run

    python3 -B scripts/benchmarks/matched/analyze.py site/src/evidence/*.jsonl
    python3 -B site/capture.py site/src/evidence
    git diff --exit-code -- site/src/campaign.json site/src/evidence

Compare only the platforms in this run. The older samples in the matched
directory belong to 0.7.6-rc.1. Keep the two sets separate. Working-set
memory excludes inactive file pages. CPU and throughput in these short,
shared-machine windows are diagnostics and cannot establish capacity.
