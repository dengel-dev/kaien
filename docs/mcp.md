# MCP integration

kaien exposes a Model Context Protocol server so an agent can inspect and operate deployments directly.

> **Before exposing this.** The MCP surface can deploy, roll back, and set environment variables — treat it as an administrative interface, not a read-only API. It binds `127.0.0.1:7800` by default, and Host and Origin are validated ahead of both routes. Reaching it over a tunnel is the simplest safe option.
>
> Kaien uses `rmcp` 3.13, and applies its own Host and Origin checks before either MCP route. Each MCP session accepts messages only from the credential that opened it.

## Result cards

Choose Guided or Developer to change how much the card shows. This
preference is local to the host profile when storage is available.
Use Developer to inspect hashes and identifiers. Both views show
service approvals, unknown pricing and missing input names.

All 45 tools advertise the Dengel icon and a shared
[MCP Apps](https://modelcontextprotocol.io/extensions/apps/overview)
view at `ui://kaien/result-v1.html`. Hosts that support this extension can
read the HTML through `resources/read` and display it in a sandbox.
Text clients keep their existing results. The card summarizes selected
fields, including Score inputs by name and the outcome of receipt checks.
Only a positive verification result carries the Verified label.

The view receives the tool result from its host. It ignores tool inputs,
uses no external assets, makes no network requests and cannot initiate
a deployment. Agent permissions still apply to every tool call. Use the
original text response for full details and errors.

## Agent credentials

`kaien init` creates an `initial-readonly` agent and prints its token once. Only the SHA-256 digest is written to `kaien.toml`. Create a separate, least-privilege token for every integration:

```bash
kaien auth add-agent observer --can read
kaien auth add-agent deploy-bot --can deploy
kaien auth add-agent operator --can deploy,rollback,set_env,lifecycle
kaien auth list-agents
kaien auth revoke-agent observer
```

Tokens start with `kaien_agent_`. Read is implied for every credential. App deletion and access to webhook tokens are reserved for operators.

## Connecting

Over an SSH tunnel:

```bash
ssh -N -L 7800:127.0.0.1:7800 you@your-host
```

Keep certificate verification enabled. Point the controller's configured name
at `127.0.0.1` locally (for example with a hosts-file entry) so the URL still
matches the certificate while the TCP connection uses the tunnel:

```jsonc
{
  "mcpServers": {
    "kaien": {
      "url": "https://kaien.example.com:7800/mcp/sse",
      "headers": { "Authorization": "Bearer kaien_agent_..." }
    }
  }
}
```

Do not switch this URL to plaintext HTTP or disable TLS verification. The MCP
listener is TLS-only when running, and the hostname check is part of the trust
boundary.

To expose it on a real hostname, set `KAIEN_MCP_BIND_ADDR` and make sure the name is `domain` or in `admin_aliases` — anything else is refused, which is the rebinding defence working as intended.

## Tools

| Tool | Capability | Does |
|---|---|---|
| `kaien_preview_list` | preview_inspect | List configured sources and previews visible to this identity |
| `kaien_preview_inspect` | preview_inspect | Read a preview, its evidence, staging baseline and recovery limits |
| `kaien_preview_open` | preview_inspect | Fetch a private response sample under this identity |
| `kaien_preview_create` | preview_create | Build or reuse an expiring preview from a configured source alias |
| `kaien_preview_prepare` | preview_inspect + preview_create + preview_verify + promotion_request | Prepare an exact Git commit for independent review, leaving traffic unchanged |
| `kaien_preview_verify` | preview_verify | Run the three checks and invalidate any pending request or approval |
| `kaien_preview_request` | promotion_request | Request staging promotion for the tested image |
| `kaien_preview_approve` | promotion_approve | Independently approve the exact request |
| `kaien_preview_promote` | promotion_execute | Promote the approved image to staging and check the result |
| `kaien_preview_rollback` | promotion_execute + rollback | Recover a compatible prior staging image |
| `kaien_preview_destroy` | preview_destroy | Discard an unprotected preview |
| `kaien_connection_status` | read | Inspect the Dengel node and current verified connected release |
| `kaien_project_sources` | deploy_project | List trusted aliases and whether they have Score or configured inputs |
| `kaien_project_plan` | deploy_project, deploy | Review a checkout, Git alias or Score image. [Direct selection](git-projects.md) also requires `deploy_dengel_repository` for Dengel Git or `deploy_repository` for GitHub |
| `kaien_project_apply` | Same as plan | Confirm a reviewed plan once and receive a job ID |
| `kaien_project_status` | deploy_project | Check this key's job and verified result |
| `kaien_score_preview` | read | Validate Score YAML and show variable names, required inputs and bindings |
| `kaien_list_apps` | read | Every registered app |
| `kaien_app_status` | read | Status of one app |
| `kaien_create_app` | create_app | Register a Git app |
| `kaien_create_image_app` | create_app | Register an image app |
| `kaien_deployments` | read | List deployment IDs and outcomes |
| `kaien_env_keys` | read | List environment variable names |
| `kaien_set_env` | set_env | Set an encrypted environment variable |
| `kaien_unset_env` | set_env | Remove an environment variable |
| `kaien_deploy` | deploy | Deploy from the configured source |
| `kaien_rollback` | rollback | Restore the previous successful image |
| `kaien_stop` | lifecycle | Stop an app |
| `kaien_restart` | lifecycle | Redeploy the configured source |
| `kaien_deployment_receipts` | read | List signed deployment receipts |
| `kaien_verify_receipt` | read | Verify a receipt signature |
| `kaien_list_servers` | read | Fleet agents |
| `kaien_server_metrics` | read | Recorded fleet metrics |
| `kaien_list_services` | read | Service registrations |
| `kaien_service_runtime` | read | Status, bindings and available backup IDs |
| `kaien_service_health` | read | Probe a provisioned service |
| `kaien_service_register` | manage_services | Register PostgreSQL or Valkey |
| `kaien_service_provision` | manage_services | Start the registered service |
| `kaien_service_attach`, `kaien_service_detach` | manage_services + set_env | Bind or unbind an app, then redeploy separately |
| `kaien_service_backup` | manage_services | Create an encrypted backup |
| `kaien_service_restore`, `kaien_service_upgrade` | manage_services | Restore or upgrade to a separate service |
| `kaien_architecture` | read | Topology and metrics for managed local apps |
| `kaien_list_routes` | read | Live routes |

Pass `kaien_score_preview` a single `yaml` string containing the [Score workload](score.md).
Use environment placeholders for secrets. The MCP client and server receive the
whole file. Preview validates the manifest without reading host files, resolving
secrets, checking service availability or changing any apps.

## Private staging previews

A read-only credential cannot inspect private previews. Give each integration
only the grants it needs. Keep preview creation and promotion requests separate
from independent approval. The controller checks the calling agent and the
preview owner on every operation. Switching between Guided and Developer
changes the display only.

### Prepare a reviewed commit

For an agent that knows the exact reviewed revision, use one call to
`kaien_preview_prepare`. Select an operator-configured alias from
`kaien_preview_list` and supply the full lowercase Git commit. The
controller uses the configured repository and branch for Dengel Git,
GitHub or local Git. It refuses to substitute a newer branch tip for
your reviewed commit.

```json
{
  "expected_commit": "a012345678a012345678a012345678a012345678",
  "source": "garden"
}
```

Preparation requires all four grants in the tool table. It builds or
reuses a private preview, runs the checks and requests review when
eligible. Inspect the returned status even when the tool call succeeds.

- `requested` means the signed evidence is ready for independent review.
  Compare `commit` with the reviewed revision. Give the reviewer the
  preview ID, exact `approval_id`, checks and receipt.
- `blocked` means the agent must stop. Inspect each check and the migration
  assessment before attempting a new review.
- `approved` on replay reflects an existing approval. Preparation never
  approves a request, promotes an image or switches traffic.

If the commit changed, review the new revision before trying again.
Keep approval and execution credentials separate from the preparer.

### Perform individual operations

1. Call `kaien_preview_list` with `{}` to find configured aliases. Pass a
   `source` alias to `kaien_preview_create`. The resulting private preview
   expires. Creating it leaves the serving release untouched.
2. Use its `id` with `kaien_preview_open` for a response sample or
   `kaien_preview_inspect` for saved evidence. Use `kaien_preview_verify`
   to run the route, worker round-trip and runtime identity checks. Treat
   failed and inconclusive results separately. Neither authorizes promotion.
3. After successful verification, call `kaien_preview_request` with `id`.
   Give a separate reviewer the exact returned `approval_id`. Review the
   commit, immutable image, configuration, target, serving release,
   migration assessment and evidence. The creating or requesting agent
   cannot approve its own release.
4. Approval and execution are distinct. Call `kaien_preview_approve` and
   then `kaien_preview_promote` with the respective grants. Each requires
   `id`, the same `approval_id` and an explicit `confirm: true`. If approval
   is stale, inspect and request again. Reverification invalidates approval.
   Check the returned staging `live_id`, `live_commit` and checks before
   reporting success. This workflow targets staging only.
5. For recovery, inspect the current release and review `rollback_id` and
   `rollback_reason`. Use the live preview's `id`, its observed `live_id`
   as `expected_live`, and `confirm: true` with `kaien_preview_rollback`.
   Recovery does not rewind migrations, persistent data or queued work.
   The result describes the rolled-back preview. Compare `recovery.id`
   and `recovery.commit` with `live_id` and `live_commit`. Review the
   restored image, all three `recovery.checks` and `recovery.receipt`.
   Inspect the new `live_id` for current evidence.
6. Discard a preview with `kaien_preview_destroy`, `id` and `confirm: true`.
   The controller protects the live release and retained recovery target.

The card summarizes approved output fields. Developer shows full identifiers
and receipt details. A signature displayed on the card is not an independent
verification. Use the original response for the complete history.

## Project deployments

For [automatic deployments](git-projects.md#configure-a-source-once), select
an alias with `auto_deploy` enabled. After approving the first deployment,
read `kaien_project_sources` to follow Dengel Git publications. Compare
`publication.serving_commit` to the expected full commit. Verify the signed
receipt with `kaien_verify_receipt` using the alias as `app_name` and
`publication.receipt_id` as `receipt_id`. The candidate in `publication.commit`
may still be deploying or awaiting review. Operator jobs are private.


Use a dedicated [agent key](agents.md). Add `create_app` for first deployment,
`set_env` for runtime changes including the automatic `PORT` on source builds,
and both `manage_services` and `set_env` for service bindings or provisioning.
The controller rechecks permissions on approval. The receipt names the agent.

1. Call `kaien_project_sources` with `{}`. Select an [operator-configured alias](first-deployment.md#controller-projects).
2. Call `kaien_project_plan` with `{"source":"demo","builder":"railpack","port":8080}`.
   For a standalone image send `score_yaml` containing the Score file instead.
   Supply `source` as well to build `image: .`. Optional fields include `name`,
   `domain`, `health_path`, `inputs` (string map), `bind` (names) and
   `provision` (pairs such as `["db=16.6","cache=8.0.2"]`). Prefer an operator
   input file for secrets. Review again if `plan_id` is null.
3. After explicit approval of the deployment and service changes, call
   `kaien_project_apply` with `{"plan_id":"<returned UUID>","confirm":true}`.
4. Poll `kaien_project_status` with `{"job_id":"<returned UUID>"}`. Wait through
   `queued` and `running`. On `success` inspect `result.verified`, `url`,
   `deployment_id` and `image_digest` inside the result. On `failed` inspect
   `error` and check application history and services before retrying.

HTTP operators use the same fields on `GET /api/projects/sources`,
`POST /api/projects/plan`, `POST /api/projects/apply` and
`GET /api/projects/jobs/{job_id}`. The approval is bound to the identity
that created the plan. Cards summarize results. Use the tools to act.

Calling a mutation without its capability returns an authorization error. Tokens cannot be widened in place: revoke and reissue one if its role changes.

Deploy and rollback return a deployment ID and its associated receipt. A null receipt
means this operation has no recorded receipt. Use deployment history to check its outcome.

## Example operations

Reasonable: "which apps are unhealthy", "show me the last signed receipt for `api`", or—with a narrowly scoped operator token—"roll `api` back to the previous release". Log streaming and deletion are not exposed: logs routinely contain credentials, and deletion is the only supported action that is not readily recoverable.
