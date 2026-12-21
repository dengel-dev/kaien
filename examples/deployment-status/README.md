# Deployment status integration

This Python 3 standard-library example exports the controller-observed serving
revision of an existing Kaien Git publication to a local SQLite receiver.
It is read-only against Kaien. Run it from a trusted operator environment
that has an installed Kaien CLI, a configured publication alias matching the
app name, and a trusted operator configuration.

## Synthetic test

From the repository root:

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s examples/deployment-status -v
```

The fixtures exercise receiver deduplication, independent-path skips, history
missing a receipt, signature failure, a runtime identity mismatch and a
publication changing mid-read. The fixtures do not contact a controller.

## Local integration

```sh
python3 examples/deployment-status/status.py website \
  --operator-dir /etc/kaien \
  --database /path/to/private/status.db
```

Use a private receiver directory writable by the integration process. The
operator directory must contain the trusted `kaien.toml`, which stays outside
the application checkout. The command uses the existing CLI's authentication
with no credential extraction or forwarding. Its stdout is a JSON observation
and a delivery result (`recorded` or `duplicate`), suitable for local scripts.

The example uses publication control status and detailed source-list status,
application status, deployment history,
receipt history and the explicit receipt verification command. In Kaien 0.16,
`kaien publication ALIAS status` provides the current deployment ID, state
and drain status. `kaien deploy --list-sources --view developer` exposes the
serving commit and receipt ID under the matching source's publication field.
The example requires both views to agree, with no active deployment. It accepts a
successful deployment whose recorded container set exactly matches the
controller's healthy running container set, whose durable receipt names the
publication's serving commit and image digest, and whose receipt verification
returns true. It rechecks publication and application identity before delivery.
The candidate commit can differ from the serving commit after an independent
path change. The receiver only exports application ID, receipt ID, serving
commit, image digest and verification. Source URLs, signatures, raw logs,
tokens and verification errors stay out of receiver data and stdout.

Run the command periodically to reconcile the current state without depending
on event delivery. A missed intermediate deployment is not reconstructed.
Repeat observations of the same app and receipt are idempotent and conflicting
payloads fail. The SQLite rows represent historical observations, not a live
status cache. A nonzero exit means no fresh verified observation was delivered;
previous rows must not be interpreted as current. This example only handles
configured Git publications with a content-addressed image and a healthy
controller-reported runtime. Missing evidence, bounded history, transient
deployments, unapproved publication, unavailable CLI or receiver, or a changing
deployment result in a nonzero exit. Retry on the next poll.

The controller verifies the receipt signature and reports container health;
the example does not independently probe a public route, independently verify
the signing key, or provide an atomic snapshot across API reads. Use the
existing controller's own readiness and recovery procedures for operations.
