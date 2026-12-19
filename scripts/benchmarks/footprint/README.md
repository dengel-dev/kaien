# Reproduce Kaien 0.10.0 idle footprint

The raw files preserve two native arm64 Debian 12 runs. All timestamps and
process IDs are from the disposable guest. The first run is labeled pilot.
It needed a correction to the fixture encryption-key encoding before the
controller phase. The second run completed the corrected script without
interruption. Both used the same signed release archive and sample digest.

To replay without a VM:

    python3 report.py evidence
    python3 report.py pilot

To repeat these measurements, use a fresh, disposable ARM64 Linux guest.
The scripts require the hostname lima-kaien-footprint-p0, root, systemd,
cgroup v2, no existing Kaien config and no Docker containers. The fixture
uses local TLS certificates and token authentication for loopback only.
It contains no embedded credentials. Never use the fixture on a public or
existing host, and destroy the test guest afterwards.

On an Apple Silicon workstation with Lima:

    limactl start -y --name kaien-footprint-p0 --vm-type=vz --cpus=1 --memory=1 --disk=6 --mount-none --containerd=none --plain template:debian-12
    limactl shell kaien-footprint-p0 sudo apt-get update
    limactl shell kaien-footprint-p0 sudo apt-get install -y --no-install-recommends docker.io curl ca-certificates gnupg python3 openssl
    limactl shell kaien-footprint-p0 sudo systemctl enable --now docker
    limactl shell kaien-footprint-p0 mkdir -p /tmp/kaien-p0
    limactl copy footprint.py kaien-footprint-p0:/tmp/kaien-p0/footprint.py
    limactl copy benchmark.sh kaien-footprint-p0:/tmp/kaien-p0/benchmark.sh
    limactl shell kaien-footprint-p0 sudo bash /tmp/kaien-p0/benchmark.sh

The measurements are stored under /tmp/kaien-p0/evidence in the guest.
Copy them to a new local directory using limactl shell with sudo cat.
After verifying all three JSONL files, stop and delete only your disposable VM.
The benchmark does not include DNS provisioning or public HTTPS issuance.

Check file integrity with SHA256SUMS. The code used for both measurements
is bundled. The pilot correction is recorded in report.md.
