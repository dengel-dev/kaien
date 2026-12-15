---
name: kaien-preview
description: Stage a reviewed Git revision privately, verify API and worker behavior, and hand off a signed request for staging review.
---

# Review a private preview

Use the [staging workflow](../docs/previews.md) on an isolated test
controller with synthetic data. Use a scoped MCP credential. Leave
production credentials and deployment permissions out of the workspace.

## Prepare in one call

Obtain the reviewed commit from the approval context. Use the configured
alias and full lowercase SHA with `kaien_preview_prepare` (arguments
`source` and `expected_commit`) or run
`kaien preview prepare garden --commit "$REVIEWED_SHA"`. Never silently
replace a reviewed SHA with a branch tip. Compare both returned
identities with the request. Stop on failure or a blocked outcome.
A request or a replayed approval is a handoff, never permission to
switch traffic. Share the signed evidence described in step 4 below.
If interrupted, retry the same alias and SHA. Do not rerun verify
on a pending review.

## Inspect each step manually

1. Call `kaien_preview_list` to find the configured Dengel Git, GitHub or
   local review alias. For an unpublished candidate use a dedicated local
   review branch supplied by the operator. Check the intended full Git SHA.
2. Call `kaien_preview_create` with `source`. Check the returned commit,
   image digest, environment and expiry. Stop on any mismatch. If the
   request was interrupted, look up the candidate before retrying.
3. Call `kaien_preview_open` and `kaien_preview_verify` with the preview
   `id`. Compare the served revision with the reviewed SHA. Report route,
   worker and runtime results separately. A failure or inconclusive result
   blocks the request. Rechecking invalidates previous approval.
4. Only for a compatible, verified candidate, call
   `kaien_preview_request` with the same `id`. Hand the reviewer the
   private relative URL, expiry, signed receipt, approval ID, previous
   revision or initial-release status, migration assessment and recovery
   limits. Do not copy tokens or raw workload output into the handoff.
5. Stop for independent review. An agent must never approve its own
   candidate or switch identities to get around a denial.

## Separate release operator

Inspect the exact request with `kaien_preview_inspect`. Verify its receipt
against the pinned controller key. Use `kaien_preview_approve` only with
explicit authority for this staging change. Execution uses
`kaien_preview_promote`. Both require the preview ID, the unchanged
`approval_id` and `confirm: true`. A changed baseline or candidate
requires another review. Check the new staging response and signed
post-switch evidence.

For authorized recovery, use `kaien_preview_rollback` with the current
live preview ID as both `id` and `expected_live`, and `confirm: true`.
Verify the restored digest, route and worker in `recovery`. Never claim
that image rollback restores persistent data. For an unused candidate,
`kaien_preview_destroy` takes `id` and `confirm: true`.
