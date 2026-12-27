//! Reviewed, bounded container job manifests. Volumes are Docker named volumes.
//! Never put secrets in command arguments. Supply their environment names in secrets.

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::Path};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct JobPlacement {
    pub server_id: uuid::Uuid,
    pub agent_key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct JobSpec {
    /// Omitted for local plans. Approval binds both the host ID and its enrolled key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<JobPlacement>,
    pub name: String,
    pub image: String,
    pub command: Vec<String>,
    #[serde(default)]
    pub secrets: Vec<String>,
    #[serde(default)]
    pub volumes: Vec<JobVolume>,
    pub limits: JobLimits,
    pub timeout_secs: u32,
    #[serde(default)]
    pub network: JobNetwork,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct JobVolume {
    pub name: String,
    pub mount_path: String,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct JobLimits {
    pub memory_mb: u32,
    pub cpu_millis: u32,
    pub pids: u32,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobNetwork {
    #[default]
    None,
    /// Docker bridge networking permits outbound connections.
    Bridge,
}

pub fn name_valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && name.as_bytes()[0].is_ascii_lowercase()
        && name.as_bytes()[name.len() - 1].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn secret_valid(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && (name.as_bytes()[0].is_ascii_alphabetic() || name.as_bytes()[0] == b'_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

// Require an explicit registry and repository, with no tag or credentials.
fn image_valid(image: &str) -> bool {
    let Some((repo, digest)) = image.split_once("@sha256:") else {
        return false;
    };
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        || repo.len() > 255
    {
        return false;
    }
    let Some((registry, path)) = repo.split_once('/') else {
        return false;
    };
    if !(registry.contains('.') || registry.contains(':') || registry == "localhost") {
        return false;
    }
    let (host, port) = match registry.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (registry, None),
    };
    if port.is_some_and(|p| p.is_empty() || p.parse::<u16>().is_err() || p == "0")
        || host.split('.').any(|part| {
            part.is_empty()
                || part.starts_with('-')
                || part.ends_with('-')
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
    {
        return false;
    }
    !path.is_empty()
        && path.split('/').all(|part| {
            !part.is_empty()
                && part.as_bytes()[0].is_ascii_alphanumeric()
                && part.as_bytes()[part.len() - 1].is_ascii_alphanumeric()
                && part.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
                })
                && !part.contains("..")
        })
}

fn mount_valid(path: &str) -> bool {
    if path.len() > 4096
        || !path.starts_with('/')
        || path == "/"
        || path.contains('\0')
        || path
            .split('/')
            .skip(1)
            .any(|p| p.is_empty() || p == "." || p == "..")
    {
        return false;
    }
    // Reject special filesystem locations and socket targets even for named volumes.
    let denied = [
        "/proc", "/sys", "/dev", "/run", "/var/run", "/etc", "/boot", "/root",
    ];
    !denied.iter().any(|prefix| {
        path == *prefix
            || path
                .strip_prefix(prefix)
                .is_some_and(|s| s.starts_with('/'))
    }) && !path.split('/').any(|part| part.ends_with(".sock"))
}

impl JobSpec {
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(content: &str) -> Result<Self> {
        let spec: Self = serde_yaml::from_str(content).context("Failed to parse job manifest")?;
        spec.validate()?;
        Ok(spec)
    }

    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        let metadata = std::fs::metadata(path).context("Failed to inspect job manifest")?;
        ensure!(
            metadata.is_file() && metadata.len() <= 1024 * 1024,
            "Expected a regular job manifest of at most 1 MiB"
        );
        let content = std::fs::read_to_string(path).context("Failed to read job manifest")?;
        Self::from_str(&content)
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(target) = &self.placement {
            ensure!(
                !target.server_id.is_nil()
                    && target.agent_key.len() == 64
                    && target
                        .agent_key
                        .bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                "Remote placement requires a host ID and lowercase pinned agent key"
            );
            ensure!(
                self.secrets.is_empty() && self.volumes.is_empty(),
                "Remote jobs cannot borrow controller secrets or named volumes"
            );
        }
        ensure!(name_valid(&self.name), "Invalid job name");
        ensure!(
            image_valid(&self.image),
            "Image must be a fully qualified repository pinned by sha256 digest"
        );
        ensure!(
            !self.command.is_empty()
                && self.command.len() <= 128
                && !self.command[0].is_empty()
                && self.command.iter().map(|arg| arg.len()).sum::<usize>() <= 32768
                && self
                    .command
                    .iter()
                    .all(|arg| arg.len() <= 16384 && !arg.contains('\0')),
            "Invalid command argv"
        );
        ensure!(self.secrets.len() <= 128, "Too many secret names");
        let mut secrets = HashSet::new();
        for secret in &self.secrets {
            ensure!(
                secret_valid(secret) && secrets.insert(secret),
                "Invalid or duplicate secret name"
            );
        }
        ensure!(self.volumes.len() <= 32, "Too many volumes");
        let mut names = HashSet::new();
        let mut mounts = HashSet::new();
        for volume in &self.volumes {
            ensure!(
                name_valid(&volume.name) && names.insert(&volume.name),
                "Invalid or duplicate volume name"
            );
            ensure!(
                mount_valid(&volume.mount_path)
                    && volume.mount_path != "/tmp"
                    && !volume.mount_path.starts_with("/tmp/")
                    && !mounts.iter().any(|other: &&String| {
                        volume
                            .mount_path
                            .strip_prefix(other.as_str())
                            .is_some_and(|s| s.starts_with('/'))
                            || other
                                .strip_prefix(volume.mount_path.as_str())
                                .is_some_and(|s| s.starts_with('/'))
                    })
                    && mounts.insert(&volume.mount_path),
                "Invalid or duplicate volume mount path"
            );
        }
        ensure!(
            (16..=65536).contains(&self.limits.memory_mb),
            "Memory limit must be 16 to 65536 MiB"
        );
        ensure!(
            (10..=64000).contains(&self.limits.cpu_millis),
            "CPU limit must be 10 to 64000 millicores"
        );
        ensure!(
            (1..=4096).contains(&self.limits.pids),
            "PID limit must be 1 to 4096"
        );
        ensure!(
            (1..=86400).contains(&self.timeout_secs),
            "Timeout must be 1 to 86400 seconds"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid() -> JobSpec {
        JobSpec {
            placement: None,
            name: "worker-1".into(),
            image: format!("registry.example.org/team/worker@sha256:{}", "a".repeat(64)),
            command: vec!["/app/worker".into(), "--run".into()],
            secrets: vec!["API_TOKEN".into()],
            volumes: vec![JobVolume {
                name: "workspace".into(),
                mount_path: "/workspace".into(),
                read_only: false,
            }],
            limits: JobLimits {
                memory_mb: 512,
                cpu_millis: 1000,
                pids: 128,
            },
            timeout_secs: 300,
            network: JobNetwork::None,
        }
    }

    #[test]
    fn valid_round_trip_and_defaults() {
        let spec = valid();
        spec.validate().unwrap();
        let yaml = serde_yaml::to_string(&spec).unwrap();
        assert_eq!(JobSpec::from_str(&yaml).unwrap(), spec);
        let mut value = serde_yaml::to_value(&spec).unwrap();
        let mapping = value.as_mapping_mut().unwrap();
        for key in ["network", "secrets", "volumes"] {
            mapping.remove(serde_yaml::Value::String(key.into()));
        }
        let parsed = JobSpec::from_str(&serde_yaml::to_string(&value).unwrap()).unwrap();
        assert_eq!(parsed.network, JobNetwork::None);
        assert!(parsed.secrets.is_empty() && parsed.volumes.is_empty());
    }

    #[test]
    fn rejects_invalid_fields() {
        for image in ["worker:latest", "registry.example.org/worker:latest", "registry.example.org/worker@sha256:abc", "registry.example.org/worker@sha256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"] {
            let mut spec = valid();
            spec.image = image.into();
            assert!(spec.validate().is_err());
        }
        let mut spec = valid();
        spec.command.clear();
        assert!(spec.validate().is_err());
        spec = valid();
        spec.command.push("bad\0arg".into());
        assert!(spec.validate().is_err());
        spec = valid();
        spec.secrets.push("API_TOKEN".into());
        assert!(spec.validate().is_err());
        spec.secrets = vec!["TOKEN=value".into()];
        assert!(spec.validate().is_err());
        for path in [
            "/",
            "/a/../b",
            "/a//b",
            "/var/run/docker.sock",
            "/proc/test",
            "relative",
        ] {
            spec = valid();
            spec.volumes[0].mount_path = path.into();
            assert!(spec.validate().is_err());
        }
        spec = valid();
        spec.volumes.push(spec.volumes[0].clone());
        assert!(spec.validate().is_err());
        spec.volumes[1].name = "other".into();
        assert!(spec.validate().is_err());
        spec = valid();
        spec.limits.memory_mb = 0;
        assert!(spec.validate().is_err());
        spec = valid();
        spec.limits.cpu_millis = 0;
        assert!(spec.validate().is_err());
        spec = valid();
        spec.limits.pids = 0;
        assert!(spec.validate().is_err());
        spec = valid();
        spec.timeout_secs = 86401;
        assert!(spec.validate().is_err());
    }

    #[test]
    fn rejects_unknown_fields() {
        let yaml = serde_yaml::to_string(&valid()).unwrap();
        assert!(JobSpec::from_str(&(yaml + "routes: []\n")).is_err());
        let mut value = serde_yaml::to_value(valid()).unwrap();
        value["limits"]["extra"] = serde_yaml::Value::Bool(true);
        assert!(JobSpec::from_str(&serde_yaml::to_string(&value).unwrap()).is_err());
        let mut value = serde_yaml::to_value(valid()).unwrap();
        value["volumes"][0]["host_path"] = serde_yaml::Value::String("/".into());
        assert!(JobSpec::from_str(&serde_yaml::to_string(&value).unwrap()).is_err());
    }
}
