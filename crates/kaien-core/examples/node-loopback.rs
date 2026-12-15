//! Loopback interoperability fixture. Only the Docker transport is simulated.
//! The caller supplies an isolated working directory, local TLS bridge,
//! synthetic Docker API port and disposable one-time enrollment token.
#[path = "../src/connect.rs"]
mod connect;

use anyhow::{ensure, Context, Result};
use chrono::Utc;
use clap::Parser;
use kaien_api::test_support::TestHarness;
use kaien_state::StateStore;
use serde_json::json;
use uuid::Uuid;

mod config {
    pub fn load_config() -> anyhow::Result<kaien_state::KaienConfig> {
        Ok(kaien_state::KaienConfig {
            data_dir: std::env::current_dir()?,
            ..Default::default()
        })
    }
}

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: connect::Connect,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    let dir = std::env::current_dir()?;
    ensure!(
        !dir.join("kaien.db").exists()
            && !dir.join("receipt.key").exists()
            && !dir.join("dengel-node.json").exists(),
        "Use a fresh disposable directory"
    );
    let app_id = Uuid::parse_str(&std::env::var("SMOKE_APP_ID")?)?;
    let port: u16 = std::env::var("SMOKE_PORT")?.parse()?;
    let cli = Cli::parse();
    match &cli.command {
        connect::Connect::Dengel(_) => (),
        _ => anyhow::bail!("Expected a test enrollment"),
    }
    let mut harness = TestHarness::with_config(|config| config.data_dir = dir.clone());
    let state = &mut harness.state;
    state.db = StateStore::open(dir.join("kaien.db"))?;
    state.docker = bollard::Docker::connect_with_http(
        &format!("http://127.0.0.1:{port}"),
        5,
        bollard::API_DEFAULT_VERSION,
    )?;
    let app = serde_json::from_value(json!({
        "id":app_id, "name":"demo","domain":"demo.test",
        "source":{"type":"Image","image":"demo","tag":"release"},
        "build":{"build_args":[]},"port":port,"replicas":1,"auto_deploy":false,
        "health_check":{"path":"/health","interval_secs":1,"retries":1,"timeout_secs":2},
        "status":{"state":"Idle"},"deploy_token":"fixture","created_at":Utc::now(),
        "updated_at":Utc::now(),
    }))?;
    state.db.create_app(&app)?;
    connect::configure(cli.command).await?;
    tokio::time::timeout(
        std::time::Duration::from_secs(240),
        connect::run(state.clone()),
    )
    .await
    .context("Loopback exercise timed out")?;
    Ok(())
}
