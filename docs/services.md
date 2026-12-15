# Managed services

Kaien can run PostgreSQL 16 and Valkey 8 alongside a local Git or image
application on one Linux node. It needs the Docker CLI and the local Docker
daemon at /var/run/docker.sock. Use a current, tested patch tag for each
official Alpine image. Select the numeric version explicitly. Floating tags,
other major releases and arbitrary images are rejected during provisioning.

A registration records a name and a template. It starts no container and
claims no disk until you run provision. Older registrations remain unchanged,
including Redis, which is a separate template. Use names with 1 to 63
letters, digits, underscores, periods or hyphens.

## Start and bind

Set PG_VERSION to an exact 16.x release and VALKEY_VERSION to an exact
8.x.y release. The app named api must already be registered.

```bash
kaien services create "postgres:$PG_VERSION" database
kaien services create "valkey:$VALKEY_VERSION" cache
kaien services provision database
kaien services provision cache
kaien services attach database api
kaien services attach cache api
kaien apps deploy api
kaien apps deployments api
kaien services runtime database
kaien services health cache
```

Kaien creates a private Docker bridge and named volume per service, with
no host port. At app startup it checks the service and injects DATABASE_URL
or REDIS_URL. A key already set by an operator blocks attachment. Detaching
disconnects the running app from the private service network. Redeploy after
changing bindings so the container receives its new environment.

An attached app receives read and write access to the entire database.
Use a separate service per trust boundary. Docker administrators and processes
with Docker socket access can inspect container credentials. Kaien encrypts
credentials in SQLite and omits connection strings from service responses.
The Valkey app user cannot run administrative or dangerous commands. A
separate Valkey account can create a snapshot. Valkey SAVE pauses writes,
so schedule backups for a quiet period and measure the pause with your data.

## Back up and recover

```bash
kaien services backup database
kaien services runtime database
kaien services restore database "$BACKUP_ID"
kaien services list
```

Use backup_id from the backup result. A restore verifies the full archive
before it creates a fresh service, then verifies each record again during
load. It returns restored_service_id. Find the new name in services list,
attach it to a test app, deploy, and verify application reads and writes.
The original service stays available. A failed restore cannot be attached.

For cutover, pause writes and take a final backup before restoring. Detach
the original, attach the verified replacement and redeploy. Verify reads
before resuming writes. To revert before new writes, reverse the bindings
and redeploy. Switching back after new writes requires reconciling changes.
A deployment rollback alone never restores database contents.

Service archives live under service-backups in the configured data directory.
The controller keeps the 14 latest successful backups per service, including
manual runs. Each uses authenticated AES-256-GCM records bound to its service,
backup ID and position. Save the original instance encryption key securely.
It is required to restore the archives. Individual archives also require
the corresponding service registration and backup catalogue.

Install the [controller backup timer](backups.md) and its updated scripts.
Its backup job calls the local Kaien CLI for running managed databases and
packages the latest verified archive for each service with the matching
SQLite snapshot. For a stopped service it uses the most recent archive.
Take a final backup before stopping a service. Missing snapshots fail the
job and use the timer's existing failure alert. Configure KAIEN_BACKUP_REMOTE
for independent storage and retain the GPG passphrase separately. Local
copies alone do not survive a lost host. Backups cover each engine separately.
Pause writes for an application-consistent snapshot across services.

On a clean host, first recover the controller configuration, database and
service-backups directory together. Run services restore for each source
and switch bindings after testing. Provisioning refuses to replace an
initialized but missing volume with an empty database. The timer's archive
drill checks the outer encryption, database integrity and archive headers.
Prove actual recovery by reading and writing data in restored services.

## Maintenance

- To rotate credentials, detach every binding, run
  `kaien services rotate database --yes`, reattach and redeploy.
- To test a newer patch in the same major line, detach all apps, then run
  `kaien services upgrade database "$NEW_PG_VERSION"`. Kaien takes a backup
  and restores to a separate service. Test before switching. Major upgrades
  require a separate migration.
- To remove the container and keep its volume and registration, detach all
  apps and run `kaien services deprovision database --yes`. Run provision
  again to use the retained data. The delete command only removes unmanaged
  registrations. There is no automatic volume deletion.
- Retry provision after an interrupted pull. Operations serialize per
  service on one controller. A timed-out client can inspect services runtime
  to check the outcome before retrying.

## Acceptance

Run scripts/test-managed-services.sh on a disposable Linux node with Python
3, Docker, Kaien and a local test CLI token supplied as KAIEN_CLI_TOKEN.
Set KAIEN_TEST_DISPOSABLE=1 and set KAIEN_TEST_POSTGRES and KAIEN_TEST_VALKEY
to the selected test versions. Enable KAIEN_TEST_BACKUP=1 to run the controller
backup scripts. Set KAIEN_TEST_POSTGRES_UPGRADE and KAIEN_TEST_VALKEY_UPGRADE
for upgrade checks. The script deploys a synthetic app, checks access from
its network and an unrelated network, then verifies data after restore and
credential rotation. It leaves registered volumes for inspection. Dispose
of the test node when finished.

For an independent recovery drill, copy the portable backup and recover
the controller in a separate disposable environment with no source volumes.
Set KAIEN_TEST_RECOVER to the original test name printed by the first
run, then run the test script again with the restored controller's token.
It checks that no original volume exists, restores each snapshot into a new
volume, binds a new test app, and reads the records from its network.
