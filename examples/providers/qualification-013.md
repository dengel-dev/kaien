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
network and firewall parameters. The subsequent CloudFormation and OVH OpenStack CLI tests are recorded
below. The Azure recipe remains an offline draft. Reboot, ARM64 provider tests,
external workload volume recovery and the signed public bootstrap are
outside these measured results.

## AWS CloudFormation Stockholm

A separately approved test account successfully executed the exact
CloudFormation template in `eu-north-1`. The template used an official
Debian 12 x86_64 AMI, an existing public subnet, a `t3.medium` instance,
an encrypted 30 GiB gp3 root volume configured for deletion on termination,
IMDSv2 and standard burst credits. The operator's existing SSH public key
was registered as a disposable EC2 key pair. Independent provider readback
confirmed the direct public IPv4 address, absence of an instance profile,
and attachment of only the dedicated security group with restricted SSH
`/32` and public IPv4 TCP 80/443.

The follow-up private 0.13 Bookworm x86_64 archive SHA-256 was
`0ce943212960c2ef76787c9d6e71c5910d6cef91db6204db2d87e07f23e35bfd`;
the installed controller SHA-256 was
`4da3c133b7f3f3fc4b1378177e50d71ea065997407b6bf8832c2d1914fa08032`.

| Test | Result |
| --- | --- |
| Exact template validation and CloudFormation stack creation | Pass, CREATE_COMPLETE |
| Shared Linux preparation | Pass |
| Manual candidate package installation, init and systemd | Pass |
| Public dashboard and reviewed sample HTTPS, signed sample receipt | Pass, independent destination IP and certificate fingerprint match |
| Repeat installation | Pass, config, serving image, live container, receipt and HTTPS preserved |
| Manual removal | Pass, service and binary removed, configuration, controller state and sample container retained |
| Teardown | Pass, stack DELETE_COMPLETE, VM terminated, exact root volume, interface and dedicated security group absent; temporary SSH public-key registration and DNS removed |

The disposable stack occupied approximately five to ten minutes, with
compute, storage and public IPv4 estimated under EUR 0.20; the invoice was
not independently settled. The original account's CloudFormation execution
denial remains a valid account-specific limitation. The full runtime, preview and upgrade suite
was exercised on the earlier direct EC2 VM above. The CloudFormation
follow-up exercised the template, independent provider readbacks and the
private package and public HTTPS fixture. Signed-public bootstrap
qualification remains pending.

## OVHcloud OpenStack CLI DE1

A separate test used OpenStack CLI 10.7.0 to create a disposable Debian 12
`b3-16` VM (4 vCPU, 16 GiB and 100 GB local root disk) on `Ext-Net` with a
new dedicated security group. IPv4 ingress was restricted to the operator's
SSH `/32` and public HTTP/HTTPS; port security was enabled and the port had
only the dedicated group. The existing project had no registered key pairs,
so the operator's existing public SSH key and shared preparation script
were provided as multipart cloud-init user data. No key pair was registered.

The follow-up private 0.13 Bookworm x86_64 archive SHA-256 was
`0ce943212960c2ef76787c9d6e71c5910d6cef91db6204db2d87e07f23e35bfd`;
the installed controller SHA-256 was
`4da3c133b7f3f3fc4b1378177e50d71ea065997407b6bf8832c2d1914fa08032`.

| Test | Result |
| --- | --- |
| OpenStack CLI provisioning and shared cloud-init preparation | Pass |
| Manual candidate package installation, init and systemd | Pass |
| Public dashboard and reviewed sample HTTPS, signed sample receipt | Pass, independent destination IP and certificate fingerprint match |
| Repeat installation | Pass, configuration, live container, receipt and HTTPS preserved |
| Manual removal | Pass, service and binary removed, configuration, controller state and sample container retained |
| Teardown | Pass, disposable VM, dedicated security group and temporary DNS removed |

A temporary project-specific OpenStack user was deleted and a fresh CLI
session was rejected with HTTP 401. The operator's existing project and
network were retained. The VM occupied approximately four minutes; the
observed compute rate was EUR 0.10/hour before separate charges. The full
runtime, preview and upgrade suite was exercised on the earlier OVH API
VM above. The CLI follow-up exercised provisioning and the package and
public HTTPS fixture. Signed-public bootstrap qualification remains pending.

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

## Hetzner Cloud Falkenstein

The same exact private x86_64 candidate and previous staged 0.12 archive
passed on a Debian 12 `cx23` VM (2 vCPU/4 GiB, 40 GB local root disk) in
Falkenstein, using `hcloud` 1.72.1 and the reviewed Debian 12 image ID
`114690387`. The CLI created the dedicated firewall, restricted SSH,
public web ingress, auto-delete public IPv4 and VM. The existing operator
public key was registered only in the disposable project.

The initial container start failed because the image enabled AppArmor but
lacked `apparmor_parser`. Installing the distro `apparmor` package restored
normal Docker startup without disabling AppArmor. The shared preparation
script includes that package as a prerequisite.

| Test | Result |
| --- | --- |
| Docker, private BuildKit, Git, registry and signed receipts | Pass, 341 local HTTPS samples with 0 errors after prerequisite fix |
| Private web previews, supersession, promotion denial and cleanup | Pass |
| Upgrade, retained app/container and receipts, redeployment, rollback and encrypted restore | Pass |
| Manual candidate package install, init and systemd | Pass |
| Public dashboard and sample HTTPS | Pass, independent destination IP and certificate fingerprint match |
| Repeat install | Pass, config, serving image, live container, receipts and HTTPS preserved |
| Manual removal | Pass, unit and binary removed; config, state and sample container retained |

The disposable VM, auto-delete IPv4, firewall, SSH public-key registration
and both DNS records were removed and verified absent. The project-scoped
API token was revoked and independently rejected with HTTP 401. The empty
project was removed after cleanup was verified. The VM
occupied approximately twelve minutes. The observed `cx23` compute rate
was EUR 0.0088/hour including VAT; IPv4 and settled charges are separate.

## Scaleway Instances Paris

The same exact private x86_64 candidate and previous staged 0.12 archive
passed on a Debian 12 `DEV1-M` VM (3 vCPU/4 GiB, 30 GB local root disk) in
`fr-par-1` using Scaleway CLI 2.69.0 and marketplace local image
`25a6d6b8-e10d-4210-b8fd-d4ab6ab10578` (2026-12-18). The project-specific
IAM application was granted `InstancesFullAccess` only within the
disposable project; the operator public SSH key was registered there.

The current CLI uses `stateless=false`, default inbound/outbound actions
and `add-rules`. The account enforced provider-managed outbound SMTP blocks,
which remained in place. The three inbound rules matched the reviewed
restricted SSH and public HTTP/HTTPS inputs. The updated preparation
script installed AppArmor and completed during cloud-init. The image
reported unrelated recoverable cloud-init network and optional-module
warnings; Docker and BuildKit were active and the runtime suite passed.

| Test | Result |
| --- | --- |
| Docker, private BuildKit, Git, registry and signed receipts | Pass, 368 local HTTPS samples with 0 errors |
| Private web previews, supersession, promotion denial and cleanup | Pass |
| Upgrade, retained app/container and receipts, redeployment, rollback and encrypted restore | Pass |
| Manual candidate package install, init and systemd | Pass |
| Public dashboard and sample HTTPS | Pass, independent destination IP and certificate fingerprint match |
| Repeat install | Pass, config, serving image, live container, receipts and HTTPS preserved |
| Manual removal | Pass, unit and binary removed; config, state and sample container retained |

Provider teardown required powering off the instance before deletion. The
VM, local root volume, flexible IPv4, dedicated security group and both
temporary DNS records were removed and verified absent. The project SSH
public-key registration was also removed. The project-scoped application,
API key and policy were deleted, and the API independently rejected the
revoked credential with HTTP 401. The empty project was submitted for
asynchronous deletion and confirmed in the provider's Deleting state.
The VM occupied
approximately eight minutes. The observed compute rate was EUR
0.020196/hour before separately charged storage, IPv4 and any taxes.
Provider billing may settle later.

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
