# Self-hosted HTTPS comparison

[What was measured and how to interpret it](../../docs/benchmarks.md) and
[per-run results](results.json) accompany this harness. It is an isolated
comparison of Kaien 0.6.0 and 0.7.6-rc.1 ARM64 with Dokploy v0.31.12.
The two Kaien series share one Dokploy measurement. See
[candidate results](candidate.json) for the second pair.

For the separate [Railpack and private preview experiments](../../docs/railpack-benchmarks.md)
and [matched fixed-rate experiments](../../docs/matched-benchmarks.md), use the [second harness](matched/README.md).
Its client runs in a separate guest. Keep the two sets of timings separate.

For ingress only, use the [four-proxy TLS comparison](proxy/README.md)
and [dedicated OVH results](../../docs/proxy-benchmarks.md).
It measures a shared synthetic origin independently of builds and deployment.

## Before running

Use one **disposable, private, single-node Debian 13 ARM64 VM** with 4 vCPUs,
6 GiB RAM, cgroup v2, systemd, the Docker systemd cgroup driver and support
for Docker Swarm and overlay networking. Use no other workloads. Disable host
mounts and port forwarding. These commands start listeners on the VM,
including an initially unclaimed Dokploy registration page. They install
a Docker Swarm on a fresh machine, create local secrets and a local registry,
and later remove that fixture's services and leave its Swarm.

Use a hostname such as `kaien-bench-01`. Have Docker Engine and CLI,
Python 3.11+, Go 1.22+, OpenSSL, curl, iproute2, util-linux and tar
available. The recorded run used Debian's Docker 26.1.5 packages.
Copy this directory into a private directory on the VM, alongside the
approved and independently checksummed Kaien Linux ARM64 release archive.
Use a root shell in that directory. The scripts intentionally require
a clean guest and use only synthetic credentials. Keep this directory out
of version control.

## Procedure

The image indexes in [images.lock](images.lock) are pinned by digest.
The third field records the selected ARM64 manifest for auditing. Docker
pulls require internet access. Image pushes only target the VM's loopback
registry. Steady-state load uses local TLS with a generated certificate.

```sh
sha256sum -c kaien-0.6.0-linux-arm64.tar.gz.sha256
tar -xzf kaien-0.6.0-linux-arm64.tar.gz
(cd kaien-0.6.0-linux-arm64 && sha256sum -c kaien.sha256)
CGO_ENABLED=0 go build -o load load.go

bash fixture.sh prepare
bash fixture.sh dokploy
# Wait for the control service to be healthy and for its Traefik config.
docker service ls
bash fixture.sh ingress
python3 compare.py dokploy setup
sleep 3
python3 compare.py dokploy run

bash fixture.sh switch
bash fixture.sh kaien
python3 compare.py kaien setup
sleep 3
python3 compare.py kaien run

python3 report.py . > summary.json
bash fixture.sh stop
python3 -B test_report.py
```

For a new candidate pair, build the UI with `npm ci && npm run build` in
`ui`, then build Kaien on ARM64 with
`cargo build --locked --release -p kaien-core` at the repository root.
Place the optimized binary at `kaien-0.7.6-rc.1-linux-arm64/kaien` in the
fixture directory. Record its SHA-256 and set
`export KAIEN_BENCH_VERSION=0.7.6-rc.1` for the whole procedure. Replace
the archive extraction and checksum steps with verification of that build.
All other steps stay the same. Never run builds during measurements.

The client can also be cross-compiled ahead of time with
`GOOS=linux GOARCH=arm64 CGO_ENABLED=0 go build -o load load.go`.
Preserve only the two raw run files (`dokploy.json` and `kaien.json`),
summary and needed environment metadata outside the VM. Never publish
`data/`, `kaien.toml`, controller logs or the VM. Destroy the guest
after testing. Repeat from a fresh guest if an installation fails.

## Separate diagnostics

* `deployment_speed.sh APP URL UNIQUE_MARKER` times a Kaien deployment
  until a URL returns the marker and the same job succeeds. It requires
  a configured Kaien CLI, curl and Python. Give each revision a unique
  marker that the old revision cannot serve. Run the synthetic regression
  with `bash test-deployment-speed.sh`.
* `load_test.sh` is a standalone wrk stress probe. It does not check the
  body or the revision, so the comparison uses the Go client instead.
* `measure_resources.sh` samples an existing comparison fixture on Linux.
  Use the full procedure above for matched workload windows.
