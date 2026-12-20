# Google Cloud Compute Engine

The Debian 12 x86_64 private 0.13 candidate was qualified using this
recipe in Frankfurt. See the [qualification report](../qualification-013.md)
for the exact tested artifacts and remaining release checks. Use the
approved project and selected region/zone, a reviewed
Debian 12 or Ubuntu 24.04 image, and a compatible machine type. An
`e2-medium` VM is an initial x86_64 test choice. Use the exact image name
and its trusted image project, rather than the mutable image-family alias.
The recipe creates a dedicated custom network/subnet, two firewall rules,
one VM, a persistent boot disk and an ephemeral external IPv4 address. It
does not attach a service account, so the guest receives no cloud API role.

Set `PROJECT`, `ZONE`, `REGION` (the zone's region), `NAME`, `TYPE`, `IMAGE`,
`IMAGE_PROJECT` and `SSH_CIDR` (restricted operator IPv4 CIDR). From the
repository root check the active identity and reviewed inputs:

```bash
gcloud auth list --filter=status:ACTIVE
gcloud compute images describe "$IMAGE" --project="$IMAGE_PROJECT"
gcloud compute machine-types describe "$TYPE" --zone="$ZONE" --project="$PROJECT"
gcloud compute instances list --project="$PROJECT"
gcloud compute networks list --project="$PROJECT"
```

Use the project's existing authorized SSH identity. Where OS Login is
enforced, confirm the operator already has the required access. For
instance-metadata SSH (only where the project permits it), create a local
file `SSH_METADATA` containing the operator username followed by a colon
and one existing public SSH key, for example `operator:ssh-ed25519 ...`.
Never include the private key. The VM command below blocks project-wide
metadata SSH keys. If OS Login applies, omit the `ssh-keys` metadata file
argument and use the project's approved OS Login workflow instead. Do not
disable OS Login or change project-wide policy to make the recipe work.

## Network and instance

Choose a private, nonconflicting subnet CIDR such as `10.77.0.0/24`. The
network and rules are unique to this test. Budget the VM, boot disk,
ephemeral public IPv4 and egress for the approved run duration.

```bash
gcloud compute networks create "${NAME}-net" --subnet-mode=custom --project="$PROJECT"
gcloud compute networks subnets create "${NAME}-subnet" --network="${NAME}-net" \
  --region="$REGION" --range=10.77.0.0/24 --project="$PROJECT"
gcloud compute firewall-rules create "${NAME}-ssh" --network="${NAME}-net" \
  --direction=INGRESS --action=ALLOW --rules=tcp:22 --source-ranges="$SSH_CIDR" \
  --target-tags="$NAME" --project="$PROJECT"
gcloud compute firewall-rules create "${NAME}-web" --network="${NAME}-net" \
  --direction=INGRESS --action=ALLOW --rules=tcp:80,tcp:443 --source-ranges=0.0.0.0/0 \
  --target-tags="$NAME" --project="$PROJECT"
gcloud compute instances create "$NAME" --project="$PROJECT" --zone="$ZONE" \
  --machine-type="$TYPE" --image="$IMAGE" --image-project="$IMAGE_PROJECT" \
  --subnet="${NAME}-subnet" --tags="$NAME" \
  --boot-disk-size=30GB --boot-disk-type=pd-balanced \
  --no-service-account --no-scopes --metadata=block-project-ssh-keys=TRUE \
  --metadata-from-file="ssh-keys=$SSH_METADATA"
gcloud compute instances describe "$NAME" --zone="$ZONE" --project="$PROJECT"
```

Read back the assigned address, applied firewall rules and disk auto-delete
flag. Record the exact VM, network, subnet, firewall rules and disk
identities. Respect any organization's external-IP policy; public HTTPS
qualification needs an approved direct public IPv4. Verify the default
internet route and guest firewall. Do not bypass identity or network
policies if the VM cannot be created or reached.

Copy [prepare-linux.sh](../prepare-linux.sh) to the fresh guest over the
existing approved SSH connection and execute it once with `sudo bash`.
Google's startup script runs again on reboot; this recipe deliberately
uses the one-time SSH preparation instead. Set the two temporary DNS A
records to the external IPv4 and follow the [common qualification](../README.md).

## Teardown

After uninstall, verify the recorded VM has only its disposable boot disk
attached. Remove the VM and its disk, followed by the two dedicated rules,
subnet and network. Gcloud prompts for deletions; confirm the exact project
and resource names displayed.

```bash
gcloud compute instances delete "$NAME" --zone="$ZONE" --project="$PROJECT" --delete-disks=all
gcloud compute firewall-rules delete "${NAME}-ssh" "${NAME}-web" --project="$PROJECT"
gcloud compute networks subnets delete "${NAME}-subnet" --region="$REGION" --project="$PROJECT"
gcloud compute networks delete "${NAME}-net" --project="$PROJECT"
gcloud compute disks list --project="$PROJECT"
gcloud compute addresses list --project="$PROJECT"
```

Verify all recorded resources are gone, the ephemeral address is released,
and the temporary DNS records are removed. Compare against the original
inventory and confirm retained resources and billing. Existing project,
image publishers, SSH identity and access policy are outside the test.

References: [VM creation flags](https://docs.cloud.google.com/sdk/gcloud/reference/compute/instances/create),
[firewall commands](https://docs.cloud.google.com/compute/docs/gcloud-compute/common-commands),
[instance startup scripts](https://docs.cloud.google.com/compute/docs/instances/startup-scripts/linux).
