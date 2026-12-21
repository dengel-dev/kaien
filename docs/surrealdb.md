# Self-hosted SurrealDB

This customer-operated, single-node Community recipe passed the
[Linux amd64 qualification](../templates/evidence/surrealdb-4.1.2.md).
Run the upstream image directly and manage the database on your own host.

SurrealDB is source-available under the Business Source License. Review the
[license](https://surrealdb.com/license) and
[upstream FAQ](https://support.surrealdb.com/en/articles/11541883-frequently-asked-questions).
The upstream FAQ says running SurrealDB as a database service for third
parties who create and manage their own schemas or tables requires a
commercial license. Obtain appropriate advice for your use.

## Prepare and start

Use a customer-controlled Docker host. Choose unused container and volume names
and a free loopback port. The following example uses a private directory outside
the checkout. Keep shell tracing off. Generate credentials once and retain them
in your approved secret store for restarts and recovery.

```sh
umask 077
mkdir -p "$HOME/.local/share/surrealdb-private"
python3 - <<'PY'
import os, secrets
from pathlib import Path
p = Path.home() / ".local/share/surrealdb-private/credentials.env"
with p.open("x") as f:
    f.write("SURREAL_USER=root\nSURREAL_PASS=" + secrets.token_hex(32) + "\n")
PY
IMAGE='docker.io/surrealdb/surrealdb:v4.1.2@sha256:434464f9ec632a1ee250638f5b32e191b83f2636801918092aeaf33e5bc09e42'
CREDS="$HOME/.local/share/surrealdb-private/credentials.env"
docker run -d --name surrealdb-private --env-file "$CREDS" \
  --memory 1024m --cpus 1 --pids-limit 128 \
  --publish 127.0.0.1:8000:8000 \
  --mount type=volume,source=surrealdb-data,target=/data \
  "$IMAGE" start surrealkv:/data/database
```

Docker administrators can inspect container environment values. Restrict
Docker access and protect the credential file and volume. Never publish port
8000 on all interfaces. For application use, provision a scoped database user
and a private Docker network with explicit operator approval. Review network
membership before attachment. No public Kaien app route is created.

## Check

```sh
curl --fail --silent --show-error http://127.0.0.1:8000/health
```

Run an authenticated query with the CLI from the same pinned container. The
container's generated credentials are available to the CLI through its
environment.

```sh
printf 'RETURN 1;\n' | docker exec -i surrealdb-private /surreal sql --endpoint ws://127.0.0.1:8000
```

Confirm the query succeeds and returns 1. A health response alone does not
prove authentication.

## Backup and recovery

Use a protected directory with enough free space. Exports contain sensitive
data. Repeat for each namespace and database. Store encrypted copies separately
and test restoration to an isolated instance before relying on them.

```sh
umask 077
docker exec surrealdb-private /surreal export --endpoint http://127.0.0.1:8000 --namespace app --database main > "$HOME/.local/share/surrealdb-private/app-main.surql"
```

For recovery, first repeat the prepare and start steps with a fresh volume
(`surrealdb-restore-data`), container name (`surrealdb-restore`), loopback
host port 8001 and a distinct generated credentials file. Create the intended
empty namespace and database before importing.

```sh
printf 'DEFINE NAMESPACE app; USE NS app; DEFINE DATABASE main;\n' | docker exec -i surrealdb-restore /surreal sql --endpoint ws://127.0.0.1:8000
docker exec -i surrealdb-restore /surreal import --endpoint http://127.0.0.1:8000 --namespace app --database main /dev/stdin < "$HOME/.local/share/surrealdb-private/app-main.surql"
```

Verify record counts and application queries before switching any clients.
Use `docker stop surrealdb-private` for a clean shutdown. The named volume
survives. Retain the volume and credentials until retention and recovery
requirements have been reviewed.

## References

- [Tagged upstream source](https://github.com/surrealdb/surrealdb/tree/v4.1.2)
- [Docker image](https://hub.docker.com/r/surrealdb/surrealdb)
- [SurrealDB Cloud](https://surrealdb.com/cloud) for an upstream-managed database service
- [Docker guide](https://surrealdb.com/docs/running/docker)
- [Backups and recovery](https://surrealdb.com/docs/manage/self-hosted/backups-and-recovery)
- [Export and import](https://surrealdb.com/docs/operate/instances/import-and-export)

The v4.1.2 digest is the registry OCI index for linux/amd64 and linux/arm64,
retrieved from Docker Hub. Verify the digest and architecture before upgrades.

## Disposable acceptance

On an approved disposable Linux Docker host, run
`python3 scripts/accept-surrealdb.py`. It creates uniquely named containers and
volumes, tests authentication and persistence, exports and restores a fixture,
and removes its own resources. Docker access is privileged. Review the image
and host authorization before running.
