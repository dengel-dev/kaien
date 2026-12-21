# Kaien operator interfaces

CLI, TUI and Web use the same local operator API. MCP uses named agent
credentials. The app lifecycle operations use the same state and locks.

## Guided and Developer

New controllers start interactive deployments in Guided. Existing
configurations without `guided_by_default` start in Developer. Both views
use the same plan, permissions, service approvals, health checks and signed
receipts. A change to deployment settings needs a new review. Switching
views leaves the current draft or job in place. Kaien has no provider
price quote. Check costs before confirming.

- **Web** uses the Guided / Developer control and saves the choice in
  the browser profile. Review the destination, previous release and
  service changes. Open deployment history to inspect a failed check.
- **CLI and TUI** share a profile in `$XDG_CONFIG_HOME/kaien/view` or
  `$HOME/.config/kaien/view`. Run `kaien view` to choose. Press **v**
  at a CLI deployment prompt or **Tab** / **F2** in the TUI.
- **MCP** cards offer both views and remember the choice when the host
  allows local storage. With blocked storage the choice lasts within the
  card. Neither button executes a tool.

## Actions

| Workflow | CLI | TUI | Web | MCP |
|---|---|---|---|---|
| Follow [Dengel Git publications or GitHub pushes](git-projects.md#configure-a-source-once) | `deploy --source NAME` | **D**, then **s** | Select configured source | `kaien_project_plan` with `source` |
| [Prepare an exact review](previews.md#prepare-a-reviewed-commit) | `preview prepare ALIAS --commit SHA` | **P**, **g** | Previews, Prepare for review | `kaien_preview_prepare` |
| [Private staging](previews.md) | `preview` | **P** | Previews | `kaien_preview_*` |
| [Review Vercel migration](../examples/vercel/README.md#create-a-reviewed-private-preview) | `migrate vercel --preview --source ALIAS --commit SHA` | **P**, **c** or **g**, select the Vercel source | Previews, Review Vercel migration | `kaien_preview_migration_plan`, `kaien_preview_migration_create` |
| Deploy [from Git](git-projects.md) | `deploy --repository` | **D**, **j** or **g** | Dengel Git or GitHub | `kaien_project_plan` with `provider` and `repository` |
| Inspect the [Dengel connection](fleet.md) | `connect status` | **7**, **c** for receipts | Settings | `kaien_connection_status` |
| Preview [Score](score.md) | `deploy . --plan` | **w**, local file | New App, Preview score.yaml | `kaien_score_preview` |
| Deploy [Railpack or Dockerfile](railpack.md) | `deploy --source NAME` or `deploy .` | **D**, **s** | New App, Deploy project | `kaien_project_sources`, `kaien_project_plan` |
| Deploy a [Score workload](score.md) | `deploy --score-file FILE` | **D**, **f** or **o** | Deploy project, choose Score | `kaien_project_plan` with `score_yaml` |
| Confirm a [project](first-deployment.md#controller-projects) and verify | Review and type `y` | **a**, type `yes` | Confirm deployment | `kaien_project_apply`, `kaien_project_status` |
| Find and inspect apps | `apps list`, `apps status` | App list and Details | Apps | `kaien_list_apps`, `kaien_app_status` |
| Register Git or image apps | `apps create app.json` | **a**, registration manifest | New app | `kaien_create_app`, `kaien_create_image_app` |
| Deploy and restart | `apps deploy`, `apps restart` | **d**, **t** | App actions | `kaien_deploy`, `kaien_restart` |
| Roll back | `apps rollback` | **b** | Deployments | `kaien_rollback` |
| Stop | `apps stop` | **s** | App actions | `kaien_stop` |
| Check runtime drift | `apps drift`, `apps drift NAME` | **g** | App details → Check drift | `kaien_app_drift` |
| Check deployment outcomes | `apps deployments` | **2** | Deployments | `kaien_deployments` |
| List and verify receipts | `apps receipts`, `apps verify-receipt` | **3**, **v** | Deployments → signed receipts | `kaien_deployment_receipts`, `kaien_verify_receipt` |
| List, set and remove environment variables | `env list`, `env set`, `env delete` | **4**, **e**, **u** | Env vars | `kaien_env_keys`, `kaien_set_env`, `kaien_unset_env` |
| Read live logs | `apps logs` | **5** | Logs | Operator access required |
| Export app config | `apps export` | **6** displays YAML | Config | Operator access required |
| Reconcile routing from a manifest | `apps sync-routing` | **6**, **c** | Routing form | Operator access required |
| Remove an app | `apps delete --yes` | **x** and confirmation | Remove app and confirmation | Operator access required |
| Container topology, metrics and alerts | `architecture` | **0** | Architecture | `kaien_architecture` (managed local apps only) |
| Inspect fleet and metrics | `server list`, `server metrics` | **7**, **m** | Servers | `kaien_list_servers`, `kaien_server_metrics` |
| Register, ping and remove agents | `server add`, `ping`, `remove` | **7**, **a**, **p**, **x** | Servers | Operator access required |
| List service registrations | `services list` | **8** | Settings | `kaien_list_services` |
| Register a service | `services create` | **8**, **a** | Settings | `kaien_service_register` |
| Inspect and start services | `services runtime`, `health`, `provision` | **8**, **m** | Settings / Manage | `kaien_service_runtime`, `kaien_service_health`, `kaien_service_provision` |
| Bind apps | `services attach`, `detach` | **8**, **m** | Settings / Manage | `kaien_service_attach`, `kaien_service_detach` |
| Back up, restore, upgrade | `services backup`, `restore`, `upgrade` | **8**, **m** | Settings / Manage | `kaien_service_backup`, `kaien_service_restore`, `kaien_service_upgrade` |
| Rotate credentials or stop a service | `services rotate`, `deprovision` with `--yes` | **8**, **m**, append `yes` | Settings / Manage | Operator access required |
| Remove an unmanaged registration | `services delete --yes` | **8**, **x** | Settings | Operator access required |
| Inspect routes | `routes list` | **9** | Settings | `kaien_list_routes` |
| Reload routes | `routes reload` | **9**, **l** | Settings | Operator access required |

See [Managed services](services.md) for engine versions and restore procedures.
In the Services tab press **m** and enter an action followed by a service
name. Examples include `runtime db`, `provision db`, `attach db api`, `backup db`,
`restore db BACKUP_UUID` and `rotate db yes`. Reload with **r**.

For example, save this registration manifest as `app.json` and set your own
domain and image.

```json
{
  "name": "example-app",
  "domain": "app.example.com",
  "port": 80,
  "source": { "type": "Image", "image": "nginx", "tag": "alpine" }
}
```

A Git source uses `"type": "Git"`, `"url"` and `"branch"`. The operator API also
accepts host configuration such as health checks and server assignment. Start
`kaien tui` on the Kaien host. Use the arrow keys to select an app, Page Up and
Page Down to scroll, and **r** to refresh.

Project jobs return a verified result after the checks complete. For existing
app deployments, CLI and Web queue a request and report the deployment ID.
MCP waits for its result. Check the deployment history for the final outcome.
For new local and remote deployments, the receipt uses the same ID. Older receipts
remain verifiable using their original IDs. A deployment can appear as
successful before evidence is available. Remote deployments require a pinned agent key. See
[fleet setup](fleet.md) for signing and verification details.

Host setup and credential management are CLI tasks. The Web dashboard
also has a visual architecture view. Registration records metadata. Provision PostgreSQL or Valkey explicitly.
Remote deployments support image sources. Set the server at registration.
