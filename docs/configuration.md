# Configuration

kaien reads `kaien.toml` from the working directory, falling back to `/etc/kaien/kaien.toml`. The systemd unit sets `WorkingDirectory=/etc/kaien`, so both resolve to the same file in a normal install.

> A `kaien.toml` in some other working directory **shadows** `/etc/kaien/kaien.toml`. If the CLI and the daemon disagree about configuration, that is usually why.

The file contains the encryption key, password hash, CLI token, and hashes of MCP agent tokens. It is written `0600` at creation. Do not commit it — `.gitignore` excludes `kaien.toml` by name.

## Reference

Use [preview sources](previews.md) for temporary staging on a dedicated
test node. A preview alias cannot reuse a project or Git source alias.


| Field | Type | Default | Meaning |
|---|---|---|---|
| `domain` | string | — | Hostname serving the admin UI. Also the first name certified. |
| `admin_aliases` | list | `[]` | Additional hostnames that serve the admin UI. |
| `admin_password_hash` | string | — | Argon2 hash. Change with `kaien auth set-password`, never by hand. |
| `guided_by_default` | bool | `true` on init | Start in Guided until a local view is chosen. Older files without this field use Developer. |
| `dengel_enabled` | bool | inherits `github_enabled` | Allow direct published Dengel Git main for operators and explicitly authorized agents. |
| `github_enabled` | bool | `true` | Allow direct public GitHub selection by operators and explicitly authorized agents. |
| `git_sources` | table | empty | [Git aliases](git-projects.md), optional runtime inputs, Dengel Git publication tracking and signed GitHub pushes. |
| `registry_auth` | table | empty | [Connected pulls](fleet.md) keyed by exact image repository. |
| `project_sources` | table | empty | [Named project checkouts](first-deployment.md#controller-projects) with an absolute `path` and optional external `env_file`. Restart to reload. |
| `cli_token` | string | generated | Credential the local CLI presents. Generated on first start if absent. |
| `encryption_key` | string | generated | 32-byte hex. **Decrypts every stored env var — losing or changing it makes them unrecoverable.** |
| `acme_email` | string | — | Contact address for the ACME account. |
| `acme_staging` | bool | `false` | Use Let's Encrypt staging. Certificates will not be trusted by browsers. |
| `cloudflare_api_token` | string? | unset | Scoped `Zone:DNS:Edit` token. Set it to use DNS-01 instead of HTTP-01. |
| `trusted_proxies` | list | `[]` | Peers whose `X-Forwarded-Proto` is believed. Empty means never. |
| `agents` | list | one read-only agent at init | Named MCP agents with token hashes and explicit capabilities. Tokens are shown once. |
| `mcp_read_key` | string | omitted | Legacy field. On startup its token is migrated to a hashed read-only agent and the field is removed. |
| `data_dir` | path | `/var/lib/kaien` | Database, certificates, repository checkouts. Created `0700`. |
| `docker_socket` | path | `/var/run/docker.sock` | Docker Engine socket. |
| `http_port` | int | `80` | Public HTTP. |
| `https_port` | int | `443` | Public HTTPS. |
| `admin_port` | int | `3900` | Admin API, loopback only. |

### `acme_staging`

Set this to `true` only while testing issuance. Staging certificates come from an untrusted root, so browsers reject them. A production instance left on staging will renew successfully and still serve certificates nobody trusts — a failure that looks like success in the logs.

### `cloudflare_api_token`

Setting it switches all issuance to DNS-01, which is the only method that works for domains proxied through Cloudflare. The cost is that kaien needs a token with write access to the zone. Scope it to `Zone:DNS:Edit` for the specific zones and nothing else.

### `trusted_proxies`

`X-Forwarded-Proto: https` suppresses kaien's HTTP-to-HTTPS redirect. Because any client can set that header, it is believed only from addresses listed here. Leave it empty unless something genuinely terminates TLS in front of kaien and connects over plaintext.

## Environment variables

Configuration lives in `kaien.toml`; these exist for deployment-time overrides.

| Variable | Default | Effect |
|---|---|---|
| `KAIEN_ADMIN_BIND_ADDR` | `127.0.0.1` | Admin API bind address. Changing it exposes the admin API directly. |
| `KAIEN_MCP_BIND_ADDR` | `127.0.0.1` | MCP server bind address. |
| `KAIEN_AGENT_CA` | unset | PEM bundle trusted when connecting to fleet agents. |
| `KAIEN_AGENT_CLIENT_CERT` / `KAIEN_AGENT_CLIENT_KEY` | unset | Client identity for agent mTLS. Set together. |

### Agent

Read by `kaien-agent` on a remote host, not by kaien itself.

| Variable | Default | Effect |
|---|---|---|
| `AGENT_TOKEN` | — | Required. Minimum 32 characters. |
| `AGENT_BIND_ADDR` | `127.0.0.1` | Bind address. |
| `AGENT_PUBLISH_ADDR` | same as bind | Interface for ephemeral application ports. Wildcard addresses are refused. |
| `AGENT_PORT` | `7700` | Port. |
| `AGENT_TLS_CERT` / `AGENT_TLS_KEY` | unset | Enable HTTPS. Required for any non-loopback bind. |
| `AGENT_TLS_CLIENT_CA` | unset | Require client certificates signed by this CA (mTLS). Requires both server certificate and key, even on loopback. |
| `AGENT_ALLOW_UNMANAGED_CONTAINERS` | `false` | Allow operating on containers kaien did not create. Announced at startup. |

The agent **refuses to start** if configured for plaintext on a non-loopback address. That is not a warning you can ignore; it exits.

## Changing configuration

Most fields can be edited directly followed by `systemctl restart kaien`. Two exceptions:

* **The password** — use `kaien auth set-password`. Editing the hash by hand is possible but easy to get wrong; re-running `kaien init` is *not* an option, because it regenerates `encryption_key` and makes every stored environment variable unrecoverable.
* **The CLI token** — use `kaien auth rotate-cli-token`.

Both rewrite exactly one field and leave everything else untouched.
