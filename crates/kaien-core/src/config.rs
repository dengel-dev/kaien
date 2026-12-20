use anyhow::{Context, Result};
use kaien_state::models::KaienConfig;
use std::path::PathBuf;

/// Load KaienConfig from kaien.toml in the current directory or /etc/kaien/kaien.toml.
pub fn load_config() -> Result<KaienConfig> {
    load_config_with_path().map(|(config, _)| config)
}

/// Load the config and report which file it came from.
///
/// Rewriting a config in place needs the path it was actually read from — the
/// cwd copy shadows /etc/kaien/kaien.toml, so writing to a guessed location can
/// silently edit a file the daemon never loads.
pub fn load_config_with_path() -> Result<(KaienConfig, PathBuf)> {
    let candidates = [
        PathBuf::from("kaien.toml"),
        PathBuf::from("/etc/kaien/kaien.toml"),
    ];

    for path in &candidates {
        if path.exists() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                    .with_context(|| format!("tightening permissions on {}", path.display()))?;
            }
            let content = std::fs::read_to_string(path)
                .with_context(|| format!("reading {}", path.display()))?;
            let mut config: KaienConfig =
                toml::from_str(&content).with_context(|| format!("parsing {}", path.display()))?;
            if migrate_legacy_mcp_key(&mut config) {
                save_config(&config, path).with_context(|| {
                    format!("migrating the legacy MCP credential in {}", path.display())
                })?;
                tracing::info!("Migrated the legacy MCP key to a hashed read-only agent");
            }
            tracing::info!("Loaded config from {}", path.display());
            return Ok((config, path.clone()));
        }
    }

    anyhow::bail!("No kaien.toml found. Run `kaien init` first.")
}

/// Write a file containing secrets, readable only by its owner.
///
/// The mode is applied at creation rather than chmod'd afterwards, so the
/// contents are never briefly world-readable. Existing files are tightened too,
/// since `mode()` only takes effect when the file is created.
pub fn write_secret_file(path: &std::path::Path, contents: &str) -> Result<()> {
    use std::io::Write;

    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);

    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }

    let mut file = options
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("tightening permissions on {}", path.display()))?;
    }

    file.write_all(contents.as_bytes())
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

pub fn save_config(config: &KaienConfig, path: &std::path::Path) -> Result<()> {
    let content = toml::to_string_pretty(config).context("serializing config")?;
    // Contains the encryption key, password hash, CLI token and MCP token
    // hashes — previously written at whatever the umask allowed, typically 0644.
    write_secret_file(path, &content).context("writing kaien.toml")?;
    Ok(())
}

/// Convert the pre-agent shared MCP credential into a read-only agent whose
/// stored value is not replayable. The presented token remains valid, so this
/// is a transparent upgrade for existing clients.
pub fn migrate_legacy_mcp_key(config: &mut KaienConfig) -> bool {
    if config.mcp_read_key.is_empty() {
        return false;
    }

    let token = std::mem::take(&mut config.mcp_read_key);
    let token_hash = kaien_state::agents::hash_token(&token);
    if !config
        .agents
        .iter()
        .any(|agent| agent.token_hash == token_hash)
    {
        let suffix = &token_hash[..12];
        config.agents.push(kaien_state::agents::AgentKey {
            id: format!("agt_legacy_{suffix}"),
            name: format!("legacy-readonly-{suffix}"),
            token_hash,
            capabilities: Vec::new(),
            created_at: chrono::Utc::now().to_rfc3339(),
        });
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_legacy_mcp_key_becomes_a_hashed_read_only_agent() {
        let token = "rmcp_r_legacy_token_fixture";
        let mut config = KaienConfig {
            mcp_read_key: token.to_string(),
            ..KaienConfig::default()
        };

        assert!(migrate_legacy_mcp_key(&mut config));
        assert!(config.mcp_read_key.is_empty());
        assert_eq!(config.agents.len(), 1);
        assert!(config.agents[0].capabilities.is_empty());
        assert!(kaien_state::agents::authenticate(token, &config.agents).is_some());
        assert!(!migrate_legacy_mcp_key(&mut config));
    }

    /// Configs written before `admin_aliases` existed must still parse, otherwise
    /// every running instance fails to boot on upgrade.
    #[test]
    fn config_without_admin_aliases_still_parses() {
        let legacy = r#"
domain = "admin.example.com"
admin_password_hash = "$2y$12$placeholder"
encryption_key = "0000000000000000000000000000000000000000000000000000000000000000"
acme_email = "admin@example.com"
acme_staging = false
mcp_read_key = "rmcp_r_placeholder"
data_dir = "/var/lib/kaien"
docker_socket = "/var/run/docker.sock"
http_port = 80
https_port = 443
admin_port = 3900
"#;

        let config: KaienConfig =
            toml::from_str(legacy).expect("a pre-admin_aliases config must still load");

        assert_eq!(config.domain, "admin.example.com");
        assert!(config.docker_init_apps.is_empty());
        assert!(!toml::to_string(&config)
            .unwrap()
            .contains("docker_init_apps"));
        let opted: KaienConfig =
            toml::from_str(&format!("{legacy}\ndocker_init_apps = ['api']")).unwrap();
        let reloaded: KaienConfig = toml::from_str(&toml::to_string(&opted).unwrap()).unwrap();
        assert_eq!(reloaded.docker_init_apps, ["api"]);
        assert!(
            config.admin_aliases.is_empty(),
            "an instance must not inherit any admin domain it did not configure"
        );
    }

    /// And when aliases are configured, they round-trip.
    #[test]
    fn config_with_admin_aliases_parses() {
        let with_aliases = r#"
domain = "admin.example.com"
admin_aliases = ["kaien.example.net", "panel.example.org"]
admin_password_hash = ""
encryption_key = ""
acme_email = "admin@example.com"
acme_staging = true
mcp_read_key = ""
data_dir = "/var/lib/kaien"
docker_socket = "/var/run/docker.sock"
http_port = 80
https_port = 443
admin_port = 3900
"#;

        let config: KaienConfig = toml::from_str(with_aliases).expect("config should parse");
        assert_eq!(
            config.admin_aliases,
            vec![
                "kaien.example.net".to_string(),
                "panel.example.org".to_string()
            ]
        );
    }
}

#[cfg(test)]
mod rotation_tests {
    use super::*;
    use kaien_state::models::KaienConfig;

    fn sample() -> KaienConfig {
        KaienConfig {
            domain: "kaien.example.com".into(),
            admin_password_hash: "$argon2id$v=19$m=19456,t=2,p=1$OLD".into(),
            encryption_key: "ab".repeat(16),
            acme_email: "ops@example.com".into(),
            acme_staging: false,
            cloudflare_api_token: Some("cf-token".into()),
            cloudflare_preview: None,
            admin_aliases: vec!["alias.example.com".into()],
            trusted_proxies: vec!["10.0.0.1".into()],
            allowed_volume_roots: Vec::new(),
            docker_init_apps: Vec::new(),
            project_sources: Default::default(),
            capacity: None,
            sleep: Default::default(),
            git_sources: Default::default(),
            preview_web: None,
            preview_sources: Default::default(),
            github_enabled: true,
            dengel_enabled: None,
            guided_by_default: true,
            registry_auth: Default::default(),
            cli_token: "kaien_cli_original".into(),
            agents: Vec::new(),
            egress_observation: false,
            egress_proxy_url: None,
            alert_webhook_url: None,
            mcp_read_key: "rmcp_r_original".into(),
            data_dir: "/var/lib/kaien".into(),
            docker_socket: "/var/run/docker.sock".into(),
            http_port: 80,
            https_port: 443,
            admin_port: 3900,
        }
    }

    /// Rotating the password must rewrite exactly one field.
    ///
    /// The reason this is worth a test: the only way to change a password used
    /// to be re-running `kaien init`, which mints a fresh encryption_key. That
    /// key decrypts every stored application environment variable, so replacing
    /// it silently destroys all of them. A rotation that touches anything but
    /// the hash is a data-loss bug, not a cosmetic one.
    #[test]
    fn rotating_the_password_preserves_every_other_field() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kaien.toml");

        let before = sample();
        save_config(&before, &path).unwrap();

        // What `kaien auth set-password` does.
        let mut rotated =
            toml::from_str::<KaienConfig>(&std::fs::read_to_string(&path).unwrap()).unwrap();
        rotated.admin_password_hash = "$argon2id$v=19$m=19456,t=2,p=1$NEW".into();
        save_config(&rotated, &path).unwrap();

        let after: KaienConfig = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();

        assert_ne!(after.admin_password_hash, before.admin_password_hash);

        assert_eq!(
            after.encryption_key, before.encryption_key,
            "encryption_key must survive rotation or every stored env var becomes unreadable"
        );
        assert_eq!(after.cli_token, before.cli_token);
        assert_eq!(after.mcp_read_key, before.mcp_read_key);
        assert_eq!(after.domain, before.domain);
        assert_eq!(after.admin_aliases, before.admin_aliases);
        assert_eq!(after.trusted_proxies, before.trusted_proxies);
        assert_eq!(after.cloudflare_api_token, before.cloudflare_api_token);
        assert_eq!(after.acme_email, before.acme_email);
        assert_eq!(after.acme_staging, before.acme_staging);
        assert_eq!(after.data_dir, before.data_dir);
        assert_eq!(after.admin_port, before.admin_port);
    }

    #[test]
    fn rotating_the_cli_token_preserves_the_password_hash() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kaien.toml");

        let before = sample();
        save_config(&before, &path).unwrap();

        let mut rotated =
            toml::from_str::<KaienConfig>(&std::fs::read_to_string(&path).unwrap()).unwrap();
        rotated.cli_token = "kaien_cli_rotated".into();
        save_config(&rotated, &path).unwrap();

        let after: KaienConfig = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();

        assert_eq!(after.cli_token, "kaien_cli_rotated");
        assert_eq!(after.admin_password_hash, before.admin_password_hash);
        assert_eq!(after.encryption_key, before.encryption_key);
    }

    /// A config holding the encryption key and password hash must never be
    /// group- or world-readable.
    #[cfg(unix)]
    #[test]
    fn a_written_config_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kaien.toml");

        // Pre-create it world-readable: `mode()` only applies on creation, so
        // this is the case that would otherwise stay 0644 after a rewrite.
        std::fs::write(&path, "placeholder").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        save_config(&sample(), &path).unwrap();

        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "got {mode:o}");
    }
}
