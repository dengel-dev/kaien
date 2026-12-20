# Synthetic durable queue

Build locally from the pinned Python base, register the resulting image in the
local registry, and use its repository digest in the acceptance harness. The
image needs no network or third-party packages.

The worker scans immutable input files and atomically commits one deterministic
result per item ID. A crash after commit is recovered by checking the existing
result. A durable marker makes the synthetic crash occur only once. This
fixture assumes one consumer and one producer at a time. It does not provide
distributed locking or exactly-once external side effects.

The harness enqueues batches using one-shot jobs under the same job name and
volume, and audits the results after crash, replacement and rollback.

## Local acceptance

Preload the pinned base image and build with
`docker build --network none --pull=false -t queue-worker-fixture examples/agent-jobs/queue-worker`.
Publish the image to the existing disposable fixture registry and use its
repository digest as `--queue-image` in the Linux acceptance harness. The
registry and Docker socket must already be available on the disposable host.

Run the filesystem-only test with
`PYTHONDONTWRITEBYTECODE=1 python3 examples/agent-jobs/queue-worker/test_queue.py`.
