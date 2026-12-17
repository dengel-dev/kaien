# First HTTPS run log

## Kaien 0.10.0

On 17 December 2026, we ran the [live GitHub quick start](https://github.com/dengel-dev/kaien/blob/928903cfb08be6e9a17cbb3c6fc0e1bcd947a021/README.md#quick-start)
once on each of two fresh Debian 12.15 EC2 instances in Stockholm. Both had
two vCPUs, 2 GiB RAM, a 12 GiB disk, curl and sudo. Neither had Docker or Kaien.
The installer fetched the signed Bookworm build for each CPU. Both deployments
used [the same pinned nginx sample](https://github.com/dengel-dev/kaien-hello/blob/e13971cd46cec295d2e8a337528f75e5b799858f/score.yaml).

| CPU and terminal log | Instance | Dashboard ready | Live URL printed | Public HTTPS confirmed | Used RAM after | Root disk used before / after (bytes) |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| [arm64](media/0.10.0/arm64/direct.cast) | t4g.small | 42.59 s | 57.38 s | **[58.29 s](media/0.10.0/arm64/checks.json)** | 336 MiB | 913137664 / 1649901568 |
| [x86_64](media/0.10.0/x86_64/direct.cast) | t3.small | 40.46 s | 60.48 s | **[61.43 s](media/0.10.0/x86_64/checks.json)** | 339 MiB | 869691392 / 1679319040 |

The [recorder](../scripts/record-quickstart.py) checked the README commands,
joined the wrapped shell lines and answered prompts immediately. Its clock
started with the SSH preflight. It stopped after curl on the VPS printed
the nginx title and an external client independently verified the public
certificate, HTTP 200 and the same title. Provisioning, DNS propagation and
human reading time are excluded. Both runs finished on the first attempt.

Each dashboard and app had a DNS-only A record pointing to its own host's
public IPv4 address. No TCP relay, DNS proxy, SSH forwarding or Dengel login
was used. Follow-up checks confirmed that all four connections reached the
expected IP and returned HTTP 200 over TLS 1.3. Each public certificate's
SHA-256 fingerprint matched the certificate on that VPS. The logs include
hashes for the README, installer, recorder, terminal capture and responses.
We removed all four DNS records and verified termination of both guests,
release of their public IPs and removal of the disks, interfaces and firewall
group. The test hostnames in the recordings are retired.

## Kaien 0.9.0

17 December 2026. One fresh guest per row, with the public 0.9.0 downloads
and the [same commands as the README](../README.md#quick-start). Timings
start with the SSH preflight and end after a second machine checks the
publicly trusted certificate and the nginx page title. DNS and the empty
machine were ready before the timer. The [recorder](../scripts/record-quickstart.py)
answered the prompts immediately. No Dengel login or registry credentials
were supplied. Human reading time, provisioning and DNS propagation are
excluded. Each row represents one run. All six finished within five minutes.

| Guest and terminal log | Network | Dashboard ready | Public HTTPS confirmed | Used RAM after | Root disk used before / after (bytes) |
| --- | --- | ---: | ---: | ---: | ---: |
| [Ubuntu 24.04 x86_64](media/quickstart.cast) | Direct VPS | 69.72 s | 83.21 s | 401 MiB | 2007719936 / 2575618048 |
| [Debian 12 x86_64](media/debian-x86_64.cast) | Direct VPS | 96.05 s | 111.76 s | 323 MiB | 978399232 / 1556680704 |
| [Ubuntu 24.04.5 arm64](media/arm64-vps/direct.cast) | Direct VPS | 67.77 s | **83.65 s** | 500 MiB | 2119270400 / 2870386688 |
| [Debian 12.15 arm64](media/arm64-vps/debian-12/direct.cast) | Direct VPS | 45.28 s | **58.83 s** | 327 MiB | 913137664 / 1649008640 |
| [Ubuntu 24.04 arm64](media/ubuntu-arm64.cast) | TCP relay | 45.17 s | 60.43 s | 318 MiB | 1854873600 / 2598412288 |
| [Debian 12 arm64](media/debian-arm64.cast) | TCP relay | 71.37 s | 88.49 s | 245 MiB | 762789888 / 1500348416 |

## Direct arm64 VPS

Each run used a fresh AWS Graviton EC2 `t4g.small` in Stockholm. Both hosts
reported `Linux aarch64` and had curl and sudo. The installer added Docker
and Kaien 0.9.0. Both DNS A records pointed to the instance's public IPv4
address with DNS proxying disabled. No TCP relay or SSH forwarding was used.

For each run, the verification log includes the external result after the
final terminal event. Follow-up requests to the dashboard and sample returned
HTTP 200 over TLS 1.3. The client checked the destination IP and matched
both certificate fingerprints against the files on the VPS. Each log includes
SHA-256 digests of the tested README, the recorder (saved as `record.py`)
and `direct.cast`. We removed both instances, disks, public IPv4 addresses,
security groups and temporary DNS records after verification.

### Debian 12.15

[README tested](https://github.com/dengel-dev/kaien/blob/f4877dc61509de34cf748a2db7aac7c4377696e3/README.md#quick-start) | [Recorder](https://github.com/dengel-dev/kaien/blob/f4877dc61509de34cf748a2db7aac7c4377696e3/scripts/record-quickstart.py) | [Terminal recording](media/arm64-vps/debian-12/direct.cast) | [Verification log](media/arm64-vps/debian-12/checks.json)

AWS recorded instance launch at 09:09:32 UTC. The clock started at
09:10:01 UTC. Kaien printed the live URL at 57.949 s. Curl on the VPS
returned `<title>Welcome to nginx!</title>` at 58.610 s. A second machine
verified the public certificate and page title at **58.83 s**.

### Ubuntu 24.04.5

[README tested](https://github.com/dengel-dev/kaien/blob/bfc8454fa253826b7506481fda7b65eabe888eb5/README.md#quick-start) | [Recorder](https://github.com/dengel-dev/kaien/blob/bfc8454fa253826b7506481fda7b65eabe888eb5/scripts/record-quickstart.py) | [Terminal recording](media/arm64-vps/direct.cast) | [Verification log](media/arm64-vps/checks.json)

AWS recorded instance launch at 07:55:52 UTC. The clock started at
07:56:28 UTC. Kaien printed the live URL at 82.248 s. Curl on the VPS
returned `<title>Welcome to nginx!</title>` at 83.398 s. A second machine
verified the public certificate and page title at **83.65 s**.

## Other test environments

The x86_64 machines were OVHcloud DE1 VPSs with 2 GiB RAM and 25 GB disks.
The two relayed arm64 machines were native Apple Virtualization guests
with 1 GiB RAM and 6 GiB (Ubuntu) or 4 GiB (Debian) disks. DE1 had no arm64
flavor. A separate public relay forwarded TCP 80/443 unchanged to these
two VMs. Kaien handled ACME and TLS on each guest. The hosts and DNS names
are retired.

The terminal logs preserve selected events with original timestamps. The
independent check follows the final terminal line. Memory is the used column
of `free -m` and disk is `df -B1 /`, including the OS. These snapshots
exclude peak usage during installation. The smallest configuration added
703 MiB on disk. A source build or database needs its own sizing exercise.

## What went wrong

1. **Old instructions.** On clean Ubuntu and Debian images the instructions
   assumed a populated keyring and a release directory. There was no Docker
   daemon. Debian also needed GnuPG and Git. With prerequisites supplied,
   the [original VM run](https://github.com/dengel-dev/kaien/actions/runs/49991722936)
   reached the Ubuntu version check in 92 seconds. Debian reached a loader
   error at 10 seconds. The original controller required GLIBC_2.38 and
   GLIBC_2.39. A pipeline through sed masked its exit code. Neither result
   counts as a deployment. The new guide supplies the key pin, verified
   downloads and package commands. The installer checks the executable directly.
2. **Portable builds.** An initial agent smoke check used an unsuitable help
   invocation. The corrected [native build checks](https://github.com/dengel-dev/kaien/actions/runs/49992548355)
   covered both CPUs. The installer uses the Bookworm build on Debian and
   arm64 and the original x86_64 bundle on glibc 2.39 or newer.
3. **First certificate.** The first Ubuntu VPS needed two manual service
   restarts to finish in about 148 seconds. Kaien had written valid certificate
   files but the proxy still presented its local fallback until refresh.
   On an empty host the installer and sample launcher now reload the service
   once per new certificate. Doctor checks the dashboard. Curl checks the
   actual app before the launcher prints its URL. The x86_64 Ubuntu row uses a
   replacement guest. A repeat install preserved the configuration checksum.
   Uninstall was run twice and kept state.
4. **Repository defaults.** A sample cannot know your hostname. The interactive
   launcher asks for it before invoking the controller with `--domain`.
   Enter a bare DNS name, review the plan and use a different name from the
   dashboard. The [sample](https://github.com/dengel-dev/kaien-hello) pins
   a multi-platform nginx image so no source builder is needed.
5. **Architecture.** An emulated ARM guest on an x86 VPS timed out during
   package installation after 252.6 seconds. That attempt never reached
   verification. Both native arm64 VPSs and both relayed VMs completed the same steps.

## If you get stuck

- Use an interactive SSH terminal. On minimal images install curl, CA roots
  and sudo first. Wait for cloud-init and any package-manager lock.
- Check that both names resolve publicly to this host, without a CDN proxy.
  Remove stale AAAA records. Run `sudo ss -lntp` to check for existing listeners
  on 80/443. Keep SSH available when changing firewall rules.
- Read `sudo journalctl -u kaien -n 80` and run
  `sudo kaien doctor --config /etc/kaien/kaien.toml`. Correct the cause before
  retrying. Never bypass signature or TLS verification.
- A successful receipt alone does not establish public reachability. If the
  receipt exists, retry the final curl before deploying a second time.
  Secure the [configuration and backups](security.md#production-checklist)
  before putting real data on the host.
