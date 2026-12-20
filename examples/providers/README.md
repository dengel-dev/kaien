# Provider recipes

The provider's API creates a normal Linux VM. Kaien uses its existing
installer and deployment interfaces on that VM. The same [qualification
checklist](../../docs/provider-installation.md) applies to each provider.

| Provider | Recipe | Status |
| --- | --- | --- |
| AWS EC2 | [CloudFormation](aws/) | Debian 12 x86_64 private candidates qualified via EC2 API and CloudFormation; IAM execution permissions required |
| Hetzner Cloud | [hcloud CLI](hetzner/) | Debian 12 x86_64 private candidate qualified via hcloud |
| OVHcloud Public Cloud | [OpenStack CLI](ovh/) | Debian 12 x86_64 private candidates qualified via OVHcloud API and OpenStack CLI |
| Scaleway Instances | [Scaleway CLI](scaleway/) | Debian 12 x86_64 private candidate qualified via the Scaleway CLI |
| Google Cloud Compute Engine | [gcloud CLI](google/) | Debian 12 x86_64 private candidate qualified via the gcloud recipe |
| Microsoft Azure | [Azure CLI](azure/) | Draft; live qualification pending |
| Cloudflare Workers | [Stateless Preview experiment](cloudflare/) | Experimental; live stateless preview create, update and removal passed |

See the [0.13 private candidate qualification report](qualification-013.md)
for the tested versions, actual provider paths and remaining release checks.

Each recipe requires an approved test account, a reviewed image and size,
a unique resource name, an existing operator public SSH key and a restricted
IPv4 SSH source (prefer a `/32`). For public HTTPS and ACME, permit TCP
80/443 from the internet; do not expose ports used by Docker, BuildKit,
the admin API, MCP or private qualification fixtures. The commands create
and later delete disposable resources. Record exact IDs before proceeding.

The shared [prepare-linux.sh](prepare-linux.sh) is suitable for shell
user data on a cloud-init Debian 12 or Ubuntu 24.04 image, or for execution
once through SSH on a fresh instance. It installs normal distro packages
and starts local Docker and a pinned standalone BuildKit 0.35.2 worker for
the private preview runtime tests. The worker uses a private Unix socket
and a dedicated cache. It does not initialize Kaien, set credentials or
change firewall rules. A reboot stops the transient builder unit; rerun
the preparation script before further fixture tests. A host with Kaien or
an unsupported OS is refused. When cloud-init is used, wait for a successful
`cloud-init status --wait` before connecting the qualification runner.

Run the runtime checks before installing Kaien, then follow the existing
[signed installation](../../docs/installation.md) and provider checklist
for HTTPS, receipt verification, repeat install and teardown. Because the
preparation step installs Docker, this proves a fresh Kaien install on a
prepared host. Qualify the bootstrap's Docker installation separately on
an untouched image if claiming that full cold-start path.

Provider prices depend on the exact region and selected resources. Record
current prices and a deletion deadline before allocating; public IPv4,
storage, snapshots and bandwidth can have separate charges. Neither CLI
success nor a successful local syntax check establishes a live provider
pass. Keep private cloud identifiers and raw logs out of public evidence.
