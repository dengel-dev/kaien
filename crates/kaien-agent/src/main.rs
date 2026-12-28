mod config;
mod guard;

use anyhow::{Context, Result};
use axum::{
    body::Body,
    extract::{Path, State},
    http::{header::AUTHORIZATION, Request, StatusCode},
    middleware::{self, Next},
    response::{Response, Sse},
    routing::{delete, get, post},
    Json, Router,
};
use bollard::{
    container::LogOutput,
    models::{ContainerCreateBody, HostConfig, PortBinding},
    query_parameters::{
        CreateContainerOptionsBuilder, CreateImageOptionsBuilder, LogsOptionsBuilder,
        RemoveContainerOptionsBuilder, StopContainerOptionsBuilder,
    },
    Docker,
};
use config::{AgentConfig, TlsConfig};
use futures_util::StreamExt;
use guard::{check_container_access, ContainerAccess};
use kaien_config::types::{DeployResponse, HealthResponse, ServerMetrics};
use kaien_state::{
    app_fence::{AppFenceRequest, AppRuntime, SignedAppFence},
    fleet::{is_digest, AgentJob, AgentResult, FleetObservationRequest, SignedFleetObservation},
    receipts::ReceiptSigner,
};
use serde::Deserialize;
use std::{convert::Infallible, sync::Arc};
use tokio::net::TcpListener;
use tracing::{error, info};

struct AppState {
    docker: Docker,
    config: AgentConfig,
    signer: ReceiptSigner,
    job_store: Option<(uuid::Uuid, kaien_state::StateStore)>,
}

#[tokio::main]
async fn main() -> Result<()> {
    // Provide an explicit, stable package identity even when the optimizer
    // emits the short health-response version as separate instructions.
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--version")) {
        println!(concat!("kaien-agent ", env!("CARGO_PKG_VERSION")));
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();

    let key = std::env::var_os("AGENT_RECEIPT_KEY")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "/var/lib/kaien-agent/receipt.key".into());
    let signer = ReceiptSigner::load_or_create(&key)?;
    if std::env::args().nth(1).as_deref() == Some("--public-key") {
        println!("{}", signer.key_id());
        return Ok(());
    }

    let config = AgentConfig::from_env()?;
    info!("Agent configuration: {}", config.describe());

    let docker = Docker::connect_with_socket_defaults()?
        .negotiate_version()
        .await?;

    // Only agents explicitly configured with durable storage can accept jobs.
    // Enrollment IDs are assigned by the controller, after first registration.
    let job_store = match std::env::var("AGENT_JOB_SERVER_ID") {
        Ok(value) => {
            let id = uuid::Uuid::parse_str(&value).context("Invalid AGENT_JOB_SERVER_ID")?;
            anyhow::ensure!(!id.is_nil(), "Empty agent job server ID");
            let path = key.with_file_name("jobs.db");
            let store = kaien_state::StateStore::open(path)?;
            monitor_jobs(store.clone(), docker.clone()).await?;
            Some((id, store))
        }
        Err(std::env::VarError::NotPresent) => None,
        Err(e) => return Err(e.into()),
    };

    kaien_orchestrator::containers::ensure_agent_network(&docker).await?;

    let state = Arc::new(AppState {
        job_store,
        docker,
        config,
        signer,
    });

    let app = Router::new()
        .route("/jobs", post(handle_job))
        .route("/deploy", post(handle_deploy))
        .route("/stop", post(handle_stop))
        .route("/container/:id", delete(handle_remove))
        .route("/logs/:id", get(handle_logs))
        .route("/metrics", get(handle_metrics))
        .route("/observe", post(handle_observation))
        .route("/app-fence", post(handle_app_fence))
        .route("/health", get(handle_health))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        .with_state(state.clone());

    let addr: std::net::SocketAddr = format!("{}:{}", state.config.bind_addr, state.config.port)
        .parse()
        .context("invalid bind address")?;

    match &state.config.tls {
        TlsConfig::Enabled {
            cert_path,
            key_path,
            client_ca_path,
        } => {
            let tls = tls::server_config(cert_path, key_path, client_ca_path.as_deref())
                .await
                .context("loading agent TLS material")?;
            info!("Agent listening on https://{}", addr);
            axum_server::bind_rustls(addr, tls)
                .serve(app.into_make_service())
                .await?;
        }
        TlsConfig::Disabled => {
            // Only reachable on loopback; AgentConfig::validate refuses
            // plaintext on any other interface.
            info!("Agent listening on http://{} (loopback, plaintext)", addr);
            let listener = TcpListener::bind(addr).await?;
            axum::serve(listener, app).await?;
        }
    }

    Ok(())
}

async fn auth_middleware(
    State(state): State<Arc<AppState>>,
    req: Request<Body>,
    next: Next,
) -> Result<Response, StatusCode> {
    let auth_header = req
        .headers()
        .get(AUTHORIZATION)
        .and_then(|h| h.to_str().ok());

    if guard::is_authenticated(auth_header, &state.config.agent_token) {
        Ok(next.run(req).await)
    } else {
        // No detail in the response: which of missing, malformed or wrong is
        // information an attacker does not need.
        error!("Rejected an agent request with an invalid or missing token");
        Err(StatusCode::UNAUTHORIZED)
    }
}

/// Refuse operations on containers kaien did not create.
async fn authorize_container(state: &AppState, id: &str) -> Result<(), (StatusCode, String)> {
    match check_container_access(&state.docker, id, state.config.restrict_to_managed).await {
        ContainerAccess::Allowed => Ok(()),
        ContainerAccess::NotManaged => {
            error!("Refused operation on unmanaged container {}", id);
            Err((
                StatusCode::FORBIDDEN,
                format!(
                    "container {id} is not kaien-managed; the agent only operates on containers \
                     labelled {}=true",
                    guard::MANAGED_LABEL
                ),
            ))
        }
        ContainerAccess::Unknown => {
            Err((StatusCode::NOT_FOUND, format!("container {id} not found")))
        }
    }
}

// Only digest-pinned, stateless jobs are accepted. There are no controller
// secret snapshots to decrypt, and the agent never receives a controller key.
async fn monitor_jobs(db: kaien_state::StateStore, docker: Docker) -> Result<()> {
    use kaien_orchestrator::jobs::{cleanup_late_containers, reconcile};
    reconcile(&db, &docker, true, &[0; 32]).await?;
    tokio::spawn(async move {
        let mut ticks = 0;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            if reconcile(&db, &docker, false, &[0; 32]).await.is_err() {
                tracing::warn!("Remote job reconciliation deferred");
            }
            ticks += 1;
            if ticks == 15 {
                ticks = 0;
                if cleanup_late_containers(&db, &docker).await.is_err() {
                    tracing::warn!("Remote job cleanup deferred");
                }
            }
        }
    });
    Ok(())
}

async fn handle_job(
    State(state): State<Arc<AppState>>,
    Json(req): Json<kaien_state::remote_jobs::JobRequest>,
) -> Result<Json<kaien_state::remote_jobs::SignedJob>, StatusCode> {
    use kaien_orchestrator::jobs;
    use kaien_state::{
        jobs::JobStatus,
        remote_jobs::{JobAction, SignedJob},
    };
    let (host, db) = state
        .job_store
        .as_ref()
        .ok_or(StatusCode::NOT_IMPLEMENTED)?;
    if req.spec.placement.as_ref().map(|p| p.server_id) != Some(*host) {
        return Err(StatusCode::CONFLICT);
    }
    if req.action == JobAction::Probe {
        req.local_spec(&state.signer)
            .map_err(|_| StatusCode::CONFLICT)?;
        jobs::verify_remote_image(&state.docker, &req.spec)
            .await
            .map_err(|_| StatusCode::PRECONDITION_FAILED)?;
        let ready = kaien_state::remote_jobs::JobObservation {
            request: req,
            status: JobStatus::Planned,
            exit_code: None,
            logs: String::new(),
        };
        return SignedJob::signed_observation(ready, &state.signer)
            .map(Json)
            .map_err(|_| StatusCode::CONFLICT);
    }
    if req.action == JobAction::Stop
        && db
            .get_job_run(req.id)
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            .is_none()
    {
        jobs::ensure_job_container_absent(&state.docker, req.id)
            .await
            .map_err(|_| StatusCode::CONFLICT)?;
    }
    let dispatch = db
        .accept_agent_job(&req, &state.signer)
        .map_err(|_| StatusCode::CONFLICT)?;
    let id = req.id;
    if dispatch {
        // The lifetime of the HTTP connection is not the lifetime of the launch.
        let ledger = db.clone();
        let docker = state.docker.clone();
        tokio::spawn(async move {
            if jobs::start(&ledger, &docker, id, &[0; 32]).await.is_err() {
                tracing::warn!(job_id=%id,"Agent job launch did not complete");
            }
        });
    } else if req.action == JobAction::Stop {
        jobs::request_stop(db, id)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    }
    let mut run = db
        .get_job_run(id)
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
        .ok_or(StatusCode::NOT_FOUND)?;
    if run.status == JobStatus::Planned {
        // The durable reservation precedes the asynchronous Docker claim.
        run.status = JobStatus::Starting;
    }
    if run.status == JobStatus::Running && req.action == JobAction::Observe {
        // Never refresh "last observed" from an old SQLite running row when
        // Docker cannot confirm the exact owned runtime.
        run.logs = jobs::active_logs(db, &state.docker, &run, &[0; 32])
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    }
    // A terminal ledger entry can precede successful Docker cleanup. Do
    // not release a worker generation until the named runtime is gone.
    if run.finished_at.is_some() {
        jobs::ensure_job_container_absent(&state.docker, id)
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    }
    SignedJob::sign(req, &run, &state.signer)
        .map(Json)
        .map_err(|_| StatusCode::CONFLICT)
}

async fn handle_deploy(
    State(state): State<Arc<AppState>>,
    Json(request): Json<AgentJob>,
) -> Result<Json<AgentResult>, (StatusCode, String)> {
    let job = &request.job;
    if job.network != "bridge" {
        return Err((
            StatusCode::BAD_REQUEST,
            "Only bridge networking is allowed for managed deployments".into(),
        ));
    }
    if job.port == 0
        || job.app_name.is_empty()
        || !job
            .app_name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        || job
            .env
            .keys()
            .any(|key| key.is_empty() || key.contains(['=', '\0']))
    {
        return Err((StatusCode::BAD_REQUEST, "Invalid deployment job".into()));
    }

    let container_name = format!("{}-{}", job.app_name, job.job_id);

    // Prepare env
    let env: Vec<String> = job
        .env
        .iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect();

    let options = CreateContainerOptionsBuilder::default()
        .name(container_name.as_str())
        .build();

    // A newly registered agent must be able to deploy an image it has never
    // seen. Creating a container does not implicitly pull in the Docker API.
    // A rollback uses a retained Docker image ID, never a mutable registry tag.
    if !is_digest(&job.image) {
        let pull_options = CreateImageOptionsBuilder::default()
            .from_image(job.image.as_str())
            .build();
        let mut pull = state.docker.create_image(Some(pull_options), None, None);
        while let Some(result) = pull.next().await {
            if let Err(error) = result {
                // A failed refresh of a tag cannot silently run stale bytes.
                if !job
                    .image
                    .split_once('@')
                    .is_some_and(|(_, digest)| is_digest(digest))
                {
                    return Err((
                        StatusCode::BAD_GATEWAY,
                        format!("Image pull failed: {error}"),
                    ));
                }
                break;
            }
        }
    }
    let resolved = state
        .docker
        .inspect_image(&job.image)
        .await
        .ok()
        .and_then(|image| image.id)
        .filter(|id| is_digest(id))
        .ok_or((
            StatusCode::BAD_GATEWAY,
            "Cannot resolve deployment image".into(),
        ))?;
    if is_digest(&job.image) && job.image != resolved {
        return Err((StatusCode::CONFLICT, "Retained image ID changed".into()));
    }

    // Published to a Docker-assigned ephemeral port ("0"), never a fixed one.
    // A fixed port would collide with whatever this app's previous container
    // is still bound to, forcing the old one to be stopped before the new one
    // can even start — a guaranteed downtime window, and on host networking
    // (the old default) an outright failure to start at all. An ephemeral
    // port lets the new container start, and be health-checked, while the old
    // one keeps serving right up until traffic actually swaps.
    let container_port = format!("{}/tcp", job.port);
    let mut port_bindings = std::collections::HashMap::new();
    port_bindings.insert(
        container_port.clone(),
        Some(vec![PortBinding {
            host_ip: Some(state.config.publish_addr.clone()),
            host_port: Some("0".to_string()),
        }]),
    );

    use kaien_orchestrator::containers::{app_networking, network_alias, AGENT_NETWORK};
    let config = ContainerCreateBody {
        image: Some(resolved.clone()),
        env: Some(env),
        exposed_ports: Some(vec![container_port.clone()]),
        networking_config: app_networking(AGENT_NETWORK, network_alias(&job.app_name)),
        host_config: Some(HostConfig {
            network_mode: Some(AGENT_NETWORK.into()),
            port_bindings: Some(port_bindings),
            ..Default::default()
        }),
        labels: Some(std::collections::HashMap::from([
            (guard::MANAGED_LABEL.to_string(), "true".to_string()),
            ("kaien.app_id".to_string(), job.app_id.to_string()),
            ("kaien.app".to_string(), job.app_name.clone()),
            ("kaien.domain".to_string(), job.domain.clone()),
            ("kaien.port".to_string(), job.port.to_string()),
        ])),
        ..Default::default()
    };

    match state.docker.create_container(Some(options), config).await {
        Ok(response) => {
            if let Err(e) = state
                .docker
                .start_container(
                    &response.id,
                    None::<bollard::query_parameters::StartContainerOptions>,
                )
                .await
            {
                error!("Failed to start container: {}", e);
                let cleanup = RemoveContainerOptionsBuilder::default().force(true).build();
                if let Err(cleanup_error) = state
                    .docker
                    .remove_container(&response.id, Some(cleanup))
                    .await
                {
                    error!(
                        "Failed to remove container {} after start failure: {}",
                        response.id, cleanup_error
                    );
                }
                return Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    format!("Failed to start container: {}", e),
                ));
            }

            // HostConfig.PortBindings above named "0" — the port Docker
            // actually chose is only known by inspecting the running
            // container. Without this, the orchestrator has no address to
            // health-check or route traffic to.
            let observed = state
                .docker
                .inspect_container(
                    &response.id,
                    None::<bollard::query_parameters::InspectContainerOptions>,
                )
                .await
                .ok()
                .filter(|info| {
                    info.image.as_ref() == Some(&resolved)
                        && info.state.as_ref().and_then(|s| s.running) == Some(true)
                });
            let host_port = observed
                .and_then(|info| info.network_settings)
                .and_then(|ns| ns.ports)
                .and_then(|ports| ports.get(&container_port).cloned().flatten())
                .and_then(|bindings| bindings.into_iter().next())
                .and_then(|b| b.host_port)
                .and_then(|p| p.parse::<u16>().ok())
                .filter(|port| *port != 0);
            let Some(port) = host_port else {
                let cleanup = RemoveContainerOptionsBuilder::default().force(true).build();
                if let Err(err) = state
                    .docker
                    .remove_container(&response.id, Some(cleanup))
                    .await
                {
                    error!(
                        "Could not remove unverified container {}: {err}",
                        response.id
                    );
                }
                return Err((
                    StatusCode::BAD_GATEWAY,
                    "Unable to verify running image ID and published port".into(),
                ));
            };
            let receipt = request
                .sign_start(&state.signer, response.id.clone(), port, resolved)
                .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok(Json(AgentResult {
                response: DeployResponse {
                    success: true,
                    message: format!("Started container {}", response.id),
                    container_id: Some(response.id),
                    host_port,
                },
                receipt: Some(receipt),
            }))
        }
        Err(e) => {
            error!("Failed to create container: {}", e);
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Failed to create container: {}", e),
            ))
        }
    }
}

#[derive(Deserialize)]
struct StopPayload {
    container_id: String,
}

async fn handle_stop(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<StopPayload>,
) -> Result<StatusCode, (StatusCode, String)> {
    authorize_container(&state, &payload.container_id).await?;

    let options = StopContainerOptionsBuilder::default().t(10).build();

    match state
        .docker
        .stop_container(&payload.container_id, Some(options))
        .await
    {
        Ok(_) => Ok(StatusCode::OK),
        Err(bollard::errors::Error::DockerResponseServerError {
            status_code: 304, ..
        }) => {
            // Already stopped
            Ok(StatusCode::OK)
        }
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

async fn handle_remove(
    State(state): State<Arc<AppState>>,
    Path(container_id): Path<String>,
) -> Result<StatusCode, (StatusCode, String)> {
    authorize_container(&state, &container_id).await?;

    let options = RemoveContainerOptionsBuilder::default().force(true).build();

    match state
        .docker
        .remove_container(&container_id, Some(options))
        .await
    {
        Ok(_) => Ok(StatusCode::OK),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

async fn handle_logs(
    State(state): State<Arc<AppState>>,
    Path(container_id): Path<String>,
) -> Result<
    Sse<impl futures_util::Stream<Item = Result<axum::response::sse::Event, Infallible>>>,
    (StatusCode, String),
> {
    // Logs are as sensitive as the operations that mutate containers —
    // applications routinely print connection strings and tokens — so this is
    // scoped the same way rather than left open to any container id.
    authorize_container(&state, &container_id).await?;

    let options = LogsOptionsBuilder::default()
        .stdout(true)
        .stderr(true)
        .tail("50")
        .follow(true)
        .build();

    let stream = state.docker.logs(&container_id, Some(options));

    let sse_stream = stream.map(|log_result| {
        let msg = match log_result {
            Ok(LogOutput::StdOut { message }) => String::from_utf8_lossy(&message).to_string(),
            Ok(LogOutput::StdErr { message }) => String::from_utf8_lossy(&message).to_string(),
            Ok(LogOutput::Console { message }) => String::from_utf8_lossy(&message).to_string(),
            Ok(LogOutput::StdIn { .. }) => String::new(),
            Err(e) => format!("Error reading log: {}", e),
        };
        Ok(axum::response::sse::Event::default().data(msg))
    });

    Ok(Sse::new(sse_stream).keep_alive(axum::response::sse::KeepAlive::default()))
}

async fn measured_metrics(docker: &Docker) -> kaien_config::fleet_metrics::HostMetrics {
    let containers = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        docker.list_containers(None::<bollard::query_parameters::ListContainersOptions>),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .and_then(|containers| u32::try_from(containers.len()).ok());
    tokio::task::spawn_blocking(move || {
        kaien_config::fleet_metrics::collect_host_metrics(containers)
    })
    .await
    .unwrap_or_default()
}

async fn handle_metrics(
    State(state): State<Arc<AppState>>,
) -> Result<Json<ServerMetrics>, StatusCode> {
    measured_metrics(&state.docker)
        .await
        .as_legacy()
        .map(Json)
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)
}

async fn handle_app_fence(
    State(state): State<Arc<AppState>>,
    Json(request): Json<AppFenceRequest>,
) -> Result<Json<SignedAppFence>, StatusCode> {
    let opts = bollard::query_parameters::ListContainersOptionsBuilder::default()
        .all(true)
        .build();
    let containers = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        state.docker.list_containers(Some(opts)),
    )
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let app_id = request.app_id.to_string();
    let matches: Vec<_> = containers
        .iter()
        .filter(|container| {
            container.labels.as_ref().is_some_and(|labels| {
                labels.get("kaien.managed").is_some_and(|v| v == "true")
                    && labels.get("kaien.app_id").is_some_and(|v| v == &app_id)
            })
        })
        .collect();
    let count = u32::try_from(matches.len()).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let runtime = if let [container] = matches.as_slice() {
        if let Some(id) = container.id.as_deref() {
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                state.docker.inspect_container(
                    id,
                    None::<bollard::query_parameters::InspectContainerOptions>,
                ),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|info| {
                let labels = info.config.as_ref()?.labels.as_ref()?;
                if labels.get("kaien.managed")? != "true"
                    || labels.get("kaien.app_id")? != &app_id
                    || info.id.as_deref()? != id
                    || info.state.as_ref()?.running != Some(true)
                {
                    return None;
                }
                let port: u16 = labels.get("kaien.port")?.parse().ok()?;
                if port == 0 {
                    return None;
                }
                let digest = info.image?;
                if !is_digest(&digest) {
                    return None;
                }
                let bindings = info
                    .network_settings?
                    .ports?
                    .remove(&format!("{port}/tcp"))??;
                let mut ports = bindings
                    .iter()
                    .map(|b| b.host_port.as_ref()?.parse::<u16>().ok());
                let host_port = ports.next()??;
                if host_port == 0 || !ports.all(|p| p == Some(host_port)) {
                    return None;
                }
                Some(AppRuntime {
                    container_id: id.to_string(),
                    image_digest: digest,
                    host_port,
                })
            })
        } else {
            None
        }
    } else {
        None
    };
    SignedAppFence::sign_with_runtime(&request, count, runtime, &state.signer)
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn handle_observation(
    State(state): State<Arc<AppState>>,
    Json(request): Json<FleetObservationRequest>,
) -> Result<Json<SignedFleetObservation>, StatusCode> {
    let metrics = measured_metrics(&state.docker).await;
    SignedFleetObservation::sign(&request, env!("CARGO_PKG_VERSION"), metrics, &state.signer)
        .map(Json)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
}

async fn handle_health() -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        version: env!("CARGO_PKG_VERSION").to_string(),
    })
}

/// TLS setup for the agent listener.
mod tls {
    use anyhow::{bail, Context, Result};
    use axum_server::tls_rustls::RustlsConfig;
    use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
    use std::path::Path;
    use std::sync::Arc;

    /// Build a rustls config, optionally requiring client certificates.
    ///
    /// With `client_ca` set the agent will only complete a handshake with a
    /// peer presenting a certificate signed by that CA — so a stolen bearer
    /// token alone is not enough to reach the Docker socket.
    pub async fn server_config(
        cert_path: &Path,
        key_path: &Path,
        client_ca: Option<&Path>,
    ) -> Result<RustlsConfig> {
        let Some(ca_path) = client_ca else {
            return RustlsConfig::from_pem_file(cert_path, key_path)
                .await
                .context("loading agent certificate and key");
        };

        let certs = load_certs(cert_path)?;
        let key = load_key(key_path)?;
        let mut roots = rustls::RootCertStore::empty();
        for ca in load_certs(ca_path)? {
            roots
                .add(ca)
                .context("adding client CA certificate to the trust store")?;
        }

        let verifier = rustls::server::WebPkiClientVerifier::builder(Arc::new(roots))
            .build()
            .context("building the client certificate verifier")?;

        let config = rustls::ServerConfig::builder()
            .with_client_cert_verifier(verifier)
            .with_single_cert(certs, key)
            .context("building the agent TLS configuration")?;

        Ok(RustlsConfig::from_config(Arc::new(config)))
    }

    fn load_certs(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let certs: Result<Vec<_>, _> = CertificateDer::pem_slice_iter(&data).collect();
        let certs = certs.with_context(|| format!("parsing certificates in {}", path.display()))?;
        if certs.is_empty() {
            bail!("no certificates found in {}", path.display());
        }
        Ok(certs)
    }

    fn load_key(path: &Path) -> Result<PrivateKeyDer<'static>> {
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        PrivateKeyDer::pem_slice_iter(&data)
            .next()
            .transpose()
            .with_context(|| format!("parsing private key in {}", path.display()))?
            .with_context(|| format!("no private key found in {}", path.display()))
    }
}
