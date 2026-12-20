# Scaleway Instances

Draft recipe. Select a reviewed Scaleway project/profile and availability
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
scw instance image get "$IMAGE_ID" zone="$ZONE"
scw instance server list project-id="$PROJECT_ID" zone="$ZONE"
scw instance security-group list project-id="$PROJECT_ID" zone="$ZONE"
```

Create a separate stateful security group, drop unmatched inbound traffic
and allow outbound traffic for installation. Leave the project default
unchanged. Record the new security group ID from the output, then add only
the three ingress rules and inspect the resulting rule set.

```bash
scw instance security-group create name="${NAME}-sg" project-id="$PROJECT_ID" \
  zone="$ZONE" stateful=true project-default=false \
  inbound-default-policy=drop outbound-default-policy=accept
scw instance security-group create-rule security-group-id="$SECURITY_GROUP_ID" \
  zone="$ZONE" protocol=TCP direction=inbound action=accept \
  ip-range="$SSH_CIDR" dest-port-from=22
scw instance security-group create-rule security-group-id="$SECURITY_GROUP_ID" \
  zone="$ZONE" protocol=TCP direction=inbound action=accept \
  ip-range=0.0.0.0/0 dest-port-from=80
scw instance security-group create-rule security-group-id="$SECURITY_GROUP_ID" \
  zone="$ZONE" protocol=TCP direction=inbound action=accept \
  ip-range=0.0.0.0/0 dest-port-from=443
scw instance security-group list-rules security-group-id="$SECURITY_GROUP_ID" zone="$ZONE"
scw instance server create name="$NAME" project-id="$PROJECT_ID" zone="$ZONE" \
  type="$TYPE" image="$IMAGE_ID" root-volume="$ROOT_VOLUME" \
  ip=ipv4 dynamic-ip-required=false security-group-id="$SECURITY_GROUP_ID" \
  cloud-init="$(cat examples/providers/prepare-linux.sh)"
```

The cloud-init argument contains only package preparation; no private
SSH key or account credentials are passed. Record the newly allocated
server, root-volume, security-group and public IPv4 IDs from the creation
and inspection responses. Verify the group applies to the actual public
interface; a regional default group can be stateless. Confirm the IPv4
address in both DNS records and execute the [common qualification](../README.md).

## Teardown

After the uninstall test, verify only the disposable root volume and new
flexible IP are attached, and delete the recorded server with those
resources. Delete the dedicated security group after confirming it has no
other attached resources.

```bash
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
