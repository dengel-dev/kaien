# Microsoft Azure Linux VM

Draft recipe. Use an approved subscription, region and dedicated disposable
resource group. Select an official exact Ubuntu 24.04 or Debian 12 marketplace
image URN with a concrete version, and a machine size compatible with it
(e.g. `Standard_B2s` for an initial x86_64 2-vCPU/4-GiB test if available).
Review the price of VM, managed OS disk, static public IPv4 and egress.
No managed identity, VM password or automatically generated key is needed.

Set `SUBSCRIPTION`, `LOCATION`, `GROUP`, `NAME`, `IMAGE`, `SIZE`, `ADMIN_USER`,
`SSH_PUBKEY` (path to the existing public key) and `SSH_CIDR` (restricted
operator IPv4 CIDR). Review the active subscription and exact image/size:

```bash
az account show --subscription "$SUBSCRIPTION" --query '{name:name,id:id}'
az vm image show --subscription "$SUBSCRIPTION" --location "$LOCATION" --urn "$IMAGE"
az vm list-skus --subscription "$SUBSCRIPTION" --location "$LOCATION" --size "$SIZE" --all
az group exists --subscription "$SUBSCRIPTION" --name "$GROUP"
```

The group must be new and exclusive to this test. Use a unique VM and group
name and record the initial inventory. A separate virtual network and
network security group prevent changes to existing network resources.
The NSG allows scoped SSH and public HTTP/HTTPS; the VM creation command
does not request the CLI's default SSH rule.

```bash
az group create --subscription "$SUBSCRIPTION" --name "$GROUP" --location "$LOCATION"
az network vnet create --subscription "$SUBSCRIPTION" --resource-group "$GROUP" \
  --name "${NAME}-net" --address-prefixes 10.77.0.0/24 \
  --subnet-name "${NAME}-subnet" --subnet-prefixes 10.77.0.0/24 --location "$LOCATION"
az network nsg create --subscription "$SUBSCRIPTION" --resource-group "$GROUP" \
  --name "${NAME}-nsg" --location "$LOCATION"
az network nsg rule create --subscription "$SUBSCRIPTION" --resource-group "$GROUP" \
  --nsg-name "${NAME}-nsg" --name allow-operator-ssh --priority 100 \
  --direction Inbound --access Allow --protocol Tcp --source-address-prefixes "$SSH_CIDR" \
  --destination-port-ranges 22
az network nsg rule create --subscription "$SUBSCRIPTION" --resource-group "$GROUP" \
  --nsg-name "${NAME}-nsg" --name allow-public-web --priority 110 \
  --direction Inbound --access Allow --protocol Tcp --source-address-prefixes 0.0.0.0/0 \
  --destination-port-ranges 80 443
az vm create --subscription "$SUBSCRIPTION" --resource-group "$GROUP" \
  --name "$NAME" --location "$LOCATION" --image "$IMAGE" --size "$SIZE" \
  --admin-username "$ADMIN_USER" --authentication-type ssh --ssh-key-values "$SSH_PUBKEY" \
  --vnet-name "${NAME}-net" --subnet "${NAME}-subnet" --nsg "${NAME}-nsg" --nsg-rule NONE \
  --public-ip-address "${NAME}-ip" --public-ip-sku Standard --public-ip-address-allocation static \
  --os-disk-size-gb 30 --storage-sku StandardSSD_LRS --os-disk-delete-option Delete \
  --nic-delete-option Delete --custom-data examples/providers/prepare-linux.sh
az vm show --subscription "$SUBSCRIPTION" --resource-group "$GROUP" --name "$NAME" --show-details
```

Record the VM, NIC, public IP, OS disk, VNet and NSG IDs before proceeding.
Verify effective subnet and NIC security rules, that a static public IPv4
was actually created, and that no public SSH rule overrides the restricted
CIDR. The `--custom-data` script prepares distro packages and local Docker
only. Wait for `cloud-init status --wait` over the approved SSH connection.
Point both A records directly at the public address, then follow the
[common qualification](../README.md). Check the VM's OS disk holds all
synthetic app state and verify its encryption and delete behavior.

## Teardown

After the Kaien uninstall test, review the resource group's complete
inventory and confirm it contains only resources owned by this disposable
run. Delete that group to remove the VM, disks and networking. Azure CLI
requires confirmation; verify the exact subscription and new test group.

```bash
az resource list --subscription "$SUBSCRIPTION" --resource-group "$GROUP" --output table
az group delete --subscription "$SUBSCRIPTION" --name "$GROUP"
az group exists --subscription "$SUBSCRIPTION" --name "$GROUP"
```

Wait for deletion to complete; verify each recorded resource ID is absent
and no disk, reserved IP or snapshot remains in another group. Remove
temporary DNS, compare before/after inventories and reconcile charges.
Existing networks, policies and identities are outside the test group.

References: [Linux VM creation options](https://learn.microsoft.com/en-us/cli/azure/vm?view=azure-cli-lts),
[network security groups](https://learn.microsoft.com/en-us/azure/virtual-machines/network-overview),
[VM resource deletion](https://learn.microsoft.com/en-us/azure/virtual-machines/delete).
