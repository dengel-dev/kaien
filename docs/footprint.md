# Kaien 0.10.0 idle footprint

Kaien 0.10.0 used a median of 26.43 MiB proportional set size (PSS) with no application deployed, and 27.95 MiB resident set size (RSS). The complete Linux guest used a median of 248.37 MiB RAM with one nginx sample running.

## Primary results

Recorded 19 December 2026 UTC. MiB, median (minimum–maximum).

| Phase | Controller PSS (MiB) | Controller RSS (MiB) | Controller cgroup (MiB) | Guest used RAM (MiB) |
| --- | --- | --- | --- | --- |
| Docker idle, no Kaien | — | — | — | 232.39 (220.89–232.84) |
| Kaien idle, no apps | 26.43 (26.39–26.43) | 27.95 (27.91–27.95) | 7.75 (7.68–7.78) | 236.15 (236.06–236.26) |
| Kaien idle, one nginx app | 31.62 (31.61–31.62) | 33.14 (33.13–33.14) | 10.35 (10.32–10.39) | 248.37 (248.28–249.01) |

## Method

Two disposable local Lima VMs on Apple Silicon used native arm64 virtualization, Debian 12, 1 vCPU, 1 GiB configured RAM, a 6 GiB disk and Docker 20.10.24. The exact public Bookworm binary was verified with the pinned OpenPGP key, signature and SHA-256. The nginx image was pulled by digest. Local names and a fixture TLS certificate let us verify routing from inside the VM without relying on DNS or a public certificate authority.

For each phase the VM settled for 30 seconds. We then collected three consecutive 30-second windows at one sample per second (90 samples per phase). No external load was applied. A health check confirmed the controller and the nginx page title was checked over verified fixture HTTPS before and after the app phase. This is an idle footprint measurement. It does not characterize peak memory, build workers, app resource needs or sustained traffic.

PSS apportions shared resident pages across processes. RSS counts all resident mapped pages in the main controller process. Cgroup memory is systemd’s memory.current counter and has different accounting for shared files and caches. Guest used RAM is the kernel’s MemTotal minus MemAvailable. Process and guest figures represent different scopes and must not be added together. The complete-guest result includes Docker, containerd, the OS and the app where present.

## Pilot and independent rerun

The first VM was a pilot. Its fixture initially supplied the encryption key in the wrong encoding, then resumed after correcting the key to base64. It reported 28.45 MiB idle controller PSS. The second VM executed the corrected script from scratch and is the primary result. Both sets of raw samples are included.

| Phase | Controller PSS (MiB) | Controller RSS (MiB) | Controller cgroup (MiB) | Guest used RAM (MiB) |
| --- | --- | --- | --- | --- |
| Docker idle, no Kaien | — | — | — | 228.14 (228.05–228.68) |
| Kaien idle, no apps | 28.45 (28.42–28.46) | 29.97 (29.94–29.97) | 9.31 (9.26–9.35) | 229.85 (225.24–229.96) |
| Kaien idle, one nginx app | 33.68 (33.61–33.68) | 35.20 (35.13–35.20) | 11.99 (11.96–12.03) | 242.58 (237.45–250.48) |

## Scope

These are local VM measurements, not public VPS latency or a matched cross-product benchmark. They do not update the earlier 0.9 proxy or deployment studies. Separate BuildKit workers, database services and other app containers are outside this run.

## Reproduce

Download the [raw evidence, checksums and scripts](https://kaien.dev/benchmarks/footprint-0.10.0.zip).
The [reproduction guide and all raw data](../scripts/benchmarks/footprint/README.md) are in this repository. Read the included README.md, run the benchmark on a disposable VM, then run
`python3 report.py evidence` to recreate the summary. The bundle contains
270 samples per run, environment and image hashes, HTTPS checks and the
fixture. The final disk usage of each VM is available in environment.txt.
