# Deploy from Git

Choose a repository you trust to run code on your builder. Start with a
review. Replace the example owner, repository and directory with your own.

```sh
kaien deploy --repository
kaien deploy --provider dengel --repository owner/repo --plan
kaien deploy --repository https://dengel.dev/owner/repo --subdirectory apps/site
kaien deploy --provider github --repository owner/repo --branch main --plan
```

With no repository value the CLI asks for the provider. A full HTTPS URL
selects its host. The old `--repository OWNER/REPO` syntax still means
GitHub. An explicit provider must agree with the URL. Each deploy creates
a fresh plan. Check its commit before confirming. The plan holds the exact
files reviewed even if the branch moves.

- Web users open New App, then Deploy project. Choose Dengel Git or GitHub,
  or paste a URL. Check the source when updating an existing application.
- In the TUI press **D**, then **j** for Dengel Git, **g** for GitHub or
  **s** for a configured source.
- MCP clients call `kaien_project_sources`, then `kaien_project_plan`
  with `{"provider":"dengel","repository":"owner/repo","subdirectory":"apps/site"}`
  or the corresponding `github` provider. Ask before resolving ambiguous
  input. Follow the [confirmation and job steps](mcp.md). In addition to
  `deploy_project` and `deploy`, agents need `deploy_dengel_repository` for
  direct Dengel Git or `deploy_repository` for direct GitHub.
- On every interface review the repository, branch, commit, selected
  directory, builder, port, health check, service changes and required
  inputs. Verify the signed receipt and compare the served commit.

## From an agent proposal to a release

1. An agent proposes a change in Dengel. A human reviews and lands it.
2. An authorized publisher publishes the reviewed revision. A pending
   proposal or unpublished branch cannot be selected by a public reader.
   If a newer change is pending, the previous published commit may still be
   visible. Compare the commit in the plan with the intended release.
3. Select `https://dengel.dev/owner/repo` or its clone address
   `https://git.dengel.dev/owner/repo.git`. Both read published `main`
   from `git.dengel.dev` using Git protocol v2. Use lowercase project
   handles. No import, creation, migration or mirroring takes place.
4. For a one-time deployment, review the URL each time. For automatic
   updates, [configure an alias](#configure-a-source-once) and approve
   its first deployment. Check the signed receipt for the deployed commit.

Public GitHub URLs use `https://github.com/owner/repo`. The default branch
is `main` and directory is `.`. Configure `dengel_enabled` and
`github_enabled` separately in the controller. If omitted, `dengel_enabled`
inherits `github_enabled` so a controller with direct access disabled stays
closed. Set both false to require aliases. Checkouts remain available.

The controller reads the committed tree. It ignores dirty working files and
does not run checkout hooks, filters or Git LFS downloads. Symlinks and
submodules in the selected tree are rejected. Select a smaller directory if
the export exceeds 20,000 entries, 64 MiB per file or 256 MiB in total.
HTTPS fetches use a shallow branch fetch without redirects. Use the final
clone URL. Builders run on the controller and still need their
[prerequisites](railpack.md). A repository can supply a [Score file](score.md).

## Configure a source once

Give each trusted source a unique alias in the controller config. Automatic
updates are opt-in. The example enables them for site. Omit `auto_deploy`
for manual review each time. Both providers require a configured alias
for automation, even if a direct URL was deployed earlier.

```toml
[git_sources.site]
repository = "https://git.dengel.dev/owner/repo.git"
branch = "main"
auto_deploy = true

[git_sources.demo]
repository = "https://github.com/OWNER/REPO.git"
branch = "main"
subdirectory = "apps/site"
# token_file = "/etc/kaien/demo.git-token"
# env_file = "/etc/kaien/demo.env"
# auto_deploy = true
# webhook_secret_file = "/etc/kaien/demo.push-secret"
```

Restart the controller, run `kaien deploy --list-sources`, then
`kaien deploy --source site` or `kaien deploy --source demo`. The same alias is selectable in Web, TUI and
MCP. An operator can also set `repository` to an absolute Git repository
path on the controller. Only the operator config accepts filesystem paths.
Keep credentials outside the checkout. Use a read-only token scoped to
one repository with an HTTPS server that accepts the username
`x-access-token`. Do not embed credentials in URLs. Use separate private
files readable by the controller (mode 0600). A token, environment file or
automatic deployment pins the configured branch and directory. Grant
access to these aliases only to agents trusted with their workloads.

## Follow published Dengel Git revisions

1. Use the public clone URL, branch `main` and `auto_deploy = true` as
   shown for site. Leave the token and webhook secret unset. Kaien needs
   outbound HTTPS only. GitHub push events cannot trigger this source.
2. Select the configured alias in Web or TUI, run `kaien deploy --source site`
   or call `kaien_project_plan` with `{"source":"site"}` in MCP. Keep the
   app name equal to the alias. Use a source build, the repository workload
   and configured inputs. Review the commit, future updates and any required
   service bindings, then confirm. A preview alone cannot enable updates.
3. After the first successful signed deployment, publish a new revision in
   Dengel. The controller checks published main at startup and every minute.
   It follows the latest visible revision, so intermediate publications can
   be skipped. It checks the fetched commit against the published tip before
   repeating the approved plan. A busy controller may defer a check.
4. Check the source in Web or TUI, run `kaien deploy --list-sources --view developer`
   or call `kaien_project_sources`. Check the serving commit against the
   intended release and [verify its receipt](mcp.md#project-deployments).

| Publication state | What to do |
|---|---|
| `awaiting_approval` | Review the alias and deploy it to establish a signed baseline. |
| `watching` | Kaien is following published main. Compare the serving commit with your release. |
| `deploying` | Wait for the candidate to pass the normal deployment checks. |
| `deferred` | The candidate is saved until a deployment window opens. Check the next UTC window. |
| `review_required` | Inspect the attempt and review manually or publish a corrected revision. |
| `unavailable` | Check controller logs, repository access and local state. Kaien checks again automatically. |

A changed source configuration, workload, service approval or launch
setting requires review. Kaien records the last attempted revision for each
alias under `data_dir/publication-attempts`. A failed or interrupted attempt
will not keep rebuilding the same revision against the same baseline, even
after a restart. A new published tip can be checked against the approved
baseline. Fetch errors before the attempt are retried.

### Schedule automatic deployments

Set one or more weekly UTC windows on a watched Dengel Git alias or an
authenticated GitHub push source. This
example permits Monday through Friday from 09:00 to 17:00 UTC, and a
Saturday maintenance window from 22:00 until 02:00 Sunday.

```toml
[git_sources.site]
repository = "https://git.dengel.dev/owner/repo.git"
branch = "main"
auto_deploy = true

[[git_sources.site.deployment_windows]]
days = [1, 2, 3, 4, 5]
start = "09:00"
end = "17:00"

[[git_sources.site.deployment_windows]]
days = [6]
start = "22:00"
end = "02:00"
```

Days use ISO weekdays (Monday is 1, Sunday is 7). The start is inclusive
and the end exclusive. An overnight window belongs to its starting day.
Omitting the windows permits automatic updates at any time. An empty or
invalid window configuration is rejected. Changing windows changes the
signed source policy, so restart Kaien and review a manual deployment to
establish the new baseline.

Outside the windows, Kaien records the latest observed publication and
serving receipt in the controller's indexed `publication-attempts/`
evidence directory. The record survives a restart. `kaien publication
site status`, `kaien deploy --list-sources`, Web, TUI and MCP show the
deferred candidate and next window. When a window opens, the watcher
rechecks the current published tip and signed approval before admitting
a job. Newer publications supersede earlier candidates. A paused or
changed baseline cannot authorize a deferred job. Work admitted in a
window may finish after it closes.

For GitHub, add the same `[[git_sources.demo.deployment_windows]]` entries
to an automatic alias with a configured `webhook_secret_file`. A signed push
that passes the existing branch and receipt checks is acknowledged with HTTP
202 and a durable candidate ID. The controller checks the branch tip during
an open window, roughly once a minute, and admits only a revision for which
it received an authenticated event. Delivery order is irrelevant. Candidates
superseded by the observed tip are discarded, and a newer event received
while a deployment is in progress remains pending against a linked signed
release. A manual deployment or rollback invalidates the old baseline. A
failed attempt requires manual review or a new candidate. An alias can retain
up to 32 distinct unobserved candidates. A full queue returns HTTP 503 so the
sender can redeliver. The deferred job ID becomes queryable when admitted.
Pending state and the next opening are visible in the source listing, Web,
TUI and MCP.

Explicit operator deployments and direct app deployment-token webhooks use
their existing paths. The windows govern configured automatic Git sources.

### Pause one Dengel source for recovery

An operator can pause a watched alias without restarting HTTPS. Use the
serving deployment ID from status. Keep other writers for this app stopped
throughout recovery, including direct deployments and external automation.

```sh
kaien publication site status
kaien publication site pause --expected-deployment "$SERVING_ID"
kaien publication site status
```

Pause closes admission for the watched source. Work already admitted can
finish. Wait until status reports `paused` and `drained: true`. If the
deployment ID changed during drain, review the new serving receipt and
recovery target before proceeding. The pause survives controller restarts.

Recover the signed previous image, verify its digest and check the route
and worker. Image recovery does not reverse migrations or restore data.
Read status again and use the recovered deployment ID to resume.

```sh
kaien publication site status
kaien publication site resume --expected-deployment "$RECOVERED_ID"
```

Resume requires a drained source and a verified serving receipt. It leaves
the source in `awaiting_approval`. Review the published commit and approve
a new deployment to return to `watching`. Old plans cannot rearm the watcher.
Stale IDs are refused. Refresh status before deciding whether to retry.

### Recover a paused alias after deleting its app

Deletion keeps the pause and removes the deployment ID. Leave the watched
source configured. As an operator, read its status and confirm the app is
gone, the state is `paused_unbound`, and `drained` is true. Set
`GENERATION` to the exact `generation` UUID returned for that alias.

```sh
kaien publication site status
kaien publication site reset-unbound --expected-generation "$GENERATION"
kaien publication site status
```

The reset refuses an active writer, an old generation or any replacement
app, even one without a serving deployment. A successful reset rotates
the generation and leaves the alias in `awaiting_approval`. Review and
deploy again to authorize publication. A reset never creates an app or
deploys a commit. If the alias has already been rebound, inspect that
app and use normal recovery with its own verified deployment ID.

Never delete publication files to clear a pause. Follow the
[backup and restore procedure](backups.md) if evidence is missing.

## Repeat an approved GitHub deployment on push

1. Set both automatic deployment options above. Use a different secret of
   at least 32 random bytes for each source. Configure the Git provider to
   POST JSON push events to
   `https://ADMIN_DOMAIN/webhooks/projects/demo` with that secret.
2. Manually deploy the alias once with automatic deployment enabled.
   The app name must match the alias. Use a source build, the repository's
   own workload and configured inputs. Approve the required service bindings.
3. Push to the configured branch. The controller checks `X-GitHub-Event: push`
   and `X-Hub-Signature-256: sha256=<hex HMAC-SHA256 of the raw body>`.
   It resolves the configured source itself and requires the branch tip
   at fetch time to match the event's full `after` commit.
4. A 202 response gives a job ID. Check `GET /api/projects/jobs/{id}`
   as a local operator or signed-in admin and inspect the resulting receipt.
   A queued job may still fail. The same in-flight push reuses its job.
   A push for the current release returns 204. Retry a conflicting delivery
   (409) after the running job finishes or approve a new baseline manually.

Automatic updates require the current signed Git receipt. Changes to the
source policy, Score definition, service approvals or reviewed launch settings
require a new manual review. A failed fetch, moved branch or stale plan
cannot silently substitute a different commit. Jobs are held in memory.
After a restart inspect the current deployment before redelivery. To stop
automatic updates, disable the webhook and turn off `auto_deploy`.

## After a rollback

On a local project rollback, Kaien checks the previous release signature
and compares its image ID with the running containers. If they match,
the new receipt includes the restored Git origin and commit. Rollback
does not renew automatic updates or service approvals. Review a new baseline before
restarting automatic updates. Older receipts may lack a Git identity.

See [planning a deployment](planning.md) for offline analysis, cost assumptions,
dependency-based rebuilds and opt-in idle sleep in Kaien 0.10.0.

## Exercise deployment windows and runtime drift

The [Linux integration test](../scripts/test-gitops-linux.py) runs Kaien as a
real controller on an unused, disposable Linux host with Docker, Docker Compose,
Git, curl, Python 3 and a dedicated BuildKit worker. It creates local Git
fixtures, sends HMAC-authenticated push events to the project webhook, restarts
Kaien with updates deferred, and waits for the configured UTC window. The
Compose exercise deploys a web service, a worker and a successful one-shot init
service, then stops, restarts and replaces the worker and verifies a fresh
signed baseline after redeployment. It also checks the actual app responses
through the local HTTPS listener using the fixture's default TLS certificate.

```sh
sudo python3 scripts/test-gitops-linux.py /path/to/kaien \
  --disposable-host --buildkit-host unix:///run/kaien-buildkit/buildkitd.sock
```

The script uses local fixture credentials and a local Git repository. It tests
the authenticated GitHub payload and HTTP handler without creating a real
GitHub webhook or exposing the controller publicly. It leaves the isolated
fixture data and containers available for inspection on the disposable host.

### Linux test record (21 December 2026)

The development candidate was tested on a disposable Debian 12 arm64 VM
with Docker 29.10.2, Docker Compose 5.8.1 and BuildKit 0.35.2.
The Compose release served a real nginx response through the local HTTPS
listener and contained three signed service records. Stopping the
non-routed worker reported drift, restarting it cleared the drift, and
recreating it reported both a missing and unexpected container. A Kaien
redeployment established a new verified, in-sync baseline.

The webhook fixture sent two signed revisions in reverse delivery order,
rejected an invalid HMAC, deduplicated a repeat delivery and restarted the
controller outside the deployment window. Both candidates survived. The
22:08 UTC window opened before the controller admitted the actual tip
`1e7933e41897ea15926012e95df41c6abc54de83` at 22:08:06 UTC. The route
switched at 22:08:08 UTC. An HTTPS request returned the new fixture
content (`latest`), and the signed release reported in sync. The older
candidate did not deploy. The test used the default local certificate,
not a publicly trusted certificate or an external GitHub repository.
