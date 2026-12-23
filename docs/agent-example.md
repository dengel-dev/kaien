# Verify one private preview with Claude Code or Codex

A reviewer wants to know whether the API and worker run the same change.
Use a disposable controller and synthetic data. This example asks for a
signed staging review and stops there. It grants no approval or promotion.

For the latest guided setup, start with [Your first private preview](first-preview.md). The following walkthrough and evidence use Kaien 0.10.0.

## Prepare the controller

Follow the [BuildKit setup](railpack.md#first-run-on-a-disposable-linux-host)
including the service environment. This example has a Dockerfile and skips
Railpack. Clone the reviewed version as the service operator.

```sh
sudo git clone --depth 1 --branch v0.10.0 https://github.com/dengel-dev/kaien.git /srv/reviewed
sudo git -C /srv/reviewed switch -c main
sudo git -C /srv/reviewed rev-parse HEAD
```

Expect `928903cfb08be6e9a17cbb3c6fc0e1bcd947a021`. Adjust an existing
checkout only after reviewing its contents. Add to `/etc/kaien/kaien.toml`

```toml
[preview_sources.garden]
repository = "/srv/reviewed"
subdirectory = "examples/preview"
branch = "main"
migration = "none"
ttl_seconds = 1800
preview_first = false
```

Create a separate credential for each client you use. Keep the two tokens
private. The original read-only agent cannot prepare previews.

```sh
cd /
caps=preview_inspect,preview_create,preview_verify,promotion_request
sudo kaien auth add-agent claude --can "$caps"
sudo kaien auth add-agent codex --can "$caps"
sudo systemctl restart kaien
```

## Connect from a workstation

Kaien 0.10.0 uses SSE with a bearer-authenticated message endpoint. Its
loopback MCP listener presents `default.crt`, even when the dashboard
has a public certificate. From a trusted checkout on the workstation,
replace `vps` with the SSH alias of the controller. Verify its SSH host key.
Copy only the public certificate and keep the tunnel running.

```sh
install -d -m 700 ~/.config/kaien
ssh vps 'sudo cat /var/lib/kaien/certs/default.crt' > ~/.config/kaien/mcp.pem
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:17800:127.0.0.1:7800 vps
```

In another Bash terminal, use Python 3.11+ and the checked-in
[stdio adapter](../scripts/preview-mcp.py). It pins that certificate and
refuses a session endpoint on another host. Run only the blocks you need.
Do not paste tokens into chat or put them in the project.

### Claude Code

```bash
dir="$HOME/.config/kaien"
(umask 077; read -rsp 'Claude token: ' key && printf '%s\n' "$key" > "$dir/claude.token")
claude mcp add --scope local --transport stdio kaien -- python3 "$PWD/scripts/preview-mcp.py" "$dir/mcp.pem" "$dir/claude.token"
claude mcp get kaien
```

### Codex

```bash
dir="$HOME/.config/kaien"
(umask 077; read -rsp 'Codex token: ' key && printf '%s\n' "$key" > "$dir/codex.token")
codex mcp add kaien -- python3 "$PWD/scripts/preview-mcp.py" "$dir/mcp.pem" "$dir/codex.token"
codex mcp get kaien
```

Codex registers this server in your user configuration. Use a protected
checkout. Remove the entry with `codex mcp remove kaien` or
`claude mcp remove kaien` when finished. Revoke each test credential with
`sudo kaien auth revoke-agent NAME` and restart the controller.

## The review

> Call kaien_preview_prepare once with the parameters below. Compare the
> returned commit to my exact SHA. Report the image digest, runtime match,
> API revision check and worker job result. Stop for a human reviewer.
> If evidence is incomplete or the branch moved, stop and explain why.

```json
{
  "expected_commit": "928903cfb08be6e9a17cbb3c6fc0e1bcd947a021",
  "source": "garden"
}
```

Allow the client to call only `kaien_preview_prepare` for this review.
Permission to run that tool lets it build and request review. A separate
identity must review the signed evidence, baseline and expiry. Stop on
incomplete evidence or a blocked response. See [review and recovery](previews.md).

## Session evidence

On December 17, 2026, two live model sessions used the [stdio adapter](../scripts/preview-mcp.py)
over SSH to Kaien 0.10.0 on a disposable local Debian 12.15 arm64 VM with Docker
20.10.24 and BuildKit 0.35.2. Each used its own agent token and called
`kaien_preview_prepare` once. Both reported the full commit above and the
same image digest, `sha256:4a816db87b8bb2ee3a3aa26487d7cdd55d07b77d4d3b9f02465514d5143ec8ed`.

| Client and evidence | Preview ID | Runtime | API revision | Worker job | Review |
| --- | --- | --- | --- | --- | --- |
| [Claude Code 2.1.340](media/agent-preview/claude.json) | `65d3ed6f-7d7c-4b54-91eb-c9b458a281ee` | passed | passed | passed | requested |
| [Codex CLI 0.172.0](media/agent-preview/codex.json) | `701475e5-20d4-4e4b-b7c3-eb74016bf37b` | passed | passed | passed | requested |

Kaien checked the running image, called `/version` and sent a synthetic
job to `/jobs`. The clients reported the results. We compared each MCP
result with `sudo kaien preview inspect ID` and inspected both running
containers. They used the signed image digest and published no host ports.
Inside the [example](../examples/preview/) containers we read the API's
`/version` and the worker's `/result/<verified_job>` directly. Both returned
the reviewed SHA and the worker returned `processed: true` for each distinct job.

Kaien can reuse a pending request. We ran `sudo kaien preview destroy ID --yes`
after each inspection and checked that `sudo kaien preview list` was empty
before continuing. BuildKit could reuse layers. Neither request had a
reviewer or a live staging release. Nobody approved or promoted either
preview. After revocation and restart both tokens returned HTTP 401.

### Repeating the client runs

We tested both registration commands in isolated client configurations.
The live sessions used session-only MCP settings with the same adapter,
certificate and token paths. With the registered servers, give each
client the review prompt and JSON above in a fresh session. Ask for the
preview ID, status and verified job ID too. Compare the returned digest with your own
running containers, since a rebuild can produce a different digest.

- Claude Code ran in print mode with `--tools "" --permission-mode dontAsk
  --allowedTools mcp__kaien__kaien_preview_prepare` and a dedicated
  `--strict-mcp-config --mcp-config` file.
- For Codex we restricted the server to the prepare tool and allowed
  that call for one invocation. In an interactive session confirm only
  that call. Check the tool result and receipt even if the command
  exits successfully. In the [earlier 0.9.0 tests](https://github.com/dengel-dev/kaien/blob/quickstart-0.9.0-preview-sessions/docs/agent-example.md#session-evidence),
  an unattended run exited **0** after its MCP call failed because
  the client could not prompt. With the server registered above, set
  `review` to the prompt and JSON, then run the equivalent command.

```sh
codex exec --ephemeral --sandbox read-only --disable shell_tool \
  -c 'mcp_servers.kaien.enabled_tools=["kaien_preview_prepare"]' \
  -c 'mcp_servers.kaien.tools.kaien_preview_prepare.approval_mode="approve"' \
  "${review:?Set review to the prompt and JSON above}"
```

### Verify the saved evidence

From the repository root with Python 3.11+ and the Python `cryptography`
package installed, run the [offline verifier](../scripts/verify-preview-evidence.py).

```sh
python3 scripts/verify-preview-evidence.py
```

Each JSON file contains selected client events and final answer excerpts,
the complete signed request from MCP, operator observations and cleanup
results. Tokens, account details and raw session logs are excluded. The
Ed25519 signatures cover the controller payloads only. The client excerpts
and operator checks are unsigned observations. The verifier checks their
consistency with the historical requests. These previews have been discarded.
