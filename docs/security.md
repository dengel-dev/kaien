# Security

kaien terminates TLS, stores application secrets, and drives a Docker daemon. A weakness in it is a weakness in everything it hosts. This document describes what it defends against, what it does not, and how to operate it safely.

To report a vulnerability, see [SECURITY.md](../SECURITY.md). Please do not open a public issue.

See [release audit checks](release-audit.md) to reproduce controller and agent regressions on a disposable host.

## Threat model

**Assumed trusted.** Root on the host, the Docker daemon, and anyone who can read `kaien.toml`. Reading that file yields the encryption key, so it is equivalent to full compromise — this is why it is `0600` in a `0700` directory.

**Defended against.** Unauthenticated access to the admin API and MCP surface; credential recovery from logs; cross-site and DNS-rebinding attacks from a victim's browser; a stolen fleet-agent token being used against containers kaien does not manage; hostile `Host` headers reaching another domain's upstream.

**Not defended against.** A compromised container escaping Docker's isolation; a malicious image; anyone with root on the host. kaien does not sandbox the applications it runs.

## Bindings

Only ports 80 and 443 are public by default. The admin API, the proxy's internal listener, and the MCP server all bind loopback and are reached through the proxy or a tunnel.

Overriding `KAIEN_ADMIN_BIND_ADDR` publishes the admin API directly, bypassing the proxy — including the `X-Forwarded-For` handling that makes login rate limiting work. Don't, unless you know precisely why.

## Authentication

**Sessions.** Password login yields a 24-hour session token, delivered as an `HttpOnly; Secure; SameSite=Strict` cookie. Restarting kaien drops all sessions.

**Passwords** are Argon2. The stored hash is *not* a credential: presenting it authenticates nothing.

**CLI.** The local CLI presents `cli_token`, a credential distinct from the password so it can be rotated independently. Compared in constant time; an unset token authenticates nobody.

**Rate limiting.** Failed logins back off exponentially, capped at 60 seconds, keyed on the real client address — the proxy strips any client-supplied `X-Forwarded-For` and re-sets it, and the admin API believes the header only from loopback. Backoff rather than lockout is deliberate: a hard lockout on a shared bucket lets anyone deny admin access with a handful of wrong passwords.

## Transport

The proxy reads the requested hostname (SNI) during the HTTPS handshake.
For a matching hostname it installs only that host's certificate, private key
and intermediate chain. If the client cannot use that key type, the handshake
fails. Connections without SNI and unknown names receive the configured
fallback chain from `default.crt` and `default.key`.

`X-Forwarded-Proto: https` suppresses the HTTPS redirect, so it is believed only from `trusted_proxies`.

Host matching is exact after normalisation. Prefix matching would let `admin.example.com.attacker.test` reach `admin.example.com`'s upstream.

## MCP

The MCP surface can deploy, roll back, and set environment variables. It is protected by three things.

**Per-agent keys.** Each agent gets a random token whose SHA-256 digest, not the replayable token, is stored. Capabilities are granted per key and every mutation is attributed to that agent. Deletion is deliberately not a grantable capability.

**Current transport.** Kaien uses `rmcp` 3.13. The server still applies its own Host and Origin checks ahead of both MCP routes.

**Host and Origin validation.** `Host` must name something this server answers to — `domain`, an entry in `admin_aliases`, or loopback — and a cross-origin `Origin` is refused outright.

That second check defeats DNS rebinding generally. The attack does not need the key: an attacker's page resolves *their* domain to your server, and the victim's browser — already inside your perimeter — issues whatever their JavaScript composes. Same-origin policy does not object, because as far as the browser is concerned the request goes to the attacker's own origin. `Host` cannot be forged from a browser, so checking it is what breaks the attack.

## Fleet agent

The agent is a Docker control plane that receives decrypted application secrets. It:

* binds loopback by default, and **refuses to start** unencrypted on any other interface
* supports TLS, and mTLS when `AGENT_TLS_CLIENT_CA` is set — so a stolen token alone does not reach Docker
* requires a token of at least 32 characters, compared in constant time after exact `Bearer` parsing
* scopes stop, remove, and log streaming to containers labelled `kaien.managed=true`
* publishes application ports only on `AGENT_PUBLISH_ADDR`, which may not be a wildcard address

There is deliberately no option to disable certificate verification.

## Secrets at rest

| File | Mode | Contains |
|---|---|---|
| `kaien.toml` | `0600` | Encryption key, password hash, CLI token, MCP token hashes |
| `data_dir/` | `0700` | Everything below |
| `kaien.db` | `0600` | Encrypted environment variables and fleet-agent tokens |
| `certs/*.key` | `0600` | TLS private keys |
| `certs/acme_account.json` | `0600` | ACME account credentials |

Modes are applied at creation rather than `chmod`'d afterwards, so contents are never briefly world-readable.

Environment variables are AES-GCM encrypted under `encryption_key`. **That key is not recoverable.** Back it up, and never regenerate it on an instance with deployed apps.

## Rotation

```bash
ssh -t <host> 'kaien auth set-password'      # -t is required: the prompt reads /dev/tty
ssh -t <host> 'kaien auth rotate-cli-token'
sudo systemctl restart kaien                  # loads the change and drops sessions
```

Rotate an MCP credential by revoking and reissuing it, then restart:

```bash
kaien auth revoke-agent <name>
kaien auth add-agent <name> --can <capabilities>
```

## Logging

kaien does not log request headers. An earlier version logged every header at `info`, which wrote `Authorization`, `Cookie`, and webhook secrets into the journal on every request. If you are running a build from before that fix, treat your journal as containing credentials.

## Reporting

`SECURITY.md` has the contact address and expected response times. `.cargo/audit.toml` lists every suppressed advisory with a reason and an exit condition.

## Production checklist

Run `sudo kaien doctor --config /etc/kaien/kaien.toml` from the host running
the controller. It performs read-only configuration, file-mode and live
listener checks. Each check reports PASS, WARN or FAIL. Any failure exits
nonzero. A warning identifies a check requiring separate evidence.

- Confirm the admin hostname resolves publicly. Require a trusted certificate
  for that exact hostname, production ACME, a working HTTPS health endpoint,
  HTTP redirection, rejection of a hostname with an appended suffix and denial
  of anonymous application listings. Doctor probes the local proxy directly,
  independently of public DNS.
- Keep the plaintext admin and internal proxy listeners on loopback. The Linux
  check reads listening sockets in the current network namespace, including
  IPv6. Doctor also expects the default loopback MCP listener. Check firewall
  rules, tunnels, other network namespaces and fleet agents separately.
- Only allow actual upstream proxies in `trusted_proxies`. Inspect the service
  environment and remove the obsolete `TRUST_FORWARDED_FOR` setting. The proxy
  overwrites client-supplied forwarding information. Verify rate limiting
  through the complete public request path.
- Require unique admin credentials. Doctor checks for an Argon2id hash,
  an empty password, a CLI token and an encryption key. It cannot infer whether
  an operator reused a password or disclosed it elsewhere. Rotate credentials
  that were ever committed or shared.
- Require private directories (0700) and secret files (0600). Run the encrypted
  [backup drill](backups.md) and rehearse a restore on another host. Check the
  receipt signature against the expected signing key.
- Test app isolation on the intended hosts. Containers share the kernel and
  app bridge. A proxy route does not isolate a service from other containers.
  Access to Docker or host mounts can bypass application-level permissions.
- Exercise route reload under continuous traffic. The controller and proxy
  share a process, so a full restart can interrupt traffic. Use route reload
  for route changes and measure restart impact separately.

### Disposable Linux acceptance

Use a blank Linux VM with Docker and the Docker CLI, Git, curl, OpenSSL,
Python 3.9+, SQLite, GnuPG and gpg-agent. Pull `busybox:1.37` before an offline
Git exercise. The registry check needs `nginx:alpine` and registry access.
The VM must have ports 7800, 8080, 13900, 18080 and 18443 available.

```bash
scripts/test-install.sh
sudo python3 scripts/accept-linux.py /path/to/kaien --registry --backup
```

The harness starts a temporary controller, builds a synthetic Git application,
samples HTTPS while replacing a healthy version and failing an unhealthy one,
and compares the rollback image ID with the signed receipt. It exercises route
reload and controller restart. It also checks that a failed registry pull for a
mutable tag cannot silently reuse a cached image and that explicit local images
work without a registry. The backup mode restores the controller under
a new data directory at the original path. These checks use a local test
certificate. Public ACME, host reboot and remote service recovery require
separate evidence. Dispose of the VM afterward.
