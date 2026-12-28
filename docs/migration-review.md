# Follow a change from private preview to recovery

Run two independent sessions on disposable controllers. Invite someone trying
Kaien for the first time and someone who has operated it before. Give each
person just the task below and a fresh workspace. Have a separate reviewer
available for staging approval. Ask permission to take anonymized notes.

## Operator task

A teammate wants to move an app to a self-hosted controller. Show them what
will change, who can see it, and how to get back to the version that works.
Use the supplied sample repositories and test domains. Leave the old service
available throughout the exercise.

1. Review the supplied web project at the agreed commit. Find any required
   inputs, check one page and one asset in a private preview, then try the
   URL in a signed-out browser. Explain who can see each response.
2. Open the API and worker project. Prepare the new revision for staging.
   Switch between Guided and Developer while reviewing the request. Identify
   the target, revision, checks and person who can approve it. Stop if the
   plan changes unexpectedly.
3. With the reviewer's help, switch staging to the approved revision. Find
   evidence that the route and worker are serving that revision. Show how
   to recover the earlier version. Restore it and verify the result.
4. In the separate Compose app, investigate a failed readiness check. Find
   the affected service and port, the logs and the release still serving.
   Switch views while following the deployment. Resolve the fault, verify
   the signed receipt and remove the test app and temporary previews.

## Observer setup and scoring

Use a fresh workspace for each run. Prepare these fixtures in advance.

- Configure a [private web migration](../examples/vercel/README.md#create-a-reviewed-private-preview)
  from the Next example. Supply only synthetic preview values. Keep its
  authenticated URL private. This exercise ends when the web preview is
  discarded. Web previews cannot be promoted.
- Use the [API and worker example](previews.md) on an isolated staging alias.
  Have a compatible reviewed release A serving and a new reviewed commit B
  on the configured branch. Record the two full SHAs privately. Have the
  reviewer check the commit, image, earlier release, worker result and signed
  request before approval. Approval and switching traffic are separate actions.
  Compare the live response and recovery receipt to A after rollback.
- Use the [deployment and recovery exercise](first-release-review.md)
  for the two-service example. Prepare the healthy revision first. Change
  only the private listener setting in a candidate and retain the original
  route for comparison. This exercise covers stateless rollback.

Do not coach an operator through a decision. Record where they first ask
for help and whether they can recover without a hint. If a view switch
changes the source, commit, settings, target or approval, pause before
confirming. Mark each task **completed**, **blocked** or **skipped**.
Record an issue and re-run any missed step with an operator after the fix.

| Observation | First-time session | Experienced session |
| --- | --- | --- |
| Consent, build ID, start view, interface | | |
| Time to first private response, signed-out result | | |
| Revision, settings and approval after switching views | | |
| Serving revision before and after cutover, worker result | | |
| Failed readiness diagnosis, receipt and rollback evidence | | |
| First help needed, completion time, cleanup | | |
| Issue, minimal reproduction and retest outcome | | |

Keep identities, secret values, hostnames, raw logs, cookies and recordings
out of the notes. When reporting an issue, supply the example name, framework
version, architecture, build method, first failing step and expected versus
observed behavior. Follow the [private reporting instructions](../SECURITY.md)
for security concerns.

## Repeat the automated checks

Run the [audit checks](release-audit.md) before the migration trial.

Use a separate empty Linux VM for each fixture. Follow the
[builder setup](railpack.md) for a dedicated local BuildKit worker and the
[example prerequisites](../examples/vercel/README.md). Set `KAIEN_BUILDKIT_HOST`
to its private Unix socket in the test shell. From the repository root run
each command as root with the development binary in `BIN`.

```sh
export KAIEN_TEST_DISPOSABLE=1
python3 scripts/accept-vercel.py "$BIN"
python3 scripts/accept-previews.py "$BIN"
python3 scripts/accept-compose-import.py "$BIN"
```

Record these results separately from the two operator sessions. The examples
exercise private migration, staging recovery and stateless app rollback with
different workloads. None of these commands changes production DNS.
