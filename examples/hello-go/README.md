# Hello Go

A standard-library HTTP server. The root path returns `kaien-go-ready`.
The /version path returns the Go runtime version. The server reads PORT and defaults to 8080. The container runs as UID/GID
65534 in a scratch image. There are no external Go dependencies.

From this directory, run the local checks with Go 1.26.12 or newer:

```sh
GOTOOLCHAIN=local GOPROXY=off go test ./...
GOTOOLCHAIN=local GOPROXY=off go vet ./...
docker build -t kaien-hello-go:local .
docker run --rm --name kaien-hello-go-test -p 127.0.0.1:18080:8080 kaien-hello-go:local
```

In another terminal, run `curl --fail http://127.0.0.1:18080/` and check for
`kaien-go-ready`. Stop the foreground container with Ctrl-C. Remove the
local test image only if it is no longer needed.

For a Kaien app, copy this directory to a trusted project and use the Dockerfile
builder with port 8080 and health path /. Review the deployment plan and
hostname before confirming. Verify the served marker and stop the test app
after qualification. Record the exact source revision and evidence.
