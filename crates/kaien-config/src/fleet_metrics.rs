use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct HostMetrics {
    pub cpu_percent: Option<f64>,
    pub memory_used_mb: Option<u64>,
    pub memory_total_mb: Option<u64>,
    pub disk_used_gb: Option<f64>,
    pub disk_total_gb: Option<f64>,
    pub container_count: Option<u32>,
    // Omit absent fields when reconstructing a pre-0.20 signed observation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub architecture: Option<String>,
}

impl HostMetrics {
    pub fn validate(&self) -> Result<()> {
        if self.architecture.as_deref().is_some_and(|arch| {
            arch.is_empty()
                || arch.len() > 32
                || !arch.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        }) {
            bail!("invalid host architecture");
        }
        if self
            .cpu_percent
            .is_some_and(|v| !v.is_finite() || !(0.0..=100.0).contains(&v))
        {
            bail!("invalid CPU percentage");
        }
        match (self.memory_used_mb, self.memory_total_mb) {
            (None, None) => (),
            (Some(used), Some(total)) if total > 0 && used <= total => (),
            _ => bail!("invalid memory metrics"),
        }
        match (self.disk_used_gb, self.disk_total_gb) {
            (None, None) => (),
            (Some(used), Some(total))
                if used.is_finite()
                    && total.is_finite()
                    && used >= 0.0
                    && total > 0.0
                    && used <= total
                    && total <= f32::MAX as f64 => {}
            _ => bail!("invalid disk metrics"),
        }
        Ok(())
    }

    pub fn as_legacy(&self) -> Option<crate::types::ServerMetrics> {
        self.validate().ok()?;
        Some(crate::types::ServerMetrics {
            cpu_percent: self.cpu_percent? as f32,
            memory_used_mb: self.memory_used_mb?,
            memory_total_mb: self.memory_total_mb?,
            disk_used_gb: self.disk_used_gb? as f32,
            disk_total_gb: self.disk_total_gb? as f32,
            container_count: self.container_count?,
        })
    }
}

#[cfg(any(target_os = "linux", test))]
fn cpu_counters(stat: &str) -> Option<(u64, u64)> {
    let line = stat.lines().next()?;
    let mut fields = line.split_whitespace();
    if fields.next()? != "cpu" {
        return None;
    }
    // Guest times are already included in user and nice.
    let values = fields
        .take(8)
        .map(str::parse::<u64>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .ok()?;
    if values.len() < 4 {
        return None;
    }
    let idle = values[3].checked_add(*values.get(4).unwrap_or(&0))?;
    let total = values.iter().try_fold(0u64, |a, b| a.checked_add(*b))?;
    Some((total, idle))
}

#[cfg(any(target_os = "linux", test))]
fn cpu_percent(first: (u64, u64), second: (u64, u64)) -> Option<f64> {
    let total = second.0.checked_sub(first.0)?;
    let idle = second.1.checked_sub(first.1)?;
    if total == 0 || idle > total {
        return None;
    }
    Some((total - idle) as f64 / total as f64 * 100.0)
}

#[cfg(any(target_os = "linux", test))]
fn memory_metrics(info: &str) -> Option<(u64, u64)> {
    fn kib(info: &str, key: &str) -> Option<u64> {
        let mut lines = info
            .lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(k, _)| *k == key);
        let mut fields = lines.next()?.1.split_whitespace();
        let value = fields.next()?.parse().ok()?;
        if fields.next()? != "kB" || fields.next().is_some() || lines.next().is_some() {
            return None;
        }
        Some(value)
    }
    let total = kib(info, "MemTotal")?;
    let available = kib(info, "MemAvailable")?;
    if total < 1024 || available > total {
        return None;
    }
    Some(((total - available) / 1024, total / 1024))
}

#[cfg(any(target_os = "linux", test))]
fn disk_metrics(df: &str) -> Option<(f64, f64)> {
    let mut lines = df.lines();
    lines.next()?;
    let fields: Vec<_> = lines.next()?.split_whitespace().collect();
    if lines.any(|l| !l.trim().is_empty()) || fields.len() != 6 || fields[5] != "/" {
        return None;
    }
    let total = fields[1].parse::<u64>().ok()?;
    let used = fields[2].parse::<u64>().ok()?;
    let _available = fields[3].parse::<i64>().ok()?;
    let _percent = fields[4].strip_suffix('%')?.parse::<u64>().ok()?;
    if total == 0 || used > total {
        return None;
    }
    Some((used as f64 / 1_048_576.0, total as f64 / 1_048_576.0))
}

/// Blocking collection; call from a blocking executor.
pub fn collect_host_metrics(container_count: Option<u32>) -> HostMetrics {
    #[cfg(target_os = "linux")]
    {
        let read_cpu = || {
            std::fs::read_to_string("/proc/stat")
                .ok()
                .and_then(|s| cpu_counters(&s))
        };
        let first = read_cpu();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let cpu_percent = first.zip(read_cpu()).and_then(|(a, b)| cpu_percent(a, b));
        let memory = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|s| memory_metrics(&s));
        let disk = std::process::Command::new("df")
            .args(["-Pk", "/"])
            .env("LC_ALL", "C")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .and_then(|s| disk_metrics(&s));
        HostMetrics {
            cpu_percent,
            memory_used_mb: memory.map(|m| m.0),
            memory_total_mb: memory.map(|m| m.1),
            disk_used_gb: disk.map(|d| d.0),
            disk_total_gb: disk.map(|d| d.1),
            container_count,
            architecture: Some(
                match std::env::consts::ARCH {
                    "x86_64" => "amd64",
                    "aarch64" => "arm64",
                    other => other,
                }
                .into(),
            ),
        }
    }
    #[cfg(not(target_os = "linux"))]
    HostMetrics {
        container_count,
        ..HostMetrics::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn architecture_is_optional_on_legacy_signed_samples() {
        let wire = serde_json::to_string(&HostMetrics::default()).unwrap();
        assert!(!wire.contains("architecture"));
        let mut sample: HostMetrics = serde_json::from_str(&wire).unwrap();
        sample.architecture = Some("arm64".into());
        assert!(sample.validate().is_ok());
        assert!(serde_json::to_string(&sample).unwrap().contains("arm64"));
    }

    #[test]
    fn cpu_samples() {
        assert_eq!(cpu_counters("cpu 0 0 0 0"), Some((0, 0)));
        assert_eq!(cpu_percent((10, 5), (20, 15)), Some(0.0));
        assert_eq!(cpu_percent((10, 5), (20, 5)), Some(100.0));
        assert_eq!(cpu_percent((10, 5), (9, 4)), None);
        assert_eq!(cpu_percent((10, 5), (10, 5)), None);
        assert_eq!(cpu_percent((10, 5), (11, 8)), None);
        assert_eq!(cpu_counters("cpu 18446744073709551615 1 0 0"), None);
        assert_eq!(cpu_counters("cpu 1 bad 0 0"), None);
    }

    #[test]
    fn memory_and_disk_parsing() {
        assert_eq!(
            memory_metrics("MemTotal: 1024 kB\nMemAvailable: 1024 kB"),
            Some((0, 1))
        );
        assert_eq!(memory_metrics("MemTotal: 1024 kB"), None);
        assert_eq!(
            memory_metrics("MemTotal: 1024 kB\nMemAvailable: 2048 kB"),
            None
        );
        let df = "Filesystem 1024-blocks Used Available Capacity Mounted\n/dev/sda 1048576 0 1048576 0% /\n";
        assert_eq!(disk_metrics(df), Some((0.0, 1.0)));
        assert_eq!(disk_metrics("header\n/dev/sda bad 0 0 0% /"), None);
        assert_eq!(disk_metrics("header\n/dev/sda 0 0 0 0% /"), None);
    }

    #[test]
    fn validation_and_legacy() {
        let mut m = HostMetrics::default();
        assert!(m.validate().is_ok());
        assert!(m.as_legacy().is_none());
        m.cpu_percent = Some(f64::NAN);
        assert!(m.validate().is_err());
        m.cpu_percent = Some(0.0);
        m.memory_used_mb = Some(0);
        assert!(m.validate().is_err());
        m.memory_total_mb = Some(1);
        m.disk_used_gb = Some(0.0);
        m.disk_total_gb = Some(1.0);
        m.container_count = Some(0);
        assert!(m.as_legacy().is_some());
        m.disk_used_gb = Some(f64::INFINITY);
        assert!(m.validate().is_err());
    }
}
