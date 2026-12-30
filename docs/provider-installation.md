# Qualify a provider installation

This procedure applies to a single disposable Linux VM on a hosting
provider. Use the same signed Kaien release and the same workload checks
for each provider. A provider adapter does not need to be built into Kaien
to qualify installation on that provider. Cloudflare Workers have a separate
runtime and deployment contract.

Start with the [provider recipes](../examples/providers/) for VM creation,
access configuration, package preparation and teardown.

## 1. Prepare and record the host

Choose a supported systemd image (Debian 12 or Ubuntu 24.04, x86_64 or
arm64) with a public IPv4 address. A reasonable starting test allocation is
two vCPUs, 4 GiB RAM and 30 GiB disk for the Docker fixtures and backups;
record the actual allocation and observed peak use. The allocation is a
test setting, not a production workload sizing claim.

- Record provider, region, machine type, image identifier and publisher,
  CPU architecture, OS version, disk type and size, address type, and
  whether disks survive VM deletion. Keep account and resource identifiers
  in the private run record.
- Obtain the owner's approval for the test account, resource allocation,
  estimated hourly cost, budget and deletion deadline. Record the inventory
  before creation and the provider's expected teardown behavior.
- Use a dedicated test resource group/project or unique tag. Restrict SSH
  to the operator network and use existing SSH key access. Keep passwords,
  API credentials, ACME contact and backup keys out of templates, instance
  metadata/user data, shell history and public artifacts. Do not attach a
  privileged cloud service identity to the guest.
- Allow TCP 80/443 from the public internet through the provider and host
  firewalls. Keep Docker, BuildKit, admin API, MCP and fixture ports private.
  Point two fresh DNS-only A records directly at the instance for the
  dashboard and sample app. Publish AAAA only if working IPv6 is tested.
- Wait for cloud-init (if present) and package-manager activity to finish.
  Confirm SSH, sudo, working DNS and outbound HTTPS. On the guest record
  `uname -sm`, `/etc/os-release`, `lsblk`, `df -h /` and `free -m`.
  Check no Kaien installation or workload exists. Record the migration
  and backup directories on the disk that will actually hold them.

## 2. Run the runtime checks on the clean VM

Prepare Docker, a private standalone BuildKit worker, Python 3, Git,
curl, OpenSSL, GnuPG and SQLite on the disposable guest. The [shared preparation script](../examples/providers/prepare-linux.sh)
can run once over SSH or through cloud-init on a compatible image. Refer to the [installation](installation.md),
[backup](backups.md) and [preview](previews.md) guides. Verify and unpack
the previous public release and the exact candidate archive for this
architecture. Record the archive SHA-256, signing fingerprint and detached
signature results. Before release, a candidate may be independently
qualified by its reviewed archive digest and source revision; keep that
result distinct from signed public-download verification.

Transfer the reviewed repository's test scripts and examples to the guest.
From that checkout, with two absolute binary paths in their respective
verified extracted bundles, run:

```bash
sudo env KAIEN_TEST_DISPOSABLE=1 bash scripts/accept-provider-runtime.sh \
  /path/to/previous/kaien 0.20.0 /path/to/candidate/kaien 0.21.0
```

The runner checks that the machine has no installed Kaien and that the
local Docker daemon is empty, checks the dedicated BuildKit worker, verifies
the reported versions and records the executable hashes. It uses the existing real Linux fixtures for:

- Docker and Git deployment, HTTPS health checks, signed receipt/image
  matching, failure recovery and application rollback.
- Private web preview from a pinned Git commit, isolation, supersession,
  denial of promotion and cleanup.
- Upgrade of the previous release, preservation of the serving image,
  configuration, both HTTPS names and receipt, failed readiness, redeployment,
  rollback and restoration
  of encrypted controller state with the candidate bundle's backup tools.

Retain the exit status and reviewed, redacted output. Fixture TLS is local;
it does not establish public DNS or a publicly trusted certificate. A
successful application rollback and controller restore of the synthetic
fixture do not establish recovery of external databases or workload volumes.
Use the [separate backup procedure](backups.md) for those claims. The runner
does not install a system service or allocate provider resources.

## 3. Fresh install and public HTTPS

Use the [public quickstart](../README.md#quick-start) after the runtime
fixtures have cleaned up. Inspect the installer, run its dry run and
record the installer hash and exact selected Kaien version. The interactive
installer must use the reviewed HTTPS endpoint and verified signed release.
Run the sample deploy and verify the resulting route from a machine outside
the VM using normal TLS certificate validation. Also verify the actual
running image and the deployment receipt (`kaien apps receipts hello` and
`kaien apps verify-receipt hello <receipt-id>`).

For a repeatable, sanitized terminal capture, run the recorder on the
operator machine with pexpect installed. Substitute the approved SSH
alias, two DNS names, ACME contact and expected released version:

```bash
python3 scripts/record-quickstart.py vps panel.example.org hello.example.org \
  ops@example.org --version 0.21.0 --out provider-run.cast
```

It requires the reviewed sample revision, exact installer version, both
signatures, local dashboard readiness and an independently verified public
HTTPS response. Confirm the dashboard and app destination IPs match the
allocated address and compare their public certificate fingerprints to the
controller's certificates. Record both HTTPS results. Inspect the capture
before publishing it.

## 4. Repeat and remove the installation

On the disposable guest, save a private digest of the installed config
and identify the live sample container, image and signed receipt. Rerun
the same reviewed installer with the same version. Confirm the config
digest, sample identity, serving image, receipt history and HTTPS route
remain valid. Run `sudo kaien doctor --config /etc/kaien/kaien.toml`.

Use the same reviewed interactive installer with `--uninstall`. Verify
`kaien.service` has stopped and is disabled, the managed unit, launcher,
binary and manifest are gone, and the previous config, controller state,
Docker and app container remain. The installer intentionally retains data.
If the test includes reinstall, run the same exact installer once more,
verify the preserved configuration and app receipt, then uninstall again.
Keep the backup separately until the agreed teardown deadline.

On the provider side, remove only the allocated test VM, test disks,
network interfaces, reserved public addresses, firewall resources and
temporary DNS records. Query each resource after deletion, compare against
the initial inventory and record any retained asset and expected charge.
Verify quotas and actual elapsed resource occupancy. Billing can lag after
deletion; record an estimate and update with settled charges when available.

## 5. Evidence for the support matrix

Use one row per provider, region, OS image and architecture. Attach the
following to the qualification report; never substitute an offline plan or
a past version for a fresh live run.

| Check | Evidence to record |
| --- | --- |
| Host identity | Provider, region, image ID, distro version, architecture, resources, initial inventory |
| Release identity | Previous and candidate versions, source revisions, archive/binary digests, signatures |
| Real runtime | Fixture exit statuses, signed receipts and image matches, private preview identity, upgrade/rollback and encrypted restore |
| Fresh install | Reviewed installer digest, captured version, dashboard `doctor`, independent public HTTPS and receipt |
| Repeat and removal | Config and app/receipt identity preserved on rerun; managed installation removed; retained data confirmed |
| Provider teardown | Deleted VM, volume, addresses, interfaces, firewall and DNS; before/after inventory, leftovers and cost |
| Limitations | Exact failures, skipped checks, known service/architecture differences and planned follow-ups |

Each check has a result (`pass`, `fail`, or `not run`) and a reference to
its evidence. A provider is qualified for the stated image/architecture
only when all required live checks pass and cleanup is verified. Record
offline checks separately; an untested recipe is experimental. Keep raw
logs, secrets, private hostnames, addresses and account inventories private.
