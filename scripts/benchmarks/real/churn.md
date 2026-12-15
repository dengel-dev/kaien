# Thirty-change retention drill

This is a destructive test fixture for a fresh, disposable Kaien benchmark
installation. It exercises only exact local output IDs created during this
run. The separate retention planner has no deletion mode.

## Offline verification

From scripts/benchmarks/real with Python 3.11 or newer:

    python3 -B -m unittest test_churn test_retention
    python3 -B churn.py --verify /path/to/churn.jsonl > churn-summary.json

The verifier checks all thirty build records in sequence, five stable
probes on each transition, runtime identities, source and quote proofs,
the two rounds of rollback and re-promotion, and the complete Docker ID
sets after cleanup. It recomputes the dry run and rejects changes to the
removal list. Check transition_probe_errors even when the verifier exits
successfully. It counts HTTP failures and unexpected versions during
switches after bootstrap. The drill does not generate background traffic.

## Dedicated rerun

Use only the dedicated hardware setup in ../dedicated/README.md. Follow
the private network, firewall, template and teardown steps there. Keep
the separate provider deadline watchdog running. Copy the real scripts
to the server alongside the dedicated harness. The fixture expects the
local Docker socket, the prepared Python 3.13 base digest in python.ref,
a registry with an anonymous volume and Docker's default local log files.
Start with a fresh Kaien reset. Do not reuse a benchmark app or run
another job on the server while collecting these measurements.

After reset run from the operator workstation using the existing
verified alias for that newly allocated host:

    test ! -e churn.jsonl && ssh server "sudo -n unshare --uts bash -ec 'hostname lima-kaien-bench-kaien; cd /var/lib/nma-3062/work; exec python3 -Bu /home/debian/scripts/benchmarks/real/churn.py --exercise-disposable'" > churn.jsonl

Capture only stdout in the result. If the run fails retain partial
results separately, diagnose the failure and reset the disposable
fixture before attempting a new run. Verify the archive offline and
destroy all temporary resources at the end of the campaign.

## What changes

One local Git repository receives thirty successive commits. Each build
starts from a new detached clone. A synthetic checkout API changes its
item, quantity, discount and 256 KiB catalog every commit. Six versions
of a vendored pricing module each supply a different 4 MiB rate table.
These are deterministic binary data for synthetic products. The API
uses the module to compute a price and reports the Git SHA and hashes
of both data files. The verifier computes the quote independently.
The image uses the pinned Python base, disabled build networking and
separate dependency and application COPY layers. No package downloads
or live customer data are involved. A random run label binds image
ownership to this invocation, so rebuilt IDs may vary across runs.

The controller consumes the same local registry as the existing
dedicated harness. Three rotating tags carry the input images.
The test records Docker image IDs (config digests) and layer diff IDs.
A tag alone never establishes the result. Each change must return the
expected health marker, quote and source identity, and the runtime
container must use the exact built ID.

Both before and after retention, the driver switches to verified build
18 (zero based), verifies it again and restores build 29 by exact ID.
This is a redeploy of an earlier image. It does not test a native
rollback command, schema migrations, remote restore or worker state.

## What may be removed

The ledger protects build 29 as current and 18 for rollback. It models
a pin on 2, a preview on 7, an in-flight deployment on 12 and a shared
reference on 16. Ownership of 20 is intentionally omitted. These extra
protections are synthetic inputs. They are not discovered from live
controller metadata.

No pre-existing image can enter the ledger. Only candidates from the
dry run may be removed. Each removal requires a new inventory, unchanged
remaining ID set, the current container, an eligible image and the exact
run label on that ID. A guard checks the isolated fixture, Docker socket,
host marker, expected work directory and firewall. Docker receives the
full ID with --no-prune and no force. The drill does not delete parent
images, registry blobs, logs or volumes. Any identity discrepancy stops
the exercise. This is specific to the single-writer disposable fixture.

## Accounting boundaries

- layer_bytes is the daemon's aggregate image layer counter. Subtract
  adjacent snapshots for changes. Shared base bytes are counted once.
  Per-image totals overlap and must not be added together.
- builder_intermediate_ids counts new Docker parent IDs on the paths
  from build outputs to the original inventory. Other new IDs are
  reported separately. Parent IDs remain protected, including those
  left behind by a removal. This is the legacy Docker builder.
- candidate_unique_bytes is the planner estimate based on available
  daemon shared-size counters. It may be null. layer_bytes_released
  measures the observed difference before and after targeted removal.
- registry_bytes and other_volume_bytes are apparent file sizes from
  du -sb on distinct Docker volumes. log_bytes covers container log
  paths still present at the sample, excluding the system journal.
- disk_used_bytes measures the whole backing filesystem, including
  unrelated activity, metadata and registry data. It overlaps other
  measures. Its delta is not a direct estimate of reclaimed layers.

Do not extrapolate these byte counts to production dependency graphs.
The drill isolates the effects of rotating tags, shared layers,
unknown owners and local cleanup under explicit protection inputs.
