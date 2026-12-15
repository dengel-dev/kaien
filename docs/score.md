# Deploy a Score workload

Put [score.yaml](../examples/score.yaml) at the root of your checkout.
The example deploys a single Nginx container listening on port 80. Change
`metadata.name` to a unique app name before using it. Review the image,
environment and route before deploying.

```yaml
apiVersion: score.dev/v1b1
metadata:
  name: welcome
containers:
  web:
    image: nginx:alpine
service:
  ports:
    http:
      port: 80
```

## Deploy

Use the [project workflow](first-deployment.md#controller-projects) in Web,
TUI, CLI or MCP. A standalone image needs only the Score file and runtime
inputs. For `image: .` choose a trusted checkout. Approve services individually
and confirm the plan to start deployment.

## Validate without deploying

| Interface | Action |
|---|---|
| Web | Under **New App**, choose **Preview score.yaml** and select the file. |
| TUI | Run `kaien tui`, press `w` and enter a local file path. Press `1` to return to apps. |
| MCP | Call [kaien_score_preview](mcp.md) with one `yaml` string using a read credential. |
| HTTP | Send an authenticated `POST /api/score/preview` with JSON `{"yaml":"..."}`. |
| CLI | Review `kaien deploy . --plan` locally. Run `kaien deploy .` from the checkout to apply the workload. |

Web, TUI, MCP and HTTP preview validate the manifest and show the name, image, target port,
readiness path, variable names, required input names and service bindings.
These previews do not build, pull images, check service availability or mutate apps.
The TUI reads the file locally. Web and MCP send the entire document to the
server. Keep secrets out of the manifest, including image references and paths.
Use input placeholders even if the preview hides variable values.

The CLI plan also inspects the checkout for a local build. New apps default
to `NAME.localhost`. To choose another route before the first deployment, pass
`--domain app.example.com` to both commands. Keep the operator configuration
outside the checkout. The default is `/etc/kaien/kaien.toml`.

## Workload contract

Kaien 0.6 implements part of the [Score specification](https://docs.score.dev/docs/score-specification/score-spec-reference/).
It targets `score.dev/v1b1` as defined in the
[0.4.1 JSON Schema](https://raw.githubusercontent.com/score-spec/spec/0.4.1/score-v1b1.json).
A valid Score document can use features outside this subset. Kaien rejects
unsupported fields so that deployment cannot silently omit them.

- Provide a single UTF-8 YAML document of at most 64 KiB. Duplicate keys
  and YAML aliases are rejected. The parser rejects alias-like `*name` text
  even inside quoted strings. Use `\u002a` for a literal asterisk in a
  double-quoted string.
- Use lowercase DNS labels of 2 to 63 characters for the workload, container,
  port and resource names. Hyphens are allowed between letters or digits.
- Specify one container. Use `image: .` to build the checkout or an explicit
  image tag or SHA-256 digest, such as `nginx:alpine`. Supply registry
  credentials separately. Bare image names and local image IDs are rejected.
- Declare one HTTP service with a numeric `port` between 1 and 65535.
  `protocol` defaults to TCP. `targetPort` defaults to `port`. A different
  target requires `port: 80`. Kaien routes HTTP to the target port. Local
  builds set `PORT` to that number. If provided it must match exactly.
- Optionally set `readinessProbe.httpGet` with a `port` equal to the target
  and a local absolute `path` of at most 512 ASCII characters. Use HTTP.
  Hosts, headers, query strings, fragments and traversal are unsupported.
- Additional containers, command overrides, volumes, files, sidecars,
  liveness probes, annotations and custom resource parameters are unsupported.

## Supply values at deploy time

[score-env.yaml](../examples/score-env.yaml) declares the Kaien resource
`env` with `type: environment`. The output `${resources.env.API_TOKEN}` asks
for an explicit input named `API_TOKEN`. Kaien's parser does not read ambient
environment variables. Inputs must be nonempty and are never expanded again.

```yaml
variables:
  API_TOKEN: "${resources.env.API_TOKEN}"
  RELEASE_NAME: "${metadata.name}-${resources.env.STAGE}"
```

Store inputs outside the checkout in a private file with one `KEY=value`
per line. Supply exactly `API_TOKEN` and `STAGE` for the example. Pass its path
with `kaien deploy . --env-file /path/to/inputs`. The CLI plan can show
required keys without the file.

Use at most 256 container variables. Names contain ASCII letters, digits or
underscores, start with a letter or underscore and have at most 128 characters.
Quote numeric and boolean values. Expanded values must be single-line strings
of at most 16 KiB without control characters. Write `$$` for a literal dollar.

## Bind a database or cache

[score-services.yaml](../examples/score-services.yaml) builds the checkout,
checks `/ready` on port 8080 and binds two [managed services](services.md).
Use the exact Kaien service name as the Score resource name. Approve every
binding explicitly. For healthy, provisioned services, run
`kaien deploy . --bind db --bind cache`. Registration alone is insufficient.

To provision new services on the first deployment, choose supported, exact
PostgreSQL 16.x and Valkey 8.x.y versions, then run
`kaien deploy . --provision "db=$PG_VERSION" --provision "cache=$VALKEY_VERSION"`.
Review any retained services before retrying a failed deployment.

| Resource in the example | Type | Container variable | Entire variable value |
|---|---|---|---|
| `db` | `postgres` | `DATABASE_URL` | `${resources.db.url}` |
| `cache` | `valkey` | `REDIS_URL` | `${resources.cache.url}` |

The `url` outputs and `environment` resource are Kaien conventions. Each
service type can appear once. Keep the service URL as the whole variable
value. Kaien resolves the binding on the host without putting connection
strings into the preview.
