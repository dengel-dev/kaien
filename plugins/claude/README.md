# Kaien for Claude Code

Plan a deployment from a Git checkout, check a private preview against the reviewed
commit or investigate a failed release. The skill targets Kaien 0.10.0 on Linux.

## Install

```sh
claude plugin marketplace add dengel-dev/kaien#kaien-plugins
claude plugin install kaien@dengel-plugins
```

## Try it

Start a new session in your application repository. Ask the agent to do one of the following.

- Use Kaien to review this project offline. Identify the port, health check and missing settings. Stop before deployment.
- Check an existing private preview against my commit. Report the image, API revision and worker result. Leave staging unchanged.
- Investigate the last failed Kaien release. Explain the rollback risks before making any changes.

## Access and data

The plugin contains instructions only. It installs no server, hook or executable
and sends nothing on its own. Your coding client can process project files and
tool output in the model context. Without tools the agent can propose a plan
from those files. For live checks, configure a trusted [Kaien CLI or MCP connection](https://github.com/dengel-dev/kaien/blob/main/docs/agents.md)
separately. No Dengel account is required for self-hosting.

With your permission, the agent can run Kaien commands, query your controller
and fetch a preview over HTTPS. Deployment can send a repository URL, revision
and app configuration to your server, which may contact Git hosts and image
registries. Keep credentials outside the checkout. Review the target and
changes before authorizing a preview, deployment or rollback. Rolling back an
image does not undo a database migration.

## Testing and troubleshooting

No account or live service is needed to test the skill. In a scratch
project, put `FROM nginx:alpine` and `EXPOSE 80` on separate lines in a
Dockerfile. Ask for an offline review with no commands or network calls.
Expect port 80, questions about the domain and health check, and no claim
of a live deployment. If the skill is missing, check `claude plugin list`
and restart the session. If the controller is unreachable, keep the plan
local and check your connection before retrying.

[Privacy](https://github.com/dengel-dev/kaien/blob/kaien-plugins/PRIVACY.md) | [Source](https://git.dengel.dev/dengel/kaien) | [Support](https://github.com/dengel-dev/kaien/issues) | [License](LICENSE)
