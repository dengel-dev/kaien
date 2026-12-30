# Free placement beta walkthrough

Use the self-hosted Kaien controller on your own Linux Docker host. The
controller and local app placement need no hosted account or paid control
plane. Kaien is AGPL-3.0. Host, DNS, registry and certificate infrastructure
remain the operator's responsibility. The controller can operate locally
without a hosted service; image pulls and public certificate issuance need
network access unless the required images and certificates are already
available through your own infrastructure.

## Prepare

Follow [installation](installation.md) for a fresh host. Choose hostnames you
control for the dashboard and the app, including an
app alias, for example `control.example.org`, `app.example.org` and
`alias.example.org`. Point all three at the host, allow
TCP 80 and 443, and check that any AAAA records actually reach it.
Use the normal trusted certificate setup for public access. Keep the
controller config and its keys private outside the project checkout.

For an isolated local exercise, use the installed controller's local
addresses and a preloaded image. Public DNS and TLS acceptance require
a separate reachable host. The [Score example](../examples/score.yaml)
shows an image on port 80. For the comparison form choose a tag protected
against overwrites by your registry. Confirm the served digest in the receipt.

## Compare the servers you already pay for

1. Run the 0.20, 0.21 or 0.22 controller on Linux. For remote targets, update the agent,
   [verify its key](fleet.md) independently and enroll it. Wait for a fresh
   observation in **Servers**. Older agents still support manual deployment.
2. Open **New app** then **Compare servers**. Use one stateless Docker image,
   for example `nginx`, tag `alpine`, container port `80`. Choose a unique
   name. Enter both hostnames together as `app.example.org,alias.example.org`.
   Confirm the tag exists for the selected architecture. Tags can change.
3. Enter peak usage, including startup, image unpacking and overlap during a
   rollout. CPU is a share of the whole machine. Use 10% for a workload that
   consumes a tenth of the host. Enter region labels yourself. The controller
   uses the observed host architecture and your required region.
4. Use one currency for every server. Enter extra costs for this app and
   extra traffic in separate fields. Include storage, IPv4, backup or plan
   changes where applicable. Use zero only when you have checked it. A blank
   extra cost or traffic cost excludes that price from ranking. A missing
   current bill hides the monthly total and still allows incremental comparison.
5. Compare costs. Inspect exclusions and the operator-supplied prices. A host
   already costing EUR 24 with zero extra cost beats one costing EUR 6 with
   EUR 2 extra traffic. If the EUR 24 host lacks RAM, the EUR 6 host can win
   at EUR 2 extra and EUR 8 total. No VM is purchased or resized.
6. Confirm the reviewed image and server. An approval lasts two minutes and
   is single-use. A new recommendation replaces the earlier one in the same
   session. Review again after a conflict.
   In 0.21 and 0.22, history follows the exact approved deployment. Verify its
   receipt and test both HTTPS addresses. In 0.20, open the app and check
   the deployment history manually. A failed deployment can leave
   the registered app for diagnosis. Check the existing app before retrying.

This compares current observations with a 10% margin and the greater of
configured memory reservations and measured usage. Estimates are advisory.
They do not impose resource limits. Check peak demand from uncapped apps and
scheduled jobs separately. Disk space refers to the observed root filesystem.
Verify Docker's storage mount if different. A new deployment requires a new
observation of that host before offering its headroom again. CPU and memory
estimates cannot guarantee a successful start. Kaien still runs its normal
readiness checks. Apps stay on the reviewed server through later updates.
Use manual registration for a specific pin, private registry credentials,
volume mounts, other source types or a custom readiness probe.

## Free beta exercise

[Try the seven-day exercise](operator-beta.md) on your own servers. First
choose whether to take part and whether to share a private worksheet. Deploy
one small stateless app, then choose whether to return within 168 hours and
deploy a different known-good revision without help. Check the signed receipt
and served revision on both names in each session. The guide includes simple
private feedback steps; nothing is reported automatically.

The free controller remains usable without the proposed hosted Watch service.
A separate, explicit Watch request records interest only. The proposed terms
are an optional 30-day trial, no card or automatic charge, then EUR 9 per
workspace per month for one controller and its enrolled servers if you choose
to subscribe. Infrastructure is billed separately. Volunteering for an
independent recovery drill is a separate choice and does not establish a
successful drill or authorize Watch.

## Deploy and recover manually

1. Open **New app**, then **Advanced registration**. Enter a unique
   app name such as `placement-demo`. In **Domain**, enter both app
   hostnames separated by a comma. Set the container port to 80, select
   **Docker Image**, and enter the approved image and tag. Choose
   **Local server**, leave auto-deploy off, and select **Deploy after
   registration**. Submit the registration and open the app to check
   its deployment. Configure an HTTP readiness path of `/` for Nginx
   in the app settings before deployment if using a separate registration.
2. Check both application URLs and inspect status, deployment history and
   receipts. Confirm the serving image identity and verify the receipt.
   Test the public hostname and HTTPS from a client separately.
3. Open **Review update** on the app and select a second approved image
   revision. Check the existing app and both hostnames before approving.
   Keep the first image available on the host or in your registry. Confirm
   the new release serves on both hostnames before continuing.
4. Inspect the previous deployment and run `kaien apps rollback placement-demo`
   from the trusted operator environment. Confirm the rollback prompt
   only after checking the target. Recheck status, receipts and the URL.
   Rollback uses a retained image with current runtime settings. Restore
   older configuration or data separately if needed.

Useful read-only checks follow. Use `--config` to select the trusted
controller config when necessary, as described in the [CLI guide](cli.md).

```sh
kaien apps status placement-demo
kaien apps deployments placement-demo
kaien apps receipts placement-demo
```

If readiness fails, inspect history and the currently serving release
before retrying. An unhealthy candidate should leave the previous
healthy release serving. See [first deployment](first-deployment.md)
for recovery details and [receipts](receipts.md) for verification.

## Local regression

Install Rust/Cargo with cached workspace dependencies, Node.js and npm.
Install the UI dependencies with `npm ci --prefix ui` before running the
check. The script builds the UI for embedding, then runs the offline
checks. From the repository root run `scripts/check-free-placement.sh`.
The config crate tests include the bundled Score image and routing manifest
tests. The offline API test checks registration of both domains and rejection
of rollback without a prior image. The script does not start Docker, deploy,
verify a receipt, contact DNS or exercise rollback on a running host. Record
those operator checks separately.
