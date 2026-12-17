# Operating kaien with agents

kaien is designed to be driven by an agent over MCP rather than by editing files
on the box or opening an SSH session. Provisioning, deploying and configuring an
app are all tools; the control plane is the MCP surface.

## Start with a private preview

Copy this into an agent already connected to an isolated staging controller.

> Set up Kaien for this project. Read https://kaien.dev/get-started.md and prepare a private preview of the reviewed commit. Stop for human review.

See the [offline preview skill](../agent-skills/kaien-preview.md).
Grant only `preview_inspect`, `preview_create`, `preview_verify` and
`promotion_request`. Give the agent the trusted source alias and the full
reviewed commit. It must stop if either differs from the preview result.
On 0.10.0, [inspect the repository](planning.md) with `kaien analyze .`
before selecting a build context. This local scan cannot establish which
commit a reviewer approved.
The wider deployment credentials below are unnecessary for previews.

## Setting up a deployment agent

```bash
kaien auth add-agent claude --can create_app,deploy,set_env
```

```
  Agent 'claude' registered.
  id:           agt_7c1f…
  capabilities: create_app, deploy, set_env

  Token — shown once, store it now:

      kaien_agent_9f2a…

  Only its hash is kept, so this cannot be displayed again.
  Restart kaien for the new agent to be accepted.
```

One key per agent, always. A shared key makes "agent X deployed this"
unfalsifiable, which makes it worthless in a receipt, and makes revocation
all-or-nothing.

Manage them with `kaien auth list-agents` and `kaien auth revoke-agent <name>`.
Both take effect on restart.

## Capabilities

| Capability | Grants |
|---|---|
| `read` | Apps, outcomes, receipts, variable names, fleet metrics, registrations, routes and managed architecture. Implied by every key. |
| `create_app` | Register a new app |
| `deploy` | Deploy an existing app |
| `deploy_dengel_repository` | Allow direct published Dengel Git main alongside `deploy_project` and `deploy`. |
| `deploy_repository` | Allow direct public GitHub selection alongside `deploy_project` and `deploy`. See [Git deployments](git-projects.md). |
| `deploy_project` | Access all approved checkout aliases and [project tools](mcp.md#project-deployments). Planning and applying also require `deploy` and the grants for each requested change. |
| `preview_inspect` | List sources and inspect or open permitted previews. |
| `preview_create` | Stage a configured preview source. |
| `preview_verify` | Recheck a preview and invalidate its pending approval. |
| `preview_destroy` | Discard an unprotected preview. |
| `promotion_request` | Request review of a verified staging revision. |
| `promotion_approve` | Review another actor's exact staging request. |
| `promotion_execute` | Switch approved staging traffic. Recovery also needs `rollback`. |
| `rollback` | Roll back to a previous deployment |
| `set_env` | Set or remove application environment variables |
| `lifecycle` | Stop and restart containers |
| `manage_services` | Register, provision, back up, restore and upgrade databases. Combining with `set_env` also grants the ability to bind any local app to a database. |

Grant the narrowest set that does the job. A CI agent usually wants `deploy`
and nothing else.

### Private staging

A coding agent can use `preview_inspect`, `preview_create`, `preview_verify`,
`preview_destroy` and `promotion_request` without `deploy`. Use a separate
identity for approval. Keys with approval or execution authority can see
other agents' preview records when granted inspection. Keep release roles
off ordinary coding keys. The existing `rollback` grant also authorizes
application rollback, so reserve staging recovery for operators on the
isolated test controller. See [the workflow](previews.md).

### There is no delete

Deleting an app is not a capability an agent can be granted. It is not defaulted
off — it does not exist in the vocabulary, so no configuration file can express
it and no future edit can quietly enable it.

Every other operation is recoverable: a bad deploy rolls back, a wrong
environment variable is set again, a stopped app restarts. Deletion is not, and
an agent acting on an ambiguous instruction should not be one mistake away from
it. Remove an app through the admin UI or the HTTP API, deliberately.

`kaien auth add-agent x --can delete` fails and says so, rather than silently
dropping the request — otherwise you would believe you had granted it.

## Provisioning, end to end

What "provision this and it's done" looks like as tool calls:

1. `kaien_create_app` — name, domain, git URL, branch, port
2. `kaien_set_env` — once per variable
3. `kaien_deploy` — returns the [signed receipt](receipts.md) for what went live

No file editing, no SSH.

`kaien_create_app` refuses a name or domain that is already taken. Two apps on
one domain means the proxy serves whichever registered last, silently — better
to fail at the point of asking.

`kaien_set_env` does not echo the value back. An agent transcript is not a place
to reproduce a secret that was just stored.

## Reaching it safely

The MCP server binds `127.0.0.1:7800` by default. To reach it from a workstation
over a private network:

```toml
# kaien.toml
# Bind to the private mesh address, never 0.0.0.0.
```

```bash
KAIEN_MCP_BIND_ADDR=10.0.0.5 systemctl restart kaien
```

Requests are checked before any handler runs:

- **`Host` must be a name or private address this server answers to.** That is
  what defeats DNS rebinding, where an attacker's page resolves their domain to
  your server and drives your browser. Private literals are accepted, so
  connecting to the mesh IP works; public addresses still need to be in
  `domain` or `admin_aliases`.
- **Cross-origin requests are refused.** Programmatic clients send no `Origin`;
  anything that does and is not ours is a browser being used against you.

Do not put port 7800 on a public interface. The design assumes a private
network — a mesh, a VPN, or an SSH tunnel — and the checks above are defence in
depth rather than a substitute for that.

## Requiring client certificates (mTLS)

By default, MCP is server-only TLS: the certificate proves the listener's
identity, and each agent's bearer token proves the caller's. That's the
weaker of the two proofs — a stolen token is enough to authenticate, from
anywhere the socket is reachable.

Set `KAIEN_MCP_CLIENT_CA` to a PEM file of trusted client CA certificates to
require a client certificate signed by that CA before a handshake completes
at all. A stolen token alone is no longer sufficient.

```bash
# One CA, one certificate per agent — mirrors the token model: revoke a
# client certificate individually rather than rotating a shared CA.
openssl genrsa -out ca.key 4096
openssl req -x509 -new -key ca.key -sha256 -days 3650 -out client-ca.pem \
  -subj "/CN=kaien MCP client CA"

openssl genrsa -out claude.key 2048
openssl req -new -key claude.key -subj "/CN=claude" -out claude.csr
openssl x509 -req -in claude.csr -CA client-ca.pem -CAkey ca.key \
  -CAcreateserial -out claude.crt -days 825 -sha256
```

```bash
KAIEN_MCP_CLIENT_CA=/etc/kaien/client-ca.pem systemctl restart kaien
```

The agent then presents `claude.crt`/`claude.key` as its client certificate
in addition to its bearer token — both are checked; neither alone is enough.

Unset (the default), MCP's behaviour is exactly what it was before this
existed. This is additive, not a replacement for per-agent tokens.

## Attribution

A signed receipt for a local agent deploy or restart names the agent.
Rollback receipts record the source and target deployment IDs. Remote
deployments currently have no local receipt.

```json
{
  "trigger": { "type": "Agent", "agent_id": "agt_7c1f…", "agent_name": "claude" },
  "commit": "9c1f0a4e…",
  "image_digest": "sha256:1a2b…",
  "deployed_at": "2026-08-22T09:14:02Z",
  "signature": "3d5a…"
}
```

That is the point of one key per agent: with a shared key, the name in that field
would be a guess. Read the limits of what a receipt proves in
[receipts.md](receipts.md) before relying on it as evidence — the signing key
lives on the same host that issues them.
