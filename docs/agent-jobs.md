# Agent jobs (0.14 development)

Kaien 0.14 is intended to run ordinary containerized agents on the
operator's own server. A job executes a specific command and terminates;
a persistent worker consumes queued work until stopped. The Docker
controller, local state and operator authorization remain the existing
Kaien installation. LangGraph and Mastra are optional workload examples.

## On-demand jobs

A one-shot job runs a reviewed command on the local Docker controller. It
supports scoped job secrets and persistent named volumes. There is no HTTP
app, route, published port or automatic sleep policy for a one-shot job.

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
`status` includes the recorded exit code and bounded, redacted output.
Statuses distinguish planned, starting, running, stopping, succeeded,
failed, cancelled, timed out and interrupted. An interrupted outcome needs
operator review before a new run, because external side effects may have
occurred. Logs are bounded, declared secret values are redacted and common
credential-bearing lines are suppressed. Workload output remains a
potential disclosure channel, especially for transformed values or output
retained by Docker itself.

The container runs as UID/GID 65534, with a read-only root filesystem,
bounded writable `/tmp`, dropped capabilities, no new privileges and the
specified CPU, memory and process limits. `network: none` is the default.
Opting in to `network: bridge` enables ordinary Docker bridge access,
including outbound connections; this is not a destination allowlist.

## Scoped credentials and persistent data

Set secrets on the controller by job name and environment variable name.
The CLI prompts with terminal echo disabled, or accepts the value with
`--stdin` for automation. The Jobs page also offers masked entry.

```bash
kaien jobs secrets set agent-fixture MODEL_API_KEY
kaien jobs secrets list agent-fixture
kaien jobs secrets delete agent-fixture MODEL_API_KEY
```

Add `MODEL_API_KEY` to `secrets` in the reviewed job manifest. A run can
start only if its declared names can be resolved within its own job scope.
The encrypted values use the controller's existing encryption key; the
controller snapshots the values used by each run for log redaction across
restarts and rotation. Secret list and status responses return names only.
Changes to the stored values apply at the next start. Docker and host
administrators can inspect the environment and raw container logs, so run
only trusted images and keep the controller and its backups restricted.
Secrets must never appear in the manifest, argv, or build context.

To persist state, grant a named volume explicitly in the job specification:

```yaml
volumes:
  - name: data
    mount_path: /work
    read_only: false
```

Kaien creates a local Docker named volume owned by the job name and the
logical volume name. It verifies the ownership labels and local driver,
rejects driver options and unsafe or overlapping mount targets, and keeps
the volume after a run ends. Existing data can be shared by future reviewed
runs with the same job and volume identity. For writable state, build the
image with an owned destination directory for UID/GID 65534. The image
must not declare Dockerfile VOLUME instructions. Set `read_only: true` for
read-only access. Operators are responsible for coordinating writes between
concurrent jobs, backing up persistent data and disposing of unused volumes.

## Schedules

Create a disabled JSON schedule with the same job object used for an
on-demand plan. An interval is at least 60 seconds. A daily cadence selects
an hour, minute and IANA time zone, for example
`{"kind":"daily","hour":9,"minute":0,"timezone":"Europe/Berlin"}`.
A nonexistent local time in a daylight-saving transition is skipped and a
repeated local time runs at its earlier instant.

A schedule file has these fields (replace the `job` value with a complete,
reviewed job object):

```json
{
  "name": "morning-agent",
  "job": {},
  "cadence": {"kind": "interval", "seconds": 3600},
  "missed": "catch_up_one",
  "overlap": "queue_one",
  "retry_limit": 1,
  "retry_backoff_secs": 60
}
```

- `missed` selects `skip` (skip stale due times after a 60-second polling
  grace) or `catch_up_one` (execute the latest missed occurrence).
- `overlap` selects `skip` or `queue_one` while a preceding occurrence or
  retry is active. Only one pending occurrence is kept.
- `retry_limit` is 0 through 3 additional attempts. Retry backoff is 1
  through 86400 seconds. Only a recorded nonzero process exit is retried.
  Interrupted or uncertain outcomes require operator review.

```bash
kaien jobs schedules plan ./schedule.json
kaien jobs schedules enable SCHEDULE_ID
kaien jobs schedules status SCHEDULE_ID
kaien jobs schedules list
kaien jobs schedules pause SCHEDULE_ID
```

Enable requires a separate review; use `--yes` for a previously reviewed
plan in unattended automation. Pause prevents new runs, cancels planned
occurrences and suppresses retries. To cancel an active occurrence, use
`kaien jobs stop RUN_ID`. The panel shows next and last due times, outcome,
queued occurrence and run evidence. Run IDs and occurrence identities are
persisted across controller restart. Use stable application-level idempotency
keys for any externally visible work; a failed process can have completed a
side effect before it returned an error.

## Persistent workers

Use a normal container image running your queue consumer. There is no
published HTTP route, and the worker is eligible to stay running even if
there is no incoming HTTP traffic. A worker JSON plan includes the same
complete `job` object, a restart limit of 0 through 5, and a backoff of
1 through 3600 seconds. `job.timeout_secs` bounds startup for workers,
while for on-demand and scheduled jobs it also bounds execution.

```json
{
  "job": {},
  "restart_limit": 2,
  "restart_backoff_secs": 15
}
```

```bash
kaien jobs workers plan ./worker.json
kaien jobs workers start WORKER_ID
kaien jobs workers status WORKER_ID
kaien jobs workers list
kaien jobs workers replace WORKER_ID ./replacement.json
kaien jobs workers rollback WORKER_ID
kaien jobs workers stop WORKER_ID
```

Start, replacement and rollback require review; the controller rejects a
stale generation. Replacement stops the old container before starting the
reviewed new generation. Rollback restores the previous specification,
including the image digest, but does not restore volume contents. A worker
receives a graceful stop request with five seconds before forced
termination. Workloads must implement acknowledgement, idempotency, and
recovery of unacknowledged queue items. Kaien observes container liveness,
reports the last observation, restart count, last error, and bounded logs,
and retries bounded known failed runs. An interrupted or uncertain outcome
requires explicit enable after review. Container liveness cannot establish
application progress or external queue health.

The Jobs, Schedules and Workers pages expose the same reviewed actions and
run evidence as the CLI. The [durable queue fixture](../examples/agent-jobs/queue-worker/)
illustrates application-level item identity and atomic acknowledgement without
model credentials or third-party services.

## Examples and qualification

The [LangGraph and Mastra examples](../examples/agent-jobs/) use deterministic
local input and no paid API credentials. The initial local Docker job slice
passed on a Debian 12 x86_64 VM with Docker 20.10, including duplicate start
rejection, exit codes, isolation, stop, timeout, controller restart and
container cleanup. Both framework images built and ran with networking
disabled. The extended lifecycle acceptance harness exercises scoped
credentials, volumes, recurring framework jobs and persistent worker
recovery. Release acceptance also covers clean installation, upgrade and
restore (NMA-3252).

Remote fleet operations are tracked for 0.15. The existing self-hosted
controller and Docker daemon are sufficient for this release. No additional
hosting service or separate VM runtime is required.
