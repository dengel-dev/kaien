# Review a private staging release

Use one disposable Linux controller with Docker, [BuildKit](railpack.md)
and synthetic data. This first workflow runs the [example API and
worker](../examples/preview/) from a trusted Git source. It changes only
an authenticated staging route. It cannot change a production application,
public DNS, a provider repository or a database schema.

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
