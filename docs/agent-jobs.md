# Agent jobs (0.14 development)

Kaien 0.14 is intended to run ordinary containerized agents on the
operator's own server. A job executes a specific command and terminates;
a persistent worker consumes queued work until stopped. The Docker
controller, local state and operator authorization remain the existing
Kaien installation. LangGraph and Mastra are optional workload examples.

## On-demand jobs

This development slice supports reviewed, secretless, volume-free local
Docker execution. It does not yet support scheduled runs, persistent
workers, job secrets, named volume mounts or remote placement. A manifest
can declare secret names or named volumes for review, but execution rejects
those requests until the runtime supports them. There is no HTTP app,
route, published port or automatic sleep policy for a one-shot job.

A job manifest contains a name, exact registry image digest, full command
argv, named permissions, resource limits and a timeout. For example,
replace the image digest with a reviewed image available on the controller:

```yaml
name: agent-fixture
image: registry.example/agent@sha256:REPLACE_WITH_64_LOWERCASE_HEX_DIGEST
command: ["/usr/local/bin/agent", "fixture"]
secrets: []
volumes: []
limits:
  memory_mb: 128
  cpu_millis: 250
  pids: 32
timeout_secs: 30
network: none
```

The placeholder intentionally fails validation. Use a fully qualified OCI
repository and lowercase SHA-256 digest. The image must already exist
locally under that digest; the runner never pulls a mutable tag. Review
its provenance, dependencies and architecture. The first command element
replaces the image entry point, and the remaining elements are passed as
arguments directly. Never place secrets or other sensitive material in the
command, manifest or image: the plan is persisted and visible to operators.

Run the offline validation, then create the immutable server-side plan.
Use a trusted operator configuration outside the checkout. The default is
`/etc/kaien/kaien.toml`.

```bash
kaien jobs validate ./job.yaml
kaien jobs plan ./job.yaml
kaien jobs start RUN_ID
kaien jobs status RUN_ID
kaien jobs list
kaien jobs stop RUN_ID
```

The **Jobs** page in the Web panel provides the same plan, review, start,
stop and status workflow. Paste a JSON manifest, create a plan, inspect the
exact stored specification, and confirm before starting.

`start` requires confirmation, and `--yes` explicitly authorizes a reviewed
run ID in a noninteractive session. Starting consumes that exact plan once.
Review a new plan for each manual retry. `stop` requests a graceful stop of
a running job; pending stop and exit are reconciled on the controller.
`status` includes the recorded exit code and bounded terminal output.
Statuses distinguish planned, starting, running, stopping, succeeded,
failed, cancelled, timed out and interrupted. An interrupted outcome needs
operator review before a new run, because external side effects may have
occurred. Logs are bounded and common credential-bearing lines are
suppressed on a best-effort basis; arbitrary workload output cannot be
proven secret-free. Do not send sensitive input to these sample workloads.

The container runs as UID/GID 65534, with a read-only root filesystem,
bounded writable `/tmp`, dropped capabilities, no new privileges and the
specified CPU, memory and process limits. `network: none` is the default.
Opting in to `network: bridge` enables ordinary Docker bridge access,
including outbound connections; this is not a destination allowlist.

The [LangGraph and Mastra examples](../examples/agent-jobs/) use deterministic
local input and no paid API credentials. The first development slice passed
on a disposable Debian 12 x86_64 VM with Docker 20.10: authenticated plan
and CLI review, duplicate start rejection, successful and nonzero exits,
container isolation readback, stop, timeout, controller restart preserving
the exact running job, unsupported permission refusal and container cleanup.
Both framework images built and ran through the same job lifecycle using
pinned, temporary local registry references with networking disabled.
The test did not exercise model credentials, mounts, scheduling, persistent
workers, ARM64 or remote placement.

## Remaining 0.14 work

| Issue | Acceptance |
| --- | --- |
| NMA-3236 | Complete the on-demand lifecycle, encrypted named secret inputs, safe named volumes, redacted output and real Linux start/stop/exit/timeout/restart verification. |
| NMA-3237 | Persist schedules and occurrence IDs, explicit time zone/overlap/missed-run policy, bounded retries and backoff, pause/cancel and last/next run visibility. Recover interrupted runs without silently duplicating effects. |
| NMA-3238 | Build and pin both example images, verify deterministic outputs, failure and cancellation using the shared job definition for manual and scheduled runs. |
| NMA-3239 | Persistent queue worker with graceful stop, heartbeat, restart count, last error, logs and rollback. Ensure active work is not suspended by HTTP sleep. Exercise crash recovery and account for queued work. |
| NMA-3252 | Qualify clean installation, upgrade and recovery; publish signed artifacts and public demo after release approval and verify the public installer. |

Remote fleet operations are tracked for 0.15. The existing self-hosted
controller and Docker daemon are sufficient for this release. No additional
hosting service or separate VM runtime is required.
