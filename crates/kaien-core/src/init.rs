use anyhow::Result;
use kaien_state::{
    agents::{generate_token, hash_token, AgentKey},
    crypto::{generate_encryption_key, hash_password},
    models::KaienConfig,
};
use std::{
    io::{self, Write},
    path::PathBuf,
};
use uuid::Uuid;

/// Interactive `kaien init` wizard.
/// Prompts the user for required values and writes kaien.toml.
pub async fn run_init() -> Result<()> {
    let config_path = PathBuf::from("kaien.toml");
    anyhow::ensure!(
        !config_path.try_exists()?
            && !std::path::Path::new("/etc/kaien/kaien.toml").try_exists()?,
        "An existing Kaien config was found. Use kaien auth to rotate credentials."
    );
    println!("\n{}", crate::brand::setup());

    let domain = prompt("Admin domain (e.g. kaien.yourdomain.com): ")?;
    let acme_email = prompt("ACME email (for Let's Encrypt notifications): ")?;
    let staging_input = prompt("Use Let's Encrypt staging? (y/N): ")?;
    let acme_staging = staging_input.to_lowercase().starts_with('y');

    let password = prompt_password("Admin password: ")?;
    let password_confirm = prompt_password("Confirm password: ")?;

    anyhow::ensure!(
        !password.trim().is_empty(),
        "Admin password cannot be empty."
    );
    if password != password_confirm {
        anyhow::bail!("Passwords do not match.");
    }

    println!("\n  Hashing password...");
    let admin_password_hash =
        tokio::task::spawn_blocking(move || hash_password(&password)).await??;

    let encryption_key = generate_encryption_key();

    // Shown once. Only its digest is persisted, so reading kaien.toml does not
    // yield a credential that can be replayed against the MCP control plane.
    let mcp_read_token = generate_token();
    let initial_agent = AgentKey {
        id: format!("agt_{}", Uuid::new_v4().simple()),
        name: "initial-readonly".to_string(),
        token_hash: hash_token(&mcp_read_token),
        capabilities: Vec::new(),
        created_at: chrono::Utc::now().to_rfc3339(),
    };

    let config = KaienConfig {
        domain: domain.clone(),
        admin_password_hash,
        encryption_key,
        acme_email,
        acme_staging,
        cloudflare_api_token: None,
        cloudflare_preview: None,
        admin_aliases: Vec::new(),
        trusted_proxies: Vec::new(),
        // Volume mounts stay off until an operator deliberately lists roots
        // in kaien.toml — see `KaienConfig::allowed_volume_roots`.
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
        cli_token: format!("kaien_cli_{}", Uuid::new_v4().simple()),
        agents: vec![initial_agent],
        egress_observation: false,
        egress_proxy_url: None,
        alert_webhook_url: None,
        mcp_read_key: String::new(),
        data_dir: PathBuf::from("/var/lib/kaien"),
        docker_socket: PathBuf::from("/var/run/docker.sock"),
        http_port: 80,
        https_port: 443,
        admin_port: 3900,
    };

    create_private(&config_path, &toml::to_string_pretty(&config)?)?;

    println!("\n  ✓ Config written to kaien.toml");
    println!("  ✓ Admin UI will be available at https://{}", domain);
    println!("  ✓ Data directory: /var/lib/kaien");
    println!("  ✓ Initial read-only MCP agent token (shown once):");
    println!("      {}", mcp_read_token);
    println!("    Add capability-scoped agents later with `kaien auth add-agent`.");
    println!("\n  Run: sudo kaien start\n");

    Ok(())
}

fn prompt(label: &str) -> Result<String> {
    print!("  {}", label);
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    Ok(input.trim().to_string())
}

fn prompt_password(label: &str) -> Result<String> {
    print!("  {}", label);
    io::stdout().flush()?;
    // Echo-free: the password was previously printed to the terminal as it was
    // typed, leaving it visible on screen and in any session recording.
    let value = rpassword::read_password()?;
    println!();
    Ok(value)
}

/// First-time setup never truncates an existing secret, even on a concurrent init.
fn create_private(path: &std::path::Path, value: &str) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(value.as_bytes())?;
    Ok(())
}

#[cfg(any(target_os = "linux", test))]
pub fn ensure_fallback(dir: &std::path::Path) -> Result<()> {
    let cert = dir.join("default.crt");
    let key = dir.join("default.key");
    match (cert.try_exists()?, key.try_exists()?) {
        (true, true) => return Ok(()),
        (false, false) => {}
        _ => anyhow::bail!("Incomplete default.crt/default.key pair. Restore it before startup."),
    }
    let generated =
        rcgen::generate_simple_self_signed(vec!["localhost".to_owned(), "127.0.0.1".to_owned()])?;
    create_private(&key, &generated.signing_key.serialize_pem())?;
    create_private(&cert, &generated.cert.pem())?;
    tracing::info!("Created a local fallback certificate. Public hostnames still require ACME.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fallback_is_valid_and_preserves_existing_keys() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("default.key");
        let crt = dir.path().join("default.crt");
        ensure_fallback(dir.path()).unwrap();
        crate::mcp_tls::server_config(&crt, &key, None)
            .await
            .unwrap();
        let first = std::fs::read(&key).unwrap();
        ensure_fallback(dir.path()).unwrap();
        assert_eq!(std::fs::read(&key).unwrap(), first);
        assert!(create_private(&key, "replace").is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(key.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_file(crt).unwrap();
        assert!(ensure_fallback(dir.path()).is_err());
        assert_eq!(std::fs::read(key).unwrap(), first);
    }
}
