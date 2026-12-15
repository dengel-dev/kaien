---
name: kaien-rollback
description: How to rollback an application deployment using Kaien
---

# Rolling Back with Kaien

If a deployment fails or introduces critical issues, you can rollback the application to its previously successful state.

## Mechanism

Kaien redeploys the previous successful image. For new local releases it
uses the retained image ID recorded in the receipt. Older and remote
deployments can depend on a tag that may have moved. Check the outcome
and the image digest before treating the rollback as verified.

## Using MCP Tools

If you are an AI assistant connected to Kaien's MCP server, you can trigger a rollback directly using the `kaien_rollback` tool:

```json
{
  "name": "kaien_rollback",
  "arguments": {
    "app_name": "my-app"
  }
}
```

Use an agent credential with the `rollback` capability.
