---
name: kaien-deploy
description: How to trigger and manage deployments using Kaien MCP or CLI
---

# Deploying with Kaien

Kaien provides a zero-downtime, blue-green deployment system powered by Pingora. You can deploy applications using either the CLI or the MCP server tools.

## New project or Git revision

1. Read [Git projects](../docs/git-projects.md) and list configured sources.
   Use `kaien deploy --source NAME --plan` or call `kaien_project_sources`
   and `kaien_project_plan`. Offer Dengel Git and GitHub. Ask for the host
   when a name is ambiguous. Use `provider` with `repository` or paste a
   public HTTPS URL. Direct access requires `deploy_dengel_repository`
   for published Dengel Git main or `deploy_repository` for GitHub. Never
   treat an approved proposal as evidence of publication. Compare the
   intended release with the exact commit before requesting approval.
2. Show the resolved commit, directory, builder, target, service changes and
   whether future publications or pushes trigger updates. Keep input values private.
3. Apply only the reviewed plan after explicit approval. MCP uses
   `kaien_project_apply` once with the plan ID. The CLI creates a new plan
   on each invocation, so compare the displayed revision before confirming.
4. Follow the returned job through `kaien_project_status` or the CLI.
   Check the served revision and the matching signed receipt. If the plan
   expires or the commit changes, review the new plan first.

For automatic updates choose a configured alias with `auto_deploy` enabled.
After Dengel publishes main, check `kaien_project_sources` for the expected
`publication.serving_commit` and verify `publication.receipt_id` with
`kaien_verify_receipt`. A candidate commit or a watching state alone is
insufficient. If review is required, ask for approval before applying again.

## Using the CLI

To deploy an application that has a `kaien.yaml` file in the current directory:

```bash
kaien apps deploy
```

To deploy a specific app by name (if configured in Kaien):

```bash
kaien apps deploy <app-name>
```

Deployments use the server assigned when registering the app.

## Using MCP Tools

If you are an AI assistant connected to Kaien's MCP server, you can trigger a deployment directly using the `kaien_deploy` tool:

```json
{
  "name": "kaien_deploy",
  "arguments": {
    "app_name": "my-app"
  }
}
```

Use an agent credential with the `deploy` capability. Check the returned
deployment ID against `kaien_deployments` and verify the corresponding
receipt using `kaien_verify_receipt` when available. Operators can stream
logs with `kaien apps logs <app-name>`.
