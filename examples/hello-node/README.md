# Hello Node.js

A minimal dependency-free HTTP app for Kaien's regular local Railpack build
path. The server listens on all interfaces using the injected PORT, with
8080 as its default. GET / returns 200 with the body `kaien-node-ready`.

The exact Node.js version is selected in package.json and recorded in the npm lockfile. The application uses the standard library and has no npm dependencies. Node's bundled npm comes with the selected Node.js release.
See [Node.js release index](https://nodejs.org/dist/index.json) and [Railpack Node provider](https://railpack.com/languages/node/).

## Local deployment

Use a supported Linux host with Kaien running and the
[dedicated Railpack and BuildKit setup](../../docs/railpack.md) installed.
Select a unique name and an operator-controlled test hostname. The examples
below use a local test route. From the repository root, plan and review.

```sh
kaien doctor --builder railpack
kaien deploy examples/hello-node --builder railpack --name hello-node-test --domain hello-node-test.localhost --port 8080 --health-path / --plan
```

With the same trusted source, approve the actual deployment after reviewing
the plan, route, build and resource assumptions.

```sh
kaien deploy examples/hello-node --builder railpack --name hello-node-test --domain hello-node-test.localhost --port 8080 --health-path / --yes
curl --fail --resolve hello-node-test.localhost:80:127.0.0.1 http://hello-node-test.localhost/
kaien apps status hello-node-test
kaien apps deployments hello-node-test
kaien apps receipts hello-node-test
```

For qualification, verify the expected body, actual runtime version
(22.24.0), successful readiness, receipt, and resulting local image ID.
The runtime requires only the normal Kaien bridge, no application secrets
or persistent volumes. Suggested runtime limits are 128 MiB memory, 500
millicores and 64 PIDs; the catalog values are planning guidance.

A source example is built locally and needs no external image input. Exact
language versions improve repeatability, but build dependencies can still
change the result. The source and plan hashes describe build inputs. If
distributing the reviewed artifact to a connected node, publish it and use
its immutable registry digest with the required signed artifact. A local
image ID does not establish a registry digest.

## Teardown

```sh
kaien apps stop hello-node-test
kaien apps delete hello-node-test --yes
```

Check the route is no longer served and the registration is removed. Retain
build images while rollback may need them. Clean-host qualification remains
pending for this catalog candidate.
