# CLI reference

Operator commands read `kaien.toml` from the working directory or `/etc/kaien/` and authenticate to the local admin API with `cli_token`.

## Deployment view

Use `kaien view` to choose interactively or `kaien view guided` and
`kaien view developer` to save a choice. Use `--view developer` or
`--view guided` for a single command. At the confirmation prompt **v**
changes the saved view of the same review. Only **y** approves it.
Pipes and `--yes` retain JSON results. Both views ask for confirmation
before an interactive `kaien apps rollback NAME`.

Use `kaien project-status JOB_ID --view developer` for the full result
of a controller project job. Use the same `--config` when needed.
After a restart, inspect the app deployment history and receipts.

## Preview a Vercel project

Use a configured trusted preview source and its full reviewed Git commit.

```sh
kaien migrate vercel --preview --source website --commit "$REVIEWED_SHA" --config /etc/kaien/kaien.toml
```

The controller returns a migration plan for review before creation. A blocked
plan stops the command. Confirm with `yes` at the prompt, or pass `--yes`
for a reviewed plan in automation. The resulting JSON includes the private
preview identity and review URL. Keep the controller config outside the
checkout. The command leaves the source checkout unchanged.

## Review a Vercel project

Run `kaien migrate vercel --analyze DIRECTORY` for an offline review or add
`--json` for the versioned report. Select a single app root. Check the partial
flag and the blocked and manual findings before planning a migration. See the
[framework examples](../examples/vercel/README.md) for reproduction steps.

## Local projects

`kaien deploy [DIRECTORY]` defaults to the current directory. It reads
`/etc/kaien/kaien.toml` or the explicit `--config FILE` outside the checkout.
It never uses a checkout's operator credentials. See the [walkthrough](first-deployment.md).

| Option | Effect |
|---|---|
| `--list-sources` | List trusted aliases and [publication status](git-projects.md#follow-published-dengel-git-revisions). Use `--view developer` for commit and receipt details. |
| `--source NAME` | Select a controller checkout or Git alias. Omit the directory argument. |
| `--repository [URL]` | Choose [Dengel Git or GitHub](git-projects.md) interactively or paste the project URL. |
| `--provider dengel` or `--provider github` | Choose the host for `--repository OWNER/REPO`. Legacy shorthand defaults to GitHub. |
| `--branch BRANCH`, `--subdirectory PATH` | Select a Git branch and project root when the source permits overrides. |
| `--score-file FILE` | Send a standalone Score image or override a named checkout's Score file. |
| `--plan` | Print a redacted plan without deploying. Directory previews are offline. `--source` and `--score-file` contact the controller. |
| `--yes` | Approve the current inputs without an interactive prompt. |
| `--builder auto\|dockerfile\|railpack` | Prefer the Dockerfile by default or require a specific builder. |
| `--name NAME`, `--domain HOST` | Name the app and choose its initial hostname. |
| `--port PORT`, `--health-path PATH` | Select the HTTP server port and optional readiness check. |
| `--env-file FILE` | Supply runtime values from outside the source directory. |
| `--bind NAME` | Approve an existing managed resource. Repeat for each resource. |
| `--provision NAME=VERSION` | Approve creation of a managed resource at an exact version. |

## Private previews

Run `kaien preview list` from the operator directory or pass
`--config /etc/kaien/kaien.toml` to select a trusted controller. Keep that
file outside the reviewed checkout. A saved source can point to Dengel Git,
GitHub or a controller-owned Git checkout. Use its alias when creating a
preview. The controller resolves the revision and can reuse an existing
candidate. The release target here is **staging**.

| Command after `kaien preview` | Effect |
|---|---|
| `list` | Show configured sources and visible previews. |
| `prepare SOURCE --commit SHA` | Check the full reviewed SHA, stage privately, verify API and worker, then request review. A blocked result returns a failure exit code with evidence. |
| `create SOURCE [--commit SHA]` | Stage an expiring candidate. [Web previews](previews.md#open-a-web-app) require a full reviewed SHA and cannot be promoted. |
| `inspect ID` | Read the preview ID, exact commit, image, live release, expiry, checks and decisions. |
| `open ID` | Fetch the private response through the authenticated controller. Browser paths are relative to the signed-in admin site. |
| `verify ID` | Check route, worker round-trip and runtime identity. Repeating verification invalidates the prior request or approval. |
| `request ID` | Request promotion of the tested candidate. Record the returned `approval_id`. |
| `approve ID --approval-id DIGEST` | Have an authorized reviewer approve that exact request. Staging stays on the current release. |
| `promote ID --approval-id DIGEST` | Switch staging to the approved image and verify it. |
| `rollback ID --expected-live LIVE_ID` | Recover the previous compatible image from the current staging preview. Use its exact `live_id` from inspect. Data and queues are not rewound. |
| `destroy ID` | Discard an eligible preview and disposable data. Live and retained recovery releases stay protected. |

Use the UUID returned by `create` as `ID`. The approval digest includes the
`sha256:` prefix. The controller checks permissions, signatures, evidence,
migration compatibility and the live release. A failed or inconclusive check
requires investigation before promotion. If the approval is stale, inspect
the current release and review the candidate again. After any interrupted
operation, inspect before retrying.

In the terminal, approval, promotion, rollback and discard require typing
`yes`. Type `v` at a prompt to switch between Guided and Developer without
changing the decision. For scripts, those four commands require `--yes`
and still require the same identifiers and permissions. Piped output,
Developer and `--yes` return JSON. Developer includes events and any signed
receipt. In a script, `verify` runs the checks immediately. Require a
`ready` status and passing checks before requesting promotion. A successful
HTTP response can also carry a `blocked` result.

After rollback, the returned preview is marked `rolled_back`. The
`recovery` object records the restored release, image, checks and receipt.
Use `inspect` with its `id` to review the serving release again.

In `kaien tui`, press **P** to open Private previews. Press **g** to prepare a reviewed commit, select a source, enter the full Git SHA and confirm. Use **c**, Up/Down
and Enter to choose a source and create a preview. Use Up/Down to select
a preview, **l** to reload, Enter to inspect, **o** to open, **v** to
verify, **r** to request, **a** to approve, **p** to promote, **b** to
roll back and **x** to discard. Review the selected release and type
`yes` when prompted. Tab or F2 switches views without resubmitting an
operation. Page Up and Page Down scroll the evidence. Esc cancels an
unsubmitted prompt or returns to the dashboard. Closing a panel cannot
retract a submitted request.

## Lifecycle

| Command | Does |
|---|---|
| `kaien init` | Interactive setup. Writes `kaien.toml` with generated keys. |
| `kaien start` | Run in the foreground. Normally invoked by systemd. |
| `kaien install-service` | Write a systemd unit to `/etc/systemd/system/kaien.service`. |
| `kaien architecture` | Local container and network snapshot, metrics and alerts. |
| `kaien status` | Show whether the server is responding. |
| `kaien doctor --builder railpack` | Check only the builder. Use `dockerfile` for BuildKit alone. |
| `kaien doctor [--config FILE]` | Run read-only [production checks](security.md#production-checklist). Exit nonzero on any failure. |
| `kaien doctor --config FILE --check-backup-config` | Parse a restored configuration and check its encryption key format. Skips live checks. |

`kaien init` is a **first-time** wizard. It generates a fresh `encryption_key`, CLI token, and read-only MCP agent token, then writes to the *current directory*. It refuses to overwrite an existing configuration because replacing the encryption key would lose access to stored secrets. Use `kaien auth set-password` to change a password.

## Apps

```bash
kaien apps list
kaien apps create app.json
kaien apps status <name>
kaien apps drift               # latest observations for all registered apps
kaien apps drift <name>         # perform a fresh read-only check
kaien apps deploy [name]        # defaults to the name in ./kaien.yaml
kaien apps sync-routing --file <vertical-kaien.yaml>
kaien apps rollback <name>
kaien apps logs <name>
kaien apps stop <name>
kaien apps restart <name>
kaien apps deployments <name>
kaien apps receipts <name>
kaien apps verify-receipt <name> <receipt-id>
kaien apps export <name> > kaien.yaml
kaien apps delete <name> --yes
kaien tui
```

`deploy` returns once the deployment is **queued**.
Use the returned deployment ID with `kaien apps deployments` to see its outcome.
`apps drift` compares the recorded serving release with fresh Docker or
pinned-agent observations and the controller's proxy route. The daemon
also samples registered apps periodically, with a one-minute tick and
bounded parallelism. The report contains a timestamp, signed receipt ID,
expected immutable image and observed images. `in_sync` means the checked
runtime and route match. `drift` identifies a confirmed discrepancy.
`unavailable` includes an incomplete or stale (over three minutes old)
observation, missing receipt, a legacy Compose deployment without a signed
service inventory, or an unavailable host.
`inactive`, `sleeping` and `transitioning` describe lifecycle states.
The check does not wake applications, pull images or reconcile changes.
Compose checks compare every service container, including non-routed workers,
against the signed inventory from the successful deployment. It detects missing,
unexpected and replaced containers, image changes, changed service labels or
Compose config hashes, lifecycle changes and proxy routing mismatches. An
intentional one-shot service that exited successfully is recorded as such.
One-off `docker compose run` jobs are excluded. Redeploy a legacy Compose app
to establish its first signed service inventory. Environment values, volume
contents and external dependencies remain outside the scope. The Web app detail page offers the
same fresh check. In the TUI, select an app and press `g`. Agents can
call `kaien_app_drift` over MCP.

`apps export` writes YAML to stdout with environment values omitted.
See [Operator interfaces](interfaces.md) for a registration manifest and TUI keys.

`sync-routing` reconciles only the repository-owned routing fields of an
existing app: `domain`/`domains`, `port`, `health_check_path`, and
`auto_deploy`. It deliberately preserves the app's source, build settings,
encrypted environment, deploy token, runtime status, and deployment receipts.
For a running app, the proxy route set changes atomically. The command refuses
to run while a build or deployment is in progress, so a stale deployment
snapshot cannot restore the old routes after the reconciliation.

Both the native singular shape and the vertical multi-route shape are accepted:

```yaml
name: dashboard
domains:
  - app.example.com/dashboard
  - app.example.com/api
port: 3000
health_check_path: /api/ready
auto_deploy: true
```

## Environment variables

```bash
kaien env list <app>
kaien env set <app> KEY          # prompts for the value
kaien env set <app> KEY=value    # explicit value for existing scripts
kaien env unset <app> KEY
```

Values are encrypted at rest under `encryption_key` and never written to `kaien.yaml`. `list` shows keys, not values.

## Routes

```bash
kaien routes list
kaien routes reload
```

`list` prints the proxy's live table (`domain → upstream`) — what is actually matched, as opposed to what `kaien.db` declares.

`reload` walks every `Running` app in the store and (re)registers its routes, without a restart. `systemctl reload kaien` sends the same SIGHUP. Use it after writing a routing row outside the API, restoring a backup, or recreating a container under the same name. It only adds and overwrites: a route is never removed by a reload, so an app mid-deploy or one whose last deploy failed keeps serving from its previous container. Exits non-zero if any `Running` app's container could not be resolved; those routes are left as they were.

## Services

Register PostgreSQL 16.x or Valkey 8.x.y with an exact supported version.
The example uses a sample version. Select an approved patch for your deployment.
Redis, SurrealDB and Minio remain registration-only templates.

```bash
kaien services list
kaien services create --template postgres:16.6 --name db
kaien services provision db
kaien services health db
kaien services attach db api
kaien apps deploy api
kaien services backup db
kaien services runtime db
kaien services restore db BACKUP_UUID
```

Check the new service before switching an app to a restored or upgraded copy.
After `services detach db api` redeploy the app to remove its old connection.
Use `services rotate db --yes`, `services upgrade db VERSION` or
`services deprovision db --yes` for detached services. Stopping retains data.
Only unmanaged registrations can be removed with `services delete NAME --yes`.

## Fleet

```bash
kaien server list
kaien server add <name> <agent-url>   # prompts for the agent token
kaien server trust <name> <ed25519-public-key>
kaien server revoke-trust <name>
kaien server status <name>
kaien server ping <name>
kaien server metrics <name>
kaien server remove <name>
```

For outbound-only deployment to a customer-owned Kaien controller, use

```bash
kaien connect dengel --app demo --endpoint "$DENGEL_ORIGIN" \
  --command-key "$COMMAND_PUBLIC_KEY" --artifact-key "$ARTIFACT_PUBLIC_KEY"
kaien connect status
kaien connect disconnect
```

See [fleet.md](fleet.md) for the trust and approval steps.

## Credentials

```bash
kaien auth set-password        # prompts twice, no echo, rewrites only the hash
kaien auth rotate-cli-token    # issues a new CLI credential
kaien auth add-agent <name> --can read,deploy
kaien auth list-agents
kaien auth revoke-agent <name>
```

Both need a terminal. Over SSH that means `ssh -t`, because the prompt reads `/dev/tty` so the password never passes through stdin:

```bash
ssh -t <host> 'kaien auth set-password'
```

Restart kaien afterwards: the running process holds the old value in memory, and restarting also drops existing sessions.
