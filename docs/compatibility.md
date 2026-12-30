# 0.22 proposal: v1 upgrade and recovery contract

0.22 is a proposal, not a v1 support declaration. The primary rehearsal starts
with signed public 0.21.0 and uses the exact reviewed 0.22.0 candidate digest.
Candidate digest qualification is distinct from signed public release verification.
Preserve the 0.19.0 and 0.20.0 fixtures as historical regression coverage;
they do not replace the immediately previous baseline or establish permission
to skip production hops. Rehearse a separate restore before moving production.

## Proposed support window and deprecation boundary

The proposed window is the current minor and its immediately previous signed
minor on the same supported Linux architecture. For 0.22 that means 0.22 and
0.21, with upgrade compatibility qualified specifically from 0.21.0. It is not
a time-based maintenance or security-update commitment. Debian 12 and Ubuntu
24.04 on x86_64 and arm64 remain qualification targets; claim each combination
only after its recorded checks pass. No cross-architecture migration or mixed
controller/agent compatibility is implied. Review acceptance of this window
after two independent human recovery reports and the audit ledger below.

A removal announced in minor N must retain the old documented form through
N+1; the earliest removal is N+2. Thus a deprecation first announced in 0.22
must remain available throughout 0.23 and cannot be removed before 0.24.
The announcement must identify the replacement, example, migration test and
removal version. A separate explicit emergency review is required to change
this boundary. No removal or stable support commitment is authorized here.

| Surface | Keep working across the next minor | Boundary and check |
| --- | --- | --- |
| Controller | Existing TOML, data directory, encryption and receipt keys, app identity, routing and history | Run the restored config parser before starting. Use real files under an owner-only directory. A database symlink is rejected on Unix from 0.21. Stop writes, back up the target together with its SQLite sidecars and move the set to a regular owner-controlled location first. |
| CLI | [Documented commands](cli.md) for deployment history, receipts, verification and rollback, including their machine-readable IDs | Parse JSON and tolerate extra fields. A queued ID must reach a terminal result. Interactive prompts, colours, view layout and log wording may change. |
| Admin HTTP | Authenticated GET of app deployments, receipts and receipt verification, POST rollback under `/api/apps/{id}` | Check authentication, app binding and the signature. Private dashboard calls, preview payloads and in-memory placement approvals are experimental. After restart or expiry compare again. |
| MCP | [Tool discovery](mcp.md), input schema, scoped identity and capability checks | Rediscover before use. Reject missing scopes and unknown arguments. Preview tools, card layout and optional hosted integrations remain experimental. |
| Agent | Existing workloads and signed history | Use matching controller and agent versions for new operations. Upgrade one execution host, verify a signed job and then continue. Old capacity samples can exclude a host from comparison. |

Track the proposed window and deprecation examples in review against the
versioned interface and migration tests. Unknown or invalid credentials must
fail closed.

## Local checks

On an empty Unix development machine, export the signed public 0.21.0 source and
build its dashboard first. Save its controller binary separately. Then use
a clean candidate checkout with the documented [build tools](../CONTRIBUTING.md).

```sh
KAIEN_PREVIOUS_BIN=/absolute/path/to/verified-0.21.0/kaien bash scripts/check-readiness.sh
```

This reinstalls the locked dashboard dependencies, checks and builds the UI,
compares each embedded JavaScript file and the HTML against the controller,
exercises init in a temporary terminal, checks both config generations, runs
the workspace tests and runs Clippy. The old binary creates synthetic config
only. A skipped baseline cannot establish compatibility. Keep the command
output private. A missing baseline fails before building. For incomplete local
work only, use `KAIEN_LOCAL_ONLY=1`; the output explicitly marks compatibility
unverified. Historical config checks remain repeatable with
`KAIEN_PREVIOUS_VERSION=0.19.0` or `0.20.0` and the matching binary; those runs
cannot substitute for 0.21.0. These synthetic checks do not count as human
recovery. Run dependency audits separately with current advisory data.

## Linux rehearsal

On a disposable host, follow the [provider drill](provider-installation.md)
with verified signed 0.21.0 and reviewed 0.22.0 candidate bundles. The
explicit version arguments override historical defaults in older instructions:

```sh
sudo env KAIEN_TEST_DISPOSABLE=1 bash scripts/accept-provider-runtime.sh \
  /absolute/path/to/previous/kaien 0.21.0 /absolute/path/to/candidate/kaien 0.22.0
```

This is a destructive disposable-host command, separate from local readiness.
Exercise encrypted restore. Verify the existing container, app ID, both HTTPS
routes, environment, controller
configuration and TLS identity. The upgrade fixture deliberately loosens a
synthetic database to 0644. The new controller must restore 0600. A failed
readiness check must leave the original app and receipt serving. Deploy a
healthy update, roll back to the original digest, restart and verify the
three signed receipts and restored publication evidence. This is a
same-host controller drill. Record actual targets and skipped checks.

## Independent recovery

Two independent operators should each use isolated hosts and a synthetic
stateful app with a known record. Complete a fresh install and repeat with
a representative signed 0.21.0 deployment. Each human must personally
perform the procedure on their own source and restore hosts. Two accounts,
two scripted runs or two reports by one human do not establish independence.

1. Record platform, versions, binary hashes, application image digest, serving
   revision on both names, verified receipt IDs and a checksum of the
   exported app data. Keep the data and keys private. Start an external
   timestamped probe. Record the longest service interruption.
2. Quiesce writes and dispatch. Follow [backups](backups.md) for encrypted
   controller state. Back up workload volumes and databases separately.
   Preserve the old binaries and copies of all pre-upgrade state.
3. Upgrade using the [controller procedure](installation.md#controller-backups-and-upgrading-from-0210).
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
retest outcomes as anonymized totals. A volunteer sign-up or a scripted run
supplies no independent pass. The archive drill validates extraction, configuration,
SQLite, key presence and archive structure only; its success is not a live
application restore or a second-host recovery result. An unresolved data
mismatch stops progression to v1.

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

## Private evidence ledger (offline review aid)

Keep one JSON ledger and its referenced redacted artifacts in a private local
directory. Validate without executing workloads or contacting a provider:

```sh
python3 -B scripts/test-readiness-evidence.py
python3 -B scripts/check-readiness-evidence.py /private/path/ledger.json
python3 -B scripts/check-readiness-evidence.py /private/path/ledger.json --require-complete
```

The first command tests synthetic ledger fixtures only. The second accepts an
honest incomplete ledger and prints `INCOMPLETE`; the third also fails for
missing human reports or unresolved audit checks. `COMPLETE` means required
fields and artifact digests match. It cannot authenticate the artifacts,
prove the operators are independent humans, accept a deferral or approve a
release. The reviewer must inspect those claims before accepting the proposal.
Do not put secrets, private URLs, raw controller logs or account details in it.

The schema is version 1. Top-level fields are `schema_version`, `proposal`
(`"0.22"`), `previous_version` (`"0.21.0"`), `candidate_version` (`"0.22.0"`),
`candidate_sha256`, `reviewed_at` (RFC 3339 UTC ending in Z), `audits` and
`operators`, `support_window` (`["0.21", "0.22"]`) and `deprecations` (an
explicit array, empty if none). A deprecation entry has `surface`,
`replacement`, `announced_minor`, `removal_minor` (both `0.N`) and `evidence`
covering the announcement, example and migration test. The validator rejects
removal before announcement plus two minors. Evidence is a nonempty array of objects containing `path`
(relative to the ledger directory) and lowercase `sha256`. Every referenced
file must exist inside that directory and match its digest.

Each audit issue in the table must appear exactly once as `id`, with `owner`
and `status` (`pass`, `fail`, `not_run` or `deferred`). A pass requires
`evidence`; retain the exact command, candidate identity, environment, exit
status, observed result and remaining limitation in the artifact. A deferral
also requires a distinct `reviewer`, `reason`, future `expires_at` relative
to `reviewed_at` and `release_blocker: false`. Expiry is evaluated at the
recorded review time, so refresh that timestamp at each release review.
Failing and unrun issues block completeness; a blocker cannot be deferred.

Each operator has a pseudonymous `id`, `kind` (`human` or `automation`),
`independent: true`, `candidate_sha256`, distinct `source_host` and
`restore_host` aliases, and a `checks` object. The two human reports must use
disjoint host pairs and each include at least one unique artifact digest.
Shared baseline evidence is allowed. Each named check has `status` (`pass`, `fail`, `not_run`)
and a pass has `evidence`. Required check names are:

- `release_identity`, `fresh_install`, `baseline_upgrade`
- `encrypted_controller_restore`, `separate_workload_restore`
- `both_https_names`, `receipt_signatures`, `data_checksum`, `write_then_read`
- `controller_downgrade_snapshot`, `scheduler_isolation`, `downtime`

Record versions, architecture/OS, reviewed binary and archive digests and
signature results in release identity. Each human's evidence must cover both
fresh and upgraded installations, with before/after checksums and receipt IDs,
app image digest, restored data read and new write/read, actual source/restore
host isolation, and external probe interval plus maximum observed outage.
Record workload engine restore commands and outcomes separately from controller
archive checks. A checksum mismatch is a failed check until its retest passes;
retain the failed evidence too. Keep candidate and pre-upgrade data snapshots
separate for downgrade. Review the audit scenarios against the original issue
before changing their status; this ledger does not close issues automatically.
