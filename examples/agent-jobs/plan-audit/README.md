# Agent plan audit

Screen a proposed sequence of symbolic agent actions against a reviewed allowlist. It evaluates exact string membership and reports denied actions without executing any of them. The result is advisory. It must not be used as evidence of authorization or enforcement by another system.

This is an offline, deterministic Python standard-library job. It uses no
network, secrets, volumes or third-party packages. Input is a single bounded
JSON argument containing only synthetic or explicitly reviewed non-sensitive
data. Command arguments and output can appear in the job history. Malformed
input exits 2 with a generic diagnostic. Output is one JSON object.

From this directory, test the fixture:

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest -v
python3 main.py '{"allowed_actions":["read","summarize"],"proposed_actions":["read","publish","summarize"]}'
```

Expected output:

```json
{
  "allowed": false,
  "denied_actions": [
    "publish"
  ]
}
```

Build and run the pinned image on an isolated Docker host:

```sh
docker build --network none --pull=false -t plan-audit-example:local .
docker run --rm --read-only --tmpfs /tmp --network none plan-audit-example:local
```

Preload the pinned official Python base using your approved registry access
before the offline build. Publish the reviewed result to an approved registry
and use its repository digest in a copy of `job.json`. The shipped placeholder
deliberately fails validation. Follow the [Kaien job guide](../../../docs/agent-jobs.md)
to plan, review, start and inspect the job. Inspect the JSON result and the
exit status. Stop any active test run and remove only its disposable image
after review. No persistent resources are needed.
