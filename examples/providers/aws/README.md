# AWS EC2 installation recipe

This template creates one disposable EC2 instance, encrypted gp3 root
storage and a dedicated security group in an existing public subnet.
It uses an existing SSH key pair and accepts an exact Linux AMI ID. Install
Kaien through the normal reviewed interactive installer over SSH.

**Qualification status:** the exact template passed `ValidateTemplate` in
`eu-north-1` and local resource-schema validation. The first live test
stack rolled back before creating an instance because its execution
identity lacked `ec2:DescribeVpcs`. The equivalent EC2 API configuration
passed the private 0.13 Debian 12 x86_64 runtime, public HTTPS, manual
package repeat/removal and provider teardown checks. The exact
CloudFormation stack was subsequently created successfully in a separately
approved test account in `eu-north-1`. Consult the
[qualification report](../qualification-013.md) for precise evidence and
remaining signed-bootstrap tests.

## Review the inputs

Use the approved test account and a region that offers the selected
instance type and AMI. `t3.medium` (x86_64) and `t4g.medium` (arm64)
are the starting 2-vCPU/4-GiB test allocations. Select either an official
Debian 12 or Ubuntu 24.04 image, then verify publisher, architecture,
root device and configured volumes. Use a subnet in the selected VPC
with an internet gateway route; the stack creates neither a VPC nor DNS.
It assigns a public IPv4 address that can change after a stop/start.
The host uses IMDSv2, has no instance profile, and uses standard burst
credits. There is no Kaien credential or install command in EC2 user data.

Example read-only checks, with your already configured AWS CLI profile:

```bash
aws ec2 describe-images --region "$REGION" --image-ids "$AMI" \
  --query 'Images[].{Owner:OwnerId,Arch:Architecture,Root:RootDeviceName,Devices:BlockDeviceMappings}'
aws ec2 describe-subnets --region "$REGION" --subnet-ids "$SUBNET" \
  --query 'Subnets[].{Vpc:VpcId,Zone:AvailabilityZone}'
aws ec2 describe-instance-types --region "$REGION" --instance-types "$TYPE" \
  --query 'InstanceTypes[].{Arch:ProcessorInfo.SupportedArchitectures,VCpu:VCpuInfo.DefaultVCpus,Memory:MemoryInfo.SizeInMiB}'
```

Review the selected subnet's effective route table, internet gateway,
network ACLs and host firewall. For a public ACME test, explicitly select
the public IPv4 CIDR for ports 80/443. Use a restricted operator CIDR for
SSH, normally a `/32`; the template rejects SSH `/0`. Keep ports such as
Docker, BuildKit, MCP, admin API and private preview fixtures out of this
security group. Confirm egress permits distribution and release downloads,
Git fetches and DNS/ACME. Budget EC2 occupancy, EBS storage, public IPv4,
egress and any external backup storage using the region's current prices.
The template's root volume is deleted with the disposable instance.

## IAM boundary

Use a narrowly scoped operator identity or an existing CloudFormation
service role for the test stack. Review permissions for the following
operations, scoped to the approved account, region and resources wherever
the action supports resource or tag conditions:

- CloudFormation stack creation/change-set creation, inspection,
  execution, and deletion of the named test stack.
- EC2 describe operations for the reviewed AMI, instance type, subnet,
  networking, key pair, instance, volumes, interfaces and security group.
- EC2 `RunInstances`, `TerminateInstances`, create/delete the dedicated
  security group, authorize/revoke its allowed rules, and tag created
  instance and volume resources. Verify the CloudFormation handlers'
  required read and modification actions in the test account.
- `iam:PassRole` is needed only if selecting an already-approved
  CloudFormation service role. No instance role, new IAM role or AWS key
  is part of the stack.

Determine the final least-privilege policy with the actual change set and
the account's IAM/CloudTrail evidence. These operation groups are the
review starting point; they have not been independently IAM-qualified.

## Create, install and verify

Only run these commands against approved disposable resources. Use a
unique stack name and set the variables from the reviewed inputs. Review
current prices and a deletion deadline before execution. `WEB_CIDR` must
be explicitly chosen (public HTTP/HTTPS for the ACME test).

```bash
aws cloudformation deploy --region "$REGION" \
  --stack-name "$STACK" --template-file examples/providers/aws/ec2.yaml \
  --parameter-overrides \
    VpcId="$VPC" SubnetId="$SUBNET" ImageId="$AMI" \
    RootDeviceName="$ROOT_DEVICE" InstanceType="$TYPE" KeyName="$KEY_NAME" \
    SshCidr="$SSH_CIDR" WebIngressCidr="$WEB_CIDR" RootVolumeGiB=30 \
  --no-execute-changeset
```

Review the produced change set, including the dedicated security group,
instance and encrypted root volume. Execute the reviewed change set
only after approval, then wait for stack completion. Read outputs and
capture the instance, its root volume, network interface, public IPv4 and
security group identifiers privately.

```bash
aws cloudformation describe-stacks --region "$REGION" --stack-name "$STACK" \
  --query 'Stacks[0].Outputs'
```

SSH using the username documented for the AMI. Point two temporary DNS-only
A records to `PublicIp`. Follow the entire [provider qualification
checklist](../../../docs/provider-installation.md), including real runtime
fixtures before installing Kaien, public TLS, signed receipt, rerun,
upgrade/restore and uninstall. The stack has no dependency on a Dengel
account. Updating AMI or disk parameters can replace the instance and its
root disk; Kaien upgrades use the [release upgrade procedure](../../../docs/installation.md)
inside the existing guest instead.

## Teardown

Save required evidence and any approved backup before deleting. After
uninstall, delete only the test stack and its temporary DNS records. The
stack's dedicated instance, attached root volume and interface, public
address, and dedicated security group are disposable. Existing VPC,
subnet and key pair are outside its ownership.

```bash
aws cloudformation delete-stack --region "$REGION" --stack-name "$STACK"
aws cloudformation wait stack-delete-complete --region "$REGION" --stack-name "$STACK"
```

Query EC2 for each previously recorded instance, volume, interface and
security-group ID, and independently confirm the DNS records were removed.
Compare before/after inventories and verify any charges, snapshots or
other intentionally retained resources. Keep the report private until
identifiers, hostnames and credential-bearing artifacts are redacted.

AWS references: [EC2 network interface](https://docs.aws.amazon.com/AWSCloudFormation/latest/TemplateReference/aws-properties-ec2-instance-networkinterface.html),
[instance metadata options](https://docs.aws.amazon.com/AWSCloudFormation/latest/TemplateReference/aws-properties-ec2-instance-metadataoptions.html),
[EBS block device mapping](https://docs.aws.amazon.com/AWSCloudFormation/latest/TemplateReference/aws-properties-ec2-instance-ebs.html).
