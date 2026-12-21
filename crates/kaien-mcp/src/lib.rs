mod card;
mod guard;
mod previews;
mod projects;

use anyhow::Result;
use axum::{
    extract::{Query, State},
    response::sse::{Event, Sse},
    routing::{get, post},
    Json, Router,
};
use futures::{SinkExt, StreamExt};
use kaien_state::agents::{AgentKey, Capability};
use rmcp::{
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ClientJsonRpcMessage,
        ContentBlock, Implementation, ListToolsResult, ServerCapabilities, ServerConfig, Tool,
    },
    service::{RequestContext, ServiceExt},
    RoleServer, ServerHandler,
};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::RwLock;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::PollSender;
use uuid::Uuid;

type SessionId = String;
type ClientMessage = ClientJsonRpcMessage;
type SessionTx = tokio::sync::mpsc::Sender<ClientMessage>;
type SessionMap = Arc<RwLock<HashMap<SessionId, Session>>>;

struct Session {
    owner: AgentKey,
    sender: SessionTx,
}

impl Session {
    fn sender_for(&self, agent: &AgentKey) -> Option<SessionTx> {
        (self.owner.id == agent.id && self.owner.token_hash == agent.token_hash)
            .then(|| self.sender.clone())
    }
}

#[derive(Clone)]
struct AppState {
    api_state: kaien_api::AppState,
    sessions: SessionMap,
}

#[derive(Clone)]
pub struct Server {
    api_state: kaien_api::AppState,
    /// The agent this session authenticated as. Every mutation is attributed to
    /// it in the resulting receipt, which is what makes attribution meaningful.
    agent: AgentKey,
}

impl Server {
    /// Resolve an app by name, or say so plainly.
    fn find_app(&self, name: &str) -> Result<kaien_state::models::App, String> {
        self.api_state
            .db
            .list_apps()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|a| a.name == name)
            .ok_or_else(|| format!("no app named '{name}'"))
    }

    /// Refuse an operation the agent's key does not grant.
    ///
    /// The message names the capability so an operator can widen the key
    /// deliberately, rather than guessing at why a tool failed.
    fn require(&self, capability: Capability) -> Result<(), String> {
        if self.agent.can(capability) {
            return Ok(());
        }
        Err(format!(
            "agent '{}' is not granted '{}'. Revoke and reissue it with: \
             kaien auth revoke-agent {} && kaien auth add-agent {} --can {}",
            self.agent.name,
            capability.as_str(),
            self.agent.name,
            self.agent.name,
            capability.as_str()
        ))
    }
}

impl Server {
    pub async fn kaien_list_apps(&self) -> Result<String, String> {
        let apps = self.api_state.db.list_apps().map_err(|e| e.to_string())?;
        Ok(serde_json::to_string_pretty(&apps).unwrap_or_default())
    }

    pub async fn kaien_app_status(&self, app_name: String) -> Result<String, String> {
        let apps = self.api_state.db.list_apps().map_err(|e| e.to_string())?;
        let app = apps
            .into_iter()
            .find(|a| a.name == app_name)
            .ok_or_else(|| "App not found".to_string())?;
        Ok(serde_json::to_string_pretty(&app.status).unwrap_or_default())
    }

    pub async fn kaien_app_drift(&self, app_name: String) -> Result<String, String> {
        let app = self
            .api_state
            .db
            .get_app_by_name(&app_name)
            .map_err(|_| "Cannot read app".to_owned())?
            .ok_or_else(|| "App not found".to_owned())?;
        let report = kaien_api::handlers::drift::check(&self.api_state, &app)
            .await
            .map_err(|_| "Drift observation failed".to_owned())?;
        serde_json::to_string_pretty(&report).map_err(|_| "Cannot render drift report".to_owned())
    }

    pub async fn kaien_create_app(
        &self,
        name: String,
        domain: String,
        git_url: String,
        branch: String,
        port: u16,
    ) -> Result<String, String> {
        let source = kaien_state::models::AppSource::Git {
            url: git_url,
            branch,
            commit: None,
        };
        self.register_app(name, domain, source, port).await
    }

    async fn register_app(
        &self,
        name: String,
        domain: String,
        source: kaien_state::models::AppSource,
        port: u16,
    ) -> Result<String, String> {
        self.require(Capability::CreateApp)?;
        // Agent registration accepts a single hostname, with host-specific
        // settings such as bind mounts reserved for the admin API.
        if domain.contains([',', '/']) {
            return Err("Supply a single hostname".into());
        }
        let request = kaien_api::handlers::apps::CreateAppRequest {
            name,
            domain,
            source,
            port: Some(port),
            build: None,
            server_id: None,
            replicas: None,
            health_check: None,
            auto_deploy: None,
            volumes: None,
        };
        let app = kaien_api::handlers::apps::register_app(&self.api_state, request)
            .map_err(|(_, message)| message)?;
        tracing::info!("Agent '{}' created app '{}'", self.agent.name, app.name);
        Ok(serde_json::json!({ "app": app }).to_string())
    }

    async fn kaien_create_image_app(
        &self,
        name: String,
        domain: String,
        image: String,
        tag: String,
        port: u16,
    ) -> Result<String, String> {
        let source = kaien_state::models::AppSource::Image {
            registry: None,
            image,
            tag,
        };
        self.register_app(name, domain, source, port).await
    }

    async fn kaien_deployments(&self, app_name: String) -> Result<String, String> {
        let app = self.find_app(&app_name)?;
        let deployments = self
            .api_state
            .db
            .list_deployments_summary(app.id)
            .map_err(|error| error.to_string())?;
        serde_json::to_string(&deployments).map_err(|error| error.to_string())
    }

    async fn kaien_env_keys(&self, app_name: String) -> Result<String, String> {
        let app = self.find_app(&app_name)?;
        let keys: Vec<_> = self
            .api_state
            .db
            .list_env_vars(app.id)
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|var| var.key)
            .collect();
        Ok(serde_json::json!({ "keys": keys }).to_string())
    }

    pub async fn kaien_set_env(
        &self,
        app_name: String,
        key: String,
        value: String,
    ) -> Result<String, String> {
        self.require(Capability::SetEnv)?;
        let app = self.find_app(&app_name)?;

        let enc_key =
            kaien_state::crypto::decode_encryption_key(&self.api_state.config.encryption_key)
                .map_err(|e| e.to_string())?;
        let encrypted =
            kaien_state::crypto::encrypt(&value, &enc_key).map_err(|e| e.to_string())?;

        self.api_state
            .db
            .set_env_var(&kaien_state::models::EncryptedEnvVar {
                id: Uuid::new_v4(),
                app_id: Some(app.id),
                service_id: None,
                key: key.clone(),
                value: encrypted,
                created_at: chrono::Utc::now(),
            })
            .map_err(|e| e.to_string())?;

        tracing::info!(
            "Agent '{}' set env '{}' on '{}'",
            self.agent.name,
            key,
            app_name
        );
        // Deliberately does not echo the value back: an agent transcript is not
        // a place to reproduce a secret that was just stored.
        Ok(serde_json::json!({ "app": app_name, "key": key, "status": "set", "applies": "next deployment" }).to_string())
    }

    async fn kaien_unset_env(&self, app_name: String, key: String) -> Result<String, String> {
        self.require(Capability::SetEnv)?;
        let app = self.find_app(&app_name)?;
        self.api_state
            .db
            .delete_env_var(app.id, &key)
            .map_err(|error| error.to_string())?;
        tracing::info!(
            "Agent '{}' removed env '{}' on '{}'",
            self.agent.name,
            key,
            app_name
        );
        Ok(serde_json::json!({ "app": app_name, "key": key, "status": "removed", "applies": "next deployment" }).to_string())
    }

    pub async fn kaien_deploy(&self, app_name: String) -> Result<String, String> {
        self.require(Capability::Deploy)?;
        let app = self.find_app(&app_name)?;

        let log = kaien_orchestrator::deploy(
            &app,
            &self.api_state.docker,
            &self.api_state.proxy,
            &self.api_state.db,
            kaien_state::models::DeployTrigger::Agent {
                agent_id: self.agent.id.clone(),
                agent_name: self.agent.name.clone(),
            },
            &self.api_state.config,
        )
        .await
        .map_err(|e| e.to_string())?;

        // The receipt is the useful answer, not the log: it names the commit and
        // digest that actually went live, signed.
        let receipt = self
            .api_state
            .db
            .get_receipt(app.id, log.id)
            .map_err(|error| error.to_string())?;

        Ok(serde_json::json!({
            "app": app_name,
            "deployment_id": log.id,
            "status": log.status,
            "receipt": receipt,
        })
        .to_string())
    }

    pub async fn kaien_rollback(&self, app_name: String) -> Result<String, String> {
        self.require(Capability::Rollback)?;
        let app = self.find_app(&app_name)?;

        let trigger = kaien_orchestrator::deploy::rollback_trigger(&self.api_state.db, app.id)
            .map_err(|error| error.to_string())?;
        let kaien_state::models::DeployTrigger::Rollback { to_deploy_id, .. } = &trigger else {
            unreachable!("rollback_trigger returns a rollback trigger");
        };
        let rolled_back_to = to_deploy_id.clone();

        let log = kaien_orchestrator::deploy(
            &app,
            &self.api_state.docker,
            &self.api_state.proxy,
            &self.api_state.db,
            trigger,
            &self.api_state.config,
        )
        .await
        .map_err(|e| e.to_string())?;

        let receipt = self
            .api_state
            .db
            .get_receipt(app.id, log.id)
            .map_err(|error| error.to_string())?;

        Ok(serde_json::json!({
            "app": app_name,
            "rolled_back_to": rolled_back_to,
            "deployment_id": log.id,
            "status": format!("{:?}", log.status),
            "receipt": receipt,
        })
        .to_string())
    }

    async fn kaien_stop(&self, app_name: String) -> Result<String, String> {
        use axum::response::IntoResponse;
        self.require(Capability::Lifecycle)?;
        let app = self.find_app(&app_name)?;
        let response = kaien_api::handlers::apps::stop_app(
            axum::extract::Path(app.id),
            axum::extract::State(self.api_state.clone()),
        )
        .await
        .into_response();
        if !response.status().is_success() {
            return Err(format!("Stopping the app returned {}", response.status()));
        }
        tracing::info!("Agent '{}' stopped '{}'", self.agent.name, app_name);
        Ok(serde_json::json!({ "app": app_name, "status": "stopped" }).to_string())
    }

    pub async fn kaien_restart(&self, app_name: String) -> Result<String, String> {
        self.require(Capability::Lifecycle)?;
        let app = self.find_app(&app_name)?;

        tracing::info!("Agent '{}' restarting '{}'", self.agent.name, app_name);

        let log = kaien_orchestrator::deploy(
            &app,
            &self.api_state.docker,
            &self.api_state.proxy,
            &self.api_state.db,
            kaien_state::models::DeployTrigger::Agent {
                agent_id: self.agent.id.clone(),
                agent_name: self.agent.name.clone(),
            },
            &self.api_state.config,
        )
        .await
        .map_err(|e| e.to_string())?;

        Ok(serde_json::json!({
            "app": app.name,
            "deployment_id": log.id,
            "status": log.status,
        })
        .to_string())
    }

    pub async fn kaien_deployment_receipts(&self, app_name: String) -> Result<String, String> {
        let apps = self.api_state.db.list_apps().map_err(|e| e.to_string())?;
        let app = apps
            .into_iter()
            .find(|a| a.name == app_name)
            .ok_or_else(|| "App not found".to_string())?;

        let receipts = self
            .api_state
            .db
            .list_receipts(app.id, 50)
            .map_err(|e| e.to_string())?;

        Ok(serde_json::to_string_pretty(&receipts).unwrap_or_default())
    }

    pub async fn kaien_verify_receipt(
        &self,
        app_name: String,
        receipt_id: String,
    ) -> Result<String, String> {
        let app = self.find_app(&app_name)?;
        let receipt_id = Uuid::parse_str(&receipt_id).map_err(|_| "Invalid receipt ID")?;
        let verification =
            kaien_api::handlers::apps::verify_app_receipt(&self.api_state, app.id, receipt_id)
                .map_err(|error| error.to_string())?
                .ok_or("Receipt not found")?;
        Ok(verification.to_string())
    }

    async fn kaien_architecture(&self) -> Result<String, String> {
        let graph =
            kaien_api::handlers::architecture::architecture_snapshot(&self.api_state, true).await?;
        serde_json::to_string(&graph).map_err(|e| e.to_string())
    }

    async fn kaien_list_services(&self) -> Result<String, String> {
        let services = self
            .api_state
            .db
            .list_services()
            .map_err(|e| e.to_string())?;
        serde_json::to_string(&services).map_err(|e| e.to_string())
    }

    fn register_service(
        &self,
        name: String,
        kind: String,
        version: String,
    ) -> Result<String, String> {
        use kaien_api::handlers::services::{register, CreateServiceRequest};
        use kaien_state::ServiceTemplate;
        self.require(Capability::ManageServices)?;
        let template = match kind.to_ascii_lowercase().as_str() {
            "postgres" => ServiceTemplate::Postgres { version },
            "valkey" => ServiceTemplate::Valkey { version },
            _ => return Err("Use postgres or valkey".into()),
        };
        let row = register(&self.api_state, CreateServiceRequest { name, template })
            .map_err(|e| e.to_string())?;
        serde_json::to_string(&row).map_err(|e| e.to_string())
    }

    async fn service_action(
        &self,
        name: String,
        action: &str,
        arg: Option<String>,
    ) -> Result<String, String> {
        use kaien_orchestrator::services::{execute, ServiceRequest};
        if action != "runtime" && action != "health" {
            self.require(Capability::ManageServices)?;
        }
        let mut request = ServiceRequest::default();
        match (action, arg) {
            ("attach" | "detach", Some(app)) => {
                self.require(Capability::SetEnv)?;
                request.app_id = Some(self.find_app(&app)?.id);
            }
            ("restore", Some(backup)) => {
                request.backup_id = Some(Uuid::parse_str(&backup).map_err(|_| "Invalid backup ID")?)
            }
            ("upgrade", Some(version)) => request.version = Some(version),
            ("runtime" | "health" | "backup" | "provision", None) => {}
            _ => return Err("Unsupported service operation".into()),
        }
        let db = &self.api_state.db;
        let service = db
            .list_services()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|s| s.name == name)
            .ok_or("Unknown service")?;
        let result = if action == "runtime" {
            db.service_runtime(service.id)
        } else {
            let state = self.api_state.clone();
            let action = action.to_owned();
            tokio::spawn(async move {
                execute(&state.db, &state.config, service.id, &action, request).await
            })
            .await
            .map_err(|_| "Service task interrupted")?
        }
        .map_err(|e| e.to_string())?;
        serde_json::to_string(&result).map_err(|e| e.to_string())
    }

    async fn kaien_list_routes(&self) -> Result<String, String> {
        let routes = self.api_state.proxy.routes.read().await;
        Ok(
            serde_json::json!({"routes": &*routes, "proxy": self.api_state.proxy.proxy_metrics()})
                .to_string(),
        )
    }

    async fn kaien_server_metrics(&self, name: String) -> Result<String, String> {
        let server = self
            .api_state
            .db
            .list_servers()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|server| server.name == name)
            .ok_or("Unknown server")?;
        let metrics = self
            .api_state
            .db
            .get_metrics_history(&server.id.to_string())
            .map_err(|e| e.to_string())?;
        serde_json::to_string(&metrics).map_err(|e| e.to_string())
    }

    pub async fn kaien_list_servers(&self) -> Result<String, String> {
        let servers = self
            .api_state
            .db
            .list_servers()
            .map_err(|e| e.to_string())?;
        Ok(serde_json::to_string_pretty(&servers).unwrap_or_default())
    }
}

fn tool_schema(properties: &[(&str, &str)]) -> serde_json::Map<String, serde_json::Value> {
    let property_map = properties
        .iter()
        .map(|(name, kind)| ((*name).to_string(), serde_json::json!({ "type": kind })))
        .collect::<serde_json::Map<_, _>>();
    serde_json::json!({
        "type": "object",
        "properties": property_map,
        "required": properties.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        "additionalProperties": false,
    })
    .as_object()
    .cloned()
    .expect("tool schema is an object")
}

fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "kaien_score_preview",
            "Validate Score v1b1 YAML without deploying. Returns variable names only. Use environment placeholders for secrets.",
            tool_schema(&[("yaml", "string")]),
        ),
        Tool::new(
            "kaien_list_apps",
            "List all registered apps",
            tool_schema(&[]),
        ),
        Tool::new(
            "kaien_app_status",
            "Get the status of a specific app by name",
            tool_schema(&[("app_name", "string")]),
        ),
        Tool::new(
            "kaien_app_drift",
            "Compare the live app runtime and route against its current signed deployment (read only)",
            tool_schema(&[("app_name", "string")]),
        ),
        Tool::new(
            "kaien_create_app",
            "Register a new app from a git repository",
            tool_schema(&[
                ("name", "string"),
                ("domain", "string"),
                ("git_url", "string"),
                ("branch", "string"),
                ("port", "integer"),
            ]),
        ),
        Tool::new(
            "kaien_create_image_app",
            "Register a new app from a container image",
            tool_schema(&[
                ("name", "string"),
                ("domain", "string"),
                ("image", "string"),
                ("tag", "string"),
                ("port", "integer"),
            ]),
        ),
        Tool::new(
            "kaien_deployments",
            "List deployment operations and outcomes without raw logs",
            tool_schema(&[("app_name", "string")]),
        ),
        Tool::new(
            "kaien_env_keys",
            "List environment variable names for an app",
            tool_schema(&[("app_name", "string")]),
        ),
        Tool::new(
            "kaien_unset_env",
            "Remove an app environment variable on the next deployment",
            tool_schema(&[("app_name", "string"), ("key", "string")]),
        ),
        Tool::new(
            "kaien_set_env",
            "Set an environment variable for an app; applies on the next deployment",
            tool_schema(&[
                ("app_name", "string"),
                ("key", "string"),
                ("value", "string"),
            ]),
        ),
        Tool::new(
            "kaien_deploy",
            "Deploy an app from its configured source and return the deployment receipt",
            tool_schema(&[("app_name", "string")]),
        ),
        Tool::new(
            "kaien_rollback",
            "Roll an app back to its previous successful deployment. This stops automatic Git updates until the configured source is reviewed and deployed again.",
            tool_schema(&[("app_name", "string")]),
        ),
        Tool::new(
            "kaien_stop",
            "Stop an app and remove its live route",
            tool_schema(&[("app_name", "string")]),
        ),
        Tool::new(
            "kaien_restart",
            "Restart an app by redeploying its configured source",
            tool_schema(&[("app_name", "string")]),
        ),
        Tool::new(
            "kaien_deployment_receipts",
            "List signed deployment receipts for an app, newest first",
            tool_schema(&[("app_name", "string")]),
        ),
        Tool::new(
            "kaien_verify_receipt",
            "Verify a deployment receipt against this instance's signing key",
            tool_schema(&[("app_name", "string"), ("receipt_id", "string")]),
        ),
        Tool::new(
            "kaien_architecture",
            "Inspect registered local apps, their networks, metrics and alerts",
            tool_schema(&[]),
        ),
        Tool::new(
            "kaien_list_services",
            "List service registrations (no container provisioning)",
            tool_schema(&[]),
        ),
        Tool::new(
            "kaien_service_register",
            "Register postgres 16.x or valkey 8.x.y. Provision separately.",
            tool_schema(&[
                ("service_name", "string"),
                ("engine", "string"),
                ("version", "string"),
            ]),
        ),
        Tool::new(
            "kaien_service_runtime",
            "Inspect service metadata, bindings and backups",
            tool_schema(&[("service_name", "string")]),
        ),
        Tool::new(
            "kaien_service_health",
            "Check a managed service",
            tool_schema(&[("service_name", "string")]),
        ),
        Tool::new(
            "kaien_service_provision",
            "Provision a registered service",
            tool_schema(&[("service_name", "string")]),
        ),
        Tool::new(
            "kaien_service_backup",
            "Create an encrypted backup",
            tool_schema(&[("service_name", "string")]),
        ),
        Tool::new(
            "kaien_service_restore",
            "Restore a backup to a separate service",
            tool_schema(&[("service_name", "string"), ("backup_id", "string")]),
        ),
        Tool::new(
            "kaien_service_attach",
            "Bind a service to an app. Redeploy to apply",
            tool_schema(&[("service_name", "string"), ("app_name", "string")]),
        ),
        Tool::new(
            "kaien_service_detach",
            "Remove a binding. Redeploy to apply",
            tool_schema(&[("service_name", "string"), ("app_name", "string")]),
        ),
        Tool::new(
            "kaien_service_upgrade",
            "Create a separate upgraded service",
            tool_schema(&[("service_name", "string"), ("version", "string")]),
        ),
        Tool::new(
            "kaien_list_routes",
            "Inspect live routes and aggregate proxy latency, cache, connection reuse and errors",
            tool_schema(&[]),
        ),
        Tool::new(
            "kaien_server_metrics",
            "Read the recorded metrics for a fleet agent",
            tool_schema(&[("name", "string")]),
        ),
        Tool::new(
            "kaien_list_servers",
            "List all registered fleet agents",
            tool_schema(&[]),
        ),
    ].into_iter().chain(projects::tools()).chain(previews::tools()).map(card::decorate).collect()
}

fn argument<T: serde::de::DeserializeOwned>(
    arguments: &serde_json::Map<String, serde_json::Value>,
    name: &str,
) -> Result<T, rmcp::ErrorData> {
    let value = arguments.get(name).cloned().ok_or_else(|| {
        rmcp::ErrorData::invalid_params(format!("missing required argument '{name}'"), None)
    })?;
    serde_json::from_value(value).map_err(|error| {
        rmcp::ErrorData::invalid_params(format!("invalid argument '{name}': {error}"), None)
    })
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
        .with_server_info(
            Implementation::new("Kaien by Dengel", env!("CARGO_PKG_VERSION"))
                .with_icons(vec![card::icon()]),
        )
    }

    async fn list_resources(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::ListResourcesResult, rmcp::ErrorData> {
        Ok(rmcp::model::ListResourcesResult {
            resources: vec![card::resource()],
            ..Default::default()
        })
    }

    async fn read_resource(
        &self,
        request: rmcp::model::ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::ReadResourceResponse, rmcp::ErrorData> {
        card::read(&request.uri)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, rmcp::ErrorData> {
        let name = request.name.to_string();
        let arguments = request.arguments.unwrap_or_default();
        let result = match name.as_str() {
            "kaien_connection_status" if arguments.is_empty() => {
                kaien_api::handlers::projects::connection::summary(&self.api_state)
                    .map(|v| v.to_string())
                    .map_err(|_| "Cannot inspect node status".to_owned())
            }
            "kaien_connection_status" => Err("Expected no arguments".to_owned()),
            "kaien_project_sources"
            | "kaien_project_plan"
            | "kaien_project_apply"
            | "kaien_project_status" => {
                self.project_tool(&name, serde_json::Value::Object(arguments))
                    .await
            }
            name if name.starts_with("kaien_preview_") => self.preview_tool(name, arguments).await,
            "kaien_score_preview" => {
                let yaml = arguments
                    .get("yaml")
                    .filter(|_| arguments.len() == 1)
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        rmcp::ErrorData::invalid_params("expected only a yaml string", None)
                    })?;
                kaien_config::score::preview(yaml)
                    .map(|value| value.to_string())
                    .map_err(|error| error.to_string())
            }
            "kaien_list_apps" => self.kaien_list_apps().await,
            "kaien_app_status" => {
                self.kaien_app_status(argument(&arguments, "app_name")?)
                    .await
            }
            "kaien_app_drift" => {
                self.kaien_app_drift(argument(&arguments, "app_name")?)
                    .await
            }
            "kaien_create_app" => {
                self.kaien_create_app(
                    argument(&arguments, "name")?,
                    argument(&arguments, "domain")?,
                    argument(&arguments, "git_url")?,
                    argument(&arguments, "branch")?,
                    argument(&arguments, "port")?,
                )
                .await
            }
            "kaien_create_image_app" => {
                self.kaien_create_image_app(
                    argument(&arguments, "name")?,
                    argument(&arguments, "domain")?,
                    argument(&arguments, "image")?,
                    argument(&arguments, "tag")?,
                    argument(&arguments, "port")?,
                )
                .await
            }
            "kaien_deployments" => {
                self.kaien_deployments(argument(&arguments, "app_name")?)
                    .await
            }
            "kaien_env_keys" => self.kaien_env_keys(argument(&arguments, "app_name")?).await,
            "kaien_unset_env" => {
                self.kaien_unset_env(
                    argument(&arguments, "app_name")?,
                    argument(&arguments, "key")?,
                )
                .await
            }
            "kaien_set_env" => {
                self.kaien_set_env(
                    argument(&arguments, "app_name")?,
                    argument(&arguments, "key")?,
                    argument(&arguments, "value")?,
                )
                .await
            }
            "kaien_deploy" => self.kaien_deploy(argument(&arguments, "app_name")?).await,
            "kaien_rollback" => self.kaien_rollback(argument(&arguments, "app_name")?).await,
            "kaien_stop" => self.kaien_stop(argument(&arguments, "app_name")?).await,
            "kaien_restart" => self.kaien_restart(argument(&arguments, "app_name")?).await,
            "kaien_deployment_receipts" => {
                self.kaien_deployment_receipts(argument(&arguments, "app_name")?)
                    .await
            }
            "kaien_verify_receipt" => {
                self.kaien_verify_receipt(
                    argument(&arguments, "app_name")?,
                    argument(&arguments, "receipt_id")?,
                )
                .await
            }
            "kaien_architecture" => self.kaien_architecture().await,
            "kaien_list_services" => self.kaien_list_services().await,
            "kaien_service_register" => self.register_service(
                argument(&arguments, "service_name")?,
                argument(&arguments, "engine")?,
                argument(&arguments, "version")?,
            ),
            "kaien_service_runtime" => {
                self.service_action(argument(&arguments, "service_name")?, "runtime", None)
                    .await
            }
            "kaien_service_health" => {
                self.service_action(argument(&arguments, "service_name")?, "health", None)
                    .await
            }
            "kaien_service_provision" => {
                self.service_action(argument(&arguments, "service_name")?, "provision", None)
                    .await
            }
            "kaien_service_backup" => {
                self.service_action(argument(&arguments, "service_name")?, "backup", None)
                    .await
            }
            "kaien_service_restore" => {
                self.service_action(
                    argument(&arguments, "service_name")?,
                    "restore",
                    Some(argument(&arguments, "backup_id")?),
                )
                .await
            }
            "kaien_service_attach" => {
                self.service_action(
                    argument(&arguments, "service_name")?,
                    "attach",
                    Some(argument(&arguments, "app_name")?),
                )
                .await
            }
            "kaien_service_detach" => {
                self.service_action(
                    argument(&arguments, "service_name")?,
                    "detach",
                    Some(argument(&arguments, "app_name")?),
                )
                .await
            }
            "kaien_service_upgrade" => {
                self.service_action(
                    argument(&arguments, "service_name")?,
                    "upgrade",
                    Some(argument(&arguments, "version")?),
                )
                .await
            }
            "kaien_list_routes" => self.kaien_list_routes().await,
            "kaien_server_metrics" => {
                self.kaien_server_metrics(argument(&arguments, "name")?)
                    .await
            }
            "kaien_list_servers" => self.kaien_list_servers().await,
            _ => return Err(rmcp::ErrorData::invalid_params("method not found", None)),
        };

        let mut response = match result {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(error)]),
        };
        response.meta = Some(card::result_meta(
            &name,
            self.api_state.config.guided_by_default,
        ));
        Ok(response.into())
    }

    async fn list_tools(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, rmcp::ErrorData> {
        Ok(ListToolsResult {
            tools: tools(),
            ..Default::default()
        })
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        tools().into_iter().find(|tool| tool.name == name)
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SessionQuery {
    session_id: String,
}

async fn sse_handler(
    State(app): State<AppState>,
    req: axum::extract::Request,
) -> Result<
    Sse<impl futures::Stream<Item = Result<Event, std::convert::Infallible>>>,
    axum::http::StatusCode,
> {
    let auth_header = req
        .headers()
        .get("Authorization")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let token = auth_header.strip_prefix("Bearer ").unwrap_or(auth_header);

    let Some(agent) = kaien_state::agents::authenticate(token, &app.api_state.config.agents) else {
        return Err(axum::http::StatusCode::UNAUTHORIZED);
    };

    let session_id = Uuid::new_v4().to_string();
    tracing::info!("MCP SSE connection established for {}", agent.name);

    let (client_tx, client_rx) = tokio::sync::mpsc::channel(64);
    let (server_tx, server_rx) = tokio::sync::mpsc::channel(64);

    app.sessions.write().await.insert(
        session_id.clone(),
        Session {
            owner: agent.clone(),
            sender: client_tx,
        },
    );

    let stream = ReceiverStream::new(client_rx);
    let sink = PollSender::new(server_tx).sink_map_err(std::io::Error::other);

    let transport = (sink, stream);

    let server = Server {
        api_state: app.api_state.clone(),
        agent: agent.clone(),
    };

    let session_id_clone = session_id.clone();
    let sessions = app.sessions.clone();

    tokio::spawn(async move {
        match server.serve(transport).await {
            Ok(svc) => {
                let _ = svc.waiting().await;
            }
            Err(e) => tracing::error!("MCP service error: {}", e),
        }
        sessions.write().await.remove(&session_id_clone);
        tracing::info!("MCP session ended");
    });

    let endpoint_event = Event::default()
        .event("endpoint")
        .data(format!("/mcp/message?sessionId={}", session_id));

    let message_stream = ReceiverStream::new(server_rx).map(|msg| {
        let data = serde_json::to_string(&msg).unwrap_or_default();
        Ok(Event::default().event("message").data(data))
    });

    let combined = futures::stream::once(futures::future::ok(endpoint_event)).chain(message_stream);
    Ok(Sse::new(combined))
}

// clippy::result_large_err: the Err variant is axum's ErrorResponse, whose
// size is fixed by the handler signature axum requires — it cannot be boxed
// without changing that signature.
#[allow(clippy::result_large_err)]
async fn message_handler(
    State(app): State<AppState>,
    Query(query): Query<SessionQuery>,
    headers: axum::http::HeaderMap,
    Json(msg): Json<ClientMessage>,
) -> axum::response::Result<axum::http::StatusCode> {
    let auth_header = headers
        .get("Authorization")
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let req_token = auth_header.strip_prefix("Bearer ").unwrap_or(auth_header);

    let Some(agent) = kaien_state::agents::authenticate(req_token, &app.api_state.config.agents)
    else {
        return Ok(axum::http::StatusCode::UNAUTHORIZED);
    };

    let sender = {
        let sessions = app.sessions.read().await;
        sessions
            .get(&query.session_id)
            .and_then(|session| session.sender_for(agent))
    };

    if let Some(tx) = sender {
        Ok(if tx.send(msg).await.is_ok() {
            axum::http::StatusCode::ACCEPTED
        } else {
            axum::http::StatusCode::GONE
        })
    } else {
        Ok(axum::http::StatusCode::NOT_FOUND)
    }
}

pub struct McpServer;

impl McpServer {
    pub fn build_router(api_state: kaien_api::AppState) -> Router {
        let state = AppState {
            api_state,
            sessions: Arc::new(RwLock::new(HashMap::new())),
        };

        Router::new()
            .route("/mcp/sse", get(sse_handler))
            .route("/mcp/message", post(message_handler))
            // Runs before the handlers: a rebinding attempt should never reach
            // one, key or no key.
            .route_layer(axum::middleware::from_fn_with_state(
                state.clone(),
                rebinding_guard,
            ))
            .with_state(state)
    }
}

/// Hostnames this MCP server answers to, for rebinding checks.
fn allowed_hosts(config: &kaien_state::models::KaienConfig) -> Vec<String> {
    let mut hosts = vec![config.domain.clone()];
    hosts.extend(config.admin_aliases.iter().cloned());
    hosts
}

/// Reject DNS-rebinding and cross-site requests before they reach a handler.
async fn rebinding_guard(
    axum::extract::State(app): axum::extract::State<AppState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Result<axum::response::Response, axum::http::StatusCode> {
    let hosts = allowed_hosts(&app.api_state.config);

    let host = req
        .headers()
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok());
    if !guard::is_allowed_host(host, &hosts) {
        tracing::warn!("Refused MCP request with unrecognised Host: {:?}", host);
        return Err(axum::http::StatusCode::FORBIDDEN);
    }

    let origin = req
        .headers()
        .get(axum::http::header::ORIGIN)
        .and_then(|v| v.to_str().ok());
    if !guard::is_allowed_origin(origin, &hosts) {
        tracing::warn!("Refused cross-origin MCP request from {:?}", origin);
        return Err(axum::http::StatusCode::FORBIDDEN);
    }

    Ok(next.run(req).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[tokio::test(flavor = "multi_thread")]
    async fn operator_and_agent_share_state_without_exposing_credentials_or_granting_mutations() {
        let harness = kaien_api::test_support::TestHarness::new();
        let mut server = Server {
            api_state: harness.state.clone(),
            agent: AgentKey {
                id: "fixture".into(),
                name: "fixture".into(),
                token_hash: String::new(),
                capabilities: vec![Capability::Read],
                created_at: "2026-12-12T00:00:00Z".into(),
            },
        };
        let (sender, _receiver) = tokio::sync::mpsc::channel(1);
        let session = Session {
            owner: server.agent.clone(),
            sender,
        };
        assert!(session.sender_for(&server.agent).is_some());
        let mut other = server.agent.clone();
        other.id = "different-agent".into();
        assert!(session.sender_for(&other).is_none());
        other.id = server.agent.id.clone();
        other.token_hash = "reissued".into();
        assert!(session.sender_for(&other).is_none());

        for op in [
            "backup",
            "provision",
            "restore",
            "upgrade",
            "attach",
            "detach",
        ] {
            assert!(server
                .service_action("db".into(), op, None)
                .await
                .unwrap_err()
                .contains("manage_services"));
        }
        server.agent.capabilities.push(Capability::ManageServices);
        assert!(server
            .service_action("db".into(), "attach", Some("app".into()))
            .await
            .unwrap_err()
            .contains("set_env"));
        assert!(server
            .service_action("db".into(), "deprovision", None)
            .await
            .unwrap_err()
            .contains("Unsupported"));
        server
            .agent
            .capabilities
            .retain(|c| *c != Capability::ManageServices);
        server.agent.capabilities.push(Capability::CreateApp);
        let created = server
            .kaien_create_image_app(
                "example".into(),
                "example.test".into(),
                "app".into(),
                "1".into(),
                8080,
            )
            .await
            .unwrap();
        let app = server.find_app("example").unwrap();
        assert!(!app.deploy_token.is_empty());
        assert!(!created.contains(&app.deploy_token));
        assert!(server
            .kaien_create_app(
                "other".into(),
                "example.test".into(),
                "https://example.test/repo".into(),
                "main".into(),
                8080
            )
            .await
            .is_err());
        server.agent.capabilities.clear();
        let apps = server.kaien_list_apps().await.unwrap();
        assert!(apps.contains("example"));
        assert!(!apps.contains(&app.deploy_token));
        assert!(server
            .kaien_stop("example".into())
            .await
            .unwrap_err()
            .contains("lifecycle"));
        assert!(server
            .kaien_unset_env("example".into(), "KEY".into())
            .await
            .unwrap_err()
            .contains("set_env"));
        assert!(server
            .kaien_create_image_app(
                "demo".into(),
                "demo.test".into(),
                "app".into(),
                "1".into(),
                80
            )
            .await
            .unwrap_err()
            .contains("create_app"));
        server.agent.capabilities.push(Capability::SetEnv);
        server
            .kaien_set_env("example".into(), "KEY".into(), "hidden-value".into())
            .await
            .unwrap();
        let keys = server.kaien_env_keys("example".into()).await.unwrap();
        assert!(keys.contains("KEY") && !keys.contains("hidden-value"));
        assert_eq!(harness.state.db.list_env_vars(app.id).unwrap().len(), 1);
        server
            .kaien_unset_env("example".into(), "KEY".into())
            .await
            .unwrap();
        assert!(harness.state.db.list_env_vars(app.id).unwrap().is_empty());
        assert!(
            server.kaien_architecture().await.is_err(),
            "offline Docker must not be reported as an empty healthy inventory"
        );
        assert_eq!(server.kaien_list_services().await.unwrap(), "[]");
        let register =
            |s: &Server| s.register_service("db".into(), "postgres".into(), "16.6".into());
        assert!(register(&server).is_err());
        server.agent.capabilities.push(Capability::ManageServices);
        register(&server).unwrap();
        let runtime = server
            .service_action("db".into(), "runtime", None)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&runtime).unwrap()["managed"],
            false
        );
        server
            .agent
            .capabilities
            .retain(|c| *c != Capability::ManageServices);

        let report: serde_json::Value =
            serde_json::from_str(&server.kaien_list_routes().await.unwrap()).unwrap();
        assert_eq!(report["routes"], serde_json::json!({}));
        assert_eq!(report["proxy"], server.api_state.proxy.proxy_metrics());
        assert_eq!(report["proxy"]["available"], false);
    }

    #[test]
    fn tool_discovery_advertises_every_dispatchable_tool_once() {
        let advertised = tools();
        let names: HashSet<_> = advertised.iter().map(|tool| tool.name.as_ref()).collect();
        assert_eq!(advertised.len(), 48);
        assert_eq!(names.len(), advertised.len(), "tool names must be unique");
        for expected in [
            "kaien_connection_status",
            "kaien_project_sources",
            "kaien_project_plan",
            "kaien_project_apply",
            "kaien_project_status",
            "kaien_preview_list",
            "kaien_preview_create",
            "kaien_preview_migration_plan",
            "kaien_preview_migration_create",
            "kaien_preview_prepare",
            "kaien_preview_open",
            "kaien_preview_inspect",
            "kaien_preview_verify",
            "kaien_preview_request",
            "kaien_preview_approve",
            "kaien_preview_promote",
            "kaien_preview_rollback",
            "kaien_preview_destroy",
            "kaien_score_preview",
            "kaien_list_apps",
            "kaien_app_status",
            "kaien_app_drift",
            "kaien_create_app",
            "kaien_create_image_app",
            "kaien_deployments",
            "kaien_env_keys",
            "kaien_unset_env",
            "kaien_set_env",
            "kaien_deploy",
            "kaien_rollback",
            "kaien_stop",
            "kaien_restart",
            "kaien_deployment_receipts",
            "kaien_verify_receipt",
            "kaien_architecture",
            "kaien_list_services",
            "kaien_service_register",
            "kaien_service_runtime",
            "kaien_service_health",
            "kaien_service_provision",
            "kaien_service_backup",
            "kaien_service_restore",
            "kaien_service_attach",
            "kaien_service_detach",
            "kaien_service_upgrade",
            "kaien_list_routes",
            "kaien_server_metrics",
            "kaien_list_servers",
        ] {
            assert!(names.contains(expected), "missing {expected}");
        }
    }

    #[test]
    fn tool_schemas_reject_undeclared_arguments() {
        for tool in tools() {
            assert_eq!(
                tool.input_schema.get("additionalProperties"),
                Some(&serde_json::Value::Bool(false)),
                "{} accepts undeclared arguments",
                tool.name
            );
        }
    }
}
