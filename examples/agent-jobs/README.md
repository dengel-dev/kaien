# Offline agent jobs

Two bounded classification workflows demonstrate the same synthetic task with
LangGraph (Python) and Mastra (TypeScript). They normalize text and classify
it as a bug if it contains "error" or "bug", otherwise as an idea. There is
no model call, credential, filesystem write or external service in the job.

Each entry point accepts one JSON argument, for example
`{"text":"Login ERROR"}`, and prints one JSON result to stdout. Invalid
input exits with status 2 and writes diagnostics to stderr. Repeating the
same input produces the same result. The examples have no side effects or
internal retries. Kaien owns the timeout and cancellation of the container.
A retry repeats the computation. For workflows with external side effects,
supply a stable idempotency key and enforce deduplication at the destination
before enabling retries.

## Run locally

Python 3.12 and uv are required for LangGraph.

```sh
cd langgraph
uv sync --locked
uv run --locked python -m unittest
uv run --locked python main.py '{"text":"Login ERROR"}'
```

Node 22 and npm are required for Mastra.

```sh
cd mastra
npm ci
npm test
node dist/main.js '{"text":"Login ERROR"}'
```

Both commands return a JSON object with `category` set to `bug` and
`text` set to `login error`. Each directory contains tests for valid,
invalid and repeated input.

## Build and prepare a job

From this directory, build each image independently.

```sh
docker build -t langgraph-example:local langgraph
docker build -t mastra-example:local mastra
docker run --rm --read-only --tmpfs /tmp --network none langgraph-example:local
docker run --rm --read-only --tmpfs /tmp --network none mastra-example:local
```

Publish the reviewed image to your approved registry using your normal
process. Inspect the pushed image to obtain its registry digest, for example
with `docker buildx imagetools inspect REGISTRY/IMAGE:TAG`. Replace the
placeholder in the matching `job.json` with
`REGISTRY/IMAGE@sha256:<64 lowercase hex characters>`. The placeholders
are deliberately invalid. Confirm the image architecture matches the runner.
Kaien runs the first command element as the executable and the remaining
elements as its arguments, without a shell or inherited entry point. The
standalone images default to the same executable and JSON argument. Review
resource limits before submitting the manifest to Kaien.
See the [job development guide](../../docs/agent-jobs.md) for validation,
review, execution and status commands.

The Python dependency set is locked in uv.lock and exported with hashes to
requirements.txt. Regenerate the export after changing the lock with
`uv export --locked --format requirements-txt --no-emit-project -o requirements.txt`.
The TypeScript example uses npm ci and package-lock.json. Base images use reviewed version tags and immutable repository digests.
Review refreshed base and dependency digests together when upgrading.

## Optional model access

These examples need no API key. A model-enabled variant can explicitly select a provider, declare its named
secret in the job manifest, store it with `kaien jobs secrets set JOB NAME`,
and opt in to bridge networking. Scope credentials to the selected workload.
Grant persistent state using a reviewed named volume with an image directory
writable by UID/GID 65534. Review
costs, data handling and permissions before enabling it. Never bake keys into
the image or pass them in command arguments.
