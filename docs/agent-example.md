# Verify one private preview with Claude Code or Codex

A reviewer wants to know whether the API and worker run the same change.
Use a disposable controller and synthetic data. This example asks for a
signed staging review and stops there. It grants no approval or promotion.

## Prepare the controller

Follow the [BuildKit setup](railpack.md#first-run-on-a-disposable-linux-host)
including the service environment. This example has a Dockerfile and skips
Railpack. Clone the reviewed version as the service operator.

```sh
sudo git clone --depth 1 --branch v0.9.0 https://github.com/dengel-dev/kaien.git /srv/reviewed
sudo git -C /srv/reviewed switch -c main
sudo git -C /srv/reviewed rev-parse HEAD
```

Expect `1488aea3b35c6ba3f6d35236a067f6faae5a3805`. Adjust an existing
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

Kaien 0.9.0 uses SSE with a bearer-authenticated message endpoint. Its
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
  "expected_commit": "1488aea3b35c6ba3f6d35236a067f6faae5a3805",
  "source": "garden"
}
```

In the December 17 run the controller built the [example](../examples/preview/),
checked the running image, called `/version` and sent a synthetic job to
`/jobs`. These fields came back from MCP.

```json
{
  "checks": {
    "route": "passed",
    "runtime": "passed",
    "worker": "passed"
  },
  "commit": "1488aea3b35c6ba3f6d35236a067f6faae5a3805",
  "image_digest": "sha256:fc1d0d5a190b884a862a1425dd778e10eb89f827586bf9ab96519e3115431590",
  "status": "requested"
}
```

Images can differ on rebuild. Compare against your own request. A second
identity reviews the signed evidence, baseline and expiry. A blocked or
incomplete response cannot advance. See [review and recovery](previews.md).

Claude Code 2.1.340 reported Connected. Codex CLI 0.172.0 listed 45 tools,
including `kaien_preview_prepare`, through its app server. We invoked the
tool directly through the adapter. Neither client ran a paid model session.
