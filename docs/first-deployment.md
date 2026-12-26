# From checkout to a serving app

Use a Linux host with [Kaien running](../README.md#quick-start) and a
trusted project. Run the CLI as an operator with access to the controller
config and local Docker engine. Keep the config outside the project. Pass
`--config /absolute/path/to/kaien.toml` if it is outside `/etc/kaien`.

## Controller projects

To deploy from Git, [select a repository and branch](git-projects.md).
Review the exact commit and the proposed deployment before confirming.
A published Dengel Git project or public GitHub repository needs no
preconfigured checkout. Type `kaien deploy --repository` to choose.
For [automatic updates](git-projects.md#configure-a-source-once), select
a configured alias for Dengel Git or GitHub from the start.
[Switch views](interfaces.md) at any time during review.

Start with [examples/score.yaml](../examples/score.yaml) for a standalone
image. You can deploy it without configuring a checkout or installing a
builder. For `image: .` or a project without Score, choose a Git source or named checkout.

| Interface | Review and deploy |
|---|---|
| Web | Open **New app**. Choose **Git repository**, **Docker image**, **Static site**, **Compose**, **Configured source** (when available) or **Score file**. Select **Review changes**, check the domain, port, readiness check and service changes, then select **Publish app**. |
| TUI | Run `kaien tui` and press **D**. Use **j** for Dengel Git, **g** for GitHub, **s** for a checkout, **f** for a standalone Score file or **o** for a Score override. Press **Enter** to plan. After review press **a**, type `yes` and press **Enter**. |
| CLI | Run `kaien deploy --list-sources`, then `kaien deploy --source demo`. For the image example use `kaien deploy --score-file examples/score.yaml`. |
| MCP | Use [project tools](mcp.md#project-deployments) to list sources, plan, confirm and check status. |

### Deploy a Docker image from the dashboard

Choose **Docker image** and enter a tagged reference such as `nginx:alpine`,
an app name such as `hello-web` and the container port (`80` for nginx).
A tag can move between review and pull. Use a reference such as
`registry.example.org/team/web@sha256:<digest>` to pin the image.
Set the domain and readiness path if needed. Use **Add variable** for runtime
variables. Review shows the variable names. Kaien sends the values separately
from the generated Score manifest.

Check the app name and route before publishing. Reusing an existing project
name can replace its current release. After publication check the running
image digest, logs and signed receipt. For fleet placement, webhook setup or
registration without immediate deployment, use **Advanced registration**.

### Import a stateless Compose stack

Select **Compose** and load or paste a UTF-8 manifest up to 32 KiB.
Enter the **Public service** name (`web` here), an app name and a domain.
Use `/` as the readiness path for this example.

```yaml
services:
  web:
    image: nginx:alpine
    expose: [80]
  private:
    image: nginx:alpine
    expose: [80]
    environment: [PRIVATE_MODE]
```

Choose **Review changes** and supply the requested `PRIVATE_MODE` value
separately. Review again before publishing. The variable is supplied only to
`private`. Services share an isolated network and can address each other by
service name, such as `private:80`. Only the selected public service receives
the app's HTTPS route.

Kaien checks the public readiness path and the private services' TCP listeners
before switching the route. An unhealthy candidate leaves the previous release
serving. The signed receipt binds the manifest hash and resolved image
identities. Rollback uses the retained exact images and per-service environment
from the encrypted revision. Keep the referenced Docker images available.

The import accepts one to eight stateless services, one exposed TCP port per
service, tagged or digest-pinned images and up to 64 environment names in total.
Use names only in the manifest and supply values during review. Inline values,
interpolation, host ports, builds, custom commands, network overrides,
persistent volumes and secrets files are unsupported. Keep secrets out of the
document, including comments. Existing [Git Compose deployments](git-projects.md)
use a separate runtime.

To tear down the stack, delete the app from the dashboard or run
`kaien apps delete <app-name> --yes`. Check that its containers and isolated
network have been removed. Docker images may remain cached on the host.

To practice a failed private listener, recovery and signed rollback, follow the
[first deployment exercise](first-release-review.md).

### Publish a static folder

Choose **Static site** and select your finished output folder, such as
`dist/`. Give the app a name and optionally a domain. Kaien accepts up to
256 files and 1 MiB of decoded data, with a nonempty `index.html` at the
root. Every uploaded file becomes public. Remove secrets and source maps
before choosing the folder. For server rendering, API routes or runtime
variables, deploy the Git project or a Docker image.

Review the count, byte size, domain, web server and source hash. The source
hash covers the exact file tree and Kaien's generated Dockerfile. Your browser
sends files during review. Kaien holds the selected bytes in memory for up to ten
minutes while you review them. Approval reconstructs the snapshot and verifies
both hashes before BuildKit runs.
Archives, hidden files, deployment recipes, source maps and server entry points
are rejected. Use ASCII letters, numbers, underscores, dots or hyphens in file
names. Keep each relative path within 240 bytes and 32 components. Kaien
accepts regular file contents only and never follows a path on your machine.
To change a file, choose the folder again and request a new plan. Approval
builds the frozen snapshot with BuildKit, checks `/index.html` on port 80,
then verifies the signed deployment receipt against the running image.
For a new version, review another folder using the same app name. Use the
deployment history to restore a previously verified release.

### Configure a source once

Place the trusted project on the controller. Give the controller account
read access. Add this table at the end of the operator's `kaien.toml` and
restart Kaien after setting the [builder environment](railpack.md).

```toml
[project_sources.demo]
path = "/srv/projects/demo"
# Optional private KEY=value file outside every checkout
# env_file = "/etc/kaien/inputs/demo.env"
```

Clients select `demo`. Keep all checkouts under operator control. Anyone
who can change one can change the code Kaien will run and the code that
receives its credentials. Use the same care when granting project deployment.
An operator input file prevents clients from overriding the workload file
or supplying replacement inputs. Keep secrets out of manifests, image names
and source. A client-supplied input passes through that client.

Choose **auto** to prefer a Dockerfile and otherwise detect with Railpack.
Select **railpack** or **dockerfile** to require it. A tagged or digest-pinned
Score image skips the build and requires **auto**. Check the hostname, port,
readiness path, variable names and previous deployment. For each Score resource
choose an existing managed service or approve provisioning an exact version.
Review again after supplying missing information.

A complete plan holds a private snapshot for ten minutes. The same browser
session, local CLI credential or MCP key must confirm it once. Up to eight
snapshots and two builds can be active. A changed project or service identity
requires a new review. A mutable image tag can resolve to a different digest
at pull time. Pin images by digest when identity must be fixed in advance.

Keep the job ID. Closing a client does not stop deployment. Jobs stay available
for one hour after completion. Restarting the controller clears plans and job
tracking. Check deployment history, receipts and retained services before
retrying. A verified result confirms the current deployment and running image.
Test DNS, HTTPS and application behavior separately.

## Start with a prebuilt image

From the Kaien source root, run `kaien deploy examples`. The command reads
[examples/score.yaml](../examples/score.yaml) and offers to deploy Nginx
at `welcome.localhost`. No compiler or builder is required. Review the
plan and type `y`. Use a digest-pinned image when reproducibility matters.

## Deploy code

Set up the [dedicated builder](railpack.md) once. Run these commands from
the Kaien source root to try the two examples without Dockerfiles.

```sh
kaien doctor --builder railpack
kaien deploy examples/hello-node --health-path /
kaien deploy examples/hello-python --health-path /
```

For your own application, change into its directory and run `kaien deploy .`.
For a monorepo, pass the service directory. Only files within the selected
root enter the filtered build snapshot. Listen on all interfaces. Kaien
uses the Score target port, an explicit port, a detected build port or
8080. Local builds receive this port in `PORT`. Supply `--port 3000` for a
server that always listens there. With no health path, Kaien checks the
TCP listener. Use `--health-path /ready` to require an HTTP readiness check.

A tagged or pinned Score image bypasses the build. With `image: .` or no
manifest, the root Dockerfile takes precedence. A broken Dockerfile fails
the deployment. To override detection, pass `--builder railpack` or
`--builder dockerfile`. See [Score](score.md) for variables, resources
and validation. Resolve conflicting CLI and manifest settings before applying.

## Review and automate

```sh
kaien deploy . --domain app.example.com --health-path /ready --plan
kaien deploy . --domain app.example.com --health-path /ready --yes
```

A directory preview with `kaien deploy . --plan` makes no controller requests. Railpack may download tools and
resolve dependencies. The preview assumes a new app and uses the proposed
hostname. Applying looks up the current release and preserves an existing
project's hostname. Each invocation prepares fresh inputs. For automated
deploys, pin the checkout and protect it from writes between steps.

Use `--env-file` with a private file outside the source directory. Without
Score, each nonempty line except lines starting with `#` is a literal
`KEY=value`. No shell expansion or quote stripping occurs. With Score,
supply exactly the requested input names. Approve services independently
with `--bind db` or `--provision db=16.7`. A manifest alone cannot create
a database. Provisioning can leave durable resources if a later step fails.
Inspect and reuse these explicitly. Changing bindings on a deployed project
requires an explicit attach or detach before applying the changed manifest.

## Check the result

On success stdout contains JSON with `url`, `app_id`, `deployment_id`,
`builder`, `image_digest` and `verified`. Progress goes to stderr. The CLI
waits for the exact operation, asks the controller to verify its signature,
checks the receipt against the project and confirms the operation is current.
For builds, the controller signs the source and plan hashes supplied by
the local operator and observes the running Docker image ID. Independent
builder provenance and public DNS or TLS checks are separate.

A `.localhost` address is local to the machine opening it. For external
access, use a real hostname from the first deployment, point it at this
node and wait for certificate issuance. Test it from a client with
`curl --fail https://app.example.com/ready`.

## Recovery

A failed first deployment may leave an app registration. Correct the
input and rerun the command. An unhealthy replacement leaves the preceding
healthy release in service. If a timeout or verification error occurs,
inspect deployment history before retrying. Run the following in a trusted
operator directory and substitute your app name.

```sh
cd /etc/kaien
kaien apps deployments hello-node
kaien apps receipts hello-node
kaien apps rollback hello-node
```

Rollback reuses the preceding retained image with current runtime settings.
Keep its Docker image available. To restore older variables, service data or
ports, restore those separately. A project update replaces its previously
declared variable set and preserves unrelated operator keys. A pre-existing
registration created by another workflow cannot be adopted by name.
