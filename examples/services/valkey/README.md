# Valkey managed service

Valkey 8.1.13 is released under the permissive
[BSD-3-Clause license](https://github.com/valkey-io/valkey).
See [Valkey 8.1 release information](https://valkey.io/download/8.1/)
and the [upstream image](https://hub.docker.com/r/valkey/valkey).
The upstream Docker Registry manifest HEAD request for
`docker.io/valkey/valkey:8.1.13-alpine` returned OCI image index digest
`sha256:bed06242130285d540e3ab29a3a4128b72a05aeef0753d89320d5c1bd9a3998f`
on 2026-12-21. The current managed provisioner uses the exact version tag
and does not enforce that index digest at runtime.

On a supported Linux node with Kaien running and an app named api registered,
choose unique service and app names. Review [managed services](../../../docs/services.md)
and confirm the plan before provisioning.

```sh
kaien services create valkey:8.1.13 cache
kaien services provision cache
kaien services attach cache api
kaien apps deploy api
kaien services runtime cache
kaien services health cache
```

Kaien provisions a private Docker bridge and named persistent volume with no
host port. An app receives its generated connection URL through REDIS_URL.
Verify authenticated reads and writes from the app and confirm unrelated
containers cannot reach the service. The app account cannot run dangerous
or administrative commands. Resource values in the catalog are planning
guidance, not limits enforced by managed service provisioning.

Take a backup during a quiet period because the documented Valkey snapshot
uses SAVE, which pauses writes. Test restore into a fresh service and verify
persisted records before qualifying recovery. Before teardown, pause writes
and take a final backup. Detach every app, redeploy apps as needed, and
deprovision the service to retain its data volume and registration.

```sh
kaien services backup cache
kaien services detach cache api
kaien apps deploy api
kaien services deprovision cache --yes
```

The selected version passed the [disposable Linux qualification](../../../templates/evidence/managed-services-2026-12-21.md),
including authenticated access, recovery and credential rotation. The observed
runtime digest matched the recorded index. Requalify before changing versions.
