use axum::response::sse::{Event, KeepAlive, Sse};
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use bollard::container::LogOutput;
use bollard::query_parameters::LogsOptionsBuilder;
use chrono::Utc;
use futures_util::StreamExt;
use kaien_state::models::{
    App, AppSource, AppStatus, BuildConfig, DeployTrigger, EncryptedEnvVar, HealthCheck,
    VolumeMount,
};
use serde::Deserialize;
use std::convert::Infallible;
use uuid::Uuid;

use crate::state::AppState;

// ── App list ──────────────────────────────────────────────────────────────────

pub async fn list_apps(State(state): State<AppState>) -> impl IntoResponse {
    match state.db.list_apps() {
        Ok(apps) => (StatusCode::OK, Json(serde_json::json!(apps))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

// ── Create app ────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
pub struct CreateAppRequest {
    pub name: String,
    pub domain: String,
    pub source: AppSource,
    pub build: Option<BuildConfig>,
    pub port: Option<u16>,
    pub server_id: Option<Uuid>,
    pub replicas: Option<u8>,
    pub health_check: Option<HealthCheck>,
    pub auto_deploy: Option<bool>,
    /// Bind mounts for the app's container. `VolumeMount` deserializes its
    /// fields directly (no constructor in the way), so a request can name a
    /// relative host path here without going through `VolumeMount::new` —
    /// re-checked below before it reaches `App`.
    pub volumes: Option<Vec<VolumeMount>>,
}

pub async fn create_app(
    State(state): State<AppState>,
    Json(req): Json<CreateAppRequest>,
) -> impl IntoResponse {
    match register_app(&state, req) {
        Ok(app) => (StatusCode::CREATED, Json(app)).into_response(),
        Err(error) => error.into_response(),
    }
}

/// Register an app through the same validation and TLS setup for HTTP and MCP.
/// Agent callers supply only the fields allowed by their tool contract.
pub fn register_app(state: &AppState, req: CreateAppRequest) -> Result<App, (StatusCode, String)> {
    register_with_revision(state, req, None)
}

pub(super) fn register_with_revision(
    state: &AppState,
    req: CreateAppRequest,
    revision: Option<&kaien_state::project::ProjectRevision>,
) -> Result<App, (StatusCode, String)> {
    let volumes = req.volumes.unwrap_or_default();
    for v in &volumes {
        if let Err(e) = v.validate_against_allowed_roots(&state.config.allowed_volume_roots) {
            return Err((StatusCode::BAD_REQUEST, e.to_string()));
        }
    }

    if !valid_app_name(&req.name) {
        return Err((
            StatusCode::BAD_REQUEST,
            "App name must be 1-63 lowercase letters, digits, or hyphens and cannot start or end with a hyphen".to_owned(),
        ));
    }
    if !valid_domains(&req.domain) {
        return Err((
            StatusCode::BAD_REQUEST,
            "Domain must be hostnames, each optionally with a path prefix (example.com/api), without a scheme, port, or query".to_owned(),
        ));
    }
    if req.replicas.unwrap_or(1) != 1 {
        return Err((
            StatusCode::BAD_REQUEST,
            "This release supports exactly one replica per app; multiple replicas are not silently ignored".to_owned(),
        ));
    }
    if let Some(check) = &req.health_check {
        if !check.path.starts_with('/')
            || check.path.contains("\r")
            || check.path.contains("\n")
            || check.retries == 0
            || check.retries > 100
            || check.timeout_secs == 0
            || check.timeout_secs > 300
            || check.interval_secs > 300
        {
            return Err((
                StatusCode::BAD_REQUEST,
                "Invalid health check bounds".to_owned(),
            ));
        }
    }
    if let Some(server_id) = req.server_id {
        match state.db.server_in_maintenance(server_id) {
            Ok(false) => (),
            Ok(true) => {
                return Err((
                    StatusCode::CONFLICT,
                    "Remote server is in maintenance".into(),
                ))
            }
            Err(_) => {
                return Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not check server maintenance".into(),
                ))
            }
        }
        if !matches!(req.source, AppSource::Image { .. }) {
            return Err((
                StatusCode::BAD_REQUEST,
                "Remote deployments require an image source".into(),
            ));
        }
        if !matches!(state.db.get_server(server_id), Ok(Some(_))) {
            return Err((
                StatusCode::BAD_REQUEST,
                "Remote server does not exist".to_owned(),
            ));
        }
    }
    if let Some(build) = &req.build {
        if build
            .dockerfile
            .as_deref()
            .is_some_and(|path| !safe_relative_path(path))
            || build.build_args.iter().any(|(key, _)| {
                key.is_empty()
                    || !key
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            })
        {
            return Err((
                StatusCode::BAD_REQUEST,
                "Invalid build configuration".to_owned(),
            ));
        }
    }
    match &req.source {
        AppSource::Git {
            url,
            branch,
            commit,
        } => {
            if url.trim().is_empty()
                || branch.trim().is_empty()
                || commit.as_ref().is_some_and(|commit| {
                    commit.len() != 40 || !commit.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
            {
                return Err((StatusCode::BAD_REQUEST, "Invalid Git source".to_owned()));
            }
        }
        AppSource::Image { image, tag, .. } => {
            if image.trim().is_empty() || (tag.trim().is_empty() && revision.is_none()) {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Image and tag are required".to_owned(),
                ));
            }
        }
        AppSource::Compose {
            git_url,
            branch,
            compose_file,
            ..
        } => {
            if git_url.trim().is_empty()
                || branch.trim().is_empty()
                || !safe_relative_path(compose_file)
            {
                return Err((StatusCode::BAD_REQUEST, "Invalid Compose source".to_owned()));
            }
        }
    }

    if req.port == Some(0) {
        return Err((StatusCode::BAD_REQUEST, "Port must be non-zero".to_owned()));
    }
    let domain = normalize_domains(&req.domain);
    let app = App {
        id: Uuid::new_v4(),
        server_id: req.server_id,
        name: req.name,
        domain: domain.clone(),
        source: req.source,
        build: req.build.unwrap_or_default(),
        port: req.port.unwrap_or(3000),
        replicas: req.replicas.unwrap_or(1),
        health_check: req.health_check,
        auto_deploy: req.auto_deploy.unwrap_or(false),
        volumes,
        memory_limit_mb: None,
        deploy_token: kaien_state::crypto::generate_session_token(),
        status: AppStatus::Idle,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        last_deployed_at: None,
    };

    state.db.register_project(&app, revision).map_err(|error| {
        if error.to_string().contains("UNIQUE constraint failed") {
            (
                StatusCode::CONFLICT,
                "App name or domain is already registered".to_string(),
            )
        } else {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to register app".to_string(),
            )
        }
    })?;

    // Entries in the store are visible to the certificate renewal loop.
    {
        let acme = state.acme.clone();
        let domain = domain.clone();
        tokio::spawn(async move {
            for host in route_hosts(&domain) {
                if let Err(e) = acme.provision(&host).await {
                    tracing::warn!("TLS provisioning failed for {}: {}", host, e);
                }
            }
        });
    }

    Ok(app)
}

// ── Reconcile repository-owned routing metadata ──────────────────────────────

#[derive(Deserialize)]
pub struct SyncAppRoutingRequest {
    pub domain: String,
    pub port: u16,
    pub health_check_path: Option<String>,
    pub auto_deploy: bool,
}

pub async fn sync_app_routing(
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
    Json(req): Json<SyncAppRoutingRequest>,
) -> impl IntoResponse {
    if kaien_orchestrator::deploy::app_busy(id) {
        return (StatusCode::CONFLICT, "Application is busy").into_response();
    }
    let _lock = kaien_orchestrator::deploy::lock_app(id).await;
    let app = match state.db.get_app(id) {
        Ok(Some(app)) => app,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    if req.port == 0 {
        return (StatusCode::BAD_REQUEST, "port must be greater than 0").into_response();
    }
    let routes: Vec<&str> = req
        .domain
        .split(',')
        .map(str::trim)
        .filter(|route| !route.is_empty())
        .collect();
    if routes.is_empty()
        || routes
            .iter()
            .any(|route| route.contains("://") || route.starts_with('/'))
    {
        return (StatusCode::BAD_REQUEST, "invalid domain route set").into_response();
    }
    if req
        .health_check_path
        .as_deref()
        .is_some_and(|path| !path.starts_with('/'))
    {
        return (
            StatusCode::BAD_REQUEST,
            "health_check_path must start with '/'",
        )
            .into_response();
    }

    // Exact route ownership is exclusive. Prefixes may intentionally coexist
    // (for example one app owns /api and another owns the host fallback).
    let requested: std::collections::HashSet<&str> = routes.iter().copied().collect();
    if requested.len() != routes.len() {
        return (StatusCode::BAD_REQUEST, "duplicate domain route").into_response();
    }
    let apps = match state.db.list_apps() {
        Ok(apps) => apps,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let conflict = apps
        .into_iter()
        .filter(|other| other.id != id)
        .find_map(|other| {
            other
                .domain
                .split(',')
                .map(str::trim)
                .find(|route| requested.contains(route))
                .map(str::to_string)
        });
    if let Some(route) = conflict {
        return (
            StatusCode::CONFLICT,
            format!("domain route '{route}' belongs to another app"),
        )
            .into_response();
    }

    // Resolve the serving address before persisting. If a running app cannot be
    // resolved, leave both the database and proxy unchanged and fail closed.
    let serving_addr = match &app.status {
        AppStatus::Running { container_ids, .. } => {
            if state
                .proxy
                .routes
                .sleepers
                .get()
                .and_then(|g| g.get(&app.domain))
                .is_some_and(|gate| !gate.is_ready())
            {
                return (
                    StatusCode::CONFLICT,
                    "Wake the application before changing routes",
                )
                    .into_response();
            }
            match kaien_orchestrator::resolve_container_addr(container_ids, req.port, &state.docker)
                .await
            {
                Ok(addr) => Some(addr),
                Err(e) => {
                    return (
                        StatusCode::CONFLICT,
                        format!("cannot reconcile a running app without an upstream: {e}"),
                    )
                        .into_response()
                }
            }
        }
        AppStatus::Building { .. } | AppStatus::Deploying { .. } => {
            return (
                StatusCode::CONFLICT,
                "cannot reconcile routes while a deployment is in progress",
            )
                .into_response()
        }
        AppStatus::Idle | AppStatus::Failed { .. } | AppStatus::Stopped { .. } => None,
    };

    let health_check = req.health_check_path.map(|path| HealthCheck {
        path,
        interval_secs: 5,
        timeout_secs: 3,
        retries: 18,
    });
    match state.db.update_app_routing(
        id,
        &req.domain,
        req.port,
        req.auto_deploy,
        health_check.as_ref(),
    ) {
        Ok(true) => {}
        Ok(false) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => return (StatusCode::CONFLICT, e.to_string()).into_response(),
    }

    if let Some(addr) = serving_addr {
        state
            .proxy
            .replace_routes(&app.domain, &req.domain, addr)
            .await;
    }

    // Register any newly introduced hostname with ACME. Provisioning is
    // asynchronous and does not weaken the atomic DB/proxy reconciliation.
    let acme = state.acme.clone();
    let domain = req.domain.clone();
    tokio::spawn(async move {
        acme.add_domain(domain.clone()).await;
        for host in route_hosts(&domain) {
            if let Err(e) = acme.provision(&host).await {
                tracing::warn!("TLS provisioning failed for {}: {}", host, e);
            }
        }
    });

    match state.db.get_app(id) {
        Ok(Some(updated)) => (StatusCode::OK, Json(serde_json::json!(updated))).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

// ── Reconcile repository-owned volumes ───────────────────────────────────────

/// Sets an existing app's volumes to exactly the given list.
///
/// Deliberately a sibling of `sync_app_routing`, not a field on it — see
/// `kaien_config::AppVolumesYaml`'s doc comment for why volumes are kept off
/// the routing reconcile surface. This handler has set, not merge,
/// semantics: whether "the manifest didn't mention volumes" should leave an
/// app's volumes untouched is decided by the caller choosing not to call
/// this endpoint at all (see `kaien apps sync-routing` in kaien-core),
/// since only the caller holding the manifest can tell an absent `volumes`
/// key apart from an explicit `volumes: []`.
#[derive(Deserialize)]
pub struct SyncAppVolumesRequest {
    pub volumes: Vec<VolumeMount>,
}

pub async fn sync_app_volumes(
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
    Json(req): Json<SyncAppVolumesRequest>,
) -> impl IntoResponse {
    for v in &req.volumes {
        if let Err(e) = v.validate_against_allowed_roots(&state.config.allowed_volume_roots) {
            return (StatusCode::BAD_REQUEST, e.to_string()).into_response();
        }
    }

    match state.db.update_app_volumes(id, &req.volumes) {
        Ok(true) => {}
        Ok(false) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }

    match state.db.get_app(id) {
        Ok(Some(updated)) => (StatusCode::OK, Json(serde_json::json!(updated))).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub(super) fn valid_app_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// A comma-separated route set: each entry a hostname, optionally followed by
/// a path prefix (`example.com/api`). Path routes are how one host is split
/// across apps, so they are accepted here as they are by `sync_app_routing`.
/// A scheme, port, query, fragment, whitespace, or `..` segment is not.
pub(super) fn valid_domains(domains: &str) -> bool {
    let mut count = 0;
    for route in domains.split(',').map(str::trim).filter(|d| !d.is_empty()) {
        count += 1;
        let (host, path) = match route.split_once('/') {
            Some((host, path)) => (host, Some(path)),
            None => (route, None),
        };
        if host.is_empty()
            || host.len() > 253
            || host.starts_with('.')
            || host.ends_with('.')
            || !host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'.')
        {
            return false;
        }
        if let Some(path) = path {
            if path.len() > 512
                || path.split('/').any(|segment| segment == "..")
                || !path.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/')
                })
            {
                return false;
            }
        }
    }
    count > 0 && count <= 20
}

/// Trim each route and lowercase its host. Paths keep their case: HTTP paths
/// are case-sensitive, and the proxy matches them as given.
fn normalize_domains(domains: &str) -> String {
    domains
        .split(',')
        .map(str::trim)
        .filter(|route| !route.is_empty())
        .map(|route| match route.split_once('/') {
            Some((host, path)) => format!("{}/{}", host.to_ascii_lowercase(), path),
            None => route.to_ascii_lowercase(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// The distinct hostnames in a route set, in first-seen order. Certificates
/// are issued per host, so a path route must never reach ACME as a "domain".
fn route_hosts(domains: &str) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for route in domains.split(',').map(str::trim).filter(|r| !r.is_empty()) {
        let host = route.split('/').next().unwrap_or(route).to_string();
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    hosts
}

fn safe_relative_path(path: &str) -> bool {
    let path = std::path::Path::new(path);
    !path.as_os_str().is_empty()
        && !path.is_absolute()
        && path.components().all(|component| {
            matches!(
                component,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
}

// ── Get / Delete app ──────────────────────────────────────────────────────────

pub async fn get_app(Path(id): Path<Uuid>, State(state): State<AppState>) -> impl IntoResponse {
    match state.db.get_app(id) {
        Ok(Some(app)) => (StatusCode::OK, Json(serde_json::json!(app))).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// Reveal the webhook credential only when the operator explicitly asks for
/// it. Ordinary app lists/details omit it, which keeps a compromised read-only
/// integration or an accidental response log from harvesting every token.
pub async fn get_deploy_token(
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    match state.db.get_app(id) {
        Ok(Some(app)) => (
            StatusCode::OK,
            Json(serde_json::json!({ "deploy_token": app.deploy_token })),
        )
            .into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
pub struct AppConfigQuery {
    #[serde(default)]
    pub redact_env: bool,
}

pub async fn get_app_config(
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
    Query(query): Query<AppConfigQuery>,
) -> impl IntoResponse {
    let app = match state.db.get_app(id) {
        Ok(Some(app)) => app,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    let server_name = if let Some(sid) = app.server_id {
        state.db.get_server(sid).ok().flatten().map(|s| s.name)
    } else {
        None
    };

    let env_vars = if query.redact_env {
        Vec::new()
    } else {
        state.db.list_env_vars(id).unwrap_or_default()
    };
    let env: Vec<String> = env_vars
        .into_iter()
        .map(|e| {
            format!(
                "{}={}",
                e.key,
                kaien_state::crypto::decode_encryption_key(&state.config.encryption_key)
                    .and_then(|key| kaien_state::crypto::decrypt(&e.value, &key))
                    .unwrap_or_else(|_| "********".into())
            )
        })
        .collect();

    let source = match app.source {
        kaien_state::models::AppSource::Git {
            url,
            branch,
            commit,
        } => kaien_config::AppSourceYaml::Git {
            url,
            branch,
            commit,
        },
        kaien_state::models::AppSource::Image {
            registry,
            image,
            tag,
        } => kaien_config::AppSourceYaml::Image {
            registry,
            image,
            tag,
        },
        kaien_state::models::AppSource::Compose {
            git_url,
            branch,
            compose_file,
            service_name,
        } => kaien_config::AppSourceYaml::Compose {
            git_url,
            branch,
            compose_file,
            service_name,
        },
    };

    let config = kaien_config::KaienYaml {
        name: app.name,
        server: server_name,
        domain: app.domain,
        port: app.port,
        auto_deploy: Some(app.auto_deploy),
        health_check_path: app.health_check.map(|health| health.path),
        source,
        env,
    };

    match config.to_yaml() {
        Ok(yaml) => (StatusCode::OK, yaml).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn delete_app(Path(id): Path<Uuid>, State(state): State<AppState>) -> impl IntoResponse {
    let _lock = kaien_orchestrator::deploy::lock_app(id).await;
    match state.db.bound_services(id) {
        Ok(bindings) if bindings.is_empty() => {}
        Ok(_) => return (StatusCode::CONFLICT, "detach managed services first").into_response(),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
    if let Ok(Some(app)) = state.db.get_app(id) {
        if let Err(error) = stop_app_containers(&app, &state).await {
            return (StatusCode::BAD_GATEWAY, error.to_string()).into_response();
        }
        state.proxy.remove_upstream(&app.domain).await;
    }
    match state.db.delete_app(id) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

// ── Deploy ────────────────────────────────────────────────────────────────────

pub async fn trigger_deploy(
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    let app = match state.db.get_app(id) {
        Ok(Some(a)) => a,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    queue_deployment(
        app,
        state,
        DeployTrigger::Manual {
            user: "admin".into(),
        },
    )
}

fn queue_deployment(app: App, state: AppState, trigger: DeployTrigger) -> axum::response::Response {
    if let Some(server_id) = app.server_id {
        match state.db.server_in_maintenance(server_id) {
            Ok(false) => (),
            Ok(true) => {
                return (StatusCode::CONFLICT, "Target server is in maintenance").into_response()
            }
            Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }
    let deployment_id = Uuid::new_v4();
    tokio::spawn(async move {
        if let Err(error) = kaien_orchestrator::deploy::deploy_with_id(
            &app,
            &state.docker,
            &state.proxy,
            &state.db,
            trigger,
            &state.config,
            deployment_id,
        )
        .await
        {
            tracing::error!(%deployment_id, "Deploy failed for {}: {error}", app.name);
        }
    });
    (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({
            "status": "deploying",
            "deployment_id": deployment_id,
        })),
    )
        .into_response()
}

// ── Stop ──────────────────────────────────────────────────────────────────────

pub async fn stop_app(Path(id): Path<Uuid>, State(state): State<AppState>) -> impl IntoResponse {
    let _lock = kaien_orchestrator::deploy::lock_app(id).await;
    let app = match state.db.get_app(id) {
        Ok(Some(a)) => a,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    if let Err(error) = stop_app_containers(&app, &state).await {
        return (StatusCode::BAD_GATEWAY, error.to_string()).into_response();
    }
    state.proxy.remove_upstream(&app.domain).await;

    let now = chrono::Utc::now();
    match state
        .db
        .update_app_status(id, AppStatus::Stopped { at: now })
    {
        Ok(_) => StatusCode::OK.into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

async fn stop_app_containers(app: &App, state: &AppState) -> anyhow::Result<()> {
    let AppStatus::Running { container_ids, .. } = &app.status else {
        return Ok(());
    };

    if let Some(server_id) = app.server_id {
        let server = state
            .db
            .get_server(server_id)?
            .ok_or_else(|| anyhow::anyhow!("remote server not found"))?;
        let key = kaien_state::crypto::decode_encryption_key(&state.config.encryption_key)?;
        let token = kaien_state::crypto::decrypt_secret(&server.agent_token, &key)?;
        let client = kaien_agent_client::AgentClient::new(server.agent_url, token)?;
        for container_id in container_ids {
            client.stop_container(container_id).await?;
            client.remove_container(container_id).await?;
        }
    } else {
        kaien_orchestrator::stop_containers(container_ids, &state.docker).await?;
    }
    Ok(())
}

pub async fn restart_app(Path(id): Path<Uuid>, State(state): State<AppState>) -> impl IntoResponse {
    trigger_deploy(Path(id), State(state)).await
}

// ── Log streaming (SSE) ───────────────────────────────────────────────────────

pub async fn stream_logs(Path(id): Path<Uuid>, State(state): State<AppState>) -> impl IntoResponse {
    let app = match state.db.get_app(id) {
        Ok(Some(a)) => a,
        _ => {
            let stream = futures_util::stream::once(async {
                Ok::<Event, Infallible>(Event::default().data("App not found"))
            });
            return Sse::new(stream)
                .keep_alive(KeepAlive::default())
                .into_response();
        }
    };

    let container_id = match &app.status {
        AppStatus::Running { container_ids, .. } => match container_ids.first() {
            Some(id) => id.clone(),
            None => return (StatusCode::CONFLICT, "App has no running container").into_response(),
        },
        _ => return (StatusCode::CONFLICT, "App is not running").into_response(),
    };

    if let Some(server_id) = app.server_id {
        let server = match state.db.get_server(server_id) {
            Ok(Some(server)) => server,
            _ => return (StatusCode::BAD_GATEWAY, "Remote server not found").into_response(),
        };
        let client = kaien_state::crypto::decode_encryption_key(&state.config.encryption_key)
            .and_then(|key| kaien_state::crypto::decrypt_secret(&server.agent_token, &key))
            .and_then(|token| kaien_agent_client::AgentClient::new(server.agent_url, token));
        let response = match client {
            Ok(client) => match client.get_logs_stream(&container_id).await {
                Ok(response) => response,
                Err(error) => return (StatusCode::BAD_GATEWAY, error.to_string()).into_response(),
            },
            Err(error) => return (StatusCode::BAD_GATEWAY, error.to_string()).into_response(),
        };
        let stream = response.bytes_stream().map(|chunk| {
            let line = chunk
                .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_string())
                .unwrap_or_default();
            Ok::<Event, Infallible>(Event::default().data(line))
        });
        return Sse::new(stream)
            .keep_alive(KeepAlive::default())
            .into_response();
    }

    let docker = state.docker.clone();

    let options = LogsOptionsBuilder::default()
        .follow(true)
        .stdout(true)
        .stderr(true)
        .tail("100")
        .build();

    let stream = docker.logs(&container_id, Some(options)).map(|chunk| {
        let line = match chunk {
            Ok(LogOutput::StdOut { message }) => {
                String::from_utf8_lossy(&message).trim().to_string()
            }
            Ok(LogOutput::StdErr { message }) => {
                String::from_utf8_lossy(&message).trim().to_string()
            }
            _ => String::new(),
        };
        Ok::<Event, Infallible>(Event::default().data(line))
    });

    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

// ── Deployments ───────────────────────────────────────────────────────────────

pub async fn list_deployments(
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    match state.db.list_deployments_summary(id) {
        Ok(logs) => (StatusCode::OK, Json(serde_json::json!(logs))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn get_deployment(
    Path((app_id, deploy_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    match state.db.get_deployment(deploy_id) {
        Ok(Some(log)) => {
            // Verify it belongs to this app
            if log.app_id != app_id {
                return StatusCode::NOT_FOUND.into_response();
            }
            (StatusCode::OK, Json(serde_json::json!(log))).into_response()
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn rollback_app(
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    let app = match state.db.get_app(id) {
        Ok(Some(app)) => app,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    match kaien_orchestrator::deploy::rollback_trigger(&state.db, id) {
        Ok(trigger) => queue_deployment(app, state, trigger),
        Err(error) => (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    }
}

pub async fn list_receipts(
    Path(app_id): Path<Uuid>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    match state.db.list_receipts(app_id, 50) {
        Ok(receipts) => Json(receipts).into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

pub fn verify_app_receipt(
    state: &AppState,
    app_id: Uuid,
    receipt_id: Uuid,
) -> anyhow::Result<Option<serde_json::Value>> {
    let Some(receipt) = state.db.get_receipt(app_id, receipt_id)? else {
        return Ok(None);
    };
    if let Some(remote) = &receipt.remote {
        let pinned = state.db.agent_key(remote.server_id)?;
        let same_server =
            state.db.get_app(app_id)?.and_then(|app| app.server_id) == Some(remote.server_id);
        let verified = same_server
            && pinned
                .as_deref()
                .is_some_and(|pin| kaien_state::receipts::verify(&receipt, pin));
        return Ok(Some(serde_json::json!({
            "receipt_id": receipt_id,
            "verified": verified,
            "server_id": remote.server_id,
            "signing_key_id": pinned,
            "attests": "the pinned agent observed this running image and published port, readiness is checked by the controller",
        })));
    }
    let signer =
        kaien_state::receipts::ReceiptSigner::load(&state.config.data_dir.join("receipt.key"))?;
    let key_id = signer.key_id();
    Ok(Some(serde_json::json!({
        "receipt_id": receipt_id,
        "verified": kaien_state::receipts::verify(&receipt, &key_id),
        "signing_key_id": key_id,
        "attests": "this instance asserts it performed this deployment; the signing key is held on this host",
    })))
}

pub async fn verify_receipt(
    Path((app_id, receipt_id)): Path<(Uuid, Uuid)>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    match verify_app_receipt(&state, app_id, receipt_id) {
        Ok(Some(verification)) => Json(verification).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response(),
    }
}

// ── Env vars ──────────────────────────────────────────────────────────────────

pub async fn list_env(Path(id): Path<Uuid>, State(state): State<AppState>) -> impl IntoResponse {
    match state.db.list_env_vars(id) {
        Ok(vars) => {
            let keys: Vec<&str> = vars.iter().map(|v| v.key.as_str()).collect();
            (StatusCode::OK, Json(serde_json::json!({ "keys": keys }))).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Deserialize)]
pub struct SetEnvRequest {
    pub key: String,
    pub value: String,
}

pub async fn set_env(
    Path(id): Path<Uuid>,
    State(state): State<AppState>,
    Json(req): Json<SetEnvRequest>,
) -> impl IntoResponse {
    let enc_key = match kaien_state::crypto::decode_encryption_key(&state.config.encryption_key) {
        Ok(k) => k,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    let encrypted_value = match kaien_state::crypto::encrypt(&req.value, &enc_key) {
        Ok(v) => v,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    let var = EncryptedEnvVar {
        id: Uuid::new_v4(),
        app_id: Some(id),
        service_id: None,
        key: req.key,
        value: encrypted_value,
        created_at: Utc::now(),
    };

    match state.db.set_env_var(&var) {
        Ok(_) => StatusCode::OK.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn delete_env(
    Path((id, key)): Path<(Uuid, String)>,
    State(state): State<AppState>,
) -> impl IntoResponse {
    match state.db.delete_env_var(id, &key) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_and_path_routes_are_valid_domains() {
        assert!(valid_domains("example.com"));
        assert!(valid_domains("example.com,www.example.com"));
        // Path routes are how one host is split across apps
        // (`sync_app_routing` has accepted them since routes became declarable).
        assert!(valid_domains("example.com/api"));
        assert!(valid_domains("example.com/webhooks/email,example.com"));
    }

    #[test]
    fn malformed_domains_are_rejected() {
        for bad in [
            "",
            "https://example.com",
            "example.com:443",
            "/api",
            "example.com/../admin",
            "example.com/a b",
            "example.com/api?x=1",
            "example.com/api#frag",
            "example.com\\api",
            ".example.com",
            "example.com./api",
        ] {
            assert!(!valid_domains(bad), "{bad:?} must be rejected");
        }
    }

    #[test]
    fn normalising_a_route_set_lowercases_hosts_but_not_paths() {
        assert_eq!(
            normalize_domains(" Example.COM/Api , WWW.example.com "),
            "example.com/Api,www.example.com"
        );
    }

    #[test]
    fn certificates_are_requested_once_per_host_never_for_a_path() {
        assert_eq!(
            route_hosts("example.com/api,example.com,www.example.com/x"),
            vec!["example.com".to_string(), "www.example.com".to_string()]
        );
    }
}
