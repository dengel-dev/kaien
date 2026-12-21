# PostgreSQL managed service

PostgreSQL 16.16 is released under the permissive
[PostgreSQL License](https://www.postgresql.org/about/licence/). See the
[16.16 release notes](https://www.postgresql.org/docs/release/16.16/)
and [official image](https://hub.docker.com/_/postgres).
The upstream Docker Registry manifest HEAD request for
`docker.io/library/postgres:16.16-alpine` returned OCI image index digest
`sha256:e7642ac3e515e24afb33f63eb6a21f3326e4c0ae6110129f5ef206ee48502c93`
on 2026-12-21. The current managed provisioner uses the exact version tag
and does not enforce that index digest at runtime.

On a supported Linux node with Kaien running and an app named api registered,
choose unique service and app names. Review [managed services](../../../docs/services.md)
and confirm the plan before provisioning.

```sh
kaien services create postgres:16.16 database
kaien services provision database
kaien services attach database api
kaien apps deploy api
kaien services runtime database
kaien services health database
```

Kaien provisions a private Docker bridge and named persistent volume with no
host port. An app receives its generated connection URL through DATABASE_URL.
Verify authenticated reads and writes from the app and confirm unrelated
containers cannot reach the service. Resource values in the catalog are
planning guidance, not limits enforced by managed service provisioning.

Take a backup, test restore into a fresh service, and verify persisted records
from a test app using the documented restore workflow. Before teardown, pause
writes and take a final backup. Detach every app, redeploy apps as needed,
and deprovision the service to retain its data volume and registration.

```sh
kaien services backup database
kaien services detach database api
kaien apps deploy api
kaien services deprovision database --yes
```

The selected version passed the [disposable Linux qualification](../../../templates/evidence/managed-services-2026-12-21.md),
including authenticated access, recovery and credential rotation. The observed
runtime digest matched the recorded index. Requalify before changing versions.
