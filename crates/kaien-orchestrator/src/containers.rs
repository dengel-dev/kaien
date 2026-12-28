use anyhow::{Context, Result};
use bollard::{
    models::{
        ContainerCreateBody, EndpointSettings, HostConfig, Mount, MountTypeEnum,
        NetworkConnectRequest, NetworkCreateRequest, NetworkingConfig,
    },
    query_parameters::{
        CreateContainerOptionsBuilder, InspectContainerOptionsBuilder,
        RemoveContainerOptionsBuilder, StopContainerOptionsBuilder,
    },
    Docker,
};
use kaien_state::models::{App, HealthCheck};
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    time::Duration,
};
use tracing::{info, warn};
use uuid::Uuid;

const KAIEN_NETWORK: &str = "kaien";
const CONTAINER_LABEL: &str = "kaien.managed";

/// Ensure the kaien Docker bridge network exists. Called once on startup.
pub async fn ensure_network(docker: &Docker) -> Result<()> {
    ensure_bridge(docker, KAIEN_NETWORK).await
}

/// Keep agent workloads off the controller's local app and service network.
/// Docker's default bridge has no embedded DNS for service aliases.
pub const AGENT_NETWORK: &str = "kaien-agent";

pub async fn ensure_agent_network(docker: &Docker) -> Result<()> {
    ensure_bridge(docker, AGENT_NETWORK).await
}

async fn ensure_bridge(docker: &Docker, name: &str) -> Result<()> {
    let networks = docker
        .list_networks(None::<bollard::query_parameters::ListNetworksOptions>)
        .await?;
    if let Some(network) = networks.iter().find(|n| n.name.as_deref() == Some(name)) {
        anyhow::ensure!(
            network.driver.as_deref() == Some("bridge"),
            "expected a bridge network for {name}"
        );
        return Ok(());
    }

    info!("Creating Docker bridge network '{name}'");
    docker
        .create_network(NetworkCreateRequest {
            name: name.to_string(),
            driver: Some("bridge".to_string()),
            ..Default::default()
        })
        .await
        .with_context(|| format!("failed to create {name} network"))?;
    Ok(())
}

/// Derive a Docker network alias from an app name.
///
/// Docker requires an alias to be a valid DNS label, so an app name that is not
/// one would make `create_container` fail and break the deploy outright. Sanitize
/// rather than trust the name. Returns `None` when nothing usable survives, in
/// which case the container simply gets no alias — the previous behaviour, rather
/// than a failed deploy.
pub fn network_alias(app_name: &str) -> Option<String> {
    let sanitized: String = app_name
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();

    let alias: String = sanitized
        .trim_matches('-')
        .chars()
        .take(63)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string();

    (!alias.is_empty()).then_some(alias)
}

/// Attach only the derived app alias to a host-selected bridge.
pub fn app_networking(network: &str, alias: Option<String>) -> Option<NetworkingConfig> {
    alias.map(|alias| NetworkingConfig {
        endpoints_config: Some(HashMap::from([(
            network.to_string(),
            EndpointSettings {
                aliases: Some(vec![alias]),
                ..Default::default()
            },
        )])),
    })
}

/// Build the bind-mount list for an app's configured volumes.
///
/// Returns `None`, not `Some(vec![])`, when the app has no volumes.
/// `HostConfig.mounts` only serializes when set (`skip_serializing_if =
/// "Option::is_none"`), so `None` here is what keeps a container from an
/// app with no volumes byte-identical to a container from before volume
/// support existed — an empty-but-present `mounts` list would still be a
/// visible change to Docker even though it mounts nothing. See
/// `VolumeMount`'s doc comment for what a bind mount does and does not
/// restrict; this function only shapes it for the Docker API, it enforces
/// nothing.
fn volume_mounts(app: &App, allowed_roots: &[std::path::PathBuf]) -> Result<Option<Vec<Mount>>> {
    if app.volumes.is_empty() {
        return Ok(None);
    }

    // Confinement is re-checked here, against the filesystem, and not only
    // where the mount was stored. The stored check is lexical and a symlink
    // planted inside an allowed root defeats it; see
    // `VolumeMount::confirm_resolved_within_roots` for the escalation this
    // closes. Re-checking at mount time also covers a root that was removed
    // from the config after the mount was accepted - a deploy must obey the
    // policy in force now, not the one in force when someone ran a sync.
    for volume in &app.volumes {
        volume
            .confirm_resolved_within_roots(allowed_roots)
            .with_context(|| format!("refusing to start a container for app '{}'", app.name))?;
    }

    Ok(Some(
        app.volumes
            .iter()
            .map(|v| Mount {
                target: Some(v.container_path.clone()),
                source: Some(v.host_path.clone()),
                typ: Some(MountTypeEnum::BIND),
                read_only: Some(v.read_only),
                ..Default::default()
            })
            .collect(),
    ))
}

/// Start containers for an app and return their IDs.
///
/// The container name still carries the deployment id, so it is unique per deploy.
/// Addressability comes from a network alias derived from the app name instead, so
/// other containers on the kaien network can reach the app by a stable hostname
/// across redeploys.
///
/// Note: deploys are blue/green, so between the new container starting and the old
/// one being removed both hold the same alias and Docker DNS round-robins over the
/// two. Docker offers no way to add an alias to an existing endpoint, so narrowing
/// that window would mean disconnecting and reconnecting the new container — which
/// changes its IP and drops any connections the app has already opened. The
/// round-robin is the cheaper trade.
pub async fn start_containers(
    image: &str,
    app: &App,
    log_id: Uuid,
    docker: &Docker,
    env: Option<Vec<String>>,
    config: &kaien_state::models::KaienConfig,
) -> Result<Vec<String>> {
    start_with_services(image, app, log_id, docker, env, config, Vec::new()).await
}

pub(super) fn local_host_config(
    app: &App,
    config: &kaien_state::models::KaienConfig,
) -> Result<HostConfig> {
    let mounts = volume_mounts(app, &config.allowed_volume_roots)?;
    let memory_bytes = app.memory_limit_mb.map(|mb| i64::from(mb) * 1024 * 1024);
    Ok(HostConfig {
        network_mode: Some(KAIEN_NETWORK.to_string()),
        mounts,
        init: config.docker_init_apps.contains(&app.name).then_some(true),
        // Equal `memory` and `memory_swap` = no swap, so the cap is real.
        // `None` leaves both unset: an uncapped app's container is
        // unchanged.
        memory: memory_bytes,
        memory_swap: memory_bytes,
        ..Default::default()
    })
}

pub(crate) async fn start_with_services(
    image: &str,
    app: &App,
    log_id: Uuid,
    docker: &Docker,
    env: Option<Vec<String>>,
    config: &kaien_state::models::KaienConfig,
    service_networks: Vec<String>,
) -> Result<Vec<String>> {
    if app.replicas != 1 {
        anyhow::bail!(
            "app requests {} replicas, but this release supports exactly one; refusing to ignore the setting",
            app.replicas
        );
    }
    // No-op unless egress observation is enabled; an app's own proxy settings win.
    let env = crate::egress::with_proxy_env(env, config);
    let container_name = format!("kaien-{}-{}", app.name, log_id);

    let mut labels = HashMap::new();
    labels.insert(CONTAINER_LABEL.to_string(), "true".to_string());
    labels.insert("kaien.app".to_string(), app.id.to_string());
    labels.insert("kaien.name".to_string(), app.name.clone());
    labels.insert("kaien.domain".to_string(), app.domain.clone());
    labels.insert("kaien.port".to_string(), app.port.to_string());

    let alias = network_alias(&app.name);
    if alias.is_none() {
        warn!(
            "App name '{}' yields no valid DNS label; container will have no stable \
             network alias and can only be reached by IP",
            app.name
        );
    }

    let config = ContainerCreateBody {
        image: Some(image.to_string()),
        labels: Some(labels),
        env,
        networking_config: app_networking(KAIEN_NETWORK, alias.clone()),
        host_config: Some(local_host_config(app, config)?),
        ..Default::default()
    };

    let options = CreateContainerOptionsBuilder::default()
        .name(container_name.as_str())
        .build();

    let container = docker
        .create_container(Some(options), config)
        .await
        .context("failed to create container")?;

    // Docker API 1.41 permits only one network endpoint at creation.
    // Attach every private service network before starting the process.
    let startup: Result<()> = async {
        let mut attached = HashSet::from([KAIEN_NETWORK]);
        for network in &service_networks {
            if !attached.insert(network.as_str()) {
                continue;
            }
            docker
                .connect_network(
                    network,
                    NetworkConnectRequest {
                        container: container.id.clone(),
                        endpoint_config: Some(EndpointSettings::default()),
                    },
                )
                .await
                .with_context(|| {
                    format!("failed to attach container to service network {network}")
                })?;
        }
        docker
            .start_container(
                &container.id,
                None::<bollard::query_parameters::StartContainerOptions>,
            )
            .await
            .context("failed to start container")?;
        Ok(())
    }
    .await;

    if let Err(error) = startup {
        // Creation succeeded, so an attachment or start failure otherwise
        // leaves a managed container behind on every retry.
        let remove = RemoveContainerOptionsBuilder::default().force(true).build();
        if let Err(cleanup_error) = docker.remove_container(&container.id, Some(remove)).await {
            warn!(
                "Could not remove container {} after startup failure: {}",
                container.id, cleanup_error
            );
        }
        return Err(error);
    }

    match &alias {
        Some(alias) => info!(
            "Started container {} ({}) — reachable on the {} network as '{}'",
            container_name, container.id, KAIEN_NETWORK, alias
        ),
        None => info!("Started container {} ({})", container_name, container.id),
    }
    Ok(vec![container.id])
}

/// Warn about unclaimed app containers on this Docker host. Other agents,
/// services and job runners can share the daemon and the managed label.
pub async fn report_orphaned_containers(docker: &Docker, apps: &[App]) -> Result<usize> {
    let local: HashMap<_, _> = apps
        .iter()
        .filter(|app| app.server_id.is_none())
        .map(|app| (app.id.to_string(), &app.status))
        .collect();
    if local.is_empty() {
        return Ok(0);
    }
    let filters = HashMap::from([(
        "label".to_string(),
        vec![format!("{}=true", CONTAINER_LABEL)],
    )]);
    let opts = bollard::query_parameters::ListContainersOptionsBuilder::default()
        .all(true)
        .filters(&filters)
        .build();

    let containers = docker.list_containers(Some(opts)).await?;
    let mut count = 0;
    for container in containers {
        let Some(id) = container.id else { continue };
        let Some(app) = container
            .labels
            .as_ref()
            .and_then(|labels| labels.get("kaien.app"))
        else {
            continue;
        };
        let Some(status) = local.get(app) else {
            continue;
        };
        if matches!(status, kaien_state::models::AppStatus::Running { container_ids, .. } if container_ids.contains(&id))
        {
            continue;
        }
        // A failed deployment or an interrupted state write may leave the
        // previous revision serving. Never remove workloads based on a mismatch.
        warn!(app_id = %app, container_id = %id, "Unclaimed local app container. Check the serving revision and signed receipt before cleanup");
        count += 1;
    }
    Ok(count)
}

/// Stop and remove containers by ID.
pub async fn stop_containers(container_ids: &[String], docker: &Docker) -> Result<()> {
    let mut failed = Vec::new();
    let mut bridges = HashSet::new();
    for id in container_ids {
        let group = crate::imported::owned_bridge(docker, id).await?;
        if let Some(bridge) = &group {
            bridges.insert(bridge.clone());
        }
        let stop_opts = StopContainerOptionsBuilder::default().t(10).build();
        if let Err(e) = docker.stop_container(id, Some(stop_opts)).await {
            warn!("Failed to stop container {}: {}", id, e);
        }

        let rm_opts = RemoveContainerOptionsBuilder::default()
            .force(true)
            .v(group.is_some())
            .build();
        match docker.remove_container(id, Some(rm_opts)).await {
            Ok(())
            | Err(bollard::errors::Error::DockerResponseServerError {
                status_code: 404, ..
            }) => info!("Stopped and removed container {}", id),
            Err(error) => {
                warn!("Failed to remove container {}: {}", id, error);
                failed.push(id.as_str());
            }
        }
    }
    for bridge in bridges {
        crate::imported::remove_bridge(docker, &bridge).await?;
    }
    anyhow::ensure!(
        failed.is_empty(),
        "Could not remove containers: {}",
        failed.join(", ")
    );
    Ok(())
}

/// Resolve the first running container's IP address on the kaien network.
pub async fn resolve_container_addr(
    container_ids: &[String],
    port: u16,
    docker: &Docker,
) -> Result<SocketAddr> {
    let id = container_ids.first().context("no container IDs provided")?;

    let opts = InspectContainerOptionsBuilder::default()
        .size(false)
        .build();

    let info = docker
        .inspect_container(id, Some(opts))
        .await
        .context("failed to inspect container")?;

    let ip = info
        .network_settings
        .and_then(|ns| ns.networks)
        .and_then(|nets| {
            // Try kaien network first
            if let Some(net) = nets.get(KAIEN_NETWORK) {
                if let Some(ip) = &net.ip_address {
                    if !ip.is_empty() {
                        return Some(ip.clone());
                    }
                }
            }
            // Fallback to the first available IP
            nets.values()
                .find_map(|net| net.ip_address.as_ref().filter(|ip| !ip.is_empty()).cloned())
        })
        .context("could not resolve container IP")?;

    let addr: SocketAddr = format!("{}:{}", ip, port).parse()?;
    Ok(addr)
}

/// How long a deploy of an app with no `health_check` waits for the new
/// container to accept a TCP connection on its app port.
pub const LISTENER_WAIT: Duration = Duration::from_secs(60);

/// Wait until something accepts a TCP connection at `addr`, for at most
/// `within`.
///
/// This is the floor under every deploy whose app declares no
/// `health_check`. Without it, traffic moves to a container because it is
/// *running*, not because it is *listening*. A process that hangs before
/// binding its port was reported `Deploy complete`. The old container was
/// already drained and removed, so the proxy answered ConnectRefused until
/// someone redeployed by hand. Failing here instead leaves the old container
/// serving.
pub async fn wait_for_listener_at(addr: SocketAddr, within: Duration) -> Result<()> {
    let deadline = tokio::time::Instant::now() + within;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let attempt = remaining.min(Duration::from_secs(2));
        if let Ok(Ok(_)) = tokio::time::timeout(attempt, tokio::net::TcpStream::connect(addr)).await
        {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!(
                "nothing accepted a connection on {addr} within {}s",
                within.as_secs_f32()
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Wait for a container to pass its health check.
pub async fn wait_for_healthy(
    container_ids: &[String],
    health_check: &HealthCheck,
    port: u16,
    docker: &Docker,
) -> Result<()> {
    let addr = resolve_container_addr(container_ids, port, docker).await?;
    wait_for_healthy_at(addr, health_check).await
}

/// Wait for whatever is listening at `addr` to pass its health check.
///
/// Address-based rather than container-based, so it works equally for a local
/// container (resolved via Docker) and a remote agent's container (whose
/// address the orchestrator already knows and cannot inspect via Docker).
pub async fn wait_for_healthy_at(addr: SocketAddr, health_check: &HealthCheck) -> Result<()> {
    let url = format!("http://{}{}", addr, health_check.path);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(health_check.timeout_secs as u64))
        .build()
        .unwrap_or_default();

    for attempt in 0..health_check.retries {
        tokio::time::sleep(Duration::from_secs(health_check.interval_secs as u64)).await;
        info!(
            "Health check attempt {}/{} for {}",
            attempt + 1,
            health_check.retries,
            url
        );

        match client.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => {
                info!("Health check passed");
                return Ok(());
            }
            Ok(resp) => {
                warn!("Health check returned {}", resp.status());
            }
            Err(e) => {
                warn!("Health check failed: {}", e);
            }
        }
    }

    anyhow::bail!(
        "Health check failed after {} attempts",
        health_check.retries
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use kaien_state::models::{AppSource, AppStatus, BuildConfig, VolumeMount};

    /// A free loopback port with nothing listening on it.
    async fn unbound_addr() -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap()
    }

    /// The container runs, but nothing ever binds the app port. The wait must fail, and within its bound.
    #[tokio::test]
    async fn a_port_nothing_ever_binds_fails_the_listener_wait() {
        let addr = unbound_addr().await;
        let started = std::time::Instant::now();
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            wait_for_listener_at(addr, Duration::from_millis(600)),
        )
        .await
        .expect("the listener wait must end on its own bound");
        assert!(result.is_err(), "no listener must not pass");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// A process that binds a moment after the container starts is normal
    /// and must pass.
    #[tokio::test]
    async fn a_listener_that_binds_late_passes_the_listener_wait() {
        let addr = unbound_addr().await;
        let late = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(700)).await;
            let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
            let _ = listener.accept().await;
        });
        wait_for_listener_at(addr, Duration::from_secs(10))
            .await
            .expect("a late listener must pass");
        late.abort();
    }

    /// Minimal `App` for exercising `volume_mounts` — only `volumes` varies
    /// between callers, everything else is filler a bind-mount computation
    /// doesn't look at.
    fn test_app(volumes: Vec<VolumeMount>) -> App {
        App {
            id: Uuid::new_v4(),
            server_id: None,
            name: "test-app".into(),
            domain: "test-app.example.test".into(),
            source: AppSource::Image {
                registry: None,
                image: "nginx".into(),
                tag: "latest".into(),
            },
            build: BuildConfig::default(),
            port: 3000,
            replicas: 1,
            health_check: None,
            auto_deploy: false,
            volumes,
            memory_limit_mb: None,
            deploy_token: "tok".into(),
            status: AppStatus::Idle,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            last_deployed_at: None,
        }
    }

    #[tokio::test]
    async fn private_networks_attach_before_start_and_fail_closed() {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

        for fail_attach in [false, true] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                // Older Docker rejects multiple endpoints in the create body.
                // Simulate the HTTP API and assert every operation in order.
                for step in 0..4 {
                    let (stream, _) = listener.accept().await.unwrap();
                    let mut stream = BufReader::new(stream);
                    let mut request = String::new();
                    assert!(stream.read_line(&mut request).await.unwrap() > 0);
                    let mut size = 0;
                    loop {
                        let mut header = String::new();
                        assert!(stream.read_line(&mut header).await.unwrap() > 0);
                        if header == "\r\n" {
                            break;
                        }
                        if let Some(value) =
                            header.to_ascii_lowercase().strip_prefix("content-length:")
                        {
                            size = value.trim().parse::<usize>().unwrap();
                        }
                    }
                    let mut body = vec![0; size];
                    stream.read_exact(&mut body).await.unwrap();
                    let (status, response) = match step {
                        0 => {
                            assert!(request.contains("/containers/create?"), "{request}");
                            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                            let endpoints = body["NetworkingConfig"]["EndpointsConfig"]
                                .as_object()
                                .unwrap();
                            assert_eq!(endpoints.len(), 1);
                            assert_eq!(endpoints["kaien"]["Aliases"][0], "test-app");
                            ("201 Created", r#"{"Id":"test-container","Warnings":[]}"#)
                        }
                        1 | 2 => {
                            let network = if step == 1 {
                                "private-db"
                            } else {
                                "private-cache"
                            };
                            assert!(
                                request.contains(&format!("/networks/{network}/connect ")),
                                "{request}"
                            );
                            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                            assert_eq!(body["Container"], "test-container");
                            if step == 2 && fail_attach {
                                (
                                    "500 Internal Server Error",
                                    r#"{"message":"network unavailable"}"#,
                                )
                            } else {
                                ("200 OK", "")
                            }
                        }
                        _ if fail_attach => {
                            assert!(request.starts_with("DELETE "), "{request}");
                            assert!(request.contains("/containers/test-container?"), "{request}");
                            assert!(request.contains("force=true"), "{request}");
                            ("204 No Content", "")
                        }
                        _ => {
                            assert!(
                                request.contains("/containers/test-container/start"),
                                "{request}"
                            );
                            ("204 No Content", "")
                        }
                    };
                    let reply = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                        response.len()
                    );
                    stream.get_mut().write_all(reply.as_bytes()).await.unwrap();
                }
            });
            let docker = Docker::connect_with_http(
                &format!("http://{addr}"),
                2,
                bollard::API_DEFAULT_VERSION,
            )
            .unwrap();
            let result = start_with_services(
                "test:image",
                &test_app(vec![]),
                Uuid::new_v4(),
                &docker,
                None,
                &kaien_state::models::KaienConfig::default(),
                vec![
                    "private-db".into(),
                    "kaien".into(),
                    "private-db".into(),
                    "private-cache".into(),
                ],
            )
            .await;
            if fail_attach {
                assert!(result.unwrap_err().to_string().contains("private-cache"));
            } else {
                assert_eq!(result.unwrap(), vec!["test-container"]);
            }
            tokio::time::timeout(Duration::from_secs(3), server)
                .await
                .expect("Docker mock did not finish")
                .unwrap();
        }
    }

    #[test]
    fn init_is_opt_in_for_exact_local_app_names_only() {
        let app = test_app(vec![]);
        let mut config = kaien_state::models::KaienConfig::default();
        assert_eq!(local_host_config(&app, &config).unwrap().init, None);
        config.docker_init_apps = vec!["test".into(), "test-app-old".into(), "*".into()];
        assert_eq!(local_host_config(&app, &config).unwrap().init, None);
        config.docker_init_apps.push(app.name.clone());
        assert_eq!(local_host_config(&app, &config).unwrap().init, Some(true));
    }

    /// The property that matters most: an app with no volumes must not just
    /// produce a mount list Docker happens to ignore, it must produce no
    /// `mounts` field at all, so the created container is indistinguishable
    /// from one made before volume support existed.
    ///
    /// Passing no allowed roots here is deliberate: an app that asks for no
    /// volumes must be unaffected by the volume policy entirely, including
    /// on a server where the capability is switched off.
    #[test]
    fn no_volumes_produces_no_mounts_field_at_all() {
        let app = test_app(vec![]);
        assert_eq!(volume_mounts(&app, &[]).unwrap(), None);
    }

    #[test]
    fn a_volume_produces_the_expected_bind_including_read_only() {
        // Real directories, because `volume_mounts` now resolves the source
        // against the filesystem before handing it to the daemon.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        let current = root.join("artifacts").join("current");
        let scratch = root.join("scratch");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::create_dir(&scratch).unwrap();

        let app = test_app(vec![
            VolumeMount::new(current.to_str().unwrap(), "/app/bin", true).unwrap(),
            VolumeMount::new(scratch.to_str().unwrap(), "/scratch", false).unwrap(),
        ]);

        let mounts = volume_mounts(&app, &[root])
            .expect("a confined mount must be accepted")
            .expect("app with volumes must produce Some(..)");
        assert_eq!(mounts.len(), 2);

        assert_eq!(mounts[0].source.as_deref(), current.to_str());
        assert_eq!(mounts[0].target.as_deref(), Some("/app/bin"));
        assert_eq!(mounts[0].typ, Some(MountTypeEnum::BIND));
        assert_eq!(mounts[0].read_only, Some(true));

        assert_eq!(mounts[1].source.as_deref(), scratch.to_str());
        assert_eq!(mounts[1].target.as_deref(), Some("/scratch"));
        assert_eq!(mounts[1].typ, Some(MountTypeEnum::BIND));
        assert_eq!(mounts[1].read_only, Some(false));
    }

    /// The orchestrator must refuse to start the container, not start it
    /// with the escaping mount quietly dropped: a container that comes up
    /// without the artifact it was supposed to read is a silent failure, and
    /// one that comes up with the host root is worse.
    #[test]
    fn a_volume_escaping_its_allowed_root_refuses_the_whole_container() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("allowed");
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();

        let app = test_app(vec![VolumeMount::new(
            root.join("escape").to_str().unwrap(),
            "/app/bin",
            true,
        )
        .unwrap()]);

        let result = volume_mounts(&app, &[root]);
        assert!(
            result.is_err(),
            "a mount resolving outside its allowed root must refuse the container, \
             got {result:?}"
        );
    }

    #[test]
    fn alias_passes_through_a_name_that_is_already_a_dns_label() {
        assert_eq!(network_alias("dengel"), Some("dengel".to_string()));
        assert_eq!(
            network_alias("kira-dashboard"),
            Some("kira-dashboard".to_string())
        );
    }

    #[test]
    fn alias_lowercases_and_replaces_illegal_characters() {
        assert_eq!(
            network_alias("Email_Gateway"),
            Some("email-gateway".to_string())
        );
        assert_eq!(
            network_alias("api.example.org"),
            Some("api-example-org".to_string())
        );
        assert_eq!(network_alias("Grüße"), Some("gr--e".to_string()));
    }

    #[test]
    fn alias_trims_leading_and_trailing_separators() {
        // A DNS label may not start or end with a hyphen.
        assert_eq!(network_alias("_internal_"), Some("internal".to_string()));
        assert_eq!(network_alias("...app..."), Some("app".to_string()));
    }

    #[test]
    fn alias_truncates_to_a_legal_label_length() {
        let alias = network_alias(&"a".repeat(100)).expect("should produce an alias");
        assert_eq!(alias.len(), 63, "DNS labels are capped at 63 characters");

        // Truncation must not leave a trailing hyphen.
        let awkward = format!("{}-tail", "b".repeat(62));
        let alias = network_alias(&awkward).expect("should produce an alias");
        assert!(!alias.ends_with('-'), "got {alias:?}");
        assert!(alias.len() <= 63);
    }

    #[test]
    fn alias_is_none_when_nothing_usable_survives() {
        // Falling back to no alias keeps the deploy working; an invalid alias
        // would make create_container fail instead.
        assert_eq!(network_alias(""), None);
        assert_eq!(network_alias("___"), None);
        assert_eq!(network_alias("---"), None);
    }
}
