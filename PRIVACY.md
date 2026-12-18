# Privacy for the Kaien plugins

These Claude Code and Codex plugins contain instructions and metadata. They
include no analytics, hooks, background processes, bundled connectors or
publisher-hosted service. Installing or invoking the skill does not itself
send files, prompts, credentials or deployment results to Dengel. The plugin
publisher collects and retains none of that data through the skill.

## What happens when you use a coding client

Your client may read code, configuration and tool output and send context to
its model provider. A repository or log can contain personal data. Use a
sanitized checkout for testing. Keep credentials, raw logs and personal data
out of prompts. Your client settings and provider agreement govern processing
and retention. See [Anthropic](https://www.anthropic.com/legal/privacy)
and [OpenAI](https://openai.com/policies/privacy-policy/).

## Optional operations on your infrastructure

A local plan can be reviewed without a network connection to a controller.
If you authorize live work with a separately configured CLI or MCP server,
your client may send app names, source references, revisions and deployment
settings to your controller. It may make HTTPS requests to the target app.
Your server can contact Git providers and container registries and store
logs, images, approvals and receipts. You and your providers control access
and retention on those systems. Uninstalling the plugin does not erase
server records or client history.

## Hosting and support

Downloading the package or opening a public issue uses
[GitHub](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement).
Issues are public. Do not include secrets or identifying logs.
Optional Dengel services are covered by the [Dengel privacy policy](https://dengel.dev/legal/privacy).
For privacy questions contact NMA Venture Capital GmbH at info@nma.vc.
