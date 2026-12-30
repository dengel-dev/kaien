use axum::{
    extract::State,
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse,
    },
    Json,
};
use bollard::{
    models::{ContainerStatsResponse, Network, PortSummary},
    query_parameters::{ListContainersOptions, ListNetworksOptions, StatsOptions},
    Docker,
};
use chrono::Utc;
use futures_util::{Stream, StreamExt};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::broadcast;

use crate::state::AppState;

#[cfg(test)]
mod tests;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ContainerNode {
    pub id: String,                 // Docker container ID (short)
    pub app_id: Option<uuid::Uuid>, // Kaien app UUID, when this is a managed app
    pub name: String,               // container name without leading /
    pub image: String,              // image name
    pub status: ContainerStatus,
    pub ports: Vec<PortMapping>,
    pub networks: Vec<String>, // network names this container is on
    pub cpu_percent: f64,
    pub memory_used_mb: u64,
    pub memory_limit_mb: u64,
    pub uptime_seconds: Option<u64>,
    pub kaien_domain: Option<String>, // domain from kaien labels if set
    pub position: NodePosition,       // x/y for layout (auto-calculated)
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ContainerStatus {
    pub state: ContainerState,
    pub health: Option<HealthState>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub enum ContainerState {
    Running,
    Stopped,
    Restarting,
    Exited { exit_code: i64 },
    Dead,
    Unknown,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub enum HealthState {
    Healthy,
    Unhealthy,
    Starting,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct PortMapping {
    pub container_port: u16,
    pub host_port: Option<u16>,
    pub protocol: String,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct NetworkEdge {
    pub id: String,
    pub source: String, // container ID
    pub target: String, // container ID
    pub network_name: String,
    pub label: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct NodePosition {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Serialize)]
pub struct ArchitectureGraph {
    pub nodes: Vec<ContainerNode>,
    pub edges: Vec<NetworkEdge>,
    pub alerts: Vec<ArchAlert>,
    pub last_updated: chrono::DateTime<Utc>,
}

#[derive(Debug, Serialize, Clone)]
pub struct ArchAlert {
    pub container_id: String,
    pub container_name: String,
    pub alert_type: AlertType,
    pub message: String,
}

#[derive(Debug, Serialize, Clone, PartialEq)]
pub enum AlertType {
    HighCpu,       // CPU > 80%
    HighMemory,    // Memory > 85%
    ContainerDown, // state is not Running
    Unhealthy,     // health check failing
    RestartLoop,   // restart count > 5
}

#[derive(Debug, Clone, Serialize)]
pub struct MetricsUpdate {
    pub container_id: String,
    pub cpu_percent: f64,
    pub memory_used_mb: u64,
    pub status: ContainerState,
    pub alerts: Vec<ArchAlert>,
}

// ── Handlers ──────────────────────────────────────────────────────────────────

pub async fn get_architecture(State(state): State<AppState>) -> impl IntoResponse {
    architecture_snapshot(&state, false)
        .await
        .map(Json)
        .map_err(|error| (axum::http::StatusCode::BAD_GATEWAY, error))
}

/// Agent snapshots include only containers associated with registered local apps.
/// Filter before computing edges, alerts and statistics to avoid exposing other workloads.
pub async fn architecture_snapshot(
    state: &AppState,
    managed_only: bool,
) -> Result<ArchitectureGraph, &'static str> {
    // 1. List all containers
    let mut containers = state
        .docker
        .list_containers(Some(ListContainersOptions {
            all: true,
            ..Default::default()
        }))
        .await
        .map_err(|_| "Container inventory unavailable")?;
    if managed_only {
        let local = state
            .db
            .list_apps()
            .map_err(|_| "App inventory unavailable")?
            .into_iter()
            .filter(|app| app.server_id.is_none())
            .map(|app| app.id.to_string())
            .collect::<std::collections::HashSet<_>>();
        containers.retain(|container| {
            container.labels.as_ref().is_some_and(|labels| {
                labels.get("kaien.managed").is_some_and(|v| v == "true")
                    && labels
                        .get("kaien.app_id")
                        .or_else(|| labels.get("kaien.app"))
                        .is_some_and(|id| local.contains(id))
            })
        });
    }

    // 2. List all networks
    let networks = state
        .docker
        .list_networks(Some(ListNetworksOptions::default()))
        .await
        .map_err(|_| "Network inventory unavailable")?;

    // 3. For each container: get stats and build node
    let docker = state.docker.clone();
    let mut nodes: Vec<ContainerNode> = futures_util::stream::iter(containers)
        .map(|container| {
            let docker = docker.clone();
            async move {
                let id = container.id.as_deref().unwrap_or("").to_string();
                let short_id = id.chars().take(12).collect::<String>();
                let stats = get_container_stats_single(&docker, &id).await;
                let name = container
                    .names
                    .as_ref()
                    .and_then(|n| n.first())
                    .map(|n| n.trim_start_matches('/').to_string())
                    .unwrap_or_else(|| short_id.clone());
                let state_str = container
                    .state
                    .as_ref()
                    .map(|s| format!("{:?}", s).to_lowercase())
                    .unwrap_or_else(|| "unknown".to_string());
                let container_state =
                    parse_container_state(&state_str, container.status.as_deref());
                let labels = container.labels.as_ref();
                let app_id = labels
                    .and_then(|l| l.get("kaien.app_id").or_else(|| l.get("kaien.app")))
                    .and_then(|id| uuid::Uuid::parse_str(id).ok());
                let kaien_domain = labels
                    .and_then(|l| l.get("kaien.domain").or_else(|| l.get("kaien.host")))
                    .cloned();
                let node_networks = container
                    .network_settings
                    .as_ref()
                    .and_then(|ns| ns.networks.as_ref())
                    .map(|nets| nets.keys().cloned().collect())
                    .unwrap_or_default();

                ContainerNode {
                    id: short_id,
                    app_id,
                    name,
                    image: container.image.clone().unwrap_or_default(),
                    status: ContainerStatus {
                        state: container_state,
                        health: None,
                    },
                    ports: parse_ports(container.ports.as_deref().unwrap_or_default()),
                    networks: node_networks,
                    cpu_percent: stats.cpu_percent,
                    memory_used_mb: stats.memory_used_mb,
                    memory_limit_mb: stats.memory_limit_mb,
                    uptime_seconds: None,
                    kaien_domain,
                    position: NodePosition { x: 0.0, y: 0.0 },
                }
            }
        })
        .buffer_unordered(16)
        .collect()
        .await;
    nodes.sort_by(|a, b| a.id.cmp(&b.id));

    // 4. Build edges from shared networks
    let edges = build_network_edges(&nodes, &networks);

    // 5. Auto-layout nodes
    let nodes = apply_layout(nodes);

    // 6. Detect alerts
    let alerts = detect_alerts(&nodes);

    Ok(ArchitectureGraph {
        nodes,
        edges,
        alerts,
        last_updated: Utc::now(),
    })
}

/// Metrics collected once and fanned out to every viewer.
///
/// Each SSE client previously ran its own polling loop, issuing one Docker
/// stats request per container every five seconds, sequentially. Load was
/// therefore viewers x containers, contending with deploys and health checks on
/// the same Docker socket. One collector makes it O(containers), flat in
/// viewers.
static METRICS: Lazy<broadcast::Sender<Vec<MetricsUpdate>>> =
    Lazy::new(|| broadcast::channel(32).0);

/// Whether a collector task is already running.
static COLLECTOR_RUNNING: AtomicBool = AtomicBool::new(false);

/// Start the shared collector if it is not already running.
///
/// It exits once the last viewer disconnects, so an idle kaien does no stats
/// polling at all.
fn ensure_collector(state: AppState) {
    if COLLECTOR_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }

    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        loop {
            interval.tick().await;

            if METRICS.receiver_count() == 0 {
                // Stay alive but do no Docker work. Stopping and resetting the
                // flag had a race where a new subscriber could observe the old
                // collector as running just before it exited, leaving that
                // subscriber with no collector at all.
                continue;
            }

            let containers = state
                .docker
                .list_containers(Some(ListContainersOptions {
                    all: true,
                    ..Default::default()
                }))
                .await
                .unwrap_or_default();

            // Concurrent rather than sequential: with enough containers a
            // sequential pass could not finish inside its own interval.
            let updates = futures_util::future::join_all(containers.into_iter().map(|container| {
                let docker = state.docker.clone();
                async move {
                    let id = container.id.as_deref().unwrap_or("").to_string();
                    let short_id = id.chars().take(12).collect::<String>();
                    let stats = get_container_stats_single(&docker, &id).await;

                    let state_str = container
                        .state
                        .as_ref()
                        .map(|s| format!("{:?}", s).to_lowercase())
                        .unwrap_or_else(|| "unknown".to_string());
                    let container_state =
                        parse_container_state(&state_str, container.status.as_deref());

                    let mem_percent = if stats.memory_limit_mb > 0 {
                        (stats.memory_used_mb as f64 / stats.memory_limit_mb as f64) * 100.0
                    } else {
                        0.0
                    };

                    let alerts = detect_single_container_alerts(
                        &short_id,
                        container
                            .names
                            .as_ref()
                            .and_then(|n| n.first())
                            .map(|n| n.trim_start_matches('/'))
                            .unwrap_or(""),
                        stats.cpu_percent,
                        mem_percent,
                        &container_state,
                    );

                    MetricsUpdate {
                        container_id: short_id,
                        cpu_percent: stats.cpu_percent,
                        memory_used_mb: stats.memory_used_mb,
                        status: container_state,
                        alerts,
                    }
                }
            }))
            .await;

            // One snapshot per interval. Sending one event per container made
            // the browser rebuild the entire nodes array once per container,
            // turning each cycle into O(containers²) UI work.
            let _ = METRICS.send(updates);
        }
    });
}

pub async fn stream_metrics(
    State(state): State<AppState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    // Subscribe before starting the collector, so it never sees zero receivers
    // and exits immediately.
    let mut rx = METRICS.subscribe();
    ensure_collector(state);

    let stream = async_stream::stream! {
        loop {
            match rx.recv().await {
                Ok(update) => {
                    if let Ok(data) = serde_json::to_string(&update) {
                        yield Ok(Event::default().data(data));
                    }
                }
                // A slow client fell behind; resume from the newest data
                // rather than dropping the connection.
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::debug!("Metrics subscriber lagged, skipped {skipped}");
                }
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    };

    Sse::new(stream).keep_alive(KeepAlive::default())
}

// ── Helpers ───────────────────────────────────────────────────────────────────

struct SimpleStats {
    cpu_percent: f64,
    memory_used_mb: u64,
    memory_limit_mb: u64,
}

async fn get_container_stats_single(docker: &Docker, id: &str) -> SimpleStats {
    let mut stats_stream = docker.stats(
        id,
        Some(StatsOptions {
            stream: false,
            ..Default::default()
        }),
    );

    if let Some(Ok(stats)) = stats_stream.next().await {
        calculate_stats(&stats)
    } else {
        SimpleStats {
            cpu_percent: 0.0,
            memory_used_mb: 0,
            memory_limit_mb: 0,
        }
    }
}

fn calculate_stats(stats: &ContainerStatsResponse) -> SimpleStats {
    let cpu_percent = calculate_cpu_percent(stats);
    let mem = stats.memory_stats.as_ref();
    let memory_used_mb = mem.and_then(|m| m.usage).unwrap_or(0) / 1024 / 1024;
    let memory_limit_mb = mem.and_then(|m| m.limit).unwrap_or(0) / 1024 / 1024;

    SimpleStats {
        cpu_percent,
        memory_used_mb,
        memory_limit_mb,
    }
}

fn calculate_cpu_percent(stats: &ContainerStatsResponse) -> f64 {
    let cpu = stats.cpu_stats.as_ref();
    let pre = stats.precpu_stats.as_ref();

    if let (Some(cpu), Some(pre)) = (cpu, pre) {
        let cpu_total = cpu
            .cpu_usage
            .as_ref()
            .and_then(|u| u.total_usage)
            .unwrap_or(0);
        let pre_total = pre
            .cpu_usage
            .as_ref()
            .and_then(|u| u.total_usage)
            .unwrap_or(0);
        let cpu_delta = (cpu_total as f64) - (pre_total as f64);

        let system_delta =
            (cpu.system_cpu_usage.unwrap_or(0) as f64) - (pre.system_cpu_usage.unwrap_or(0) as f64);
        let num_cpus = cpu.online_cpus.unwrap_or(1) as f64;

        if system_delta > 0.0 && cpu_delta > 0.0 {
            return (cpu_delta / system_delta) * num_cpus * 100.0;
        }
    }
    0.0
}

fn parse_container_state(state: &str, status: Option<&str>) -> ContainerState {
    match state {
        "running" => ContainerState::Running,
        "restarting" => ContainerState::Restarting,
        "exited" => {
            let exit_code = status.and_then(parse_exit_code).unwrap_or(0);
            ContainerState::Exited { exit_code }
        }
        "dead" => ContainerState::Dead,
        "paused" => ContainerState::Stopped,
        _ => ContainerState::Unknown,
    }
}

fn parse_exit_code(status: &str) -> Option<i64> {
    // Docker status string usually looks like "Exited (0) 5 seconds ago"
    status
        .split('(')
        .nth(1)
        .and_then(|s| s.split(')').next())
        .and_then(|s| s.parse().ok())
}

fn parse_ports(ports: &[PortSummary]) -> Vec<PortMapping> {
    ports
        .iter()
        .map(|p| PortMapping {
            container_port: p.private_port,
            host_port: p.public_port,
            protocol: format!("{:?}", p.typ).to_lowercase(),
        })
        .collect()
}

fn build_network_edges(nodes: &[ContainerNode], networks: &[Network]) -> Vec<NetworkEdge> {
    let mut edges = Vec::new();

    for network in networks {
        let network_name = network.name.as_deref().unwrap_or("");
        if network_name == "bridge" || network_name == "host" || network_name == "none" {
            continue;
        }

        let containers_on_network: Vec<&ContainerNode> = nodes
            .iter()
            .filter(|n| n.networks.iter().any(|network| network == network_name))
            .collect();

        // Create star topology from the first container on the network
        if containers_on_network.len() >= 2 {
            let source = containers_on_network[0];
            for target in &containers_on_network[1..] {
                edges.push(NetworkEdge {
                    id: format!("{}-{}-{}", network_name, source.id, target.id),
                    source: source.id.clone(),
                    target: target.id.clone(),
                    network_name: network_name.to_string(),
                    label: Some(network_name.to_string()),
                });
            }
        }
    }
    edges
}

fn apply_layout(mut nodes: Vec<ContainerNode>) -> Vec<ContainerNode> {
    let cols = 4;
    let x_spacing = 220.0;
    let y_spacing = 180.0;

    for (i, node) in nodes.iter_mut().enumerate() {
        node.position = NodePosition {
            x: (i % cols) as f64 * x_spacing + 50.0,
            y: (i / cols) as f64 * y_spacing + 50.0,
        };
    }
    nodes
}

fn detect_alerts(nodes: &[ContainerNode]) -> Vec<ArchAlert> {
    let mut alerts = Vec::new();
    for node in nodes {
        let mem_percent = if node.memory_limit_mb > 0 {
            (node.memory_used_mb as f64 / node.memory_limit_mb as f64) * 100.0
        } else {
            0.0
        };

        let node_alerts = detect_single_container_alerts(
            &node.id,
            &node.name,
            node.cpu_percent,
            mem_percent,
            &node.status.state,
        );
        alerts.extend(node_alerts);
    }
    alerts
}

fn detect_single_container_alerts(
    id: &str,
    name: &str,
    cpu: f64,
    mem_percent: f64,
    state: &ContainerState,
) -> Vec<ArchAlert> {
    let mut alerts = Vec::new();

    if cpu > 80.0 {
        alerts.push(ArchAlert {
            container_id: id.to_string(),
            container_name: name.to_string(),
            alert_type: AlertType::HighCpu,
            message: format!("High CPU: {:.1}%", cpu),
        });
    }

    if mem_percent > 85.0 {
        alerts.push(ArchAlert {
            container_id: id.to_string(),
            container_name: name.to_string(),
            alert_type: AlertType::HighMemory,
            message: format!("High Memory: {:.1}%", mem_percent),
        });
    }

    if *state != ContainerState::Running {
        alerts.push(ArchAlert {
            container_id: id.to_string(),
            container_name: name.to_string(),
            alert_type: AlertType::ContainerDown,
            message: format!("Container is not running: {:?}", state),
        });
    }

    alerts
}
