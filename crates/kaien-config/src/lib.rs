use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub mod compose_import;
pub mod fleet_metrics;
pub mod jobs;
pub mod score;
pub mod types;

/// Parses and manages kaien.yaml configuration files
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KaienYaml {
    pub name: String,
    pub server: Option<String>,
    pub domain: String,
    pub port: u16,
    pub auto_deploy: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health_check_path: Option<String>,
    pub source: AppSourceYaml,
    #[serde(default)]
    pub env: Vec<String>,
}

/// The repository-owned subset that may be reconciled onto an existing app.
///
/// This deliberately excludes source, build configuration and environment
/// values: syncing routing metadata must never rotate credentials, change the
/// image source, or otherwise turn a route repair into a deployment mutation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppRoutingYaml {
    pub name: String,
    #[serde(default)]
    pub domain: Option<String>,
    #[serde(default)]
    pub domains: Vec<String>,
    pub port: u16,
    pub health_check_path: Option<String>,
    pub auto_deploy: bool,
}

/// A host bind mount as written in a manifest. Mirrors
/// `kaien_state::models::VolumeMount` field-for-field; kept as its own type
/// here (the same way `AppSourceYaml` mirrors `AppSource`) because
/// `kaien-state` depends on `kaien-config`, not the other way around, so
/// this crate cannot borrow the state-side type. Whether a given mount is
/// safe to apply (absolute host path, ...) is not decided here — see
/// `VolumeMount::validate`, which every caller re-checks before writing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VolumeMountYaml {
    pub host_path: String,
    pub container_path: String,
    #[serde(default)]
    pub read_only: bool,
}

/// The repository-owned volumes subset that may be reconciled onto an
/// existing app.
///
/// Kept separate from `AppRoutingYaml` on purpose. That struct's own doc
/// comment already draws the line: routing reconciliation must never turn
/// a route repair into a deployment mutation, which is why it excludes
/// build configuration. A bind mount is a deployment-time container
/// concern in exactly the same sense build config is — it is read at
/// container creation (see `kaien_orchestrator::containers::volume_mounts`),
/// not applied live to a running container the way a domain or health
/// check path can be — and per `VolumeMount`'s own doc comment, a mount
/// grants whatever host filesystem access the Docker daemon has. Folding
/// `volumes` into `AppRoutingYaml`/`PATCH .../routing` would make an
/// endpoint named for routing capable of granting that access, which is
/// both a naming lie and a widening of what "sync routing" can do. A
/// sibling manifest section and a sibling `PATCH .../volumes` endpoint
/// keep the blast radius of each reconcile call legible from its name.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppVolumesYaml {
    pub name: String,
    /// `None` when the manifest has no `volumes` key at all. That is
    /// deliberately distinct from `Some(vec![])`, an explicit empty list:
    /// a manifest that says nothing about volumes must leave an existing
    /// app's volumes untouched, while one that says `volumes: []` must
    /// clear them. Collapsing the two (e.g. `#[serde(default)]` on a bare
    /// `Vec<VolumeMountYaml>`) would make every routing-only sync of an
    /// existing kaien.yaml silently wipe its volumes.
    #[serde(default)]
    pub volumes: Option<Vec<VolumeMountYaml>>,
}

impl AppVolumesYaml {
    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read {}", path.display()))?;
        Self::from_str(&content)
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(content: &str) -> Result<Self> {
        let config: Self =
            serde_yaml::from_str(content).context("Failed to parse volumes manifest")?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            anyhow::bail!("App name cannot be empty");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AppSourceYaml {
    #[serde(rename = "git")]
    Git {
        url: String,
        branch: String,
        commit: Option<String>,
    },
    #[serde(rename = "image")]
    Image {
        registry: Option<String>,
        image: String,
        tag: String,
    },
    #[serde(rename = "compose")]
    Compose {
        git_url: String,
        branch: String,
        compose_file: String,
        service_name: Option<String>,
    },
}

impl KaienYaml {
    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read {}", path.display()))?;
        Self::from_str(&content)
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(content: &str) -> Result<Self> {
        let config: Self = serde_yaml::from_str(content).context("Failed to parse kaien.yaml")?;
        config.validate()?;
        Ok(config)
    }

    pub fn to_yaml(&self) -> Result<String> {
        serde_yaml::to_string(self).context("Failed to serialize kaien.yaml")
    }

    pub fn validate(&self) -> Result<()> {
        if self.name.is_empty() {
            anyhow::bail!("App name cannot be empty");
        }
        if self.domain.is_empty() {
            anyhow::bail!("Domain cannot be empty");
        }
        if self.port == 0 {
            anyhow::bail!("Port must be greater than 0");
        }

        // Validate env list format (KEY=VALUE)
        for e in &self.env {
            if !e.contains('=') {
                anyhow::bail!("Invalid env var format '{}'. Expected KEY=VALUE", e);
            }
        }

        Ok(())
    }
}

impl AppRoutingYaml {
    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("Failed to read {}", path.display()))?;
        Self::from_str(&content)
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(content: &str) -> Result<Self> {
        let config: Self =
            serde_yaml::from_str(content).context("Failed to parse routing manifest")?;
        config.validate()?;
        Ok(config)
    }

    pub fn route_string(&self) -> Result<String> {
        self.validate()?;
        let routes = if self.domains.is_empty() {
            vec![self.domain.as_deref().unwrap_or_default()]
        } else {
            self.domains.iter().map(String::as_str).collect()
        };
        Ok(routes
            .into_iter()
            .map(str::trim)
            .collect::<Vec<_>>()
            .join(","))
    }

    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            anyhow::bail!("App name cannot be empty");
        }
        if self.port == 0 {
            anyhow::bail!("Port must be greater than 0");
        }
        if self.domain.is_some() && !self.domains.is_empty() {
            anyhow::bail!("Use either 'domain' or 'domains', not both");
        }

        let routes: Vec<&str> = if self.domains.is_empty() {
            vec![self.domain.as_deref().unwrap_or_default()]
        } else {
            self.domains.iter().map(String::as_str).collect()
        };
        if routes.iter().any(|route| route.trim().is_empty()) {
            anyhow::bail!("At least one non-empty domain route is required");
        }
        let mut unique = std::collections::HashSet::new();
        for route in routes {
            let route = route.trim();
            if route.contains(',') || route.contains("://") || route.starts_with('/') {
                anyhow::bail!("Invalid domain route '{route}'");
            }
            if !unique.insert(route) {
                anyhow::bail!("Duplicate domain route '{route}'");
            }
        }
        if let Some(path) = &self.health_check_path {
            if !path.starts_with('/') {
                anyhow::bail!("Health check path must start with '/'");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{AppRoutingYaml, AppVolumesYaml};

    #[test]
    fn routing_manifest_accepts_vertical_shape_and_ignores_non_routing_fields() {
        let manifest = AppRoutingYaml::from_str(
            r#"
name: amn-dashboard
server: app-node
domains:
  - amn.example.org/dashboard
  - amn.example.org/intake
port: 3000
health_check_path: /api/ready
auto_deploy: true
build:
  dockerfile: Dockerfile
env:
  required: [SURREAL_URL]
"#,
        )
        .expect("routing manifest");

        assert_eq!(
            manifest.route_string().unwrap(),
            "amn.example.org/dashboard,amn.example.org/intake"
        );
        assert_eq!(manifest.health_check_path.as_deref(), Some("/api/ready"));
    }

    #[test]
    fn routing_manifest_rejects_ambiguous_or_duplicate_routes() {
        let ambiguous = r#"
name: app
domain: app.example.com
domains: [app.example.com/api]
port: 3000
auto_deploy: true
"#;
        assert!(AppRoutingYaml::from_str(ambiguous).is_err());

        let duplicate = r#"
name: app
domains: [app.example.com/api, app.example.com/api]
port: 3000
auto_deploy: true
"#;
        assert!(AppRoutingYaml::from_str(duplicate).is_err());
    }

    /// A manifest with no `volumes` key at all must parse to `None`, not to
    /// an empty list — a caller reconciling volumes needs to tell "this
    /// manifest doesn't mention volumes" apart from "this manifest says
    /// there are none", and only `Option` preserves that distinction.
    #[test]
    fn volumes_manifest_with_no_volumes_key_parses_to_none() {
        let manifest = AppVolumesYaml::from_str(
            r#"
name: amn-dashboard
domain: amn.example.org
port: 3000
auto_deploy: true
"#,
        )
        .expect("volumes manifest");

        assert_eq!(manifest.volumes, None);
    }

    /// `volumes: []` is an explicit, present-but-empty list — distinct from
    /// the key being absent, and it must parse that way rather than also
    /// collapsing to `None`.
    #[test]
    fn volumes_manifest_with_explicit_empty_list_parses_to_some_empty() {
        let manifest = AppVolumesYaml::from_str(
            r#"
name: amn-dashboard
volumes: []
"#,
        )
        .expect("volumes manifest");

        assert_eq!(manifest.volumes, Some(vec![]));
    }

    /// The ordinary case: a manifest naming one or more mounts parses each
    /// field, defaulting `read_only` when the manifest omits it.
    #[test]
    fn volumes_manifest_parses_named_mounts() {
        let manifest = AppVolumesYaml::from_str(
            r#"
name: amn-dashboard
volumes:
  - host_path: /srv/kaien/artifacts/current
    container_path: /app/bin
    read_only: true
  - host_path: /srv/kaien/scratch
    container_path: /scratch
"#,
        )
        .expect("volumes manifest");

        let volumes = manifest.volumes.expect("volumes must be present");
        assert_eq!(volumes.len(), 2);
        assert_eq!(volumes[0].host_path, "/srv/kaien/artifacts/current");
        assert_eq!(volumes[0].container_path, "/app/bin");
        assert!(volumes[0].read_only);
        assert_eq!(volumes[1].host_path, "/srv/kaien/scratch");
        assert!(!volumes[1].read_only);
    }
}
