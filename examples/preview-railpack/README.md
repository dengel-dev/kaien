# Private API and worker with Railpack

Use this directory as a standalone trusted Git project for a disposable
Kaien staging controller with Railpack, BuildKit and Docker. The app uses
Node.js 22 built-ins. Run the tests locally with `node --test`. They bind
loopback ports and need neither a controller nor a real revision file.

1. Commit the example directory contents at the root of your test repository.
   Leave out any Dockerfile and the reserved `kaien-revision` file.
2. Configure a preview source alias for that repository in Kaien. Choose
   `migration = "none"` and review the exact branch commit.
3. Call `kaien_preview_prepare` with that alias as `source` and the full
   lowercase Git commit as `expected_commit`. Inspect the checks and signed
   evidence before handing a request to an independent reviewer.

Kaien writes the pinned commit into the build context and starts two
containers from one image. Railpack starts Node directly. Both roles use
the read-only image, run without root privileges and require no volumes.
The controller sets `KAIEN_ROLE` and supplies the internal worker origin
in `KAIEN_WORKER`.

The API listens on port 8080. `GET /version` reports its baked revision.
`GET /jobs/<id>` submits a 32-character lowercase hexadecimal challenge
to the worker on port 8081 using `POST /enqueue/<id>`. The API checks
`GET /result/<id>` for the same revision, job and positive processing
result. Kaien also reads the worker directly to verify the response.

The worker remembers the last 32 distinct challenges in memory. Restarting
it discards all history. Keep this synthetic service isolated from public
traffic, production credentials and real queues.
