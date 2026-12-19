# Review a private staging release

Use one disposable Linux controller with Docker, [BuildKit](railpack.md)
and synthetic data. This first workflow runs the [example API and
worker](../examples/preview/) from a trusted Git source. It changes only
an authenticated staging route. It cannot change a production application,
public DNS, a provider repository or a database schema.

## Open a web app

Use an isolated Linux controller and a separate wildcard DNS name and TLS
certificate for trusted, stateless HTTP apps. Choose a separate site from the
admin dashboard. For example, use the dashboard on admin.example.org and
point *.review.example.net at the preview controller. The example uses a
dedicated TLS port. Permit it only on the reviewer network.

Copy the contents of [preview-web](../examples/preview-web/) into a fresh Git
repository on the controller, commit on main, and review the exact commit.
Configure the controller outside the checkout and restart it.

```toml
[preview_web]
domain = "review.example.net"
bind = "0.0.0.0:8443"
certificate = "/etc/kaien/preview/fullchain.pem"
key = "/etc/kaien/preview/key.pem"

[preview_sources.website]
repository = "/srv/reviewed/website"
branch = "main"
migration = "none"
ttl_seconds = 1800
web_port = 8080
```

Open Previews, select website and enter the reviewed 40-character commit.
Alternatively, from the operator directory run

```sh
kaien preview create website --commit "$REVIEWED_SHA"
```

The controller checks the branch before building and again after startup.
The source must serve a successful GET at / on the configured port. Kaien
builds the selected source using a Dockerfile or Railpack and runs the
resulting image as a single unprivileged container on an internal network.
The image needs to work with a read-only filesystem. The reserved
kaien-revision file in the frozen build context contains the source commit.

Open the result in the signed-in dashboard and choose **Open web preview**.
The example displays the commit from inside the image. Compare it to the
reviewed SHA, then follow the nested link. To share the review, share the
dashboard URL /previews?id=PREVIEW_ID. The app hostname alone grants no
access. The CLI and MCP open operation returns metadata only. For
kaien_preview_create on a web alias, pass source and expected_commit.

Each preview has a new hostname. A one-use ticket lasts 30 seconds. A
host-only browser session lasts up to 15 minutes and requires the original
Kaien login to remain valid. Reopen from the dashboard to renew access.
Access ends on replacement, expiry or discard. Discard the example with
`kaien preview destroy "$PREVIEW_ID"` and confirm when prompted.

This first web path supports read-only GET and HEAD requests, same-origin
scripts and styles, nested URLs and assets up to 8 MiB each. App redirects,
cross-origin resources, WebSockets, service workers, form submissions and
application cookies are unsupported. The controller checks the running
image, network and preview identity before forwarding. It sends no browser
credentials to the app. A successful root check cannot certify the rest of
the site. Web previews cannot be promoted. Existing API and worker sources
continue to use the workflow below.

### Reproduce the checks

After building the UI, use Python 3 with Playwright and a local Chromium
installation to run the browser test. Set KAIEN_TEST_CHROMIUM to a browser
executable if needed.

```sh
cargo test --locked -p kaien-api --lib browser_preview -- --ignored
```

The browser test serves the embedded dashboard and preview over local TLS
with a loopback fixture in place of Docker. For a separate container test
use a fresh disposable Linux host with Docker, BuildKit and a locally built
Kaien binary. Run only on a dedicated empty test host as root.

```sh
KAIEN_TEST_DISPOSABLE=1 python3 scripts/accept-previews.py /path/to/kaien --web
```

## Choose a source

In a fresh test repository, commit the contents of `examples/preview`
on main. Keep the controller config outside the repository. Add a dedicated
alias to the controller config and restart Kaien.

```toml
[preview_sources.garden]
repository = "/srv/reviewed/garden"
branch = "main"
migration = "none"
ttl_seconds = 1800
preview_first = false
```

To use a trusted remote instead, set the repository to one of these URLs.

| Source | Repository | Revision |
| --- | --- | --- |
| Dengel Git | `https://git.dengel.dev/owner/repo.git` | Latest published main |
| GitHub | `https://github.com/owner/repo.git` | Configured branch tip |
| Reviewed candidate from either origin | Absolute path to a separate local Git repository | Commit on the configured review branch |

Use the local option for an unpublished change. An operator must first
make the exact reviewed Git commit available on that branch. Compare its
full commit to the intended change. The controller does not import pending
proposals or pull requests. A monorepo may set `subdirectory`. A dirty
working tree is ignored. Do not mix the alias with deployments under
`git_sources` or `project_sources`.

Only allow trusted writers. Repository code runs during builds and at
runtime. This is not a sandbox for hostile submissions. Keep production
credentials, real data, shared queues, host secrets and production
networks off this node. Use separate infrastructure for untrusted builds.

## GitHub pull request notifications

For a configured GitHub source, set `github_webhook_secret_file` to an
owner-only secret file outside the checkout. Configure the GitHub webhook
URL as `https://ADMIN_HOST/webhooks/previews/github/ALIAS`, select pull
request events and use the same secret. Set `branch = "*"` to accept
same-repository PRs on any head branch. Each PR receives an independent
`ALIAS-pr-N` preview source and uses GitHub's `refs/pull/N/head`, checked
against the signed full SHA before building. Alternatively, set a specific
branch to retain the single-branch behavior. Fork PRs are ignored.
For private repositories, set `github_read_token_file` to an owner-only file
containing a separate read-only GitHub token. The token is used only for
fetching the configured repository.

The controller verifies the signature and the exact head commit, persists
the latest event and processes it in the background. Replays and older
timestamps are ignored. Closing a PR discards its unprotected preview.
A newer event revokes the old preview immediately and replaces pending work
for that alias. GitHub timestamps have
second precision, so simultaneous changes may require a new event or manual
creation. Dengel sources can use `preview_first = true` to watch published
main. Unpublished proposals require a controller-owned Git checkout with
the reviewed commit on its configured branch.

## Choose when to run

- Manual previews start when you choose the source.
- Preview first (`preview_first = true`) checks for a new revision on
  startup and about once a minute, stages it, and runs verification. It
  stops before requesting or approving a release. Operators can review
  controller-created previews. A failed build waits for a new revision
  or a manual retry.
- [Automatic Git deployments](git-projects.md) remain available for
  existing apps through a separate alias. They bypass preview review by
  design. Do not run automatic delivery for an app that requires a gate.

## Prepare a reviewed commit

For a single request from a coding agent, give it only
`preview_inspect`, `preview_create`, `preview_verify` and
`promotion_request`. Give the reviewer and executor their own credentials.
Use the full 40-character lowercase SHA from the reviewed change. An
alias must already point at the reviewed branch. Do not fetch a newer
SHA automatically to get past a mismatch.

```sh
kaien preview prepare garden --commit "$REVIEWED_SHA"
```

In the terminal dashboard press **P**, then **g**. In the Web dashboard
open **Previews**, choose the source and **Prepare for review**. In MCP
call `kaien_preview_prepare` with `source` and `expected_commit`. Guided
and Developer modes use the same controller. The controller checks the
frozen checkout before creating anything. A project with a Dockerfile
uses it. For Railpack, commit the contents of the
[Node API and worker example](../examples/preview-railpack/) instead.
Both use the same private network, image and synthetic check contract.

After the build and checks, the controller reads the branch again
before requesting review. A changed head stops that request. The
review remains bound to the exact image and observed live generation.
Retrying a current request or approval returns the same signed evidence.
A new attempt on a blocked preview reruns checks. A retained release
cannot be prepared again. Inspect it instead.

- **requested** means an independent reviewer can inspect the signed
  evidence. Check the digest, commit, job, live revision, migration
  compatibility and expiry before approval.
- **approved** on replay means a reviewer already acted. The agent
  must stop here too.
- **blocked** means failed or incomplete evidence, or an incompatible
  migration. No approval is issued. CLI automation should inspect the
  JSON on failure. Never treat a successful HTTP response as approval.

The action leaves staging and production traffic unchanged. Use separate
operations for review, promotion and recovery. The mode below lets you
inspect each step before asking for review.

## Try it

In the dashboard open **Previews**. Use **P** in the terminal dashboard,
the [CLI](cli.md) below or the [MCP tools](mcp.md). All four surfaces use
the same controller. Switching between Guided and Developer changes only
the presentation.

```sh
kaien preview list
kaien preview create garden
kaien preview open "$ID"
kaien preview verify "$ID"
kaien preview request "$ID"
```

Use the returned UUID for `ID`. Open the relative URL on your authenticated
admin origin. This example returns the API's verified revision as JSON.
It does not serve arbitrary app HTML on the admin origin. There are no
shareable bearer links or per-preview passwords. Access requires a valid
operator session or a credential for the appropriate controller action.

Review the SHA, local Docker image ID, previous staging release, config
hash, migration assessment and all three check results. The signed request
includes the worker challenge ID and the preceding staging revision's ID,
commit, image and configuration hash when a previous release exists.
The authenticated `log_ref` points to the latest 64 redacted events.
It remains available for diagnosis after the temporary URL expires. Pass the exact
`approval_id` from the request as `APPROVAL`. A changed candidate or
serving generation requires another review. Rechecking clears approval.

```sh
kaien preview approve "$ID" --approval-id "$APPROVAL"
kaien preview promote "$ID" --approval-id "$APPROVAL"
kaien preview inspect "$ID"
```

The staging endpoint is `/api/previews/live/garden` on the same admin
origin. The controller verifies the image and both checks again before
and after switching. The same containers serve the release. Promotion
does not rebuild. A failed post-switch check restores the preceding
pointer and checks it again. Look for `recovery_verified` in the
event log. Treat `recovery_inconclusive` as an unresolved incident.
Inspect the new signed receipt and independently check the live
response before reporting success.

## Recovery

```sh
kaien preview rollback "$ID" --expected-live "$ID"
kaien preview destroy "$DISPOSABLE_ID"
```

Rollback requires the current staging ID and a retained signed target.
It switches back only after rechecking the retained image, route and
worker. Check the returned recovery receipt and live revision. Neither
rollback nor discard reverses schema changes, restores persistent data
or replays jobs. Incompatible, missing or conflicting migration evidence
blocks release. This workflow has no override for an unsafe migration.

## Contract and limits

- Commit a [kaien-preview.json](../examples/preview/kaien-preview.json)
  file alongside the project. Its only fields are fixed relative paths
  `route`, `jobs`, and the declared `migration`. Use `none` or
  `compatible` only after review. The operator config must agree.
  Compatibility is an assertion, not automated schema analysis.
- Kaien adds the reserved file `kaien-revision` containing the Git SHA
  to the build context. Include it in the image. Both containers run as
  UID 65534 with a read-only root filesystem, 128 MiB memory, half a CPU
  and at most 64 processes each. They share a private internal Docker
  network without host port bindings, volumes or operator runtime inputs.
  The controller must be able to reach the Docker bridge directly.
- The image must support `KAIEN_ROLE=api` on port 8080 and
  `KAIEN_ROLE=worker` on 8081. The API can reach the worker via
  `KAIEN_WORKER`. A GET to the version route must report `revision`.
  A GET to the jobs path plus a fresh challenge must return the same
  `revision`, challenge as `job` and `processed: true`. Kaien also reads
  `/result/<challenge>` from the worker directly and verifies both Docker
  image IDs. Responses are limited to 4096 bytes. No repository-supplied
  shell probes, external URLs, redirects or raw workload output are used.
- Failure and inconclusive evidence both block promotion. A worker
  challenge demonstrates the test protocol. It does not prove arbitrary
  business logic or independently attest the builder. Receipts sign
  the serialized JSON payload using the controller's Ed25519 receipt key.
  Pin the controller key separately. The digest identifies a local Docker
  image, not a registry manifest.
- Each preview has a 60 to 86400 second lifetime. Temporary access ends
  on expiry. A periodic sweep retries container, private network and image
  tag removal. The controller retains the live release and its immediately
  preceding recovery target. There are at most eight active or pending
  cleanup records across the controller. Builder cache and redacted audit
  entries have separate lifetimes. No preview credentials are minted.
- Run a single controller per private state directory. Keep
  `preview-state-v1.json` and the receipt key private. The controller
  serializes staging mutations. Use a disposable node with room for
  builds and do not copy this state into production. The ordinary controller
  backup excludes the isolated preview ledger, images and containers.
  Recreate disposable previews from reviewed Git after host replacement.

## Check the implementation

Run the following on an empty disposable Linux Docker host with the
dedicated BuildKit worker, Git, Python 3 and OpenSSL. Run from a checkout
with the script and example. It creates private temporary fixtures and
checks the real controller, CLI, TLS MCP sessions, containers, signatures
and expiry. Four disposable agent identities test role separation. The
worker that fails only after cutover exercises automatic recovery.

```sh
sudo env KAIEN_TEST_DISPOSABLE=1 KAIEN_TEST_RAILPACK=1 \
  KAIEN_BUILDKIT_HOST=unix:///run/kaien-buildkit/buildkitd.sock \
  python3 scripts/accept-previews.py /path/to/kaien
```

### Optional GitHub review comments

For a configured GitHub webhook source, set `github_review_token_file` to an
absolute path to a private 0600 file containing a GitHub token with pull request
comment write access. Set `github_review_origin` to the HTTPS origin of the
authenticated Kaien dashboard. Use a separate credential from the webhook
signing secret. The token must identify a GitHub user through the /user API.

The watcher finds its own marked comment on the signed same-repository pull
request and updates it with the current status and a sign-in link. A closed
request removes the link. The watcher retries failed comment updates on its
next cycle. Comments contain no access credentials or raw build logs. Search
is limited to the first 1,000 comments. The controller leaves the comment
unchanged when it cannot complete that search.

## Review a locally exported proposal

An operator can review an authorized Git bundle in a private local checkout.
This uses the existing local Git source. It does not publish the proposal or
automatically synchronize a Dengel card. The bundle must contain a branch named
`reviewed` and its commit identity must come from the trusted proposal owner.
Do not accept a bundle or SHA from an unauthenticated webhook.

On the disposable controller, choose a new private directory and compare the
export against the independently reviewed SHA before configuring it.

```sh
umask 077
git clone --no-checkout --branch reviewed "$AUTHORIZED_BUNDLE" "$PRIVATE_DIR"
test "$(git -C "$PRIVATE_DIR" rev-parse refs/heads/reviewed)" = "$REVIEWED_SHA" || exit 1
```

Configure a dedicated alias outside the checkout, using the absolute path
of that checkout and `branch = "reviewed"`. For a stateless web preview,
also set `web_port` and configure the preview listener as above. Then run
`kaien preview create "$ALIAS" --commit "$REVIEWED_SHA"`. Kaien reads the
committed tree, ignores working files and rejects a different branch tip before
building. Keep the export private, remove the alias after review, and discard
the preview before removing the checkout. This workflow requires a fresh
authorized export for each revision. It provides no automatic revocation or
proposal-card writeback.

## Proposed Dengel integration

Automatic unpublished previews need a provider-owned, authenticated contract.
The public Dengel Git source exposes reviewed main only. Internal reserved refs
and a server-wide Git token do not establish tenant authorization. A future
provider API should return a short-lived read grant bound to the tenant,
repository, proposal, exact commit and expiration, with a way to recheck the
current revision and revocation. Kaien should reject moved or revoked grants
before build and before exposing the result, deduplicate deliveries, and retire
superseded links. A separately scoped status endpoint should update the existing
proposal card with the commit, checks, expiry, sanitized failure reason and
authenticated review link. Keep Guard evidence separate. This contract remains
proposed and requires provider implementation and authorization review.
