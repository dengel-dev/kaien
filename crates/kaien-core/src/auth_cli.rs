//! Credential rotation for an already-configured instance.
//!
//! `kaien init` is a first-time setup wizard: it generates a fresh
//! `encryption_key`, a fresh MCP agent credential, and writes `kaien.toml` to the current
//! directory. Using it to change a password therefore makes every stored
//! application environment variable undecryptable, invalidates agent credentials,
//! and can leave a stray config that shadows the real one.
//!
//! These commands rewrite exactly one field of the existing config and leave
//! everything else untouched.

use anyhow::{anyhow, bail, Context, Result};
use kaien_state::crypto::hash_password;
use std::io::{self, Write};

/// Prompt twice for a new admin password and rewrite only `admin_password_hash`.
pub async fn set_password() -> Result<()> {
    let (mut config, path) = crate::config::load_config_with_path()?;

    println!("\n  Setting a new admin password for {}", config.domain);
    println!("  Config: {}\n", path.display());

    let password = prompt_hidden("New admin password: ")?;
    if password.is_empty() {
        bail!("Password must not be empty.");
    }
    if password.chars().count() < 12 {
        bail!("Password must be at least 12 characters.");
    }

    let confirm = prompt_hidden("Confirm password: ")?;
    if password != confirm {
        bail!("Passwords do not match. Nothing was changed.");
    }

    println!("\n  Hashing...");
    let hash = tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .context("hashing task failed")??;

    config.admin_password_hash = hash;
    crate::config::save_config(&config, &path)
        .with_context(|| format!("writing {}", path.display()))?;

    println!("  ✓ Password updated in {}", path.display());
    println!("    encryption_key, agent credentials and all other settings are unchanged.");
    println!();
    println!("  Restart kaien for it to take effect — the running process holds");
    println!("  the old hash in memory, and restarting also drops existing sessions:");
    println!();
    println!("      sudo systemctl restart kaien");
    println!();

    Ok(())
}

/// Issue a new CLI token, invalidating the previous one.
pub async fn rotate_cli_token() -> Result<()> {
    let (mut config, path) = crate::config::load_config_with_path()?;

    config.cli_token = format!("kaien_cli_{}", uuid::Uuid::new_v4().simple());
    crate::config::save_config(&config, &path)
        .with_context(|| format!("writing {}", path.display()))?;

    println!("\n  ✓ CLI token rotated in {}", path.display());
    println!("    Any other machine using the old token must read the new one");
    println!("    from the config. Restart kaien for it to take effect.\n");

    Ok(())
}

/// Read a line from the terminal without echoing it.
///
/// The setup wizard previously echoed the password as it was typed, leaving it
/// on screen and in any session recording.
fn prompt_hidden(label: &str) -> Result<String> {
    print!("  {label}");
    io::stdout().flush()?;

    rpassword::read_password().map_err(|e| {
        // read_password opens /dev/tty so the input never touches stdin — which
        // is what keeps it off the screen, and also what makes it fail outright
        // when there is no terminal. `ssh host 'cmd'` allocates none, and the
        // raw error for that is "No such device or address (os error 6)", which
        // tells the operator nothing about the actual fix.
        if e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(6) {
            anyhow!(
                "no terminal available to read a password without echoing it.\n\n\
                 If you are running this over ssh, allocate a pty:\n\n    \
                 ssh -t <host> 'kaien auth set-password'\n\n\
                 The password is deliberately not accepted on stdin or as an \
                 argument, so it cannot land in shell history or a process list."
            )
        } else {
            anyhow!("reading password: {e}")
        }
    })
}

/// Register an agent and print its token once.
///
/// The token is shown here and never again: only its hash is stored, so kaien
/// cannot reproduce it. That is the point — a config file an operator can read
/// should not be a set of working credentials.
pub async fn add_agent(name: String, capabilities: Vec<String>) -> Result<()> {
    use kaien_state::agents::{generate_token, hash_token, AgentKey, Capability};

    let (mut config, path) = crate::config::load_config_with_path()?;

    if config.agents.iter().any(|a| a.name == name) {
        bail!("an agent named '{name}' already exists; revoke it first");
    }

    let mut caps = Vec::new();
    for raw in &capabilities {
        for part in raw.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            match Capability::parse(part) {
                Some(c) => caps.push(c),
                // Named explicitly: someone asking for delete should be told it
                // does not exist, not have it silently dropped.
                None if part.eq_ignore_ascii_case("delete")
                    || part.eq_ignore_ascii_case("delete_app") =>
                {
                    bail!(
                        "there is no 'delete' capability. Deleting an app is not something an \
                         agent can be granted — every other operation is recoverable and that \
                         one is not. Remove an app with the admin UI or the HTTP API."
                    )
                }
                None => bail!(
                    "unknown capability '{part}'. Valid: read, create_app, deploy, rollback, \
                     set_env, lifecycle, manage_services, deploy_project, deploy_dengel_repository, deploy_repository"
                ),
            }
        }
    }

    let token = generate_token();
    let agent = AgentKey {
        id: format!("agt_{}", uuid::Uuid::new_v4().simple()),
        name: name.clone(),
        token_hash: hash_token(&token),
        capabilities: caps.clone(),
        created_at: chrono::Utc::now().to_rfc3339(),
    };

    config.agents.push(agent.clone());
    crate::config::save_config(&config, &path)?;

    println!("\n  Agent '{}' registered.", name);
    println!("  id:           {}", agent.id);
    println!(
        "  capabilities: {}",
        if caps.is_empty() {
            "read".to_string()
        } else {
            caps.iter()
                .map(|c| c.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    println!("\n  Token — shown once, store it now:\n");
    println!("      {token}\n");
    println!("  Only its hash is kept, so this cannot be displayed again.");
    println!("  Restart kaien for the new agent to be accepted.\n");
    Ok(())
}

/// List registered agents. Tokens are not recoverable.
pub async fn list_agents() -> Result<()> {
    let (config, _) = crate::config::load_config_with_path()?;

    if config.agents.is_empty() {
        println!("\n  No agents registered. Add one with:\n");
        println!("      kaien auth add-agent <name> --can deploy,set_env\n");
        return Ok(());
    }

    println!();
    for agent in &config.agents {
        let caps = if agent.capabilities.is_empty() {
            "read".to_string()
        } else {
            agent
                .capabilities
                .iter()
                .map(|c| c.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        println!("  {:<20} {:<28} {}", agent.name, agent.id, caps);
    }
    println!();
    Ok(())
}

/// Revoke an agent by name. Takes effect on restart.
pub async fn revoke_agent(name: String) -> Result<()> {
    let (mut config, path) = crate::config::load_config_with_path()?;

    let before = config.agents.len();
    config.agents.retain(|a| a.name != name);
    if config.agents.len() == before {
        bail!("no agent named '{name}'");
    }

    crate::config::save_config(&config, &path)?;
    println!("\n  Agent '{name}' revoked.");
    println!("  Restart kaien for the change to take effect — the running");
    println!("  process holds the previous list in memory.\n");
    Ok(())
}
