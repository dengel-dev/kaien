# Repeat the release audit

Run the tests against a matching controller and agent. Use a fresh,
isolated Linux VM for each script. Save the source commit, binary digests,
architecture, tool versions and pass or fail lines in a private report.
Use generated credentials and test domains. Keep controller configurations,
fixture directories and raw logs private.

## What each check demonstrates

| Boundary | Test | Expected evidence |
| --- | --- | --- |
| Admin access | `crates/kaien-api/tests/auth_middleware.rs` and `crates/kaien-api/src/auth.rs` | Missing credentials, the stored hash and expired sessions are rejected. Throttling one client still lets a second client sign in. |
| Admin routing | `scripts/accept-audit.py` and `crates/kaien-api/src/routes.rs` | The admin route serves its own hostname. An appended domain gets 502. A peer cannot connect to either internal port. A forged scheme still redirects with the query intact. |
| Agent | `scripts/accept-audit.py` | The server rejects incomplete TLS. With mTLS enabled, a valid bearer alone cannot connect. A valid client certificate alone cannot authorize. Managed log, stop and remove operations succeed. Each returns 403 against an unrelated container. |
| Revision replacement | `scripts/accept-audit.py` | Three signed revisions on each placement. After every drain, exactly one recorded runtime remains including stopped containers. Check the image digest, HTTPS response and a second container's DNS request. Restart with an unclaimed workload and confirm the warning, live route and workload survival. |
| Concurrent changes | `scripts/accept-linux.py` | A concurrent restart and deployment serialize. Failed readiness preserves the previous app. Rollback restores the retained image and serving response. |
| Signed project pushes | `scripts/test-gitops-linux.py` | A wrong signature gets 401. A repeated delivery returns the same queued job. Competing commits survive restart and only the eligible tip goes live. |

The three-revision agent test uses real processes, certificate checks, a
pinned signing key and one Docker daemon. The controller and agent use separate
bridges. Repeat remote checks on two hosts before claiming host isolation.
Inspect previously unclaimed workloads with [operations](operations.md).
See [fleet setup](fleet.md) for private listener and agent enrollment checks.

For isolated proxy route-count evidence, build the Linux `proxy_bench`
example and run `python3 scripts/benchmarks/proxy/route-scaling.py /path/to/proxy_bench --cert /path/to/fixture.crt --key /path/to/fixture.key`.
Supply a synthetic self-signed certificate with SAN `app.test` and its matching
key. Python 3 standard library is sufficient; ports 18080, 18443 and 19000
must be free on loopback. The fixture starts a synthetic backend and compares
exactly 10 and 1,000 routes using the same verified TLS host, checked response
body and sequential HTTP/1.1 keepalive requests. JSON reports p50/p95/p99 in
milliseconds, binary and payload digests, sample counts and proxy info with
the observed route count. `--samples` defaults to 1,000 per mode after five
warmup requests. Ambient settings are excluded, temporary certificates are
removed and child processes are stopped. This is local route lookup evidence,
not a multi-client throughput or production latency claim.

## Run on a disposable Linux host

For the audit harness, install Docker, OpenSSL, curl, Python 3, util-linux
and the Docker Distribution registry executable named `docker-registry`.
Preload the BusyBox image used by the script. The registry binds to loopback.
Run these commands from the repository root with the two binary paths set.

```sh
docker pull busybox:1.37
sudo env KAIEN_TEST_DISPOSABLE=1 python3 -Bu scripts/accept-audit.py "$BIN" "$AGENT"
```

For the lifecycle check, provide Git and a [private builder](railpack.md)
and pass the configured BuildKit socket to the controller.

```sh
sudo env KAIEN_BUILDKIT_HOST="$KAIEN_BUILDKIT_HOST" python3 -Bu scripts/accept-linux.py "$BIN"
```

To include encrypted restore, install SQLite and the full GnuPG package
including `gpg-agent`, then pass `--backup`. Add `--registry` to exercise a
public image pull.

Follow the [signed push and restart exercise](git-projects.md#exercise-deployment-windows-and-runtime-drift)
on another fresh host. It intentionally keeps its fixture for inspection.
The delivery check covers the signed project endpoint. Record other provider
handlers separately. Destroy the disposable hosts after collecting results.
