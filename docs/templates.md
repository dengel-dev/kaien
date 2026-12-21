# Template catalog

The catalog in [templates/catalog.json](../templates/catalog.json) describes
starting points for reviewed deployments and records their qualification state.
A pinned base image and existing example tests do not establish clean-host
qualification. Build and publish the actual workload image and use its
registry digest before submitting a manifest.

## Using an example

Read the example instructions and inspect its Dockerfile, dependencies and
permissions. For the classifiers, follow
[the agent job guide](../examples/agent-jobs/README.md) to test and build.
Copy the job manifest outside the checkout, replace its image placeholder
with the published digest, and review the command and input. Validate and
plan with `kaien jobs validate ./job.json` and
`kaien jobs plan ./job.json`. Start only the reviewed run using
`kaien jobs start RUN_ID`. Check status with `kaien jobs status RUN_ID`.
For the queue worker, follow its README and the
[worker guide](agent-jobs.md) to prepare and review the worker manifest.

## Application examples

The minimal [Node.js](../examples/hello-node/README.md) and
[Python](../examples/hello-python/README.md) apps use Railpack. The
[Go](../examples/hello-go/README.md) app builds from a pinned Dockerfile.
Use the normal reviewed source deployment and signed-receipt workflow.

The [Vercel migration examples](../examples/vercel/README.md) use the
private preview workflow for Astro, Next.js, Vite and SvelteKit. They
qualify the documented migration behavior and preview teardown. Nuxt
catalog qualification awaits a compatible upstream dependency security fix.

The [artifact checksum](../examples/agent-jobs/artifact-check/README.md),
[run digest](../examples/agent-jobs/run-digest/README.md) and
[plan audit](../examples/agent-jobs/plan-audit/README.md) examples provide
bounded, network-free jobs. The run digest also includes a reviewed interval
schedule.

## Contributing

1. Copy a matching entry from templates/catalog.json, then set a unique slug,
   exact version and maintainer. Link an existing example directory under
   examples/ or provide a fully qualified OCI image pinned by digest.
   When the example requires a separately built and published reviewed image
   digest (such as a job or worker), set source.image_input to true. Use false
   for examples deployed directly from local source or managed-service recipes.
   Score app images use repository@sha256:digest. Record the version separately.
2. Record resource limits and the minimum network, secret names and volume
   names required. Never include secret values. Explain setup, teardown and
   the observable health check in plain text.
3. Run `python3 scripts/validate-templates.py` from the repository root.
   For a temporary catalog copy, pass `--catalog /tmp/test-catalog.json`.
   Run `make check-templates` before submitting the actual catalog change.
   Review the diff and submit it for review. Catalog metadata is descriptive
   and must never be executed as commands.
4. Set verification.status to candidate and clear tested_at, tested_version
   and evidence to null until a
   clean-host test qualifies the exact version. Record the tested version,
   UTC date and evidence reference when changing status to verified.
   Qualification should cover the documented setup, observable result,
   permissions and cleanup.

## Nginx app

In a dedicated example directory, create `score.yaml` with the following
content, choosing a unique name.

```yaml
apiVersion: score.dev/v1b1
metadata:
  name: nginx-test
containers:
  web:
    image: docker.io/library/nginx@sha256:15306c4d74667b1bc983f3683fd35331b2eceb1325c860df6905b568b3a0ebbb
    readinessProbe:
      httpGet:
        path: /
        port: 80
service:
  ports:
    http:
      port: 80
```

See [the Score example](../examples/score.yaml)
and [deployment guide](first-deployment.md). Use the CLI to review the plan.

```sh
kaien deploy . --domain nginx.example.com --plan
```

Use a hostname you control. With Kaien running and the operator configuration
available, repeat the same command without `--plan` and confirm only after
reviewing the hostname, image, readiness and route. Check the serving page and
`kaien apps status NAME`. Use `kaien apps stop NAME` to stop the test app.
After reviewing retained state, `kaien apps delete NAME --yes` removes its
registration. Resource values are proposed limits for qualification.

The [JSON schema](../templates/schema.json) defines the catalog format.
The [validator](../scripts/validate-templates.py) additionally checks repository paths,
Dockerfile base-image pins, evidence references, unique IDs and potential literal
credentials. A reviewer must inspect workload source and evidence. The credential
check is heuristic and the metadata does not grant workload permissions.

## Services

Service entries describe operator-managed workloads with no automatic public
app route. See the [SurrealDB recipe](surrealdb.md) for private setup,
licensing and recovery. PostgreSQL and Valkey use the existing private
managed-service workflow. See the [PostgreSQL example](../examples/services/postgres/README.md)
and [Valkey example](../examples/services/valkey/README.md). Qualification
remains required for candidate entries.
