# Inspect Docker image retention

Run `retention.py` with Python 3.11 or newer. It only issues GET requests
to the local Docker Engine socket at `/var/run/docker.sock`. It ignores
remote Docker contexts. Use an account that already has permission to
read that socket. The utility has no delete, prune or scheduling mode.

## Capture or replay

From the directory containing the script, capture the inventory after
deployment and cleanup have settled.

```sh
umask 077
python3 -B retention.py > inventory.json
python3 -B retention.py --snapshot inventory.json --ledger ledger.json > review.json
```

Omit `--snapshot inventory.json` for a new local scan. An offline replay
requires no Docker access. A successful dry run prints JSON containing
`dry_run`, sorted `candidates`, `protected` IDs with reasons, and
`candidate_unique_bytes`. A failed read or validation exits nonzero
without printing a candidate list. Treat every plan as a point-in-time
observation. It cannot authorize removal.

## Supply deployment evidence

The ledger is a reviewed JSON object. The following example illustrates
its shape with synthetic IDs. Replace them using verified build outputs,
current runtimes, deployment records, previews, pins and rollback tests
on the same engine. Use local image configuration IDs, distinct from
registry manifest digests, mutable tags and Git commits.

```json
{
  "current": [
    "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
  ],
  "in_flight": [],
  "owned": [
    "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
  ],
  "pinned": [],
  "preview": [],
  "rollback": [
    "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
  ],
  "shared": []
}
```

- List only proven build outputs in `owned`. Never infer ownership from
  a repository name, a label, age, or dangling status. Builder intermediates
  and imported base images stay outside this list.
- Include all current, known-good rollback, preview, in-flight, pinned and
  shared images across the engine. Supply an empty list only when the
  absence of references has been verified. A missing class, an unresolved
  ID, empty current or rollback evidence, or overlap between current and
  rollback prevents a plan.
- The planner accepts an explicit ledger as input. It cannot discover
  external users of an image, prove a rollback target works, or certify
  the ledger is complete. If any identity is uncertain, omit that ID
  from ownership and investigate before relying on the dry run.
- Each candidate must also be a Docker-reported dangling leaf image with
  zero tags and zero container references, including stopped containers.
  A pushed image can retain one manifest digest after losing its last
  tag. Multiple manifest references are always protected. A changed
  container or image graph across the two reads stops the scan. Reads
  are not atomic and the graph can still change after capture.

## Interpret storage

`layer_bytes` is the engine's aggregate image-layer accounting. Individual
`shared_bytes` include common layers, so summing them double-counts space.
The dry-run estimate sums only candidate bytes unique to individual
images. Unknown shared size produces a null estimate. The estimate can
differ from actual disk recovery. Removing some images may leave previous
shared layers, build cache and intermediate images. Registry blobs, logs
and volumes have separate storage and lifetimes. No image estimate covers
those stores.

Only the isolated benchmark drill measures actual changes on disposable
fixture images. Its procedure must never be applied to an existing host.
