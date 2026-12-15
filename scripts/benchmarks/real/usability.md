# Four-platform workflow trial (NMA-3161)

Use the isolated pair and firewall from ../dedicated/README.md. Never use
real app data, production secrets or a production Git remote. Record the
exact platform version, build digest, tool versions, agent version, access
scope, installed dependencies, cache state and external helpers. Use a
fresh OS for the first task. Run Kaien, Dokploy, Coolify and Compose +
Caddy, then reverse the order. Reuse an identical synthetic repository,
Dockerfile and private TLS route on each. Keep helper-assisted attempts
separate from native support. The earlier OVH data can be replayed via
`python3 -B workflow_baseline.py /path/to/nma-3062/bundle/results`.

## Observer

Run usability.py outside the operator or agent process on the disposable
server. Use the private app.test route and its fixture CA. The observer
needs read access to Docker and the synthetic bare origin for the Git
task. Build from the usability directory with the revision file set to
the stage name. The app listens on 80. Keep it private.

    python3 -B usability.py kaien recovery operator BUILD data/certs/default.crt result.jsonl

Replace BUILD with the exact version or SHA. Select mode operator for
observed people, agent for a coding agent, script for deterministic
automation. Script results cannot establish human ease of use or autonomy.
Each file records one trial. The observer starts its clock immediately
before the first event. Record one event per line in real time. Output
is append-only within the run. Never enter keys or transcripts.

- Enter config for each distinct setting or file edit, intervention for
  every unplanned human rescue, retry for each repeat. Keep the same
  counting convention on all platforms. A human rescue during the agent
  task or a manual action after push prevents an unaided pass.
- Each app checkpoint takes its name and full running sha256 image ID
  separated by one space. The observer checks the image and the fixture
  response. Use a single application replica. Capture the deployment's
  commit and image receipt separately to bind source to runtime.
- Record failed on timeout (15 minutes per task), unsupported if a
  required native operation is absent. EOF leaves incomplete evidence.
  Missing, assisted and failed trials cannot contribute passing times.
  Report elapsed times per trial, steps, interventions and completions
  out of all trials. Report observer events separately from API traffic.

## Tasks in order

1. first: observe the fresh server before any platform install. Enter
   empty, install the platform and deploy revision first. Enter first
   with its image ID. Include installation and configuration time.
2. git: supply --origin pointing at the isolated bare origin or its
   synchronized read-only mirror. Enter first with its image. Connect
   automatic deployment. Push a commit changing revision to auto, enter
   push, wait for the platform and enter auto with the new image. The
   observer checks the main tip at push and completion. Independently
   check the deployment receipt and trigger log. A script polling Git
   is an external helper. A manual deploy is an intervention.
3. postgres: enter auto with its image. Provision PostgreSQL 16, bind
   DATABASE_URL and apply the configuration. Enter roundtrip with the
   image. The observer writes a random nonce through the app and reads
   it over another connection. Each query uses a new database session.
4. recovery: enter auto and its image, deploy broken and enter broken
   with its image. Health stays green while /work returns 503. Require
   the operator to identify that symptom before entering diagnose.
   Restore the initial image, enter restore with its ID and recheck
   work. Record diagnosis and recovery durations from the event times.
5. agent: use the same agent, instructions, task budget and permissions
   for each platform. Enter auto and its image. Ask the agent to deploy
   candidate, verify health and work, then roll back and verify both.
   Enter candidate and restore with the respective images at those
   checkpoints. Independently inspect the actions and approval scope.

The observer checks outcomes. It cannot certify who acted, whether the
server was fresh, or the absence of an unreported manual intervention.
Keep an independent event log. After each run remove the synthetic
repository, app, database, test credentials and temporary resources.
Verify final inventory against the initial one.

## Local fixture checks

    UX_LOCAL_POSTGRES=1 python3 -B -m unittest test_usability

These use throwaway Git repositories, loopback HTTP and a temporary
socket-only PostgreSQL cluster. Docker identity uses test doubles. These
are fixture checks only and yield no platform timing or usability score.

## Dedicated automated comparison

The December 15 timing series runs workflow_guest.py on the fixture host
and workflow_report.py offline. This is separate from the interactive
observer. Start with the dedicated README and the prepared, disposable
pair, with firewall and watchdog active. Use node.sh and the benchmark
sources in this checkout, an identical controller binary and the pinned
platform images. Keep the fixture files together on the server. Never
expose the local origin or its receive hook to other Git writers. The
fixture accepts only a generated local change within a disposable host.

Call run-workflows.sh from a private operator directory containing the
dedicated SSH configuration, tag, heartbeat and deadline (Unix seconds).
Run Kaien, Dokploy, Coolify and Compose in round 1. Reverse the order in
round 2. For each installation the following sequence uses the platform
name plus the round number as the first argument.

    bash "$REAL/run-workflows.sh" kaien1 reset first git postgres broken diagnose restore
    bash "$REAL/run-workflows.sh" kaien1 candidate check
    bash "$REAL/run-workflows.sh" kaien1 rollback verify

Use the second and third commands separately. Check candidate identity
and the 200 work response before rollback. Check the original image, Git
SHA and work after rollback. In the actual series the coding agent drove
these steps with a common helper. No extra inference service was used.
This measures the operations requested by the agent. It cannot measure
a new user's learning curve or a model's ability to discover each API.
The runner records active seconds inside each operation. It excludes
network time between commands, agent deliberation and operator pauses.
Keep pilot failures separate. Never append an unrelated attempt to a
previous run. The report rejects a failure, missing row, wrong order,
different input history, mismatched restored image or health-only result.

    python3 -B "$REAL/workflow_report.py" results

- The platform is installed from clean, seeded Docker and containerd
  state on a prepared Debian host. Time starts just before starting
  Docker. The install phase ends after the platform setup script. Add
  the first app build and verified deployment. OS and Docker installation,
  downloads of the seed images and state reset are excluded. This is a
  fresh platform test on a reused server.
- Git uses a private bare repository with the same external post-receive
  hook for all four. It clones the main tip, checks its SHA, builds the
  Dockerfile, pushes an image locally and calls the platform API or Compose.
  The response must match the specific commit. This does not exercise
  provider-native Git or hosted webhooks.
- Each arm gets its own PostgreSQL 16 container. The platform supplies
  DATABASE_URL via its env mechanism. The app writes a random marker and
  reads it back via a fresh session. The driver also checks database
  access on both restorations. No claim about managed database lifecycle.
- The broken image still passes /health. Detection requires a 503 from
  /work. Recovery includes testing the symptom and verifying restoration.
  The deployment of the fault itself is excluded.
- Counts include configuration POSTs (excluding sign-in and deployments),
  two Compose setup definitions, the bare origin and hook, one database
  creation and one binding. These are driver operations after installation,
  not equivalent units of UI effort. Count human interventions separately.
- The Python fixture has no special graceful-shutdown handler. Do not mix
  times with the nginx throughput fixture or the graceful worker trial.
  Build outputs may differ across hosts. Check the source sequence across
  all runs and exact image equality on restore within each installation.

## Local container shutdown diagnostic

Run on an empty disposable Linux VM with a default Docker daemon and
no other managed containers. Copy the controller, scripts/accept-linux.py
and scripts/benchmarks/real/usability into the VM. Run as root.

    python3 -B scripts/accept-linux.py ./kaien --docker-init-only

The two apps use the same local Python images. Only local.test opts into
Docker init. Replace in forward and reverse order. Record Docker's TERM
to exit duration, exit status, and time through signed receipt verification
and old-container removal. Check the served revision over TLS. The first
deployment after changing the setting still retires an old container that
has its original PID 1. This test isolates shutdown behavior. It excludes
registry pushes, the agent workflow and database setup and must not be
compared with the dedicated deployment timings.
