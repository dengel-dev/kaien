# Agent run digest

Aggregate a finite, synthetic snapshot of agent runs. IDs must be unique and statuses come from a fixed vocabulary. Schedule this computation only when the reviewed job receives an appropriate input snapshot. The sample schedule repeats fixed synthetic data and does not poll external systems.

This is an offline, deterministic Python standard-library job. It uses no
network, secrets, volumes or third-party packages. Input is a single bounded
JSON argument containing only synthetic or explicitly reviewed non-sensitive
data. Command arguments and output can appear in the job history. Malformed
input exits 2 with a generic diagnostic. Output is one JSON object.

From this directory, test the fixture:

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest -v
python3 main.py '{"runs":[{"id":"run-1","status":"succeeded"},{"id":"run-2","status":"failed"},{"id":"run-3","status":"pending"}]}'
```

Expected output:

```json
{
  "failed": 1,
  "pending": 1,
  "succeeded": 1,
  "total": 3
}
```

Build and run the pinned image on an isolated Docker host:

```sh
docker build --network none --pull=false -t run-digest-example:local .
docker run --rm --read-only --tmpfs /tmp --network none run-digest-example:local
```

Preload the pinned official Python base using your approved registry access
before the offline build. Publish the reviewed result to an approved registry
and use its repository digest in a copy of `job.json`. The shipped placeholder
deliberately fails validation. Follow the [Kaien job guide](../../../docs/agent-jobs.md)
to plan, review, start and inspect the job. Inspect the JSON result and the
exit status. Stop any active test run and remove only its disposable image
after review. No persistent resources are needed.

An optional schedule.json demonstrates an hourly cadence with missed and
overlapping runs skipped and retries disabled. Replace the nested job image
placeholder with a reviewed digest. Plan the schedule before explicitly
enabling it, inspect occurrence results, and pause the test schedule afterward.
The supplied fixture inputs remain static across occurrences.
