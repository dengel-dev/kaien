# Agent jobs

Kaien runs ordinary containerized agents on the operator's own server.
A job executes a specific command and terminates;
a persistent worker consumes queued work until stopped. The Docker
controller, local state and operator authorization remain the existing
Kaien installation. LangGraph and Mastra are optional workload examples.

## On-demand jobs

A one-shot job runs on the controller by default. Local execution supports
scoped job secrets and persistent named volumes. An approved plan can
select a verified fleet host for stateless execution. There is no HTTP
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

## Choose one remote host

Local placement is the default when you omit `placement`. To place a job
on a server, enroll the agent, compare its public key through a trusted
channel and pin it using the [fleet guide](fleet.md#agent). Run
`kaien server list` for the controller-assigned UUID. Set
`AGENT_JOB_SERVER_ID` to that exact UUID on the selected agent and restart
it. This opts in to running reviewed jobs on that machine. Agents without
this setting continue serving their existing app routes.

Use a dedicated, private, persistent directory for `AGENT_RECEIPT_KEY`.
The agent keeps `jobs.db` beside the key. Run a single agent per Docker
daemon. Keep the key and database together through restarts and upgrades.
Losing the ledger while a container may be running requires operator
inspection. Never clone the live identity or move a running ledger.

Add this block at the top level of a one-shot manifest, or under the
`job` field of a schedule or worker. Replace both values before review.

```yaml
placement:
  server_id: "<enrolled server UUID>"
  agent_key: "<reviewed 64-character lowercase signing key>"
```

Check the exact UUID, pinned public key, command, digest, limits and
network before confirming. The host must have the reviewed digest cached
for its platform. Kaien checks the enrolled identity, asks the selected
agent to inspect the image and requires a signed response before dispatch.
A host in maintenance accepts no new controller starts. There is no
scheduler or automatic local fallback. Registries, volumes and secrets are
host-specific. Remote manifests require empty `secrets` and `volumes`.
Use a separate reviewed local job for controller grants. Back up
application state independently before changing hosts. A worker rollback
reverts a manifest, including its original host and pin. It cannot move or
restore data.

### Recover a lost acknowledgment

1. Save the original run ID. If this is a worker, also retain its generation
   and attempt. Inspect `kaien jobs status RUN_ID`. Check the placement,
   `last_observed_at`, result and logs. A prior signed observation records
   what the host last confirmed. Its timestamp is controller receipt time.
   For an active run, the API, CLI and panel flag observations older than
   60 seconds as stale even if the polling loop itself has stalled. A stop
   can be pending while the last signed observation still says running.
2. Treat `unknown` as possibly running. A disconnect after acceptance may
   hide a successful launch. Schedules hold the busy slot and workers wait
   on their current attempt even when you change the desired generation.
   Never resubmit the same work under a fresh ID to clear uncertainty.
3. Restore the original host, agent database, transport and pinned identity.
   The controller observes the existing ID. A challenge binds the signed
   reply to the action, host, run, manifest and worker generation. A different
   key or a missing execution record keeps the outcome uncertain.
4. To abandon a dispatch, request `kaien jobs stop RUN_ID` and wait for a
   signed terminal result. Stop is idempotent. If it arrives before start,
   the agent remembers the cancellation and rejects the late launch.
   A pending stop keeps replacement blocked. A worker must be disabled
   before stopping its current generation for maintenance.
5. Inspect the terminal evidence before enabling a replacement or rolling
   back. If the machine or its signing identity is lost, fence the host
   externally, preserve evidence and recover the original ledger. Leave the
   unresolved slot blocked pending explicit review. Never repin a replacement
   to manufacture an acknowledgment.

When downgrading, pause schedules, disable workers, reconcile all active runs
and back up both databases and keys first. Older controllers cannot interpret
remote placement. Restore the pre-upgrade backup only after the agent has
confirmed that the newer workload is stopped.

### Reproduce a dropped start reply

Use two disposable Linux hosts with independent Docker daemons and an empty
controller daemon. Use fresh lab credentials, no production data and an
empty agent job store. On the second host run the candidate agent with
the enrollment settings above. Cache a reviewed, digest-pinned BusyBox
image with sh and sleep on both hosts. Forward the guest's private agent
port to loopback port 17776 on the controller through a private SSH tunnel.
Limit access to the controller to the operator during the test.

Build the Linux integration test with
`cargo test -p kaien-api --test job_runs --no-run` and use the emitted
executable as JOB_TEST below. Run from the checkout on the controller with
Docker access. Set HOST_ID to the configured agent server UUID, PIN to its
separately verified public key and IMAGE to the full repository@sha256
reference. TOKEN_FILE is a private file containing the disposable agent
token. The fixture creates a temporary controller store.

```bash
KAIEN_TEST_DISPOSABLE=1 KAIEN_TEST_HOST_ID="$HOST_ID" \
  KAIEN_TEST_HOST_KEY="$PIN" KAIEN_TEST_IMAGE="$IMAGE" \
  python3 scripts/accept-remote-jobs.py "$JOB_TEST" "$TOKEN_FILE"
```

The relay drops the first accepted start response, then blocks all agent
traffic. Compare the printed run ID with the single running container on
the target (`docker ps --no-trunc`). Restart just the agent and verify
the original container ID survived. Within 180 seconds use the printed
reconnect command on the controller. The fixture reviews a replacement
and rolls it back during the outage. Only after a signed stop may the
restored manifest reach the planned state under a fresh run ID. It stays
unstarted. Check for one accepted start, signed logs from that run,
a signed cancellation and no remaining Docker
containers on either host. Check the target ledger for that exact ID.
If the drill fails during the outage, inspect the target directly and
dispose of both machines after stopping the fixture.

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
