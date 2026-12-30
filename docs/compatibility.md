# Proposed v1 upgrade contract

0.21 is a candidate. The rehearsal starts with signed 0.20.0. Operators on
0.19.0 should take a verified backup and qualify the 0.20.0 hop first.
This proposal covers consecutive minor releases on the same supported Linux
architecture. It makes no promise about skipping versions. Rehearse a separate
restore before moving production. We will decide on the stable support window
after reviewing results from two independent operators.

| Surface | Keep working across the next minor | Boundary and check |
| --- | --- | --- |
| Controller | Existing TOML, data directory, encryption and receipt keys, app identity, routing and history | Run the restored config parser before starting. Use real files under an owner-only directory. A database symlink is rejected on Unix from 0.21. Stop writes, back up the target together with its SQLite sidecars and move the set to a regular owner-controlled location first. |
| CLI | [Documented commands](cli.md) for deployment history, receipts, verification and rollback, including their machine-readable IDs | Parse JSON and tolerate extra fields. A queued ID must reach a terminal result. Interactive prompts, colours, view layout and log wording may change. |
| Admin HTTP | Authenticated GET of app deployments, receipts and receipt verification, POST rollback under `/api/apps/{id}` | Check authentication, app binding and the signature. Private dashboard calls, preview payloads and in-memory placement approvals are experimental. After restart or expiry compare again. |
| MCP | [Tool discovery](mcp.md), input schema, scoped identity and capability checks | Rediscover before use. Reject missing scopes and unknown arguments. Preview tools, card layout and optional hosted integrations remain experimental. |
| Agent | Existing workloads and signed history | Use matching controller and agent versions for new operations. Upgrade one execution host, verify a signed job and then continue. Old capacity samples can exclude a host from comparison. |

For a proposed v1 interface change, introduce a replacement with an example
and migration test, keep the old form through at least one subsequent minor
release and announce the removal version in the changelog. Require explicit
review of emergency changes. Unknown or invalid credentials must fail closed.

## Local checks

On an empty Unix development machine, export the public 0.20.0 source and
build its dashboard first. Save its controller binary separately. Then use
a clean candidate checkout with the documented [build tools](../CONTRIBUTING.md).

```sh
KAIEN_PREVIOUS_BIN=/absolute/path/to/previous/kaien bash scripts/check-readiness.sh
```

This reinstalls the locked dashboard dependencies, checks and builds the UI,
compares each embedded JavaScript file and the HTML against the controller,
exercises init in a temporary terminal, checks both config generations, runs
the workspace tests and runs Clippy. The old binary creates synthetic config
only. A skipped baseline cannot establish compatibility. Keep the command
output private. Run dependency audits separately with current advisory data.

## Linux rehearsal

On a disposable host, follow the [provider drill](provider-installation.md)
with verified old and candidate bundles. Exercise encrypted restore. Verify
the existing container, app ID, both HTTPS routes, environment, controller
configuration and TLS identity. The upgrade fixture deliberately loosens a
synthetic database to 0644. The new controller must restore 0600. A failed
readiness check must leave the original app and receipt serving. Deploy a
healthy update, roll back to the original digest, restart and verify the
three signed receipts and restored publication evidence. This is a
same-host controller drill. Record actual targets and skipped checks.

## Independent recovery

Two independent operators should each use isolated hosts and a synthetic
stateful app with a known record. Complete a fresh install and repeat with
a representative 0.20.0 deployment.

1. Record platform, versions, binary hashes, application image digest, serving
   revision on both names, verified receipt IDs and a checksum of the
   exported app data. Keep the data and keys private. Start an external
   timestamped probe. Record the longest service interruption.
2. Quiesce writes and dispatch. Follow [backups](backups.md) for encrypted
   controller state. Back up workload volumes and databases separately.
   Preserve the old binaries and copies of all pre-upgrade state.
3. Upgrade using the [controller procedure](installation.md#controller-backups-and-upgrading-from-0200).
   Compare the original revision, checksums and signed history. Reject an
   unhealthy revision. Deploy a healthy update, then roll back the app.
4. Restore to a second isolated host with outbound jobs disabled, using
   private DNS overrides. Restore application data as well as controller
   state. Verify both names, receipt signatures, checksums and a new test
   write followed by a read. Never start a second active scheduler.
5. For a controller downgrade, stop the candidate and restore the old
   executable with its matching pre-upgrade snapshot in isolation. Keep
   later writes separate for reconciliation. Never point an older binary at
   migrated state. Repeat the checks before moving traffic.

Report the two version pairs, checks performed, downtime, mismatches and
retest outcomes as anonymized totals. A volunteer or a scripted run supplies
no independent pass. An unresolved data mismatch stops progression to v1.

## Evidence still required before v1

| Audit issue | Repeatable evidence and remaining work |
| --- | --- |
| NMA-1235 | Terminal init, private database before migration, fallback key and TLS writer tests. Check installed config, database, key and ACME modes on fresh and upgraded Linux. |
| NMA-1236 | Authentication middleware regression tests. Measure a login burst with separate client identities and concurrent API traffic through the trusted proxy. |
| NMA-1237 | Run the [release audit](release-audit.md) and signed webhook fixture. Verify ordered competing revisions, duplicate delivery, last healthy revision and container count after drain. |
| NMA-1238 | Measure peak memory with a large Git history, ignored files and two repositories with the same basename. |
| NMA-1239 | Pair route microbenchmarks with identical HTTPS loads at 10 and 1,000 routes. Compare tail latency and info-level output. |
| NMA-1240 | Count Docker calls for one and ten concurrent streams, after disconnect and after reconnect. |
| NMA-1242 | Check the lockfile audit, UI tests and exact embedded assets again in the packaged Linux build. |
| NMA-1243 | Run the readiness script from clean source at the reviewed revision. Retain the check receipt and record recurring CI coverage separately. |
| NMA-1244 | Map authentication, per-agent restrictions, receipt verification, review replay and failed deployment tests to the original scenarios. Complete live agent and recovery checks. |

Record independent review, responsible owner and expiry for each proposed
deferral. An unresolved release blocker stops release.
