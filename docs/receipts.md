# Deployment receipts

Local deployments use the controller signing key. Remote deployments require
a [pinned agent key](fleet.md). The agent signs a container start observation,
and the controller checks readiness before switching traffic and storing the
receipt. Check the deployment outcome separately. Missing evidence is unverified.

```bash
curl -H "X-Kaien-CLI-Token: $TOKEN" \
  http://localhost:3900/api/apps/$APP_ID/receipts
```

```json
{
  "id": "4f2c…",
  "app_name": "api",
  "domain": "api.example.com",
  "commit": "9c1f0a4e…",
  "source": "https://github.com/example/api",
  "image_digest": "sha256:1a2b…",
  "image_ref": "kaien-api:build-71",
  "previous_image_digest": "sha256:9f8e…",
  "deployed_at": "2026-08-22T09:14:02Z",
  "signature": "3d5a…",
  "signing_key_id": "b41c…"
}
```

## What a receipt proves

A valid signature identifies the signing key and protects the signed
fields against undetected edits. The host holds the signing key. Anyone
with access to that key can forge a claim.

| Question | What the receipt establishes |
|---|---|
| Which revision served traffic on 14 August? | The recorded deployment at a point in time. Confirm actual requests with route and access logs. |
| Did this image come from that commit? | The signer's stated association. Independent build provenance is required to establish how the image was built. |
| Has this record been edited? | Changes to signed fields invalidate the signature. The local v1 payload excludes the trigger. |
| Does this convince a verifier who distrusts the host? | No. That requires an independent witness or signer. |

For a connected node, Dengel also verifies the signed response covering
the operation, target, artifact, health result and deployment receipt.

## Why the digest matters more than the tag

A receipt records both `image_ref` (`kaien-api:build-71`) and `image_digest`
(`sha256:…`). Only the second is a claim.

Tags are mutable. `kaien-api:build-71` can be repointed at different bytes at any
time, so a receipt naming only a tag attests to nothing durable. The digest names
the bytes that actually ran.

The same reasoning applies to the commit: a branch name moves, a SHA does not.
Receipts record the resolved SHA, including for manual and API-triggered deploys
where no webhook supplied one.

## Verifying

```bash
kaien apps receipts api
kaien apps verify-receipt api "$RECEIPT_ID"
```

The controller checks local receipts against its current signing key. For
remote deployments it checks that the app still targets the same server and
that the observed signature matches its current operator pin. Revoking a pin
leaves historical data intact, with its current verification status false.
Verification recomputes the canonical payload and checks the signature. The
payload format is versioned (`kaien-receipt-v1`) with a fixed field order, and
excludes the signature fields — a signature cannot cover itself.

Remote receipts use `kaien-remote-receipt-v2` and sign the server ID, full
container ID, published port and trigger alongside the deployment, previous
image and observed Docker image ID. A remote start observation describes a
running container. The controller checks application readiness separately.
The Docker image ID identifies the local runtime image; a registry manifest
digest belongs in the digest-qualified `image_ref`.

Local Compose receipts use `kaien-compose-receipt-v3`. They sign the source
branch, Compose file, selected service and route container, published app
port, full inventory of service container IDs, immutable image IDs,
Compose config hashes and lifecycle states. One-off run containers are
excluded and no environment values are recorded. The single-image digest
field is empty because a Compose release can contain several images. Existing
v1/v2 signatures and receipt verification remain compatible. Older Compose
receipts remain verifiable but require a new deployment for drift assessment.

**Treat the payload format as a wire format.** Changing field order or adding a
field to it invalidates every receipt already issued.

## The chain

Each receipt records `previous_image_digest`, so an app's deployments form a
chain that can be walked backwards. A gap means either the first deployment, or
one made before receipts existed.

Receipts are written with `INSERT OR IGNORE` and never updated. A record that
can be overwritten is not evidence of anything.

## What is not recorded

- **Deployments that failed before cutover.** The controller stores the success
  receipt only after the proxy swap and successful readiness checks.
- **Unattributed registry images.** The source and commit remain null unless
  a signed Dengel deployment binds a specific commit to the registry digest.
- **What the workload did afterwards.** That is [egress
  observation](egress.md), which is separate and off by default.

## Over MCP

`kaien_deployment_receipts` returns an app's receipts; `kaien_verify_receipt`
checks one. The verify tool returns an `attests` field alongside the boolean,
stating what the signature establishes — an agent asking "is this valid" should
get the scope of the claim, not just `true`.

## Git and connected builds

A [Git deployment](git-projects.md) records the commit and a signed
`project:git:` source record. This contains the selected tree and reviewed
policy. The receipt is needed to authorize later automatic deployments.
A [connected deployment](fleet.md) uses `dengel:sha256:<hex>` as its
signed source. Compare it to the SHA-256 of the original artifact statement
bytes. Keep that statement and its SBOM with the build evidence. Serializing
the statement again may change its digest.
