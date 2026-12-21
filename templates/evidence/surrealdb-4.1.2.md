# SurrealDB Community 4.1.2 qualification

Date: 2026-12-21 (UTC)

Environment: disposable OVH Debian 12.15 x86_64 Docker host.
Upstream OCI index:
`docker.io/surrealdb/surrealdb:v4.1.2@sha256:434464f9ec632a1ee250638f5b32e191b83f2636801918092aeaf33e5bc09e42`.
The running image reported version 4.1.2, amd64, and local image ID
`sha256:b288db78dbacdbd6b0fd2dd26ae92966104d253a519de8bf3bdf1e3273c6f66d`.

Reproduce on an isolated Linux Docker host with
`python3 scripts/accept-surrealdb.py`.
Script SHA-256:
`9703444f1d6258e97493040f7b89ef4ee0b57e98e48d78a34e04dac757360865`.

Observed:
- Health and authenticated HTTP and pinned CLI queries passed with generated credentials and a loopback-only port.
- Unauthenticated fixture query rejected.
- Fixture record persisted after container stop and start.
- Export and import into a separate instance with a fresh volume and distinct
  root credentials succeeded, and the expected record was readable.
- Test containers and volumes were removed and their absence verified.

The upstream index also advertises arm64. This run qualified amd64 only.
It qualifies the operator-run Docker recipe. Kaien-managed database
provisioning and third-party managed database service are outside this recipe.
