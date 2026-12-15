//! Read-only checks. The ordinary config and state loaders migrate files, so
//! doctor deliberately uses neither. Never print TOML errors or secret values.
use anyhow::{anyhow, ensure, Result};
use kaien_state::{crypto, models::KaienConfig};
use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Default)]
struct Report {
    failures: usize,
}

impl Report {
    fn check(&mut self, label: &str, ok: bool) {
        self.failures += usize::from(!ok);
        println!("{}  {label}", if ok { "PASS" } else { "FAIL" });
    }
}

fn read_config(path: &Path) -> Result<KaienConfig> {
    ensure!(
        fs::symlink_metadata(path).is_ok_and(|m| m.is_file()),
        "Kaien config must be an accessible regular file"
    );
    let contents = fs::read_to_string(path).map_err(|_| anyhow!("Cannot read Kaien config"))?;
    toml::from_str(&contents).map_err(|_| anyhow!("Invalid Kaien config"))
}

fn private(path: &Path, directory: bool) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::symlink_metadata(path).is_ok_and(|meta| {
            let mode = meta.permissions().mode() & 0o777;
            if directory {
                meta.is_dir() && mode == 0o700
            } else {
                meta.is_file() && mode == 0o600
            }
        })
    }
    #[cfg(not(unix))]
    false
}

fn private_keys(dir: &Path) -> bool {
    let Ok(files) = fs::read_dir(dir) else {
        return false;
    };
    for file in files {
        let Ok(file) = file else {
            return false;
        };
        let path = file.path();
        if (path.extension().is_some_and(|ext| ext == "key")
            || file.file_name() == "acme_account.json")
            && !private(&path, false)
        {
            return false;
        }
    }
    private(&dir.join("default.key"), false)
}

fn usable_encryption_key(value: &str) -> bool {
    crypto::decode_encryption_key(value).is_ok_and(|key| key.iter().any(|b| *b != key[0]))
}

fn config_checks(config: &KaienConfig, path: &Path, report: &mut Report) {
    report.check("Config file 0600", private(path, false));
    report.check(
        "Config directory 0700",
        path.canonicalize()
            .ok()
            .and_then(|p| p.parent().map(|dir| private(dir, true)))
            .unwrap_or(false),
    );
    let data = &config.data_dir;
    report.check("State directory 0700", private(data, true));
    report.check(
        "State database 0600",
        private(&data.join("kaien.db"), false),
    );
    let certs = data.join("certs");
    report.check(
        "Certificate directory 0700 and key material 0600",
        private(&certs, true) && private_keys(&certs),
    );
    let signing = data.join("receipt.key");
    if matches!(signing.try_exists(), Ok(false)) {
        println!("WARN  Receipt key absent. Verify a signed deployment before release.");
    } else {
        report.check("Receipt key 0600", private(&signing, false));
    }
    report.check("Production ACME selected", !config.acme_staging);
    report.check(
        "Encryption key present and non-placeholder",
        usable_encryption_key(&config.encryption_key),
    );
    report.check(
        "CLI token set and legacy MCP key removed",
        config.cli_token.len() >= 32 && config.mcp_read_key.is_empty(),
    );
    let hash = &config.admin_password_hash;
    report.check(
        "Argon2id credential configured and empty password rejected",
        hash.starts_with("$argon2id$") && matches!(crypto::verify_password("", hash), Ok(false)),
    );
    println!("WARN  Password provenance requires operator review. Rotate any previously exposed credential.");
    report.check(
        "Trusted proxies are specific IP addresses",
        config.trusted_proxies.iter().all(|s| {
            s.parse::<IpAddr>()
                .is_ok_and(|ip| !ip.is_unspecified() && !ip.is_multicast())
        }),
    );
    if !config.trusted_proxies.is_empty() {
        println!("WARN  Verify each trusted proxy address against your upstream inventory.");
    }
    if std::env::var_os("TRUST_FORWARDED_FOR").is_some() {
        println!("WARN  TRUST_FORWARDED_FOR is obsolete. Kaien trusts client addresses from loopback only.");
    }
}

#[cfg(any(target_os = "linux", test))]
fn private_listener(port: u16, v4: &str, v6: &str) -> bool {
    let mut found = false;
    for line in v4.lines().chain(v6.lines()) {
        let mut cols = line.split_ascii_whitespace();
        let Some(local) = cols.nth(1) else {
            continue;
        };
        if cols.nth(1) != Some("0A") {
            continue;
        }
        let Some((addr, local_port)) = local.split_once(':') else {
            continue;
        };
        if u16::from_str_radix(local_port, 16) != Ok(port) {
            continue;
        }
        // Linux /proc/net/tcp{,6} encodes each 32-bit word in host byte order.
        let loopback = match addr.len() {
            8 => u32::from_str_radix(addr, 16)
                .is_ok_and(|ip| Ipv4Addr::from(ip.to_ne_bytes()).is_loopback()),
            32 => {
                addr.starts_with("000000000000000000000000")
                    && u32::from_str_radix(&addr[24..], 16)
                        .is_ok_and(|ip| ip.to_ne_bytes() == [0, 0, 0, 1])
            }
            _ => false,
        };
        if !loopback {
            return false;
        }
        found = true;
    }
    found
}

fn local_url(config: &KaienConfig) -> Result<reqwest::Url> {
    let domain = &config.domain;
    ensure!(domain.is_ascii() && !domain.is_empty() && domain.split('.').all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || c==b'-')), "Invalid admin DNS name");
    let url = reqwest::Url::parse(&format!(
        "https://{domain}:{}/api/system/health",
        config.https_port
    ))?;
    ensure!(url.domain().is_some(), "Expected an admin DNS name");
    Ok(url)
}

async fn live_checks(config: &KaienConfig, report: &mut Report) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        let v4 = fs::read_to_string("/proc/net/tcp")?;
        let v6 = match fs::read_to_string("/proc/net/tcp6") {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            other => other?,
        };
        report.check(
            "Admin listener is loopback-only",
            private_listener(config.admin_port, &v4, &v6),
        );
        report.check(
            "Internal proxy is loopback-only",
            private_listener(8080, &v4, &v6),
        );
        report.check(
            "MCP listener is loopback-only",
            private_listener(7800, &v4, &v6),
        );
    }
    #[cfg(not(target_os = "linux"))]
    report.check("Live listener verification requires Linux", false);

    let url = local_url(config)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .http1_only()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .resolve(
            url.domain().unwrap(),
            (Ipv4Addr::LOCALHOST, config.https_port).into(),
        )
        .build()?;
    let http = client
        .get(format!(
            "http://127.0.0.1:{}/api/system/health",
            config.http_port
        ))
        .header("Host", &config.domain)
        .send()
        .await;
    report.check(
        "Plain HTTP redirects to admin HTTPS",
        http.is_ok_and(|res| {
            res.status().is_redirection()
                && res.headers().get("location").is_some_and(|v| {
                    v.as_bytes()
                        == format!("https://{}/api/system/health", config.domain).as_bytes()
                })
        }),
    );
    let healthy = match client.get(url.clone()).send().await {
        Ok(res) if res.status().is_success() => res
            .json::<serde_json::Value>()
            .await
            .is_ok_and(|body| body["status"] == "ok"),
        _ => false,
    };
    report.check("Locally served admin HTTPS certificate and health", healthy);
    let miss = client
        .get(url)
        .header("Host", format!("{}.invalid", config.domain))
        .send()
        .await;
    report.check(
        "Admin host with appended suffix is unroutable",
        healthy && miss.is_ok_and(|res| matches!(res.status().as_u16(), 404 | 421 | 502)),
    );
    let denied = client
        .get(format!("http://127.0.0.1:{}/api/apps", config.admin_port))
        .send()
        .await;
    report.check(
        "Anonymous app listing is denied",
        denied.is_ok_and(|res| matches!(res.status().as_u16(), 401 | 403)),
    );
    println!("WARN  Check public DNS, remote agent exposure and restart continuity externally. A full controller restart also restarts the proxy.");
    Ok(())
}

pub async fn run(path: Option<PathBuf>, check_backup_config: bool) -> Result<()> {
    let path = path.unwrap_or_else(|| {
        if fs::symlink_metadata("kaien.toml").is_ok() {
            "kaien.toml".into()
        } else {
            "/etc/kaien/kaien.toml".into()
        }
    });
    let config = match read_config(&path) {
        Ok(config) => config,
        Err(e) => {
            println!("FAIL  {e}");
            return Err(e);
        }
    };
    if check_backup_config {
        ensure!(
            usable_encryption_key(&config.encryption_key),
            "Missing or invalid backup encryption key"
        );
        println!("PASS  Backup config parses and has a non-placeholder encryption key");
        return Ok(());
    }
    let mut report = Report::default();
    config_checks(&config, &path, &mut report);
    if live_checks(&config, &mut report).await.is_err() {
        report.check("Live checks could run with this host and domain", false);
    }
    ensure!(
        report.failures == 0,
        "{} readiness checks failed",
        report.failures
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn loopback_must_be_present_and_exclusive() {
        let local = "0: 0100007F:0F3C 00000000:0000 0A";
        assert!(private_listener(3900, local, ""));
        assert!(!private_listener(3901, local, ""));
        assert!(!private_listener(
            3900,
            local,
            "1: 00000000000000000000000000000000:0F3C 0000:0000 0A"
        ));
        assert!(!private_listener(
            3900,
            "0: 00000000:0F3C 00000000:0000 0A",
            ""
        ));
    }

    #[test]
    fn malformed_configs_are_redacted_and_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kaien.toml");
        fs::write(&path, "mcp_read_key = legacy-secret").unwrap();
        assert!(!format!("{:#}", read_config(&path).unwrap_err()).contains("legacy-secret"));
        assert_eq!(
            fs::read_to_string(path).unwrap(),
            "mcp_read_key = legacy-secret"
        );
    }

    #[tokio::test]
    async fn restore_check_validates_key_without_touching_live_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kaien.toml");
        let mut cfg = KaienConfig {
            data_dir: dir.path().join("missing"),
            encryption_key: crypto::generate_encryption_key(),
            ..Default::default()
        };
        fs::write(&path, toml::to_string(&cfg).unwrap()).unwrap();
        run(Some(path.clone()), true).await.unwrap();
        for bad in ["missing", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="] {
            cfg.encryption_key = bad.to_owned();
            fs::write(&path, toml::to_string(&cfg).unwrap()).unwrap();
            assert!(run(Some(path.clone()), true).await.is_err());
        }
        assert!(!cfg.data_dir.exists());
    }

    #[test]
    fn probes_cannot_redirect_to_an_external_address() {
        for domain in [
            "1.2.3.4",
            "0x7f000001",
            "admin.test@other.test",
            "example.test/foo",
        ] {
            let cfg = KaienConfig {
                domain: domain.into(),
                ..Default::default()
            };
            assert!(local_url(&cfg).is_err());
        }
    }

    #[test]
    #[cfg(unix)]
    fn config_check_never_migrates_or_chmods_secrets() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kaien.toml");
        let cfg = KaienConfig {
            data_dir: dir.path().to_owned(),
            mcp_read_key: "legacy-token".into(),
            ..Default::default()
        };
        let content = toml::to_string(&cfg).unwrap();
        fs::write(&path, &content).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let mut report = Report::default();
        config_checks(&read_config(&path).unwrap(), &path, &mut report);
        assert!(report.failures >= 5);
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o644);
    }
}
