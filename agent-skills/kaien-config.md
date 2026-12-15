---
name: kaien-config
description: How to configure apps in Kaien using kaien.yaml
---

# Kaien Configuration (kaien.yaml)

Kaien uses a declarative `kaien.yaml` file to configure applications. This file should be placed at the root of the application repository.

## Format

```yaml
# kaien.yaml
name: "my-app"
server: "frankfurt-1"              # server name, resolved by controller (optional for local deployment)
domain: "app.mydomain.com"
port: 3000
auto_deploy: true                  # Whether to auto-deploy on push

source:
  type: "image"
  image: "ghcr.io/my-org/my-app"
  tag: "latest"

env:
  - NEXT_PUBLIC_API_URL=https://api.mydomain.com
  - NODE_ENV=production
```

## Source Types

Kaien supports different source types for deployment. Currently, `image` is fully supported:

- `image`: Deploys from a pre-built Docker image.
  - `image`: The image repository name.
  - `tag`: The image tag to deploy.
  - `registry`: (Optional) The registry URL.

## Environment Variables

Environment variables are defined as a list of strings in the `KEY=VALUE` format under the `env` array. These will be securely passed to the container at runtime.

## CLI Commands

You can validate a `kaien.yaml` file by running `kaien apps validate` in the directory containing the file.
