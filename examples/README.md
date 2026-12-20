# Examples

Working `kaien.yaml` files for the shapes people actually deploy. Copy one next to your code and adjust.

| Example | Shows |
|---|---|
| [static-site](static-site/) | The smallest useful config — a built static site |
| [node-api](node-api/) | Health checks, environment variables, webhook deploys |
| [compose-stack](compose-stack/) | Multi-container app with a database |
| [fleet](fleet/) | Deploying to a remote host through an agent |

Common to all of them:

* `name` becomes the container's network alias, so other containers reach it by that name
* `domain` accepts a comma-separated list
* Secrets go in with `kaien env set`, never in `kaien.yaml`
* Without `health_check`, traffic switches as soon as the container starts

## Local projects

On a configured Linux node, try `kaien deploy examples` for the
[welcome image](score.yaml). It needs no build tools. With
[Railpack and BuildKit](../docs/railpack.md) installed, use
`kaien deploy examples/hello-node` or `kaien deploy examples/hello-python`.
Both examples serve HTTP on the port Kaien provides.

The [environment](score-env.yaml) and [services](score-services.yaml)
manifests go in an application directory as `score.yaml`. See the
[Score guide](../docs/score.md) for runtime inputs and resource approvals.

## Provider installations

[Provider recipes](providers/) cover AWS EC2, Hetzner, OVHcloud, Scaleway,
Google Cloud and Azure, with a shared provider qualification checklist.
