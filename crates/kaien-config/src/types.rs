use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// Shared data structures between Controller and Agent
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeployJob {
    pub job_id: Uuid,
    pub app_id: Uuid,
    pub app_name: String,
    pub image: String,
    pub port: u16,
    pub domain: String,
    pub aliases: Vec<String>,
    pub env: HashMap<String, String>,
    pub health_check_path: Option<String>,
    pub network: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeployResponse {
    pub success: bool,
    pub message: String,
    /// The container the agent started, so a failed health check can be
    /// cleaned up remotely rather than left running unreachable.
    #[serde(default)]
    pub container_id: Option<String>,
    /// The host port Docker assigned when publishing the container's port.
    ///
    /// Never a fixed port: a redeploy publishes to a fresh, Docker-assigned
    /// port precisely so the new container can start — and be health-checked
    /// — while the old one is still bound to its own port and still serving.
    /// That is what makes the traffic swap possible before the old container
    /// is stopped, rather than after.
    #[serde(default)]
    pub host_port: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerMetrics {
    pub cpu_percent: f32,
    pub memory_used_mb: u64,
    pub memory_total_mb: u64,
    pub disk_used_gb: f32,
    pub disk_total_gb: f32,
    pub container_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub ok: bool,
    pub version: String,
}
