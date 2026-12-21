# Hello Python

A minimal dependency-free HTTP app for Kaien's regular local Railpack build
path. The server listens on all interfaces using the injected PORT, with
8080 as its default. GET / returns 200 with the body `kaien-python-ready`.

The exact Python interpreter version is selected in .python-version. requirements.txt declares no external Python dependencies; the application uses the standard library.
See [Python 3.12.16 release](https://www.python.org/downloads/release/python-31216/) and [Railpack Python provider](https://railpack.com/languages/python/).

## Local deployment

Use a supported Linux host with Kaien running and the
[dedicated Railpack and BuildKit setup](../../docs/railpack.md) installed.
Select a unique name and an operator-controlled test hostname. The examples
below use a local test route. From the repository root, plan and review.

```sh
kaien doctor --builder railpack
kaien deploy examples/hello-python --builder railpack --name hello-python-test --domain hello-python-test.localhost --port 8080 --health-path / --plan
```

With the same trusted source, approve the actual deployment after reviewing
the plan, route, build and resource assumptions.

```sh
kaien deploy examples/hello-python --builder railpack --name hello-python-test --domain hello-python-test.localhost --port 8080 --health-path / --yes
curl --fail --resolve hello-python-test.localhost:80:127.0.0.1 http://hello-python-test.localhost/
kaien apps status hello-python-test
kaien apps deployments hello-python-test
kaien apps receipts hello-python-test
```

For qualification, verify the expected body, actual runtime version
(3.12.16), successful readiness, receipt, and resulting local image ID.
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
kaien apps stop hello-python-test
kaien apps delete hello-python-test --yes
```

Check the route is no longer served and the registration is removed. Retain
build images while rollback may need them. Clean-host qualification remains
pending for this catalog candidate.
