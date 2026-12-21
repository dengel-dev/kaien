# Artifact checksum check

Compare exact UTF-8 bytes of a small text artifact to a reviewed SHA-256. A digest mismatch is reported as matches=false in the JSON result. Consumers must check that field before accepting the artifact. The job checks content integrity only, and the trusted caller supplies the expected digest.

This is an offline, deterministic Python standard-library job. It uses no
network, secrets, volumes or third-party packages. Input is a single bounded
JSON argument containing only synthetic or explicitly reviewed non-sensitive
data. Command arguments and output can appear in the job history. Malformed
input exits 2 with a generic diagnostic. Output is one JSON object.

From this directory, test the fixture:

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest -v
python3 main.py '{"expected_sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad","text":"abc"}'
```

Expected output:

```json
{
  "matches": true,
  "observed_sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
}
```

Build and run the pinned image on an isolated Docker host:

```sh
docker build --network none --pull=false -t artifact-check-example:local .
docker run --rm --read-only --tmpfs /tmp --network none artifact-check-example:local
```

Preload the pinned official Python base using your approved registry access
before the offline build. Publish the reviewed result to an approved registry
and use its repository digest in a copy of `job.json`. The shipped placeholder
deliberately fails validation. Follow the [Kaien job guide](../../../docs/agent-jobs.md)
to plan, review, start and inspect the job. Inspect the JSON result and the
exit status. Stop any active test run and remove only its disposable image
after review. No persistent resources are needed.
