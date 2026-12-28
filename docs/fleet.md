# Fleet deployments

One kaien can drive containers on other hosts through an agent. This is *not* a cluster: there is no scheduler, no failover, and no consensus. Each agent runs what it is told on the host it runs on.

## Customer-owned node connected to Dengel

Run the regular Kaien controller on the customer host. It opens an outbound
HTTPS connection to Dengel and accepts signed deploy, rollback and status
commands for one enrolled local image app. Use this mode when Dengel builds
and signs the artifact. The separate fleet agent below is for a trusted
operator controlling several machines directly.

1. Register the app locally. Use `kaien apps status demo` to obtain its UUID.
   Configure its HTTP health check and environment locally.
2. Ask the Dengel operator for an invitation scoped to that UUID, the HTTPS
   origin and the independent Ed25519 public keys for commands and images.
   Verify the keys through a trusted channel. Run on the customer host

```bash
kaien connect dengel --app demo --endpoint "$DENGEL_ORIGIN" \
  --command-key "$COMMAND_PUBLIC_KEY" --artifact-key "$ARTIFACT_PUBLIC_KEY"
```

3. Enter the one-time token at the prompt. For automation use `--token-file`
   with a mode 0600 file and remove it after enrollment. For a private CA
   supply `--ca /path/to/ca.pem`.
4. Compare the displayed public key, app and node IDs with the pending
   enrollment in Dengel and approve only the matching node. A running
   controller notices enrollment within five seconds. No inbound management
   port, SSH credential or Docker socket is shared with Dengel.
5. To disconnect, run `kaien connect disconnect` and revoke the node on
   Dengel. This stops further dispatch. Operations already started may finish.

The controller stores public connection details in `dengel-node.json` inside
its data directory. Its private identity is the local `receipt.key`. A changed
key requires re-enrollment. Keep that key private and back it up separately.

### Verify a connected release

Run `kaien connect status`, open Settings on the web, press **7** in the
TUI or call `kaien_connection_status` with `{}` over MCP. The connection
state and the current verified release describe different things. A node
can be online before receiving its first release. Compare the operation,
commit, image and statement digests with the release in Dengel.

Upgrade the producer and node together. Pause dispatch, finish outstanding
operations, back up the state and identity, upgrade both sides and check
status before resuming. Old deployment receipts remain verifiable.
A 0.6 node requires v2 commands and emits v2 results. It rejects a v1 command
even if the signature is valid.

Each poll has a fresh nonce. Dengel signs the node, app, operation, nonce,
expiry and command contents. For deployment and rollback the node also
verifies the builder's independent Ed25519 signature over the exact UTF-8
artifact statement. The statement binds the Git commit, tree and directory,
source and plan hashes, builder and version, target platform, digest-pinned
image reference, Docker image ID and software inventory (SBOM) digest.
The builder must retain the statement and inventory for inspection. The node
checks the signed claims and the observed image ID. It does not regenerate
the inventory.

When the registry needs authentication, grant pull access to the exact
repository. Keep its private token file outside the checkout with mode 0600.

```toml
[registry_auth."registry.example.com/team/demo"]
username = "reader"
password_file = "/etc/kaien/demo.registry-token"
```

The node compares the runtime image ID before switching traffic. It probes
the candidate three times over six seconds before retiring the old containers.
A failed probe restores the preceding route when available. Dengel can also
request a signed rollback after a longer observation. The node returns a
signed result. Repeating the same operation returns its recorded outcome.
A conflicting or incomplete operation cannot verify.

## Agent

App deployments and agent jobs have separate permissions. For [remote jobs](agent-jobs.md#choose-one-remote-host), opt in on the enrolled host with `AGENT_JOB_SERVER_ID`. Check its signed host identity and the digest already present there. [Build-only host qualification](fleet-build-review.md) covers a separate image handoff trial.

Install `kaien-agent` on the remote host and give it a token of at least 32 characters:

```bash
export AGENT_TOKEN="$(openssl rand -hex 32)"
export AGENT_RECEIPT_KEY=/var/lib/kaien-agent/receipt.key
kaien-agent --public-key
kaien-agent
```

It binds `127.0.0.1:7700` by default and **refuses to start** unencrypted on any other interface — it receives decrypted application secrets and can remove containers, so plaintext across a network is not an option it offers.

Run the public-key command as the agent service user and verify the
displayed Ed25519 key through a trusted channel. Protect the generated key
file and keep its location stable during upgrades. The agent and controller
must both support signed deployments before starting a new release.

### Over a private network

Bind both the agent and its ephemeral application ports to the private mesh
address. The controller must be able to reach both port 7700 and the published
application ports; tunnelling only 7700 is not sufficient for deployments.

```bash
export AGENT_BIND_ADDR=10.0.0.5
export AGENT_PUBLISH_ADDR=10.0.0.5
```

### Enable TLS or mTLS on the private network

```bash
export AGENT_BIND_ADDR=10.0.0.5
export AGENT_PUBLISH_ADDR=10.0.0.5
export AGENT_TLS_CERT=/etc/kaien-agent/cert.pem
export AGENT_TLS_KEY=/etc/kaien-agent/key.pem
export AGENT_TLS_CLIENT_CA=/etc/kaien-agent/client-ca.pem   # optional: require client certs
kaien-agent
```

With `AGENT_TLS_CLIENT_CA` set, a client must present a certificate signed by that CA. A stolen bearer token is then not enough to reach the Docker socket — which is the point of configuring it.

`AGENT_PUBLISH_ADDR` may not be `0.0.0.0` or `::`: doing so would expose each
container directly on every interface and bypass the controller's HTTPS proxy.

On the control node:

```bash
export KAIEN_AGENT_CA=/etc/kaien/agent-ca.pem
export KAIEN_AGENT_CLIENT_CERT=/etc/kaien/client.pem
export KAIEN_AGENT_CLIENT_KEY=/etc/kaien/client.key       # PKCS#8
```

Certificate verification cannot be disabled.

## Registering and targeting

```bash
kaien server add frankfurt-1 https://10.0.0.5:7700  # enter the token at the prompt
kaien server trust frankfurt-1 "$AGENT_PUBLIC_KEY"
kaien server list
```

Register an image app and choose the agent in the Web form. For CLI or TUI,
set `server_id` in the [JSON registration manifest](interfaces.md) to the UUID
from `kaien server list`. Remote agents support image deployments only.

Before changing a key, run `kaien server revoke-trust frankfurt-1` on
the controller and confirm the new public key separately. Unpinned
deployments and rollbacks without a trusted previous observing agent fail
closed. Keep the prior image available in Docker for immutable rollback.

## Fleet visibility (0.15)

Open Servers in the panel or run `kaien server fleet`. The inventory includes
both the local controller and enrolled agents. Each row has an explicit host
identity, last successful contact, agent version and last observation time.

New agents answer a fresh controller nonce with a signed observation using
their existing receipt key. The controller checks the enrolled server ID,
nonce, signature and pinned key before accepting host metrics. Older agents
can still report authenticated health and version. Unpinned agents can report
contact and version, but capacity is unavailable until their key is trusted.
A mismatched key is a failed identity check. Duplicate agent URLs and signing
keys are rejected during enrollment.

CPU utilization is sampled over an interval. Memory uses Linux MemAvailable,
disk measures the root filesystem and container count measures all running
Docker containers on the observed host. Unavailable measurements are shown
as unavailable, including hosts without Linux metrics or a reachable Docker
daemon. A genuine zero is a valid measurement. Samples older than three
minutes, or from disconnected or no-longer-trusted hosts, are marked stale.
The last measured value remains visible for diagnosis.

Application counts reflect controller records for each explicit target. The
local sleep gate distinguishes running, sleeping and transitional apps without
waking them. Configured memory limits are the sum of replica limits and do
not measure actual allocation. Unbounded apps are counted separately. Local
jobs, schedules and workers are counted from controller state. Remote job
execution is a separate follow-up.

## Planned maintenance and deliberate recovery

Maintenance prevents new app registrations and deployment attempts on an
explicit enrolled server. Existing applications keep serving until stopped,
and an already running deployment can finish. Review the fleet and wait for
any builds or deploys to settle before draining.

```bash
kaien server fleet
kaien server maintenance frankfurt-1 --enabled true --yes
kaien apps status demo
kaien apps receipts demo
```

To recover an existing app, select a different verified enrolled agent. This
operation supports a single-replica image app with no host volumes or managed
service bindings. Verify the app's external data ownership and any required
backup or restore independently. A recovered image alone does not restore data.

For planned maintenance, stop the app explicitly and confirm all its former
containers have been removed from the source. Check for older orphaned
containers on the host using the exact app UUID and Kaien labels. For an
unavailable host, power it off or otherwise externally fence it against running
the workload or writing to its external services. Loss of contact alone is
insufficient. Record the source identity, actual fencing action and evidence.
Keep the source fenced when it returns until its runtime state is reconciled.

```bash
kaien apps stop demo                 # when the source is reachable
kaien apps recover-plan demo frankfurt-2
```

The review shows the source and destination UUIDs and pinned signing keys,
application domain, current signed deployment receipt, and exact Docker image ID.
Compare the review with the known serving release. Ensure the reviewed image ID
is available on the destination Docker host before applying. Pull an immutable
registry reference or transfer a retained image with `docker save` and
`docker load`, then compare the destination `docker image inspect` ID to the
reviewed digest. A mutable tag or a different platform image is insufficient.

```bash
kaien apps recover-apply demo PLAN_ID --fence-evidence 'Reviewed source shutdown or container-removal evidence' --yes
kaien apps status demo
kaien apps deploy demo
kaien apps receipts demo
kaien apps verify-receipt demo NEW_RECEIPT_ID
```

Apply challenges the destination agent with a fresh signed nonce. A reachable
source agent must also sign that no managed containers for the exact app remain.
If the source cannot be reached, the recovery record explicitly records the
operator's external fencing assertion. A stale plan, changed pin or application
configuration, or an active remaining container blocks recovery.

A successful apply durably records the review and fencing evidence, changes the
explicit target to the selected host, removes the old route, and leaves the app
stopped with automatic updates disabled. Repeating the same applied plan does
not move or stop the app again. Submit a separate manual deployment from the
reviewed image, confirm its destination receipt and HTTPS route, and verify any
external data and write ownership. If startup fails, investigate on the chosen
host. To return to the original host, perform a new reviewed recovery in the
opposite direction after verifying and fencing the current owner. Never restore
an old writer while the replacement can still write.

```bash
kaien server maintenance frankfurt-1 --enabled false --yes
```

Disable maintenance when the operator has reconciled the host and it is ready
for new deployments. No app is moved back automatically.

## Scope

The agent will only stop, remove, or stream logs from containers labelled `kaien.managed=true`. Treat the token as highly privileged. It can start containers and access managed logs.

`AGENT_ALLOW_UNMANAGED_CONTAINERS=true` removes that boundary. It is announced in the startup line so an instance running that way is visible in the logs.

## Limits

Remote deploys use the dedicated `kaien-agent` Docker bridge with app-name DNS aliases for managed apps on the same host. After the old revision drains, its replacement owns the alias. Containers on the default Docker bridge gain this alias on their next deployment. Kaien publishes each app with a Docker-assigned port on the configured private address. The agent does not apply host bind mounts or provision services on behalf of the controller.

The control node routes public traffic to the remote host's address. If the control node is down, existing containers keep running but nothing routes to them. On restart or `kaien routes reload`, the controller restores remote routes only after the pinned agent signs a fresh observation matching the current successful receipt, image, container and published port, and the listener is reachable. Both sides must support this observation.
