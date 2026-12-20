# Hetzner Cloud

The Debian 12 x86_64 private 0.13 candidate was qualified using hcloud in
Falkenstein. See the [qualification report](../qualification-013.md).
Select an approved hcloud project/context, region (e.g.
Falkenstein or Nuremberg), current server type with at least the agreed
test resources, an exact Debian 12 or Ubuntu 24.04 image ID and an existing
SSH key. Check server type architecture and root-disk size; the root disk
is included with the server type. Use a separate public IPv4 and no extra
volume or backup for the disposable fixture.

From the repository root, set `CONTEXT`, `NAME`, `LOCATION`, `TYPE`,
`IMAGE`, `SSH_KEY` and `SSH_CIDR` (restricted operator IPv4 CIDR).
Review inventory and current prices first.

```bash
hcloud --context "$CONTEXT" server-type describe "$TYPE"
hcloud --context "$CONTEXT" image describe "$IMAGE"
hcloud --context "$CONTEXT" server list
hcloud --context "$CONTEXT" primary-ip list
```

Create a dedicated firewall, restricted SSH ingress and public web ports.
A unique name keeps cleanup within this run. The server will use only
the approved firewall and the explicitly allocated IPv4.

```bash
hcloud --context "$CONTEXT" firewall create --name "${NAME}-fw"
hcloud --context "$CONTEXT" firewall add-rule "${NAME}-fw" \
  --direction in --protocol tcp --port 22 --source-ips "$SSH_CIDR"
hcloud --context "$CONTEXT" firewall add-rule "${NAME}-fw" \
  --direction in --protocol tcp --port 80 --source-ips 0.0.0.0/0
hcloud --context "$CONTEXT" firewall add-rule "${NAME}-fw" \
  --direction in --protocol tcp --port 443 --source-ips 0.0.0.0/0
hcloud --context "$CONTEXT" primary-ip create --name "${NAME}-ip" \
  --type ipv4 --location "$LOCATION" --assignee-type server --auto-delete=true
hcloud --context "$CONTEXT" server create --name "$NAME" --location "$LOCATION" \
  --type "$TYPE" --image "$IMAGE" --ssh-key "$SSH_KEY" \
  --firewall "${NAME}-fw" --primary-ipv4 "${NAME}-ip" --without-ipv6 \
  --label kaien-purpose=provider-qualification \
  --user-data-from-file examples/providers/prepare-linux.sh
hcloud --context "$CONTEXT" server describe "$NAME"
```

Record the server, firewall and primary IP IDs. Connect using the image's
SSH username and the registered key. Wait for cloud-init completion and
run the [common qualification](../README.md). Check the public IPv4 is
the address in both temporary DNS records. Hetzner's firewall is separate
from any host firewall; verify effective connectivity before the test.

## Teardown

After uninstall, delete only the recorded disposable server and its
firewall. The selected primary IP has auto-delete enabled, but verify its
ID independently. If server creation failed or the address was detached,
delete that recorded test IP explicitly.

```bash
hcloud --context "$CONTEXT" server delete "$SERVER_ID"
hcloud --context "$CONTEXT" firewall delete "$FIREWALL_ID"
hcloud --context "$CONTEXT" primary-ip list
```

Verify the server, firewall and address IDs disappeared; check volumes,
snapshots, backups and DNS, and reconcile charges against the initial
inventory. Existing SSH keys and project networks stay outside the run.

References: [server creation](https://github.com/hetznercloud/cli/blob/main/docs/reference/manual/hcloud_server_create.md),
[firewall rules](https://github.com/hetznercloud/cli/blob/main/docs/reference/manual/hcloud_firewall_add-rule.md),
[primary IPv4](https://github.com/hetznercloud/cli/blob/main/docs/reference/manual/hcloud_primary-ip_create.md).
