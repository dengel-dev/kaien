# Scaleway Instances

The Debian 12 x86_64 private 0.13 candidate was qualified using Scaleway
CLI 2.69.0 in Paris. See the [qualification report](../qualification-013.md).
Select a reviewed Scaleway project/profile and availability
zone, an official Debian 12 or Ubuntu 24.04 image ID, matching commercial
instance type and root-volume specification supported by that type. Use
only existing project-authorized public SSH keys. In a separate test
project, confirm which IAM SSH keys the image will receive before boot.

From the repository root set `PROJECT_ID`, `ZONE`, `NAME`, `TYPE`, `IMAGE_ID`,
`ROOT_VOLUME` (e.g. `local:30GB` if the chosen type supports local root),
and `SSH_CIDR` (restricted operator IPv4 CIDR). Review allocation and price
of the root storage and one flexible public IPv4 address. Some instance
types need block storage instead of a local disk; do not silently substitute
a different option.

```bash
scw instance server-type list zone="$ZONE"
scw marketplace local-image list image-label=debian_bookworm zone="$ZONE" arch=x86_64
scw instance image get "$IMAGE_ID" zone="$ZONE"
scw instance server list project-id="$PROJECT_ID" zone="$ZONE"
scw instance security-group list project-id="$PROJECT_ID" zone="$ZONE"
```

Create a separate stateful security group, drop unmatched inbound traffic
and allow outbound traffic for installation. Retain the provider-managed
outbound SMTP restrictions and leave the project default unchanged.
Record the new security group ID from the output, then add only the three
ingress rules and inspect the resulting rule set.

```bash
scw instance security-group create name="${NAME}-sg" project-id="$PROJECT_ID" \
  zone="$ZONE" stateless=false project-default=false \
  inbound-default-action=drop outbound-default-action=accept
scw instance security-group add-rules "$SECURITY_GROUP_ID" zone="$ZONE" \
  rules.0.protocol=tcp rules.0.direction=inbound rules.0.action=accept \
  rules.0.source-ip-range="$SSH_CIDR" \
  rules.0.destination-ports.start=22 rules.0.destination-ports.end=22 \
  rules.1.protocol=tcp rules.1.direction=inbound rules.1.action=accept \
  rules.1.source-ip-range=0.0.0.0/0 \
  rules.1.destination-ports.start=80 rules.1.destination-ports.end=80 \
  rules.2.protocol=tcp rules.2.direction=inbound rules.2.action=accept \
  rules.2.source-ip-range=0.0.0.0/0 \
  rules.2.destination-ports.start=443 rules.2.destination-ports.end=443
scw instance security-group get "$SECURITY_GROUP_ID" zone="$ZONE"
scw instance server create name="$NAME" project-id="$PROJECT_ID" zone="$ZONE" \
  type="$TYPE" image="$IMAGE_ID" root-volume="$ROOT_VOLUME" \
  ip=ipv4 dynamic-ip-required=false security-group-id="$SECURITY_GROUP_ID" \
  cloud-init="@examples/providers/prepare-linux.sh"
```

The cloud-init argument contains only package preparation; no private
SSH key or account credentials are passed. Record the newly allocated
server, root-volume, security-group and public IPv4 IDs from the creation
and inspection responses. The server may report stopped in the create
response before it starts. Wait for the recorded server to reach running
before connecting. Check cloud-init output and Docker/BuildKit readiness.
The tested Debian 12 image reported recoverable cloud-init warnings from
its network configuration and a missing optional module, while the
preparation script completed and all runtime checks passed. Verify the
actual preparation result before proceeding.
Verify the group applies to the actual public interface;
a regional default group can be stateless. Confirm the IPv4
address in both DNS records and execute the [common qualification](../README.md).

## Teardown

After the uninstall test, verify only the disposable root volume and new
flexible IP are attached, and delete the recorded server with those
resources. Delete the dedicated security group after confirming it has no
other attached resources.

```bash
scw instance server stop "$SERVER_ID" zone="$ZONE" --wait
scw instance server delete "$SERVER_ID" zone="$ZONE" with-volumes=root with-ip=true
scw instance security-group delete "$SECURITY_GROUP_ID" zone="$ZONE"
scw instance server list project-id="$PROJECT_ID" zone="$ZONE"
scw instance ip list project-id="$PROJECT_ID" zone="$ZONE"
```

Verify all recorded IDs including the root storage (check the applicable
local or block-storage inventory) are gone, and remove temporary DNS. Any
remaining volume, IP or snapshot must be identified and its cost recorded.

References: [Scaleway instance CLI commands](https://github.com/scaleway/scaleway-cli/blob/main/docs/commands/instance.md),
[security groups](https://www.scaleway.com/en/docs/instances/how-to/use-security-groups/).
