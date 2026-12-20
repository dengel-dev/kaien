# Kaien 0.13 private candidate qualification

Run date: 2026-12-20. The Linux x86_64 candidate was built on Debian 12
using Rust 1.100.0 and the reviewed production UI build.

| Artifact | Exact identity |
| --- | --- |
| Source revision | `94121e937a3b2a18f9b925f7cc508f055f93239d` |
| Private 0.13.0 Bookworm x86_64 archive SHA-256 | `965176d90173c2b70bfd49705f98f369218eda45a49315e6244f8acd2b50cdbf` |
| Candidate controller SHA-256 | `40f243538bbe85b4fe3dcaa658371b10bfc279e94e1623a480ecb76ba06caed1` |
| Prior staged 0.12.0 Bookworm x86_64 archive SHA-256 | `bbcca6b5878994df6207d8d51dd69f25ce23dddea315febe010fc8f3094e661f` |

Both archives passed their reviewed checksum checks. The 0.12 and 0.13
archives used here were private staged packages; release-signature and
public bootstrap qualification must be repeated with signed publications.

## Linux VM results

| Test | AWS EC2 Stockholm | OVHcloud DE1 |
| --- | --- | --- |
| VM | Debian 12 x86_64, t3.medium, 2 vCPU/4 GiB, encrypted 30 GiB gp3, IMDSv2 | Debian 12 x86_64, b3-16, 4 vCPU/16 GiB, 100 GiB local root disk |
| Provider allocation | Direct EC2 API, public subnet and dedicated SSH-restricted security group | OVHcloud Public Cloud API, public network and SSH-restricted guest firewall |
| Shared preparation | Pass, Docker 20.10.24 and pinned standalone BuildKit 0.35.2 | Pass, Docker 20.10.24 and pinned standalone BuildKit 0.35.2 |
| Local Docker/Git/registry, signed receipt, rollback | Pass, 349 local HTTPS samples with 0 errors | Pass, 350 local HTTPS samples with 0 errors |
| Pinned stateless web previews, supersession, promotion denial, cleanup | Pass | Pass |
| Upgrade 0.12.0 to 0.13.0, retained application/container and receipt history, new deploy, rollback and encrypted controller restore | Pass | Pass |
| Candidate package install, init and systemd service | Pass | Pass |
| Dashboard and reviewed sample public HTTPS | Pass, independent destination IP and controller certificate fingerprint match | Pass, independent destination IP and controller certificate fingerprint match |
| Repeat candidate package install | Pass, config, serving image, live container, receipt and HTTPS preserved | Pass, config, serving image, live container, receipt and HTTPS preserved |
| Manual removal | Pass, unit and binary removed, config, controller state and sample container retained | Pass, unit and binary removed, config, controller state and sample container retained |
| Provider cleanup | Pass, terminated VM, attached volume/interface, security group, temporary imported SSH public key and test DNS absent | Pass, VM and its local boot disk/public addresses removed; test DNS absent |

The sample was the reviewed `dengel-dev/kaien-hello` revision
`e13971cd46cec295d2e8a337528f75e5b799858f`. The tested manual path used the
candidate bundle's `install.sh`, `kaien init` and `kaien install-service`.
The package installer and backup-tool integrity tests also passed on Linux.

The CloudFormation validation passed, but the live stack rolled back with
an execution-identity `ec2:DescribeVpcs` access denial before instance
creation. The API fallback used matching instance, AMI, disk, metadata,
network and firewall parameters. The CloudFormation execution test and the
OVH OpenStack CLI-specific provisioning test remain open. Hetzner, Scaleway
and Azure recipes remain offline drafts. Reboot, ARM64 provider tests,
external workload volume recovery and the signed public bootstrap are
outside these measured results.

## Google Cloud Compute Engine Frankfurt

The same exact private x86_64 candidate and previous staged 0.12 archive
passed on image `debian-12-bookworm-v20261215` with an `e2-medium` VM
(2 vCPU/4 GiB, 30 GiB balanced
persistent disk, ephemeral external IPv4) in `europe-west3-a`. The
reviewed gcloud recipe created the dedicated network, subnet, restricted
SSH and public web firewall rules and VM using the pinned Debian 12 image.
The boot disk was configured for auto-delete, and the guest had no cloud
service account. The dedicated project used the existing approved billing
account.

| Test | Result |
| --- | --- |
| Preparation | Docker 20.10.24 and pinned standalone BuildKit 0.35.2 passed |
| Runtime and signed receipts | Pass, 339 local HTTPS samples with 0 errors |
| Private preview, supersession, promotion denial and cleanup | Pass |
| Upgrade, retained app/container and receipt history, new deploy, rollback and encrypted restore | Pass |
| Manual candidate package install, init and systemd | Pass |
| Public dashboard and reviewed sample HTTPS | Pass, independent destination IP and certificate fingerprint match |
| Repeat install | Pass, config, serving image, live container, receipt and HTTPS preserved |
| Manual removal | Pass, unit and binary removed, config, state and sample container retained |

The VM was deleted after approximately ten minutes. The test boot disk,
ephemeral address, firewall rules, subnet and network were verified absent.
Both test DNS records were removed and checked at the authoritative DNS
servers. Billing for the dedicated project was disabled and the project
entered its recoverable deletion state. Provider billing may settle later.
The signed public bootstrap, reboot and ARM64 qualification remain pending.

## Experimental Cloudflare Workers

On the exact Linux candidate above, the authenticated Web panel reviewed
and uploaded both shipped synthetic fixtures to an approved dedicated
Worker. The provider-retrieved module digests matched the reviewed source:

| Fixture | SHA-256 |
| --- | --- |
| v1 | `86e86406b1c8d6a25db99e550d19542704b770e820cd34eb3e576d5fb9d110a4` |
| v2 | `9c03aec3286b457795ca7fa6ac151afd58335942c8d029d4c684a2d65865a2ea` |

The update returned a different deployment ID on the same Preview URL.
An independent HTTPS request served each exact synthetic response with the
`X-Robots-Tag: noindex` header. The panel removal and subsequent provider
readback passed; the removed Preview URL returned HTTP 404. The dedicated
parent deployment, production configuration and synthetic response were
preserved through the Preview operations. The operator-approved test
Worker was deleted and its temporary API token was revoked and rejected
by the API with HTTP 401. The dashboard did not offer individual-Worker
token scoping in this account. The operator explicitly authorized a
short-lived account-scoped Workers Scripts Edit token for this test.

The beta integration remains experimental and stateless. It requires the
operator to enable Preview URLs on a dedicated test Worker. Arbitrary
source, bindings and production routes remain outside the experiment.

## Local verification and cost

The exact source passed stable Rust workspace testing (343 passed, 6
ignored), stable Clippy with warnings denied, formatting, Svelte diagnostics,
production UI build, 28 existing UI workflow tests and the simulated-provider
browser create/update/removal test. Real provider checks identified and
qualified corrections for the missing BuildKit prerequisite and nullable
Cloudflare deployment-response fields.

The estimated compute rates observed were USD 0.0432/hour for the EC2
instance and EUR 0.1023/hour excluding VAT for the OVH instance. Each test
occupied its VM for less than one hour. No settled charges are asserted;
EBS, IPv4 and provider billing may settle separately. Raw logs, private
resource identifiers and test credentials stay outside the publication.
