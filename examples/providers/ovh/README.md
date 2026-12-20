# OVHcloud Public Cloud

Recipe for a regular Public Cloud region using OpenStack. The private
0.13 Debian 12 x86_64 candidate passed runtime, public HTTPS, manual
package repeat/removal and teardown on a DE1 b3-16 instance created via the
OVHcloud API. The OpenStack CLI creation path needs separate qualification.
See the [qualification report](../qualification-013.md).

Select a
reviewed Debian 12 or Ubuntu 24.04 image, an instance flavor with the
approved CPU/memory/root-disk allocation and a pre-existing public SSH key.
Use the local boot disk provided by the flavor and the existing public
`Ext-Net` network. Local Zones and private-network/floating-IP setups require
separate qualification. Use hourly billing for the disposable test.

Load the approved project and region's OpenStack CLI configuration from the
operator's secret store. Do not copy it onto the VM. Set `NAME`, `IMAGE_ID`,
`FLAVOR_ID`, `KEY_NAME`, `PUBLIC_NETWORK_ID` (the region's `Ext-Net` ID) and
`SSH_CIDR` (restricted operator IPv4 CIDR). From the repository root:

```bash
openstack flavor show "$FLAVOR_ID"
openstack image show "$IMAGE_ID"
openstack network show "$PUBLIC_NETWORK_ID"
openstack keypair show "$KEY_NAME"
openstack server list
openstack port list
openstack volume list
```

Create a dedicated security group with explicit IPv4 ingress. Do not attach
or change the regional default security group (its policies may be broad).
Use a unique name and record the security group ID on creation.

```bash
openstack security group create "${NAME}-sg"
openstack security group rule create --ingress --ethertype IPv4 --protocol tcp \
  --dst-port 22 --remote-ip "$SSH_CIDR" "$SECURITY_GROUP_ID"
openstack security group rule create --ingress --ethertype IPv4 --protocol tcp \
  --dst-port 80 --remote-ip 0.0.0.0/0 "$SECURITY_GROUP_ID"
openstack security group rule create --ingress --ethertype IPv4 --protocol tcp \
  --dst-port 443 --remote-ip 0.0.0.0/0 "$SECURITY_GROUP_ID"
openstack server create --flavor "$FLAVOR_ID" --image "$IMAGE_ID" \
  --key-name "$KEY_NAME" --network "$PUBLIC_NETWORK_ID" \
  --security-group "$SECURITY_GROUP_ID" \
  --user-data examples/providers/prepare-linux.sh --wait "$NAME"
openstack server show "$NAME"
```

Record the server ID and public port ID. Confirm the attached port has
port security enabled and only the dedicated security group, and verify
the outbound rules permit the test downloads. The provider may also assign
IPv6; keep inbound IPv6 closed unless separately approved and tested. Use
the image's default SSH username, wait for successful cloud-init and follow
the [common qualification](../README.md), pointing both A records to the
actual direct public IPv4. No separate volume, reserved or floating IP,
vRack or new key pair is needed for this recipe.

## Teardown

After uninstall, delete only the recorded instance and security group:

```bash
openstack server delete --wait "$SERVER_ID"
openstack security group delete "$SECURITY_GROUP_ID"
openstack server list
openstack port list
openstack volume list
openstack floating ip list
```

Compare initial and final inventories; verify instance-owned interfaces,
local boot storage and the basic public address are gone. If a distinct
volume or address was explicitly created for the run, verify and release
it by its recorded ID as well. Retire the temporary DNS records and check
quota, eventual hourly occupancy and remaining provider charges. Preserve
the existing project, external network and key pair.

References: [OVHcloud instance creation](https://docs.ovhcloud.com/en/guides/public-cloud/compute/getting-started),
[OVHcloud security groups](https://docs.ovhcloud.com/en/guides/public-cloud/compute/setup-security-group),
[OpenStack server commands](https://docs.openstack.org/python-openstackclient/latest/cli/command-objects/compute/v2/index.html).
