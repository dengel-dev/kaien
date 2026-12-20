# Kaien MCP adapter

Connect a stdio MCP client to the private MCP server included in Kaien 0.14.0.
Use Python 3.11 or newer on Linux or macOS. You need a configured Kaien
controller, a verified SSH connection and a separate scoped token for each client.

Follow the [workstation instructions](https://github.com/dengel-dev/kaien/blob/main/docs/agent-example.md#connect-from-a-workstation)
to copy the public listener certificate, save your agent token in a private
file (mode 0600), and forward local port 17800 to controller port 7800.
Keep the SSH tunnel open. Keep the token out of command lines and chats.

```sh
dir="$HOME/.config/kaien"
claude mcp add --scope local --transport stdio kaien -- uvx kaien-mcp@0.14.0 "$dir/mcp.pem" "$dir/claude.token"
codex mcp add kaien -- uvx kaien-mcp@0.14.0 "$dir/mcp.pem" "$dir/codex.token"
```

You can also install with `pipx install kaien-mcp==0.14.0` and replace
`uvx kaien-mcp@0.14.0` with `kaien-mcp`. The two arguments are file paths.
The adapter verifies the exact certificate before sending a bearer token.
It only connects to 127.0.0.1 and refuses foreign session endpoints.

[Kaien](https://kaien.dev/) · [Canonical source on Dengel](https://git.dengel.dev/dengel/kaien) · [GitHub mirror and issues](https://github.com/dengel-dev/kaien)

<!-- mcp-name: io.github.dengel-dev/kaien -->
