# First deployment and recovery in 0.17

Use this 15-minute exercise with a first-time operator, then repeat it with
an experienced operator in a separate disposable workspace. Ask permission to
record observations. Use test domains and throwaway values. Keep identity,
credentials, raw logs, recordings and host details out of the report.

For the 0.19 trial, start with the [migration and recovery task](migration-review.md).
Use the Compose steps below to prepare the readiness failure in its last task.

## Operator task

1. Open **New app**. Choose a Docker image or a Git project you can build.
   Describe what you expect to serve, what identifies this version and who
   can reach it. Review the proposed release and locate its readiness check.
   Switch views. Confirm the target and approval are still the ones you chose.
2. Publish and find evidence of what is serving. Locate the logs and verify
   the receipt. Describe how you would recover an earlier version.
3. In a separate app use the [Compose example](first-deployment.md#import-a-stateless-compose-stack).
   Select `web` and supply a synthetic value for `PRIVATE_MODE`. Explain which
   service receives the value. Review the images, public route and private
   port. Switch views while the deployment runs and find its result.
4. After the first release serves, change **only** the private port from 80
   to 99. Review and publish the update. Find the failed service and port,
   check the app URL and identify the release handling requests. Inspect the
   deployment history before retrying.
5. Correct the private port, rename the private service and publish again.
   Review the rollback target before restoring it. Check the URL and receipt
   again. Remove both disposable apps.

## Observer notes

Give each operator the task before showing a solution. Let them choose
their view and ask them to think aloud. Record the first point they needed
help. If any input, route or approval changes during a view switch, record the
step and stop before confirming an unexpected plan.

| Observation | Record |
| --- | --- |
| Candidate and interface | Build ID, viewport, starting view, source |
| Operator | First-time or experienced, opt-in confirmed |
| First deployment | Time to a serving response, steps requiring help |
| Review | Variables correctly attributed, values hidden, plan preserved |
| Readiness | Service and port identified, serving release identified |
| Recovery | Log and receipt found, previous group restored, cleanup complete |
| Outcome | Completed, blocked or skipped per task, issue and retest result |

Record browser automation separately. Each independent operator supplies
one observation. A missed task stays open until a retest with an operator.

## Repeat the automated controller test

Use an empty Linux VM with Docker, Python 3, OpenSSL and curl. The fixture
starts a private controller, pulls two nginx images and creates test routes.

```sh
sudo env KAIEN_TEST_DISPOSABLE=1 python3 -B scripts/accept-compose-import.py /path/to/kaien
```

This checks isolated DNS, private input scope, failed validation and readiness,
image replacement, restart, signed rollback and removal of the release network.
The rollback restores application settings and image IDs. It covers stateless
containers. Database recovery requires the [backup drill](backups.md).
